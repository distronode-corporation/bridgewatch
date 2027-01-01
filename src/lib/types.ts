// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

/**
 * The wire shapes, mirroring `bridgewatch-core`'s `Serialize` impls.
 *
 * These are hand-written rather than generated because there is exactly one
 * producer and the core's README documents the whole contract. What keeps them
 * honest is `__fixtures__/ca41ab28.json`, which is real `bridgewatch check
 * --json` output and is type-checked against `Snapshot` by the popover test.
 */

/** `IconState::as_str()`. The eight names are also the icon files' stems. */
export type IconState =
  | "unknown"
  | "failed"
  | "deployed_with_failure"
  | "deployed"
  | "running"
  | "canceled"
  | "parked_gate"
  | "succeeded_no_deploy";

/** `JobClass`, after `[watches.jobs]` overrides. */
export type JobClass =
  | "passed"
  | "live"
  | "blocking_failure"
  | "warning_failure"
  | "gate"
  | "not_built"
  | "unknown"
  | "ignored";

export interface JobView {
  id: number;
  name: string;
  class: JobClass;
  status: string;
  allow_failure: boolean;
  stage: string | null;
  web_url: string | null;
  /**
   * When the job started (RFC 3339). Null for a job that never ran. A running
   * job's elapsed time ticks locally from this between polls.
   * Always sent by the core; optional only so recordings made before
   * 2026-09-18 (e.g. `__fixtures__/ca41ab28.json`) still type-check.
   */
  started_at?: string | null;
  /** When the job finished. Null while running and for a job that never ran. */
  finished_at?: string | null;
  /**
   * Seconds the job ran: GitLab's own `duration` when sent, else
   * `finished_at - started_at`. Null (never 0) for a job that never started;
   * for a running job it is GitLab's elapsed time at the last poll, if any.
   */
  duration?: number | null;
  /**
   * The first failing line of a failed job, one line: GitHub's first failure
   * annotation (`path:line: message`) or GitLab's failure reason in words
   * ("script failure"). Null for a job that did not fail, or that nobody said
   * why about. Optional for the same reason as `started_at`.
   */
  failure?: string | null;
}

/** `JobsMode`: which jobs an expanded row lists. Presentation only. */
export type JobsMode = "failures" | "all";

export interface BridgeView {
  name: string;
  status: string;
  /** `passed | passed_with_warnings | failed | dead | running | awaiting_gate | canceled | skipped | unknown` */
  verdict: string;
  verdict_jobs: string[];
  child_id: number | null;
  child_url: string | null;
  child_project_id: number | null;
  /** False means nobody looked, NOT that the child had no jobs. */
  dived: boolean;
  jobs: JobView[];
  web_url: string | null;
}

export interface MarkerJob {
  name: string;
  id: number;
  pipeline_id: number;
  web_url: string | null;
  started_at: string | null;
}

export interface PipelineView {
  /** The commit's first line, when commit titles are on and it is known. */
  title?: string;
  id: number;
  iid: number | null;
  sha: string;
  sha7: string;
  ref: string;
  source: string | null;
  status: string;
  web_url: string | null;
  state: IconState;
  /** `absent | in_progress | live | failed | dead | canceled` */
  deploy: string;
  deploy_marker: MarkerJob | null;
  deploy_failures: string[];
  failures: string[];
  warnings: string[];
  gates: string[];
  post_deploy_failures: string[];
  sibling_failures: string[];
  bridges: BridgeView[];
  parent_jobs: JobView[];
  updated_at: string | null;
  created_at: string | null;
  /** A gate is NOT live. */
  live: boolean;
  /**
   * How long this watch's deploys usually take and how far in this one is.
   * The core sends it only on a row still on its way to a deploy, once the
   * watch has three samples, and while elapsed is at most twice the typical
   * time; absent everywhere else, so older recordings type-check unchanged.
   */
  eta?: Eta | null;
  /**
   * Part of the pipeline could not be read this tick, or is in a status the core does not
   * know. Absent when all of it was read.
   */
  incomplete?: boolean;
  /** What is in a status the core does not know, with that status: `lint (neutral)`. */
  unknown_statuses?: string[];
}

/** `bridgewatch_core::eta::Eta`. Both in whole seconds. */
export interface Eta {
  /** The median of the watch's recent push-to-deployed times. */
  typical_secs: number;
  /** Seconds since the pipeline was created, at the poll that built the row. */
  elapsed_secs: number;
}

export interface WatchView {
  id: string;
  /** What to show instead of `id`, which stays the key. The core sends it only when the config sets it. */
  name?: string;
  role: "primary" | "secondary";
  /** Always null for a secondary watch, which never touches the tray. */
  icon_state: IconState | null;
  rows: PipelineView[];
  error: string | null;
  /**
   * The effective jobs mode: the watch's `show.jobs`, else `ui.jobs`, resolved
   * by the core. The rows carry every job either way. Always sent by the core;
   * optional only for older recordings, where absent means `"all"`.
   */
  jobs?: JobsMode;
  /**
   * The provider of the watch's account. The core sends it only for GitHub,
   * so a GitLab watch's JSON is byte-identical to before the key existed:
   * absent means `"gitlab"`.
   */
  provider?: Provider;
  /**
   * The watch's account allows retry and play (`actions = true`). The core
   * sends it only when true, so every other watch's JSON is unchanged: absent
   * means false. The client refuses a write regardless; this only decides
   * whether the popover offers one.
   */
  actions?: boolean;
  /** The watch's account, by its name in the config. Absent in older recordings. */
  account?: string;
}

/** `client::LogTail`: the end of one job's log, cleaned to plain text. */
export interface LogTail {
  /** At most 40 lines, oldest first. Plain text: render as text, never markup. */
  lines: string[];
  /** The log was longer than what was read, so lines above these exist. */
  truncated: boolean;
}

/** `actions::JobAction`. */
export type JobAction = "retry" | "play";

/** `client::JobActionOutcome`: GitLab names the job it created; GitHub says nothing. */
export interface JobActionOutcome {
  job_id: number | null;
  web_url: string | null;
}

export interface RequestLog {
  method: string;
  path: string;
  status: number | null;
  ms: number;
  ratelimit_remaining: number | null;
  ratelimit_reset: number | null;
  retry_after: number | null;
  error: string | null;
  at: string;
}

/**
 * `health::TokenHealth`: an account whose token or sign-in is about to stop
 * working, or has (F3). Only accounts with something to say are listed.
 */
export interface TokenHealth {
  account: string;
  state: "expiring" | "expired" | "revoked" | "invalid";
  /** A saved token (replaced in Settings), or a sign-in (signed in again). */
  of: "token" | "sign_in";
  /** Unix seconds, when the provider states an expiry. */
  expires_at: number | null;
  /** For `expiring`: the warning it is inside, 72 or 24 hours. */
  warn_hours: number | null;
  /** The sentence to show, with what to do. */
  message: string;
}

export interface Snapshot {
  icon_state: IconState;
  watches: WatchView[];
  errors: string[];
  last_poll: string;
  request_log: RequestLog[];
  /** Absent when every token is healthy: the core skips an empty list. */
  tokens?: TokenHealth[];
  /**
   * The watches whose current failure was acknowledged in this app, so the
   * tray draws them a level lower. Absent when there is none.
   */
  acknowledged?: string[];
}

/** One problem in a configuration file, with its position resolved. */
export interface DiagnosticView {
  severity: "error" | "warning";
  path: string;
  message: string;
  line: number | null;
  col: number | null;
}

/** A sensitive write the shell parked until the user confirms it. */
export interface ConfirmRequest {
  /** Send back with the same request to go ahead. Good for one attempt. */
  id: string;
  /** One sentence per sensitive change, worded by the shell. */
  changes: string[];
}

/** The answer to "would this text load?". */
export interface Validation {
  ok: boolean;
  diagnostics: DiagnosticView[];
  /** Present when the text is valid but was NOT written: confirm first. */
  confirm?: ConfirmRequest;
  /** Present and true when the file changed since the caller read it. */
  conflict?: boolean;
}

/** Shell-level status, distinct from the core's `Snapshot`. */
export interface Status {
  configPath: string;
  /**
   * True when this run wrote the shipped example. Nothing sets it any more
   * (the setup wizard replaced seeding) and nothing here reads it: kept only
   * because the shell still sends it, and the wire shape is the shell's.
   */
  seeded: boolean;
  configOk: boolean;
  diagnostics: DiagnosticView[];
  sinceLastPollSecs: number | null;
  nextPollSecs: number | null;
  launchAtLogin: boolean;
  platform: string;
  /** True when the popover has a native vibrancy material behind it (macOS). */
  vibrancy: boolean;
  /**
   * True on a first launch with no config file yet (the wizard's moment).
   * Optional: requested from shell-rust; until it is sent the popover
   * recognises the shell's first-run diagnostic instead.
   */
  firstRun?: boolean;
  /**
   * Where crash reporting stands (`crash.rs` in the shell). `ask` is the
   * popover's cue to put the question once; `unavailable` is a build with no
   * crash-report address, which never sends. Optional so that a status
   * written without it reads as "do not ask".
   */
  crashReports?: CrashReports;
  /**
   * "Pause notifications" from the tray menu (`quiet.rs` in the shell): `null`
   * or absent when notifications are on, `until: null` for "until resumed",
   * else the RFC 3339 instant the pause runs out.
   */
  notificationsPaused?: NotificationsPaused | null;
  /**
   * The accounts whose credential prompt was cancelled or denied, which the
   * shell does not ask about again until a person says so (`AskOnce`). The
   * popover's "needs approval" strip, whose Retry is a Refresh. Optional:
   * absent reads as none.
   */
  needsApproval?: string[];
}

/** `quiet::PauseView` in the shell. */
export interface NotificationsPaused {
  until: string | null;
}

/** `state::CrashReports` in the shell. */
export type CrashReports = "unavailable" | "ask" | "off" | "on";

/** `bridgewatch_core::config::edit::Edit`, tagged by `op`. */
export type EditValue =
  | { string: string }
  | { integer: number }
  | { float: number }
  | { boolean: boolean }
  | { array: EditValue[] };

export type Edit =
  | { op: "set"; path: string; value: EditValue }
  | { op: "unset"; path: string }
  | { op: "remove_watch"; id: string }
  | { op: "set_watch"; id: string; path: string; value: EditValue }
  | { op: "add_watch"; watch: Record<string, unknown> };

/** `Provider`: which CI provider an account talks to. An account without the key is `gitlab`. */
export type Provider = "gitlab" | "github";
