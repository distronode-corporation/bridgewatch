// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Finding and running the bridgewatch CLI. Every run is `spawn(file, args)` with no
// shell, so nothing in a path, a sha or a job URL is ever parsed as shell syntax, and
// the CLI reads the same config file and the same sign-in it reads in a terminal.

import { type ChildProcess, spawn } from "node:child_process";
import { constants, promises as fs } from "node:fs";
import { homedir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";

import { TextLines } from "./stream";

/** Where the README says how to install the CLI. */
export const INSTALL_URL = "https://github.com/distronode-corporation/bridgewatch#install";
/** Where the docs say how to sign in. */
export const SIGN_IN_URL = "https://github.com/distronode-corporation/bridgewatch/blob/main/docs/setup.md";
/** Where the docs say how to allow retry and play (`actions = true`). */
export const ACTIONS_URL = "https://github.com/distronode-corporation/bridgewatch/blob/main/docs/retry-and-play.md";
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

export type Settings = { cliPath: string; configPath: string };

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
export function fallbackDirs(home: string = homedir()): string[] {
  return ["/opt/homebrew/bin", "/usr/local/bin", join(home, ".cargo", "bin"), join(home, ".local", "bin"), join(home, ".npm-global", "bin")];
}

async function isExecutable(path: string): Promise<boolean> {
  try {
    const st = await fs.stat(path);
    if (!st.isFile()) return false;
    await fs.access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * The CLI to run: the configured path when there is one (an absolute path to an
 * executable file, nothing else), else `bridgewatch` from PATH, else from
 * {@link fallbackDirs}. Null means none was found.
 */
export async function resolveCli(configured: string, pathEnv: string | undefined, extraDirs: string[] = fallbackDirs()): Promise<string | null> {
  const wanted = configured.trim();
  if (wanted !== "") {
    const expanded = wanted === "~" || wanted.startsWith("~/") ? join(homedir(), wanted.slice(1)) : wanted;
    return isAbsolute(expanded) && (await isExecutable(expanded)) ? expanded : null;
  }
  const dirs = (pathEnv ?? "").split(delimiter).filter((d) => d !== "" && isAbsolute(d));
  for (const dir of [...dirs, ...extraDirs]) {
    const candidate = join(dir, "bridgewatch");
    if (await isExecutable(candidate)) return candidate;
  }
  return null;
}

/** `--config <path>` ahead of the subcommand when a config file is set. */
export function withConfig(settings: Settings, args: string[]): string[] {
  const config = settings.configPath.trim();
  return config === "" ? args : ["--config", config, ...args];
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

export type RunResult = { code: number | null; signal: NodeJS.Signals | null; stdout: string; stderr: string };

export type Spawner = (file: string, args: string[]) => ChildProcess;

/**
 * Spawn with no shell, stdin closed, from the home directory: the CLI reads its config
 * from its own lookup, never from the workspace, and `wait` is always given `--sha`, so
 * nothing depends on where it starts.
 */
export const defaultSpawner: Spawner = (file, args) =>
  spawn(file, args, { shell: false, stdio: ["ignore", "pipe", "pipe"], cwd: homedir(), env: { ...process.env, NO_COLOR: "1" } });

/** The spawn failed because the file is not there or cannot be run. */
export function isMissing(error: NodeJS.ErrnoException): boolean {
  return error.code === "ENOENT" || error.code === "EACCES" || error.code === "ENOTDIR";
}

export type Run = {
  child: ChildProcess;
  /** Resolves when the process has exited and its pipes are drained; rejects only if it never started. */
  done: Promise<RunResult>;
  /** Called with each complete line of stderr as it arrives, for progress (an over-long line as a bare newline). */
  onStderr?: (text: string) => void;
};

/** Run once to completion, collecting stdout and stderr. */
export function runOnce(spawner: Spawner, file: string, args: string[]): Run {
  const child = spawner(file, args);
  const run: Run = { child, done: Promise.resolve({ code: null, signal: null, stdout: "", stderr: "" }) };
  run.done = new Promise<RunResult>((resolve, reject) => {
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    child.stdout?.on("data", (c: Buffer) => out.push(c));
    const lines = new TextLines();
    child.stderr?.on("data", (c: Buffer) => {
      err.push(c);
      for (const line of lines.push(c)) run.onStderr?.(line);
    });
    child.on("error", reject);
    child.on("close", (code, signal) => {
      run.onStderr?.(lines.end());
      resolve({ code, signal, stdout: Buffer.concat(out).toString("utf8"), stderr: Buffer.concat(err).toString("utf8") });
    });
  });
  return run;
}
