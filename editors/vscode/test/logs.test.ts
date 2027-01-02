// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The log document on its own: what it shows, when it reads again, and when it stops.

import { afterEach, describe, expect, it } from "vitest";

import { FINAL_TRIES, LOG_SCHEME, type LogRead, type LogSource, LogDocuments, MAX_LOOKS, backoffSeconds, followSeconds, look } from "../src/logs";
import type { LogTail, StyleSpan } from "../src/snapshot";
import { DocumentSymbol, FakeDocument, FoldingRange, Range, ThemeColor, Uri, fake, window } from "./fake-vscode";
import { manualTimers, until } from "./helpers";

const URL1 = "https://gitlab.example/p/-/jobs/1";
const tail = (lines: string[], truncated = false, extra: Partial<LogTail> = {}): LogTail => ({ lines, truncated, sections: [], omitted: 0, styles: null, ...extra });

/** What a log is read with: this config, and the account when a test names one. */
const by = (setting: string, account: string | null = null): LogSource => ({ setting, account, origins: null });

/** A LogDocuments with a job that is live while `state.live` says so, and reads a test answers by hand. */
function rig(seconds = 5) {
  const t = manualTimers();
  const state = { live: true as boolean | null, seconds, reads: [] as { url: string; setting: string; answer(r: LogRead): void }[] };
  const docs = new LogDocuments({
    read: (url, source) => new Promise<LogRead>((answer) => void state.reads.push({ url, ...source, answer })),
    live: () => state.live,
    browse: async (url) => void fake.state.opened.push(url),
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["ok"], true));
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The log is long; this is its end.\n\nok\n`);
    expect(fake.state.shown[0].language).toBe("log");
    expect(r.t.armed()).toEqual([]);
  });

  it("follows a running job's log, keeps a tab at its end there, and reads once more when the job settles", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by("/home/u/a.toml"), tail([]));
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job: read again every 5s while this tab is visible.\n# The log is empty.\n\n`);
    expect(r.t.armed()).toEqual([5000]);
    await r.step({ ok: true, tail: tail(["$ npm test", "1 passed"]) });
    expect(r.state.reads.map((x) => [x.url, x.setting])).toEqual([[URL1, "/home/u/a.toml"]]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job: read again every 5s while this tab is visible.\n\n$ npm test\n1 passed\n`);
    // The editor showed every line, so it is scrolled to the new end.
    const ed = fake.editor(r.uri)!;
    expect(ed.reveals).toEqual([new Range(5, 0, 5, 0)]);
    expect(r.t.armed()).toEqual([5000]);
    // The reveal moved the view to the new end, so the next lines are followed too.
    expect(ed.visibleRanges).toEqual([new Range(1, 0, 5, 0)]);
    r.state.live = false;
    await r.step({ ok: true, tail: tail(["$ npm test", "1 passed", "Job succeeded"]) });
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The job finished; this is its log as it ended.\n\n$ npm test\n1 passed\nJob succeeded\n`);
    expect(ed.reveals).toEqual([new Range(5, 0, 5, 0), new Range(6, 0, 6, 0)]);
    expect([r.state.reads.length, r.t.armed()]).toEqual([2, []]);
  });

  it("leaves a tab scrolled up where it is, and one with no visible range too", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a", "b", "c", "d"]));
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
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
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    const other = new FakeDocument(Uri.file("/w/notes.log"), "log", "x\n");
    fake.state.documentChanged.fire({ document: other });
    fake.state.documentClosed.fire(other);
    expect(r.t.armed()).toEqual([5000]);
  });

  it("follows on, every minute, a job the snapshot stops listing, and starts following only a listed one", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.state.live = null;
    await r.step({ ok: true, tail: tail(["a", "b"]) });
    expect(r.t.armed()).toEqual([60_000]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following: the watch no longer lists this job, so it is read again every 60s while this tab is visible.\n\na\nb\n`);
    await r.docs.open(URL1, "test:unit", by(""), tail(["a", "b"]));
    expect([r.t.armed(), r.text()]).toEqual([[], `# test:unit: ${URL1}\n\na\nb\n`]);
  });

  it("retries a failed read after the end with the back-off, and ends with the first that works", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.state.live = false;
    await r.step({ ok: false, message: "GitLab refused: 502" });
    expect(r.t.armed()).toEqual([5000]);
    expect(r.text()).toContain("The last read failed (GitLab refused: 502); trying again in 5s.");
    await r.step({ ok: true, tail: tail(["a", "b"]) });
    expect(r.t.armed()).toEqual([]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The job finished; this is its log as it ended.\n\na\nb\n`);
  });

  it("ends after FINAL_TRIES failed reads after the end, keeping the failure in the header", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.state.live = false;
    let wait = 5000;
    for (let i = 1; i < FINAL_TRIES; i++) {
      await r.step({ ok: false, message: "GitLab refused: 502" }, wait);
      wait = backoffSeconds(i) * 1000;
      expect(r.t.armed()).toEqual([wait]);
    }
    await r.step({ ok: false, message: "GitLab refused: 502" }, wait);
    expect(r.t.armed()).toEqual([]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# The job finished, and the last read failed (GitLab refused: 502); this is the log as last read. Refresh Log reads it again.\n\na\n`);
  });

  it("puts a failed read's message on one header line, so the tail stays where the colours are", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"], false, { styles: [[{ start: 0, end: 1, fg: "red", bg: null, bold: false, italic: false, underline: false }]] }));
    await r.step({ ok: false, message: "GitLab refused: 502\n  Bad Gateway\n" });
    expect(r.text()).toBe(`# test:unit: ${URL1}\n# Following the running job. The last read failed (GitLab refused: 502 Bad Gateway); trying again in 5s.\n\na\n`);
    expect(fake.editor(r.uri)!.decorations.get(fake.state.decorationTypes[0])).toEqual([new Range(3, 0, 3, 1)]);
  });

  it("reveals a step asked for during a follow read once that read is shown, changed or not", async () => {
    const r = rig();
    const step = (start: number) => tail(["a", "b", "c"], false, { sections: [{ name: "Run make", start, end: 2 }] });
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    const ed = fake.editor(r.uri)!;
    r.t.fire(5000);
    // Not in the log as read so far, so nothing moves yet.
    expect(r.docs.reveal(URL1, "make")).toBe(false);
    const before = ed.reveals.length;
    r.state.reads.at(-1)!.answer({ ok: true, tail: step(1) });
    await until(() => ed.reveals.length > before, 5000, "the reveal");
    expect(ed.reveals.at(-1)).toEqual(new Range(4, 0, 4, 0));
    // The same text read again: no document change, and the step is still revealed.
    r.t.fire(5000);
    expect(r.docs.reveal(URL1, "make")).toBe(true);
    const count = ed.reveals.length;
    r.state.reads.at(-1)!.answer({ ok: true, tail: step(1) });
    await until(() => ed.reveals.length > count, 5000, "the second reveal");
    expect(ed.reveals.at(-1)).toEqual(new Range(4, 0, 4, 0));
  });

  it("drops a follow read that an open overtook, and an open meanwhile shows the tab without a second read", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    expect(await r.docs.showReading(URL1, by(""))).toBe(false);
    r.t.fire(5000);
    expect([await r.docs.showReading(URL1, by("")), await r.docs.showReading("https://gitlab.example/p/-/jobs/404", by(""))]).toEqual([true, false]);
    // A read with another config or account is not the one asked for.
    expect(await r.docs.showReading(URL1, by("/home/u/b.toml"))).toBe(false);
    expect(await r.docs.showReading(URL1, by("", "work"))).toBe(false);
    await r.docs.open(URL1, "test:unit", by(""), tail(["a", "b", "c"]));
    r.state.reads[0].answer({ ok: true, tail: tail(["a", "b"]) });
    await Promise.resolve();
    await Promise.resolve();
    expect(r.text()?.endsWith("a\nb\nc\n")).toBe(true);
  });

  it("stops following when bridgewatch.followLogSeconds is set to 0, and never follows with it at 0", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.state.seconds = 0;
    r.t.fire(5000);
    expect([r.state.reads.length, r.t.armed()]).toEqual([0, []]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n\na\n`);
    await r.docs.open(URL1, "test:unit", by(""), tail(["a", "b"]));
    expect(r.t.armed()).toEqual([]);
    // Turned on again: the log of the running job follows again; another setting, or a
    // job that is not running, changes nothing.
    const changed = (key: string) => fake.state.configEvents.fire({ affectsConfiguration: (k: string) => k === key });
    changed("bridgewatch.followLogSeconds");
    expect(r.t.armed()).toEqual([]);
    r.state.seconds = 5;
    changed("bridgewatch.logLines");
    expect(r.t.armed()).toEqual([]);
    r.state.live = false;
    changed("bridgewatch.followLogSeconds");
    expect(r.t.armed()).toEqual([]);
    r.state.live = true;
    changed("bridgewatch.followLogSeconds");
    expect(r.t.armed()).toEqual([5000]);
    expect(r.text()).toContain("# Following the running job: read again every 5s");
    changed("bridgewatch.followLogSeconds");
    expect(r.t.armed()).toEqual([5000]);
  });

  it("opens a log opened again in the same tab, with what was read now, and its following as the job is now", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.t.fire(5000);
    r.state.reads[0].answer({ ok: false, message: "timed out" });
    await Promise.resolve();
    await Promise.resolve();
    r.state.live = false;
    await r.docs.open(URL1, "test:unit", by("/home/u/b.toml"), tail(["a", "b"]));
    expect(r.t.armed()).toEqual([]);
    expect(r.text()).toBe(`# test:unit: ${URL1}\n\na\nb\n`);
    expect(fake.state.open.size).toBe(1);
    r.state.live = true;
    await r.docs.open(URL1, "test:unit", by("/home/u/b.toml"), tail(["a", "b"]));
    await r.step({ ok: true, tail: tail(["c"]) });
    expect(r.state.reads.at(-1)!.setting).toBe("/home/u/b.toml");
  });

  it("names the tab after the job, in characters safe in a path", async () => {
    const r = rig();
    r.state.live = false;
    await r.docs.open(URL1, "build: linux/amd64", by(""), tail(["a"]));
    await r.docs.open("https://gitlab.example/p/-/jobs/2", "", by(""), tail(["a"]));
    expect([...fake.state.open.keys()]).toEqual([`${LOG_SCHEME}:/1/build-linux-amd64.log`, `${LOG_SCHEME}:/2/job.log`]);
  });

  it("stops every read and lets go of its scheme when disposed", async () => {
    const r = rig();
    await r.docs.open(URL1, "test:unit", by(""), tail(["a"]));
    r.docs.dispose();
    expect([r.t.armed(), fake.state.providers.size]).toEqual([[], 0]);
  });

  describe("sections, the title actions and the header", () => {
    const sectioned = () =>
      tail(["h1", "a", "b", "h2", "c"], false, {
        sections: [
          { name: "h1", start: 0, end: 2 },
          { name: " ", start: 3, end: 4 },
          { name: "inner", start: 4, end: 4 },
          // Past the lines this tail has: left out rather than trusted.
          { name: "bad", start: 3, end: 9 },
          { name: "backwards", start: 2, end: 1 },
        ],
      });

    it("folds each section of more than one line and lists them as a nested outline, below the header", async () => {
      const r = rig();
      r.state.live = false;
      await r.docs.open(URL1, "test:unit", by(""), sectioned());
      const doc = fake.state.open.get(r.uri.toString())!;
      // Header (one line) and its blank line: the tail starts at line 2.
      expect(fake.state.folding.get("bridgewatch-log")!.provideFoldingRanges(doc)).toEqual([new FoldingRange(2, 4, 3), new FoldingRange(5, 6, 3)]);
      const symbols = fake.state.symbols.get("bridgewatch-log")!.provideDocumentSymbols(doc);
      expect(symbols.map((x) => [x.name, x.detail, x.range, x.selectionRange, x.children.map((c) => [c.name, c.detail, c.range])])).toEqual([
        ["h1", "lines 1 to 3", new Range(2, 0, 4, 1), new Range(2, 0, 2, 2), []],
        ["section", "lines 4 to 5", new Range(5, 0, 6, 1), new Range(5, 0, 5, 2), [["inner", "line 5", new Range(6, 0, 6, 1)]]],
      ]);
      expect(symbols[0]).toBeInstanceOf(DocumentSymbol);
      const other = new FakeDocument(Uri.file("/w/notes.log"), "log", "x\n");
      expect([r.docs.provideFoldingRanges(other as never), r.docs.provideDocumentSymbols(other as never)]).toEqual([[], []]);
    });

    it("scrolls to a GitHub step's section, by its name or as `Run <name>`, and says when the log has none", async () => {
      const r = rig();
      r.state.live = false;
      const log = tail(["setup", "x", "run", "y"], false, {
        sections: [
          { name: "Set up job", start: 0, end: 1 },
          { name: "Run cargo test", start: 2, end: 3 },
        ],
      });
      await r.docs.open(URL1, "test:unit", by(""), log);
      const ed = fake.editor(r.uri)!;
      expect(r.docs.reveal(URL1, "cargo test")).toBe(true);
      expect(r.docs.reveal(URL1, "Set up job")).toBe(true);
      // The header and its blank line come first.
      expect(ed.reveals).toEqual([new Range(4, 0, 4, 0), new Range(2, 0, 2, 0)]);
      expect([r.docs.reveal(URL1, "Post"), r.docs.reveal("https://gitlab.example/p/-/jobs/404", "Set up job")]).toEqual([false, false]);
      expect(ed.reveals.length).toBe(2);
    });

    it("says how many earlier lines the line limit left out", async () => {
      const r = rig();
      r.state.live = false;
      await r.docs.open(URL1, "test:unit", by(""), tail(["z"], false, { omitted: 1998 }));
      expect(r.text()).toBe(`# test:unit: ${URL1}\n# 1998 earlier lines are left out (bridgewatch.logLines).\n\nz\n`);
    });

    it("refreshes into the same tab, once at a time, from the title or the active editor, and says when it could not", async () => {
      const r = rig();
      r.state.live = false;
      await r.docs.open(URL1, "test:unit", by("/c.toml"), tail(["a"]));
      const refresh = fake.state.commands.get("bridgewatch.refreshLog")!;
      const first = refresh(r.uri);
      void refresh(r.uri);
      expect(r.state.reads.length).toBe(1);
      r.state.reads[0].answer({ ok: true, tail: tail(["a", "b"]) });
      await first;
      expect(r.text()).toBe(`# test:unit: ${URL1}\n\na\nb\n`);
      expect(fake.state.open.size).toBe(1);
      // From the palette: the active editor's log.
      fake.state.activeFile = r.uri;
      const second = refresh();
      r.state.reads[1].answer({ ok: false, message: "GitLab refused: 502" });
      await second;
      expect(fake.state.messages).toEqual([{ severity: "warning", text: "Bridgewatch: could not read the log of test:unit: GitLab refused: 502", actions: [] }]);
      expect(r.state.reads.map((x) => x.setting)).toEqual(["/c.toml", "/c.toml"]);
      // A failed refresh of a followed log goes back to its timer.
      r.state.live = true;
      await r.docs.open(URL1, "test:unit", by("/c.toml"), tail(["a"]));
      const third = refresh(r.uri);
      expect(r.t.armed()).toEqual([]);
      r.state.reads[2].answer({ ok: false, message: "x" });
      await third;
      expect(r.t.armed()).toEqual([5000]);
      // Closed while reading: nothing more.
      const fourth = refresh(r.uri);
      fake.close(r.uri);
      r.state.reads[3].answer({ ok: true, tail: tail(["late"]) });
      await fourth;
      expect(r.text()).toBeUndefined();
      // Nothing to refresh: another file in front, or none.
      fake.state.activeFile = Uri.file("/w/a.ts");
      await refresh();
      fake.state.activeFile = null;
      await refresh();
      await refresh(Uri.parse(`${LOG_SCHEME}:/nokey`));
      expect(r.state.reads.length).toBe(4);
    });

    it("scrolls to the bottom, opens the job and saves the text shown, each only for a log it holds", async () => {
      const r = rig();
      r.state.live = false;
      await r.docs.open(URL1, "test:unit", by(""), tail(["a", "b"]));
      const run = (id: string, ...args: unknown[]) => fake.state.commands.get(id)!(...args);
      await run("bridgewatch.scrollLogToBottom", r.uri);
      expect(fake.editor(r.uri)!.reveals).toEqual([new Range(4, 0, 4, 0)]);
      await run("bridgewatch.openLogInBrowser", r.uri);
      expect(fake.state.opened).toEqual([URL1]);
      await run("bridgewatch.saveLogAs", r.uri);
      expect([fake.state.saveDialogs, fake.state.written]).toEqual([[{ saveLabel: "Save Log", filters: { Log: ["log", "txt"] } }], []]);
      fake.state.saveAnswer = Uri.file("/home/u/test-unit.log");
      await run("bridgewatch.saveLogAs", r.uri);
      expect(fake.state.written).toEqual([{ uri: "file:///home/u/test-unit.log", text: `# test:unit: ${URL1}\n\na\nb\n` }]);
      const gone = Uri.parse(`${LOG_SCHEME}:/9/x.log`);
      await run("bridgewatch.scrollLogToBottom", gone);
      await run("bridgewatch.openLogInBrowser", gone);
      await run("bridgewatch.saveLogAs", gone);
      expect([fake.state.opened.length, fake.state.saveDialogs.length]).toEqual([1, 2]);
    });
  });

  describe("colours", () => {
    const span = (over: Partial<StyleSpan> = {}): StyleSpan => ({ start: 0, end: 1, fg: null, bg: null, bold: false, italic: false, underline: false, ...over });

    it("maps named colours to the theme's terminal colours, others as given, and each attribute", () => {
      expect(look(span({ fg: "red", bg: "bright_cyan" }))).toEqual({ color: new ThemeColor("terminal.ansiRed"), backgroundColor: new ThemeColor("terminal.ansiBrightCyan") });
      expect(look(span({ fg: "#ff8800", bold: true, italic: true, underline: true }))).toEqual({ color: "#ff8800", fontWeight: "bold", fontStyle: "italic", textDecoration: "underline" });
      expect(look(span())).toEqual({});
    });

    it("decorates each style's ranges below the header, clears them when a read has none, and paints a tab shown again", async () => {
      const r = rig();
      const red = span({ fg: "red", end: 5 });
      await r.docs.open(URL1, "test:unit", by(""), tail(["error", "a b"], false, { styles: [[red], [span({ fg: "red" }), span({ start: 2, end: 3, bold: true })]] }));
      const [redType, boldType] = fake.state.decorationTypes;
      expect([redType.options, boldType.options]).toEqual([{ color: new ThemeColor("terminal.ansiRed") }, { fontWeight: "bold" }]);
      // Two header lines (the follow line) and the blank one: the tail starts at line 3.
      const ed = fake.editor(r.uri)!;
      expect(ed.decorations.get(redType)).toEqual([new Range(3, 0, 3, 5), new Range(4, 0, 4, 1)]);
      expect(ed.decorations.get(boldType)).toEqual([new Range(4, 2, 4, 3)]);
      await r.step({ ok: true, tail: tail(["error", "a b", "c"]) });
      expect([ed.decorations.get(redType), ed.decorations.get(boldType)]).toEqual([[], []]);
      fake.hide(r.uri);
      await r.docs.open(URL1, "test:unit", by(""), tail(["error"], false, { styles: [[red]] }));
      expect(fake.editor(r.uri)!.decorations.get(redType)).toEqual([new Range(3, 0, 3, 5)]);
      // One type per style, however often it is used.
      expect(fake.state.decorationTypes).toHaveLength(2);
      r.docs.dispose();
      expect(fake.state.decorationTypes.every((t) => t.disposed)).toBe(true);
    });

    it("paints a read whose text is the same and whose colours are not", async () => {
      const r = rig();
      await r.docs.open(URL1, "test:unit", by(""), tail(["x"], false, { styles: [[span({ fg: "red" })]] }));
      await r.step({ ok: true, tail: tail(["x"], false, { styles: [[span({ fg: "green" })]] }) });
      const [redType, greenType] = fake.state.decorationTypes;
      const ed = fake.editor(r.uri)!;
      expect([ed.decorations.get(redType), ed.decorations.get(greenType)]).toEqual([[], [new Range(3, 0, 3, 1)]]);
    });

    it("gives at most MAX_LOOKS styles a decoration type, and shows the rest plain", async () => {
      const r = rig();
      r.state.live = false;
      const styles = Array.from({ length: MAX_LOOKS + 1 }, (_v, i) => [span({ fg: `#${i.toString(16).padStart(6, "0")}` })]);
      await r.docs.open(URL1, "test:unit", by(""), tail(styles.map(() => "x"), false, { styles }));
      expect(fake.state.decorationTypes).toHaveLength(MAX_LOOKS);
      const painted = [...fake.editor(r.uri)!.decorations.values()].flat();
      expect(painted).toHaveLength(MAX_LOOKS);
    });
  });
});
