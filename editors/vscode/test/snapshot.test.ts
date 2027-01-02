// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import {
  ShapeError,
  findJob,
  findPipeline,
  firstFailure,
  iconState,
  logTail,
  newestRow,
  notification,
  originsOf,
  pipeline,
  primaryWatches,
  rowState,
  snapshot,
  errorLines,
  waitCandidates,
  waitResult,
} from "../src/snapshot";
import { fixture, job, recorded, row } from "./helpers";

describe("snapshot", () => {
  it("reads a real `watch --json` line from the CLI", () => {
    const s = snapshot(recorded("watch-deployed-with-failure.jsonl"));
    expect(s.icon_state).toBe("deployed_with_failure");
    expect(s.watches.map((w) => [w.id, w.role, w.icon_state])).toEqual([
      ["main-push", "primary", "deployed_with_failure"],
      ["hourly", "secondary", null],
      ["preflights", "secondary", null],
    ]);
    const r = s.watches[0].rows[0];
    expect([r.iid, r.sha7, r.ref, r.source, r.state, r.deploy]).toEqual([13072, "ca41ab2", "main", "push", "deployed_with_failure", "live"]);
    expect(r.bridges.map((b) => b.name)).toContain("trigger:android");
    expect(r.title).toBeNull();
  });

  it("reads a watch whose account is not signed in", () => {
    const s = snapshot(recorded("watch-not-signed-in.jsonl"));
    expect(s.icon_state).toBe("unknown");
    expect(s.watches[0].error).toMatch(/is not signed in to GitHub/);
    expect(s.watches[0].rows).toEqual([]);
  });

  it("refuses what is not the documented shape, naming the field", () => {
    expect(() => snapshot(null)).toThrow(ShapeError);
    expect(() => snapshot([])).toThrow("snapshot is not an object");
    expect(() => snapshot({ watches: [] })).toThrow("snapshot.icon_state is not a string");
    expect(() => snapshot({ icon_state: "failed", watches: {}, errors: [], last_poll: "x" })).toThrow("snapshot.watches is not a list");
    expect(() => snapshot({ icon_state: "failed", watches: [], errors: [1], last_poll: "x" })).toThrow("snapshot.errors[0] is not a string");
    expect(() => snapshot({ icon_state: "failed", watches: [], errors: [] })).toThrow("snapshot.last_poll is not a string");
    expect(() => snapshot({ icon_state: "failed", watches: [], errors: [], last_poll: "x", origins: ["https://x"] })).toThrow("snapshot.origins is not an object");
    expect(() => snapshot({ icon_state: "failed", watches: [], errors: [], last_poll: "x", origins: { a: "https://x" } })).toThrow("snapshot.origins.a is not a list");
    const bad = (rowOver: Record<string, unknown>) => ({
      icon_state: "failed",
      watches: [{ id: "w", role: "primary", icon_state: "failed", rows: [row(rowOver)], error: null }],
      errors: [],
      last_poll: "2026-12-16T10:00:00Z",
    });
    expect(() => snapshot(bad({ id: "10" }))).toThrow("snapshot.watches[0].rows[0].id is not a whole number");
    for (const id of [Number.NaN, 1.5, -1, 2 ** 53]) expect(() => snapshot(bad({ id }))).toThrow("rows[0].id is not a whole number");
    expect(() => snapshot(bad({ state: undefined }))).toThrow("rows[0].state is not a string");
    // Only a BridgeView's own `bridges` may be absent; every other list is always written.
    for (const key of ["failures", "bridges", "parent_jobs"]) expect(() => snapshot(bad({ [key]: undefined }))).toThrow(`rows[0].${key} is not a list`);
    expect(() => snapshot({ icon_state: "failed", errors: [], last_poll: "x" })).toThrow("snapshot.watches is not a list");
    expect(() => snapshot({ ...bad({}), watches: [{ id: "w", role: "primary", icon_state: null, error: null }] })).toThrow("snapshot.watches[0].rows is not a list");
    expect(() => snapshot({ ...bad({}), watches: [{ id: "w", role: "tertiary", icon_state: null, rows: [], error: null }] })).toThrow(
      'snapshot.watches[0].role is not "primary" or "secondary"',
    );
    expect(() => snapshot({ ...bad({}), watches: [{ id: "w", icon_state: null, rows: [], error: null }] })).toThrow("role is not");
    expect(() => snapshot(bad({ source: 7 }))).toThrow("rows[0].source is not a string");
    expect(() => snapshot(bad({ live: "no" }))).toThrow("rows[0].live is not a boolean");
    expect(() => snapshot(bad({ iid: "3" }))).toThrow("rows[0].iid is not a whole number");
    expect(() => snapshot(bad({ bridges: [{ name: "b", status: "s", verdict: "passed", verdict_jobs: [], jobs: [job({ class: 3 })] }] }))).toThrow(
      "rows[0].bridges[0].jobs[0].class is not a string",
    );
    expect(() => snapshot(bad({ eta: 600 }))).toThrow("rows[0].eta is not an object");
    expect(() => snapshot(bad({ eta: { typical_secs: 600 } }))).toThrow("rows[0].eta.elapsed_secs is not a whole number");
    expect(() => snapshot(bad({ eta: { typical_secs: -1, elapsed_secs: 3 } }))).toThrow("rows[0].eta.typical_secs is not a whole number");
    expect(snapshot(bad({ eta: { typical_secs: 540, elapsed_secs: 300 } })).watches[0].rows[0].eta).toEqual({ typical_secs: 540, elapsed_secs: 300 });
    expect(snapshot(bad({ eta: null })).watches[0].rows[0].eta).toBeNull();
    expect(snapshot(bad({})).watches[0].rows[0].eta).toBeNull();
    expect(() => snapshot(bad({ parent_jobs: [job({ allow_failure: undefined })] }))).toThrow("rows[0].parent_jobs[0].allow_failure is not a boolean");
    const mode = (jobs: unknown) => snapshot({ ...bad({}), watches: [{ id: "w", role: "primary", icon_state: null, rows: [], error: null, jobs }] }).watches[0].jobs;
    expect([mode(undefined), mode("all"), mode("failures"), mode("newer")]).toEqual(["all", "all", "failures", "all"]);
    expect(() => mode(3)).toThrow("snapshot.watches[0].jobs is not a string");
    const w = (over: Record<string, unknown>) => snapshot({ ...bad({}), watches: [{ id: "w", role: "primary", icon_state: null, rows: [], error: null, ...over }] }).watches[0];
    expect([w({}).actions, w({}).provider, w({ actions: true }).actions, w({ provider: "github" }).provider]).toEqual([false, "gitlab", true, "github"]);
    expect(() => w({ actions: "yes" })).toThrow("snapshot.watches[0].actions is not a boolean");
    expect(() => w({ provider: 1 })).toThrow("snapshot.watches[0].provider is not a string");
    const b = (child_id: unknown) => snapshot(bad({ bridges: [{ name: "b", status: "s", verdict: "passed", verdict_jobs: [], jobs: [], child_id }] })).watches[0].rows[0].bridges[0].child_id;
    expect([b(undefined), b(null), b(9)]).toEqual([null, null, 9]);
    expect(() => b("9")).toThrow("bridges[0].child_id is not a whole number");
    for (const duration of ["12", -1, Number.POSITIVE_INFINITY]) {
      expect(() => snapshot(bad({ parent_jobs: [job({ duration })] }))).toThrow("rows[0].parent_jobs[0].duration is not a number of seconds");
    }
    expect(snapshot(bad({ parent_jobs: [job({ duration: 1.5, started_at: "s", finished_at: "f" })] })).watches[0].rows[0].parent_jobs[0]).toMatchObject({ duration: 1.5, started_at: "s", finished_at: "f" });
    // A GitHub job's steps: absent reads as none; each step is checked like any other field.
    const steps = (v: unknown) => snapshot(bad({ parent_jobs: [job({ steps: v })] })).watches[0].rows[0].parent_jobs[0].steps;
    expect(steps(undefined)).toEqual([]);
    const done = { number: 2, name: "Run tests", status: "completed", conclusion: "failure", started_at: "s", completed_at: "c" };
    expect(steps([done, { number: 3, name: "Post", status: "queued" }])).toEqual([done, { number: 3, name: "Post", status: "queued", conclusion: null, started_at: null, completed_at: null }]);
    expect(() => steps("x")).toThrow("rows[0].parent_jobs[0].steps is not a list");
    expect(() => steps([{ ...done, number: "2" }])).toThrow("rows[0].parent_jobs[0].steps[0].number is not a whole number");
    expect(() => steps([{ ...done, name: 1 }])).toThrow("steps[0].name is not a string");
    expect(() => steps([{ ...done, status: null }])).toThrow("steps[0].status is not a string");
    expect(() => steps([{ ...done, conclusion: 1 }])).toThrow("steps[0].conclusion is not a string");
    expect(() => steps([7])).toThrow("steps[0] is not an object");
  });

  it("reads optional fields as null and a missing nested bridge list as empty", () => {
    const s = snapshot({
      icon_state: "a-state-from-a-newer-core",
      watches: [
        {
          id: "w",
          role: "secondary",
          rows: [row({ iid: undefined, source: null, web_url: undefined, created_at: undefined, title: "Fix it", bridges: [{ name: "b", status: "success", verdict: "passed", verdict_jobs: [], jobs: [] }] })],
        },
        { id: "v", role: "secondary", icon_state: "running", rows: [], error: null },
      ],
      errors: [],
      last_poll: "2026-12-16T10:00:00Z",
    });
    expect(s.icon_state).toBe("unknown");
    const [w, v] = s.watches;
    expect([w.role, w.icon_state, w.error]).toEqual(["secondary", null, null]);
    expect(v.role).toBe("secondary");
    expect(v.icon_state).toBe("running");
    const r = w.rows[0];
    expect([r.iid, r.source, r.web_url, r.created_at, r.title]).toEqual([null, null, null, null, "Fix it"]);
    expect(r.bridges[0]).toMatchObject({ child_url: null, web_url: null, bridges: [] });
  });

  it("maps an unknown state to unknown", () => {
    expect(iconState("deployed")).toBe("deployed");
    expect(iconState("exploded")).toBe("unknown");
    expect(iconState(4)).toBe("unknown");
  });
});

describe("notification, log and wait", () => {
  it("reads a notification", () => {
    const n = notification({ watch: "w", kind: "blocking_failure", pipeline_id: 5, title: "t", body: "b", url: null, key: "k" });
    expect(n).toEqual({ watch: "w", kind: "blocking_failure", pipeline_id: 5, title: "t", body: "b", url: null });
    expect(() => notification({ watch: "w" })).toThrow("notify.kind is not a string");
  });

  it("reads a log tail", () => {
    expect(logTail({ lines: ["a", "b"], truncated: true })).toEqual({ lines: ["a", "b"], truncated: true, sections: [], omitted: 0, styles: null });
    const full = logTail({
      lines: ["a", "b"],
      truncated: false,
      sections: [{ name: "s", start: 0, end: 1 }],
      omitted: 7,
      styles: [[{ start: 0, end: 1, fg: "bright_red", bg: "#00ff00", bold: true, italic: true, underline: true }], [{ start: 0, end: 1, fg: "url(x)", bg: null }]],
    });
    expect(full).toEqual({
      lines: ["a", "b"],
      truncated: false,
      sections: [{ name: "s", start: 0, end: 1 }],
      omitted: 7,
      styles: [[{ start: 0, end: 1, fg: "bright_red", bg: "#00ff00", bold: true, italic: true, underline: true }], [{ start: 0, end: 1, fg: null, bg: null, bold: false, italic: false, underline: false }]],
    });
    expect(logTail({ lines: [], truncated: false, styles: null }).styles).toBeNull();
    expect(() => logTail({ lines: [], truncated: false, styles: ["x"] })).toThrow("log.styles[0] is not a list");
    expect(() => logTail({ lines: [], truncated: false, styles: [[{ start: 0, end: 1, bold: "yes" }]] })).toThrow("log.styles[0][0].bold is not a boolean");
    expect(() => logTail({ lines: [], truncated: false, sections: [{ name: "s", start: -1, end: 0 }] })).toThrow("log.sections[0].start is not a whole number");
    expect(() => logTail({ lines: "a", truncated: false })).toThrow("log.lines is not a list");
    expect(() => logTail({ truncated: false })).toThrow("log.lines is not a list");
  });

  it("reads a real `wait --json` answer, and one with no pipeline", () => {
    const r = waitResult(JSON.parse(fixture("wait-deployed-with-failure.json")));
    expect([r.watch, r.sha, r.state, r.exit, r.timed_out, r.reason]).toEqual(["main-push", "ca41ab28", "deployed_with_failure", 2, false, null]);
    expect(r.pipeline?.sha7).toBe("ca41ab2");
    const none = waitResult({ watch: "w", sha: "1234567", state: null, exit: 4, timed_out: false, reason: "no pipeline for 1234567 after 10m", pipeline: null });
    expect([none.state, none.pipeline]).toEqual([null, null]);
    const absent = waitResult({ watch: "w", sha: "1234567", exit: 124, timed_out: true });
    expect([absent.state, absent.pipeline, absent.reason, absent.origins]).toEqual([null, null, null, null]);
    const own = waitResult({ watch: "w", sha: "1234567", exit: 4, timed_out: false, account: "a", origins: { a: ["https://x"] } });
    expect([originsOf(own, own.account), originsOf(own, "b"), originsOf(absent, null), originsOf(null, null)]).toEqual([["https://x"], [], null, []]);
    expect(() => pipeline("x", "p")).toThrow("p is not an object");
  });
});

describe("helpers", () => {
  const s = snapshot({
    icon_state: "failed",
    watches: [
      { id: "a", role: "primary", icon_state: null, rows: [row({ id: 1, state: "deployed" }), row({ id: 7, state: "failed" }), row({ id: 3, state: "running" })], error: null },
      { id: "b", role: "secondary", icon_state: null, rows: [], error: null },
    ],
    errors: [],
    last_poll: "2026-12-16T10:00:00Z",
  });

  it("finds the newest row by id and the state it implies", () => {
    expect(newestRow(s.watches[0])?.id).toBe(7);
    expect(rowState(s.watches[0])).toBe("failed");
    expect(rowState(s.watches[1])).toBeUndefined();
    expect(newestRow(s.watches[1])).toBeUndefined();
    expect(rowState({ ...s.watches[0], icon_state: "deployed" })).toBe("deployed");
  });

  it("lists primary watches and finds a pipeline", () => {
    expect(primaryWatches(s).map((w) => w.id)).toEqual(["a"]);
    expect(findPipeline(s, "a", 3)?.state).toBe("running");
    expect(findPipeline(s, "a", 99)).toBeUndefined();
    expect(findPipeline(s, "nope", 3)).toBeUndefined();
  });

  it("finds a job by its URL in a parent's jobs or any bridge, however deep", () => {
    const jobUrl = (id: number) => `https://gitlab.example/p/-/jobs/${id}`;
    const bridge = (name: string, jobs: Record<string, unknown>[], bridges: Record<string, unknown>[] = []) => ({ name, status: "running", verdict: "running", verdict_jobs: [], jobs, bridges });
    const deep = snapshot({
      icon_state: "running",
      watches: [
        { id: "a", role: "primary", icon_state: "running", rows: [row({ id: 1 })], error: null },
        {
          id: "b",
          role: "secondary",
          icon_state: null,
          rows: [row({ id: 2, parent_jobs: [job({ id: 3, web_url: jobUrl(3) })], bridges: [bridge("x", [], [bridge("y", [job({ id: 5, class: "live", web_url: jobUrl(5) })])])] })],
          error: null,
        },
      ],
      errors: [],
      last_poll: "2026-12-16T10:00:00Z",
    });
    expect([findJob(deep, jobUrl(3))?.id, findJob(deep, jobUrl(5))?.class, findJob(deep, jobUrl(9))]).toEqual([3, "live", undefined]);
  });

  it("names a watch in the snapshot's errors as it is shown, and leaves every other error alone", () => {
    const [a, b] = s.watches;
    const failing = { ...s, watches: [{ ...a, name: "Website", error: "503" }, { ...b, error: "404" }], errors: ["a: 503", "b: 404", "a: 500", "cannot start"] };
    expect(errorLines(failing)).toEqual(["Website: 503", "b: 404", "a: 500", "cannot start"]);
  });

  it("offers watches to wait on only when the CLI would not choose", () => {
    expect(waitCandidates(s)).toEqual([]);
    const two = { ...s, watches: s.watches.map((w) => ({ ...w, role: "primary" as const })) };
    expect(waitCandidates(two)).toEqual(two.watches);
    const none = { ...s, watches: s.watches.map((w) => ({ ...w, role: "secondary" as const })) };
    expect(waitCandidates(none)).toEqual(none.watches);
    expect(waitCandidates({ ...s, watches: [s.watches[1]] })).toEqual([]);
  });

  it("finds the first failure: parent jobs first, then bridges depth first, a failure line winning", () => {
    const p = pipeline(
      row({
        parent_jobs: [job({ id: 1, name: "lint", class: "blocking_failure", failure: null }), job({ id: 2, name: "ok" })],
        bridges: [
          {
            name: "trigger:web",
            status: "failed",
            verdict: "failed",
            verdict_jobs: ["deep"],
            jobs: [job({ id: 3, name: "warn", class: "warning_failure", failure: "tolerated" })],
            bridges: [{ name: "child", status: "failed", verdict: "failed", verdict_jobs: [], jobs: [job({ id: 4, name: "deep", class: "blocking_failure", failure: "src/a.ts:3: boom" })] }],
          },
        ],
      }),
      "p",
    );
    expect(firstFailure(p)).toMatchObject({ job: { name: "deep", failure: "src/a.ts:3: boom" }, where: "child" });
    const noLine = pipeline(row({ parent_jobs: [job({ id: 1, name: "lint", class: "blocking_failure" })] }), "p");
    expect(firstFailure(noLine)).toMatchObject({ job: { name: "lint" }, where: "" });
    expect(firstFailure(pipeline(row(), "p"))).toBeUndefined();
  });
});
