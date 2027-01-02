// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The JSON the CLI prints, as the editor plugins read it: `watch --json` (a Snapshot per
// change, `{"notify": {...}}` per notification), `wait --json` and `log --json`. The
// shapes are bridgewatch-core's `Snapshot`, `WatchView`, `PipelineView`, `BridgeView`,
// `JobView`, `Notification` and `LogTail`, reduced to the fields read here. Every field
// is checked before it is trusted: a line that does not have the shape is reported as
// malformed, never half-read.

/** The tray icon's states, `IconState` in the core (snake_case). */
export const ICON_STATES = [
  "unknown",
  "failed",
  "deployed_with_failure",
  "deployed",
  "running",
  "canceled",
  "parked_gate",
  "succeeded_no_deploy",
] as const;
export type IconState = (typeof ICON_STATES)[number];

export type JobView = {
  id: number;
  name: string;
  /** `JobClass`: `passed`, `live`, `blocking_failure`, `warning_failure`, `gate`, ... */
  class: string;
  status: string;
  /** Whether the provider tolerates a failure of this job. */
  allow_failure: boolean;
  stage: string | null;
  web_url: string | null;
  /** When the job started and finished (RFC 3339), null for one that has not. */
  started_at: string | null;
  finished_at: string | null;
  /** Seconds the job ran, as the provider reported it; null for a job that never started. */
  duration: number | null;
  /** The first failing line of a failed job, or null. */
  failure: string | null;
  /** A GitHub job's steps; absent (empty) for GitLab and for a job that reported none. */
  steps: JobStep[];
};

/** One step of a GitHub job (`JobStep` in the core), in GitHub's own words. */
export type JobStep = { number: number; name: string; status: string; conclusion: string | null; started_at: string | null; completed_at: string | null };

export type BridgeView = {
  name: string;
  status: string;
  /** `passed`, `failed`, `dead`, `awaiting_gate`, `running`, ... */
  verdict: string;
  verdict_jobs: string[];
  /** The child pipeline's id, when one was created. */
  child_id: number | null;
  child_url: string | null;
  web_url: string | null;
  jobs: JobView[];
  bridges: BridgeView[];
};

/** `Eta` in the core: how long the watch's deploys usually take, and how far in this one is, at the poll that built the row. */
export type Eta = { typical_secs: number; elapsed_secs: number };

export type PipelineView = {
  id: number;
  iid: number | null;
  sha: string;
  sha7: string;
  ref: string;
  source: string | null;
  status: string;
  web_url: string | null;
  state: IconState;
  /** `absent`, `in_progress`, `live`, `failed`, `dead`, `canceled`. */
  deploy: string;
  failures: string[];
  bridges: BridgeView[];
  parent_jobs: JobView[];
  created_at: string | null;
  live: boolean;
  title: string | null;
  /** Only on a row still on its way to a deploy, once the watch has enough history; else null. */
  eta: Eta | null;
};

export type WatchView = {
  id: string;
  /** The config's `name` for the watch (omitted when it has none): shown instead of the id, which stays the key. See {@link watchLabel}. */
  name: string | null;
  role: "primary" | "secondary";
  /** Null for a secondary watch, which never touches the icon. */
  icon_state: IconState | null;
  rows: PipelineView[];
  error: string | null;
  /** Which jobs to draw (`show.jobs`, else `ui.jobs`, resolved by the core): every one, or only the verdict's. */
  jobs: JobsMode;
  /** The account's provider, `gitlab` (omitted by the core) or `github`. Play is GitLab's alone. */
  provider: string;
  /** The account has `actions = true`, so retry and play may be offered (omitted when false). The CLI refuses a write regardless. */
  actions: boolean;
  /** The account's name in the config, for `--account`: two accounts can share a host. Null from a CLI older than the field. */
  account: string | null;
};

/** `JobsMode` in the core. Every job is in the rows either way; this says which to draw. */
export type JobsMode = "all" | "failures";

/** Where each configured account's pages are (scheme, host and port), by the account's name. */
export type Origins = ReadonlyMap<string, string[]>;

export type Snapshot = {
  icon_state: IconState;
  watches: WatchView[];
  errors: string[];
  last_poll: string;
  /** A watch's links are opened only on its account's. Null from a CLI older than the field. */
  origins: Origins | null;
};

export type Notification = {
  watch: string;
  /** `NotifyKind`: `deployed`, `blocking_failure`, `finished`, `batch`, `token`, ... */
  kind: string;
  pipeline_id: number;
  title: string;
  body: string;
  url: string | null;
};

/** A named run of lines of a log (`LogSection`): a GitLab section or a GitHub group, `end` included. */
export type LogSection = { name: string; start: number; end: number };

/** A styled run of one log line (`StyleSpan`), in UTF-16 code units, `end` excluded. A colour is an ANSI name or `#rrggbb`. */
export type StyleSpan = { start: number; end: number; fg: string | null; bg: string | null; bold: boolean; italic: boolean; underline: boolean };

export type LogTail = {
  lines: string[];
  truncated: boolean;
  /** Absent reads as none: the core omits an empty list. */
  sections: LogSection[];
  /** Lines above these left out by `--lines`; 0 when the core says nothing. */
  omitted: number;
  /** Per line, only with `--styles`; null otherwise. */
  styles: StyleSpan[][] | null;
};

export type WaitResult = {
  watch: string;
  /** The watch's `name`, omitted when it has none. */
  name: string | null;
  /** The watch's account, null from a CLI older than the field. */
  account: string | null;
  sha: string;
  state: IconState | null;
  exit: number;
  timed_out: boolean;
  reason: string | null;
  pipeline: PipelineView | null;
  /** As on a snapshot, for the links of `pipeline`. */
  origins: Origins | null;
};

/** One problem of `config validate --json`; `line` and `column` are 1-based, null when it has no place in the file. */
export type ConfigProblem = { severity: "error" | "warning"; path: string; message: string; line: number | null; column: number | null };

/** `bridgewatch config validate --json`: the file it read, whether it can be used, and every problem. */
export type ConfigCheck = { path: string; ok: boolean; problems: ConfigProblem[] };

/** Thrown for anything that is not the shape the CLI documents. */
export class ShapeError extends Error {}

type Json = Record<string, unknown>;

function object(v: unknown, what: string): Json {
  if (typeof v !== "object" || v === null || Array.isArray(v)) throw new ShapeError(`${what} is not an object`);
  return v as Json;
}

function string(o: Json, key: string, what: string): string {
  const v = o[key];
  if (typeof v !== "string") throw new ShapeError(`${what}.${key} is not a string`);
  return v;
}

function optString(o: Json, key: string, what: string): string | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  if (typeof v !== "string") throw new ShapeError(`${what}.${key} is not a string`);
  return v;
}

/** Every number read here is an id (u64 in the core) or an exit code: a whole number, at least 0, exact in a double. */
function number(o: Json, key: string, what: string): number {
  const v = o[key];
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) throw new ShapeError(`${what}.${key} is not a whole number`);
  return v;
}

/** A measured quantity (seconds): any finite number, at least 0, or absent. */
function optSeconds(o: Json, key: string, what: string): number | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  if (typeof v !== "number" || !Number.isFinite(v) || v < 0) throw new ShapeError(`${what}.${key} is not a number of seconds`);
  return v;
}

function optNumber(o: Json, key: string, what: string): number | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  return number(o, key, what);
}

function bool(o: Json, key: string, what: string): boolean {
  const v = o[key];
  if (typeof v !== "boolean") throw new ShapeError(`${what}.${key} is not a boolean`);
  return v;
}

function list<T>(o: Json, key: string, what: string, item: (v: unknown, what: string) => T): T[] {
  const v = o[key];
  if (!Array.isArray(v)) throw new ShapeError(`${what}.${key} is not a list`);
  return v.map((x, i) => item(x, `${what}.${key}[${i}]`));
}

/** A list the core marks `#[serde(default)]` (only `bridges` on a BridgeView): absent reads as empty. */
function defaultList<T>(o: Json, key: string, what: string, item: (v: unknown, what: string) => T): T[] {
  return o[key] === undefined ? [] : list(o, key, what, item);
}

function str(v: unknown, what: string): string {
  if (typeof v !== "string") throw new ShapeError(`${what} is not a string`);
  return v;
}

/** A state this build does not know reads as `unknown`, as a new core state would. */
export function iconState(v: unknown): IconState {
  return (ICON_STATES as readonly unknown[]).includes(v) ? (v as IconState) : "unknown";
}

function job(v: unknown, what: string): JobView {
  const o = object(v, what);
  return {
    id: number(o, "id", what),
    name: string(o, "name", what),
    class: string(o, "class", what),
    status: string(o, "status", what),
    allow_failure: bool(o, "allow_failure", what),
    stage: optString(o, "stage", what),
    web_url: optString(o, "web_url", what),
    started_at: optString(o, "started_at", what),
    finished_at: optString(o, "finished_at", what),
    duration: optSeconds(o, "duration", what),
    failure: optString(o, "failure", what),
    steps: defaultList(o, "steps", what, step),
  };
}

function step(v: unknown, what: string): JobStep {
  const o = object(v, what);
  return {
    number: number(o, "number", what),
    name: string(o, "name", what),
    status: string(o, "status", what),
    conclusion: optString(o, "conclusion", what),
    started_at: optString(o, "started_at", what),
    completed_at: optString(o, "completed_at", what),
  };
}

function bridge(v: unknown, what: string): BridgeView {
  const o = object(v, what);
  return {
    name: string(o, "name", what),
    status: string(o, "status", what),
    verdict: string(o, "verdict", what),
    verdict_jobs: list(o, "verdict_jobs", what, str),
    child_id: optNumber(o, "child_id", what),
    child_url: optString(o, "child_url", what),
    web_url: optString(o, "web_url", what),
    jobs: list(o, "jobs", what, job),
    bridges: defaultList(o, "bridges", what, bridge),
  };
}

function eta(o: Json, key: string, what: string): Eta | null {
  if (o[key] === undefined || o[key] === null) return null;
  const e = object(o[key], `${what}.${key}`);
  return { typical_secs: number(e, "typical_secs", `${what}.${key}`), elapsed_secs: number(e, "elapsed_secs", `${what}.${key}`) };
}

export function pipeline(v: unknown, what: string): PipelineView {
  const o = object(v, what);
  return {
    id: number(o, "id", what),
    iid: optNumber(o, "iid", what),
    sha: string(o, "sha", what),
    sha7: string(o, "sha7", what),
    ref: string(o, "ref", what),
    source: optString(o, "source", what),
    status: string(o, "status", what),
    web_url: optString(o, "web_url", what),
    state: iconState(string(o, "state", what)),
    deploy: string(o, "deploy", what),
    failures: list(o, "failures", what, str),
    bridges: list(o, "bridges", what, bridge),
    parent_jobs: list(o, "parent_jobs", what, job),
    created_at: optString(o, "created_at", what),
    live: bool(o, "live", what),
    title: optString(o, "title", what),
    eta: eta(o, "eta", what),
  };
}

/** `Role` in the core has exactly these two; anything else is not the CLI this was built for. */
function role(v: unknown, what: string): "primary" | "secondary" {
  if (v !== "primary" && v !== "secondary") throw new ShapeError(`${what} is not "primary" or "secondary"`);
  return v;
}

/** Absent (`#[serde(default)]`) reads as the core's default, `all`; a mode this build does not know draws everything too. */
function jobsMode(o: Json, what: string): JobsMode {
  if (o.jobs === undefined) return "all";
  return string(o, "jobs", what) === "failures" ? "failures" : "all";
}

function watch(v: unknown, what: string): WatchView {
  const o = object(v, what);
  return {
    id: string(o, "id", what),
    name: optString(o, "name", what),
    role: role(o.role, `${what}.role`),
    icon_state: o.icon_state === null || o.icon_state === undefined ? null : iconState(o.icon_state),
    rows: list(o, "rows", what, pipeline),
    error: optString(o, "error", what),
    jobs: jobsMode(o, what),
    provider: o.provider === undefined ? "gitlab" : string(o, "provider", what),
    actions: o.actions === undefined ? false : bool(o, "actions", what),
    account: optString(o, "account", what),
  };
}

function origins(o: Json, what: string): Origins | null {
  if (o.origins === undefined || o.origins === null) return null;
  const by = object(o.origins, `${what}.origins`);
  return new Map(Object.keys(by).map((account) => [account, list(by, account, `${what}.origins`, str)]));
}

export function snapshot(v: unknown): Snapshot {
  const o = object(v, "snapshot");
  if (typeof o.icon_state !== "string") throw new ShapeError("snapshot.icon_state is not a string");
  return {
    icon_state: iconState(o.icon_state),
    watches: list(o, "watches", "snapshot", watch),
    errors: list(o, "errors", "snapshot", str),
    last_poll: string(o, "last_poll", "snapshot"),
    origins: origins(o, "snapshot"),
  };
}

export function notification(v: unknown): Notification {
  const o = object(v, "notify");
  return {
    watch: string(o, "watch", "notify"),
    kind: string(o, "kind", "notify"),
    pipeline_id: number(o, "pipeline_id", "notify"),
    title: string(o, "title", "notify"),
    body: string(o, "body", "notify"),
    url: optString(o, "url", "notify"),
  };
}

function logSection(v: unknown, what: string): LogSection {
  const o = object(v, what);
  return { name: string(o, "name", what), start: number(o, "start", what), end: number(o, "end", what) };
}

/** A colour the core writes: an ANSI name (`red`, `bright_red`) or `#rrggbb`; anything else reads as none. */
function colour(o: Json, key: string, what: string): string | null {
  const v = optString(o, key, what);
  return v !== null && /^(?:(?:bright_)?(?:black|red|green|yellow|blue|magenta|cyan|white)|#[0-9a-f]{6})$/.test(v) ? v : null;
}

function optBool(o: Json, key: string, what: string): boolean {
  return o[key] === undefined ? false : bool(o, key, what);
}

function styleSpan(v: unknown, what: string): StyleSpan {
  const o = object(v, what);
  return {
    start: number(o, "start", what),
    end: number(o, "end", what),
    fg: colour(o, "fg", what),
    bg: colour(o, "bg", what),
    bold: optBool(o, "bold", what),
    italic: optBool(o, "italic", what),
    underline: optBool(o, "underline", what),
  };
}

export function logTail(v: unknown): LogTail {
  const o = object(v, "log");
  return {
    lines: list(o, "lines", "log", str),
    truncated: bool(o, "truncated", "log"),
    sections: defaultList(o, "sections", "log", logSection),
    omitted: optNumber(o, "omitted", "log") ?? 0,
    styles: o.styles === undefined || o.styles === null ? null : list(o, "styles", "log", (line, what) => (Array.isArray(line) ? line.map((x, i) => styleSpan(x, `${what}[${i}]`)) : shape(`${what} is not a list`))),
  };
}

function shape(message: string): never {
  throw new ShapeError(message);
}

function configProblem(v: unknown, what: string): ConfigProblem {
  const o = object(v, what);
  const severity = o.severity === "warning" ? "warning" : o.severity === "error" ? "error" : shape(`${what}.severity is not error or warning`);
  return { severity, path: string(o, "path", what), message: string(o, "message", what), line: optNumber(o, "line", what), column: optNumber(o, "column", what) };
}

export function configCheck(v: unknown): ConfigCheck {
  const o = object(v, "validate");
  return { path: string(o, "path", "validate"), ok: bool(o, "ok", "validate"), problems: list(o, "problems", "validate", configProblem) };
}

export function waitResult(v: unknown): WaitResult {
  const o = object(v, "wait");
  return {
    watch: string(o, "watch", "wait"),
    name: optString(o, "name", "wait"),
    account: optString(o, "account", "wait"),
    sha: string(o, "sha", "wait"),
    state: o.state === null || o.state === undefined ? null : iconState(o.state),
    exit: number(o, "exit", "wait"),
    timed_out: bool(o, "timed_out", "wait"),
    reason: optString(o, "reason", "wait"),
    pipeline: o.pipeline === null || o.pipeline === undefined ? null : pipeline(o.pipeline, "wait.pipeline"),
    origins: origins(o, "wait"),
  };
}

/** What a watch is called on screen: its name, else its id. Never a key. */
export function watchLabel(w: Pick<WatchView, "id" | "name">): string {
  return w.name ?? w.id;
}

/**
 * The snapshot's errors, each naming its watch as the rest of the screen does. The CLI
 * writes a watch's own error there as `<watch id>: <error>`.
 */
export function errorLines(s: Snapshot): string[] {
  return s.errors.map((e) => {
    const w = s.watches.find((x) => x.error !== null && e === `${x.id}: ${x.error}`);
    return w === undefined ? e : `${watchLabel(w)}: ${w.error}`;
  });
}

/** The newest pipeline of a watch: the highest id, the rule the core uses for its verdict. */
export function newestRow(w: WatchView): PipelineView | undefined {
  let best: PipelineView | undefined;
  for (const r of w.rows) if (best === undefined || r.id > best.id) best = r;
  return best;
}

/** The state a watch's rows imply, whatever its role (`WatchView::row_state`). */
export function rowState(w: WatchView): IconState | undefined {
  return w.icon_state ?? newestRow(w)?.state;
}

export function primaryWatches(s: Snapshot): WatchView[] {
  return s.watches.filter((w) => w.role === "primary");
}

/** A failed job and where it sits, for a notification's first line and its Open Log. */
export type FailedJob = { job: JobView; where: string };

/**
 * The first blocking failure of a pipeline, in the order the popover lists it: the
 * parent's own jobs, then each bridge depth first. A job with a failure line wins over
 * one without, because the line is what the notification is for.
 */
export function firstFailure(p: PipelineView): FailedJob | undefined {
  const found: FailedJob[] = [];
  const visit = (jobs: JobView[], bridges: BridgeView[], where: string): void => {
    for (const j of jobs) if (j.class === "blocking_failure") found.push({ job: j, where });
    for (const b of bridges) visit(b.jobs, b.bridges, b.name);
  };
  visit(p.parent_jobs, p.bridges, "");
  return found.find((f) => f.job.failure !== null) ?? found[0];
}

/** The job at this web URL anywhere in the snapshot: the parent's jobs and every bridge's, depth first. */
export function findJob(s: Snapshot, url: string): JobView | undefined {
  const visit = (jobs: JobView[], bridges: BridgeView[]): JobView | undefined => jobs.find((j) => j.web_url === url) ?? bridges.map((b) => visit(b.jobs, b.bridges)).find((j) => j !== undefined);
  for (const w of s.watches) for (const r of w.rows) {
    const j = visit(r.parent_jobs, r.bridges);
    if (j !== undefined) return j;
  }
  return undefined;
}

/**
 * The origins a link of this account is opened on. Null is any: a CLI older than the field
 * printed `s`. None when nothing was printed yet, or for an account that `s` does not name.
 */
export function originsOf(s: Pick<Snapshot, "origins"> | null, account: string | null): string[] | null {
  if (s === null) return [];
  return s.origins === null ? null : (s.origins.get(account ?? "") ?? []);
}

export function findPipeline(s: Snapshot, watchId: string, pipelineId: number): PipelineView | undefined {
  return s.watches.find((w) => w.id === watchId)?.rows.find((r) => r.id === pipelineId);
}

/**
 * The CLI's `wait` picks the watch by itself when exactly one is configured or exactly
 * one is primary; otherwise it needs `--watch`. The candidates to offer, or an empty
 * list when the CLI will choose.
 */
export function waitCandidates(s: Snapshot): WatchView[] {
  if (s.watches.length <= 1 || primaryWatches(s).length === 1) return [];
  return s.watches;
}
