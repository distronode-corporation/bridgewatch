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
  it("shows a watch's name instead of its id, which stays in the tooltip and the node ids", () => {
    const named = recorded("watch-deployed-with-failure.jsonl") as { watches: { name?: string; actions?: boolean }[] };
    named.watches[0].name = "Website";
    named.watches[0].actions = true;
    const [w] = buildTree(snapshot(named), NOW);
    expect([w.id, w.label]).toEqual(["watch:main-push", "Website"]);
    expect(w.tooltip.split("\n")[0]).toBe("Website (main-push), a primary watch: deployed, and something failed");
    // What a confirm dialog calls the watch.
    expect([w.children[0].pipeline?.watch, find(w.children, "verify:android").job?.watch]).toEqual(["Website", "Website"]);
  });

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
    expect(failed.jobUrl).toBe(failed.url);
    // No `actions` on this watch's account: copy, but no retry or play.
    expect(failed.job).toEqual({
      name: "verify:android",
      ran: true,
      watch: "main-push",
      where: "child pipeline #2857465094 of trigger:android",
      provider: "gitlab",
      retry: false,
      play: false,
      cancel: false,
      markdown:
        "`verify:android` failed in acme-corp/monorepo, child pipeline #2857465094 of trigger:android.\n\n```\nscript failure\n```\n\nhttps://gitlab.com/acme-corp/monorepo/-/jobs/16558670141\n",
    });
    expect(failed.contextValue).toBe("job link log copyable");
    expect(failed.description).toBe("13m 08s · script failure");
    // Every job, grouped by stage; the stage holding the failure opens, failure first.
    const verify = android.children[0];
    expect([verify.label, verify.description, verify.icon.id, verify.expanded, verify.contextValue]).toEqual(["verify", "failed · 3 jobs", "error", true, "stage"]);
    expect(verify.tooltip).toBe("stage verify: 1 failed, 1 skipped, 1 manual");
    expect(verify.children.map((n) => [n.label, n.icon.id, n.description])).toEqual([
      ["verify:android", "error", "13m 08s · script failure"],
      ["android:smoke", "debug-step-over", "skipped"],
      ["publish:android_bundle", "debug-pause", "manual"],
    ]);
    expect(failed.id).toBe(`${verify.id}/job:16558670141`);
    expect(verify.id).toBe(`${android.id}/stage:verify`);
    expect(find(verify.children, "publish:android_bundle").job).toMatchObject({ name: "publish:android_bundle", ran: false, play: false, markdown: null });
    // The parent's own jobs come first, stages in pipeline order, then the bridges.
    expect(p.children.map((n) => n.label)).toEqual([".pre", "test", "scan-verify", "trigger:ios", "trigger:android", "trigger:voice_agent", "trigger:website"]);
    expect(find(p.children, "trigger:voice_agent").children.map((n) => [n.label, n.icon.id])).toEqual([
      ["verify", "pass"],
      ["build", "pass"],
      ["mirror", "pass"],
      ["security", "pass"],
      ["deploy", "circle-slash"],
    ]);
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
    // A job with no stage is grouped last, after the stages.
    expect(newest.children.map((n) => n.label)).toEqual(["test", "(no stage)", "trigger:x"]);
    const lint = newest.children[1].children[0];
    expect([lint.description, lint.contextValue, lint.tooltip]).toEqual(["a.ts:1: nope", "job", "lint\nfailed\na.ts:1: nope"]);
    expect(newest.children[1].id).toBe(`${newest.id}/nostage`);
    // A stage really named "(no stage)" is its own row, not merged with the jobs that have none.
    const named = buildTree(
      snapshot({ ...s, watches: [{ ...s.watches[0], rows: [row({ id: 2, parent_jobs: [job({ id: 9, stage: null }), job({ id: 8, stage: "(no stage)", class: "blocking_failure", status: "failed" })] })] }] }),
      NOW,
    )[0].children[1].children;
    expect(named.map((n) => [n.label, n.id.split("/").at(-1), n.children.length, n.icon.id])).toEqual([
      ["(no stage)", "stage:(no stage)", 1, "error"],
      ["(no stage)", "nostage", 1, "pass"],
    ]);
    const x = newest.children[2];
    expect([x.description, x.contextValue, x.url]).toEqual(["running", "bridge", null]);
    // Open: the failure is a level further down.
    expect(x.expanded).toBe(true);
    const deeper = x.children[0];
    expect(deeper.description).toBe("awaiting gate: deploy");
    expect(deeper.children[0].children[0]).toMatchObject({ label: "test", description: "failed", tooltip: "test\nstage test\nfailed" });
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
    const failing = (over: Record<string, unknown>) => job({ class: "blocking_failure", status: "failed", failure: "boom", stage: null, ...over });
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
    // No job has a stage, so the list is flat; the failures come first.
    const jobs = w.children[0].children;
    expect(jobs.map((n) => n.description)).toEqual(["3m 07s · boom", "1h 02m · boom", "boom", "boom", "42s · boom", "42s · running", "4s · pending"]);
    expect(jobs[0].tooltip).toBe("test\nfailed\nboom\nran 3m 07s");
  });

  it("lists a GitHub job's steps under it, opening a failed job on them and naming the failing step", () => {
    const url = "https://github.com/o/r/actions/runs/5/job/1";
    const step = (number: number, name: string, status: string, conclusion: string | null, over: Record<string, unknown> = {}) => ({
      number,
      name,
      status,
      conclusion,
      started_at: "2026-12-16T11:00:00Z",
      completed_at: "2026-12-16T11:00:30Z",
      ...over,
    });
    const tree = (jobs: unknown[]) =>
      buildTree(
        snapshot({
          icon_state: "failed",
          watches: [{ id: "w", role: "primary", icon_state: "failed", provider: "github", rows: [row({ state: "failed", parent_jobs: jobs })], error: null }],
          errors: [],
          last_poll: "x",
        }),
        NOW,
      )[0].children[0].children;
    const [failed, passing, plain] = tree([
      job({
        id: 1,
        name: "test",
        class: "blocking_failure",
        status: "failure",
        stage: null,
        web_url: url,
        steps: [step(1, "Set up job", "completed", "success"), step(2, "Run tests", "completed", "failure"), step(3, "Post", "completed", "skipped", { started_at: null, completed_at: null })],
      }),
      job({ id: 2, name: "lint", stage: null, class: "warning_failure", status: "failure", web_url: url, steps: [step(1, "Lint", "completed", "failure")] }),
      job({ id: 3, name: "docs", stage: null, web_url: url }),
    ]);
    expect(failed.expanded).toBe(true);
    expect(failed.tooltip).toContain("failed at step 2: Run tests");
    expect(failed.children.map((n) => [n.id, n.label, n.description, n.icon.id, n.contextValue])).toEqual([
      [`${failed.id}/step:1`, "Set up job", "30s", "pass", "step link log"],
      [`${failed.id}/step:2`, "Run tests", "30s · failed", "error", "step link log"],
      [`${failed.id}/step:3`, "Post", "skipped", "debug-step-over", "step link log"],
    ]);
    const run = failed.children[1];
    expect(run.tooltip).toBe("step 2: Run tests\nfailed\nran 30s");
    expect(failed.children[2].tooltip).toBe("step 3: Post\nskipped");
    expect([run.url, run.jobUrl, run.job, run.pipeline, run.step, run.children, run.expanded]).toEqual([url, url, null, null, { job: "test", name: "Run tests" }, [], false]);
    // A failure allowed to fail keeps its steps closed; a job with no steps has no children.
    expect([passing.expanded, passing.children.length, passing.tooltip]).toEqual([false, 1, expect.stringContaining("failed at step 1: Lint")]);
    expect([plain.children, plain.expanded, plain.step]).toEqual([[], false, undefined]);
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
    expect(buildTree(s, NOW + 300_000, { received: NOW })[0].children[0].description).toBe("10m ago · 1m over · push");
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

  describe("the job list", () => {
    const JOBS = [
      job({ id: 1, name: "build", stage: "build", class: "passed", status: "success", duration: 61 }),
      job({ id: 2, name: "lint", stage: "test", class: "warning_failure", status: "failed", allow_failure: true, failure: "3 warnings" }),
      job({ id: 3, name: "unit", stage: "test", class: "live", status: "running", started_at: "2026-12-16T11:58:00Z" }),
      job({ id: 4, name: "e2e", stage: "test", class: "blocking_failure", status: "failed", failure: "timed out" }),
      job({ id: 5, name: "deploy", stage: "deploy", class: "gate", status: "manual", allow_failure: true }),
      job({ id: 6, name: "smoke", stage: "deploy", class: "not_built", status: "skipped" }),
      job({ id: 7, name: "notify", stage: "deploy", class: "not_built", status: "canceled" }),
      job({ id: 8, name: "odd", stage: "deploy", class: "unknown", status: "waiting_for_callback" }),
      job({ id: 9, name: "noise", stage: "deploy", class: "ignored", status: "failed" }),
    ];
    const tree = (mode: unknown, rowOver: Record<string, unknown> = {}) =>
      buildTree(
        snapshot({
          icon_state: "failed",
          watches: [{ id: "w", role: "primary", icon_state: "failed", jobs: mode, rows: [row({ state: "failed", parent_jobs: JOBS, ...rowOver })], error: null }],
          errors: [],
          last_poll: "x",
        }),
        NOW,
      )[0].children[0];

    it("under jobs = all lists every job but an ignored one, each with its own icon and words, by stage", () => {
      const p = tree("all");
      expect(p.children.map((n) => [n.label, n.icon.id, n.description, n.expanded])).toEqual([
        ["build", "pass", "passed · 1 job", false],
        ["test", "error", "failed · 3 jobs", true],
        ["deploy", "debug-pause", "manual · 4 jobs", false],
      ]);
      const rows = p.children.flatMap((st) => st.children.map((n) => [n.label, n.icon.id, n.icon.color, n.description]));
      expect(rows).toEqual([
        ["build", "pass", "testing.iconPassed", "1m 01s · passed"],
        ["e2e", "error", "testing.iconFailed", "timed out"],
        ["lint", "warning", "list.warningForeground", "3 warnings"],
        ["unit", "sync~spin", null, "2m 00s · running"],
        ["deploy", "debug-pause", "list.warningForeground", "manual"],
        ["smoke", "debug-step-over", "disabledForeground", "skipped"],
        ["notify", "circle-slash", "disabledForeground", "canceled"],
        ["odd", "question", "disabledForeground", "waiting for callback"],
      ]);
      const lint = p.children[1].children[1];
      expect(lint.tooltip).toBe("lint\nstage test\nfailed, allowed to fail\n3 warnings");
      expect(p.children[2].children[0].tooltip).toBe("deploy\nstage deploy\nmanual\nallowed to fail");
      expect(p.children[2].tooltip).toBe("stage deploy: 1 manual, 1 skipped, 1 canceled, 1 waiting for callback");
    });

    it("under jobs = failures lists only the verdict's jobs, failures first, and a bridge only when it has news", () => {
      const bridge = (name: string, verdict: string, jobs: unknown[], bridges: unknown[] = []) => ({ name, status: "x", verdict, verdict_jobs: [], jobs, bridges });
      const p = tree("failures", {
        bridges: [
          bridge("quiet", "passed", [job({ id: 20 })]),
          bridge("gated", "awaiting_gate", []),
          bridge("holds", "passed", [], [bridge("inner", "failed", [])]),
          bridge("warned", "passed", [job({ id: 21, class: "warning_failure", status: "failed" })]),
        ],
      });
      expect(p.children.map((n) => [n.label, n.icon.id])).toEqual([
        ["e2e", "error"],
        ["lint", "warning"],
        ["deploy", "debug-pause"],
        ["gated", "debug-pause"],
        ["holds", "pass"],
        ["warned", "pass"],
      ]);
      // A bridge keeps its index among all of them, so hiding one moves no id.
      expect(p.children.slice(3).map((n) => n.id.split("/").at(-1))).toEqual(["bridge:1:gated", "bridge:2:holds", "bridge:3:warned"]);
      expect(p.children[4].children.map((n) => n.label)).toEqual(["inner"]);
    });

    it("puts jobs with no stage last whatever their ids, and ranks a class it does not know as unknown", () => {
      const p = tree("all", {
        parent_jobs: [
          job({ id: 1, name: "first", stage: null }),
          job({ id: 2, name: "b1", stage: "b", class: "a_class_from_a_newer_core", status: "odd" }),
          job({ id: 3, name: "b2", stage: "b" }),
          job({ id: 4, name: "a1", stage: "a", class: "not_built", status: "skipped" }),
          job({ id: 5, name: "a2", stage: "a", class: "a_class_from_a_newer_core", status: "odd" }),
          job({ id: 6, name: "late", stage: null }),
        ],
      });
      expect(p.children.map((n) => [n.label, n.icon.id])).toEqual([
        ["b", "question"],
        ["a", "question"],
        ["(no stage)", "pass"],
      ]);
    });

    it("reads a mode it does not know as all, and keeps every node id across snapshots", () => {
      const a = tree("a_mode_from_a_newer_core");
      expect(a.children.map((n) => n.label)).toEqual(["build", "test", "deploy"]);
      const ids = (n: Node): string[] => [n.id, ...n.children.flatMap(ids)];
      const moved = tree("all", { parent_jobs: JOBS.map((j) => (j.class === "ignored" ? j : { ...j, class: "passed", status: "success" })) });
      // The same ids (only the order moves, once nothing has failed): the view keeps what is open.
      expect(ids(moved).sort()).toEqual(ids(tree("all")).sort());
    });
  });

  describe("retry, play and copy", () => {
    const snap = (watch: Record<string, unknown>) =>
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
                  job({ id: 1, name: "unit", class: "blocking_failure", status: "failed", web_url: "https://gitlab.example/p/-/jobs/1" }),
                  job({ id: 2, name: "deploy", class: "gate", status: "manual", web_url: "https://gitlab.example/p/-/jobs/2" }),
                  job({ id: 3, name: "smoke", class: "not_built", status: "canceled", web_url: "https://gitlab.example/p/-/jobs/3" }),
                  job({ id: 4, name: "build", web_url: "https://gitlab.example/p/-/jobs/4" }),
                ],
                bridges: [
                  { name: "trigger:web", status: "failed", verdict: "failed", verdict_jobs: [], child_url: null, web_url: null, jobs: [job({ id: 5, name: "e2e", class: "blocking_failure", status: "failed", web_url: null })], bridges: [] },
                ],
              }),
            ],
            error: null,
            ...watch,
          },
        ],
        errors: [],
        last_poll: "x",
      });
    const jobsOf = (nodes: Node[]): Node[] => nodes.flatMap((n) => (n.job === null ? jobsOf(n.children) : [n]));

    it("offers Retry and Play only where the account allows them, and Play only on GitLab", () => {
      const words = (w: Record<string, unknown>) => jobsOf(buildTree(snap(w), NOW)).map((n) => [n.label, n.contextValue]);
      expect(words({ actions: true })).toEqual([
        ["unit", "job link log retryable copyable"],
        ["deploy", "job link log playable"],
        ["smoke", "job link log retryable"],
        ["build", "job link log"],
        // No page: nothing to send a retry to, but the failure still copies.
        ["e2e", "job copyable"],
      ]);
      expect(words({}).map(([, c]) => c)).toEqual(["job link log copyable", "job link log", "job link log", "job link log", "job copyable"]);
      expect(words({ actions: true, provider: "github" })[1]).toEqual(["deploy", "job link log"]);
    });

    it("words where a job is for the confirm and the copy, by provider and child", () => {
      const where = (w: Record<string, unknown>) => jobsOf(buildTree(snap(w), NOW)).map((n) => n.job?.where);
      expect(where({})).toEqual(["pipeline #3", "pipeline #3", "pipeline #3", "pipeline #3", "child pipeline of trigger:web"]);
      expect(where({ provider: "github" })).toEqual(["workflow run #3", "workflow run #3", "workflow run #3", "workflow run #3", "workflow run trigger:web"]);
    });

    it("offers Cancel on a running job, and Cancel or Retry Failed Jobs on a pipeline or child pipeline with a page", () => {
      const PIPE = "https://gitlab.example/p/-/pipelines";
      const s = (watch: Record<string, unknown>) =>
        snapshot({
          icon_state: "running",
          watches: [
            {
              id: "w",
              role: "primary",
              icon_state: "running",
              rows: [
                row({
                  id: 2,
                  iid: 2,
                  live: true,
                  status: "running",
                  state: "running",
                  web_url: `${PIPE}/2`,
                  parent_jobs: [job({ id: 1, name: "unit", class: "live", status: "running", web_url: "https://gitlab.example/p/-/jobs/1" })],
                  bridges: [
                    { name: "trigger:web", status: "running", verdict: "running", verdict_jobs: [], child_id: 8, child_url: `${PIPE}/8`, web_url: null, jobs: [], bridges: [] },
                    { name: "trigger:ios", status: "failed", verdict: "failed", verdict_jobs: [], child_id: 9, child_url: `${PIPE}/9`, web_url: null, jobs: [], bridges: [] },
                    // A dead bridge has no child, and a link that is not a pipeline's page is not offered.
                    { name: "trigger:dead", status: "failed", verdict: "dead", verdict_jobs: [], child_url: null, web_url: "https://gitlab.example/p/-/jobs/77", jobs: [], bridges: [] },
                    { name: "trigger:odd", status: "failed", verdict: "failed", verdict_jobs: [], child_url: "https://gitlab.example/p/-/merge_requests/1", web_url: null, jobs: [], bridges: [] },
                  ],
                }),
                row({ id: 1, iid: 1, state: "failed", status: "failed", web_url: `${PIPE}/1`, failures: ["unit"] }),
                row({ id: 0, iid: 0, state: "canceled", status: "canceled", web_url: `${PIPE}/0` }),
              ],
              error: null,
              jobs: "all",
              ...watch,
            },
          ],
          errors: [],
          last_poll: "x",
        });
      const all = (n: Node): Node[] => [n, ...n.children.flatMap(all)];
      const words = (w: Record<string, unknown>, busy = new Set<string>()) =>
        buildTree(s(w), NOW, { busy })
          .flatMap(all)
          .filter((n) => n.job !== null || n.contextValue.startsWith("pipeline") || n.contextValue.startsWith("bridge"))
          .map((n) => [n.label.split(" ")[0], n.contextValue]);
      expect(words({ actions: true })).toEqual([
        ["#2", "pipeline link stoppable"],
        ["unit", "job link log cancellable"],
        ["trigger:web", "bridge link stoppable"],
        ["trigger:ios", "bridge link rerunnable"],
        ["trigger:dead", "bridge link"],
        ["trigger:odd", "bridge link"],
        ["#1", "pipeline link rerunnable"],
        ["#0", "pipeline link rerunnable"],
      ]);
      // Without actions nothing is offered; a write in flight spins and offers nothing more.
      expect(words({}).map(([, c]) => c)).toEqual(["pipeline link", "job link log", "bridge link", "bridge link", "bridge link", "bridge link", "pipeline link", "pipeline link"]);
      const busy = buildTree(s({ actions: true }), NOW, { busy: new Set([`${PIPE}/2`, `${PIPE}/8`]) })[0];
      const [running] = busy.children;
      const web = running.children.find((n) => n.label === "trigger:web")!;
      expect([running.icon.id, running.pipeline, running.tooltip.endsWith("a cancel or retry is on its way")]).toEqual(["sync~spin", null, true]);
      expect([web.icon.id, web.pipeline, web.tooltip.endsWith("a cancel or retry is on its way")]).toEqual(["sync~spin", null, true]);
      const ios = running.children.find((n) => n.label === "trigger:ios")!;
      expect(ios.pipeline).toEqual({ url: `${PIPE}/9`, label: "child pipeline #9 of trigger:ios", watch: "w", provider: "gitlab", children: false, cancel: false, retry: true });
      expect(busy.children[1].pipeline).toEqual({ url: `${PIPE}/1`, label: "pipeline #1", watch: "w", provider: "gitlab", children: false, cancel: false, retry: true });
      expect(buildTree(s({ actions: true }), NOW)[0].children[0].pipeline?.children).toBe(true);
    });

    it("decides a pipeline's Cancel from its own status, and a child's from its jobs as well as its verdict", () => {
      const PIPE = "https://gitlab.example/p/-/pipelines";
      const bridge = (name: string, verdict: string, jobs: ReturnType<typeof job>[]) =>
        ({ name, status: "success", verdict, verdict_jobs: [], child_id: jobs[0].id, child_url: `${PIPE}/${jobs[0].id}`, web_url: null, jobs, bridges: [] });
      const tree = buildTree(
        snapshot({
          icon_state: "running",
          watches: [
            {
              id: "w",
              role: "primary",
              icon_state: "running",
              actions: true,
              jobs: "all",
              error: null,
              rows: [
                // Settled itself, though a child it started still runs: nothing of its own to cancel.
                row({ id: 3, iid: 3, live: true, status: "success", state: "running", web_url: `${PIPE}/3`, bridges: [
                  // An allowed-to-fail trigger reads as a warning while its child has failed jobs.
                  bridge("warn", "warning", [job({ id: 5, name: "e2e", class: "warning_failure", status: "failed" })]),
                  // A verdict not yet running, with a job already live in the child.
                  bridge("busy", "pending", [job({ id: 6, name: "build", class: "live", status: "running" })]),
                  bridge("done", "success", [job({ id: 7, name: "ok", class: "success", status: "success" })]),
                ] }),
                // Waiting on a schedule is not live, but a cancel stops it.
                row({ id: 2, iid: 2, live: false, status: "scheduled", state: "pending", web_url: `${PIPE}/2` }),
                // Still canceling: its failures are not retried while it stops.
                row({ id: 1, iid: 1, live: true, status: "canceling", state: "running", web_url: `${PIPE}/1`, failures: ["unit"] }),
              ],
            },
          ],
          errors: [],
          last_poll: "x",
        }),
        NOW,
      )[0];
      const [parent, waiting, canceling] = tree.children;
      const ref = (n: Node | undefined) => [n?.pipeline?.cancel, n?.pipeline?.retry];
      const all = (n: Node): Node[] => [n, ...n.children.flatMap(all)];
      expect(ref(parent)).toEqual([false, false]);
      expect(["warn", "busy", "done"].map((b) => ref(all(parent).find((n) => n.label === b)))).toEqual([
        [false, true],
        [true, false],
        [false, false],
      ]);
      expect(ref(waiting)).toEqual([true, false]);
      expect(ref(canceling)).toEqual([true, false]);
    });

    it("on GitHub, spins a run's jobs and offers them nothing while a write on the run is in flight", () => {
      const RUN = "https://github.com/o/r/actions/runs/4";
      const s = snapshot({
        icon_state: "failed",
        watches: [
          {
            id: "w",
            role: "primary",
            icon_state: "failed",
            provider: "github",
            actions: true,
            jobs: "all",
            error: null,
            rows: [row({ id: 4, iid: 4, status: "failed", state: "failed", web_url: RUN, failures: ["unit"], parent_jobs: [job({ id: 8, name: "unit", class: "blocking_failure", status: "failed", web_url: `${RUN}/job/8` })] })],
          },
        ],
        errors: [],
        last_poll: "x",
      });
      const unit = (busy: Set<string>) => jobsOf(buildTree(s, NOW, { busy }))[0];
      expect([unit(new Set()).job?.retry, unit(new Set()).icon.id]).toEqual([true, "error"]);
      expect([unit(new Set([RUN])).job?.retry, unit(new Set([RUN])).icon.id]).toEqual([false, "sync~spin"]);
    });

    it("spins a job with a write in flight and offers it nothing more until it lands", () => {
      const [unit] = jobsOf(buildTree(snap({ actions: true }), NOW, { busy: new Set(["https://gitlab.example/p/-/jobs/1"]) }));
      expect([unit.icon.id, unit.contextValue, unit.job?.retry]).toEqual(["sync~spin", "job link log copyable", false]);
      expect(unit.tooltip.endsWith("a retry, play or cancel is on its way")).toBe(true);
    });
  });

  it("marks the row of a checked-out commit, and only that one, naming the folder when there are several", () => {
    const s = snapshot({
      icon_state: "deployed",
      watches: [{ id: "w", role: "primary", icon_state: "deployed", rows: [row({ id: 2, sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", sha7: "aaaaaaa" }), row({ id: 1, sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", sha7: "bbbbbbb" })], error: null }],
      errors: [],
      last_poll: "x",
    });
    const marks = (heads: Map<string, string | null>) => buildTree(s, NOW, { heads })[0].children.map((n) => [n.description, n.tooltip.split("\n")[0]]);
    expect(marks(new Map([["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", null]]))).toEqual([
      ["2h ago · push", "deployed (deploy: live)"],
      ["your commit · 2h ago · push", "your commit"],
    ]);
    expect(marks(new Map([["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "web"]]))[0]).toEqual(["your commit in web · 2h ago · push", "your commit in web"]);
    expect(marks(new Map())).toEqual([
      ["2h ago · push", "deployed (deploy: live)"],
      ["2h ago · push", "deployed (deploy: live)"],
    ]);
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
