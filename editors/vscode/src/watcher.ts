// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// One long-running `bridgewatch watch --json`, kept alive. The CLI polls on its own
// intervals and prints a line only when something changed, so this only has to read
// lines, restart the process when it ends, and stop it when the extension does.
//
// Restarts back off: 1 s, 2 s, 4 s, ... up to a minute, and back to 1 s once a run has
// produced a snapshot. A run that ends with a configuration or usage error (exit 78 or
// 64) is not restarted: the same file gives the same answer, so it waits for Restart or
// a settings change. A CLI that is not there is not restarted either.

import type { ChildProcess } from "node:child_process";

import { EXIT, type Problem, type Spawner, classifyExit, isMissing, messageLines, redact } from "./cli";
import type { Notification, Snapshot } from "./snapshot";
import { LineDecoder, type StreamEvent, TextLines } from "./stream";

export const BACKOFF_MS = [1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000] as const;
/** How long a stopped child gets to exit on SIGTERM before SIGKILL. */
export const KILL_GRACE_MS = 3_000;

export type Timers = {
  set(fn: () => void, ms: number): unknown;
  clear(handle: unknown): void;
};

export const realTimers: Timers = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
};

export type WatcherEvents = {
  snapshot(s: Snapshot): void;
  /**
   * `context` is the last snapshot the same run printed, which the notification is about:
   * the view may hold another run's by now, or none of this run's latest.
   */
  notify(n: Notification, context: Snapshot | null): void;
  /** The CLI could not answer, or stopped answering. Cleared by the next snapshot. */
  problem(p: Problem): void;
  /** A line for the output channel, already redacted. */
  log(line: string): void;
};

export type WatcherOptions = {
  spawner: Spawner;
  /** Resolves the CLI anew on each start, so installing it fixes a running window. */
  resolve: () => Promise<string | null>;
  /** The arguments, `--config` included. */
  args: () => string[];
  /** The configured CLI path, or null for "from PATH", for the missing-CLI message. */
  configured: () => string | null;
  events: WatcherEvents;
  timers?: Timers;
};

export class Watcher {
  private child: ChildProcess | null = null;
  private retry: unknown = null;
  private attempt = 0;
  /** Bumped on every start and stop, so a late event from an old child is ignored. */
  private generation = 0;
  /** Bumped on every start and stop: a start launches only if nothing came after it while it waited for the old child. */
  private starts = 0;
  /** Every termination still in progress, so a stop resolves only once all of them have. */
  private stopping: Promise<unknown> = Promise.resolve();
  private readonly timers: Timers;

  constructor(private readonly options: WatcherOptions) {
    this.timers = options.timers ?? realTimers;
  }

  get running(): boolean {
    return this.child !== null;
  }

  /** Start (or restart) now, with the backoff reset. */
  async start(): Promise<void> {
    const ticket = ++this.starts;
    await this.halt();
    if (ticket !== this.starts) return;
    this.attempt = 0;
    await this.launch();
  }

  /** Stop the child, any pending restart and any start still waiting. Resolves once every child has exited. */
  async stop(): Promise<void> {
    this.starts += 1;
    await this.halt();
  }

  private async halt(): Promise<void> {
    this.generation += 1;
    if (this.retry !== null) {
      this.timers.clear(this.retry);
      this.retry = null;
    }
    const child = this.child;
    this.child = null;
    if (child !== null) this.stopping = Promise.all([this.stopping, terminate(child, this.timers)]);
    await this.stopping;
  }

  private async launch(): Promise<void> {
    const generation = this.generation;
    const file = await this.options.resolve();
    if (generation !== this.generation) return;
    const { events } = this.options;
    if (file === null) {
      events.problem({ kind: "missing", configured: this.options.configured() });
      return;
    }
    const args = this.options.args();
    events.log(`starting: ${redact([file, ...args].join(" "))}`);
    let child: ChildProcess;
    try {
      child = this.options.spawner(file, args);
    } catch (e) {
      this.ended(null, `could not start: ${(e as Error).message}`);
      return;
    }
    this.child = child;
    const decoder = new LineDecoder();
    let stderr = "";
    let last: Snapshot | null = null;
    const deliver = (list: StreamEvent[]): void => {
      // A run being replaced says nothing more about the view, but a notification it
      // printed is one the CLI has already recorded as delivered and will not raise again.
      const current = generation === this.generation;
      for (const e of list) {
        if (e.kind === "snapshot") last = e.snapshot;
        if (current || e.kind === "notify") this.deliver(e, last);
      }
    };
    child.stdout?.on("data", (c: Buffer) => deliver(decoder.push(c)));
    // Logged a whole line at a time, so a token split across two reads is still redacted.
    const errLines = new TextLines();
    // A line dropped for its length comes back as a bare newline, which logs nothing.
    const logLines = (lines: string[]): void => {
      for (const line of lines) {
        // Kept only to explain an exit; capped so a chatty run cannot grow it forever.
        // Redacted before the cap, which could otherwise cut a marker off and keep its value.
        stderr = `${stderr}${redact(line)}\n`.slice(-16_384);
        for (const message of messageLines(line)) events.log(redact(message));
      }
    };
    child.stderr?.on("data", (c: Buffer) => logLines(errLines.push(c)));
    child.on("error", (error: NodeJS.ErrnoException) => {
      if (generation !== this.generation) return;
      this.child = null;
      if (isMissing(error)) {
        events.problem({ kind: "missing", configured: this.options.configured() });
        return;
      }
      this.ended(null, `could not start: ${error.message}`);
    });
    child.on("close", (code: number | null, signal: NodeJS.Signals | null) => {
      deliver(decoder.end());
      logLines([errLines.end()]);
      if (generation !== this.generation || this.child !== child) return;
      this.child = null;
      events.log(`bridgewatch watch exited (${signal ?? `code ${code}`})`);
      if (code === EXIT.CONFIG || code === EXIT.USAGE) {
        events.problem(classifyExit(code, stderr));
        return;
      }
      this.ended(code, stderr);
    });
  }

  private deliver(e: StreamEvent, context: Snapshot | null): void {
    const { events } = this.options;
    if (e.kind === "snapshot") {
      this.attempt = 0;
      events.snapshot(e.snapshot);
    } else if (e.kind === "notify") {
      events.notify(e.notification, context);
    } else {
      events.log(`ignored a line from bridgewatch watch --json: ${e.reason}`);
    }
  }

  /**
   * The run ended for a reason a later run may not have: report it and try again later.
   * Every caller has just checked that this run is still the current one (no stop came
   * in between, with no await since), so there is nothing to re-check here.
   */
  private ended(code: number | null, stderr: string): void {
    const { events } = this.options;
    events.problem(classifyExit(code, stderr));
    const delay = BACKOFF_MS[Math.min(this.attempt, BACKOFF_MS.length - 1)];
    this.attempt += 1;
    events.log(`restarting in ${delay / 1000}s`);
    this.retry = this.timers.set(() => {
      this.retry = null;
      void this.launch();
    }, delay);
  }
}

/** SIGTERM, then SIGKILL if the child is still there after {@link KILL_GRACE_MS}. */
export function terminate(child: ChildProcess, timers: Timers): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => {
    const force = timers.set(() => child.kill("SIGKILL"), KILL_GRACE_MS);
    child.once("close", () => {
      timers.clear(force);
      resolve();
    });
    child.kill("SIGTERM");
  });
}
