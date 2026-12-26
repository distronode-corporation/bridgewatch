// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What each state looks like: a codicon, a colour and words. Pure data and functions,
// so the status bar, the tree and the tests all read the same table.

import type { Problem } from "./cli";
import { type Eta, type IconState, type JobStep, type JobView, type PipelineView, type Snapshot, errorLines, newestRow, primaryWatches, watchLabel } from "./snapshot";

export type Look = {
  /** A codicon id, as `$(id)` takes it. */
  icon: string;
  /** A theme colour id for the icon in the tree, or none. */
  color: string | null;
  /** Words for the state, lower case. */
  words: string;
  /** The status bar background: only the two states that need attention get one. */
  background: "error" | "warning" | null;
};

export const LOOKS: Record<IconState, Look> = {
  deployed: { icon: "rocket", color: "testing.iconPassed", words: "deployed", background: null },
  succeeded_no_deploy: { icon: "pass", color: "testing.iconPassed", words: "passed, nothing to deploy", background: null },
  deployed_with_failure: { icon: "warning", color: "list.warningForeground", words: "deployed, and something failed", background: "warning" },
  failed: { icon: "error", color: "testing.iconFailed", words: "failed", background: "error" },
  running: { icon: "sync~spin", color: null, words: "running", background: null },
  parked_gate: { icon: "debug-pause", color: "list.warningForeground", words: "waiting at a manual gate", background: null },
  canceled: { icon: "circle-slash", color: "disabledForeground", words: "canceled", background: null },
  unknown: { icon: "question", color: "disabledForeground", words: "no verdict", background: null },
};

/** Statuses of a job that has not started, so it has no log to read. */
const NOT_STARTED = new Set(["created", "pending", "waiting_for_resource", "preparing", "manual", "scheduled", "skipped", "canceled", "queued", "waiting"]);

/** Whether a job has run (or is running), and so has a log: it has a start time, or a status that says it got going. */
export function jobRan(j: Pick<JobView, "status" | "started_at">): boolean {
  return j.started_at !== null || !NOT_STARTED.has(j.status);
}

/**
 * A job's look by its class (`JobClass`), in the style of GitLab Workflow's job rows:
 * one codicon, colour and status words per class, the not-built ones told apart by
 * their status.
 */
export function jobLook(j: Pick<JobView, "class" | "status">): Look {
  const words = j.status.replaceAll("_", " ");
  const look = (icon: string, color: string | null, w: string): Look => ({ icon, color, words: w, background: null });
  switch (j.class) {
    case "passed":
      return look("pass", "testing.iconPassed", "passed");
    case "live":
      return look("sync~spin", null, words);
    case "blocking_failure":
      return look("error", "testing.iconFailed", "failed");
    case "warning_failure":
      return look("warning", "list.warningForeground", "failed, allowed to fail");
    case "gate":
      return look("debug-pause", "list.warningForeground", "manual");
    case "not_built":
      return look(j.status === "skipped" ? "debug-step-over" : "circle-slash", "disabledForeground", words);
    default:
      return look("question", "disabledForeground", words);
  }
}

/** A GitHub step's look, from its `status` and `conclusion`. */
export function stepLook(s: Pick<JobStep, "status" | "conclusion">): Look {
  const look = (icon: string, color: string | null, words: string): Look => ({ icon, color, words, background: null });
  if (s.status === "in_progress") return look("sync~spin", null, "running");
  if (s.status !== "completed") return look("clock", "disabledForeground", s.status.replaceAll("_", " "));
  switch (s.conclusion) {
    case "success":
      return look("pass", "testing.iconPassed", "passed");
    case "failure":
    case "timed_out":
    case "startup_failure":
      return look("error", "testing.iconFailed", s.conclusion === "failure" ? "failed" : s.conclusion.replaceAll("_", " "));
    // As the core classifies a conclusion (status.rs): stale is a skip, action_required a manual gate.
    case "skipped":
    case "stale":
      return look("debug-step-over", "disabledForeground", "skipped");
    case "action_required":
      return look("debug-pause", "list.warningForeground", "waiting for approval");
    case "cancelled":
      return look("circle-slash", "disabledForeground", "canceled");
    default:
      return look("question", "disabledForeground", (s.conclusion ?? "finished").replaceAll("_", " "));
  }
}

/** How long a step ran, in seconds: to now while it runs, else to its end; null before it starts. */
export function stepSeconds(s: Pick<JobStep, "status" | "started_at" | "completed_at">, now: number): number | null {
  const started = s.started_at === null ? Number.NaN : Date.parse(s.started_at);
  if (Number.isNaN(started)) return null;
  const end = s.status === "in_progress" ? now : s.completed_at === null ? Number.NaN : Date.parse(s.completed_at);
  return Number.isNaN(end) ? null : Math.max(0, (end - started) / 1000);
}

/** Job classes from the most to the least news: a stage takes the look of its first. */
export const JOB_SEVERITY = ["blocking_failure", "live", "gate", "warning_failure", "unknown", "passed", "not_built"] as const;

/** A bridge's verdict word (`BridgeVerdict`), as an icon state for its look. */
export function bridgeState(verdict: string): IconState {
  switch (verdict) {
    case "passed":
      return "succeeded_no_deploy";
    case "passed_with_warnings":
      return "deployed_with_failure";
    case "failed":
    case "dead":
      return "failed";
    case "running":
      return "running";
    case "awaiting_gate":
      return "parked_gate";
    case "canceled":
    case "skipped":
      return "canceled";
    default:
      return "unknown";
  }
}

/** `awaiting_gate` reads "awaiting gate". */
export function verdictWords(verdict: string): string {
  return verdict.replaceAll("_", " ");
}

/** "just now", "4m ago", "3h ago", "2d ago" from an RFC 3339 time. Empty when there is none. */
export function age(iso: string | null, now: number): string {
  if (iso === null) return "";
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return "";
  const secs = Math.max(0, Math.floor((now - then) / 1000));
  if (secs < 60) return "just now";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 48) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

/** "42s", "3m 07s", "1h 02m", as the popover writes a job's time. */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s}s`;
  const minutes = Math.floor(s / 60);
  if (minutes < 60) return `${minutes}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, "0")}m`;
}

/**
 * How long a job has run, in seconds, or null for one that never started: a running job
 * from its start to `now`, a finished one by the provider's `duration`, else its start and
 * finish times. The popover's rule (`elapsedSeconds`).
 */
export function jobSeconds(j: Pick<JobView, "class" | "started_at" | "finished_at" | "duration">, now: number): number | null {
  const started = j.started_at === null ? Number.NaN : Date.parse(j.started_at);
  if (j.class === "live" && !Number.isNaN(started)) return Math.max(0, (now - started) / 1000);
  if (j.duration !== null) return j.duration;
  const finished = j.finished_at === null ? Number.NaN : Date.parse(j.finished_at);
  return Number.isNaN(started) || Number.isNaN(finished) ? null : Math.max(0, (finished - started) / 1000);
}

/** "~45s", "~11m", "~1h 05m": a typical duration, as the popover and the CLI's `approx_duration` say it. */
export function approxDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `~${s}s`;
  // Rounded before the unit is chosen, so 59m 40s reads "~1h 00m", never "~60m".
  const minutes = Math.floor((s + 30) / 60);
  if (minutes < 60) return `~${minutes}m`;
  return `~${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, "0")}m`;
}

/** "5m", "1h 05m": whole minutes, at least one. */
function minutesWords(minutes: number): string {
  const m = Math.max(1, minutes);
  return m < 60 ? `${m}m` : `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}

/**
 * Seconds until a row usually deploys (negative once it is past that), ticking from the
 * local clock: `elapsed_secs` is as of the poll that built the row, `sinceMs` ago.
 */
export function etaRemaining(e: Eta, sinceMs: number): number {
  return e.typical_secs - (e.elapsed_secs + Math.max(0, sinceMs) / 1000);
}

/** "about 4m left", "under a minute left", "due now", "2m over". Whether there IS an estimate is the core's call. */
export function etaWords(remaining: number): string {
  if (remaining >= 60) return `about ${minutesWords(Math.ceil(remaining / 60))} left`;
  if (remaining > 0) return "under a minute left";
  if (remaining > -60) return "due now";
  return `${minutesWords(Math.floor(-remaining / 60))} over`;
}

/** "ca41ab2 on main, push, 4m ago": a pipeline's commit, branch, source and age. */
export function rowWhere(row: Pick<PipelineView, "sha7" | "ref" | "source" | "created_at">, now: number): string {
  return `${row.sha7} on ${row.ref}${row.source === null ? "" : `, ${row.source}`}${row.created_at === null ? "" : `, ${age(row.created_at, now)}`}`;
}

export type StatusBarView = {
  text: string;
  tooltip: string;
  background: "error" | "warning" | null;
};

/** What the status bar is drawn with besides the snapshot and the clock. */
export type BarOptions = {
  /** When the snapshot arrived, so an estimate ticks between snapshots (default: now). */
  received?: number;
  /** The tooltip's last line, saying what a click does. */
  hint?: string;
  /** The commits checked out in the workspace, each with its folder's name when there are several folders. */
  heads?: ReadonlyMap<string, string | null>;
};

/**
 * The status bar for a snapshot: the tray icon's state (the worst among primary
 * watches), named after the primary watch when there is exactly one. While it runs, the
 * time left to the usual deploy, from the first running primary watch that has an
 * estimate. When a primary watch has a pipeline for the checked-out commit, the tooltip
 * leads with it, and the text names it when its state differs from the newest pipeline's.
 */
export function statusBar(s: Snapshot, now: number, opts: BarOptions = {}): StatusBarView {
  const received = opts.received ?? now;
  const heads = opts.heads ?? new Map<string, string | null>();
  const look = LOOKS[s.icon_state];
  const primaries = primaryWatches(s);
  const name = primaries.length === 1 ? watchLabel(primaries[0]) : "bridgewatch";
  let left = "";
  let mine = "";
  let differs = "";
  const lines = primaries.map((w) => {
    const row = newestRow(w);
    const state = w.icon_state ?? "unknown";
    const where = row === undefined ? "" : ` (${rowWhere(row, now)})`;
    const error = w.error === null ? "" : `: ${w.error}`;
    const e = state === "running" ? (row?.eta ?? null) : null;
    const words = e === null ? "" : etaWords(etaRemaining(e, now - received));
    if (left === "" && words !== "") left = `, ${words}`;
    const usual = e === null ? "" : `, usually deploys in ${approxDuration(e.typical_secs)}, ${words}`;
    // The newest pipeline of the checked-out commit, if this watch has one; the first watch that does wins.
    const yours = [...w.rows].sort((a, b) => b.id - a.id).find((r) => heads.has(r.sha));
    if (mine === "" && yours !== undefined) {
      const folder = heads.get(yours.sha) as string | null;
      const its = LOOKS[yours.state].words;
      mine = `your commit ${yours.sha7}${folder === null ? "" : ` in ${folder}`}: ${its} (${watchLabel(w)})`;
      if (yours !== row && yours.state !== (row as PipelineView).state) differs = ` · $(git-commit) ${yours.sha7}: ${its}`;
    }
    return `${watchLabel(w)}: ${LOOKS[state].words}${where}${usual}${error}`;
  });
  if (lines.length === 0) lines.push("No primary watch is configured, so nothing drives the verdict.");
  // Errors the CLI could not tie to one watch.
  lines.push(...errorLines(s).map((e) => `error: ${e}`));
  return {
    text: `$(${look.icon}) ${name}: ${look.words}${s.icon_state === "running" ? left : ""}${differs}`,
    tooltip: [...(mine === "" ? [] : [mine]), `Bridgewatch: ${look.words}`, ...lines, "", opts.hint ?? "Click to show the watches."].join("\n"),
    background: look.background,
  };
}

/** The status bar while the CLI cannot answer. */
export function problemStatusBar(p: Problem): StatusBarView {
  switch (p.kind) {
    case "missing":
      return { text: "$(warning) bridgewatch: CLI not found", tooltip: "Bridgewatch could not find the bridgewatch CLI. Click for details.", background: "warning" };
    case "not_signed_in":
      return { text: "$(account) bridgewatch: sign in", tooltip: p.message, background: "warning" };
    case "config":
      return { text: "$(gear) bridgewatch: check config", tooltip: p.message, background: "warning" };
    case "failed":
      return { text: "$(debug-disconnect) bridgewatch", tooltip: p.message, background: null };
  }
}

export const STARTING: StatusBarView = { text: "$(sync~spin) bridgewatch", tooltip: "Starting bridgewatch watch.", background: null };
