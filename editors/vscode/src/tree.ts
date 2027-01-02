// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The Watches view as plain data: watches, then each watch's pipelines (age, source,
// commit and branch), then each pipeline's jobs and bridges, nested as deep as the CLI
// walked them. Which jobs are listed follows the watch's jobs mode, as in the tray: every
// job (grouped by stage when the provider has stages) or only the verdict's failures and
// gates. The vscode adapter in view.ts only turns these into TreeItems.

import { canCancel, canPlay, canRetry, failureMarkdown, isPipelinePage, writeKey } from "./actions";
import { type BridgeView, type JobStep, type JobView, type JobsMode, type PipelineView, type Snapshot, type WatchView, errorLines, rowState, watchLabel } from "./snapshot";
import {
  JOB_SEVERITY,
  LOOKS,
  age,
  approxDuration,
  bridgeState,
  etaRemaining,
  etaWords,
  formatDuration,
  jobLook,
  jobRan,
  jobSeconds,
  stepLook,
  stepSeconds,
  verdictWords,
} from "./status";

/** What a job node's commands need beyond its URL. */
export type JobRef = {
  name: string;
  /** False for a job that never started, whose Open Log says so instead of reading. */
  ran: boolean;
  /** The watch it is listed under, and where in the pipeline it is ("pipeline #42"), for the confirm text. */
  watch: string;
  where: string;
  /** The watch's provider, for the words of a cancel (GitHub cancels the whole run). */
  provider: string;
  /** Retry, Play and Cancel are offered (the account allows them, the job's status fits, nothing in flight). */
  retry: boolean;
  play: boolean;
  cancel: boolean;
  /** Copy Failure's Markdown, for a failed job. */
  markdown: string | null;
};

/** What a pipeline or child pipeline node's Cancel and Retry Failed Jobs need. */
export type PipelineRef = {
  /** Its page, which the CLI is given. */
  url: string;
  /** "pipeline #42", "child pipeline #8 of trigger:web", "workflow run ci": for the confirm text. */
  label: string;
  watch: string;
  /** The watch's provider: GitLab can cancel what a pipeline started with it. */
  provider: string;
  /** It has child pipelines, which a retry of it leaves alone. */
  children: boolean;
  /** Cancel is offered: it is running. Retry Failed Jobs: it has failed or was canceled. */
  cancel: boolean;
  retry: boolean;
};

export type Node = {
  /** Stable across snapshots, so the view keeps what is expanded. */
  id: string;
  label: string;
  description: string;
  tooltip: string;
  icon: { id: string; color: string | null };
  children: Node[];
  /** Expanded on first show. */
  expanded: boolean;
  /** Opened by Open in Browser. */
  url: string | null;
  /** A job page URL, for Open Log. */
  jobUrl: string | null;
  /** The watch's account, for the CLI's `--account`; null where nothing is run, or from an older CLI. */
  account: string | null;
  /** Set on a job node only. */
  job: JobRef | null;
  /** Set on a pipeline or child pipeline node whose account allows writes and that has a pipeline page. */
  pipeline: PipelineRef | null;
  /** Set on a GitHub step node: its job's name and its own, so Open Log opens the job's log at it. */
  step?: { job: string; name: string };
  /**
   * Space-separated words the view's menus match: the kind (`watch`, `pipeline`, `stage`,
   * `bridge`, `job`, `error`), then `link` when it opens in the browser, `log` when it has
   * a log, on a job `retryable`, `playable`, `cancellable` and `copyable` for what it
   * offers, and on a pipeline or bridge `stoppable` and `rerunnable`.
   */
  contextValue: string;
};

/** What the tree is drawn with besides the snapshot. */
export type TreeOptions = {
  /** When the snapshot arrived, so an estimate ticks between snapshots (default: now). */
  received?: number;
  /** Job and pipeline URLs with a write in flight: a spinner, and nothing more offered. */
  busy?: ReadonlySet<string>;
  /** The commits checked out in the workspace, each with its folder's name when there are several folders. */
  heads?: ReadonlyMap<string, string | null>;
};

/** What every node of one watch is drawn with; `where` is the pipeline the jobs at hand are in. */
type Ctx = { now: number; mode: JobsMode; watch: WatchView; busy: ReadonlySet<string>; where: string };

function context(kind: string, url: string | null, jobUrl: string | null, more: string[] = []): string {
  return [kind, url === null ? "" : "link", jobUrl === null ? "" : "log", ...more].filter((w) => w !== "").join(" ");
}

/** The job classes a "failures" view keeps, as the tray's: failures, tolerated failures and gates. */
const FAILURE_VIEW = new Set(["blocking_failure", "warning_failure", "gate"]);
/** Bridge verdicts that are news even when no job in the child says so (the tray's rule). */
const NOTABLE_BRIDGE = new Set(["failed", "dead", "passed_with_warnings", "awaiting_gate"]);
/** Where a job the provider gave no stage is grouped. */
export const NO_STAGE = "(no stage)";

/** The jobs a mode lists: never an ignored one. */
function shown(jobs: JobView[], mode: JobsMode): JobView[] {
  return jobs.filter((j) => j.class !== "ignored" && (mode === "all" || FAILURE_VIEW.has(j.class)));
}

/** Blocking failures first, the rest in the order they came: the reason stays visible in a long list. */
function failedFirst(jobs: JobView[]): JobView[] {
  return [...jobs.filter((j) => j.class === "blocking_failure"), ...jobs.filter((j) => j.class !== "blocking_failure")];
}

function bridgeShown(b: BridgeView, mode: JobsMode): boolean {
  return mode === "all" || NOTABLE_BRIDGE.has(b.verdict) || shown(b.jobs, mode).length > 0 || b.bridges.some((c) => bridgeShown(c, mode));
}

function jobNode(parent: string, j: JobView, ctx: Ctx): Node {
  // On GitHub a write on the job's run (its cancel) is one on the job too.
  const busy = j.web_url !== null && (ctx.busy.has(j.web_url) || (ctx.watch.provider === "github" && ctx.busy.has(writeKey(j.web_url))));
  const look = busy ? { ...jobLook(j), icon: "sync~spin", color: null } : jobLook(j);
  const secs = jobSeconds(j, ctx.now);
  const ran = secs === null ? "" : formatDuration(secs);
  const steps = j.steps.map((s) => stepNode(`${parent}/job:${j.id}`, j, s, ctx));
  const failedStep = j.steps.find((s) => stepLook(s).icon === "error");
  const ref: JobRef = {
    name: j.name,
    ran: jobRan(j),
    watch: watchLabel(ctx.watch),
    where: ctx.where,
    provider: ctx.watch.provider,
    retry: !busy && canRetry(j, ctx.watch.actions),
    play: !busy && canPlay(j, ctx.watch.actions, ctx.watch.provider),
    cancel: !busy && canCancel(j, ctx.watch.actions),
    markdown: j.status === "failed" ? failureMarkdown(j, ctx.where) : null,
  };
  return {
    id: `${parent}/job:${j.id}`,
    label: j.name,
    // The time first: it is short, and the failing line after it may be cut off.
    description: [ran, j.failure ?? look.words].filter((l) => l !== "").join(" · "),
    tooltip: [
      j.name,
      j.stage === null ? "" : `stage ${j.stage}`,
      look.words,
      j.failure ?? "",
      failedStep === undefined ? "" : `failed at step ${failedStep.number}: ${failedStep.name}`,
      j.allow_failure && j.class !== "warning_failure" ? "allowed to fail" : "",
      ran === "" ? "" : `ran ${ran}`,
      busy ? "a retry, play or cancel is on its way" : "",
    ]
      .filter((l) => l !== "")
      .join("\n"),
    icon: { id: look.icon, color: look.color },
    children: steps,
    // A failed job opens on its steps, so the failing one shows.
    expanded: failedStep !== undefined && j.class === "blocking_failure",
    url: j.web_url,
    jobUrl: j.web_url,
    account: ctx.watch.account,
    job: ref,
    pipeline: null,
    contextValue: context("job", j.web_url, j.web_url, [ref.retry ? "retryable" : "", ref.play ? "playable" : "", ref.cancel ? "cancellable" : "", ref.markdown === null ? "" : "copyable"]),
  };
}

/** A GitHub step: its look and how long it ran; a click opens the job's log at its section. */
function stepNode(parent: string, j: JobView, s: JobStep, ctx: Ctx): Node {
  const look = stepLook(s);
  const secs = stepSeconds(s, ctx.now);
  const ran = secs === null ? "" : formatDuration(secs);
  return {
    id: `${parent}/step:${s.number}`,
    label: s.name,
    description: [ran, look.icon === "pass" ? "" : look.words].filter((l) => l !== "").join(" · "),
    tooltip: [`step ${s.number}: ${s.name}`, look.words, ran === "" ? "" : `ran ${ran}`].filter((l) => l !== "").join("\n"),
    icon: { id: look.icon, color: look.color },
    children: [],
    expanded: false,
    url: j.web_url,
    jobUrl: j.web_url,
    account: ctx.watch.account,
    job: null,
    pipeline: null,
    step: { job: j.name, name: s.name },
    contextValue: context("step", j.web_url, j.web_url),
  };
}

/** A stage takes the look of its most newsworthy job, as GitLab Workflow's stages do. */
function stageNode(parent: string, stage: string | null, jobs: JobView[], ctx: Ctx): Node {
  const rank = (j: JobView): number => {
    const i = (JOB_SEVERITY as readonly string[]).indexOf(j.class);
    return i === -1 ? JOB_SEVERITY.indexOf("unknown") : i;
  };
  const worst = jobs.reduce((a, b) => (rank(b) < rank(a) ? b : a));
  const look = jobLook(worst);
  const ordered = failedFirst(jobs);
  const counts = new Map<string, number>();
  for (const j of ordered) {
    const w = jobLook(j).words;
    counts.set(w, (counts.get(w) ?? 0) + 1);
  }
  // The jobs with no stage have an id of their own, so a stage really named NO_STAGE is a different row.
  const id = stage === null ? `${parent}/nostage` : `${parent}/stage:${stage}`;
  const name = stage ?? NO_STAGE;
  return {
    id,
    label: name,
    description: `${look.words} · ${jobs.length} ${jobs.length === 1 ? "job" : "jobs"}`,
    tooltip: `stage ${name}: ${[...counts].map(([w, n]) => `${n} ${w}`).join(", ")}`,
    icon: { id: look.icon, color: look.color },
    children: ordered.map((j) => jobNode(id, j, ctx)),
    expanded: jobs.some((j) => j.class === "blocking_failure"),
    url: null,
    jobUrl: null,
    account: null,
    job: null,
    pipeline: null,
    contextValue: "stage",
  };
}

/**
 * The job nodes of one pipeline: in a "failures" view, or when the provider gave no job a
 * stage (GitHub), a flat list; otherwise grouped by stage, stages in pipeline order (the
 * lowest job id in each, as the popover orders them), jobs without one last.
 */
function jobNodes(parent: string, jobs: JobView[], ctx: Ctx): Node[] {
  const list = shown(jobs, ctx.mode);
  if (ctx.mode === "failures" || list.every((j) => j.stage === null)) return failedFirst(list).map((j) => jobNode(parent, j, ctx));
  // Keyed by the stage itself, so the jobs with none never merge with a stage named NO_STAGE.
  const groups = new Map<string | null, JobView[]>();
  for (const j of list) groups.set(j.stage, [...(groups.get(j.stage) ?? []), j]);
  // There is one no-stage group at most, so its Infinity is never compared with itself.
  const order = ([stage, g]: [string | null, JobView[]]): number => (stage === null ? Number.POSITIVE_INFINITY : Math.min(...g.map((j) => j.id)));
  return [...groups].sort((a, b) => order(a) - order(b)).map(([stage, g]) => stageNode(parent, stage, g, ctx));
}

/** A bridge with a blocking failure in it, at any depth: it opens with its pipeline, so the failure shows. */
function holdsFailure(b: BridgeView): boolean {
  return b.jobs.some((j) => j.class === "blocking_failure") || b.bridges.some(holdsFailure);
}

/** The bridges a mode lists, each keeping its index among all of them so its id does not move. */
function bridgeNodes(parent: string, bridges: BridgeView[], ctx: Ctx): Node[] {
  return bridges.flatMap((b, i) => (bridgeShown(b, ctx.mode) ? [bridgeNode(parent, b, i, ctx)] : []));
}

function bridgeNode(parent: string, b: BridgeView, index: number, ctx: Ctx): Node {
  const id = `${parent}/bridge:${index}:${b.name}`;
  const look = LOOKS[bridgeState(b.verdict)];
  const named = b.verdict_jobs.length === 0 ? "" : `: ${b.verdict_jobs.join(", ")}`;
  // Where the child's jobs are, in the tray's words for the confirm text and the copy.
  const where = ctx.watch.provider === "github" ? `workflow run ${b.name}` : b.child_id === null ? `child pipeline of ${b.name}` : `child pipeline #${b.child_id} of ${b.name}`;
  const children = [...bridgeNodes(id, b.bridges, ctx), ...jobNodes(id, b.jobs, { ...ctx, where })];
  const url = b.child_url ?? b.web_url;
  // From what the child's jobs did, not the verdict: a trigger allowed to fail reads as a
  // warning while its child has failed jobs to retry.
  const childRuns = b.verdict === "running" || b.jobs.some((j) => j.class === "live");
  const childFailed = b.verdict === "failed" || b.verdict === "canceled" || b.jobs.some((j) => FAILED.has(j.status));
  const ref = pipelineRef(b.child_url, where, ctx, b.bridges.length > 0, childRuns, childFailed);
  const busy = b.child_url !== null && ctx.busy.has(writeKey(b.child_url));
  return {
    id,
    label: b.name,
    description: `${verdictWords(b.verdict)}${named}`,
    tooltip: `${b.name}: ${verdictWords(b.verdict)}${named}${busy ? "\na cancel or retry is on its way" : ""}`,
    icon: busy ? { id: "sync~spin", color: null } : { id: look.icon, color: look.color },
    children,
    expanded: holdsFailure(b),
    url,
    jobUrl: null,
    account: ctx.watch.account,
    job: null,
    pipeline: ref,
    contextValue: context("bridge", url, null, pipelineWords(ref)),
  };
}

/** The statuses (the core's words, for either provider) of a pipeline a cancel can stop. */
const RUNNING = new Set(["created", "waiting_for_resource", "preparing", "pending", "running", "canceling", "scheduled", "waiting_for_callback"]);
/** The statuses of a pipeline, or a job, whose failed jobs a retry runs again. */
const FAILED = new Set(["failed", "canceled"]);

/**
 * Cancel and Retry Failed Jobs for a pipeline at `url`: offered only on an account that
 * allows writes, for a URL that is a pipeline's page, with nothing already in flight.
 */
function pipelineRef(url: string | null, label: string, ctx: Ctx, children: boolean, running: boolean, failed: boolean): PipelineRef | null {
  if (url === null || !ctx.watch.actions || !isPipelinePage(url) || ctx.busy.has(writeKey(url))) return null;
  return { url, label, watch: watchLabel(ctx.watch), provider: ctx.watch.provider, children, cancel: running, retry: !running && failed };
}

function pipelineWords(ref: PipelineRef | null): string[] {
  return ref === null ? [] : [ref.cancel ? "stoppable" : "", ref.retry ? "rerunnable" : ""];
}

/** How a pipeline row is drawn within its watch. */
type RowOptions = {
  /** The watch's newest pipeline: the one row that opens by itself. */
  newest: boolean;
  /** False when every row of the watch is on the same branch, which the watch's tooltip names instead. */
  showRef: boolean;
  /** When the snapshot arrived, so an estimate ticks between snapshots. */
  received: number;
  busy: ReadonlySet<string>;
  heads: ReadonlyMap<string, string | null>;
};

function pipelineNode(w: WatchView, p: PipelineView, now: number, opts: RowOptions): Node {
  const id = `watch:${w.id}/pipeline:${p.id}`;
  const look = LOOKS[p.state];
  const when = age(p.created_at, now);
  const left = p.eta === null ? null : etaWords(etaRemaining(p.eta, now - opts.received));
  // The commit checked out in the workspace (a tree row cannot draw a codicon in its
  // description, so the marker is the words, first).
  const folder = opts.heads.get(p.sha);
  const mine = folder === undefined ? null : `your commit${folder === null ? "" : ` in ${folder}`}`;
  const number = p.iid === null ? `#${p.id}` : `#${p.iid}`;
  const ctx: Ctx = { now, mode: w.jobs, watch: w, busy: opts.busy, where: `${w.provider === "github" ? "workflow run" : "pipeline"} ${number}` };
  const children = [...jobNodes(id, p.parent_jobs, ctx), ...bridgeNodes(id, p.bridges, ctx)];
  // The pipeline's own status decides, not `live`, which also counts its children: a parent
  // waiting on a child still runs, and one that has settled is not stopped by its child.
  const ref = pipelineRef(p.web_url, ctx.where, ctx, p.bridges.length > 0, RUNNING.has(p.status), p.failures.length > 0 || FAILED.has(p.status));
  const busy = p.web_url !== null && opts.busy.has(writeKey(p.web_url));
  return {
    id,
    label: `${number} ${p.sha7}${p.title === null ? "" : ` ${p.title}`}`,
    // Age first, then what started it: a narrow side bar cuts the end off, and the
    // branch is the least news when the watch pins one (then it is left out).
    description: [mine, when, left, p.source, opts.showRef ? p.ref : null].filter((x): x is string => x !== null && x !== "").join(" · "),
    tooltip: [
      mine ?? "",
      `${look.words} (deploy: ${p.deploy})`,
      p.eta === null ? "" : `usually deploys in ${approxDuration(p.eta.typical_secs)}: ${left}`,
      `commit ${p.sha}`,
      `branch ${p.ref}`,
      p.source === null ? "" : `source ${p.source}`,
      p.created_at === null ? "" : `created ${p.created_at} (${when})`,
      p.failures.length === 0 ? "" : `failures: ${p.failures.join(", ")}`,
      busy ? "a cancel or retry is on its way" : "",
    ]
      .filter((l) => l !== "")
      .join("\n"),
    icon: busy ? { id: "sync~spin", color: null } : { id: look.icon, color: look.color },
    children,
    expanded: opts.newest,
    url: p.web_url,
    jobUrl: null,
    account: ctx.watch.account,
    job: null,
    pipeline: ref,
    contextValue: context("pipeline", p.web_url, null, pipelineWords(ref)),
  };
}

function errorNode(id: string, error: string): Node {
  return {
    id,
    label: error,
    description: "",
    tooltip: error,
    icon: { id: "warning", color: "list.warningForeground" },
    children: [],
    expanded: false,
    url: null,
    jobUrl: null,
    account: null,
    job: null,
    pipeline: null,
    contextValue: "error",
  };
}

function watchNode(w: WatchView, now: number, received: number, busy: ReadonlySet<string>, heads: ReadonlyMap<string, string | null>): Node {
  const state = rowState(w) ?? "unknown";
  const look = LOOKS[state];
  const refs = new Set(w.rows.map((r) => r.ref));
  const oneRef = refs.size === 1 ? [...refs][0] : null;
  const sorted = [...w.rows].sort((a, b) => b.id - a.id);
  const rows = sorted.map((r, i) => pipelineNode(w, r, now, { newest: i === 0, showRef: oneRef === null, received, busy, heads }));
  const children = w.error === null ? rows : [errorNode(`watch:${w.id}/error`, w.error), ...rows];
  return {
    id: `watch:${w.id}`,
    label: watchLabel(w),
    description: `${look.words}${w.role === "primary" ? "" : " (secondary)"}`,
    tooltip: [`${w.name === null ? w.id : `${w.name} (${w.id})`}, a ${w.role} watch: ${look.words}`, oneRef === null ? "" : `every pipeline here is on ${oneRef}`, w.error ?? ""].filter((l) => l !== "").join("\n"),
    icon: { id: look.icon, color: look.color },
    children,
    expanded: w.role === "primary",
    url: null,
    jobUrl: null,
    account: null,
    job: null,
    pipeline: null,
    contextValue: "watch",
  };
}

/** The snapshot's own errors (not tied to one watch) first, then every watch. */
export function buildTree(s: Snapshot, now: number, opts: TreeOptions = {}): Node[] {
  const busy = opts.busy ?? new Set<string>();
  const heads = opts.heads ?? new Map<string, string | null>();
  return [...errorLines(s).map((e, i) => errorNode(`error:${i}`, e)), ...s.watches.map((w) => watchNode(w, now, opts.received ?? now, busy, heads))];
}

/** Whether anything drawn from this snapshot changes with the clock alone: an estimate, or a running job's time. */
export function ticks(s: Snapshot): boolean {
  const live = (jobs: JobView[], bridges: BridgeView[]): boolean => jobs.some((j) => j.class === "live" && j.started_at !== null) || bridges.some((b) => live(b.jobs, b.bridges));
  return s.watches.some((w) => w.rows.some((r) => r.eta !== null || live(r.parent_jobs, r.bridges)));
}
