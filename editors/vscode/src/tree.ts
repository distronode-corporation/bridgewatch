// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The Watches view as plain data: watches, then each watch's pipelines (branch, age,
// commit and source), then each pipeline's bridges, nested as deep as the CLI walked
// them, with the blocking failures under the bridge (or parent) that holds them. The
// vscode adapter in view.ts only turns these into TreeItems.

import { type BridgeView, type JobView, type PipelineView, type Snapshot, type WatchView, rowState } from "./snapshot";
import { LOOKS, age, approxDuration, bridgeState, etaRemaining, etaWords, formatDuration, jobSeconds, verdictWords } from "./status";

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
  /**
   * Space-separated words the view's menus match: the kind (`watch`, `pipeline`, `bridge`,
   * `job`, `error`), then `link` when it opens in the browser and `log` when it has a log.
   */
  contextValue: string;
};

function context(kind: string, url: string | null, jobUrl: string | null): string {
  return [kind, url === null ? "" : "link", jobUrl === null ? "" : "log"].filter((w) => w !== "").join(" ");
}

function jobNode(parent: string, j: JobView, now: number): Node {
  const look = LOOKS.failed;
  const secs = jobSeconds(j, now);
  const ran = secs === null ? "" : formatDuration(secs);
  return {
    id: `${parent}/job:${j.id}`,
    label: j.name,
    // The time first: it is short, and the failing line after it may be cut off.
    description: [ran, j.failure ?? j.status].filter((l) => l !== "").join(" · "),
    tooltip: [j.name, j.stage === null ? "" : `stage ${j.stage}`, j.failure ?? `status ${j.status}`, ran === "" ? "" : `ran ${ran}`].filter((l) => l !== "").join("\n"),
    icon: { id: look.icon, color: look.color },
    children: [],
    expanded: false,
    url: j.web_url,
    jobUrl: j.web_url,
    contextValue: context("job", j.web_url, j.web_url),
  };
}

function failedJobs(parent: string, jobs: JobView[], now: number): Node[] {
  return jobs.filter((j) => j.class === "blocking_failure").map((j) => jobNode(parent, j, now));
}

/** A bridge with a blocking failure in it, at any depth: it opens with its pipeline, so the failure shows. */
function holdsFailure(b: BridgeView): boolean {
  return b.jobs.some((j) => j.class === "blocking_failure") || b.bridges.some(holdsFailure);
}

function bridgeNode(parent: string, b: BridgeView, index: number, now: number): Node {
  const id = `${parent}/bridge:${index}:${b.name}`;
  const look = LOOKS[bridgeState(b.verdict)];
  const named = b.verdict_jobs.length === 0 ? "" : `: ${b.verdict_jobs.join(", ")}`;
  const children = [...b.bridges.map((c, i) => bridgeNode(id, c, i, now)), ...failedJobs(id, b.jobs, now)];
  const url = b.child_url ?? b.web_url;
  return {
    id,
    label: b.name,
    description: `${verdictWords(b.verdict)}${named}`,
    tooltip: `${b.name}: ${verdictWords(b.verdict)}${named}`,
    icon: { id: look.icon, color: look.color },
    children,
    expanded: holdsFailure(b),
    url,
    jobUrl: null,
    contextValue: context("bridge", url, null),
  };
}

/** How a pipeline row is drawn within its watch. */
export type RowOptions = {
  /** The watch's newest pipeline: the one row that opens by itself. */
  newest: boolean;
  /** False when every row of the watch is on the same branch, which the watch's tooltip names instead. */
  showRef: boolean;
  /** When the snapshot arrived, so an estimate ticks between snapshots. */
  received: number;
};

export function pipelineNode(watchId: string, p: PipelineView, now: number, opts: RowOptions = { newest: false, showRef: true, received: now }): Node {
  const id = `watch:${watchId}/pipeline:${p.id}`;
  const look = LOOKS[p.state];
  const when = age(p.created_at, now);
  const left = p.eta === null ? null : etaWords(etaRemaining(p.eta, now - opts.received));
  const children = [...failedJobs(id, p.parent_jobs, now), ...p.bridges.map((b, i) => bridgeNode(id, b, i, now))];
  const number = p.iid === null ? `#${p.id}` : `#${p.iid}`;
  return {
    id,
    label: `${number} ${p.sha7}${p.title === null ? "" : ` ${p.title}`}`,
    // Age first, then what started it: a narrow side bar cuts the end off, and the
    // branch is the least news when the watch pins one (then it is left out).
    description: [when, left, p.source, opts.showRef ? p.ref : null].filter((x): x is string => x !== null && x !== "").join(" · "),
    tooltip: [
      `${look.words} (deploy: ${p.deploy})`,
      p.eta === null ? "" : `usually deploys in ${approxDuration(p.eta.typical_secs)}: ${left}`,
      `commit ${p.sha}`,
      `branch ${p.ref}`,
      p.source === null ? "" : `source ${p.source}`,
      p.created_at === null ? "" : `created ${p.created_at} (${when})`,
      p.failures.length === 0 ? "" : `failures: ${p.failures.join(", ")}`,
    ]
      .filter((l) => l !== "")
      .join("\n"),
    icon: { id: look.icon, color: look.color },
    children,
    expanded: opts.newest,
    url: p.web_url,
    jobUrl: null,
    contextValue: context("pipeline", p.web_url, null),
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
    contextValue: "error",
  };
}

export function watchNode(w: WatchView, now: number, received: number = now): Node {
  const state = rowState(w) ?? "unknown";
  const look = LOOKS[state];
  const refs = new Set(w.rows.map((r) => r.ref));
  const oneRef = refs.size === 1 ? [...refs][0] : null;
  const sorted = [...w.rows].sort((a, b) => b.id - a.id);
  const rows = sorted.map((r, i) => pipelineNode(w.id, r, now, { newest: i === 0, showRef: oneRef === null, received }));
  const children = w.error === null ? rows : [errorNode(`watch:${w.id}/error`, w.error), ...rows];
  return {
    id: `watch:${w.id}`,
    label: w.id,
    description: `${look.words}${w.role === "primary" ? "" : " (secondary)"}`,
    tooltip: [`${w.id}, a ${w.role} watch: ${look.words}`, oneRef === null ? "" : `every pipeline here is on ${oneRef}`, w.error ?? ""].filter((l) => l !== "").join("\n"),
    icon: { id: look.icon, color: look.color },
    children,
    expanded: w.role === "primary",
    url: null,
    jobUrl: null,
    contextValue: "watch",
  };
}

/** The snapshot's own errors (not tied to one watch) first, then every watch. `received` is when the snapshot arrived. */
export function buildTree(s: Snapshot, now: number, received: number = now): Node[] {
  return [...s.errors.map((e, i) => errorNode(`error:${i}`, e)), ...s.watches.map((w) => watchNode(w, now, received))];
}

/** Whether anything drawn from this snapshot changes with the clock alone: an estimate, or a running job's time. */
export function ticks(s: Snapshot): boolean {
  const live = (jobs: JobView[], bridges: BridgeView[]): boolean => jobs.some((j) => j.class === "live" && j.started_at !== null) || bridges.some((b) => live(b.jobs, b.bridges));
  return s.watches.some((w) => w.rows.some((r) => r.eta !== null || live(r.parent_jobs, r.bridges)));
}
