// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The log document on its own: what it shows, when it reads again, and when it stops.

import { afterEach, describe, expect, it } from "vitest";

import { LOG_SCHEME, type LogRead, LogDocuments, backoffSeconds, followSeconds } from "../src/logs";
import type { LogTail } from "../src/snapshot";
import { FakeDocument, Range, Uri, fake, window } from "./fake-vscode";
import { manualTimers } from "./helpers";

const URL1 = "https://gitlab.example/p/-/jobs/1";
const tail = (lines: string[], truncated = false): LogTail => ({ lines, truncated });

/** A LogDocuments with a job that is live while `state.live` says so, and reads a test answers by hand. */
function rig(seconds = 5) {
  const t = manualTimers();
  const state = { live: true, seconds, reads: [] as { url: string; setting: string; answer(r: LogRead): void }[] };
  const docs = new LogDocuments({
    read: (url, setting) => new Promise<LogRead>((answer) => void state.reads.push({ url, setting, answer })),
    live: () => state.live,
    seconds: () => state.seconds,
    timers: t.timers,
  });
  const uri = Uri.parse(`${LOG_SCHEME}:/1/test-unit.log`);
  const text = () => fake.state.open.get(uri.toString())?.content;
  /** Fire the armed read and answer it. */
  const step = async (r: LogRead, ms = 5000) => {
    t.fire(ms);
    state.reads.at(-1)!.answer(r);
    await Promise.resolve();
    await Promise.resolve();
  };
  return { t, state, docs, uri, text, step };
}

afterEach(() => {
  fake.reset();
});

describe("followSeconds and backoffSeconds", () => {
  it("takes whole seconds from 2 to 300, and anything else as off", () => {
    expect([undefined, "5", Number.NaN, Number.POSITIVE_INFINITY, -1, 0].map(followSeconds)).toEqual([0, 0, 0, 0, 0, 0]);
    expect([1, 5, 7.4, 1000].map(followSeconds)).toEqual([2, 5, 7, 300]);
  });

  it("backs off 5, 10, 20, 40, then 60 seconds", () => {
    expect([1, 2, 3, 4, 5, 9].map(backoffSeconds)).toEqual([5, 10, 20, 40, 60, 60]);
  });
});

describe("LogDocuments", () => {
  it("shows a finished job's log once, and never reads it again", async () => {
    const r = rig();
    r.state.live = false;
    await r.docs.open(URL1, "test:unit", "", tail(["ok"], true));
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The log is long; this is its end.\n\nok\n`);
    expect(fake.state.shown[0].language).toBe("log");
    expect(r.t.armed()).toEqual([]);
  });

  it("follows a running job's log, keeps a tab at its end there, and reads once more when the job settles", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "/home/u/a.toml", tail([]));
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job: read again every 5s while this tab is visible.\n# The log is empty.\n\n`);
    expect(r.t.armed()).toEqual([5000]);
    await r.step({ ok: true, tail: tail(["$ npm test", "1 passed"]) });
    expect(r.state.reads.map((x) => [x.url, x.setting])).toEqual([[URL1, "/home/u/a.toml"]]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job: read again every 5s while this tab is visible.\n\n$ npm test\n1 passed\n`);
    // The editor showed every line, so it is scrolled to the new end.
    const ed = fake.editor(r.uri)!;
    expect(ed.reveals).toEqual([new Range(5, 0, 5, 0)]);
    expect(r.t.armed()).toEqual([5000]);
    r.state.live = false;
    await r.step({ ok: true, tail: tail(["$ npm test", "1 passed", "Job succeeded"]) });
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The job finished; this is its log as it ended.\n\n$ npm test\n1 passed\nJob succeeded\n`);
    expect([r.state.reads.length, r.t.armed()]).toEqual([2, []]);
  });

  it("leaves a tab scrolled up where it is, and one with no visible range too", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a", "b", "c", "d"]));
    const ed = fake.editor(r.uri)!;
    ed.visibleRanges = [new Range(0, 0, 2, 0)];
    await r.step({ ok: true, tail: tail(["a", "b", "c", "d", "e"]) });
    ed.visibleRanges = [];
    await r.step({ ok: true, tail: tail(["a", "b", "c", "d", "e", "f"]) });
    expect(ed.reveals).toEqual([]);
    expect(r.text()?.endsWith("e\nf\n")).toBe(true);
  });

  it("backs off after failed reads and says so in the header, never in a notification", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    await r.step({ ok: false, message: "GitLab refused: 502" });
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job. The last read failed (GitLab refused: 502); trying again in 5s.\n\na\n`);
    expect(r.t.armed()).toEqual([5000]);
    await r.step({ ok: false, message: "timed out" });
    expect(r.t.armed()).toEqual([10_000]);
    await r.step({ ok: false, message: "timed out" }, 10_000);
    expect(r.t.armed()).toEqual([20_000]);
    expect(r.text()).toContain("The last read failed (timed out); trying again in 20s.");
    // A read that works goes back to the interval and the plain header.
    await r.step({ ok: true, tail: tail(["a", "b"]) }, 20_000);
    expect(r.t.armed()).toEqual([5000]);
    expect(r.text()).toContain("# Following the running job: read again every 5s");
    expect(fake.state.messages).toEqual([]);
  });

  it("stops reading while the tab is hidden, and goes on when it is shown again", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    fake.hide(r.uri);
    expect(r.t.armed()).toEqual([]);
    await window.showTextDocument(fake.state.open.get(r.uri.toString())!);
    expect(r.t.armed()).toEqual([5000]);
    // Showing it again, or another tab changing, arms nothing more.
    fake.state.editorsChanged.fire(fake.state.editors);
    expect(r.t.armed()).toEqual([5000]);
  });

  it("reads one at a time: a tab shown again during a read arms nothing until it ends", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    r.t.fire(5000);
    expect(r.state.reads.length).toBe(1);
    fake.hide(r.uri);
    await window.showTextDocument(fake.state.open.get(r.uri.toString())!);
    expect(r.t.armed()).toEqual([]);
    r.state.reads[0].answer({ ok: true, tail: tail(["a", "b"]) });
    await Promise.resolve();
    await Promise.resolve();
    expect([r.state.reads.length, r.t.armed()]).toEqual([1, [5000]]);
  });

  it("forgets a closed log, drops a read that ends after it closed, and shows a closed one's URI as closed", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    r.t.fire(5000);
    fake.close(r.uri);
    r.state.reads[0].answer({ ok: true, tail: tail(["a", "b"]) });
    await Promise.resolve();
    await Promise.resolve();
    expect(r.t.armed()).toEqual([]);
    const closed = "# This log is closed. Open it again from the Bridgewatch view.\n";
    expect(r.docs.provideTextDocumentContent(r.uri as never)).toBe(closed);
    // A URI made up elsewhere shows nothing but that, whatever it names.
    expect(r.docs.provideTextDocumentContent(Uri.parse(`${LOG_SCHEME}:/https://gitlab.example/p/-/jobs/1`) as never)).toBe(closed);
    expect(r.state.reads.length).toBe(1);
  });

  it("ignores documents that are not its own", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    const other = new FakeDocument(Uri.file("/w/notes.log"), "log", "x\n");
    fake.state.documentChanged.fire({ document: other });
    fake.state.documentClosed.fire(other);
    expect(r.t.armed()).toEqual([5000]);
  });

  it("stops following when bridgewatch.followLogSeconds is set to 0, and never follows with it at 0", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    r.state.seconds = 0;
    r.t.fire(5000);
    expect([r.state.reads.length, r.t.armed()]).toEqual([0, []]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n\na\n`);
    await r.docs.open(URL1, "test:unit", "", tail(["a", "b"]));
    expect(r.t.armed()).toEqual([]);
  });

  it("opens a log opened again in the same tab, with what was read now, and its following as the job is now", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    r.t.fire(5000);
    r.state.reads[0].answer({ ok: false, message: "timed out" });
    await Promise.resolve();
    await Promise.resolve();
    r.state.live = false;
    await r.docs.open(URL1, "test:unit", "/home/u/b.toml", tail(["a", "b"]));
    expect(r.t.armed()).toEqual([]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n\na\nb\n`);
    expect(fake.state.open.size).toBe(1);
    r.state.live = true;
    await r.docs.open(URL1, "test:unit", "/home/u/b.toml", tail(["a", "b"]));
    await r.step({ ok: true, tail: tail(["c"]) });
    expect(r.state.reads.at(-1)!.setting).toBe("/home/u/b.toml");
  });

  it("names the tab after the job, in characters safe in a path", async () => {
    const r = rig();
    r.state.live = false;
    await r.docs.open(URL1, "build: linux/amd64", "", tail(["a"]));
    await r.docs.open("https://gitlab.example/p/-/jobs/2", "", "", tail(["a"]));
    expect([...fake.state.open.keys()]).toEqual([`${LOG_SCHEME}:/1/build-linux-amd64.log`, `${LOG_SCHEME}:/2/job.log`]);
  });

  it("stops every read and lets go of its scheme when disposed", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", "", tail(["a"]));
    r.docs.dispose();
    expect([r.t.armed(), fake.state.providers.size]).toEqual([[], 0]);
  });
});
