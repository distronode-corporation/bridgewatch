// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the pane says, as plain data: one entry per watch for its newest pipeline, and, once
// it is open, its bridges, its failed jobs and where they failed. register.tsx only turns
// these lines into elements. Every text that comes from outside goes through `plain` here.

import { type Problem, INSTALL_URL, SETUP_URL, SIGN_IN_URL, redact, signInProblem } from "../shared/problems";
import { type BridgeView, type IconState, type JobView, type LogTail, type PipelineView, type Snapshot, type WatchView, newestRow, originsOf, rowState, watchLabel } from "../shared/snapshot";
import { STATE_WORDS, age, bridgeState, etaRemaining, etaWords, formatDuration, jobSeconds, verdictWords } from "../shared/words";
import { commitUrl, pageUrl } from "./links";
import { MAX_TEXT, plain } from "./text";

/** What a colour says. register.tsx names the theme colour of each, so light and dark follow the person's theme. */
export type Tone = "good" | "bad" | "warn" | "busy" | "quiet";
/** A state's sign. It is never alone: the words are beside it, for who sees no colour. */
export type Mark = { sign: string; tone: Tone };

/** A line of the pane; `depth` is the column it starts in. */
export type Line =
  /** Opens and closes what is under it. A failed job says where its log is, whose sign-in reads it, and the line it failed with. */
  | { kind: "fold"; key: string; depth: number; open: boolean; mark: Mark; name: string; words: string; job: (Pick<JobView, "web_url" | "failure"> & { account: string | null }) | null }
  | { kind: "item"; depth: number; mark: Mark; name: string; words: string }
  | { kind: "text"; depth: number; text: string; tone: Tone | null }
  | { kind: "links"; depth: number; links: { key: string; label: string; url: string }[] };

/**
 * Why there are no verdicts, or none that are current: what the CLI says of itself, or
 *   old         it does not know what this plugin asks of it; `needs` is the version that does
 *   unreadable  an update this plugin cannot read
 */
export type Trouble = Problem | { kind: "old"; needs: string | null } | { kind: "unreadable" };

/** The lines read from a failed job's log. */
export type LogView = { kind: "reading" } | { kind: "lines"; lines: string[]; fromFailure: boolean } | { kind: "none" };

export type PaneState = {
  /** The time now, and when the snapshot arrived, in milliseconds. */
  now: number;
  received: number;
  /** What the person opened or closed by hand, by a line's key. */
  toggled: ReadonlyMap<string, boolean>;
  /** The logs read so far, by the key of the job's line. */
  logs: ReadonlyMap<string, LogView>;
};
/** The same for one watch, with its account and the servers its links may go to. */
type WatchState = PaneState & { account: string | null; origins: readonly string[] };

/** The longest name of a watch, a job or a bridge. */
const MAX_NAME = 80;
/** How many lines of a job's log are shown. */
export const LOG_LINES = 8;
/** How many lines one watch may take; a pipeline with more says so. */
export const MAX_LINES = 120;

/** Bridges in bridges move no further to the right than this. */
const MAX_DEPTH = 12;

const MARKS: Record<IconState, Mark> = {
  deployed: { sign: "✓", tone: "good" },
  succeeded_no_deploy: { sign: "○", tone: "quiet" },
  deployed_with_failure: { sign: "!", tone: "warn" },
  failed: { sign: "✗", tone: "bad" },
  running: { sign: "●", tone: "busy" },
  parked_gate: { sign: "‖", tone: "warn" },
  canceled: { sign: "–", tone: "quiet" },
  unknown: { sign: "?", tone: "quiet" },
};
/** Green without a deploy, and nothing shows whether one was expected. */
const NO_DEPLOY = "passed, no deploy seen";
const PASSED: Mark = { sign: "✓", tone: "good" };
/** Green, and the deploy this watch normally has is not in it. */
const MISSED: Mark = { sign: "○", tone: "warn" };
/** The states that open by themselves: there is something to read. */
const NEWS = new Set<IconState | undefined>(["failed", "deployed_with_failure"]);
const FAILED_JOBS = new Set(["blocking_failure", "warning_failure"]);

/** A message or a line of a log: as {@link plain}, and with anything shaped like a token taken out of the cleaned text. */
const message = (text: string): string => plain(redact(plain(text, MAX_TEXT * 10)));
const number = (p: PipelineView): string => `#${p.iid ?? p.id}`;
const words = (parts: (string | null)[], between: string): string => parts.filter((p) => p !== null && p !== "").join(between);

/**
 * Another pipeline of this watch that had a deploy, when the newest is green without one.
 * None can mean two things: the watch never deploys, or its deploys have been missing for as
 * long as the snapshot goes back. The snapshot does not say which, so neither does the pane
 * ({@link NO_DEPLOY}). Once the CLI has a field for it, "nothing to deploy" can be said where
 * it is known.
 */
export function missedDeploy(w: WatchView): PipelineView | undefined {
  const newest = newestRow(w);
  return rowState(w) === "succeeded_no_deploy" ? w.rows.find((r) => r.id !== newest?.id && r.deploy !== "absent") : undefined;
}

function stateWords(w: WatchView, newest: PipelineView | undefined, o: PaneState): string {
  const state = rowState(w);
  if (state === undefined) return w.error === null ? "no pipeline yet" : STATE_WORDS.unknown;
  if (state === "succeeded_no_deploy") return missedDeploy(w) === undefined ? NO_DEPLOY : "passed, but nothing was deployed";
  const eta = state === "running" ? (newest?.eta ?? null) : null;
  return words([STATE_WORDS[state], eta === null ? null : etaWords(etaRemaining(eta, o.now - o.received))], ", ");
}

/** A failed job: the first failing line is always there, and opening it shows what the log says from there. */
function jobLines(j: JobView, where: string, depth: number, o: WatchState): Line[] {
  const key = `${where}/job:${j.id}`;
  const open = o.toggled.get(key) ?? false;
  const seconds = jobSeconds(j, o.now);
  const tolerated = j.class === "warning_failure";
  const lines: Line[] = [
    {
      kind: "fold",
      key,
      depth,
      open,
      mark: tolerated ? MARKS.deployed_with_failure : MARKS.failed,
      name: plain(j.name, MAX_NAME),
      words: words([tolerated ? "failed, allowed to fail" : "failed", seconds === null ? null : formatDuration(seconds)], ", "),
      job: { web_url: j.web_url, failure: j.failure, account: o.account },
    },
  ];
  const text = (t: string, tone: Tone | null): number => lines.push({ kind: "text", depth: depth + 4, text: t, tone });
  const log = open ? o.logs.get(key) : undefined;
  if (log?.kind === "lines") {
    if (!log.fromFailure) text("The end of the log:", "quiet");
    for (const l of log.lines) text(l, null);
  } else {
    if (j.failure !== null) text(message(j.failure), null);
    if (log !== undefined) text(log.kind === "reading" ? "Reading the log…" : "The log could not be read.", "quiet");
  }
  const url = open ? pageUrl(j.web_url, o.origins) : null;
  if (url !== null) lines.push({ kind: "links", depth: depth + 4, links: [{ key: `${key}/open`, label: "Open job", url }] });
  return lines;
}

const holdsFailure = (b: BridgeView): boolean => bridgeState(b.verdict) === "failed" || b.jobs.some((j) => FAILED_JOBS.has(j.class)) || b.bridges.some(holdsFailure);

/** The failed jobs, then the bridges, the ones with a failure in them first. */
function insideLines(jobs: JobView[], bridges: BridgeView[], where: string, depth: number, o: WatchState, seen: Set<number>): Line[] {
  const lines: Line[] = [];
  for (const j of jobs) {
    // One line per job, however often the snapshot lists it: a line's key is given once.
    if (!FAILED_JOBS.has(j.class) || seen.has(j.id)) continue;
    seen.add(j.id);
    lines.push(...jobLines(j, where, depth, o));
  }
  for (const b of [...bridges.filter(holdsFailure), ...bridges.filter((x) => !holdsFailure(x))]) {
    const names = b.verdict_jobs.length === 0 ? "" : `: ${b.verdict_jobs.join(", ")}`;
    lines.push({ kind: "item", depth, mark: b.verdict === "passed" ? PASSED : MARKS[bridgeState(b.verdict)], name: plain(b.name, MAX_NAME), words: plain(`${verdictWords(b.verdict)}${names}`) });
    lines.push(...insideLines(b.jobs, b.bridges, where, Math.min(depth + 2, MAX_DEPTH), o, seen));
  }
  return lines;
}

function openLines(w: WatchView, p: PipelineView, where: string, o: WatchState): Line[] {
  const lines: Line[] = [];
  if (p.title !== null) lines.push({ kind: "text", depth: 4, text: plain(p.title), tone: "quiet" });
  const earlier = missedDeploy(w);
  if (earlier !== undefined) lines.push({ kind: "text", depth: 4, text: plain(`Pipeline ${number(earlier)} (${earlier.sha7}) of this watch had a deploy, this one has none.`), tone: "warn" });
  if (p.state === "parked_gate") {
    for (const j of p.parent_jobs) if (j.class === "gate") lines.push({ kind: "item", depth: 4, mark: MARKS.parked_gate, name: plain(j.name, MAX_NAME), words: "manual" });
  }
  const inside = insideLines(p.parent_jobs, p.bridges, where, 4, o, new Set());
  lines.push(...inside.slice(0, MAX_LINES));
  if (inside.length > MAX_LINES) lines.push({ kind: "text", depth: 4, text: `${inside.length - MAX_LINES} more lines: open the pipeline to see them.`, tone: "quiet" });
  const page = pageUrl(p.web_url, o.origins);
  const commit = commitUrl(page, p.sha);
  const links = [
    { key: `${where}/pipeline`, label: `Open pipeline ${number(p)}`, url: page },
    { key: `${where}/commit`, label: "Open commit", url: commit },
  ].flatMap((l) => (l.url === null ? [] : [{ ...l, url: l.url }]));
  if (links.length > 0) lines.push({ kind: "links", depth: 4, links });
  return lines;
}

/** Everything the snapshot says: errors that belong to no watch, then the watches in the order of the configuration. */
export function snapshotLines(s: Snapshot, o: PaneState): Line[] {
  const own = new Set(s.watches.map((w) => `${w.id}: ${w.error}`));
  const lines: Line[] = s.errors.filter((e) => !own.has(e)).map((e) => ({ kind: "text", depth: 0, text: message(e), tone: "warn" }));
  if (s.watches.length === 0) lines.push({ kind: "text", depth: 0, text: "No watch is configured.", tone: "quiet" });
  for (const w of s.watches) {
    const key = `watch:${plain(w.id)}`;
    const p = newestRow(w);
    const state = rowState(w);
    const open = o.toggled.get(key) ?? NEWS.has(state);
    lines.push({ kind: "fold", key, depth: 0, open, mark: missedDeploy(w) === undefined ? MARKS[state ?? "unknown"] : MISSED, name: plain(watchLabel(w), MAX_NAME), words: stateWords(w, p, o), job: null });
    if (p !== undefined) lines.push({ kind: "text", depth: 4, text: plain(words([p.ref, p.sha7, p.source === null ? null : verdictWords(p.source), age(p.created_at, o.now)], " · ")), tone: "quiet" });
    if (w.error !== null) for (const l of errorLines(w.error)) lines.push({ ...l, depth: 4 });
    if (open && p !== undefined) lines.push(...openLines(w, p, key, { ...o, account: w.account, origins: originsOf(s, w.account) ?? [] }));
  }
  return lines;
}

/** A watch that could not be read: why, or the sign-in it needs. */
function errorLines(error: string): (Line & { kind: "text" })[] {
  const p = signInProblem(error);
  if (p?.kind !== "not_signed_in") return [{ kind: "text", depth: 0, text: message(error), tone: "warn" }];
  return [
    { kind: "text", depth: 0, text: `${p.account === null ? "An account" : `The account ${p.account}`} is not signed in. In a terminal:`, tone: "warn" },
    { kind: "text", depth: 0, text: signIn(p.account), tone: null },
  ];
}

/** An address to read and type: without the part every address has, it fits the width of a pane. */
const address = (url: string): string => url.replace("https://", "");

const signIn = (account: string | null): string => `bridgewatch auth login --account ${account ?? "<name>"}`;

/** What is missing, and how to get it. */
export function problemLines(p: Trouble): Line[] {
  const text = (t: string, tone: Tone | null = null): Line => ({ kind: "text", depth: 0, text: t, tone });
  const said = "message" in p ? p.message.split("\n").slice(0, 6).map((l) => text(message(l), "quiet")) : [];
  switch (p.kind) {
    case "missing":
      return [
        text("The bridgewatch CLI was not found.", "warn"),
        text("This pane shows what it reads. Install it in a terminal:"),
        text("npm install -g bridgewatch"),
        text("Other ways:", "quiet"),
        text(address(INSTALL_URL), "quiet"),
      ];
    case "not_signed_in":
      return [text("An account is not signed in.", "warn"), ...said, text("Sign in, in a terminal:"), text(signIn(p.account)), text(address(SIGN_IN_URL), "quiet")];
    case "config":
      return [text("bridgewatch has no configuration it can use.", "warn"), ...said, text("Check it in a terminal:"), text("bridgewatch config validate"), text("A first configuration:", "quiet"), text(address(SETUP_URL), "quiet")];
    case "old":
      return [
        text("The bridgewatch CLI is too old for this pane.", "warn"),
        text(`It needs ${p.needs === null ? "the version of this plugin" : `version ${plain(p.needs, MAX_NAME)} or newer`}. Update it in a terminal:`),
        text("npm install -g bridgewatch@latest"),
        text("Other ways:", "quiet"),
        text(address(INSTALL_URL), "quiet"),
      ];
    case "unreadable":
      return [
        text("The last update could not be read.", "warn"),
        text("The next one that can be is shown by itself.", "quiet"),
        text("If this stays, update the CLI and this plugin to the same version.", "quiet"),
      ];
    case "failed":
      return [text("bridgewatch stopped.", "warn"), ...said, text("It is started again by itself.", "quiet")];
  }
}

/**
 * The lines to show of a failed job's log: from its first failing line on, or the end of the
 * log when that line is not in what was read. Only these are kept.
 */
export function logView(tail: LogTail, failure: string | null): LogView {
  const wanted = failure?.trim() ?? "";
  const at = wanted === "" ? -1 : tail.lines.findIndex((l) => l.includes(wanted));
  const from = at === -1 ? tail.lines.filter((l) => l.trim() !== "").slice(-LOG_LINES) : tail.lines.slice(at, at + LOG_LINES);
  const lines = from.map((l) => message(l)).filter((l) => l !== "");
  return lines.length === 0 ? { kind: "none" } : { kind: "lines", lines, fromFailure: at !== -1 };
}
