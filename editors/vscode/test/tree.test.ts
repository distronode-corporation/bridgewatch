// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { snapshot } from "../src/snapshot";
import { type Node, buildTree } from "../src/tree";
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
  it("shows watches, then pipelines with branch, source, age and commit, then bridges, from a real snapshot", () => {
    const tree = buildTree(snapshot(recorded("watch-deployed-with-failure.jsonl")), NOW);
    expect(tree.map((n) => [n.label, n.description, n.expanded])).toEqual([
      ["main-push", "deployed, and something failed", true],
      ["hourly", "no verdict (secondary)", false],
      ["preflights", "no verdict (secondary)", false],
    ]);
    const [p] = tree[0].children;
    expect(p.label).toBe("#13072 ca41ab2");
    expect(p.description).toBe("main · push · 90d ago");
    expect(p.tooltip).toContain("commit ca41ab285c888b276fb4fc798de9fd39f84ace41");
    expect(p.tooltip).toContain("failures: verify:android");
    expect(p.contextValue).toBe("pipeline link");
    expect(p.icon).toEqual({ id: "warning", color: "list.warningForeground" });
    const android = find(p.children, "trigger:android");
    expect(android.description).toMatch(/^failed/);
    expect(android.icon.id).toBe("error");
    expect(android.url).toMatch(/^https:\/\/gitlab\.com\//);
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
    expect(w.tooltip).toBe("w, a primary watch: failed\nserver error (502)");
    expect(w.children.map((n) => n.label)).toEqual(["server error (502)", "#3 abcdef0", "#1 abcdef0 Old"]);
    expect(w.children[0]).toMatchObject({ contextValue: "error", icon: { id: "warning" } });
    const old = w.children[2];
    expect([old.description, old.contextValue, old.url]).toEqual(["main", "pipeline", null]);
    expect(old.tooltip).not.toContain("source");
    const newest = w.children[1];
    expect(newest.children.map((n) => n.label)).toEqual(["lint", "trigger:x"]);
    const lint = newest.children[0];
    expect([lint.description, lint.contextValue, lint.tooltip]).toEqual(["a.ts:1: nope", "job", "lint\na.ts:1: nope"]);
    const x = newest.children[1];
    expect([x.description, x.contextValue, x.url]).toEqual(["running", "bridge", null]);
    const deeper = x.children[0];
    expect(deeper.description).toBe("awaiting gate: deploy");
    expect(deeper.children[0]).toMatchObject({ label: "test", description: "failed", tooltip: "test\nstage test\nstatus failed" });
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
