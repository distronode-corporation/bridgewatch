// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the view offers on a job besides its log: Retry (a failed or canceled job) and Play
// (a GitLab manual job), only where the watch's account has `actions = true`, and Copy
// Failure, the same Markdown the tray copies. Pure functions; the extension runs the CLI.
//
// Nothing here decides whether a write is ALLOWED: `bridgewatch retry` and `play` refuse
// unless the account has `actions = true` (exit 78, before any token is read). `actions`
// on the watch only decides whether the item is offered.

import type { JobView } from "./snapshot";

export type JobAction = "retry" | "play";

/** Retry: a failed or canceled job with a page, on an account that allows it. */
export function canRetry(j: Pick<JobView, "status" | "web_url">, actions: boolean): boolean {
  return actions && j.web_url !== null && (j.status === "failed" || j.status === "canceled");
}

/** Play: a GitLab manual job with a page, on an account that allows it. GitHub has none. */
export function canPlay(j: Pick<JobView, "status" | "web_url">, actions: boolean, provider: string): boolean {
  return actions && provider === "gitlab" && j.web_url !== null && j.status === "manual";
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

/** The question asked before a write, naming the job, where it is and the watch. */
export function confirmText(action: JobAction, name: string, where: string, watch: string): string {
  return `${action === "play" ? "Start manual job" : "Retry job"} ${name} in ${where} on ${watch}?`;
}
