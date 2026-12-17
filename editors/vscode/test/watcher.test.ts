// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { EventEmitter } from "node:events";
import type { ChildProcess } from "node:child_process";

import { afterEach, describe, expect, it } from "vitest";

import type { Problem } from "../src/cli";
import type { Notification, Snapshot } from "../src/snapshot";
import { BACKOFF_MS, KILL_GRACE_MS, type Timers, Watcher, terminate } from "../src/watcher";
import { MAX_LINE_BYTES } from "../src/stream";
import { FAKE_CLI, Rig, fixture, until } from "./helpers";

const SNAPSHOT_LINE = fixture("watch-deployed-with-failure.jsonl").trimEnd();
const NOTIFY_LINE = JSON.stringify({ notify: { watch: "main-push", kind: "blocking_failure", pipeline_id: 1, title: "t", body: "b", url: null, key: "k" } });

/** Timers a test fires by hand, recording each delay asked for. */
class ManualTimers implements Timers {
  readonly pending = new Map<number, { fn: () => void; ms: number }>();
  readonly delays: number[] = [];
  private next = 1;
  set(fn: () => void, ms: number): unknown {
    const id = this.next++;
    this.pending.set(id, { fn, ms });
    this.delays.push(ms);
    return id;
  }
  clear(handle: unknown): void {
    this.pending.delete(handle as number);
  }
  /** Fire every pending timer asking for `ms`. */
  fire(ms: number): void {
    for (const [id, t] of [...this.pending]) {
      if (t.ms !== ms) continue;
      this.pending.delete(id);
      t.fn();
    }
  }
}

type Seen = { snapshots: Snapshot[]; notifications: Notification[]; contexts: (Snapshot | null)[]; problems: Problem[]; logs: string[] };

let rig: Rig;
let watcher: Watcher | null = null;
afterEach(async () => {
  await watcher?.stop();
  watcher = null;
  rig?.cleanup();
});

function make(scenario: Record<string, unknown>, opts: { cli?: string | null; timers?: Timers; configured?: string | null } = {}): { w: Watcher; seen: Seen } {
  rig = new Rig(scenario);
  const seen: Seen = { snapshots: [], notifications: [], contexts: [], problems: [], logs: [] };
  const w = new Watcher({
    spawner: rig.spawner,
    resolve: () => Promise.resolve(opts.cli === undefined ? FAKE_CLI : opts.cli),
    args: () => ["--config", "/x/bw.toml", "watch", "--json"],
    configured: () => opts.configured ?? null,
    timers: opts.timers,
    events: {
      snapshot: (s) => void seen.snapshots.push(s),
      notify: (n, context) => {
        seen.notifications.push(n);
        seen.contexts.push(context);
      },
      problem: (p) => void seen.problems.push(p),
      log: (l) => void seen.logs.push(l),
    },
  });
  watcher = w;
  return { w, seen };
}

describe("Watcher", () => {
  it("delivers snapshots and notifications from a line split across writes, and logs a malformed line", async () => {
    const half = Math.floor(SNAPSHOT_LINE.length / 2);
    const { w, seen } = make({
      watch: {
        stdout: [SNAPSHOT_LINE.slice(0, half), `${SNAPSHOT_LINE.slice(half)}\n`, "garbage\n", `${NOTIFY_LINE}\n`],
        stderr: "2026-12-16T19:40:26Z  INFO bridgewatch: using x\nwarning: token glpat-AbCdEf0123456789xyz\n",
        hang: true,
      },
    });
    await w.start();
    await until(() => seen.notifications.length === 1, 5000, "the notification");
    expect(w.running).toBe(true);
    expect(seen.snapshots).toHaveLength(1);
    expect(seen.snapshots[0].icon_state).toBe("deployed_with_failure");
    expect(seen.problems).toEqual([]);
    expect(seen.logs).toContain("ignored a line from bridgewatch watch --json: not JSON");
    expect(seen.logs).toContain("warning: token [redacted]");
    expect(seen.logs.some((l) => l.includes("INFO"))).toBe(false);
    expect(seen.logs[0]).toBe(`starting: ${FAKE_CLI} --config /x/bw.toml watch --json`);
    expect(rig.calls()).toEqual([["--config", "/x/bw.toml", "watch", "--json"]]);
    await w.stop();
    expect(w.running).toBe(false);
  });

  it("restarts a run that ended, backing off, and resets the backoff after a snapshot", async () => {
    const timers = new ManualTimers();
    const { w, seen } = make(
      {
        watch: {
          runs: [{ stderr: "error: transport error: dns\n", exit: 70 }, { exit: 4 }, { stdout: [`${SNAPSHOT_LINE}\n`], exit: 70 }, { exit: 70 }],
        },
      },
      { timers },
    );
    await w.start();
    await until(() => timers.pending.size === 1, 5000, "the first retry");
    expect(seen.problems[0]).toEqual({ kind: "failed", code: 70, message: "error: transport error: dns" });
    timers.fire(BACKOFF_MS[0]);
    await until(() => timers.delays.length === 2, 5000, "the second retry");
    expect(timers.delays).toEqual([BACKOFF_MS[0], BACKOFF_MS[1]]);
    timers.fire(BACKOFF_MS[1]);
    await until(() => timers.delays.length === 3, 5000, "the third retry");
    // That run produced a snapshot, so the next wait starts over.
    expect(seen.snapshots).toHaveLength(1);
    expect(timers.delays[2]).toBe(BACKOFF_MS[0]);
    expect(seen.logs).toContain("restarting in 1s");
    expect(seen.logs).toContain("bridgewatch watch exited (code 70)");
  });

  it("caps the backoff at a minute", async () => {
    const timers = new ManualTimers();
    const { w } = make({ watch: { exit: 70 } }, { timers });
    await w.start();
    for (let i = 0; i < BACKOFF_MS.length + 1; i += 1) {
      await until(() => timers.pending.size === 1, 5000, `retry ${i}`);
      const [only] = [...timers.pending.values()];
      timers.fire(only.ms);
    }
    await until(() => timers.pending.size === 1, 5000, "the last retry");
    expect(timers.delays.slice(-2)).toEqual([60_000, 60_000]);
  });

  it("redacts the kept stderr before capping it, so the cap cannot cut a marker off its value", async () => {
    const timers = new ManualTimers();
    const value = "AbCdEf0123456789xyzAbCdEf0123456789xyzQQ";
    // The cap keeps the last 16,384 characters: sized so that, unredacted, it would start at "earer ".
    const filler = "y".repeat(16_384 - `earer ${value}\n`.length - 1);
    const { w, seen } = make({ watch: { stderr: `warning: Bearer ${value}\n${filler}\n`, exit: 78 } }, { timers });
    await w.start();
    await until(() => seen.problems.length === 1, 5000, "the problem");
    expect(seen.problems[0].kind).toBe("config");
    expect(JSON.stringify(seen.problems[0])).not.toContain(value);
  });

  it("does not restart after a configuration or usage error", async () => {
    const timers = new ManualTimers();
    const { w, seen } = make({ watch: { stderr: "error: cannot load configuration: no configuration file found\n", exit: 78 } }, { timers });
    await w.start();
    await until(() => seen.problems.length === 1, 5000, "the problem");
    expect(seen.problems[0]).toEqual({ kind: "config", message: "error: cannot load configuration: no configuration file found" });
    expect(timers.pending.size).toBe(0);
    rig.set({ watch: { stderr: "error: unexpected argument\n", exit: 64 } });
    await w.start();
    await until(() => seen.problems.length === 2, 5000, "the usage problem");
    expect(seen.problems[1]).toEqual({ kind: "failed", code: 64, message: "error: unexpected argument" });
    expect(timers.pending.size).toBe(0);
  });

  it("reports a missing CLI, named by its setting when there is one, and does not retry", async () => {
    const timers = new ManualTimers();
    const { w, seen } = make({}, { cli: null, timers, configured: "/opt/bw" });
    await w.start();
    expect(seen.problems).toEqual([{ kind: "missing", configured: "/opt/bw" }]);
    const second = make({}, { cli: null, timers });
    await second.w.start();
    expect(second.seen.problems).toEqual([{ kind: "missing", configured: null }]);
    expect(timers.pending.size).toBe(0);
  });

  it("reports a CLI that vanished between resolving and spawning as missing", async () => {
    const { w, seen } = make({}, { cli: "/nonexistent/bridgewatch", configured: "/nonexistent/bridgewatch" });
    await w.start();
    await until(() => seen.problems.length === 1, 5000, "the problem");
    expect(seen.problems[0]).toEqual({ kind: "missing", configured: "/nonexistent/bridgewatch" });
    expect(w.running).toBe(false);
  });

  it("treats any other spawn failure as a failed run and retries it", async () => {
    const timers = new ManualTimers();
    const { seen } = make({}, { timers });
    const child = new EventEmitter() as ChildProcess;
    const w = new Watcher({
      spawner: () => child,
      resolve: () => Promise.resolve("/bin/bw"),
      args: () => [],
      configured: () => null,
      timers,
      events: { snapshot: () => undefined, notify: () => undefined, problem: (p) => void seen.problems.push(p), log: () => undefined },
    });
    await w.start();
    child.emit("error", Object.assign(new Error("spawn EMFILE"), { code: "EMFILE" }));
    expect(seen.problems).toEqual([{ kind: "failed", code: null, message: "could not start: spawn EMFILE" }]);
    expect(timers.pending.size).toBe(1);
    await w.stop();
    expect(timers.pending.size).toBe(0);
    // A late event from the stopped child changes nothing.
    child.emit("error", Object.assign(new Error("late"), { code: "ENOENT" }));
    expect(seen.problems).toHaveLength(1);
  });

  it("treats a spawner that throws as a failed run", async () => {
    const timers = new ManualTimers();
    const problems: Problem[] = [];
    const w = new Watcher({
      spawner: () => {
        throw new Error("bad options");
      },
      resolve: () => Promise.resolve("/bin/bw"),
      args: () => [],
      configured: () => null,
      timers,
      events: { snapshot: () => undefined, notify: () => undefined, problem: (p) => void problems.push(p), log: () => undefined },
    });
    await w.start();
    expect(problems).toEqual([{ kind: "failed", code: null, message: "could not start: bad options" }]);
    await w.stop();
  });

  it("redacts a token that a pipe split across two reads, and logs nothing for an over-long line", async () => {
    const { w, seen } = make({
      watch: { stderr: ["warning: token glpat-AbCdEf01", "23456789xyz\n", `${"x".repeat(MAX_LINE_BYTES + 1)}\n`, "last words"], hang: true },
    });
    await w.start();
    await until(() => seen.logs.includes("warning: token [redacted]"), 5000, "the warning");
    await w.stop();
    expect(seen.logs.some((l) => l.includes("glpat-") || l.includes("23456789xyz") || l.includes("xxxx"))).toBe(false);
  });

  it("launches once when two starts race through the stop of a running child", async () => {
    const { w } = make({ watch: { hang: true } });
    await w.start();
    await until(() => rig.spawned.length === 1, 5000, "the first run");
    await Promise.all([w.start(), w.start()]);
    expect(rig.spawned).toHaveLength(2);
    await w.stop();
    expect(w.running).toBe(false);
  });

  it("still delivers a notification from a run being stopped, and nothing else", async () => {
    const timers = new ManualTimers();
    // The second write comes after the stop: a snapshot the view never sees, the
    // notification it explains (which the CLI has recorded as delivered), and another.
    const moved = SNAPSHOT_LINE.replace('{"icon_state":"deployed_with_failure"', '{"icon_state":"failed"');
    const { w, seen } = make({ watch: { stdout: [`${SNAPSHOT_LINE}\n`, `${moved}\n${NOTIFY_LINE}\n${SNAPSHOT_LINE}\n`], delayMs: 300, hang: true, ignoreTerm: true } }, { timers });
    await w.start();
    await until(() => seen.snapshots.length === 1, 5000, "the first snapshot");
    const stopping = w.stop();
    await until(() => seen.notifications.length === 1, 5000, "the notification");
    timers.fire(KILL_GRACE_MS);
    await stopping;
    expect([seen.snapshots.length, seen.notifications.map((n) => n.kind)]).toEqual([1, ["blocking_failure"]]);
    // The notification comes with the snapshot its own run printed just before it.
    expect(seen.contexts.map((c) => c?.icon_state)).toEqual(["failed"]);
  });

  it("launches nothing for a restart that a stop overtook while the old child was exiting", async () => {
    const { w } = make({ watch: { hang: true } });
    await w.start();
    await until(() => rig.spawned.length === 1, 5000, "the first run");
    await Promise.all([w.start(), w.stop()]);
    expect(rig.spawned).toHaveLength(1);
    expect(w.running).toBe(false);
  });

  it("ignores a start that a stop overtook while the CLI was being resolved", async () => {
    rig = new Rig();
    let release: ((v: string) => void) | null = null;
    const problems: Problem[] = [];
    const w = new Watcher({
      spawner: rig.spawner,
      resolve: () => new Promise<string>((r) => (release = r)),
      args: () => ["watch", "--json"],
      configured: () => null,
      events: { snapshot: () => undefined, notify: () => undefined, problem: (p) => void problems.push(p), log: () => undefined },
    });
    const started = w.start();
    await until(() => release !== null, 1000, "the resolve");
    await w.stop();
    (release as unknown as (v: string) => void)(FAKE_CLI);
    await started;
    expect(w.running).toBe(false);
    expect(rig.spawned).toEqual([]);
  });

  it("stops a run that ignores SIGTERM with SIGKILL after the grace period", async () => {
    const timers = new ManualTimers();
    const { w, seen } = make({ watch: { stdout: [`${SNAPSHOT_LINE}\n`], hang: true, ignoreTerm: true } }, { timers });
    await w.start();
    await until(() => seen.snapshots.length === 1, 5000, "the snapshot");
    const stopping = w.stop();
    await until(() => timers.pending.size === 1, 5000, "the kill timer");
    expect([...timers.pending.values()][0].ms).toBe(KILL_GRACE_MS);
    // Give SIGTERM a moment to be ignored, then escalate.
    await new Promise((r) => setTimeout(r, 50));
    timers.fire(KILL_GRACE_MS);
    await stopping;
    expect(w.running).toBe(false);
  });
});

describe("terminate", () => {
  it("returns at once for a child that already exited", async () => {
    const child = { exitCode: 0, signalCode: null } as unknown as ChildProcess;
    await terminate(child, new ManualTimers());
    const signalled = { exitCode: null, signalCode: "SIGTERM" } as unknown as ChildProcess;
    await terminate(signalled, new ManualTimers());
  });
});
