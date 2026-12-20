// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { snapshot } from "../src/snapshot";
import { type Node, buildTree, ticks } from "../src/tree";
import { job, recorded, row } from "./helpers";

const NOW = Date.parse("2026-12-16T12:00:00Z");

function find(nodes: Node[], label: string): Node {
  for (const n of nodes) {
    if (n.label === label) return n;
    const inner = n.children.length === 0 ? null : (() => {
      try {
        return find(n.children, label);
      } catch {
        return null;
      }
    })();
    if (inner !== null) return inner;
  }
  throw new Error(`no node ${label}`);
}

describe("buildTree", () => {
  it("shows watches, then pipelines with age, source and commit, then bridges, from a real snapshot", () => {
    const tree = buildTree(snapshot(recorded("watch-deployed-with-failure.jsonl")), NOW);
    expect(tree.map((n) => [n.label, n.description, n.expanded])).toEqual([
      ["main-push", "deployed, and something failed", true],
      ["hourly", "no verdict (secondary)", false],
      ["preflights", "no verdict (secondary)", false],
    ]);
    const [p] = tree[0].children;
    expect(p.label).toBe("#13072 ca41ab2");
    // Age first; the branch is left out because every row of the watch is on main.
    expect(p.description).toBe("90d ago · push");
    expect(tree[0].tooltip).toBe("main-push, a primary watch: deployed, and something failed\nevery pipeline here is on main");
    expect(p.expanded).toBe(true);
    expect(p.tooltip).toContain("commit ca41ab285c888b276fb4fc798de9fd39f84ace41");
    expect(p.tooltip).toContain("failures: verify:android");
    expect(p.contextValue).toBe("pipeline link");
    expect(p.icon).toEqual({ id: "warning", color: "list.warningForeground" });
    const android = find(p.children, "trigger:android");
    expect(android.description).toMatch(/^failed/);
    expect(android.icon.id).toBe("error");
    expect(android.url).toMatch(/^https:\/\/gitlab\.com\//);
    // The bridge holding the failure opens with its pipeline; the passed ones stay closed.
    expect(android.expanded).toBe(true);
    expect(find(p.children, "trigger:ios").expanded).toBe(false);
    const failed = find(android.children, "verify:android");
    expect(failed.contextValue).toBe("job link log");
    expect(failed.jobUrl).toBe(failed.url);
    expect(failed.id).toBe(`${android.id}/job:${(failed.id.split("/job:")[1])}`);
  });

  it("lists a watch's error first, newest pipeline first, and failed parent jobs before bridges", () => {
    const s = snapshot({
      icon_state: "failed",
      watches: [
        {
          id: "w",
          role: "primary",
          icon_state: null,
          rows: [
            row({ id: 1, iid: null, title: "Old", web_url: null, created_at: null, source: null }),
            row({
              id: 2,
              state: "failed",
              parent_jobs: [job({ id: 9, name: "lint", class: "blocking_failure", failure: "a.ts:1: nope", stage: null, web_url: null }), job({ id: 8 })],
              bridges: [
                {
                  name: "trigger:x",
                  status: "running",
                  verdict: "running",
                  verdict_jobs: [],
                  child_url: null,
                  web_url: null,
                  jobs: [],
                  bridges: [{ name: "deeper", status: "manual", verdict: "awaiting_gate", verdict_jobs: ["deploy"], jobs: [job({ id: 7, class: "blocking_failure", failure: null, status: "failed" })] }],
                },
              ],
            }),
          ],
          error: "server error (502)",
        },
      ],
      errors: [],
      last_poll: "2026-12-16T10:00:00Z",
    });
    const [w] = buildTree(s, NOW);
    expect(w.description).toBe("failed");
    expect(w.tooltip).toBe("w, a primary watch: failed\nevery pipeline here is on main\nserver error (502)");
    expect(w.children.map((n) => n.label)).toEqual(["server error (502)", "#3 abcdef0", "#1 abcdef0 Old"]);
    expect(w.children[0]).toMatchObject({ contextValue: "error", icon: { id: "warning" } });
    const old = w.children[2];
    expect([old.description, old.contextValue, old.url, old.expanded]).toEqual(["", "pipeline", null, false]);
    expect(old.tooltip).not.toContain("source");
    const newest = w.children[1];
    expect(newest.expanded).toBe(true);
    expect(newest.children.map((n) => n.label)).toEqual(["lint", "trigger:x"]);
    const lint = newest.children[0];
    expect([lint.description, lint.contextValue, lint.tooltip]).toEqual(["a.ts:1: nope", "job", "lint\na.ts:1: nope"]);
    const x = newest.children[1];
    expect([x.description, x.contextValue, x.url]).toEqual(["running", "bridge", null]);
    // Open: the failure is a level further down.
    expect(x.expanded).toBe(true);
    const deeper = x.children[0];
    expect(deeper.description).toBe("awaiting gate: deploy");
    expect(deeper.children[0]).toMatchObject({ label: "test", description: "failed", tooltip: "test\nstage test\nstatus failed" });
  });

  it("names the branch on each row when the rows are on different branches", () => {
    const [w] = buildTree(
      snapshot({
        icon_state: "deployed",
        watches: [{ id: "w", role: "secondary", icon_state: null, rows: [row({ id: 1, ref: "main" }), row({ id: 2, ref: "release/2.3" })], error: null }],
        errors: [],
        last_poll: "x",
      }),
      NOW,
    );
    expect(w.tooltip).toBe("w, a secondary watch: deployed");
    expect(w.children.map((n) => [n.description, n.expanded])).toEqual([
      ["2h ago · push · release/2.3", true],
      ["2h ago · push · main", false],
    ]);
  });

  it("puts each job's time first: running from its start, finished from its duration or its two times", () => {
    const failing = (over: Record<string, unknown>) => job({ class: "blocking_failure", status: "failed", failure: "boom", ...over });
    const [w] = buildTree(
      snapshot({
        icon_state: "failed",
        watches: [
          {
            id: "w",
            role: "primary",
            icon_state: "failed",
            rows: [
              row({
                state: "failed",
                parent_jobs: [
                  failing({ id: 1, duration: 187.4 }),
                  failing({ id: 2, started_at: "2026-12-16T10:00:00Z", finished_at: "2026-12-16T11:02:30Z" }),
                  failing({ id: 3, class: "live", status: "running", failure: null, started_at: "2026-12-16T11:59:18Z" }),
                  failing({ id: 4, started_at: "2026-12-16T10:00:00Z", finished_at: "not a time" }),
                  failing({ id: 5, started_at: "not a time", finished_at: "2026-12-16T10:00:00Z", duration: null }),
                  failing({ id: 6, class: "live", status: "pending", failure: null, duration: 4 }),
                  failing({ id: 7, duration: 42 }),
                ],
              }),
            ],
            error: null,
          },
        ],
        errors: [],
        last_poll: "x",
      }),
      NOW,
    );
    // A live job is not a blocking failure, so only the failed ones are listed here.
    const jobs = w.children[0].children;
    expect(jobs.map((n) => n.description)).toEqual(["3m 07s · boom", "1h 02m · boom", "boom", "boom", "42s · boom"]);
    expect(jobs[0].tooltip).toBe("test\nstage test\nboom\nran 3m 07s");
  });

  it("puts the time left on a row with an estimate, ticking between snapshots, and the usual time in its tooltip", () => {
    const s = snapshot({
      icon_state: "running",
      watches: [{ id: "w", role: "primary", icon_state: "running", rows: [row({ state: "running", created_at: "2026-12-16T11:55:00Z", eta: { typical_secs: 540, elapsed_secs: 300 } })], error: null }],
      errors: [],
      last_poll: "x",
    });
    const [p] = buildTree(s, NOW)[0].children;
    expect(p.description).toBe("5m ago · about 4m left · push");
    expect(p.tooltip.split("\n")[1]).toBe("usually deploys in ~9m: about 4m left");
    expect(buildTree(s, NOW + 300_000, NOW)[0].children[0].description).toBe("10m ago · 1m over · push");
  });

  it("ticks only for an estimate or a running job that has started", () => {
    const one = (r: Record<string, unknown>) => snapshot({ icon_state: "running", watches: [{ id: "w", role: "primary", icon_state: "running", rows: [row(r)], error: null }], errors: [], last_poll: "x" });
    const bridge = (jobs: unknown[]) => ({ name: "b", status: "running", verdict: "running", verdict_jobs: [], jobs, bridges: [{ name: "c", status: "running", verdict: "running", verdict_jobs: [], jobs }] });
    expect(ticks(one({}))).toBe(false);
    expect(ticks(one({ eta: { typical_secs: 1, elapsed_secs: 0 } }))).toBe(true);
    expect(ticks(one({ parent_jobs: [job({ class: "live", started_at: null })] }))).toBe(false);
    expect(ticks(one({ parent_jobs: [job({ class: "live", started_at: "2026-12-16T11:00:00Z" })] }))).toBe(true);
    expect(ticks(one({ bridges: [bridge([job({ class: "passed", started_at: "2026-12-16T11:00:00Z" }), job({ class: "live", started_at: "2026-12-16T11:00:00Z" })])] }))).toBe(true);
    expect(ticks(one({ bridges: [bridge([job()])] }))).toBe(false);
  });

  it("lists the snapshot's own errors before the watches", () => {
    const roots = buildTree(
      snapshot({ icon_state: "unknown", watches: [{ id: "s", role: "secondary", icon_state: null, rows: [], error: null }], errors: ["cannot reach gitlab.example"], last_poll: "x" }),
      NOW,
    );
    expect(roots.map((n) => [n.id, n.label, n.contextValue])).toEqual([
      ["error:0", "cannot reach gitlab.example", "error"],
      ["watch:s", "s", "watch"],
    ]);
  });

  it("reads a secondary watch with no rows as no verdict", () => {
    const [w] = buildTree(snapshot({ icon_state: "unknown", watches: [{ id: "s", role: "secondary", icon_state: null, rows: [], error: null }], errors: [], last_poll: "x" }), NOW);
    expect([w.description, w.expanded, w.children]).toEqual(["no verdict (secondary)", false, []]);
  });
});
