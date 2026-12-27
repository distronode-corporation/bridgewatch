// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the view offers on a job besides its log: Retry (a failed or canceled job), Play
// (a GitLab manual job) and Cancel (a running one), only where the watch's account has
// `actions = true`, and Copy Failure, the same Markdown the tray copies. On a pipeline or
// a child pipeline: Cancel while it runs, Retry Failed Jobs once it has failed. Pure
// functions; the extension runs the CLI.
//
// Nothing here decides whether a write is ALLOWED: `bridgewatch retry`, `play` and
// `cancel` refuse unless the account has `actions = true` (exit 78, before any token is
// read). `actions` on the watch only decides whether the item is offered.

import type { JobView } from "./snapshot";

export type JobAction = "retry" | "play" | "cancel";

/** What can be done to a whole pipeline: `bridgewatch cancel`, `bridgewatch retry --failed`. */
export type PipelineWrite = "cancel" | "retry";

/** Retry: a failed or canceled job with a page, on an account that allows it. */
export function canRetry(j: Pick<JobView, "status" | "web_url">, actions: boolean): boolean {
  return actions && j.web_url !== null && (j.status === "failed" || j.status === "canceled");
}

/** Play: a GitLab manual job with a page, on an account that allows it. GitHub has none. */
export function canPlay(j: Pick<JobView, "status" | "web_url">, actions: boolean, provider: string): boolean {
  return actions && provider === "gitlab" && j.web_url !== null && j.status === "manual";
}

/** Cancel: a job still running or waiting to, with a page, on an account that allows it. */
export function canCancel(j: Pick<JobView, "class" | "web_url">, actions: boolean): boolean {
  return actions && j.web_url !== null && j.class === "live";
}

/**
 * A pipeline's page, as `bridgewatch cancel` and `retry --failed` take one: GitLab's
 * `.../-/pipelines/<id>`, GitHub's `.../actions/runs/<run>` (not one attempt's, which it
 * refuses: GitHub acts on the whole run). Anything else is not offered, rather than refused by the CLI.
 */
export function isPipelinePage(url: string | null): boolean {
  if (url === null) return false;
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return false;
  return /\/-\/pipelines\/\d+\/?$/.test(u.pathname) || /^\/[^/]+\/[^/]+\/actions\/runs\/\d+\/?$/.test(u.pathname);
}

/**
 * What a write is in flight on, one at a time: the URL itself, except that every page of a
 * GitHub workflow run (a job's, an attempt's) is that run's, since GitHub cancels a run
 * whole. A URL that does not parse is its own key.
 */
export function writeKey(url: string): string {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return url;
  }
  const run = /^\/[^/]+\/[^/]+\/actions\/runs\/\d+/.exec(u.pathname);
  return run === null ? url : `${u.origin}${run[0]}`;
}

/** The longest run of backticks in `text`. */
function longestBacktickRun(text: string): number {
  let longest = 0;
  for (const run of text.match(/`+/g) ?? []) longest = Math.max(longest, run.length);
  return longest;
}

/** `text` as a Markdown code span that survives its own backticks (CommonMark's rule). */
export function codeSpan(text: string): string {
  const fence = "`".repeat(longestBacktickRun(text) + 1);
  const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
  return `${fence}${pad}${text}${pad}${fence}`;
}

/**
 * The project a job's page is in, for words only: `group/project` out of a GitLab job URL,
 * `owner/repo` out of a GitHub one. Never used to route anything.
 */
export function projectOf(url: string | null): string | null {
  if (url === null) return null;
  let path: string;
  try {
    path = new URL(url).pathname;
  } catch {
    return null;
  }
  const gitlab = path.split("/-/jobs/")[0];
  if (gitlab !== path) return gitlab.replace(/^\/+/, "") || null;
  const github = /^\/([^/]+\/[^/]+)\/actions\/runs\//.exec(path);
  return github === null ? null : github[1];
}

/**
 * A failed job as Markdown, byte for byte what the tray's "Copy failure as Markdown" writes
 * (`failureMarkdown` in src/components/jobs/tools.ts): what failed and where, the first
 * failing line in a fence its own backticks cannot close, and the job's link.
 */
export function failureMarkdown(j: Pick<JobView, "name" | "web_url" | "failure">, where: string): string {
  const place = [projectOf(j.web_url), where].filter((part) => part !== null && part !== "").join(", ");
  const parts = [`${codeSpan(j.name)} failed${place === "" ? "" : ` in ${place}`}.`];
  const line = j.failure?.trim() ?? "";
  if (line !== "") {
    const fence = "`".repeat(Math.max(3, longestBacktickRun(line) + 1));
    parts.push(`${fence}\n${line}\n${fence}`);
  }
  if (j.web_url !== null) parts.push(j.web_url);
  return `${parts.join("\n\n")}\n`;
}

/**
 * The question asked before a write, naming the job, where it is and the watch. GitHub
 * cancels whole workflow runs, so a cancel there says the run stops, not only the job.
 */
export function confirmText(action: JobAction, name: string, where: string, watch: string, provider = "gitlab"): string {
  if (action === "cancel" && provider === "github") return `Cancel the whole ${where} on ${watch}? GitHub cancels workflow runs, not jobs, so every job in it stops, not only ${name}.`;
  const verb = { retry: "Retry job", play: "Start manual job", cancel: "Cancel job" }[action];
  return `${verb} ${name} in ${where} on ${watch}?`;
}

/** What a pipeline's retry runs again: GitLab's canceled jobs too, GitHub's failed ones. */
export function retriedJobs(provider: string): string {
  return provider === "gitlab" ? "failed and canceled jobs" : "failed jobs";
}

/**
 * The question asked before a pipeline write; a retry of a pipeline with children says they
 * are left alone. GitLab cancels a child with its parent when the trigger job depends on it,
 * and the view may not show one (not read, or not started yet), so a cancel there always
 * says so.
 */
export function pipelineConfirmText(action: PipelineWrite, label: string, watch: string, children: boolean, provider = "gitlab"): string {
  if (action === "cancel" && provider === "gitlab") return `Cancel ${label} on ${watch}? Pipelines it started can be canceled with it, also ones not shown here.`;
  const ask = action === "cancel" ? `Cancel ${label} on ${watch}?` : `Retry the ${retriedJobs(provider)} of ${label} on ${watch}?`;
  if (!children) return ask;
  const left = provider === "gitlab" ? "Child pipelines it already started" : "Its child pipelines";
  return `${ask} ${left} are left as they are: act on each from its own row.`;
}

/** One item of **Pipeline Actions**, the status bar's quick pick. */
export type PipelineAction = { action: "log" | "retry" | "cancelPipeline" | "retryFailed" | "open" | "wait" | "show" | "restart"; label: string; detail?: string };

/** What the quick pick is built from: the chosen watch's newest pipeline and its first failure, if it failed. */
export type PipelineActionInput = {
  /** The watch's newest pipeline, with sha, branch and age already worded for the detail line; none before its first row. */
  row: { number: string; url: string | null; detail: string; cancel: boolean; retryFailed: boolean } | null;
  /** The first blocking failure of a failed newest pipeline. */
  failure: { name: string; line: string | null; url: string | null; retry: boolean } | null;
  /** The workspace is trusted, so Wait for This Commit may read its git repository. */
  trusted: boolean;
};

/**
 * The items, most useful first: the failure's log and its retry when the newest pipeline
 * failed, then Cancel or Retry Failed Jobs of the pipeline where its account allows them,
 * the pipeline's page, then Wait for This Commit, Show Watches and Restart. An item
 * that does not apply is left out, not disabled, as GitLab Workflow's pipeline actions are.
 */
export function pipelineActions(input: PipelineActionInput): PipelineAction[] {
  const items: PipelineAction[] = [];
  const f = input.failure;
  if (f !== null && f.url !== null) items.push({ action: "log", label: `$(output) Open Log of ${f.name}`, ...(f.line === null ? {} : { detail: f.line }) });
  if (f !== null && f.retry) items.push({ action: "retry", label: `$(debug-restart) Retry ${f.name}` });
  const r = input.row;
  if (r !== null && r.cancel) items.push({ action: "cancelPipeline", label: `$(debug-stop) Cancel Pipeline ${r.number}` });
  if (r !== null && r.retryFailed) items.push({ action: "retryFailed", label: `$(debug-restart) Retry Failed Jobs of Pipeline ${r.number}` });
  if (r !== null && r.url !== null) items.push({ action: "open", label: `$(link-external) Open Pipeline ${r.number} in Browser`, detail: r.detail });
  if (input.trusted) items.push({ action: "wait", label: "$(watch) Wait for This Commit" });
  items.push({ action: "show", label: "$(list-tree) Show Watches" }, { action: "restart", label: "$(refresh) Restart the Watch" });
  return items;
}
