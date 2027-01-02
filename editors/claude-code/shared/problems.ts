// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the bridgewatch CLI says when it cannot answer, and what to do about it: its exit
// codes, its messages, a sign-in that is missing, and where its installers put it.

/** Where the README says how to install the CLI. */
export const INSTALL_URL = "https://github.com/distronode-corporation/bridgewatch#install";
/** Where the docs say how to sign in. */
export const SIGN_IN_URL = "https://github.com/distronode-corporation/bridgewatch/blob/main/docs/setup.md";
/** Where the README walks through a first config. */
export const SETUP_URL = "https://github.com/distronode-corporation/bridgewatch#quick-start";

/** The exit codes the CLI documents (docs/cli.md, Exit codes). */
export const EXIT = {
  OK: 0,
  FAILED: 1,
  DEPLOYED_WITH_FAILURE: 2,
  PENDING: 3,
  UNKNOWN: 4,
  USAGE: 64,
  ERROR: 70,
  CONFIG: 78,
  TIMEOUT: 124,
} as const;

/** How long to wait before a `watch` that ended is started again: the nth entry after n runs without a snapshot, then the last. */
export const BACKOFF_MS = [1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000] as const;

/**
 * Why the CLI could not give an answer, in the words a person can act on.
 *   missing        no CLI at the configured path, or none on PATH
 *   not_signed_in  an account needs `bridgewatch auth login`
 *   config         exit 78: no config file, or one that does not load
 *   failed         anything else, with the CLI's own message
 */
export type Problem =
  | { kind: "missing"; configured: string | null }
  | { kind: "not_signed_in"; account: string | null; message: string }
  | { kind: "config"; message: string }
  | { kind: "failed"; code: number | null; message: string };

/**
 * Directories a GUI-launched editor often lacks on its PATH, where the CLI's own
 * install routes put it: Homebrew on Apple Silicon and Intel, `cargo install`, and a
 * user-level npm prefix. Searched after PATH, never before it.
 */
export function installDirs(home: string): string[] {
  return ["/opt/homebrew/bin", "/usr/local/bin", `${home}/.cargo/bin`, `${home}/.local/bin`, `${home}/.npm-global/bin`];
}

/**
 * Tokens and things shaped like them, replaced before any CLI text reaches the output
 * channel or a message. The CLI does not print tokens; this is the second line of
 * defence for a token command or a proxy that does.
 */
const SECRET_PATTERNS: RegExp[] = [
  /\b(?:glpat|gloas|glrt|gldt|glptt|glsoat|glffct|glimt|glagent)-[A-Za-z0-9_-]{10,}/g,
  /\bgh[pousr]_[A-Za-z0-9]{20,}/g,
  /\bgithub_pat_[A-Za-z0-9_]{20,}/g,
  /\b(Bearer|PRIVATE-TOKEN:?|token[=:])\s*[A-Za-z0-9._~+/=-]{12,}/gi,
];

export function redact(text: string): string {
  let out = text;
  for (const re of SECRET_PATTERNS) {
    out = out.replace(re, (_match, label?: string) => (typeof label === "string" ? `${label} [redacted]` : "[redacted]"));
  }
  return out;
}

/** The CLI's `tracing` lines on stderr (`<timestamp>  INFO target: message`): log noise, not an answer. */
const TRACING_LINE = /^\d{4}-\d{2}-\d{2}T\S+\s+(TRACE|DEBUG|INFO|WARN|ERROR)\s/;

/** The lines of stderr that are the CLI talking to a person, with its log lines left out. */
export function messageLines(stderr: string): string[] {
  return stderr
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "" && !TRACING_LINE.test(l));
}

// The two sentences of the core's `sign_in_again_message` (client/mod.rs).
const NOT_SIGNED_IN = /is not signed in to|sign-in of account "[^"]*" has expired or was revoked/;
const ACCOUNT = /bridgewatch auth login --account ([A-Za-z0-9_.-]+)/;

/** A sign-in problem in any text the CLI produced (stderr, a watch's error, a wait's reason). */
export function signInProblem(text: string): Reported | null {
  if (!NOT_SIGNED_IN.test(text)) return null;
  return { kind: "not_signed_in", account: ACCOUNT.exec(text)?.[1] ?? null, message: redact(text.trim()) };
}

/** A problem the CLI reported itself, as opposed to a CLI that is not there. */
export type Reported = Exclude<Problem, { kind: "missing" }>;

/** What a finished run that did not answer means. */
export function classifyExit(code: number | null, stderr: string): Reported {
  const lines = messageLines(stderr);
  const errors = lines.filter((l) => l.startsWith("error"));
  const message = redact((errors.length > 0 ? errors : lines).join("\n")) || `bridgewatch exited with ${code ?? "a signal"}`;
  // The error lines alone when there are any, so a warning printed first is not quoted.
  const signIn = signInProblem((errors.length > 0 ? errors : lines).join("\n"));
  if (signIn !== null) return signIn;
  if (code === EXIT.CONFIG) return { kind: "config", message };
  return { kind: "failed", code, message };
}
