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

import { installDirs } from "./problems";
import { TextLines } from "./stream";

export { EXIT, INSTALL_URL, type Problem, type Reported, SETUP_URL, SIGN_IN_URL, classifyExit, messageLines, redact, signInProblem } from "./problems";

/** Where the docs say how to allow retry and play (`actions = true`). */
export const ACTIONS_URL = "https://github.com/distronode-corporation/bridgewatch/blob/main/docs/retry-and-play.md";

export type Settings = { cliPath: string; configPath: string };

/** {@link installDirs} of the person running the editor. */
export const fallbackDirs = (home: string = homedir()): string[] => installDirs(home);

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
