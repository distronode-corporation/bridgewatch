// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The extension end to end against the fake `vscode` and the fake CLI, a real child
// process: what the person sees in the status bar, the view and the notifications, and
// what the CLI is run with.

import { execFileSync } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdirSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { ACTIONS_URL, INSTALL_URL, SETUP_URL, SIGN_IN_URL, type Spawner } from "../src/cli";
import {
  type Deps,
  PAUSE_MS,
  TICK_MS,
  WINDOWS_MESSAGE,
  activate,
  deactivate,
  describeWait,
  diagnostic,
  effectiveConfig,
  failureText,
  isWebUrl,
  logArgs,
  notificationMode,
  notifyText,
  shellQuote,
} from "../src/extension";
import { snapshot, waitResult } from "../src/snapshot";
import type { Node } from "../src/tree";
import type { Timers } from "../src/watcher";
import { CONTRIBUTED_COMMANDS, Diagnostic, DiagnosticSeverity, FakeDocument, Range, ThemeColor, TreeItem, TreeItemCollapsibleState, Uri, fake, messagesAtLeast, repo } from "./fake-vscode";
import { FAKE_CLI, Rig, fixture, job, manualTimers, recorded, row, until } from "./helpers";

const NOW = Date.parse("2026-12-16T12:00:00Z");
const fixtureManifest = (): string => readFileSync(new URL("../package.json", import.meta.url), "utf8");
const DWF_LINE = fixture("watch-deployed-with-failure.jsonl").trimEnd();
const NOT_SIGNED_IN_LINE = fixture("watch-not-signed-in.jsonl").trimEnd();
const SHA = "ca41ab285c888b276fb4fc798de9fd39f84ace41";

/** Timers that never fire: a failed run is not retried during a test. */
const idleTimers: Timers = { set: () => 0, clear: () => undefined };

/** A snapshot with one primary watch whose newest pipeline failed in a bridge, with a failure line. */
function failedSnapshot(extra: Record<string, unknown>[] = []): Record<string, unknown> {
  return {
    icon_state: "failed",
    watches: [
      {
        id: "main-push",
        role: "primary",
        icon_state: "failed",
        rows: [
          row({
            id: 42,
            state: "failed",
            bridges: [
              {
                name: "trigger:web",
                status: "failed",
                verdict: "failed",
                verdict_jobs: ["test:unit"],
                jobs: [job({ id: 7, name: "test:unit", class: "blocking_failure", status: "failed", failure: "src/a.test.ts:12: expected 1 to be 2", web_url: "https://gitlab.example/p/-/jobs/7" })],
                bridges: [],
              },
            ],
          }),
        ],
        error: null,
      },
      ...extra,
    ],
    errors: [],
    last_poll: "2026-12-16T11:59:00Z",
  };
}

const notifyLine = (over: Record<string, unknown> = {}): string =>
  JSON.stringify({
    notify: { watch: "main-push", kind: "blocking_failure", pipeline_id: 42, title: "main-push abcdef0 failed", body: "failed\ntest:unit: exit 1", url: "https://gitlab.example/p/-/pipelines/42", key: "k", ...over },
  });

let rig: Rig;
let context: { subscriptions: { dispose(): unknown }[] };

function deps(over: Partial<Deps> = {}): Deps {
  return { spawner: rig.spawner, now: () => NOW, timers: idleTimers, platform: "linux", pathEnv: () => undefined, env: () => undefined, extraDirs: [], ...over };
}

async function start(scenario: Record<string, unknown>, over: Partial<Deps> = {}, cliPath: string = FAKE_CLI): Promise<void> {
  rig = new Rig(scenario);
  fake.state.config.set("bridgewatch.cliPath", cliPath);
  await activate(context as never, deps(over));
}

/** The argv of the run of one subcommand (the watch and a wait start in either order). */
function call(command: string): string[] | undefined {
  return rig.calls().find((c) => c[0] === command);
}

function roots(): Node[] {
  return fake.state.treeViews[0].provider.getChildren() as Node[];
}

beforeEach(() => {
  fake.reset();
  context = { subscriptions: [] };
});

afterEach(async () => {
  await deactivate();
  rig?.cleanup();
});

describe("activation", () => {
  it("on Windows says it is not supported and does nothing else", async () => {
    rig = new Rig();
    await activate(context as never, deps({ platform: "win32" }));
    expect(fake.state.messages).toEqual([{ severity: "info", text: WINDOWS_MESSAGE, actions: [] }]);
    expect(fake.state.commands.size).toBe(0);
    expect(fake.state.statusBar).toBeNull();
    expect(rig.spawned).toEqual([]);
    expect(WINDOWS_MESSAGE).toBe("Bridgewatch for VS Code is not supported on Windows yet.");
  });

  it("runs with the real spawner, clock and PATH when given no seams", async () => {
    rig = new Rig({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    fake.state.config.set("bridgewatch.cliPath", FAKE_CLI);
    const saved = process.env.FAKE_BW_SCENARIO;
    process.env.FAKE_BW_SCENARIO = rig.scenarioPath;
    try {
      await activate(context as never);
      await until(() => fake.state.statusBar!.text.includes("main-push"), 5000, "the status bar");
      expect(fake.state.statusBar!.tooltip).toMatch(/ca41ab2 on main, push, \d+d ago/);
    } finally {
      if (saved === undefined) delete process.env.FAKE_BW_SCENARIO;
      else process.env.FAKE_BW_SCENARIO = saved;
    }
  });

  it("reads $BRIDGEWATCH_CONFIG from the extension's own environment when given no seams", async () => {
    rig = new Rig({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], hang: true } });
    fake.state.config.set("bridgewatch.cliPath", FAKE_CLI);
    fake.state.answers.push("Sign In in a Terminal");
    const saved = [process.env.FAKE_BW_SCENARIO, process.env.BRIDGEWATCH_CONFIG] as const;
    process.env.FAKE_BW_SCENARIO = rig.scenarioPath;
    process.env.BRIDGEWATCH_CONFIG = "/etc/bridgewatch/env.toml";
    try {
      await activate(context as never);
      await until(() => fake.state.terminals.length === 1, 5000, "the terminal");
      expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '/etc/bridgewatch/env.toml' auth login --account 'github'`]);
    } finally {
      for (const [name, value] of [["FAKE_BW_SCENARIO", saved[0]], ["BRIDGEWATCH_CONFIG", saved[1]]] as const) {
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
      }
    }
  });

  it("says nothing for a notification that arrives after deactivate", async () => {
    // The child ignores the stop, prints a notification, then exits by itself.
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`, `${notifyLine()}\n`], delayMs: 300, ignoreTerm: true } });
    await until(() => fake.state.statusBar!.text.includes("main-push"), 5000, "the snapshot");
    await deactivate();
    expect([fake.state.messages, fake.state.output.filter((o) => o.text.startsWith("notification:"))]).toEqual([[], []]);
  });

  it("shows a batch failure from a watch being replaced, judged by that run's own snapshot", async () => {
    // Run 1 shows a deploy, is told to restart, and before it exits prints a newer snapshot
    // (never shown) holding the failed pipeline 42, then the batch notification about it.
    const first = { stdout: [`${DWF_LINE}\n`, `${JSON.stringify(failedSnapshot())}\n${notifyLine({ kind: "batch" })}\n`], delayMs: 300, ignoreTerm: true };
    await start({ watch: { runs: [first, { hang: true }] } });
    await until(() => fake.state.statusBar!.text.includes("main-push"), 5000, "the first snapshot");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.configPath" });
    const [m] = await messagesAtLeast(1);
    expect(m).toMatchObject({ severity: "error", text: "main-push abcdef0 failed: test:unit: src/a.test.ts:12: expected 1 to be 2" });
  });

  it("registers exactly the commands the manifest contributes", async () => {
    await start({ watch: { hang: true } });
    expect([...fake.state.commands.keys()].sort()).toEqual([...CONTRIBUTED_COMMANDS].sort());
  });

  it("shows the primary watch's verdict in the status bar and the watches in the view", async () => {
    await start({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    const bar = fake.state.statusBar!;
    expect(bar.shown).toBe(true);
    expect(bar.command).toBe("bridgewatch.pipelineActions");
    await until(() => bar.text.includes("main-push"), 5000, "the status bar");
    expect(bar.tooltip.endsWith("\n\nClick for pipeline actions.")).toBe(true);
    expect(bar.text).toBe("$(warning) main-push: deployed, and something failed");
    expect(bar.backgroundColor).toEqual(new ThemeColor("statusBarItem.warningBackground"));
    expect(rig.calls()).toEqual([["watch", "--json"]]);
    expect(roots().map((n) => n.label)).toEqual(["main-push", "hourly", "preflights"]);
    const provider = fake.state.treeViews[0].provider;
    const watchItem = provider.getTreeItem(roots()[0]);
    expect(watchItem.collapsibleState).toBe(TreeItemCollapsibleState.Expanded);
    const [pipelineNode] = provider.getChildren(roots()[0]) as Node[];
    const pipelineItem = provider.getTreeItem(pipelineNode) as TreeItem;
    expect([pipelineItem.label, pipelineItem.description, pipelineItem.collapsibleState, pipelineItem.command]).toEqual(["#13072 ca41ab2", "90d ago · push", TreeItemCollapsibleState.Expanded, undefined]);
    expect(provider.getTreeItem(roots()[1]).collapsibleState).toBe(TreeItemCollapsibleState.None);
    await fake.state.commands.get("bridgewatch.showWatches")!();
    expect(fake.state.executed.map((e) => e.id)).toContain("bridgewatch.watches.focus");
    await fake.state.commands.get("bridgewatch.showOutput")!();
    expect(fake.state.outputShown).toBe(1);
  });

  it("gives a failed job Open Log and a leaf bridge Open in Browser on click", async () => {
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    const provider = fake.state.treeViews[0].provider;
    const [p] = roots()[0].children;
    const bridge = p.children[0];
    const failed = bridge.children[0].children[0];
    expect(provider.getTreeItem(failed).command).toEqual({ command: "bridgewatch.openLog", title: "Open Log", arguments: [failed] });
    expect(failed.label).toBe("test:unit");
    const leaf = { ...bridge, children: [], url: "https://gitlab.example/p/-/pipelines/43" };
    expect(provider.getTreeItem(leaf).command).toEqual({ command: "bridgewatch.openInBrowser", title: "Open in Browser", arguments: [leaf] });
    expect(provider.getTreeItem(p).iconPath).toMatchObject({ id: "error", color: { id: "testing.iconFailed" } });
    expect(provider.getTreeItem({ ...p, icon: { id: "sync~spin", color: null } }).iconPath).toMatchObject({ id: "sync~spin", color: undefined });
    expect(fake.state.statusBar!.backgroundColor).toEqual(new ThemeColor("statusBarItem.errorBackground"));
  });

  it("expands the whole view from its title bar", async () => {
    await start({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    await until(() => roots().length === 3, 5000, "the view");
    await fake.state.commands.get("bridgewatch.expandAll")!();
    const reveals = fake.state.treeViews[0].reveals;
    expect(reveals[0]).toEqual({ node: roots()[0], options: { expand: 3, select: false, focus: false } });
    expect(reveals.at(-1)).toEqual({ node: roots()[0], options: { select: false, focus: false } });
  });

  it("stops the CLI on deactivate and through the context's subscription", async () => {
    await start({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    await until(() => roots().length === 3, 5000, "the view");
    await deactivate();
    expect(fake.state.commands.size).toBe(0);
    expect(fake.state.disposed).toBeGreaterThanOrEqual(3);
    // A second deactivate, and the subscription VS Code would dispose, are both harmless.
    await deactivate();
    for (const s of context.subscriptions) s.dispose();
  });

  it("restarts when the CLI or config path setting changes, and on the Restart command", async () => {
    await start({ watch: { hang: true } });
    await until(() => rig.spawned.length === 1, 5000, "the first run");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.notifyOnFailure" });
    fake.state.config.set("bridgewatch.configPath", "/home/u/bw.toml");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.configPath" });
    await until(() => rig.spawned.length === 2, 5000, "the restart");
    expect(rig.spawned[1].args).toEqual(["--config", "/home/u/bw.toml", "watch", "--json"]);
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.cliPath" });
    await until(() => rig.spawned.length === 3, 5000, "the second restart");
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => rig.spawned.length === 4, 5000, "the third restart");
    expect(fake.state.statusBar!.text).toBe("$(sync~spin) bridgewatch");
  });
});

describe("the deploy estimate", () => {
  const running = (eta: Record<string, unknown> | null) =>
    JSON.stringify({
      icon_state: "running",
      watches: [{ id: "main-push", role: "primary", icon_state: "running", rows: [row({ id: 42, state: "running", status: "running", deploy: "in_progress", live: true, created_at: "2026-12-16T11:55:00Z", eta })], error: null }],
      errors: [],
      last_poll: "2026-12-16T11:59:00Z",
    });

  it("ticks the time left in the status bar and the row between snapshots, and stops when the row settles", async () => {
    const t = manualTimers();
    let clock = NOW;
    await start({ watch: { stdout: [`${running({ typical_secs: 540, elapsed_secs: 300 })}\n`], hang: true } }, { timers: t.timers, now: () => clock });
    const bar = fake.state.statusBar!;
    await until(() => bar.text.includes("main-push"), 5000, "the status bar");
    expect(bar.text).toBe("$(sync~spin) main-push: running, about 4m left");
    expect(bar.tooltip).toContain("usually deploys in ~9m, about 4m left");
    expect(t.pending(TICK_MS)).toBe(1);
    clock += 300_000;
    t.fire(TICK_MS);
    expect(bar.text).toBe("$(sync~spin) main-push: running, 1m over");
    expect(roots()[0].children[0].description).toBe("10m ago · 1m over · push");
    // Still ticking: one timer, re-armed.
    expect(t.pending(TICK_MS)).toBe(1);
    rig.set({ watch: { stdout: [`${running(null).replaceAll('"running"', '"deployed"')}\n`], hang: true } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => bar.text.includes("deployed"), 5000, "the settled snapshot");
    expect(t.pending(TICK_MS)).toBe(0);
  });

  it("keeps ticking the view, not the status bar, while a sign-in problem shows", async () => {
    const t = manualTimers();
    let clock = NOW;
    const s = JSON.parse(running({ typical_secs: 540, elapsed_secs: 300 })) as { watches: Record<string, unknown>[] };
    s.watches.push({ id: "gh", role: "secondary", icon_state: null, rows: [], error: 'account "github" is not signed in to GitHub: run bridgewatch auth login --account github' });
    await start({ watch: { stdout: [`${JSON.stringify(s)}\n`], hang: true } }, { timers: t.timers, now: () => clock });
    const bar = fake.state.statusBar!;
    await until(() => roots().length === 2, 5000, "the view");
    const text = bar.text;
    expect(text).not.toContain("main-push");
    clock += 300_000;
    t.fire(TICK_MS);
    expect(roots()[0].children[0].description).toBe("10m ago · 1m over · push");
    expect(bar.text).toBe(text);
  });

  it("stops ticking when the watch stops answering or restarts, and with the extension", async () => {
    const t = manualTimers();
    await start({ watch: { runs: [{ stdout: [`${running({ typical_secs: 540, elapsed_secs: 300 })}\n`], exit: 70, stderr: "error: server error (502)\n" }] } }, { timers: t.timers });
    const bar = fake.state.statusBar!;
    await until(() => bar.text === "$(debug-disconnect) bridgewatch", 5000, "the problem");
    // The view keeps the last snapshot as it was, and nothing redraws it.
    expect(t.pending(TICK_MS)).toBe(0);
    expect(bar.text).toBe("$(debug-disconnect) bridgewatch");
    expect(roots()[0].children[0].description).toBe("5m ago · about 4m left · push");
    // A restart from a ticking snapshot stops the ticking until its first snapshot.
    rig.set({ watch: { stdout: [`${running({ typical_secs: 540, elapsed_secs: 300 })}\n`], hang: true } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => t.pending(TICK_MS) === 1, 5000, "the ticking snapshot");
    rig.set({ watch: { hang: true } });
    const restarting = fake.state.commands.get("bridgewatch.restart")!();
    expect(t.pending(TICK_MS)).toBe(0);
    await restarting;
    await deactivate();
    expect(t.pending(TICK_MS)).toBe(0);
  });
});

describe("problems", () => {
  it("says the CLI is missing from PATH and links the install guide", async () => {
    fake.state.answers.push("Install Guide");
    await start({}, {}, "");
    const [m] = await messagesAtLeast(1);
    expect(m.severity).toBe("error");
    expect(m.text).toMatch(/there is none on your PATH/);
    expect(m.actions).toEqual(["Install Guide", "Open Settings"]);
    await until(() => fake.state.opened.length === 1, 2000, "the link");
    expect(fake.state.opened).toEqual([INSTALL_URL]);
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    expect(fake.state.output).toContainEqual({ level: "warn", text: "bridgewatch CLI not found" });
  });

  it("names a configured CLI path that is not there and opens the setting", async () => {
    fake.state.answers.push("Open Settings");
    await start({}, {}, "/nonexistent/bridgewatch");
    const [m] = await messagesAtLeast(1);
    expect(m.text).toBe("bridgewatch.cliPath is /nonexistent/bridgewatch, which is not an executable file. Fix the setting, or clear it to use bridgewatch from your PATH.");
    await until(() => fake.state.executed.some((e) => e.id === "workbench.action.openSettings"), 2000, "the settings");
    expect(fake.state.executed.find((e) => e.id === "workbench.action.openSettings")?.args).toEqual(["bridgewatch.cliPath"]);
  });

  it("asks for a sign-in once, and runs auth login in a terminal with every value quoted", async () => {
    fake.state.answers.push("Sign In in a Terminal");
    fake.state.config.set("bridgewatch.configPath", "/home/u/it's.toml");
    // The same problem in two snapshots: announced once.
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`, `${NOT_SIGNED_IN_LINE}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m.severity).toBe("warning");
    expect(m.text).toMatch(/^Bridgewatch: account "github" is not signed in to GitHub/);
    expect(m.actions).toEqual(["Sign In in a Terminal", "How to Sign In"]);
    await until(() => fake.state.terminals.length === 1, 2000, "the terminal");
    expect(fake.state.terminals[0]).toEqual({ name: "Bridgewatch sign-in", shown: true, sent: [`'${FAKE_CLI}' --config '/home/u/it'\\''s.toml' auth login --account 'github'`] });
    expect(fake.state.statusBar!.text).toBe("$(account) bridgewatch: sign in");
    await new Promise((r) => setTimeout(r, 100));
    expect(fake.state.messages).toHaveLength(1);
  });

  it("leaves --config out of the sign-in command when no config path is set", async () => {
    fake.state.answers.push("Sign In in a Terminal");
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], hang: true } });
    await until(() => fake.state.terminals.length === 1, 3000, "the terminal");
    // The platform default, named: the terminal's own HOME or XDG_CONFIG_HOME cannot move it.
    expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '${join(homedir(), ".config", "bridgewatch", "config.toml")}' auth login --account 'github'`]);
  });

  it("links the sign-in guide, and offers no terminal when the account is not named", async () => {
    fake.state.answers.push("How to Sign In");
    const line = JSON.stringify({ ...recorded("watch-not-signed-in.jsonl"), watches: [{ id: "w", role: "primary", icon_state: null, rows: [], error: 'account "x" is not signed in to GitLab' }] });
    await start({ watch: { stdout: [`${line}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m.actions).toEqual(["How to Sign In"]);
    await until(() => fake.state.opened.length === 1, 2000, "the link");
    expect(fake.state.opened).toEqual([SIGN_IN_URL]);
  });

  it("signs in with the config the prompt was shown under, not one set since", async () => {
    let answer: (a: string) => void = () => undefined;
    fake.state.answers.push(new Promise<string>((r) => (answer = r)));
    fake.state.config.set("bridgewatch.configPath", "/home/u/first.toml");
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], hang: true } });
    await messagesAtLeast(1);
    fake.state.config.set("bridgewatch.configPath", "/home/u/second.toml");
    answer("Sign In in a Terminal");
    await until(() => fake.state.terminals.length === 1, 3000, "the terminal");
    expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '/home/u/first.toml' auth login --account 'github'`]);
  });

  it("signs in with $BRIDGEWATCH_CONFIG as the spawned CLI saw it, made absolute", async () => {
    fake.state.answers.push("Sign In in a Terminal");
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], hang: true } }, { env: (name) => (name === "BRIDGEWATCH_CONFIG" ? "bw/config.toml" : undefined) });
    await until(() => fake.state.terminals.length === 1, 3000, "the terminal");
    expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '${join(homedir(), "bw/config.toml")}' auth login --account 'github'`]);
  });

  it("resolves a config path the way the CLI spawned from the home directory does", () => {
    const env = (vars: Record<string, string>) => (name: string) => vars[name];
    const none = env({});
    expect(effectiveConfig("/etc/bw.toml", env({ BRIDGEWATCH_CONFIG: "/ignored.toml" }), "/home/u", "linux")).toBe("/etc/bw.toml");
    expect(effectiveConfig("~/bw.toml", none, "/home/u", "linux")).toBe("/home/u/bw.toml");
    expect(effectiveConfig("conf/bw.toml", none, "/home/u", "linux")).toBe("/home/u/conf/bw.toml");
    // The CLI expands only a leading "~/"; anything else is relative to its directory.
    expect(effectiveConfig("~bob/bw.toml", none, "/home/u", "linux")).toBe("/home/u/~bob/bw.toml");
    expect(effectiveConfig("", env({ BRIDGEWATCH_CONFIG: "~/env.toml" }), "/home/u", "linux")).toBe("/home/u/env.toml");
    // Neither: the platform default, as the dirs crate finds it. An empty or relative
    // XDG_CONFIG_HOME is ignored, as it does; macOS does not read it at all.
    expect(effectiveConfig("", env({ BRIDGEWATCH_CONFIG: "" }), "/home/u", "linux")).toBe("/home/u/.config/bridgewatch/config.toml");
    expect(effectiveConfig("", env({ XDG_CONFIG_HOME: "/xdg" }), "/home/u", "linux")).toBe("/xdg/bridgewatch/config.toml");
    expect(effectiveConfig("", env({ XDG_CONFIG_HOME: "rel" }), "/home/u", "linux")).toBe("/home/u/.config/bridgewatch/config.toml");
    expect(effectiveConfig("", env({ XDG_CONFIG_HOME: "/xdg" }), "/Users/u", "darwin")).toBe("/Users/u/Library/Application Support/bridgewatch/config.toml");
    // Nothing is normalised: through a symlink, `link/..` is not the directory `link` is in.
    expect(effectiveConfig("~/link/../config.toml", none, "/home/u/", "linux")).toBe("/home/u/link/../config.toml");
    expect(effectiveConfig("x.toml", none, "/", "linux")).toBe("/x.toml");
    // Trailing slashes are trimmed by a linear scan: a long run of them followed by
    // something else is not a slow case.
    const slashes = `/${"/".repeat(200_000)}a`;
    expect(effectiveConfig("", env({ XDG_CONFIG_HOME: `${slashes}///` }), "/home/u", "linux")).toBe(`${slashes}/bridgewatch/config.toml`);
    expect(effectiveConfig("", env({ XDG_CONFIG_HOME: "/xdg/link/../" }), "/home/u", "linux")).toBe("/xdg/link/../bridgewatch/config.toml");
  });

  it("signs in for the config the watch started with, not one set since without a restart", async () => {
    fake.state.answers.push("Sign In in a Terminal");
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], delayMs: 300, hang: true } });
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    await until(() => fake.state.terminals.length === 1, 3000, "the terminal");
    expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '/home/u/a.toml' auth login --account 'github'`]);
  });

  it("does not open a terminal when the CLI has gone missing since", async () => {
    let answer: (a: string) => void = () => undefined;
    fake.state.answers.push(new Promise<string>((r) => (answer = r)));
    await start({ watch: { stdout: [`${NOT_SIGNED_IN_LINE}\n`], hang: true } });
    await messagesAtLeast(1);
    fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch");
    answer("Sign In in a Terminal");
    await until(() => fake.state.messages.length === 2, 3000, "the missing message");
    expect(fake.state.terminals).toEqual([]);
    expect(fake.state.messages[1].text).toMatch(/^bridgewatch.cliPath is \/nonexistent\/bridgewatch/);
  });

  it("explains a config file that will not load, and its three actions work", async () => {
    const config = { watch: { stderr: "error: cannot load configuration: no configuration file found: pass --config\n", exit: 78 } };
    for (const [answer, check] of [
      ["Setup Guide", () => fake.state.opened.includes(SETUP_URL)],
      ["Show Output", () => fake.state.outputShown === 1],
      ["Restart", () => rig.spawned.length === 2],
      // No file at the default path: the setup guide is offered, and nothing is created.
      ["Open Configuration", () => fake.state.messages.some((m) => m.text === `Bridgewatch: there is no configuration file at ${homedir()}/.config/bridgewatch/config.toml yet.`)],
    ] as const) {
      fake.reset();
      fake.state.answers.push(answer);
      await start(config);
      const [m] = await messagesAtLeast(1);
      expect(m.text).toBe("Bridgewatch could not load its configuration. error: cannot load configuration: no configuration file found: pass --config");
      await until(check, 3000, answer);
      await until(() => fake.state.statusBar!.text === "$(gear) bridgewatch: check config", 3000, "the status bar");
      await deactivate();
      rig.cleanup();
    }
  });

  it("keeps a run that keeps failing to the status bar and the output, with no notification", async () => {
    await start({ watch: { stderr: "error: transport error: connection refused\n", exit: 70 } });
    await until(() => fake.state.statusBar!.text === "$(debug-disconnect) bridgewatch", 5000, "the status bar");
    expect(fake.state.statusBar!.tooltip).toBe("error: transport error: connection refused");
    expect(fake.state.messages).toEqual([]);
    expect(fake.state.output).toContainEqual({ level: "warn", text: "error: transport error: connection refused" });
  });
});

describe("failure notifications", () => {
  it("opens the failure's log as the account of the watch it is on", async () => {
    fake.state.answers.push("Open Log");
    const s = failedSnapshot() as { watches: Record<string, unknown>[] };
    s.watches[0].account = "work";
    await start({ watch: { stdout: [`${JSON.stringify(s)}\n${notifyLine()}\n`], hang: true }, log: { stdout: [JSON.stringify({ lines: ["boom"], truncated: false })] } });
    await until(() => fake.state.shown.length === 1, 5000, "the log");
    expect(call("log")?.slice(2, 4)).toEqual(["--account", "work"]);
  });

  it("names the first failing line and opens its log", async () => {
    fake.state.answers.push("Open Log");
    await start({
      watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n${notifyLine()}\n`], hang: true },
      log: { stdout: [JSON.stringify({ lines: ["$ npm test", "expected 1 to be 2"], truncated: true })] },
    });
    const [m] = await messagesAtLeast(1);
    expect(m).toEqual({ severity: "error", text: "main-push abcdef0 failed: test:unit: src/a.test.ts:12: expected 1 to be 2", actions: ["Open Log", "Open in Browser"] });
    await until(() => fake.state.shown.length === 1, 5000, "the log");
    expect(call("log")).toEqual(["log", "https://gitlab.example/p/-/jobs/7", "--json", "--lines", "2000", "--styles"]);
    expect(fake.state.shown[0]).toMatchObject({
      language: "log",
      content: "# test:unit: https://gitlab.example/p/-/jobs/7\n# The log is long; this is its end.\n\n$ npm test\nexpected 1 to be 2\n",
    });
    // Read-only, under a key: the URI names neither the job's URL nor a config.
    expect(fake.state.shown[0].uri.toString()).toBe("bridgewatch-log:/1/test-unit.log");
    expect(fake.state.progress[0]).toMatchObject({ title: "Bridgewatch: reading the log", cancellable: false });
  });

  it("opens the pipeline in the browser", async () => {
    fake.state.answers.push("Open in Browser");
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n${notifyLine()}\n`], hang: true } });
    await messagesAtLeast(1);
    await until(() => fake.state.opened.length === 1, 3000, "the browser");
    expect(fake.state.opened).toEqual(["https://gitlab.example/p/-/pipelines/42"]);
  });

  it("falls back to the body's failing line, and offers only what it has", async () => {
    const snap = recorded("watch-pre-marker-failure.jsonl");
    const s = snapshot(snap);
    const p = s.watches[0].rows[0];
    await start({ watch: { stdout: [`${JSON.stringify(snap)}\n${notifyLine({ pipeline_id: p.id, body: "deployed with failure\nbuild:ecr_mirror_marketing: job failed", url: null })}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m.text).toBe("main-push abcdef0 failed: build:ecr_mirror_marketing: job failed");
    expect(m.actions).toEqual(["Open Log"]);
  });

  it("shows a failing batch, and not a batch, a deploy or anything else that went well", async () => {
    await start({
      watch: {
        stdout: [
          `${JSON.stringify(failedSnapshot([{ id: "green", role: "secondary", icon_state: null, rows: [row({ id: 5 })], error: null }]))}\n`,
          `${notifyLine({ kind: "deployed" })}\n`,
          `${notifyLine({ kind: "batch", watch: "green", pipeline_id: 5 })}\n`,
          `${notifyLine({ kind: "batch", pipeline_id: 999 })}\n`,
          `${notifyLine({ kind: "batch", title: "3 updates" })}\n`,
        ],
        hang: true,
      },
    });
    const [m] = await messagesAtLeast(1);
    expect(m.text).toMatch(/^3 updates: test:unit:/);
    await new Promise((r) => setTimeout(r, 100));
    expect(fake.state.messages).toHaveLength(1);
    expect(fake.state.output).toContainEqual({ level: "info", text: "notification: deployed main-push #42" });
  });

  it("warns about a token, with the sign-in guide", async () => {
    fake.state.answers.push("How to Sign In");
    await start({ watch: { stdout: [`${notifyLine({ kind: "token", title: "Token expiring", body: "github expires in 24 hours\nmore" })}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m).toEqual({ severity: "warning", text: "Token expiring: github expires in 24 hours", actions: ["How to Sign In"] });
    await until(() => fake.state.opened.length === 1, 2000, "the link");
    expect(fake.state.opened).toEqual([SIGN_IN_URL]);
  });

  it("names the failure from the body alone when no snapshot has arrived yet", async () => {
    await start({ watch: { stdout: [`${notifyLine()}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m).toEqual({ severity: "error", text: "main-push abcdef0 failed: test:unit: exit 1", actions: ["Open in Browser"] });
  });

  it("lets a token warning be dismissed", async () => {
    await start({ watch: { stdout: [`${notifyLine({ kind: "token", title: "Token expired", body: "gone" })}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect(m.text).toBe("Token expired: gone");
    await new Promise((r) => setTimeout(r, 50));
    expect(fake.state.opened).toEqual([]);
  });

  it("stays quiet when failure notifications are off", async () => {
    fake.state.config.set("bridgewatch.notifyOnFailure", false);
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n${notifyLine()}\n`], hang: true } });
    await until(() => fake.state.output.some((o) => o.text.startsWith("notification:")), 5000, "the notification");
    await new Promise((r) => setTimeout(r, 50));
    expect(fake.state.messages).toEqual([]);
  });

  it("still warns about a token when failure notifications are off", async () => {
    fake.state.config.set("bridgewatch.notifyOnFailure", false);
    await start({ watch: { stdout: [`${notifyLine({ kind: "token", title: "Token expired", body: "gone" })}\n`], hang: true } });
    const [m] = await messagesAtLeast(1);
    expect([m.severity, m.text]).toEqual(["warning", "Token expired: gone"]);
  });
});

describe("every kind of notification, and a pause", () => {
  const lines = (...over: Record<string, unknown>[]) => ({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`, ...over.map((o) => `${notifyLine(o)}\n`)], hang: true } });
  const logged = (n: number) => until(() => fake.state.output.filter((o) => o.text.startsWith("notification:")).length >= n, 5000, `${n} notifications`);

  it("with \"all\", shows a deploy as information with Open in Browser; with \"failures\", does not", async () => {
    fake.state.config.set("bridgewatch.notifications", "all");
    fake.state.answers.push("Open in Browser");
    await start(lines({ kind: "deployed", title: "main-push abcdef0 deployed", body: "\n deployed in 9m \nmore" }));
    const [m] = await messagesAtLeast(1);
    expect(m).toEqual({ severity: "info", text: "main-push abcdef0 deployed: deployed in 9m", actions: ["Open in Browser"] });
    await until(() => fake.state.opened.length === 1, 2000, "the browser");
    expect(fake.state.opened).toEqual(["https://gitlab.example/p/-/pipelines/42"]);
    await deactivate();
    fake.reset();
    fake.state.config.set("bridgewatch.notifications", "failures");
    await start(lines({ kind: "deployed" }));
    await logged(1);
    await new Promise((r) => setTimeout(r, 50));
    expect(fake.state.messages).toEqual([]);
  });

  it("with \"all\", words each kind with its severity, a gate with Show Watches, and leaves out a link it lacks", async () => {
    fake.state.config.set("bridgewatch.notifications", "all");
    fake.state.answers.push(undefined, undefined, undefined, undefined, undefined, "Show Watches");
    await start(
      lines(
        { kind: "recovered", title: "fixed", body: "" },
        { kind: "started", title: "started", body: "a", url: null },
        { kind: "finished", title: "finished", body: "b" },
        { kind: "batch", watch: "other", title: "2 updates", body: "c" },
        { kind: "a_kind_from_a_newer_cli", title: "new", body: "d" },
        { kind: "gate_opened", title: "gate", body: "deploy:prod waits" },
        { kind: "blocking_failure" },
      ),
    );
    const ms = await messagesAtLeast(7);
    expect(ms.map((m) => [m.severity, m.text, m.actions])).toEqual([
      ["info", "fixed", ["Open in Browser"]],
      ["info", "started: a", []],
      ["info", "finished: b", ["Open in Browser"]],
      ["info", "2 updates: c", ["Open in Browser"]],
      ["info", "new: d", ["Open in Browser"]],
      ["warning", "gate: deploy:prod waits", ["Open in Browser", "Show Watches"]],
      ["error", "main-push abcdef0 failed: test:unit: src/a.test.ts:12: expected 1 to be 2", ["Open Log", "Open in Browser"]],
    ]);
    await until(() => fake.state.executed.some((e) => e.id === "bridgewatch.watches.focus"), 2000, "the view");
  });

  it("is silent when off, and an old notifyOnFailure: false still reads as off until the new setting is changed", async () => {
    expect([notificationMode(undefined, true), notificationMode("failures", false), notificationMode("all", false), notificationMode("off", true), notificationMode("loud", true)]).toEqual([
      "failures",
      "off",
      "all",
      "off",
      "failures",
    ]);
    fake.state.config.set("bridgewatch.notifications", "off");
    await start(lines({ kind: "deployed" }, { kind: "blocking_failure" }, { kind: "token", title: "Token expired", body: "gone" }));
    const [m] = await messagesAtLeast(1);
    expect([m.severity, m.text]).toEqual(["warning", "Token expired: gone"]);
    await logged(3);
    await new Promise((r) => setTimeout(r, 50));
    expect(fake.state.messages).toHaveLength(1);
  });

  it("pauses everything but token warnings for an hour, says so in the status bar, and resumes by itself", async () => {
    fake.state.config.set("bridgewatch.notifications", "all");
    const t = manualTimers();
    let clock = NOW;
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true } }, { timers: t.timers, now: () => clock });
    const bar = fake.state.statusBar!;
    await until(() => bar.text.includes("main-push"), 5000, "the status bar");
    fake.state.quickPickAnswers.push("For 1 hour");
    await fake.state.commands.get("bridgewatch.pauseNotifications")!();
    expect(fake.state.quickPicks[0].items).toEqual(["For 1 hour", "Until I resume them"]);
    expect(fake.state.contexts.get("bridgewatch.notificationsPaused")).toBe(true);
    const at = new Date(NOW + PAUSE_MS).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    expect(bar.tooltip.endsWith(`\n\nNotifications are paused until ${at}.`)).toBe(true);
    // The failure and the deploy are dropped; the token warning is not.
    rig.set({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`, `${notifyLine()}\n`, `${notifyLine({ kind: "deployed" })}\n`, `${notifyLine({ kind: "token", title: "Token expired", body: "gone" })}\n`], hang: true } });
    await fake.state.commands.get("bridgewatch.restart")!();
    const [m] = await messagesAtLeast(1);
    expect(m.text).toBe("Token expired: gone");
    await logged(3);
    expect(fake.state.messages).toHaveLength(1);
    // An hour on, the pause ends by itself, and the tooltip says nothing about it.
    clock += PAUSE_MS;
    t.fire(PAUSE_MS);
    expect(fake.state.contexts.get("bridgewatch.notificationsPaused")).toBe(false);
    expect(bar.tooltip).not.toContain("paused");
    rig.set({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`, `${notifyLine({ kind: "deployed", title: "deployed", body: "" })}\n`], hang: true } });
    await fake.state.commands.get("bridgewatch.restart")!();
    const after = await messagesAtLeast(2);
    expect(after[1].text).toBe("deployed");
  });

  it("pauses until resumed, replaces one pause with another, and does nothing when the pick is dismissed", async () => {
    const t = manualTimers();
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true } }, { timers: t.timers });
    const bar = fake.state.statusBar!;
    await until(() => bar.text.includes("main-push"), 5000, "the status bar");
    await fake.state.commands.get("bridgewatch.pauseNotifications")!();
    expect(fake.state.contexts.has("bridgewatch.notificationsPaused")).toBe(false);
    fake.state.quickPickAnswers.push("For 1 hour", "Until I resume them");
    await fake.state.commands.get("bridgewatch.pauseNotifications")!();
    expect(t.pending(PAUSE_MS)).toBe(1);
    await fake.state.commands.get("bridgewatch.pauseNotifications")!();
    // The hour's timer is gone: this pause has no end.
    expect(t.pending(PAUSE_MS)).toBe(0);
    expect(bar.tooltip.endsWith("Notifications are paused until you resume them.")).toBe(true);
    rig.set({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`, `${notifyLine()}\n`], hang: true } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await logged(1);
    expect(fake.state.messages).toEqual([]);
    await fake.state.commands.get("bridgewatch.resumeNotifications")!();
    expect(fake.state.contexts.get("bridgewatch.notificationsPaused")).toBe(false);
    expect(bar.tooltip).not.toContain("paused");
    await fake.state.commands.get("bridgewatch.restart")!();
    const [m] = await messagesAtLeast(1);
    expect(m.severity).toBe("error");
    // A pause with an end still pending when the extension stops is cleared with it.
    fake.state.quickPickAnswers.push("For 1 hour");
    await fake.state.commands.get("bridgewatch.pauseNotifications")!();
    await deactivate();
    expect(t.pending(PAUSE_MS)).toBe(0);
  });

  it("words a notification by its title and the first line of its body", () => {
    const n = { watch: "w", kind: "deployed", pipeline_id: 1, title: "T", url: null };
    expect([notifyText({ ...n, body: "" }), notifyText({ ...n, body: " \n x \n y" })]).toEqual(["T", "T: x"]);
  });
});

describe("Retry, Play and Copy Failure", () => {
  const RETRY_URL = "https://gitlab.example/p/-/jobs/7";
  const PLAY_URL = "https://gitlab.example/p/-/jobs/8";
  /** failedSnapshot, with `actions` on its watch and a manual job in its child. */
  function actionable(actions: boolean): string {
    const s = failedSnapshot() as { watches: Record<string, unknown>[] };
    const w = s.watches[0] as { rows: { bridges: { jobs: unknown[] }[] }[] };
    w.rows[0].bridges[0].jobs.push(job({ id: 8, name: "deploy", class: "gate", status: "manual", web_url: PLAY_URL }));
    return JSON.stringify({ ...s, watches: [{ ...s.watches[0], actions }] });
  }
  const jobNamed = (name: string): Node => {
    const walk = (ns: Node[]): Node[] => ns.flatMap((n) => [n, ...walk(n.children)]);
    return walk(roots()).find((n) => n.label === name && n.job !== null) as Node;
  };
  const begin = async (scenario: Record<string, unknown>, actions = true, configPath = "") => {
    if (configPath !== "") fake.state.config.set("bridgewatch.configPath", configPath);
    await start({ watch: { stdout: [`${actionable(actions)}\n`], hang: true }, ...scenario });
    await until(() => roots().length === 1, 5000, "the view");
  };

  it("offers no Retry or Play for a watch whose account lacks actions, and the menus key on the words", async () => {
    await begin({}, false);
    expect(jobNamed("test:unit").contextValue).toBe("job link log copyable");
    expect(jobNamed("deploy").contextValue).toBe("job link log");
    // The command does nothing for a node that does not offer it, even if called anyway.
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    await fake.state.commands.get("bridgewatch.playJob")!(jobNamed("test:unit"));
    await fake.state.commands.get("bridgewatch.retryJob")!();
    await fake.state.commands.get("bridgewatch.copyFailure")!(jobNamed("deploy"));
    await fake.state.commands.get("bridgewatch.copyFailure")!();
    expect([fake.state.messages, fake.state.clipboard, call("retry"), call("play")]).toEqual([[], "", undefined, undefined]);
    const manifest = JSON.parse(fixtureManifest()) as { contributes: { menus: Record<string, { command: string; when: string }[]> } };
    const when = (cmd: string) => manifest.contributes.menus["view/item/context"].filter((m) => m.command === cmd).map((m) => m.when);
    expect(when("bridgewatch.retryJob").every((w) => w.includes("\\bretryable\\b"))).toBe(true);
    expect(when("bridgewatch.playJob").every((w) => w.includes("\\bplayable\\b"))).toBe(true);
    expect(when("bridgewatch.copyFailure").every((w) => w.includes("\\bcopyable\\b"))).toBe(true);
    expect(manifest.contributes.menus.commandPalette.filter((m) => ["bridgewatch.retryJob", "bridgewatch.playJob", "bridgewatch.copyFailure"].includes(m.command)).map((m) => m.when)).toEqual(["false", "false", "false"]);
  });

  it("sends nothing when the confirm is cancelled", async () => {
    await begin({ retry: { stdout: ["retried job 7\n"] } });
    fake.state.answers.push(undefined);
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.messages).toEqual([{ severity: "warning", text: "Retry job test:unit in child pipeline of trigger:web on main-push?", actions: ["Retry"], modal: true }]);
    expect(call("retry")).toBeUndefined();
  });

  it("runs exactly one retry with --yes and the run's config, spins meanwhile, ignores a second click, and says it went", async () => {
    await begin({ retry: { stdout: ["retried job 7: https://gitlab.example/p/-/jobs/70\n"], delayMs: 300 } }, true, "/home/u/bw.toml");
    fake.state.answers.push("Retry");
    const sent = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    await until(() => jobNamed("test:unit").icon.id === "sync~spin", 5000, "the spinner");
    // In flight: a second click asks nothing and sends nothing.
    await fake.state.commands.get("bridgewatch.retryJob")!({ ...jobNamed("test:unit"), job: { ...jobNamed("test:unit").job!, retry: true } });
    await sent;
    expect(rig.calls().filter((c) => c.includes("retry"))).toEqual([["--config", "/home/u/bw.toml", "retry", RETRY_URL, "--yes"]]);
    expect(fake.state.messages.map((m) => [m.severity, m.text])).toEqual([
      ["warning", "Retry job test:unit in child pipeline of trigger:web on main-push?"],
      ["info", "Bridgewatch: retried job 7: https://gitlab.example/p/-/jobs/70."],
    ]);
    expect(jobNamed("test:unit").icon.id).toBe("error");
    // The watch was not restarted.
    expect(rig.calls().filter((c) => c.includes("watch"))).toHaveLength(1);
  });

  it("starts a manual job with Play, and words a quiet success itself", async () => {
    await begin({ play: { stdout: [] } });
    fake.state.answers.push("Play");
    await fake.state.commands.get("bridgewatch.playJob")!(jobNamed("deploy"));
    expect(call("play")).toEqual(["play", PLAY_URL, "--yes"]);
    expect(fake.state.messages.map((m) => m.text)).toEqual(["Start manual job deploy in child pipeline of trigger:web on main-push?", "Bridgewatch: started deploy."]);
    fake.state.answers.push("Retry");
    rig.set({ watch: { hang: true }, retry: { stdout: [] } });
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.messages.at(-1)?.text).toBe("Bridgewatch: retried test:unit.");
  });

  it("explains an account without actions, with the setup guide", async () => {
    await begin({ retry: { exit: 78, stderr: 'error: account "gitlab": running jobs is switched off for this account: set actions = true under its [accounts.<name>] table (Settings, Accounts) to allow retry and play\n' } });
    fake.state.answers.push("Retry", "Setup Guide");
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.messages[1]).toEqual({
      severity: "warning",
      text: "Bridgewatch: the account of main-push does not allow retry, play or cancel. Set actions = true on it to allow them.",
      actions: ["Setup Guide"],
    });
    expect(fake.state.opened).toEqual([ACTIONS_URL]);
  });

  it("reports any other refusal through the usual problems, without touching the status bar", async () => {
    await begin({ retry: { runs: [{ exit: 70, stderr: "error: this token cannot run jobs: it needs the api scope\n" }, { exit: 78, stderr: "error: config.toml: expected a table\n" }] } });
    const bar = fake.state.statusBar!.text;
    fake.state.answers.push("Retry", undefined, "Retry", undefined);
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.messages.filter((m) => !m.modal).map((m) => [m.severity, m.text])).toEqual([
      ["error", "Bridgewatch: error: this token cannot run jobs: it needs the api scope"],
      ["error", "Bridgewatch could not load its configuration. error: config.toml: expected a table"],
    ]);
    expect(fake.state.statusBar!.text).toBe(bar);
  });

  it("reports a CLI that is missing or cannot be started, and says nothing once deactivated", async () => {
    await begin({});
    fake.state.answers.push("Retry");
    fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch");
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    expect(jobNamed("test:unit").icon.id).toBe("error");
    await deactivate();
    fake.reset();
    let code = "EMFILE";
    let spawned = 0;
    let delay = 5;
    const broken: Spawner = (file, args) => {
      if (args.includes("retry")) {
        spawned += 1;
        const child = new EventEmitter() as ChildProcess;
        setTimeout(() => child.emit("error", Object.assign(new Error(`spawn ${code}`), { code })), delay);
        return child;
      }
      return rig.spawner(file, args);
    };
    await start({ watch: { stdout: [`${actionable(true)}\n`], hang: true } }, { spawner: broken });
    await until(() => roots().length === 1, 5000, "the view");
    fake.state.answers.push("Retry", "Retry");
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.statusBar!.text).toBe("$(debug-disconnect) bridgewatch");
    expect(fake.state.statusBar!.tooltip).toContain("spawn EMFILE");
    code = "ENOENT";
    await fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit"));
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    // A start that fails only after the extension has gone: nothing is said.
    const before = fake.state.messages.length;
    delay = 150;
    fake.state.answers.push("Retry");
    const late = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    await until(() => spawned === 3, 5000, "the third start");
    await deactivate();
    await late;
    expect(fake.state.messages).toHaveLength(before + 1);
  });

  it("sends nothing when deactivated while the confirm was open, and says nothing when deactivated mid-send", async () => {
    await begin({ retry: { stdout: ["retried job 7\n"], delayMs: 200 } });
    let answer: (v: string | undefined) => void = () => undefined;
    fake.state.answers.push(new Promise((r) => (answer = r)));
    const pending = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    await deactivate();
    answer("Retry");
    await pending;
    expect(call("retry")).toBeUndefined();
    fake.reset();
    await begin({ retry: { stdout: ["retried job 7\n"], delayMs: 300, hang: true } });
    fake.state.answers.push("Retry");
    const sent = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    await until(() => call("retry") !== undefined, 5000, "the retry");
    await deactivate();
    await sent;
    expect(fake.state.messages).toHaveLength(1);
  });

  it("does not send twice when two confirms were open at once", async () => {
    await begin({ retry: { stdout: ["retried job 7\n"], delayMs: 200 } });
    let first: (v: string | undefined) => void = () => undefined;
    fake.state.answers.push(new Promise((r) => (first = r)), "Retry");
    const a = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    const b = fake.state.commands.get("bridgewatch.retryJob")!(jobNamed("test:unit")) as Promise<void>;
    await until(() => call("retry") !== undefined, 5000, "the first retry");
    first("Retry");
    await Promise.all([a, b]);
    expect(rig.calls().filter((c) => c.includes("retry"))).toHaveLength(1);
  });

  it("copies a failure as the tray's Markdown and says so", async () => {
    await begin({});
    await fake.state.commands.get("bridgewatch.copyFailure")!(jobNamed("test:unit"));
    expect(fake.state.clipboard).toBe("`test:unit` failed in p, child pipeline of trigger:web.\n\n```\nsrc/a.test.ts:12: expected 1 to be 2\n```\n\nhttps://gitlab.example/p/-/jobs/7\n");
    expect(fake.state.messages).toEqual([{ severity: "info", text: "Copied the failure of test:unit as Markdown.", actions: [] }]);
  });
});

describe("Cancel and Retry Failed Jobs", () => {
  const PIPE = "https://gitlab.example/p/-/pipelines";
  const all = (ns: Node[]): Node[] => ns.flatMap((n) => [n, ...all(n.children)]);
  const named = (label: string): Node => all(roots()).find((n) => n.label === label || n.label.startsWith(`${label} `)) as Node;
  /** One watch whose newest pipeline runs, with a running job and a failed child pipeline. */
  function running(over: Record<string, unknown> = {}): string {
    return JSON.stringify({
      icon_state: "running",
      watches: [
        {
          id: "main-push",
          role: "primary",
          icon_state: "running",
          actions: true,
          rows: [
            row({
              id: 3,
              iid: 3,
              live: true,
              status: "running",
              state: "running",
              web_url: `${PIPE}/3`,
              parent_jobs: [job({ id: 7, name: "test:unit", class: "live", status: "running", web_url: "https://gitlab.example/p/-/jobs/7" })],
              bridges: [{ name: "trigger:web", status: "failed", verdict: "failed", verdict_jobs: [], child_id: 8, child_url: `${PIPE}/8`, web_url: null, jobs: [], bridges: [] }],
            }),
          ],
          error: null,
          jobs: "all",
          ...over,
        },
      ],
      errors: [],
      last_poll: "x",
    });
  }
  const begin = async (scenario: Record<string, unknown>, over: Record<string, unknown> = {}) => {
    await start({ watch: { stdout: [`${running(over)}\n`], hang: true }, ...scenario });
    await until(() => roots().length === 1, 5000, "the view");
  };
  const run = (id: string, node?: Node) => fake.state.commands.get(id)!(node) as Promise<void>;

  it("cancels a running job through the confirm, and the menus key on the words", async () => {
    await begin({ cancel: { stdout: ["canceled job 7: https://gitlab.example/p/-/jobs/7\n"] } });
    expect([named("test:unit").contextValue, named("#3").contextValue, named("trigger:web").contextValue]).toEqual(["job link log cancellable", "pipeline link stoppable", "bridge link rerunnable"]);
    fake.state.answers.push(undefined, "Cancel Job");
    await run("bridgewatch.cancelJob", named("test:unit"));
    expect(call("cancel")).toBeUndefined();
    await run("bridgewatch.cancelJob", named("test:unit"));
    expect(call("cancel")).toEqual(["cancel", "https://gitlab.example/p/-/jobs/7", "--yes"]);
    expect(fake.state.messages.map((m) => [m.text, m.actions, m.modal])).toEqual([
      ["Cancel job test:unit in pipeline #3 on main-push?", ["Cancel Job"], true],
      ["Cancel job test:unit in pipeline #3 on main-push?", ["Cancel Job"], true],
      ["Bridgewatch: canceled job 7: https://gitlab.example/p/-/jobs/7.", [], undefined],
    ]);
    const manifest = JSON.parse(fixtureManifest()) as { contributes: { menus: Record<string, { command: string; when: string }[]> } };
    const when = (cmd: string) => manifest.contributes.menus["view/item/context"].filter((m) => m.command === cmd).map((m) => m.when);
    for (const [cmd, word] of [["bridgewatch.cancelJob", "cancellable"], ["bridgewatch.cancelPipeline", "stoppable"], ["bridgewatch.retryFailedJobs", "rerunnable"]]) {
      expect(when(cmd).length, cmd).toBe(2);
      expect(when(cmd).every((w) => w.includes(`\\b${word}\\b`)), cmd).toBe(true);
    }
    const hidden = ["bridgewatch.cancelJob", "bridgewatch.cancelPipeline", "bridgewatch.retryFailedJobs"];
    expect(manifest.contributes.menus.commandPalette.filter((m) => hidden.includes(m.command)).map((m) => m.when)).toEqual(["false", "false", "false"]);
  });

  it("sends nothing when a snapshot that came while asking no longer offers the write", async () => {
    await begin({ cancel: { stdout: [] } });
    let answer: (a: string) => void = () => undefined;
    let answerPipe: (a: string) => void = () => undefined;
    fake.state.answers.push(new Promise<string>((r) => (answer = r)), new Promise<string>((r) => (answerPipe = r)));
    const jobSent = run("bridgewatch.cancelJob", named("test:unit"));
    const pipeSent = run("bridgewatch.cancelPipeline", named("#3"));
    // Both settle while their questions are open: the job finished, the pipeline stopped running.
    const done = JSON.parse(running()) as { watches: { rows: Record<string, unknown>[] }[] };
    done.watches[0].rows[0] = { ...done.watches[0].rows[0], live: false, status: "success", state: "deployed", parent_jobs: [job({ id: 7, name: "test:unit", web_url: "https://gitlab.example/p/-/jobs/7" })] };
    rig.set({ watch: { stdout: [`${JSON.stringify(done)}\n`], hang: true }, cancel: { stdout: [] } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => !named("#3").contextValue.includes("stoppable"), 5000, "the settled snapshot");
    answer("Cancel Job");
    answerPipe("Cancel Pipeline");
    await Promise.all([jobSent, pipeSent]);
    expect(call("cancel")).toBeUndefined();
    expect(fake.state.messages.filter((m) => !m.modal).map((m) => m.text)).toEqual([
      "Bridgewatch: nothing was sent: test:unit changed while you were asked. Look again, and try once more if it still applies.",
      "Bridgewatch: nothing was sent: pipeline #3 changed while you were asked. Look again, and try once more if it still applies.",
    ]);
  });

  it("says on GitHub that a job's cancel stops its whole run", async () => {
    await begin({}, { provider: "github" });
    fake.state.answers.push(undefined);
    await run("bridgewatch.cancelJob", named("test:unit"));
    expect(fake.state.messages[0].text).toBe("Cancel the whole workflow run #3 on main-push? GitHub cancels workflow runs, not jobs, so every job in it stops, not only test:unit.");
  });

  it("holds a GitHub job's cancel while its run's cancel is in flight, both being the run's", async () => {
    const RUN = "https://github.com/o/r/actions/runs/3";
    const gh = { provider: "github", rows: [row({ id: 3, iid: 3, live: true, status: "running", state: "running", web_url: RUN, parent_jobs: [
      job({ id: 7, name: "test:unit", class: "live", status: "running", web_url: `${RUN}/job/7` }),
      job({ id: 9, name: "lint", class: "live", status: "running", web_url: `${RUN}/job/9` }),
    ] })] };
    await begin({ cancel: { stdout: [], delayMs: 200 } }, gh);
    const unit = named("test:unit");
    fake.state.answers.push("Cancel Pipeline");
    const sent = run("bridgewatch.cancelPipeline", named("#3"));
    await until(() => named("#3").icon.id === "sync~spin", 5000, "the spinner");
    // The run is in flight: neither job offers Cancel, and a click from before asks nothing.
    expect([named("test:unit").job?.cancel, named("lint").job?.cancel, named("lint").job?.retry]).toEqual([false, false, false]);
    await run("bridgewatch.cancelJob", unit);
    await sent;
    expect(rig.calls().filter((c) => c[0] === "cancel")).toEqual([["cancel", RUN, "--yes"]]);
    expect(fake.state.messages.filter((m) => m.modal)).toHaveLength(1);
  });

  it("cancels the pipeline, saying what it started can go with it, and words a quiet success itself", async () => {
    await begin({ cancel: { stdout: [], delayMs: 200 } }, {}, );
    fake.state.answers.push("Cancel Pipeline");
    const sent = run("bridgewatch.cancelPipeline", named("#3"));
    await until(() => named("#3").icon.id === "sync~spin", 5000, "the spinner");
    // In flight: a second click asks nothing.
    await run("bridgewatch.cancelPipeline", { ...named("#3"), pipeline: { url: `${PIPE}/3`, label: "pipeline #3", watch: "main-push", provider: "gitlab", children: true, cancel: true, retry: false } });
    await sent;
    expect(rig.calls().filter((c) => c[0] === "cancel")).toEqual([["cancel", `${PIPE}/3`, "--yes"]]);
    expect(fake.state.messages.map((m) => m.text)).toEqual([
      "Cancel pipeline #3 on main-push? Pipelines it started can be canceled with it, also ones not shown here.",
      "Bridgewatch: canceled pipeline #3.",
    ]);
    // Nothing offered, nothing sent: a node without the write, or none at all.
    await run("bridgewatch.retryFailedJobs", named("#3"));
    await run("bridgewatch.cancelPipeline");
    await run("bridgewatch.retryFailedJobs", named("test:unit"));
    expect(fake.state.messages).toHaveLength(2);
  });

  it("retries the failed jobs of a child pipeline with --failed, and explains an account without actions", async () => {
    await begin({ retry: { runs: [{ stdout: ["retrying the failed and canceled jobs of pipeline 8\n"] }, { stderr: "error: account \"gl\": running jobs is switched off for this account\n", exit: 78 }] } });
    fake.state.answers.push("Retry Failed Jobs");
    await run("bridgewatch.retryFailedJobs", named("trigger:web"));
    expect(call("retry")).toEqual(["retry", `${PIPE}/8`, "--failed", "--yes"]);
    expect(fake.state.messages.map((m) => m.text)).toEqual(["Retry the failed and canceled jobs of child pipeline #8 of trigger:web on main-push?", "Bridgewatch: retrying the failed and canceled jobs of pipeline 8."]);
    expect(fake.state.output).toContainEqual({ level: "info", text: `retry: ${PIPE}/8 --failed` });
    fake.state.answers.push("Retry Failed Jobs");
    await run("bridgewatch.retryFailedJobs", named("trigger:web"));
    await until(() => fake.state.messages.length === 4, 5000, "the refusal");
    expect(fake.state.messages[3].text).toBe("Bridgewatch: the account of main-push does not allow retry, play or cancel. Set actions = true on it to allow them.");
  });

  it("runs every write and every log read as the watch's account, which a host alone does not name", async () => {
    const log = { stdout: [JSON.stringify({ lines: ["boom"], truncated: false })] };
    await begin({ cancel: { stdout: [] }, retry: { stdout: [] }, log }, { account: "work" });
    for (const [id, label, yes] of [["cancelJob", "test:unit", "Cancel Job"], ["cancelPipeline", "#3", "Cancel Pipeline"], ["retryFailedJobs", "trigger:web", "Retry Failed Jobs"]]) {
      // The answer to the question, then to the message that says it was done.
      fake.state.answers.push(yes, undefined);
      await run(`bridgewatch.${id}`, named(label));
    }
    await run("bridgewatch.openLog", named("test:unit"));
    const JOB = "https://gitlab.example/p/-/jobs/7";
    expect(rig.calls().filter((c) => c[0] !== "watch")).toEqual([
      ["cancel", JOB, "--account", "work", "--yes"],
      ["cancel", `${PIPE}/3`, "--account", "work", "--yes"],
      ["retry", `${PIPE}/8`, "--failed", "--account", "work", "--yes"],
      ["log", JOB, "--account", "work", "--json", "--lines", "2000", "--styles"],
    ]);
  });

  it("offers Cancel or Retry Failed Jobs of the newest pipeline in Pipeline Actions", async () => {
    await begin({ cancel: { stdout: ["canceled pipeline 3\n"] } });
    fake.state.quickPickAnswers.push("$(debug-stop) Cancel Pipeline #3");
    fake.state.answers.push("Cancel Pipeline");
    await fake.state.commands.get("bridgewatch.pipelineActions")!();
    expect(fake.state.quickPicks[0].items.slice(0, 2)).toEqual(["$(debug-stop) Cancel Pipeline #3", "$(link-external) Open Pipeline #3 in Browser"]);
    expect(call("cancel")).toEqual(["cancel", `${PIPE}/3`, "--yes"]);
    await deactivate();
    fake.reset();
    const failed = { live: false, status: "failed", state: "failed", failures: ["test:unit"], parent_jobs: [], bridges: [] };
    const s = JSON.parse(running()) as { watches: { rows: Record<string, unknown>[] }[] };
    s.watches[0].rows[0] = { ...s.watches[0].rows[0], ...failed };
    await start({ watch: { stdout: [`${JSON.stringify(s)}\n`], hang: true }, retry: { stdout: [] } });
    await until(() => roots().length === 1, 5000, "the view");
    fake.state.quickPickAnswers.push("$(debug-restart) Retry Failed Jobs of Pipeline #3");
    fake.state.answers.push("Retry Failed Jobs");
    await fake.state.commands.get("bridgewatch.pipelineActions")!();
    expect(call("retry")).toEqual(["retry", `${PIPE}/3`, "--failed", "--yes"]);
    expect(fake.state.messages.at(-1)!.text).toBe("Bridgewatch: retrying the failed and canceled jobs of pipeline #3.");
  });
});

describe("Pipeline Actions from the status bar", () => {
  const labels = () => fake.state.quickPicks.at(-1)!.items;
  const pick = async (label: string | undefined) => {
    fake.state.quickPickAnswers.push(label);
    await fake.state.commands.get("bridgewatch.pipelineActions")!();
  };

  it("reads the picked failure's log with the config of the snapshot it was picked from", async () => {
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true }, log: { stdout: [JSON.stringify({ lines: ["boom"], truncated: false })] } });
    await until(() => roots().length === 1, 5000, "the view");
    let answer: (a: string) => void = () => undefined;
    fake.state.quickPickAnswers.push(new Promise<string>((r) => (answer = r)));
    const picked = fake.state.commands.get("bridgewatch.pipelineActions")!() as Promise<void>;
    // A new run, with another config, reports while the pick is open: its snapshot, told
    // apart by its watch, is in the view before the pick resolves.
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    const other = failedSnapshot() as { watches: Record<string, unknown>[] };
    other.watches[0] = { ...other.watches[0], id: "b-push" };
    rig.set({ watch: { stdout: [`${JSON.stringify(other)}\n`], hang: true }, log: { stdout: [JSON.stringify({ lines: ["boom"], truncated: false })] } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => roots().length === 1 && roots()[0].id === "watch:b-push", 5000, "snapshot B in the view");
    answer("$(output) Open Log of test:unit");
    await picked;
    expect(rig.calls().find((c) => c.includes("log"))?.slice(0, 2)).toEqual(["--config", "/home/u/a.toml"]);
  });

  it("offers the failure's log first on a failed newest pipeline, and each item does what it says", async () => {
    await start({
      watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true },
      log: { stdout: [JSON.stringify({ lines: ["boom"], truncated: false })] },
    });
    await until(() => roots().length === 1, 5000, "the view");
    await pick("$(output) Open Log of test:unit");
    expect(labels()).toEqual([
      "$(output) Open Log of test:unit",
      "$(link-external) Open Pipeline #3 in Browser",
      "$(watch) Wait for This Commit",
      "$(list-tree) Show Watches",
      "$(refresh) Restart the Watch",
    ]);
    expect(fake.state.quickPicks[0].placeHolder).toBe("main-push: failed");
    await until(() => fake.state.shown.length === 1, 5000, "the log");
    expect(call("log")).toEqual(["log", "https://gitlab.example/p/-/jobs/7", "--json", "--lines", "2000", "--styles"]);
    await pick("$(link-external) Open Pipeline #3 in Browser");
    expect(fake.state.opened).toEqual(["https://gitlab.example/p/-/pipelines/10"]);
    await pick("$(list-tree) Show Watches");
    expect(fake.state.executed.map((e) => e.id)).toContain("bridgewatch.watches.focus");
    await pick("$(watch) Wait for This Commit");
    expect(fake.state.messages.at(-1)?.text).toBe("Open a folder with a git repository to wait for its commit.");
    await pick("$(refresh) Restart the Watch");
    await until(() => rig.spawned.filter((x) => x.args.includes("watch")).length === 2, 5000, "the restart");
    await pick(undefined);
  });

  it("offers Retry of the failure where the account allows it, through the confirm", async () => {
    const snap = failedSnapshot() as { watches: Record<string, unknown>[] };
    await start({ watch: { stdout: [`${JSON.stringify({ ...snap, watches: [{ ...snap.watches[0], actions: true }] })}\n`], hang: true }, retry: { stdout: ["retried job 7\n"] } });
    await until(() => roots().length === 1, 5000, "the view");
    fake.state.answers.push("Retry");
    await pick("$(debug-restart) Retry test:unit");
    expect(labels().slice(0, 2)).toEqual(["$(output) Open Log of test:unit", "$(debug-restart) Retry test:unit"]);
    expect(call("retry")).toEqual(["retry", "https://gitlab.example/p/-/jobs/7", "--yes"]);
  });

  it("offers no log on a deployed pipeline, nor Wait in an untrusted workspace", async () => {
    fake.state.trusted = false;
    await start({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    await until(() => roots().length === 3, 5000, "the view");
    const ok = JSON.parse(DWF_LINE) as { watches: { rows: { state: string }[] }[] };
    expect(ok.watches[0].rows[0].state).toBe("deployed_with_failure");
    await pick(undefined);
    // Deployed with a failure is still a failure worth reading.
    expect(labels()[0]).toBe("$(output) Open Log of verify:android");
    expect(labels()).not.toContain("$(watch) Wait for This Commit");
    await deactivate();
    fake.reset();
    await start({ watch: { stdout: [`${JSON.stringify({ icon_state: "deployed", watches: [{ id: "w", role: "primary", icon_state: "deployed", rows: [row({ web_url: null, iid: null })], error: null }], errors: [], last_poll: "x" })}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    await pick(undefined);
    expect(labels()).toEqual(["$(watch) Wait for This Commit", "$(list-tree) Show Watches", "$(refresh) Restart the Watch"]);
  });

  it("asks which watch first when there are several primaries, and uses any watch when none is primary", async () => {
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot([{ id: "other", role: "primary", icon_state: null, rows: [], error: null }]))}\n`], hang: true } });
    await until(() => roots().length === 2, 5000, "the view");
    await pick(undefined);
    expect(fake.state.quickPicks).toEqual([{ items: ["main-push", "other"], placeHolder: "Pipeline actions for which watch?" }]);
    fake.state.quickPickAnswers.push("other", undefined);
    await fake.state.commands.get("bridgewatch.pipelineActions")!();
    expect(fake.state.quickPicks.at(-1)).toEqual({ items: ["$(watch) Wait for This Commit", "$(list-tree) Show Watches", "$(refresh) Restart the Watch"], placeHolder: "other: no verdict" });
    await deactivate();
    fake.reset();
    await start({ watch: { stdout: [`${JSON.stringify({ icon_state: "unknown", watches: [{ id: "s", role: "secondary", icon_state: null, rows: [row({ state: "running" })], error: null }], errors: [], last_poll: "x" })}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    await pick(undefined);
    expect(fake.state.quickPicks[0].placeHolder).toBe("s: running");
  });

  it("before any snapshot offers only what needs none", async () => {
    await start({ watch: { hang: true } });
    await pick(undefined);
    expect(fake.state.quickPicks[0]).toEqual({ items: ["$(watch) Wait for This Commit", "$(list-tree) Show Watches", "$(refresh) Restart the Watch"], placeHolder: "Bridgewatch" });
  });

  it("with statusBarClick = view the click shows the watches, and a change takes effect at once", async () => {
    fake.state.config.set("bridgewatch.statusBarClick", "view");
    await start({ watch: { stdout: [`${DWF_LINE}\n`], hang: true } });
    const bar = fake.state.statusBar!;
    expect(bar.command).toBe("bridgewatch.showWatches");
    await until(() => bar.text.includes("main-push"), 5000, "the status bar");
    expect(bar.tooltip.endsWith("\n\nClick to show the watches.")).toBe(true);
    fake.state.config.set("bridgewatch.statusBarClick", "actions");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.statusBarClick" });
    expect(bar.command).toBe("bridgewatch.pipelineActions");
    expect(bar.tooltip.endsWith("\n\nClick for pipeline actions.")).toBe(true);
    // While a problem shows, the setting changes the click but not the problem's tooltip.
    rig.set({ watch: { exit: 78, stderr: "error: no config\n" } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => bar.text.includes("check config"), 5000, "the problem");
    fake.state.config.set("bridgewatch.statusBarClick", "view");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.statusBarClick" });
    expect([bar.command, bar.tooltip.includes("Click")]).toEqual(["bridgewatch.showWatches", false]);
  });
});

describe("the checked-out commit", () => {
  const NEW = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  const OLD = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
  const twoRows = (newest = "running", older = "failed") =>
    JSON.stringify({
      icon_state: newest,
      watches: [{ id: "main-push", role: "primary", icon_state: newest, rows: [row({ id: 2, state: newest, sha: NEW, sha7: "aaaaaaa" }), row({ id: 1, state: older, sha: OLD, sha7: "bbbbbbb" })], error: null }],
      errors: [],
      last_poll: "x",
    });
  const marked = () => roots()[0].children.filter((n) => n.description.startsWith("your commit")).map((n) => [n.label, n.description]);

  it("marks the row of HEAD, and moves the mark when HEAD moves, with no new snapshot", async () => {
    const r = repo("/work/app", OLD.toUpperCase());
    fake.state.gitRepos = [r];
    await start({ watch: { stdout: [`${twoRows()}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    expect(marked()).toEqual([["#3 bbbbbbb", "your commit · 2h ago · push"]]);
    const bar = fake.state.statusBar!;
    expect(bar.text).toBe("$(sync~spin) main-push: running · $(git-commit) bbbbbbb: failed");
    expect(bar.tooltip.split("\n")[0]).toBe("your commit bbbbbbb: failed (main-push)");
    r.state.HEAD = { commit: NEW };
    r.changed.fire();
    expect(marked()).toEqual([["#3 aaaaaaa", "your commit · 2h ago · push"]]);
    expect(bar.text).toBe("$(sync~spin) main-push: running");
    // A change that leaves HEAD where it was redraws nothing; a HEAD that is no commit marks nothing.
    const drawn = roots();
    r.changed.fire();
    expect(roots()).toBe(drawn);
    r.state.HEAD = undefined;
    r.changed.fire();
    expect(marked()).toEqual([]);
    expect(rig.calls()).toEqual([["watch", "--json"]]);
  });

  it("follows a repository opened later until it is closed, and names folders when there are several", async () => {
    fake.state.folders = [
      { uri: Uri.file("/work/app"), name: "app", index: 0 },
      { uri: Uri.file("/work/api"), name: "api", index: 1 },
    ];
    await start({ watch: { stdout: [`${twoRows()}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    expect(marked()).toEqual([]);
    const inside = repo("/work/api/svc", OLD);
    fake.state.gitRepos = [inside];
    fake.state.gitOpened.fire(inside);
    // Opened twice (the git extension can report it again): followed once.
    fake.state.gitOpened.fire(inside);
    expect(marked()).toEqual([["#3 bbbbbbb", "your commit in api · 2h ago · push"]]);
    const outside = repo("/elsewhere/tool", NEW);
    fake.state.gitRepos = [inside, outside];
    fake.state.gitOpened.fire(outside);
    expect(marked()).toEqual([
      ["#3 aaaaaaa", "your commit in tool · 2h ago · push"],
      ["#3 bbbbbbb", "your commit in api · 2h ago · push"],
    ]);
    fake.state.gitRepos = [outside];
    fake.state.gitClosed.fire(inside);
    expect(marked()).toEqual([["#3 aaaaaaa", "your commit in tool · 2h ago · push"]]);
    // A closed repository's changes are no longer heard.
    inside.state.HEAD = { commit: NEW };
    inside.changed.fire();
    expect(marked()).toHaveLength(1);
  });

  it("reads no git in an untrusted workspace until it is trusted", async () => {
    fake.state.trusted = false;
    fake.state.gitRepos = [repo("/work/app", OLD)];
    await start({ watch: { stdout: [`${twoRows()}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    expect([marked(), fake.state.gitApiCalls]).toEqual([[], 0]);
    fake.state.trusted = true;
    fake.state.trustGranted.fire();
    await until(() => marked().length === 1, 5000, "the mark");
  });

  it("waits for the git extension to activate, and does without one that is missing or fails", async () => {
    let open: () => void = () => undefined;
    fake.state.gitActive = false;
    fake.state.gitActivation = new Promise((r) => (open = r));
    fake.state.gitRepos = [repo("/work/app", OLD)];
    // HEAD is known before any snapshot: nothing to draw yet, and the snapshot then carries it.
    await start({ watch: { stdout: [`${twoRows()}\n`], delayMs: 200, hang: true } });
    open();
    await until(() => roots().length === 1, 5000, "the view");
    expect(marked()).toHaveLength(1);
    await deactivate();
    fake.reset();
    fake.state.gitActive = false;
    fake.state.gitActivation = new Promise((r) => (open = r));
    await start({ watch: { hang: true } });
    await deactivate();
    open();
    await new Promise((r) => setTimeout(r, 20));
    expect(fake.state.gitApiCalls).toBe(1);
    fake.reset();
    fake.state.gitThrows = true;
    await start({ watch: { hang: true } });
    expect(fake.state.output).toContainEqual({ level: "warn", text: "the git extension did not answer: git is still opening the repository" });
    await deactivate();
    fake.reset();
    fake.state.gitExtension = false;
    await start({ watch: { hang: true } });
    expect(fake.state.gitApiCalls).toBe(0);
  });
});

describe("Open Log and Open in Browser", () => {
  const node = (over: Partial<Node>): Node => ({
    id: "n",
    label: "lint",
    description: "",
    tooltip: "",
    icon: { id: "error", color: null },
    children: [],
    expanded: false,
    url: null,
    account: null,
    jobUrl: null,
    job: null,
    pipeline: null,
    contextValue: "job",
    ...over,
  });

  it("says a job that never ran has no log, and runs nothing", async () => {
    await start({ watch: { hang: true } });
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/5", job: { name: "deploy", ran: false, watch: "w", where: "pipeline #1", provider: "gitlab", retry: false, play: false, cancel: false, markdown: null } }));
    expect(fake.state.messages).toEqual([{ severity: "info", text: "deploy has not run, so it has no log yet.", actions: [] }]);
    expect(call("log")).toBeUndefined();
  });

  it("opens a GitHub step's job log, named after the job, at the step's section", async () => {
    const J = "https://github.com/o/r/actions/runs/5/job/1";
    const lines = { lines: ["setup", "run", "boom"], truncated: false, sections: [{ name: "Set up job", start: 0, end: 0 }, { name: "Run cargo test", start: 1, end: 2 }] };
    await start({ watch: { hang: true }, log: { stdout: [JSON.stringify(lines)] } });
    await fake.state.commands.get("bridgewatch.openLog")!(node({ label: "cargo test", jobUrl: J, url: J, step: { job: "test", name: "cargo test" } }));
    const doc = fake.state.shown[0];
    expect(doc.content.split("\n")[0]).toBe(`# test: ${J}`);
    expect(fake.editor(doc.uri)!.reveals.at(-1)).toEqual(new Range(3, 0, 3, 0));
    expect(call("log")).toEqual(["log", J, "--json", "--lines", "2000", "--styles"]);
  });

  it("reads a log once for opens that come while its first read is on its way, and reveals a step asked for meanwhile", async () => {
    const J = "https://github.com/o/r/actions/runs/5/job/1";
    const lines = { lines: ["setup", "run", "boom"], truncated: false, sections: [{ name: "Set up job", start: 0, end: 0 }, { name: "Run cargo test", start: 1, end: 2 }] };
    await start({ watch: { hang: true }, log: { runs: [{ stdout: [JSON.stringify(lines)], delayMs: 200 }, { stderr: "error: GitHub refused: 502\n", exit: 70, delayMs: 200 }] } });
    const open = fake.state.commands.get("bridgewatch.openLog")!;
    const first = open(node({ label: "test", jobUrl: J, url: J }));
    await until(() => call("log") !== undefined, 5000, "the first read");
    const again = open(node({ label: "test", jobUrl: J, url: J }));
    const step = open(node({ label: "cargo test", jobUrl: J, url: J, step: { job: "test", name: "cargo test" } }));
    await Promise.all([first, again, step]);
    expect(rig.calls().filter((c) => c[0] === "log")).toHaveLength(1);
    expect(fake.state.shown).toHaveLength(1);
    expect(fake.editor(fake.state.shown[0].uri)!.reveals.at(-1)).toEqual(new Range(3, 0, 3, 0));
    // A first read that fails opens nothing, for the open that waited on it either.
    const K = "https://github.com/o/r/actions/runs/5/job/2";
    const failing = open(node({ label: "lint", jobUrl: K, url: K }));
    await until(() => rig.calls().filter((c) => c[0] === "log").length === 2, 5000, "the second log's read");
    await Promise.all([failing, open(node({ label: "x", jobUrl: K, url: K, step: { job: "lint", name: "x" } }))]);
    expect([rig.calls().filter((c) => c[0] === "log").length, fake.state.shown.length]).toEqual([2, 1]);
  });

  it("shares a log's first read only with an open under the same config", async () => {
    const J = "https://gitlab.example/p/-/jobs/1";
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    const snap = `${JSON.stringify(failedSnapshot())}\n`;
    await start({ watch: { stdout: [snap], hang: true }, log: { runs: [{ stdout: [JSON.stringify({ lines: ["a"], truncated: false })], delayMs: 300 }, { stdout: [JSON.stringify({ lines: ["b"], truncated: false })] }] } });
    await until(() => roots().length === 1, 5000, "the view");
    const open = fake.state.commands.get("bridgewatch.openLog")!;
    const first = open(node({ jobUrl: J }));
    await until(() => rig.calls().some((c) => c.includes("log")), 5000, "the first read");
    // The view is now reported by a run with another config.
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    const other = failedSnapshot() as { watches: Record<string, unknown>[] };
    other.watches[0] = { ...other.watches[0], id: "b-push" };
    rig.set({ watch: { stdout: [`${JSON.stringify(other)}\n`], hang: true }, log: { stdout: [JSON.stringify({ lines: ["b"], truncated: false })] } });
    await fake.state.commands.get("bridgewatch.restart")!();
    await until(() => roots().length === 1 && roots()[0].id === "watch:b-push", 5000, "the new run's view");
    await Promise.all([first, open(node({ jobUrl: J }))]);
    const logs = rig.calls().filter((c) => c.includes("log"));
    expect(logs.map((c) => c.slice(0, 2))).toEqual([["--config", "/home/u/a.toml"], ["--config", "/home/u/b.toml"]]);
  });

  it("opens only web pages", async () => {
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n`], hang: true } });
    await until(() => roots().length === 1, 5000, "the view");
    const open = fake.state.commands.get("bridgewatch.openInBrowser")!;
    await open(node({ url: "https://gitlab.example/p" }));
    await open(node({ url: "file:///etc/passwd" }));
    await open(node({ url: null }));
    await open(undefined);
    expect(fake.state.opened).toEqual(["https://gitlab.example/p"]);
    const log = fake.state.commands.get("bridgewatch.openLog")!;
    await log(node({ jobUrl: "command:workbench.action.terminal.new" }));
    await log(undefined);
    expect(rig.calls()).toEqual([["watch", "--json"]]);
  });

  /** Two accounts: `work`, whose watch failed, and `lan`, whose watch has nothing to show. */
  const ORIGINS = { work: ["https://gitlab.example"], lan: ["not an origin", "http://git.lan:8080"] };
  const twoAccounts = (): Record<string, unknown> => {
    const s = failedSnapshot([{ id: "lan-push", role: "primary", account: "lan", icon_state: null, rows: [], error: null }]);
    (s.watches as Record<string, unknown>[])[0].account = "work";
    return { ...s, origins: ORIGINS };
  };
  const refused = (...hosts: string[]) => hosts.map((h) => `Bridgewatch: not opened: ${h} is not the host of its watch's account.`);

  it("opens a row's link only on the origin of its own watch's account", async () => {
    await start({ watch: { stdout: [`${JSON.stringify(twoAccounts())}\n`], hang: true }, log: { stdout: ['{"lines": [], "truncated": false}'] } });
    await until(() => roots().length === 2, 5000, "the view");
    const open = fake.state.commands.get("bridgewatch.openInBrowser")!;
    await open(node({ url: "https://gitlab.example/p/-/pipelines/42", account: "work" }));
    await open(node({ url: "http://git.lan:8080/p", account: "lan" }));
    expect(fake.state.opened).toEqual(["https://gitlab.example/p/-/pipelines/42", "http://git.lan:8080/p"]);
    for (const url of ["https://example.net/p", "https://gitlab.example.example.net/p", "http://gitlab.example/p", "https://gitlab.example:8443/p", "https://me@gitlab.example/p", "https://:x@gitlab.example/p", "https://"]) await open(node({ url, account: "work" }));
    // The other account's host is as foreign as any, and an account nobody named has none.
    await open(node({ url: "https://gitlab.example/p", account: "lan" }));
    await open(node({ url: "http://git.lan:8080/p", account: "work" }));
    for (const account of ["constructor", null]) await open(node({ url: "https://gitlab.example/p", account }));
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "http://git.lan:8080/p/-/jobs/1", account: "work" }));
    await fake.state.commands.get("bridgewatch.openLogInBrowser")!(fake.state.shown[0].uri);
    expect(fake.state.opened).toHaveLength(2);
    expect(fake.state.messages.map((m) => m.text)).toEqual(
      refused("example.net", "gitlab.example.example.net", "gitlab.example", "gitlab.example:8443", "gitlab.example", "gitlab.example", "gitlab.example", "git.lan:8080", "gitlab.example", "gitlab.example", "git.lan:8080"),
    );
  });

  it("holds a notification's link, and a failure's, to the account of the watch it names", async () => {
    fake.state.config.set("bridgewatch.notifications", "all");
    // One for each message: the two refusals take theirs as well.
    fake.state.answers.push(...Array<string>(6).fill("Open in Browser"));
    const url = "https://gitlab.example/p/-/pipelines/42";
    const notes = [{}, { watch: "lan-push" }, { kind: "deployed" }, { kind: "deployed", watch: "lan-push" }].map((over) => `${notifyLine({ ...over, url })}\n`);
    await start({ watch: { stdout: [`${JSON.stringify(twoAccounts())}\n`, ...notes], hang: true } });
    await until(() => fake.state.messages.length === 6, 5000, "the messages");
    expect(fake.state.opened).toEqual([url, url]);
    expect(fake.state.messages.map((m) => m.text).filter((m) => m.includes("not opened"))).toEqual(refused("gitlab.example", "gitlab.example"));
  });

  it("opens nothing a run sent before its first snapshot", async () => {
    fake.state.answers.push("Open in Browser");
    await start({ watch: { stdout: [`${notifyLine()}\n`], hang: true } });
    await messagesAtLeast(2);
    await fake.state.commands.get("bridgewatch.openInBrowser")!(node({ url: "https://gitlab.example/p" }));
    expect(fake.state.opened).toEqual([]);
    expect(fake.state.messages.slice(1).map((m) => m.text)).toEqual(refused("gitlab.example", "gitlab.example"));
  });

  it("says when the log is empty, and names a job with no label", async () => {
    await start({ watch: { hang: true }, log: { stdout: ['{"lines": [], "truncated": false}'] } });
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/1", label: undefined as unknown as string }));
    expect(fake.state.shown[0].content).toBe("# job: https://gitlab.example/p/-/jobs/1\n# The log is empty.\n\n");
  });

  it("explains a log request that failed, and output that is not the documented shape", async () => {
    fake.state.answers.push("Show Output");
    await start({ watch: { hang: true }, log: { runs: [{ stderr: "error: GitLab refused: 403\n", exit: 70 }, { stdout: ["not json"] }, { stdout: ['{"lines": "x", "truncated": false}'] }] } });
    const log = fake.state.commands.get("bridgewatch.openLog")!;
    const n = node({ jobUrl: "https://gitlab.example/p/-/jobs/1" });
    await log(n);
    await log(n);
    await log(n);
    const ms = await messagesAtLeast(3);
    expect(ms.map((m) => m.text)).toEqual([
      "Bridgewatch: error: GitLab refused: 403",
      "Bridgewatch: bridgewatch log --json printed something unexpected (not JSON).",
      "Bridgewatch: bridgewatch log --json printed something unexpected (log.lines is not a list).",
    ]);
    await until(() => fake.state.outputShown === 1, 2000, "the output");
    expect(fake.state.output).toContainEqual({ level: "warn", text: "error: GitLab refused: 403" });
  });

  it("reads a log with the config of the run that reported the job, not one set since", async () => {
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    let answer: (a: string) => void = () => undefined;
    fake.state.answers.push(new Promise<string>((r) => (answer = r)));
    await start({ watch: { stdout: [`${JSON.stringify(failedSnapshot())}\n${notifyLine()}\n`], hang: true }, log: { stdout: ['{"lines": ["boom"], "truncated": false}'] } });
    await messagesAtLeast(1);
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    // From the notification, and from the view, which still shows the same run's snapshot.
    answer("Open Log");
    await until(() => fake.state.shown.length === 1, 5000, "the log");
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/7" }));
    const logs = rig.calls().filter((c) => c.includes("log"));
    expect(logs).toEqual([
      ["--config", "/home/u/a.toml", "log", "https://gitlab.example/p/-/jobs/7", "--json", "--lines", "2000", "--styles"],
      ["--config", "/home/u/a.toml", "log", "https://gitlab.example/p/-/jobs/7", "--json", "--lines", "2000", "--styles"],
    ]);
  });

  it("opens a followed log being read without a second read", async () => {
    const J9 = "https://gitlab.example/p/-/jobs/9";
    const live = {
      icon_state: "running",
      watches: [{ id: "main-push", role: "primary", icon_state: "running", rows: [row({ id: 42, state: "running", deploy: "in_progress", parent_jobs: [job({ id: 9, name: "build", class: "live", status: "running", web_url: J9 })] })], error: null }],
      errors: [],
      last_poll: "2026-12-16T11:59:00Z",
    };
    const t = manualTimers();
    await start(
      { watch: { stdout: [`${JSON.stringify(live)}\n`], hang: true }, log: { runs: [{ stdout: ['{"lines": ["a"], "truncated": false}'] }, { stdout: ['{"lines": ["a", "b"], "truncated": false}'], delayMs: 300 }] } },
      { timers: t.timers },
    );
    await until(() => roots().length === 1, 5000, "the view");
    const open = fake.state.commands.get("bridgewatch.openLog")!;
    await open(node({ jobUrl: J9, label: "build" }));
    t.fire(5000);
    await until(() => rig.calls().filter((c) => c.includes("log")).length === 2, 5000, "the follow read");
    await open(node({ jobUrl: J9, label: "build" }));
    await open(node({ jobUrl: J9, label: "Run make", step: { job: "build", name: "Run make" } }));
    const doc = fake.state.shown[0];
    await until(() => doc.content.endsWith("a\nb\n"), 5000, "the follow read's text");
    expect(rig.calls().filter((c) => c.includes("log"))).toHaveLength(2);
  });

  it("follows a running job's log through the CLI, with the run's config, and says in the header when a read fails", async () => {
    const J9 = "https://gitlab.example/p/-/jobs/9";
    const live = {
      icon_state: "running",
      watches: [{ id: "main-push", role: "primary", icon_state: "running", rows: [row({ id: 42, state: "running", deploy: "in_progress", parent_jobs: [job({ id: 9, name: "build", class: "live", status: "running", web_url: J9 })] })], error: null }],
      errors: [],
      last_poll: "2026-12-16T11:59:00Z",
    };
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    const t = manualTimers();
    await start(
      {
        watch: { stdout: [`${JSON.stringify(live)}\n`], hang: true },
        log: { runs: [{ stdout: ['{"lines": ["a"], "truncated": false}'] }, { stderr: "error: GitLab refused: 502\n", exit: 70 }, { stdout: ['{"lines": ["a", "b"], "truncated": false}'] }] },
      },
      { timers: t.timers },
    );
    await until(() => roots().length === 1, 5000, "the view");
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: J9, label: "build" }));
    const doc = fake.state.shown[0];
    expect(doc.content).toBe(`# build: ${J9}\n# Following the running job: read again every 5s while this tab is visible.\n\na\n`);
    t.fire(5000);
    await until(() => doc.content.includes("failed"), 5000, "the failed read");
    expect(doc.content).toContain("The last read failed (error: GitLab refused: 502); trying again in 5s.");
    t.fire(5000);
    await until(() => doc.content.endsWith("a\nb\n"), 5000, "the next read");
    expect(rig.calls().filter((c) => c.includes("log"))).toEqual(Array(3).fill(["--config", "/home/u/a.toml", "log", J9, "--json", "--lines", "2000", "--styles"]));
    // A CLI gone since is a failed read like any other: the header, not the status bar or a notification.
    fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch");
    const bar = fake.state.statusBar!.text;
    t.fire(5000);
    await until(() => doc.content.includes("not found"), 5000, "the missing CLI");
    expect(doc.content).toContain("The last read failed (bridgewatch CLI not found); trying again in 5s.");
    expect([fake.state.statusBar!.text, fake.state.messages]).toEqual([bar, []]);
  });

  it("reads bridgewatch.logLines lines, every line at 0, and the tail an older CLI knows when it refuses the flag", async () => {
    const conf = (v: unknown, colours: unknown) => ({ get: <T>(k: string, fallback: T): T => ((k === "logLines" ? v : colours) === undefined ? fallback : ((k === "logLines" ? v : colours) as T)) });
    expect([undefined, 0, 5.4, 1e9, "x", -3].map((v) => logArgs(conf(v, false)))).toEqual([
      ["--lines", "2000"],
      ["--all"],
      ["--lines", "5"],
      ["--lines", "100000"],
      ["--lines", "2000"],
      ["--lines", "2000"],
    ]);
    // Colours unless bridgewatch.logColours is false.
    expect([undefined, true, "x"].map((c) => logArgs(conf(0, c)))).toEqual(Array(3).fill(["--all", "--styles"]));
    fake.state.config.set("bridgewatch.logColours", false);
    fake.state.config.set("bridgewatch.logLines", 0);
    await start({ watch: { hang: true }, log: { runs: [{ stderr: "error: unexpected argument '--all' found\n", exit: 64 }, { stdout: ['{"lines": ["old"], "truncated": false}'] }] } });
    await fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/1" }));
    expect(fake.state.shown[0].content).toBe("# lint: https://gitlab.example/p/-/jobs/1\n\nold\n");
    expect(rig.calls().filter((c) => c.includes("log"))).toEqual([
      ["log", "https://gitlab.example/p/-/jobs/1", "--json", "--all"],
      ["log", "https://gitlab.example/p/-/jobs/1", "--json"],
    ]);
  });

  it("opens nothing for a log the extension was deactivated while reading", async () => {
    await start({ watch: { hang: true }, log: { hang: true } });
    const reading = fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/1" }));
    await until(() => call("log") !== undefined, 5000, "the log run");
    await deactivate();
    await reading;
    expect([fake.state.shown, fake.state.messages]).toEqual([[], []]);
  });

  it("reports nothing for a log run that fails after deactivate", async () => {
    // Node emits "error" on a child it could not signal; here that is the stop deactivate sends.
    let spawned = false;
    const failsOnStop: Spawner = (file, args) => {
      if (args[0] !== "log") return rig.spawner(file, args);
      spawned = true;
      const child = Object.assign(new EventEmitter(), { exitCode: null, signalCode: null }) as unknown as ChildProcess;
      child.kill = () => {
        setTimeout(() => {
          child.emit("error", Object.assign(new Error("kill EPERM"), { code: "EPERM" }));
          child.emit("close", null, "SIGTERM");
        }, 5);
        return false;
      };
      return child;
    };
    await start({ watch: { hang: true } }, { spawner: failsOnStop });
    await until(() => rig.calls().length === 1, 5000, "the watch");
    const before = fake.state.statusBar!.text;
    const reading = fake.state.commands.get("bridgewatch.openLog")!(node({ jobUrl: "https://gitlab.example/p/-/jobs/1" }));
    await until(() => spawned, 5000, "the log run");
    await deactivate();
    await reading;
    expect([fake.state.shown, fake.state.messages, fake.state.statusBar!.text]).toEqual([[], [], before]);
  });

  it("reports a CLI that is missing, or that cannot be started, for a log", async () => {
    await start({ watch: { hang: true } });
    const n = node({ jobUrl: "https://gitlab.example/p/-/jobs/1" });
    fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch");
    await fake.state.commands.get("bridgewatch.openLog")!(n);
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    await deactivate();
    for (const [code, text] of [
      ["ENOENT", "$(warning) bridgewatch: CLI not found"],
      ["EMFILE", "$(debug-disconnect) bridgewatch"],
    ]) {
      fake.reset();
      const failing: Spawner = (file, args) => {
        if (args[0] === "watch") return rig.spawner(file, args);
        const child = new EventEmitter() as ChildProcess;
        setTimeout(() => child.emit("error", Object.assign(new Error(`spawn ${code}`), { code })), 5);
        return child;
      };
      await start({ watch: { hang: true } }, { spawner: failing });
      await fake.state.commands.get("bridgewatch.openLog")!(n);
      expect(fake.state.statusBar!.text).toBe(text);
      await deactivate();
    }
  });
});

describe("Wait for This Commit", () => {
  const folder = (path: string, index = 0) => ({ uri: Uri.file(path), name: path.split("/").pop() as string, index });
  const waitJson = (over: Record<string, unknown> = {}) => JSON.stringify({ watch: "main-push", sha: SHA, state: "deployed", exit: 0, timed_out: false, reason: null, pipeline: row({ sha: SHA, sha7: SHA.slice(0, 7) }), ...over });

  async function waitFor(scenario: Record<string, unknown>, setup: () => void = () => undefined, over: Partial<Deps> = {}): Promise<void> {
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { hang: true }, ...scenario }, over);
    setup();
    await fake.state.commands.get("bridgewatch.waitForHead")!();
  }

  it("waits for the folder's HEAD with --sha and says what it deployed", async () => {
    fake.state.answers.push("Open in Browser");
    await waitFor({ wait: { stderr: "2026-12-16T19:40:26Z  INFO bridgewatch: using x\nwaiting: main-push ca41ab2 #9: running (deploy: in_progress)\n", stdout: [waitJson()] } });
    expect(call("wait")).toEqual(["wait", "--sha", SHA, "--json"]);
    const p = fake.state.progress[0];
    expect(p).toMatchObject({ title: "Bridgewatch: waiting for ca41ab2", cancellable: true, reports: ["main-push ca41ab2 #9: running (deploy: in_progress)"] });
    expect(fake.state.messages[0]).toEqual({ severity: "info", text: "Bridgewatch: ca41ab2 on main-push: deployed", actions: ["Open in Browser"] });
    expect(fake.state.opened).toEqual(["https://gitlab.example/p/-/pipelines/10"]);
  });

  it("holds the links of its answer to the account it names, with no snapshot yet", async () => {
    const origins = { work: ["https://gitlab.example"], lan: ["http://git.lan:8080"] };
    const failed = (failedSnapshot().watches as Record<string, unknown>[])[0].rows as Record<string, unknown>[];
    const answer = (account: string) => ({ stdout: [waitJson({ state: "failed", exit: 1, pipeline: failed[0], account, origins })], exit: 1 });
    fake.state.answers.push("Open in Browser");
    await waitFor({ wait: { runs: [answer("work"), answer("lan"), answer("lan")] }, log: { stdout: ['{"lines": ["boom"], "truncated": false}'] } });
    const page = "https://gitlab.example/p/-/pipelines/10";
    expect(fake.state.opened).toEqual([page]);

    fake.state.answers.push("Open in Browser");
    await fake.state.commands.get("bridgewatch.waitForHead")!();
    // A log opened from the answer keeps its account too.
    fake.state.answers.push("Open Log");
    await fake.state.commands.get("bridgewatch.waitForHead")!();
    await fake.state.commands.get("bridgewatch.openLogInBrowser")!(fake.state.shown[0].uri);
    expect(fake.state.opened).toEqual([page]);
    const refused = "Bridgewatch: not opened: gitlab.example is not the host of its watch's account.";
    expect(fake.state.messages.map((m) => m.text).filter((m) => m.includes("not opened"))).toEqual([refused, refused]);
  });

  it("redacts a token split across two reads before it reaches the progress or the output", async () => {
    await waitFor({ wait: { stderr: ["waiting: token glpat-AbCdEf01", "23456789xyz\n"], stdout: [waitJson()] } });
    expect(fake.state.progress[0].reports).toEqual(["token [redacted]"]);
    expect(fake.state.output).toContainEqual({ level: "info", text: "wait: waiting: token [redacted]" });
    expect(JSON.stringify([fake.state.progress, fake.state.output])).not.toMatch(/AbCdEf|23456789xyz/);
  });

  it("signs in for the config a wait started with, not one set while it ran", async () => {
    fake.state.answers.push("Sign In in a Terminal");
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    const reason = 'account github: account "github" is not signed in to GitHub: run bridgewatch auth login --account github';
    await start({ watch: { hang: true }, wait: { stdout: [waitJson({ state: null, exit: 4, pipeline: null, reason })], exit: 4, delayMs: 300 } });
    const waiting = fake.state.commands.get("bridgewatch.waitForHead")!();
    await until(() => rig.calls().some((c) => c.includes("wait")), 5000, "the wait");
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    fake.state.configEvents.fire({ affectsConfiguration: (s: string) => s === "bridgewatch.configPath" });
    await waiting;
    await until(() => fake.state.terminals.length === 1, 3000, "the terminal");
    expect(fake.state.terminals[0].sent).toEqual([`'${FAKE_CLI}' --config '/home/u/a.toml' auth login --account 'github'`]);
  });

  it("reads the failing job's log as the account the wait was on", async () => {
    fake.state.answers.push("Open Log");
    const failed = (failedSnapshot().watches as Record<string, unknown>[])[0].rows as Record<string, unknown>[];
    await waitFor({ wait: { stdout: [waitJson({ state: "failed", exit: 1, pipeline: failed[0], account: "work" })], exit: 1 }, log: { stdout: ['{"lines": ["boom"], "truncated": false}'] } });
    expect(call("log")?.slice(2, 4)).toEqual(["--account", "work"]);
  });

  it("names the first failure of a failed commit and opens its log", async () => {
    fake.state.answers.push("Open Log");
    const failed = (failedSnapshot().watches as Record<string, unknown>[])[0].rows as Record<string, unknown>[];
    await waitFor({ wait: { stdout: [waitJson({ state: "failed", exit: 1, pipeline: failed[0] })], exit: 1 }, log: { stdout: ['{"lines": ["boom"], "truncated": false}'] } });
    expect(fake.state.messages[0]).toEqual({
      severity: "error",
      text: "Bridgewatch: ca41ab2 on main-push: failed. First failure: test:unit: src/a.test.ts:12: expected 1 to be 2",
      actions: ["Open Log", "Open in Browser"],
    });
    expect(fake.state.shown[0].content).toBe("# test:unit: https://gitlab.example/p/-/jobs/7\n\nboom\n");
  });

  it("reads the real CLI's answer for a deploy with a failure as a warning", async () => {
    await waitFor({ wait: { stdout: [fixture("wait-deployed-with-failure.json")], exit: 2 } });
    expect(fake.state.messages[0].severity).toBe("warning");
    expect(fake.state.messages[0].text).toMatch(/^Bridgewatch: ca41ab2 on main-push: deployed, and something failed. First failure: verify:android/);
  });

  it("waits with the config of the snapshot its watches were picked from", async () => {
    const two = { ...failedSnapshot([{ id: "other", role: "primary", icon_state: null, rows: [], error: null }]) };
    fake.state.quickPickAnswers.push("other");
    fake.state.config.set("bridgewatch.configPath", "/home/u/a.toml");
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { stdout: [`${JSON.stringify(two)}\n`], hang: true }, wait: { stdout: [waitJson({ watch: "other" })] } });
    await until(() => roots().length === 2, 5000, "the view");
    // Set, but the watch has not restarted: the view, and so the picker, are still a.toml's.
    fake.state.config.set("bridgewatch.configPath", "/home/u/b.toml");
    await fake.state.commands.get("bridgewatch.waitForHead")!();
    expect(rig.calls().find((c) => c.includes("wait"))).toEqual(["--config", "/home/u/a.toml", "wait", "--sha", SHA, "--json", "--watch", "other"]);
  });

  it("asks which watch when the CLI could not choose, and stops if the person does not", async () => {
    const two = { ...failedSnapshot([{ id: "other", role: "primary", icon_state: null, rows: [], error: null }]) };
    fake.state.quickPickAnswers.push(undefined, "other");
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { stdout: [`${JSON.stringify(two)}\n`], hang: true }, wait: { stdout: [waitJson({ watch: "other" })] } });
    await until(() => roots().length === 2, 5000, "the view");
    const run = fake.state.commands.get("bridgewatch.waitForHead")!;
    await run();
    expect(fake.state.quickPicks[0]).toEqual({ items: ["main-push", "other"], placeHolder: "Which watch carries ca41ab2?" });
    expect(rig.calls()).toHaveLength(1);
    await run();
    expect(call("wait")).toEqual(["wait", "--sha", SHA, "--json", "--watch", "other"]);
  });

  it("offers a named watch by its name, and waits on it by its id", async () => {
    const two = failedSnapshot([{ id: "other", name: "Docs site", role: "primary", icon_state: null, rows: [], error: null }]);
    fake.state.quickPickAnswers.push("Docs site");
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { stdout: [`${JSON.stringify(two)}\n`], hang: true }, wait: { stdout: [waitJson({ watch: "other", name: "Docs site" })] } });
    await until(() => roots().length === 2, 5000, "the view");
    await fake.state.commands.get("bridgewatch.waitForHead")!();
    expect(fake.state.quickPicks[0].items).toEqual(["main-push", "Docs site"]);
    expect(call("wait")).toEqual(["wait", "--sha", SHA, "--json", "--watch", "other"]);
    expect(fake.state.messages.at(-1)?.text).toContain("ca41ab2 on Docs site: ");
  });

  it("stops waiting when the progress notification is cancelled", async () => {
    await waitFor({ wait: { hang: true } }, () => {
      fake.state.cancelAfterMs = 150;
    });
    expect(fake.state.messages[0]).toEqual({ severity: "info", text: "Stopped waiting for ca41ab2.", actions: [] });
  });

  it("stops a wait in flight when the extension is deactivated, and says nothing", async () => {
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { hang: true }, wait: { stdout: ["waiting"], hang: true } });
    const waiting = fake.state.commands.get("bridgewatch.waitForHead")!();
    await until(() => call("wait") !== undefined, 5000, "the wait");
    const child = rig.spawned.length;
    expect(child).toBe(2);
    await deactivate();
    await waiting;
    expect(fake.state.messages).toEqual([]);
  });

  it("does not start a wait that was still waiting on a prompt when the extension was deactivated", async () => {
    const two = { ...failedSnapshot([{ id: "other", role: "primary", icon_state: null, rows: [], error: null }]) };
    let answer: (v: string) => void = () => undefined;
    fake.state.quickPickAnswers.push(new Promise<string>((r) => (answer = r)));
    fake.state.folders = [folder("/work/app")];
    fake.state.gitRepo = { state: { HEAD: { commit: SHA } } };
    await start({ watch: { stdout: [`${JSON.stringify(two)}\n`], hang: true }, wait: { hang: true } });
    await until(() => roots().length === 2, 5000, "the view");
    const waiting = fake.state.commands.get("bridgewatch.waitForHead")!();
    await until(() => fake.state.quickPicks.length === 1, 5000, "the prompt");
    await deactivate();
    answer("other");
    // The wait would hang forever; it is stopped as it starts, so this returns.
    await waiting;
    expect(fake.state.messages).toEqual([]);
  });

  it("is off in a workspace that is not trusted, and needs a folder with a commit", async () => {
    await waitFor({}, () => {
      fake.state.trusted = false;
    });
    expect(fake.state.messages[0].text).toMatch(/off until you trust this workspace/);
    await deactivate();
    fake.reset();
    await waitFor({}, () => {
      fake.state.folders = [];
    });
    expect(fake.state.messages[0].text).toBe("Open a folder with a git repository to wait for its commit.");
    await deactivate();
    fake.reset();
    await waitFor({}, () => {
      fake.state.gitExtension = false;
      fake.state.folders = [folder(rig?.dir ?? "/nonexistent")];
    });
    expect(fake.state.messages[0].text).toMatch(/has no git commit to wait for\.$/);
  });

  it("asks git itself when the git extension has no answer", async () => {
    const repo = new Rig();
    const dir = join(repo.dir, "repo");
    mkdirSync(dir);
    // Nothing from the machine's git config (signing, hooks) reaches this throwaway repository.
    const env = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@example.com", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@example.com" };
    const git = (...args: string[]) => execFileSync("git", ["-C", dir, "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", ...args], { env });
    git("init", "-q");
    git("commit", "-q", "--allow-empty", "-m", "c");
    const head = git("rev-parse", "HEAD").toString().trim();
    try {
      for (const setup of [
        () => void (fake.state.gitThrows = true),
        () => void (fake.state.gitRepo = null),
        () => void (fake.state.gitActive = false),
      ]) {
        fake.reset();
        await waitFor({ wait: { stdout: [waitJson({ sha: head })] } }, () => {
          setup();
          if (fake.state.gitRepo !== null) fake.state.gitRepo = { state: { HEAD: {} } };
          fake.state.folders = [folder(dir)];
        });
        expect(call("wait")).toEqual(["wait", "--sha", head, "--json"]);
        await deactivate();
      }
      expect(fake.state.output.some((o) => o.text.startsWith("the git extension did not answer"))).toBe(false);
    } finally {
      repo.cleanup();
    }
  });

  it("needs a commit when git itself cannot be run", async () => {
    const noGit: Spawner = (file, args) => {
      if (file !== "git") return rig.spawner(file, args);
      const child = new EventEmitter() as ChildProcess;
      setTimeout(() => child.emit("error", Object.assign(new Error("spawn git ENOENT"), { code: "ENOENT" })), 5);
      return child;
    };
    await waitFor({}, () => void (fake.state.gitExtension = false), { spawner: noGit });
    expect(fake.state.messages[0].text).toBe("app has no git commit to wait for.");
  });

  it("logs a git extension that throws", async () => {
    await waitFor({ wait: { stdout: [waitJson()] } }, () => {
      fake.state.gitThrows = true;
      fake.state.folders = [folder("/nonexistent/app")];
    });
    expect(fake.state.output).toContainEqual({ level: "warn", text: "the git extension did not answer: git is still opening the repository" });
  });

  it("takes the folder of the active editor, or asks among several", async () => {
    await waitFor({ wait: { stdout: [waitJson()] } }, () => {
      fake.state.folders = [folder("/work/a"), folder("/work/b", 1)];
      fake.state.activeFile = Uri.file("/work/b/src/x.ts");
    });
    expect(fake.state.messages[0].severity).toBe("info");
    await deactivate();
    fake.reset();
    await waitFor({}, () => {
      fake.state.folders = [folder("/work/a"), folder("/work/b", 1)];
      fake.state.activeFile = Uri.file("/elsewhere/x.ts");
      fake.state.folderPickAnswer = undefined;
    });
    expect(fake.state.messages[0].text).toBe("Open a folder with a git repository to wait for its commit.");
  });

  it("explains an answer with no verdict: sign-in, config, usage, timeout", async () => {
    const cases: [Record<string, unknown>, string][] = [
      [{ stdout: [waitJson({ state: null, exit: 4, pipeline: null, reason: 'account github: account "github" is not signed in to GitHub: sign in again in Settings (Accounts, Token source), or run bridgewatch auth login --account github' })], exit: 4 }, "warning:Bridgewatch: account github: account \"github\" is not signed in"],
      [{ stderr: "error: cannot load configuration: no configuration file found\n", exit: 78 }, "error:Bridgewatch could not load its configuration. error: cannot load configuration"],
      [{ stderr: "error: more than one watch could carry this push; name one with --watch\n", exit: 64 }, "error:Bridgewatch: Wait for This Commit: error: more than one watch could carry this push"],
      [{ stdout: [waitJson({ state: null, exit: 4, pipeline: null, reason: "no pipeline for ca41ab2 after 10m" })], exit: 4 }, "warning:Bridgewatch: No verdict for ca41ab2 on main-push: no pipeline for ca41ab2 after 10m."],
      [{ stdout: [waitJson({ state: "running", exit: 124, timed_out: true, reason: "timed out after 60s" })], exit: 124 }, "warning:Bridgewatch: Stopped waiting for ca41ab2 on main-push: timed out after 60s."],
    ];
    for (const [plan, expected] of cases) {
      fake.reset();
      await waitFor({ wait: plan });
      const [m] = await messagesAtLeast(1);
      expect(`${m.severity}:${m.text}`.startsWith(expected)).toBe(true);
      await deactivate();
    }
  });

  it("reports a CLI that is missing, or that cannot be started, for a wait", async () => {
    await waitFor({}, () => fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch"));
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    await deactivate();
    for (const [code, text] of [
      ["ENOENT", "$(warning) bridgewatch: CLI not found"],
      ["EMFILE", "$(debug-disconnect) bridgewatch"],
    ]) {
      fake.reset();
      const failing: Spawner = (file, args) => {
        if (args[0] !== "wait") return rig.spawner(file, args);
        const child = new EventEmitter() as ChildProcess;
        setTimeout(() => child.emit("error", Object.assign(new Error(`spawn ${code}`), { code })), 5);
        return child;
      };
      await waitFor({}, () => undefined, { spawner: failing });
      expect(fake.state.statusBar!.text).toBe(text);
      await deactivate();
    }
  });
});

describe("Open and Validate Configuration", () => {
  const PATH = "/cfg/bridgewatch.toml";
  const uri = `file://${PATH}`;
  const problem = (over: Record<string, unknown> = {}) => ({ severity: "warning", path: "accounts.gl.colour", message: "unknown field `colour`", line: 3, column: 10, ...over });
  const verdict = (over: Record<string, unknown> = {}) => ({ stdout: [JSON.stringify({ path: PATH, ok: true, problems: [], ...over })] });
  const placed = () => fake.state.diagnostics.get("bridgewatch")!.get(uri);
  const validate = () => fake.state.commands.get("bridgewatch.validateConfiguration")!() as Promise<void>;
  const save = (path: string, scheme = "file") => fake.state.documentSaved.fire(new FakeDocument(scheme === "file" ? Uri.file(path) : Uri.parse(`${scheme}:${path}`), "toml", ""));

  async function begin(config: Record<string, unknown>): Promise<void> {
    fake.state.config.set("bridgewatch.configPath", PATH);
    await start({ watch: { hang: true }, config });
  }

  it("opens the file the runs read, and offers the setup guide for one that is not there", async () => {
    await begin(verdict());
    fake.state.files.set(PATH, "[accounts.gl]\n");
    await fake.state.commands.get("bridgewatch.openConfiguration")!();
    expect(fake.state.shown.map((d) => d.uri.toString())).toEqual([uri]);
    fake.state.files.clear();
    fake.state.answers.push("Setup Guide");
    await fake.state.commands.get("bridgewatch.openConfiguration")!();
    expect(fake.state.messages).toEqual([{ severity: "warning", text: `Bridgewatch: there is no configuration file at ${PATH} yet.`, actions: ["Setup Guide"] }]);
    expect(fake.state.opened).toEqual([SETUP_URL]);
    expect(fake.state.written).toEqual([]);
  });

  it("puts each problem at its line and column, with the run's config, and Show Problems opens the panel", async () => {
    await begin(verdict({ problems: [problem()] }));
    fake.state.answers.push("Show Problems");
    await validate();
    expect(rig.calls()).toContainEqual(["--config", PATH, "config", "validate", "--json"]);
    const [d] = placed()!;
    expect(d).toMatchObject({ range: new Range(2, 9, 2, 9), message: "accounts.gl.colour: unknown field `colour`", severity: DiagnosticSeverity.Warning, source: "bridgewatch" });
    expect(fake.state.messages).toEqual([{ severity: "warning", text: `Bridgewatch: ${PATH} is valid, with 1 warning.`, actions: ["Show Problems", "Open Configuration"] }]);
    await until(() => fake.state.executed.some((e) => e.id === "workbench.actions.view.problems"), 3000, "the Problems panel");
  });

  it("checks again, quietly, when that file is saved, and clears what is fixed", async () => {
    await begin(verdict({ problems: [problem()] }));
    await validate();
    expect(placed()).toHaveLength(1);
    rig.set({ watch: { hang: true }, config: verdict() });
    const runs = () => rig.calls().filter((c) => c.includes("validate")).length;
    save("/elsewhere.toml");
    save(PATH, "untitled");
    expect(runs()).toBe(1);
    save(PATH);
    await until(() => placed()!.length === 0, 5000, "the cleared problems");
    expect(runs()).toBe(2);
    expect(fake.state.messages).toHaveLength(1);
  });

  it("checks the file it last checked when that is saved, though the setting names another", async () => {
    await begin(verdict({ path: "/real/bridgewatch.toml", problems: [problem()] }));
    await validate();
    expect(fake.state.diagnostics.get("bridgewatch")!.get("file:///real/bridgewatch.toml")).toHaveLength(1);
    // The CLI now answers for the setting's own file: the old file's problems go.
    rig.set({ watch: { hang: true }, config: verdict() });
    save("/real/bridgewatch.toml");
    await until(() => placed() !== undefined, 5000, "the new file");
    expect(fake.state.diagnostics.get("bridgewatch")!.has("file:///real/bridgewatch.toml")).toBe(false);
  });

  it("says a file that cannot be used, with its counts, and opens it; a clean file is just valid", async () => {
    const both = [problem({ severity: "error", path: "watches.0.account", message: "unknown account", line: 7, column: 11 }), problem()];
    await begin({ ...verdict({ ok: false, problems: both }), exit: 78 });
    fake.state.files.set(PATH, "x");
    fake.state.answers.push("Open Configuration");
    await validate();
    expect(fake.state.messages[0]).toEqual({ severity: "error", text: `Bridgewatch: ${PATH} cannot be used: 1 error, 1 warning.`, actions: ["Show Problems", "Open Configuration"] });
    await until(() => fake.state.shown.length === 1, 3000, "the opened file");
    expect(placed()!.map((d) => d.severity)).toEqual([DiagnosticSeverity.Error, DiagnosticSeverity.Warning]);
    rig.set({ watch: { hang: true }, config: verdict() });
    await validate();
    expect(fake.state.messages[1]).toEqual({ severity: "info", text: `Bridgewatch: ${PATH} is valid.`, actions: [] });
    rig.set({ watch: { hang: true }, config: { ...verdict({ ok: false, problems: [both[0]] }), exit: 78 } });
    await validate();
    expect(fake.state.messages[2].text).toBe(`Bridgewatch: ${PATH} cannot be used: 1 error, 0 warnings.`);
  });

  it("says a problem with no place in the file, with the setup guide, and puts nothing in the panel", async () => {
    await begin({ ...verdict({ ok: false, problems: [problem({ severity: "error", path: "", message: "no configuration file found", line: null, column: null })] }), exit: 78 });
    fake.state.answers.push("Setup Guide");
    await validate();
    expect(fake.state.messages).toEqual([{ severity: "error", text: "Bridgewatch: no configuration file found", actions: ["Setup Guide"] }]);
    expect(placed()).toEqual([]);
    await until(() => fake.state.opened.includes(SETUP_URL), 3000, "the setup guide");
  });

  it("explains a CLI from before --json, and output that is not the documented shape; quietly on a save", async () => {
    await begin({ stderr: "error: unexpected argument '--json' found\n", exit: 64 });
    fake.state.answers.push("Show Output");
    await validate();
    expect(fake.state.messages).toEqual([{ severity: "error", text: "Bridgewatch: error: unexpected argument '--json' found", actions: ["Show Output"] }]);
    await until(() => fake.state.outputShown === 1, 3000, "the output");
    for (const [out, why] of [["{}", "validate.path is not a string"], ["nope", "not JSON"], [JSON.stringify({ path: PATH, ok: true, problems: [problem({ severity: "fatal" })] }), "validate.problems[0].severity is not error or warning"]]) {
      rig.set({ watch: { hang: true }, config: { stdout: [out] } });
      await validate();
      expect(fake.state.messages.at(-1)!.text).toBe(`Bridgewatch: bridgewatch config validate --json printed something unexpected (${why}).`);
    }
    const said = fake.state.messages.length;
    save(PATH);
    await until(() => fake.state.output.filter((o) => o.text.includes("printed something unexpected")).length === 4, 5000, "the quiet failure");
    expect(fake.state.messages).toHaveLength(said);
  });

  it("runs one check at a time and the one asked for meanwhile after it, saying so unless every ask was a save", async () => {
    await begin({ ...verdict(), delayMs: 200 });
    const first = validate();
    save(PATH);
    await validate();
    await first;
    const runs = () => rig.calls().filter((c) => c.includes("validate")).length;
    expect(runs()).toBe(2);
    expect(fake.state.messages.map((m) => m.severity)).toEqual(["info", "info"]);
    // Only saves while it ran: the second check says nothing.
    const again = validate();
    save(PATH);
    save(PATH);
    await again;
    expect(runs()).toBe(4);
    expect(fake.state.messages).toHaveLength(3);
  });

  it("reports a CLI that is missing or cannot be started, and says nothing once deactivated", async () => {
    await begin(verdict());
    fake.state.config.set("bridgewatch.cliPath", "/nonexistent/bridgewatch");
    await validate();
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    await deactivate();
    fake.reset();
    let code = "EMFILE";
    const broken: Spawner = (file, args) => {
      if (!args.includes("validate")) return rig.spawner(file, args);
      const child = new EventEmitter() as ChildProcess;
      setTimeout(() => child.emit("error", Object.assign(new Error(`spawn ${code}`), { code })), 5);
      return child;
    };
    await start({ watch: { hang: true } }, { spawner: broken });
    await validate();
    expect(fake.state.statusBar!.tooltip).toContain("spawn EMFILE");
    code = "ENOENT";
    await validate();
    expect(fake.state.statusBar!.text).toBe("$(warning) bridgewatch: CLI not found");
    // Deactivated while a check (and one queued behind it) ran: nothing is said or placed.
    await deactivate();
    fake.reset();
    await begin({ ...verdict({ problems: [problem()] }), delayMs: 200 });
    const late = validate();
    void validate();
    await until(() => rig.calls().some((c) => c.includes("validate")), 5000, "the check");
    await deactivate();
    await late;
    expect(rig.calls().filter((c) => c.includes("validate"))).toHaveLength(1);
    expect(fake.state.messages).toEqual([]);
    code = "EMFILE";
    fake.reset();
    await start({ watch: { hang: true } }, { spawner: broken });
    const failing = validate();
    await deactivate();
    await failing;
    expect(fake.state.messages).toEqual([]);
  });
});

describe("pure helpers", () => {
  it("places a problem 0-based, never before the start, and names its key", () => {
    const d = diagnostic({ severity: "error", path: "", message: "syntax", line: 0, column: null });
    expect(d).toEqual(Object.assign(new Diagnostic(new Range(0, 0, 0, 0), "syntax", DiagnosticSeverity.Error), { source: "bridgewatch" }));
  });

  it("opens only http and https", () => {
    expect(isWebUrl("https://x")).toBe(true);
    expect(isWebUrl("HTTP://x")).toBe(true);
    expect(isWebUrl("javascript:alert(1)")).toBe(false);
  });

  it("quotes for a POSIX shell", () => {
    expect(shellQuote("a b")).toBe("'a b'");
    expect(shellQuote("it's")).toBe("'it'\\''s'");
  });

  it("words every kind of wait answer", () => {
    const base = { watch: "w", name: null, account: null, sha: SHA, exit: 0, timed_out: false, reason: null, origins: null };
    const p = waitResult({ ...base, state: "deployed", pipeline: row() }).pipeline;
    expect(describeWait({ ...base, state: "parked_gate", pipeline: p })).toEqual({ severity: "info", text: "ca41ab2 on w: waiting at a manual gate" });
    expect(describeWait({ ...base, state: "canceled", pipeline: p }).severity).toBe("warning");
    expect(describeWait({ ...base, state: "unknown", pipeline: p })).toEqual({ severity: "warning", text: "ca41ab2 on w: no verdict" });
    expect(describeWait({ ...base, state: "unknown", pipeline: p, reason: "a status that is not known: scan (neutral)" }).text).toBe("ca41ab2 on w: no verdict: a status that is not known: scan (neutral)");
    expect(describeWait({ ...base, name: "Website", state: "deployed", pipeline: p }).text).toBe("ca41ab2 on Website: deployed");
    expect(describeWait({ ...base, state: "failed", pipeline: p })).toEqual({ severity: "error", text: "ca41ab2 on w: failed" });
    const noLine = waitResult({ ...base, state: "failed", pipeline: row({ parent_jobs: [job({ class: "blocking_failure" })] }) });
    expect(describeWait(noLine).text).toBe("ca41ab2 on w: failed. First failure: test");
    expect(describeWait({ ...base, state: null, pipeline: null }).text).toBe("No verdict for ca41ab2 on w: no pipeline.");
    expect(describeWait({ ...base, state: null, pipeline: null, timed_out: true }).text).toBe("Stopped waiting for ca41ab2 on w: the timeout ran out.");
  });

  it("finds the failing line from the snapshot or the body", () => {
    const n = { watch: "w", kind: "blocking_failure", pipeline_id: 1, title: "T", body: "", url: null };
    expect(failureText(n, null)).toEqual({ text: "T", jobUrl: null, jobName: null });
    expect(failureText({ ...n, body: "only line" }, null).text).toBe("T: only line");
  });
});
