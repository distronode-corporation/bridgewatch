// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { spawn } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import type { Spawner } from "../src/cli";
import type { Timers } from "../src/watcher";

export const FAKE_CLI = fileURLToPath(new URL("./fixtures/fake-bridgewatch.mjs", import.meta.url));
// The fixture is committed executable; a checkout that lost the bit still runs.
chmodSync(FAKE_CLI, 0o755);

export function fixture(name: string): string {
  return readFileSync(fileURLToPath(new URL(`./fixtures/${name}`, import.meta.url)), "utf8");
}

/** The first line of a recorded `watch --json` run, as parsed JSON. */
export function recorded(name: string): Record<string, unknown> {
  return JSON.parse(fixture(name).split("\n")[0]) as Record<string, unknown>;
}

export type Scenario = Record<string, unknown>;

/** Every Rig not yet cleaned up: test/setup.ts removes them all after each test, so a test that makes a second Rig, or fails before its own cleanup, leaves no directory behind. */
const live = new Set<Rig>();

/** A scratch directory with a scenario file, and a spawner that hands it to the fake. */
export class Rig {
  readonly dir = mkdtempSync(join(tmpdir(), "bw-vscode-test-"));
  readonly scenarioPath = join(this.dir, "scenario.json");
  readonly argsPath = join(this.dir, "args.jsonl");
  readonly spawned: { file: string; args: string[] }[] = [];

  constructor(scenario: Scenario = {}) {
    live.add(this);
    this.set(scenario);
  }

  set(scenario: Scenario): void {
    writeFileSync(this.scenarioPath, JSON.stringify(scenario));
  }

  readonly spawner: Spawner = (file, args) => {
    this.spawned.push({ file, args });
    return spawn(file, args, {
      shell: false,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, FAKE_BW_SCENARIO: this.scenarioPath, FAKE_BW_ARGS: this.argsPath },
    });
  };

  /** Every argv the fake was run with, in order. */
  calls(): string[][] {
    try {
      return readFileSync(this.argsPath, "utf8")
        .split("\n")
        .filter((l) => l !== "")
        .map((l) => JSON.parse(l) as string[]);
    } catch {
      return [];
    }
  }

  cleanup(): void {
    live.delete(this);
    rmSync(this.dir, { recursive: true, force: true });
  }
}

/** Removes every Rig's directory. */
export function cleanupRigs(): void {
  for (const rig of [...live]) rig.cleanup();
}

/** Poll until `check` is true, or fail after `ms`. */
export async function until(check: () => boolean, ms = 5000, what = "condition"): Promise<void> {
  const deadline = Date.now() + ms;
  while (!check()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 5));
  }
}

/** A minimal pipeline row with every required field, for the shapes the recordings lack. */
export function row(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    id: 10,
    iid: 3,
    sha: "abcdef0123456789",
    sha7: "abcdef0",
    ref: "main",
    source: "push",
    status: "success",
    web_url: "https://gitlab.example/p/-/pipelines/10",
    state: "deployed",
    deploy: "live",
    failures: [],
    bridges: [],
    parent_jobs: [],
    created_at: "2026-12-16T10:00:00Z",
    live: false,
    ...over,
  };
}

export function job(over: Record<string, unknown> = {}): Record<string, unknown> {
  return { id: 1, name: "test", class: "passed", status: "success", allow_failure: false, stage: "test", web_url: "https://gitlab.example/p/-/jobs/1", started_at: null, finished_at: null, duration: null, failure: null, ...over };
}

/** Timers a test fires by hand, by their delay. */
export function manualTimers() {
  const pending = new Map<number, { fn: () => void; ms: number }>();
  let next = 0;
  const timers: Timers = {
    set: (fn, ms) => {
      next += 1;
      pending.set(next, { fn, ms });
      return next;
    },
    clear: (h) => void pending.delete(h as number),
  };
  return {
    timers,
    pending: (ms: number) => [...pending.values()].filter((t) => t.ms === ms).length,
    /** Every timer armed and not yet fired or cleared, by delay. */
    armed: () => [...pending.values()].map((t) => t.ms),
    fire(ms: number): void {
      for (const [h, t] of [...pending]) {
        if (t.ms !== ms) continue;
        pending.delete(h);
        t.fn();
      }
    },
  };
}
