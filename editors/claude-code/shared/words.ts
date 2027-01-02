// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// How a snapshot is said in words: states, verdicts, ages and durations. Pure functions.

import type { Eta, IconState, JobView } from "./snapshot";

/** Words for each state, lower case. */
export const STATE_WORDS: Record<IconState, string> = {
  deployed: "deployed",
  succeeded_no_deploy: "passed, nothing to deploy",
  deployed_with_failure: "deployed, and something failed",
  failed: "failed",
  running: "running",
  parked_gate: "waiting at a manual gate",
  canceled: "canceled",
  unknown: "no verdict",
};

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
