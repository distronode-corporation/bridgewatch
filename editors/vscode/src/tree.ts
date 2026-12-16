// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The Watches view as plain data: watches, then each watch's pipelines (branch, age,
// commit and source), then each pipeline's bridges, nested as deep as the CLI walked
// them, with the blocking failures under the bridge (or parent) that holds them. The
// vscode adapter in view.ts only turns these into TreeItems.

import { type BridgeView, type JobView, type PipelineView, type Snapshot, type WatchView, rowState } from "./snapshot";
import { LOOKS, age, bridgeState, verdictWords } from "./status";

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

function jobNode(parent: string, j: JobView): Node {
  const look = LOOKS.failed;
  return {
    id: `${parent}/job:${j.id}`,
    label: j.name,
    description: j.failure ?? j.status,
    tooltip: [j.name, j.stage === null ? "" : `stage ${j.stage}`, j.failure ?? `status ${j.status}`].filter((l) => l !== "").join("\n"),
    icon: { id: look.icon, color: look.color },
    children: [],
    expanded: false,
    url: j.web_url,
    jobUrl: j.web_url,
    contextValue: context("job", j.web_url, j.web_url),
  };
}

function failedJobs(parent: string, jobs: JobView[]): Node[] {
  return jobs.filter((j) => j.class === "blocking_failure").map((j) => jobNode(parent, j));
}

function bridgeNode(parent: string, b: BridgeView, index: number): Node {
  const id = `${parent}/bridge:${index}:${b.name}`;
  const look = LOOKS[bridgeState(b.verdict)];
  const named = b.verdict_jobs.length === 0 ? "" : `: ${b.verdict_jobs.join(", ")}`;
  const children = [...b.bridges.map((c, i) => bridgeNode(id, c, i)), ...failedJobs(id, b.jobs)];
  const url = b.child_url ?? b.web_url;
  return {
    id,
    label: b.name,
    description: `${verdictWords(b.verdict)}${named}`,
    tooltip: `${b.name}: ${verdictWords(b.verdict)}${named}`,
    icon: { id: look.icon, color: look.color },
    children,
    expanded: false,
    url,
    jobUrl: null,
    contextValue: context("bridge", url, null),
  };
}

export function pipelineNode(watchId: string, p: PipelineView, now: number): Node {
  const id = `watch:${watchId}/pipeline:${p.id}`;
  const look = LOOKS[p.state];
  const when = age(p.created_at, now);
  const children = [...failedJobs(id, p.parent_jobs), ...p.bridges.map((b, i) => bridgeNode(id, b, i))];
  const number = p.iid === null ? `#${p.id}` : `#${p.iid}`;
  return {
    id,
    label: `${number} ${p.sha7}${p.title === null ? "" : ` ${p.title}`}`,
    description: [p.ref, p.source, when].filter((x): x is string => x !== null && x !== "").join(" · "),
    tooltip: [
      `${look.words} (deploy: ${p.deploy})`,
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
    expanded: false,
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

export function watchNode(w: WatchView, now: number): Node {
  const state = rowState(w) ?? "unknown";
  const look = LOOKS[state];
  const rows = [...w.rows].sort((a, b) => b.id - a.id).map((r) => pipelineNode(w.id, r, now));
  const children = w.error === null ? rows : [errorNode(`watch:${w.id}/error`, w.error), ...rows];
  return {
    id: `watch:${w.id}`,
    label: w.id,
    description: `${look.words}${w.role === "primary" ? "" : " (secondary)"}`,
    tooltip: `${w.id}, a ${w.role} watch: ${look.words}${w.error === null ? "" : `\n${w.error}`}`,
    icon: { id: look.icon, color: look.color },
    children,
    expanded: w.role === "primary",
    url: null,
    jobUrl: null,
    contextValue: "watch",
  };
}

/** The snapshot's own errors (not tied to one watch) first, then every watch. */
export function buildTree(s: Snapshot, now: number): Node[] {
  return [...s.errors.map((e, i) => errorNode(`error:${i}`, e)), ...s.watches.map((w) => watchNode(w, now))];
}
