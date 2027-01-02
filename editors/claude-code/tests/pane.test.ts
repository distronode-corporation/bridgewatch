// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the pane says about a snapshot, line by line; register.test.tsx has the drawing of it.

import { expect, test } from "claude-code/testing";

import { type Line, LOG_LINES, type LogView, MAX_LINES, type PaneState, type Trouble, logView, missedDeploy, problemLines, snapshotLines } from "../hooks/pane";
import { type Snapshot, logTail, snapshot } from "../shared/snapshot";
import { INVENTED, NOW, SERVER, before, bridge, failed, job, row, snapshotOf, watch } from "./data";

const state = (over: Partial<PaneState> = {}): PaneState => ({ now: NOW, received: NOW, toggled: new Map(), logs: new Map(), ...over });
const open = (...keys: string[]): Partial<PaneState> => ({ toggled: new Map(keys.map((k) => [k, true])) });
const WATCH = "watch:web-main";
const read = (...args: Parameters<typeof snapshotOf>): Snapshot => snapshot(snapshotOf(...args));

/** The lines as one text: two spaces per column, the tone after the sign. */
const say = (lines: Line[]): string[] =>
  lines.map((l) => {
    const at = " ".repeat(l.depth);
    switch (l.kind) {
      case "fold":
        return `${at}${l.open ? "▾" : "▸"} ${l.mark.sign} ${l.name}: ${l.words} (${l.mark.tone})`;
      case "item":
        return `${at}${l.mark.sign} ${l.name}: ${l.words} (${l.mark.tone})`;
      case "text":
        return `${at}${l.text}${l.tone === null ? "" : ` (${l.tone})`}`;
      case "links":
        return `${at}${l.links.map((k) => `[${k.label}](${k.url.replace(SERVER, "")})`).join(" ")}`;
    }
  });
const shown = (w: Record<string, unknown>, over: Partial<PaneState> = {}): string[] => say(snapshotLines(read([w]), state(over)));

const TITLE = "    Answer the health check before the cache is warm (quiet)";
const UNDER = "    main · 3f2a91c · push · 4m ago (quiet)";
const LINKS = "    [Open pipeline #318](/octo/web/-/pipelines/4821) [Open commit](/octo/web/-/commit/3f2a91c0d4e5b6a7980123456789abcdef012345)";

// Each verdict: the first line of the watch, and whether it opens by itself.
for (const [verdict, over, first] of [
  ["running", { state: "running", deploy: "in_progress", live: true }, "▸ ● web-main: running (busy)"],
  ["running, with the time it usually takes", { state: "running", deploy: "in_progress", eta: { typical_secs: 540, elapsed_secs: 300 } }, "▸ ● web-main: running, about 4m left (busy)"],
  ["failed", { state: "failed", deploy: "failed" }, "▾ ✗ web-main: failed (bad)"],
  ["deployed", {}, "▸ ✓ web-main: deployed (good)"],
  ["green, and no pipeline of it had a deploy", { state: "succeeded_no_deploy", deploy: "absent" }, "▸ ○ web-main: passed, no deploy seen (quiet)"],
  ["deployed, and something failed", { state: "deployed_with_failure" }, "▾ ! web-main: deployed, and something failed (warn)"],
  ["waiting at a gate", { state: "parked_gate", deploy: "absent" }, "▸ ‖ web-main: waiting at a manual gate (warn)"],
  ["canceled", { state: "canceled", deploy: "canceled" }, "▸ – web-main: canceled (quiet)"],
  ["unknown", { state: "a_state_of_tomorrow" }, "▸ ? web-main: no verdict (quiet)"],
] as const) {
  test(`a watch that is ${verdict}`, () => {
    const lines = shown(watch({ rows: [row(over)] }));
    expect(lines.slice(0, 2)).toEqual([first, UNDER]);
    expect(lines.length).toBe(first.startsWith("▾") ? 4 : 2);
  });
}

test("green where a deploy was expected looks different, and says which pipeline had one", () => {
  const green = { state: "succeeded_no_deploy", deploy: "absent" };
  const rows = [row({ id: 4822, iid: 319, ...green }), row({ id: 4821, iid: 318, sha7: "0a1b2c3" }), row({ id: 4820, iid: 317 })];
  // The order of the rows says nothing: the highest id is the newest.
  for (const some of [rows, [...rows].reverse()]) expect(shown(watch({ rows: some }))[0]).toBe("▸ ○ web-main: passed, but nothing was deployed (warn)");
  expect(shown(watch({ rows }), open(WATCH)).slice(2, 4)).toEqual([TITLE, "    Pipeline #318 (0a1b2c3) of this watch had a deploy, this one has none. (warn)"]);
  // A deploy that failed or was canceled was one too.
  expect(shown(watch({ rows: [rows[0]!, row({ id: 1, state: "failed", deploy: "failed" })] }))[0]).toContain("but nothing was deployed");
  // Nowhere a deploy: that says neither that one is missing nor that none was expected.
  expect(shown(watch({ rows: [rows[0]!, row({ id: 1, ...green })] }), open(WATCH)).join("\n")).not.toContain("nothing");
  // Nowhere a deploy, or the newest has one: no pipeline to name.
  for (const some of [[rows[0]!, row({ id: 1, ...green })], [row({ id: 9 }), rows[1]!], []]) expect(missedDeploy(read([watch({ rows: some })]).watches[0]!)).toBe(undefined);
});

test("a watch without a pipeline, and one that could not be read", () => {
  expect(shown(watch({ rows: [] }))).toEqual(["▸ ? web-main: no pipeline yet (quiet)"]);
  expect(shown(watch({ rows: [], error: "GitLab answered 502" }), open(WATCH))).toEqual(["▾ ? web-main: no verdict (quiet)", "    GitLab answered 502 (warn)"]);
  // The pipelines of before stay, next to the reason.
  expect(shown(watch({ error: "GitLab answered 502" }))).toEqual(["▸ ✓ web-main: deployed (good)", UNDER, "    GitLab answered 502 (warn)"]);
  // The account is named when the CLI named it.
  expect(shown(watch({ rows: [], error: 'account "work" is not signed in to GitLab: run bridgewatch auth login --account work' }))).toEqual([
    "▸ ? web-main: no verdict (quiet)",
    "    The account work is not signed in. In a terminal: (warn)",
    "    bridgewatch auth login --account work",
  ]);
  expect(shown(watch({ rows: [], error: 'sign-in of account "work" has expired or was revoked' }))).toEqual([
    "▸ ? web-main: no verdict (quiet)",
    "    An account is not signed in. In a terminal: (warn)",
    "    bridgewatch auth login --account <name>",
  ]);
});

test("a watch is called by its name, and one without a branch's details says what there is", () => {
  const lines = shown(watch({ name: "Web, production", rows: [row({ source: null, created_at: null, title: null, web_url: null, iid: null })] }), open(WATCH));
  expect(lines).toEqual(["▾ ✓ Web, production: deployed (good)", "    main · 3f2a91c (quiet)"]);
});

test("errors of no watch come first, a watch's own once, and a token in one is taken out", () => {
  const lines = say(snapshotLines(read([watch({ error: "GitLab answered 502" })], ["web-main: GitLab answered 502", `history: disk full, token=${INVENTED}`]), state()));
  expect(lines[0]).toBe("history: disk full, token= [redacted] (warn)");
  expect(lines.filter((l) => l.includes("502"))).toEqual(["    GitLab answered 502 (warn)"]);
  expect(say(snapshotLines(read([]), state()))).toEqual(["No watch is configured. (quiet)"]);
});

test("a failed pipeline: its failed jobs, then the bridges, the failing ones first", () => {
  const rows = [
    failed({
      parent_jobs: [job({ id: 1, name: "lint", failure: null, started_at: null, finished_at: null, duration: null }), job({ id: 2, name: "build", class: "passed" })],
      bridges: [
        bridge({ name: "docs" }),
        bridge({ name: "waits", verdict: "awaiting_gate", verdict_jobs: ["approve", "sign"] }),
        bridge({ name: "deploy", verdict: "passed_with_warnings", bridges: [bridge({ name: "smoke", verdict: "running", jobs: [job({ id: 3, name: "flaky", class: "warning_failure" })] })] }),
      ],
    }),
  ];
  expect(shown(watch({ rows }))).toEqual([
    "▾ ✗ web-main: failed (bad)",
    UNDER,
    TITLE,
    "    ▸ ✗ lint: failed (bad)",
    "    ! deploy: passed with warnings (warn)",
    "      ● smoke: running (busy)",
    "        ▸ ! flaky: failed, allowed to fail, 3m 07s (warn)",
    "            AssertionError: expected 200, got 503",
    "    ✓ docs: passed (good)",
    "    ‖ waits: awaiting gate: approve, sign (warn)",
    LINKS,
  ]);
  // Closed by hand, and it stays closed.
  expect(shown(watch({ rows }), { toggled: new Map([[WATCH, false]]) })).toHaveLength(2);
});

test("a pipeline at a gate names the jobs that wait for a person", () => {
  const rows = [row({ state: "parked_gate", deploy: "absent", parent_jobs: [job({ id: 1, name: "release", class: "gate" }), job({ id: 2, name: "build", class: "passed" })] })];
  expect(shown(watch({ rows }), open(WATCH)).slice(3)).toEqual(["    ‖ release: manual (warn)", LINKS]);
});

test("a job opens to its log", () => {
  const rows = [failed()];
  const key = `${WATCH}/job:501`;
  const job501 = (over: Partial<PaneState> = {}): string[] => {
    const lines = shown(watch({ rows }), over);
    return lines.slice(4, lines.indexOf("    ✓ docs: passed (good)"));
  };
  const opened = (log?: LogView): Partial<PaneState> => ({ ...open(key), logs: new Map(log === undefined ? [] : [[key, log]]) });
  const failure = "          AssertionError: expected 200, got 503";
  const link = "          [Open job](/octo/web/-/jobs/501)";
  const fold = (sign: string): string => `      ${sign} ✗ unit tests: failed, 3m 07s (bad)`;
  expect(job501()).toEqual([fold("▸"), failure]);
  expect(job501(opened())).toEqual([fold("▾"), failure, link]);
  expect(job501(opened({ kind: "reading" }))).toEqual([fold("▾"), failure, "          Reading the log… (quiet)", link]);
  expect(job501(opened({ kind: "none" }))).toEqual([fold("▾"), failure, "          The log could not be read. (quiet)", link]);
  expect(job501(opened({ kind: "lines", lines: ["one", "two"], fromFailure: true }))).toEqual([fold("▾"), "          one", "          two", link]);
  expect(job501(opened({ kind: "lines", lines: ["one"], fromFailure: false }))).toEqual([fold("▾"), "          The end of the log: (quiet)", "          one", link]);
});

test("a link is opened only on a server of its own watch's account", () => {
  const links = (account: string | undefined, origins: Record<string, string[]> | undefined): string[] =>
    snapshotLines(snapshot({ ...snapshotOf([watch({ rows: [failed()], account })]), origins }), state(open(`${WATCH}/job:501`))).flatMap((l) => (l.kind === "links" ? l.links.map((k) => k.label) : []));
  const both = { work: ["https://api.example.com", SERVER], home: ["https://github.com"] };
  expect(links("work", both)).toEqual(["Open job", "Open pipeline #318", "Open commit"]);
  // A server somebody configured, but not for this watch.
  expect(links("home", both)).toEqual([]);
  expect(links("gone", both)).toEqual([]);
  expect(links(undefined, both)).toEqual([]);
  // A CLI that names no servers.
  expect(links("work", undefined)).toEqual([]);
});

test("a job that is listed twice is one line, so every line has a key of its own", () => {
  const twice = bridge({ name: "deploy", verdict: "failed", jobs: [job(), job()], bridges: [bridge({ verdict: "failed", jobs: [job()] })] });
  const lines = snapshotLines(read([watch({ rows: [failed({ parent_jobs: [job()], bridges: [twice] })] }), watch({ id: "other", rows: [failed()] })]), state());
  const keys = lines.flatMap((l) => (l.kind === "fold" ? [l.key] : l.kind === "links" ? l.links.map((k) => k.key) : []));
  expect(new Set(keys).size).toBe(keys.length);
  expect(keys.filter((k) => k.includes("/job:"))).toEqual([`${WATCH}/job:501`, "watch:other/job:501"]);
});

test("a pipeline with very many jobs is cut, and says by how much; deep bridges stay on the screen", () => {
  const jobs = Array.from({ length: MAX_LINES + 5 }, (_, i) => job({ id: i + 1, failure: null }));
  const lines = shown(watch({ rows: [failed({ parent_jobs: jobs, bridges: [] })] }));
  expect(lines).toHaveLength(3 + MAX_LINES + 2);
  expect(lines.at(-2)).toBe("    5 more lines: open the pipeline to see them. (quiet)");
  let deep = bridge({ name: "b0" });
  for (let i = 1; i < 30; i += 1) deep = bridge({ name: `b${i}`, bridges: [deep] });
  const depths = snapshotLines(read([watch({ rows: [failed({ bridges: [deep] })] })]), state()).map((l) => l.depth);
  expect(Math.max(...depths)).toBe(12);
});

test("the ages go on without a new snapshot", () => {
  const w = watch({ rows: [row({ state: "running", deploy: "in_progress", created_at: before(59), eta: { typical_secs: 600, elapsed_secs: 540 } })] });
  expect(shown(w, { now: NOW + 120_000 })).toEqual(["▸ ● web-main: running, 1m over (busy)", "    main · 3f2a91c · push · 1h ago (quiet)"]);
});

const problem = (p: Trouble): string[] => say(problemLines(p));

test("what is missing, and how to get it", () => {
  expect(problem({ kind: "missing", configured: null })).toEqual([
    "The bridgewatch CLI was not found. (warn)",
    "This pane shows what it reads. Install it in a terminal:",
    "npm install -g bridgewatch",
    "Other ways: (quiet)",
    "github.com/distronode-corporation/bridgewatch#install (quiet)",
  ]);
  const signIn = (account: string | null): string[] => problem({ kind: "not_signed_in", account, message: "error: not signed in" });
  expect(signIn("work")).toEqual([
    "An account is not signed in. (warn)",
    "error: not signed in (quiet)",
    "Sign in, in a terminal:",
    "bridgewatch auth login --account work",
    "github.com/distronode-corporation/bridgewatch/blob/main/docs/setup.md (quiet)",
  ]);
  expect(signIn(null)).toContain("bridgewatch auth login --account <name>");
  expect(problem({ kind: "config", message: "error: no configuration file found" })).toEqual([
    "bridgewatch has no configuration it can use. (warn)",
    "error: no configuration file found (quiet)",
    "Check it in a terminal:",
    "bridgewatch config validate",
    "A first configuration: (quiet)",
    "github.com/distronode-corporation/bridgewatch#quick-start (quiet)",
  ]);
  const long = Array.from({ length: 9 }, (_, i) => `error ${i} \u001b[31mglpat-inventedinvented`).join("\n");
  const stopped = problem({ kind: "failed", code: 70, message: long });
  expect(stopped).toHaveLength(8);
  expect(stopped[1]).toBe("error 0 [redacted] (quiet)");
  expect(stopped.at(-1)).toBe("It is started again by itself. (quiet)");
});

test("a CLI that is too old for the pane", () => {
  expect(problem({ kind: "old", needs: "9.8.7" })).toEqual([
    "The bridgewatch CLI is too old for this pane. (warn)",
    "It needs version 9.8.7 or newer. Update it in a terminal:",
    "npm install -g bridgewatch@latest",
    "Other ways: (quiet)",
    "github.com/distronode-corporation/bridgewatch#install (quiet)",
  ]);
  expect(problem({ kind: "old", needs: null })[1]).toBe("It needs the version of this plugin. Update it in a terminal:");
});

test("an update that cannot be read", () => {
  expect(problem({ kind: "unreadable" })).toEqual([
    "The last update could not be read. (warn)",
    "The next one that can be is shown by itself. (quiet)",
    "If this stays, update the CLI and this plugin to the same version. (quiet)",
  ]);
});

const log = (...lines: string[]): ReturnType<typeof logTail> => logTail({ lines, truncated: false });

test("a log is shown from its first failing line on, and only a few lines of it are kept", () => {
  const many = Array.from({ length: 50 }, (_, i) => `line ${i}`);
  expect(logView(log("before", ...many), " line 0 ")).toEqual({ kind: "lines", lines: many.slice(0, LOG_LINES), fromFailure: true });
  // The line is not in what was read, or there is none: the end, without its empty lines.
  for (const failure of ["something else", "", "  ", null]) expect(logView(log(...many, "", " "), failure)).toEqual({ kind: "lines", lines: many.slice(-LOG_LINES), fromFailure: false });
  expect(logView(log("", " ", "\u001b[0m"), null)).toEqual({ kind: "none" });
  expect(logView(log(), "line")).toEqual({ kind: "none" });
});

test("a token in a log is taken out, also one with a colour in the middle of it", () => {
  expect(logView(log("fatal: glpat-invented\u001b[31minvented0123", "PRIVATE-TOKEN: inventedinvented"), "fatal")).toEqual({ kind: "lines", lines: ["fatal: [redacted]", "PRIVATE-TOKEN: [redacted]"], fromFailure: true });
});
