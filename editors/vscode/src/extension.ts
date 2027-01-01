// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Bridgewatch for VS Code: the bridgewatch CLI's verdict in the status bar, its watches
// in a view, failure notifications with Open Log, and Wait for This Commit. Everything
// comes from the CLI the person already has (`watch --json`, `wait --json`, `log
// --json`), with its config file and its sign-in; nothing of the core is reimplemented.

import type { ChildProcess } from "node:child_process";
import { homedir } from "node:os";
import { basename, isAbsolute } from "node:path";

import * as vscode from "vscode";

import { type JobAction, type PipelineAction, type PipelineWrite, confirmText, pipelineActions, pipelineConfirmText, retriedJobs, writeKey } from "./actions";
import {
  ACTIONS_URL,
  EXIT,
  INSTALL_URL,
  type Problem,
  type Run,
  SETUP_URL,
  SIGN_IN_URL,
  type Settings,
  type Spawner,
  classifyExit,
  defaultSpawner,
  isMissing,
  messageLines,
  redact,
  resolveCli,
  runOnce,
  signInProblem,
  withConfig,
} from "./cli";
import {
  type ConfigCheck,
  type ConfigProblem,
  type FailedJob,
  type LogTail,
  type Notification,
  type PipelineView,
  ShapeError,
  type Snapshot,
  type WaitResult,
  type WatchView,
  configCheck,
  findJob,
  findPipeline,
  firstFailure,
  logTail,
  newestRow,
  originsOf,
  primaryWatches,
  waitCandidates,
  watchLabel,
  waitResult,
} from "./snapshot";
import { LogDocuments, type LogSource, followSeconds } from "./logs";
import { LOOKS, STARTING, type StatusBarView, problemStatusBar, rowWhere, statusBar } from "./status";
import { type Node, buildTree, ticks } from "./tree";
import { WatchesProvider } from "./view";
import { type Timers, Watcher, realTimers, terminate } from "./watcher";

export const WINDOWS_MESSAGE = "Bridgewatch for VS Code is not supported on Windows yet.";

/** How often the view and the status bar are redrawn between snapshots while a time in them ticks. */
export const TICK_MS = 15_000;

/** How long **Pause Notifications** "for 1 hour" lasts. */
export const PAUSE_MS = 60 * 60 * 1000;

export type NotificationMode = "failures" | "all" | "off";

/**
 * `bridgewatch.notifications`, with the 2.3 boolean `notifyOnFailure: false` still read as
 * "off" while the new setting is left at its default (for one release).
 */
export function notificationMode(mode: unknown, notifyOnFailure: unknown): NotificationMode {
  if (mode === "all" || mode === "off") return mode;
  return notifyOnFailure === false ? "off" : "failures";
}

/** A notification's words: its title, then the first line of its body when there is one. */
export function notifyText(n: Notification): string {
  const first = n.body.split("\n").map((l) => l.trim()).find((l) => l !== "");
  return first === undefined ? n.title : `${n.title}: ${first}`;
}

/** The seams a test replaces: the process spawner, the clock, the timers, the platform. */
export type Deps = {
  spawner: Spawner;
  now: () => number;
  timers?: Timers;
  platform: NodeJS.Platform;
  pathEnv: () => string | undefined;
  /** An environment variable as the CLI the extension spawns inherits it. */
  env: (name: string) => string | undefined;
  extraDirs?: string[];
};

const realDeps: Deps = {
  spawner: defaultSpawner,
  now: () => Date.now(),
  platform: process.platform,
  pathEnv: () => process.env.PATH,
  env: (name) => process.env[name],
};

/** The parts of the built-in git extension's API (version 1) read here. */
type GitRepo = { rootUri: vscode.Uri; state: { HEAD?: { commit?: string }; onDidChange: vscode.Event<void> } };
type GitApi = {
  repositories: GitRepo[];
  onDidOpenRepository: vscode.Event<GitRepo>;
  onDidCloseRepository: vscode.Event<GitRepo>;
  getRepository(uri: vscode.Uri): GitRepo | null;
};

let controller: Controller | null = null;

export async function activate(context: vscode.ExtensionContext, deps: Deps = realDeps): Promise<void> {
  if (deps.platform === "win32") {
    void vscode.window.showInformationMessage(WINDOWS_MESSAGE);
    return;
  }
  controller = new Controller(context, deps);
  await controller.start();
}

export async function deactivate(): Promise<void> {
  const c = controller;
  controller = null;
  await c?.dispose();
}

/**
 * The flags `bridgewatch log` is read with: `bridgewatch.logLines` lines (0 for every line),
 * and `--styles` for the colours unless `bridgewatch.logColours` is false.
 */
export function logArgs(c: { get<T>(key: string, fallback: T): T }): string[] {
  const n = c.get<unknown>("logLines", 2000);
  const lines = typeof n === "number" && Number.isFinite(n) && n >= 1 ? Math.min(100_000, Math.round(n)) : 2000;
  const read = n === 0 ? ["--all"] : ["--lines", String(lines)];
  return c.get<unknown>("logColours", true) === false ? read : [...read, "--styles"];
}

/** `--account <name>`, so a write or a log uses the watch's account where several share a host. A CLI that does not name it finds one by the host. */
function asAccount(account: string | null): string[] {
  return account === null ? [] : ["--account", account];
}

/** What a click on the status bar does: `bridgewatch.statusBarClick`. */
function statusClick(): { command: string; hint: string } {
  return vscode.workspace.getConfiguration("bridgewatch").get<string>("statusBarClick", "actions") === "view"
    ? { command: "bridgewatch.showWatches", hint: "Click to show the watches." }
    : { command: "bridgewatch.pipelineActions", hint: "Click for pipeline actions." };
}

function settings(): Settings {
  const c = vscode.workspace.getConfiguration("bridgewatch");
  return { cliPath: c.get<string>("cliPath", ""), configPath: c.get<string>("configPath", "") };
}

/** The CLI path the person set, or null for "find it on PATH". */
function configuredCli(): string | null {
  return settings().cliPath.trim() || null;
}

function missing(): Problem {
  return { kind: "missing", configured: configuredCli() };
}

type Show = (text: string, ...actions: string[]) => Thenable<string | undefined>;

/** A message with actions, each with what it does; the chosen one runs. */
async function offer(show: Show, text: string, actions: [string, () => unknown][]): Promise<void> {
  const pick = await show(text, ...actions.map(([title]) => title));
  const chosen = actions.find(([title]) => title === pick);
  if (chosen !== undefined) await chosen[1]();
}

const openUrl = (url: string) => () => vscode.env.openExternal(vscode.Uri.parse(url));

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

type Placed = ConfigProblem & { line: number };

/** A `config validate` problem where the CLI placed it: its 1-based line and column, 0-based here. */
export function diagnostic(p: Placed): vscode.Diagnostic {
  const line = Math.max(0, p.line - 1);
  const column = Math.max(0, (p.column ?? 1) - 1);
  const d = new vscode.Diagnostic(
    new vscode.Range(line, column, line, column),
    p.path === "" ? p.message : `${p.path}: ${p.message}`,
    p.severity === "error" ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning,
  );
  d.source = "bridgewatch";
  return d;
}

/** Only web pages are opened, never a `file:` or `command:` URI a snapshot might carry. */
export function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

/**
 * Whether a link is on one of these origins (scheme, host and port), its account's own: see
 * {@link originsOf}. The links come from the provider's API, so a page elsewhere is somebody
 * else's choice. One carrying credentials is on none; null origins allow every host.
 */
export function onOrigins(url: URL, origins: string[] | null): boolean {
  if (origins === null) return true;
  return url.username === "" && url.password === "" && origins.some((o) => URL.canParse(o) && new URL(o).origin === url.origin);
}

/** `'...'` for a POSIX shell: the one place a value is typed into a terminal. */
export function shellQuote(s: string): string {
  return `'${s.replaceAll("'", `'\\''`)}'`;
}

/**
 * The config file a CLI the extension spawns reads, as an absolute path, so a terminal
 * reads the same file whatever its directory, shell or environment: the setting, else
 * `$BRIDGEWATCH_CONFIG`, made absolute from the home directory the CLI is spawned in with
 * a leading `~/` expanded as the CLI does; else the platform default, found as the CLI's
 * `dirs` crate finds it (Windows never gets here).
 */
export function effectiveConfig(setting: string, env: (name: string) => string | undefined, home: string, platform: NodeJS.Platform): string {
  // Joined by hand, as the CLI's PathBuf::join does: path.join would fold `link/..` away,
  // where the file system follows the link.
  const under = (dir: string, rest: string) => {
    // Trailing slashes trimmed by a scan: a regex here is quadratic on a long run of them.
    let end = dir.length;
    while (end > 0 && dir[end - 1] === "/") end -= 1;
    return `${dir.slice(0, end)}/${rest}`;
  };
  const p = setting !== "" ? setting : (env("BRIDGEWATCH_CONFIG") ?? "");
  if (p !== "") return isAbsolute(p) ? p : under(home, p.startsWith("~/") ? p.slice(2) : p);
  const xdg = env("XDG_CONFIG_HOME") ?? "";
  const dir = platform === "darwin" ? under(home, "Library/Application Support") : isAbsolute(xdg) ? xdg : under(home, ".config");
  return under(dir, "bridgewatch/config.toml");
}

const SHA = /^[0-9a-f]{7,64}$/;

/** The text of a finished wait, and its severity. */
export function describeWait(r: WaitResult): { severity: "info" | "warning" | "error"; text: string } {
  const sha7 = r.sha.slice(0, 7);
  const watch = r.name ?? r.watch;
  if (r.timed_out) return { severity: "warning", text: `Stopped waiting for ${sha7} on ${watch}: ${r.reason ?? "the timeout ran out"}.` };
  if (r.state === null || r.pipeline === null) return { severity: "warning", text: `No verdict for ${sha7} on ${watch}: ${r.reason ?? "no pipeline"}.` };
  const words = LOOKS[r.state].words;
  const first = r.state === "failed" || r.state === "deployed_with_failure" ? firstFailure(r.pipeline) : undefined;
  const failing = first === undefined ? "" : `. First failure: ${first.job.name}${first.job.failure === null ? "" : `: ${first.job.failure}`}`;
  const why = r.state === "unknown" && r.reason !== null ? `: ${r.reason}` : "";
  const text = `${sha7} on ${watch}: ${words}${why}${failing}`;
  if (r.state === "failed") return { severity: "error", text };
  if (r.state === "deployed_with_failure" || r.state === "canceled" || r.state === "unknown") return { severity: "warning", text };
  return { severity: "info", text };
}

/** Ask for one of `watches`, each by its name with the id beside it, or by its id when it has none. */
async function pickWatch(watches: WatchView[], placeHolder: string): Promise<WatchView | undefined> {
  const items = watches.map((watch) => ({ label: watchLabel(watch), ...(watch.name === null ? {} : { description: watch.id }), watch }));
  return (await vscode.window.showQuickPick(items, { placeHolder }))?.watch;
}

/** The first failing line a failure notification names, from the snapshot or the body. */
export function failureText(n: Notification, s: Snapshot | null): { text: string; jobUrl: string | null; jobName: string | null } {
  const p = s === null ? undefined : findPipeline(s, n.watch, n.pipeline_id);
  const first = p === undefined ? undefined : firstFailure(p);
  if (first !== undefined && first.job.failure !== null) {
    return { text: `${n.title}: ${first.job.name}: ${first.job.failure}`, jobUrl: first.job.web_url, jobName: first.job.name };
  }
  // The CLI's default body: the summary line, then the first failing line.
  const lines = n.body.split("\n").map((l) => l.trim()).filter((l) => l !== "");
  const detail = lines.length > 1 ? lines[1] : (lines[0] ?? "");
  return {
    text: detail === "" ? n.title : `${n.title}: ${detail}`,
    jobUrl: first?.job.web_url ?? null,
    jobName: first?.job.name ?? null,
  };
}

class Controller {
  private readonly output: vscode.LogOutputChannel;
  private readonly status: vscode.StatusBarItem;
  private readonly provider = new WatchesProvider();
  private readonly watcher: Watcher;
  private snapshot: Snapshot | null = null;
  /** When {@link snapshot} arrived, so an estimate ticks from the local clock between snapshots. */
  private received = 0;
  /** The status bar shows the snapshot (not a problem or "starting"), so a tick may redraw it. */
  private barFromSnapshot = false;
  private tick: unknown = null;
  /** Notifications other than token warnings are dropped until this time (ms); Infinity until resumed. */
  private pausedUntil = 0;
  private pauseTimer: unknown = null;
  /** Job and pipeline URLs with a write in flight: one request per target however often it is clicked. */
  private readonly busy = new Set<string>();
  /** Logs whose first read is on its way, by config, account and job page: a second open waits for it. */
  private readonly opening = new Map<string, Promise<boolean>>();
  /** The commits checked out in the workspace's repositories, each with its folder's name when there are several. */
  private heads = new Map<string, string | null>();
  /** The git extension's API once following it, and the listener on each repository's state. */
  private git: GitApi | null = null;
  private readonly repoListeners = new Map<GitRepo, vscode.Disposable>();
  /** What the status bar shows, without the pause line, so pausing can redraw it. */
  private bar: StatusBarView = STARTING;
  /**
   * `bridgewatch.configPath` as the current watch was started with it, and the file that
   * names (see {@link configFor}); then as the run that printed the snapshot on show
   * started with it. An action on what a run reported (Open Log, the Wait picker, a
   * sign-in prompt) uses that run's config, not one set since.
   */
  private watchSetting = "";
  private watchConfig = "";
  private snapshotSetting = "";
  /** The last problem announced in a notification, so a restart loop does not nag. */
  private announced: string | null = null;
  private readonly disposables: vscode.Disposable[] = [];
  /** The one-shot runs in flight (a wait, a log, git), stopped with the extension. */
  private readonly runs = new Set<ChildProcess>();
  private disposed = false;
  private readonly timers: Timers;
  private readonly logs: LogDocuments;
  /** The config file's problems, from **Validate Configuration**, and the file they are on. */
  private readonly diagnostics: vscode.DiagnosticCollection;
  private checked: vscode.Uri | null = null;
  /** A validation is running; and whether another was asked for meanwhile (quiet, or not). */
  private checking = false;
  private checkAgain: boolean | null = null;

  constructor(
    context: vscode.ExtensionContext,
    private readonly deps: Deps,
  ) {
    this.timers = deps.timers ?? realTimers;
    this.output = vscode.window.createOutputChannel("Bridgewatch", { log: true });
    this.status = vscode.window.createStatusBarItem("bridgewatch.status", vscode.StatusBarAlignment.Left, 10);
    this.status.name = "Bridgewatch";
    this.status.command = statusClick().command;
    this.show(STARTING);
    this.status.show();
    this.logs = new LogDocuments({
      read: async (url, source) => {
        const r = await this.readTail(url, source);
        return "lines" in r ? { ok: true, tail: r } : { ok: false, message: r.problem.kind === "missing" ? "bridgewatch CLI not found" : r.problem.message };
      },
      live: (url) => {
        const j = this.snapshot === null ? undefined : findJob(this.snapshot, url);
        return j === undefined ? null : j.class === "live";
      },
      browse: (url, origins) => this.openInBrowser(url, origins),
      seconds: () => followSeconds(vscode.workspace.getConfiguration("bridgewatch").get<unknown>("followLogSeconds", 5)),
      timers: this.timers,
    });
    this.watcher = new Watcher({
      spawner: deps.spawner,
      resolve: () => this.resolve(),
      args: () => {
        this.watchSetting = settings().configPath.trim();
        this.watchConfig = this.configFor(this.watchSetting);
        return withConfig({ ...settings(), configPath: this.watchSetting }, ["watch", "--json"]);
      },
      configured: configuredCli,
      timers: this.timers,
      events: {
        snapshot: (s) => this.onSnapshot(s),
        notify: (n, context) => void this.onNotify(n, context),
        // The watch has stopped answering: the view keeps its last snapshot, but its times stop moving.
        problem: (p) => {
          this.stopTicking();
          this.onProblem(p);
        },
        log: (line) => this.output.info(line),
      },
    });
    const tree = vscode.window.createTreeView("bridgewatch.watches", { treeDataProvider: this.provider, showCollapseAll: true });
    this.diagnostics = vscode.languages.createDiagnosticCollection("bridgewatch");
    this.disposables.push(
      this.diagnostics,
      this.output,
      this.status,
      this.provider,
      this.logs,
      tree,
      vscode.commands.registerCommand("bridgewatch.showWatches", () => vscode.commands.executeCommand("bridgewatch.watches.focus")),
      vscode.commands.registerCommand("bridgewatch.restart", () => this.restart()),
      vscode.commands.registerCommand("bridgewatch.expandAll", () => this.provider.expandAll(tree)),
      vscode.commands.registerCommand("bridgewatch.showOutput", () => this.output.show()),
      vscode.commands.registerCommand("bridgewatch.openInBrowser", (node?: Node) => this.openInBrowser(node?.url ?? null, originsOf(this.snapshot, node?.account ?? null))),
      vscode.commands.registerCommand("bridgewatch.openLog", (node?: Node) => {
        // A job that never started has no log: say so rather than ask the provider.
        if (node?.job?.ran === false) return vscode.window.showInformationMessage(`${node.job.name} has not run, so it has no log yet.`);
        // A GitHub step opens its job's log, at the step's section when the log has one.
        if (node?.step !== undefined) return this.openLog(node.jobUrl, node.step.job, this.source(node.account), node.step.name);
        return this.openLog(node?.jobUrl ?? null, node?.label ?? null, this.source(node?.account ?? null));
      }),
      vscode.commands.registerCommand("bridgewatch.waitForHead", () => this.waitForHead()),
      vscode.commands.registerCommand("bridgewatch.pipelineActions", () => this.pipelineActions()),
      vscode.commands.registerCommand("bridgewatch.retryJob", (node?: Node) => this.jobAction("retry", node)),
      vscode.commands.registerCommand("bridgewatch.playJob", (node?: Node) => this.jobAction("play", node)),
      vscode.commands.registerCommand("bridgewatch.cancelJob", (node?: Node) => this.jobAction("cancel", node)),
      vscode.commands.registerCommand("bridgewatch.cancelPipeline", (node?: Node) => this.pipelineWrite("cancel", node)),
      vscode.commands.registerCommand("bridgewatch.retryFailedJobs", (node?: Node) => this.pipelineWrite("retry", node)),
      vscode.commands.registerCommand("bridgewatch.copyFailure", (node?: Node) => this.copyFailure(node)),
      vscode.commands.registerCommand("bridgewatch.pauseNotifications", () => this.pauseNotifications()),
      vscode.commands.registerCommand("bridgewatch.resumeNotifications", () => this.setPause(0)),
      vscode.commands.registerCommand("bridgewatch.openConfiguration", () => this.openConfiguration(this.configFor(settings().configPath.trim()))),
      vscode.commands.registerCommand("bridgewatch.validateConfiguration", () => this.validateConfiguration(false)),
      // Saving the file checked, or the one the runs read, checks it again, quietly.
      vscode.workspace.onDidSaveTextDocument((doc) => {
        const saved = doc.uri.toString();
        if (doc.uri.scheme !== "file") return;
        if (saved === this.checked?.toString() || doc.uri.fsPath === this.configFor(settings().configPath.trim())) void this.validateConfiguration(true);
      }),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration("bridgewatch.cliPath") || e.affectsConfiguration("bridgewatch.configPath")) void this.restart();
        if (e.affectsConfiguration("bridgewatch.statusBarClick")) {
          this.status.command = statusClick().command;
          if (this.barFromSnapshot) this.showSnapshotBar();
        }
      }),
    );
    context.subscriptions.push({ dispose: () => void this.dispose() });
    // The checked-out commit is read from the workspace's git repositories: only once the
    // workspace is trusted, as Wait for This Commit.
    if (vscode.workspace.isTrusted) void this.followGit();
    else this.disposables.push(vscode.workspace.onDidGrantWorkspaceTrust(() => void this.followGit()));
  }

  /**
   * Follow HEAD of every repository the git extension opens, so a pipeline of the commit
   * checked out is marked in the view and the status bar. It reads the git extension's
   * state and nothing else: no request is made for a commit no watch already lists.
   */
  private async followGit(): Promise<void> {
    const ext = vscode.extensions.getExtension<{ getAPI(v: 1): GitApi }>("vscode.git");
    if (ext === undefined) return;
    let api: GitApi;
    try {
      api = (ext.isActive ? ext.exports : await ext.activate()).getAPI(1);
    } catch (e) {
      this.output.warn(`the git extension did not answer: ${(e as Error).message}`);
      return;
    }
    if (this.disposed) return;
    this.git = api;
    this.disposables.push(
      api.onDidOpenRepository((r) => this.followRepo(r)),
      api.onDidCloseRepository((r) => {
        this.repoListeners.get(r)?.dispose();
        this.repoListeners.delete(r);
        this.readHeads();
      }),
      { dispose: () => this.repoListeners.forEach((l) => l.dispose()) },
    );
    for (const r of api.repositories) this.followRepo(r);
  }

  private followRepo(r: GitRepo): void {
    if (!this.repoListeners.has(r)) this.repoListeners.set(r, r.state.onDidChange(() => this.readHeads()));
    this.readHeads();
  }

  /** HEAD of each open repository; redraws only when the set changed. */
  private readHeads(): void {
    const several = (vscode.workspace.workspaceFolders ?? []).length > 1;
    const heads = new Map<string, string | null>();
    for (const r of (this.git as GitApi).repositories) {
      const sha = r.state.HEAD?.commit?.toLowerCase();
      if (sha === undefined || !SHA.test(sha)) continue;
      heads.set(sha, several ? (vscode.workspace.getWorkspaceFolder(r.rootUri)?.name ?? basename(r.rootUri.fsPath)) : null);
    }
    if (JSON.stringify([...heads]) === JSON.stringify([...this.heads])) return;
    this.heads = heads;
    if (this.snapshot !== null) this.drawTree();
    if (this.barFromSnapshot) this.showSnapshotBar();
  }

  async start(): Promise<void> {
    await this.watcher.start();
  }

  async restart(): Promise<void> {
    this.announced = null;
    this.barFromSnapshot = false;
    this.stopTicking();
    this.show(STARTING);
    await this.watcher.start();
  }

  async dispose(): Promise<void> {
    this.disposed = true;
    this.stopTicking();
    if (this.pauseTimer !== null) this.timers.clear(this.pauseTimer);
    await Promise.all([this.watcher.stop(), ...[...this.runs].map((c) => terminate(c, this.timers))]);
    for (const d of this.disposables.splice(0)) d.dispose();
  }

  /** {@link runOnce}, tracked so that deactivating stops it. */
  private run(file: string, args: string[]): Run {
    const run = runOnce(this.deps.spawner, file, args);
    this.runs.add(run.child);
    const forget = () => void this.runs.delete(run.child);
    run.done.then(forget, forget);
    // A command that was still waiting (on a prompt, or on finding the CLI) when the
    // extension was deactivated: its run is stopped as soon as it starts.
    if (this.disposed) void terminate(run.child, this.timers);
    return run;
  }

  /**
   * The config file a run given `setting` reads. Taken as each run starts and handed to
   * {@link announce} with what that run reports, so a sign-in prompt names the file of
   * the run that asked for it, not one set since.
   */
  private configFor(setting: string): string {
    return effectiveConfig(setting, this.deps.env, homedir(), this.deps.platform);
  }

  private resolve(): Promise<string | null> {
    return resolveCli(settings().cliPath, this.deps.pathEnv(), this.deps.extraDirs);
  }

  private show(v: StatusBarView): void {
    this.bar = v;
    this.status.text = v.text;
    const until = this.pausedUntil;
    const paused = !this.paused() ? "" : until === Number.POSITIVE_INFINITY ? "until you resume them" : `until ${new Date(until).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
    this.status.tooltip = paused === "" ? v.tooltip : `${v.tooltip}\n\nNotifications are paused ${paused}.`;
    this.status.backgroundColor = v.background === null ? undefined : new vscode.ThemeColor(`statusBarItem.${v.background}Background`);
  }

  private paused(): boolean {
    return this.deps.now() < this.pausedUntil;
  }

  /** Pause until `until` (ms; Infinity until resumed, 0 to resume), like the tray's pause. */
  private setPause(until: number): void {
    if (this.pauseTimer !== null) this.timers.clear(this.pauseTimer);
    this.pauseTimer = null;
    this.pausedUntil = until;
    if (Number.isFinite(until) && until > 0) this.pauseTimer = this.timers.set(() => this.setPause(0), until - this.deps.now());
    void vscode.commands.executeCommand("setContext", "bridgewatch.notificationsPaused", until > 0);
    this.show(this.bar);
  }

  private async pauseNotifications(): Promise<void> {
    const hour = "For 1 hour";
    const pick = await vscode.window.showQuickPick([hour, "Until I resume them"], { placeHolder: "Pause Bridgewatch notifications (token warnings still show)" });
    if (pick === undefined) return;
    this.setPause(pick === hour ? this.deps.now() + PAUSE_MS : Number.POSITIVE_INFINITY);
  }

  private onSnapshot(s: Snapshot): void {
    this.snapshot = s;
    this.received = this.deps.now();
    // Only the current run's snapshots reach here, and the next run's setting is taken
    // only once this one has closed.
    this.snapshotSetting = this.watchSetting;
    this.drawTree(this.received);
    this.stopTicking();
    if (ticks(s)) this.startTicking();
    // A watch that cannot sign in still produces a snapshot: its error says so.
    const signIn = s.watches.map((w) => (w.error === null ? null : signInProblem(w.error))).find((p) => p !== null) ?? null;
    if (signIn !== null) {
      this.onProblem(signIn);
      return;
    }
    this.announced = null;
    this.barFromSnapshot = true;
    this.showSnapshotBar(this.received);
  }

  /**
   * Redraw every {@link TICK_MS} from the last snapshot and the clock, while it holds a time
   * that moves; the next snapshot decides again, so a settled row stops the ticking.
   */
  private startTicking(): void {
    this.tick = this.timers.set(() => {
      const now = this.deps.now();
      this.drawTree(now);
      if (this.barFromSnapshot) this.showSnapshotBar(now);
      this.startTicking();
    }, TICK_MS);
  }

  /** The view from the last snapshot, the clock, the writes in flight and the checked-out commits. Only called once a snapshot has arrived. */
  private drawTree(now: number = this.deps.now()): void {
    this.provider.set(buildTree(this.snapshot as Snapshot, now, { received: this.received, busy: this.busy, heads: this.heads }));
  }

  /** The status bar from the last snapshot. Only called once a snapshot has arrived. */
  private showSnapshotBar(now: number = this.deps.now()): void {
    this.show(statusBar(this.snapshot as Snapshot, now, { received: this.received, hint: statusClick().hint, heads: this.heads }));
  }

  /**
   * Every write: asked first in a modal naming what it acts on, then the CLI's own
   * subcommand with `--yes`, with the config of the run that reported the target. `--yes`
   * skips the CLI's own question, which is why this one is asked; the CLI's
   * `actions = true` check stays the safety net. The extension sends nothing itself. One
   * write per target (`key`, its page) at a time, with a spinner on its node meanwhile.
   */
  private async write(key: string, question: string, verb: string, args: string[], quiet: string, watch: string, still: { what: string; is: (n: Node) => boolean }): Promise<void> {
    if (this.busy.has(key)) return;
    const setting = this.snapshotSetting;
    const pick = await vscode.window.showWarningMessage(question, { modal: true }, verb);
    // Another click may have sent it while this one was asking.
    if (pick !== verb || this.disposed || this.busy.has(key)) return;
    // A snapshot that came while the question was open decides: the job may have finished,
    // started or lost its account's `actions`, and then the answer is to a question that no
    // longer stands.
    if (!this.inTree(still.is)) {
      void vscode.window.showInformationMessage(`Bridgewatch: nothing was sent: ${still.what} changed while you were asked. Look again, and try once more if it still applies.`);
      return;
    }
    this.busy.add(key);
    this.drawTree();
    let result;
    try {
      const file = await this.resolve();
      if (file === null) return this.onProblem(missing());
      this.output.info(`${args[0]}: ${args.slice(1, -1).join(" ")}`);
      result = await this.run(file, withConfig({ ...settings(), configPath: setting }, args)).done;
    } catch (e) {
      if (this.disposed) return;
      return this.onProblem(isMissing(e as NodeJS.ErrnoException) ? missing() : { kind: "failed", code: null, message: (e as Error).message });
    } finally {
      this.busy.delete(key);
      if (!this.disposed) this.drawTree();
    }
    if (this.disposed) return;
    if (result.code === EXIT.OK) {
      // The next snapshot shows the new state; the watch is not restarted.
      const said = result.stdout.trim().split("\n")[0];
      void vscode.window.showInformationMessage(`Bridgewatch: ${said === "" ? quiet : said}.`);
      return;
    }
    const p = classifyExit(result.code, result.stderr);
    this.output.warn(p.message);
    if (result.code === EXIT.CONFIG && /running jobs is switched off/.test(result.stderr)) {
      return offer(vscode.window.showWarningMessage, `Bridgewatch: the account of ${watch} does not allow retry, play or cancel. Set actions = true on it to allow them.`, [["Setup Guide", openUrl(ACTIONS_URL)]]);
    }
    return this.announce(p, this.configFor(setting));
  }

  /** Retry, Play or Cancel a job: `bridgewatch retry|play|cancel <job-url> --yes`, after {@link write}'s modal. */
  async jobAction(action: JobAction, node?: Node): Promise<void> {
    if (node === undefined || node.job === null || node.jobUrl === null || !node.job[action]) return;
    const { job, jobUrl: url, account } = node;
    const verb = { retry: "Retry", play: "Play", cancel: "Cancel Job" }[action];
    const done = { retry: "retried", play: "started", cancel: "canceled" }[action];
    const is = (n: Node): boolean => n.jobUrl === url && n.account === account && n.job !== null && n.job[action];
    // GitHub cancels a whole run, not one job: a cancel of any of its jobs is the run's write,
    // in flight once with its Cancel Pipeline.
    const key = action === "cancel" && job.provider === "github" ? writeKey(url) : url;
    return this.write(key, confirmText(action, job.name, job.where, job.watch, job.provider), verb, [action, url, ...asAccount(account), "--yes"], `${done} ${job.name}`, job.watch, { what: job.name, is });
  }

  /**
   * Cancel a pipeline, or retry its failed jobs: `bridgewatch cancel <pipeline-url> --yes`
   * or `bridgewatch retry <pipeline-url> --failed --yes`, after {@link write}'s modal.
   * A child pipeline is its own node, though GitLab may cancel it with its parent.
   */
  async pipelineWrite(action: PipelineWrite, node?: Node): Promise<void> {
    if (node === undefined || node.pipeline === null || !node.pipeline[action]) return;
    const { pipeline: p, account } = node;
    const cancel = action === "cancel";
    const as = asAccount(account);
    const args = cancel ? ["cancel", p.url, ...as, "--yes"] : ["retry", p.url, "--failed", ...as, "--yes"];
    const quiet = cancel ? `canceled ${p.label}` : `retrying the ${retriedJobs(p.provider)} of ${p.label}`;
    const is = (n: Node): boolean => n.pipeline !== null && n.account === account && n.pipeline.url === p.url && n.pipeline[action];
    return this.write(writeKey(p.url), pipelineConfirmText(action, p.label, p.watch, p.children, p.provider), cancel ? "Cancel Pipeline" : "Retry Failed Jobs", args, quiet, p.watch, { what: p.label, is });
  }

  /** Whether the view as it is now has a node `is` accepts. */
  private inTree(is: (n: Node) => boolean): boolean {
    const any = (nodes: Node[]): boolean => nodes.some((n) => is(n) || any(n.children));
    return any(this.provider.getChildren());
  }

  /** The node a watch's subtree draws for its pipeline `id`, which carries what its writes need. */
  private pipelineNodeFor(watchId: string, id: number): Node | undefined {
    return this.provider
      .getChildren()
      .find((n) => n.id === `watch:${watchId}`)
      ?.children.find((n) => n.id === `watch:${watchId}/pipeline:${id}`);
  }

  /** The job node a watch's subtree draws for a job page, which carries what Retry needs. */
  private jobNodeFor(watchId: string, url: string): Node | undefined {
    const walk = (nodes: Node[]): Node | undefined => {
      for (const n of nodes) {
        const found = n.job !== null && n.jobUrl === url ? n : walk(n.children);
        if (found !== undefined) return found;
      }
      return undefined;
    };
    return walk(this.provider.getChildren().filter((n) => n.id === `watch:${watchId}`));
  }

  /**
   * **Pipeline Actions**, what a click on the status bar opens: for the primary watch (asking
   * which when there are several), its newest pipeline's page, and when that failed, the
   * first failure's log and its retry; then Wait for This Commit, Show Watches and Restart.
   */
  async pipelineActions(): Promise<void> {
    const s = this.snapshot;
    // The config of the run that made this snapshot: the log below is read with it, even
    // when a new run's snapshot lands while a pick is open.
    const setting = this.snapshotSetting;
    const primaries = s === null ? [] : primaryWatches(s);
    const candidates = primaries.length > 0 || s === null ? primaries : s.watches;
    let w: WatchView | undefined = candidates[0];
    if (candidates.length > 1) {
      w = await pickWatch(candidates, "Pipeline actions for which watch?");
      if (w === undefined) return;
    }
    const row = w === undefined ? undefined : newestRow(w);
    const failed = row !== undefined && (row.state === "failed" || row.state === "deployed_with_failure") ? firstFailure(row) : undefined;
    const url = failed?.job.web_url ?? null;
    const node = url === null ? undefined : this.jobNodeFor((w as WatchView).id, url);
    const rowNode = row === undefined ? undefined : this.pipelineNodeFor((w as WatchView).id, row.id);
    const items = pipelineActions({
      row:
        row === undefined
          ? null
          : { number: `#${row.iid ?? row.id}`, url: row.web_url, detail: rowWhere(row, this.deps.now()), cancel: rowNode?.pipeline?.cancel === true, retryFailed: rowNode?.pipeline?.retry === true },
      failure: failed === undefined ? null : { name: failed.job.name, line: failed.job.failure, url, retry: node?.job?.retry === true },
      trusted: vscode.workspace.isTrusted,
    });
    const pick = await vscode.window.showQuickPick(items, { placeHolder: w === undefined ? "Bridgewatch" : `${watchLabel(w)}: ${LOOKS[w.icon_state ?? row?.state ?? "unknown"].words}` });
    // Each item is offered only when what it needs is there: a failure for the log and the
    // retry, a row with a page for the browser.
    if (pick !== undefined) await this.runPipelineAction(pick, failed as FailedJob, row as PipelineView, node, rowNode, { setting, account: w?.account ?? null, origins: originsOf(s, w?.account ?? null) });
  }

  private runPipelineAction(pick: PipelineAction, failed: FailedJob, row: PipelineView, node: Node | undefined, rowNode: Node | undefined, source: LogSource): Promise<unknown> {
    switch (pick.action) {
      case "log":
        return this.openLog(failed.job.web_url, failed.job.name, source);
      case "retry":
        return this.jobAction("retry", node);
      case "cancelPipeline":
        return this.pipelineWrite("cancel", rowNode);
      case "retryFailed":
        return this.pipelineWrite("retry", rowNode);
      case "open":
        return this.openInBrowser(row.web_url, source.origins);
      case "wait":
        return this.waitForHead();
      case "show":
        return Promise.resolve(vscode.commands.executeCommand("bridgewatch.showWatches"));
      case "restart":
        return this.restart();
    }
  }

  /** The tray's "Copy failure as Markdown", onto the clipboard. */
  async copyFailure(node?: Node): Promise<void> {
    const job = node?.job ?? null;
    if (job === null || job.markdown === null) return;
    await vscode.env.clipboard.writeText(job.markdown);
    void vscode.window.showInformationMessage(`Copied the failure of ${job.name} as Markdown.`);
  }

  private stopTicking(): void {
    if (this.tick !== null) this.timers.clear(this.tick);
    this.tick = null;
  }

  private onProblem(p: Problem, config: string = this.watchConfig): void {
    this.barFromSnapshot = false;
    this.show(problemStatusBar(p));
    this.output.warn(p.kind === "missing" ? "bridgewatch CLI not found" : p.message);
    // A failure the watcher retries on its own is in the output and the status bar; a
    // notification is for what needs the person.
    if (p.kind === "failed") return;
    const key = JSON.stringify(p);
    if (key === this.announced) return;
    this.announced = key;
    void this.announce(p, config);
  }

  /** Tell the person what is wrong and offer the one thing that fixes it. */
  async announce(p: Problem, config: string): Promise<void> {
    const w = vscode.window;
    switch (p.kind) {
      case "missing":
        return offer(
          w.showErrorMessage,
          p.configured === null
            ? "Bridgewatch needs the bridgewatch CLI, and there is none on your PATH. Install it (npm install -g bridgewatch, or see the install guide), or set bridgewatch.cliPath."
            : `bridgewatch.cliPath is ${p.configured}, which is not an executable file. Fix the setting, or clear it to use bridgewatch from your PATH.`,
          [
            ["Install Guide", openUrl(INSTALL_URL)],
            ["Open Settings", () => vscode.commands.executeCommand("workbench.action.openSettings", "bridgewatch.cliPath")],
          ],
        );
      case "not_signed_in": {
        const account = p.account;
        const terminal: [string, () => unknown][] = account === null ? [] : [["Sign In in a Terminal", () => this.signInTerminal(account, config)]];
        return offer(w.showWarningMessage, `Bridgewatch: ${p.message}`, [...terminal, ["How to Sign In", openUrl(SIGN_IN_URL)]]);
      }
      case "config":
        return offer(w.showErrorMessage, `Bridgewatch could not load its configuration. ${p.message}`, [
          ["Open Configuration", () => this.openConfiguration(config)],
          ["Setup Guide", openUrl(SETUP_URL)],
          ["Show Output", () => this.output.show()],
          ["Restart", () => this.restart()],
        ]);
      case "failed":
        return offer(w.showErrorMessage, `Bridgewatch: ${p.message}`, [["Show Output", () => this.output.show()]]);
    }
  }

  /**
   * **Open Configuration**: the file the runs read, in an editor. A file that is not there
   * is not created: the setup guide is offered instead, as `bridgewatch init` writes one.
   */
  async openConfiguration(path: string): Promise<void> {
    let doc: vscode.TextDocument;
    try {
      doc = await vscode.workspace.openTextDocument(vscode.Uri.file(path));
    } catch {
      return offer(vscode.window.showWarningMessage, `Bridgewatch: there is no configuration file at ${path} yet.`, [["Setup Guide", openUrl(SETUP_URL)]]);
    }
    await vscode.window.showTextDocument(doc);
  }

  /**
   * **Validate Configuration**: `bridgewatch config validate --json`, its problems in the
   * Problems panel on the file it read (a clean file clears them), and a message unless
   * `quiet` (a save). One at a time: one asked for meanwhile runs after it.
   */
  async validateConfiguration(quiet: boolean): Promise<void> {
    if (this.checking) {
      this.checkAgain = (this.checkAgain ?? true) && quiet;
      return;
    }
    this.checking = true;
    try {
      await this.validateOnce(quiet);
    } finally {
      this.checking = false;
    }
    const again = this.checkAgain;
    this.checkAgain = null;
    if (again !== null && !this.disposed) await this.validateConfiguration(again);
  }

  private async validateOnce(quiet: boolean): Promise<void> {
    const setting = settings().configPath.trim();
    const file = await this.resolve();
    if (file === null) return this.onProblem(missing());
    let result;
    try {
      result = await this.run(file, withConfig({ ...settings(), configPath: setting }, ["config", "validate", "--json"])).done;
    } catch (e) {
      if (this.disposed) return;
      return this.onProblem(isMissing(e as NodeJS.ErrnoException) ? missing() : { kind: "failed", code: null, message: (e as Error).message });
    }
    if (this.disposed) return;
    let check: ConfigCheck;
    try {
      check = configCheck(JSON.parse(result.stdout));
    } catch (e) {
      // A CLI from before `--json` exits 64 and says so on stderr.
      const why = e instanceof ShapeError ? e.message : "not JSON";
      const message = result.code === EXIT.OK ? `bridgewatch config validate --json printed something unexpected (${why}).` : classifyExit(result.code, result.stderr).message;
      this.output.warn(message);
      if (!quiet) void offer(vscode.window.showErrorMessage, `Bridgewatch: ${message}`, [["Show Output", () => this.output.show()]]);
      return;
    }
    const uri = vscode.Uri.file(check.path);
    if (this.checked !== null && this.checked.toString() !== uri.toString()) this.diagnostics.delete(this.checked);
    this.checked = uri;
    // A problem with no place in the file (no file at all) goes in the message, not the panel.
    this.diagnostics.set(uri, check.problems.filter((p): p is Placed => p.line !== null).map(diagnostic));
    this.output.info(`config validate: ${check.path}: ${check.ok ? "ok" : "not usable"}, ${check.problems.length} problem(s)`);
    if (quiet) return;
    const unplaced = check.problems.find((p) => p.line === null);
    if (unplaced !== undefined) return offer(vscode.window.showErrorMessage, `Bridgewatch: ${unplaced.message}`, [["Setup Guide", openUrl(SETUP_URL)]]);
    const problems: [string, () => unknown][] = [
      ["Show Problems", () => vscode.commands.executeCommand("workbench.actions.view.problems")],
      ["Open Configuration", () => this.openConfiguration(check.path)],
    ];
    const errors = check.problems.filter((p) => p.severity === "error").length;
    const warnings = check.problems.length - errors;
    if (!check.ok) return offer(vscode.window.showErrorMessage, `Bridgewatch: ${check.path} cannot be used: ${plural(errors, "error")}, ${plural(warnings, "warning")}.`, problems);
    if (warnings > 0) return offer(vscode.window.showWarningMessage, `Bridgewatch: ${check.path} is valid, with ${plural(warnings, "warning")}.`, problems);
    void vscode.window.showInformationMessage(`Bridgewatch: ${check.path} is valid.`);
  }

  /** `bridgewatch auth login` in a terminal the person can see and answer. */
  private async signInTerminal(account: string, config: string): Promise<void> {
    const file = await this.resolve();
    if (file === null) return this.onProblem(missing());
    const args = [shellQuote(file), "--config", shellQuote(config), "auth", "login", "--account", shellQuote(account)];
    const term = vscode.window.createTerminal({ name: "Bridgewatch sign-in" });
    term.show();
    term.sendText(args.join(" "));
  }

  private async onNotify(n: Notification, context: Snapshot | null): Promise<void> {
    // A replaced watch's last notification can arrive as the extension is deactivated.
    if (this.disposed) return;
    this.output.info(`notification: ${n.kind} ${n.watch} #${n.pipeline_id}`);
    // A token or sign-in about to stop working is always said, paused or not.
    if (n.kind === "token") {
      return offer(vscode.window.showWarningMessage, `${n.title}: ${n.body.split("\n")[0]}`, [["How to Sign In", openUrl(SIGN_IN_URL)]]);
    }
    const c = vscode.workspace.getConfiguration("bridgewatch");
    const mode = notificationMode(c.get<string>("notifications", "failures"), c.get<boolean>("notifyOnFailure", true));
    // Paused: dropped, not saved up for later.
    if (mode === "off" || this.paused()) return;
    const state = context === null ? undefined : findPipeline(context, n.watch, n.pipeline_id)?.state;
    const failing = n.kind === "blocking_failure" || (n.kind === "batch" && (state === "failed" || state === "deployed_with_failure"));
    if (failing) return this.showFailure(n, context);
    // What is news is the CLI's decision; "failures" shows only the failures of it.
    if (mode === "failures") return;
    const page = n.url;
    const { origins } = this.noticeSource(n, context);
    const browser: [string, () => unknown][] = page === null ? [] : [["Open in Browser", () => this.openInBrowser(page, origins)]];
    if (n.kind === "gate_opened") {
      return offer(vscode.window.showWarningMessage, notifyText(n), [...browser, ["Show Watches", () => vscode.commands.executeCommand("bridgewatch.showWatches")]]);
    }
    return offer(vscode.window.showInformationMessage, notifyText(n), browser);
  }

  private async showFailure(n: Notification, context: Snapshot | null): Promise<void> {
    const f = failureText(n, context);
    const source = this.noticeSource(n, context);
    const page = n.url;
    const log = f.jobUrl;
    return offer(vscode.window.showErrorMessage, f.text, [
      ...(log === null ? [] : [["Open Log", () => this.openLog(log, f.jobName, source)] as [string, () => unknown]]),
      ...(page === null ? [] : [["Open in Browser", () => this.openInBrowser(page, source.origins)] as [string, () => unknown]]),
    ]);
  }

  /** What a job of the snapshot on show is read with, and where its account's pages are. */
  private source(account: string | null): LogSource {
    return { setting: this.snapshotSetting, account, origins: originsOf(this.snapshot, account) };
  }

  /**
   * The same for a notification, by its watch. The run that printed it is still the current
   * one, or the one just stopped: the next takes its setting only after this one has closed.
   */
  private noticeSource(n: Notification, context: Snapshot | null): LogSource {
    const account = context?.watches.find((w) => w.id === n.watch)?.account ?? null;
    return { setting: this.watchSetting, account, origins: originsOf(context, account) };
  }

  /** Open a page, when it is on one of `origins`: the account's whose API sent the link. */
  async openInBrowser(url: string | null, origins: string[] | null): Promise<void> {
    if (url === null || !isWebUrl(url) || !URL.canParse(url)) return;
    const page = new URL(url);
    if (!onOrigins(page, origins)) {
      void vscode.window.showWarningMessage(`Bridgewatch: not opened: ${page.host} is not the host of its watch's account.`);
      return;
    }
    await vscode.env.openExternal(vscode.Uri.parse(url));
  }

  /** `bridgewatch log <job-url> --json`, opened as a read-only document (nothing is written to disk), followed while the job runs. */
  async openLog(url: string | null, name: string | null, source: LogSource, step?: string): Promise<void> {
    if (url === null || !isWebUrl(url)) return;
    // The first read of this log is on its way: it opens the tab, so no second one.
    // Keyed by config and account too: an open under another one reads with its own.
    const pending = `${source.setting}\n${source.account ?? ""}\n${url}`;
    const first = this.opening.get(pending);
    if (first !== undefined) {
      if ((await first) && step !== undefined) this.logs.reveal(url, step);
      return;
    }
    // A follow read is on its way: it brings the tab up to date, and the step is
    // revealed again once it is shown.
    if (await this.logs.showReading(url, source)) {
      if (step !== undefined) this.logs.reveal(url, step);
      return;
    }
    const opened = this.openFirst(url, name, source);
    this.opening.set(pending, opened);
    const shown = await opened.finally(() => this.opening.delete(pending));
    if (shown && step !== undefined) this.logs.reveal(url, step);
  }

  /** The read that opens a log's tab; true once the tab shows it. */
  private async openFirst(url: string, name: string | null, source: LogSource): Promise<boolean> {
    const r = await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: "Bridgewatch: reading the log" }, () => this.readTail(url, source));
    if (this.disposed) return false;
    if (!("lines" in r)) {
      if (r.bar) this.onProblem(r.problem);
      else void this.announce(r.problem, this.configFor(source.setting));
      return false;
    }
    await this.logs.open(url, name ?? "job", source, r);
    return true;
  }

  /**
   * One `bridgewatch log --json`. A problem with the CLI itself (none found, one that
   * would not start) is `bar`: it is the status bar's to show, as the watcher's are.
   */
  private async readTail(url: string, source: LogSource): Promise<LogTail | { problem: Problem; bar: boolean }> {
    const file = await this.resolve();
    if (file === null) return { problem: missing(), bar: true };
    const read = (extra: string[]) => this.run(file, withConfig({ ...settings(), configPath: source.setting }, ["log", url, ...asAccount(source.account), "--json", ...extra])).done;
    const extra = logArgs(vscode.workspace.getConfiguration("bridgewatch"));
    let result;
    try {
      result = await read(extra);
      // A CLI from before `--lines` says it does not know the flag: read the tail it does know.
      if (result.code === EXIT.USAGE && extra.length > 0) result = await read([]);
    } catch (e) {
      return { problem: isMissing(e as NodeJS.ErrnoException) ? missing() : { kind: "failed", code: null, message: (e as Error).message }, bar: true };
    }
    if (result.code !== EXIT.OK) {
      const p = classifyExit(result.code, result.stderr);
      this.output.warn(p.message);
      return { problem: p, bar: false };
    }
    try {
      return logTail(JSON.parse(result.stdout));
    } catch (e) {
      const why = e instanceof ShapeError ? e.message : "not JSON";
      return { problem: { kind: "failed", code: EXIT.OK, message: `bridgewatch log --json printed something unexpected (${why}).` }, bar: false };
    }
  }

  /** The commit to wait for: HEAD of the folder in front, from the git extension or git. */
  private async headSha(folder: vscode.WorkspaceFolder): Promise<string | null> {
    type Repo = { rootUri: vscode.Uri; state: { HEAD?: { commit?: string } } };
    type GitApi = { getRepository(uri: vscode.Uri): Repo | null };
    const git = vscode.extensions.getExtension<{ getAPI(v: 1): GitApi }>("vscode.git");
    if (git !== undefined) {
      try {
        const api = (git.isActive ? git.exports : await git.activate()).getAPI(1);
        const commit = api.getRepository(folder.uri)?.state.HEAD?.commit;
        if (commit !== undefined && SHA.test(commit)) return commit;
      } catch (e) {
        this.output.warn(`the git extension did not answer: ${(e as Error).message}`);
      }
    }
    try {
      const r = await this.run("git", ["-C", folder.uri.fsPath, "rev-parse", "--verify", "HEAD"]).done;
      const sha = r.stdout.trim().toLowerCase();
      return r.code === 0 && SHA.test(sha) ? sha : null;
    } catch {
      return null;
    }
  }

  private async pickFolder(): Promise<vscode.WorkspaceFolder | undefined> {
    const folders = vscode.workspace.workspaceFolders ?? [];
    const active = vscode.window.activeTextEditor?.document.uri;
    const front = active === undefined ? undefined : vscode.workspace.getWorkspaceFolder(active);
    if (front !== undefined) return front;
    if (folders.length <= 1) return folders[0];
    return vscode.window.showWorkspaceFolderPick({ placeHolder: "Wait for the commit checked out in which folder?" });
  }

  async waitForHead(): Promise<void> {
    if (!vscode.workspace.isTrusted) {
      void vscode.window.showWarningMessage("Wait for This Commit reads the workspace's git repository, so it is off until you trust this workspace.");
      return;
    }
    const folder = await this.pickFolder();
    if (folder === undefined) {
      void vscode.window.showInformationMessage("Open a folder with a git repository to wait for its commit.");
      return;
    }
    const sha = await this.headSha(folder);
    if (sha === null) {
      void vscode.window.showWarningMessage(`${folder.name} has no git commit to wait for.`);
      return;
    }
    let watch: string | undefined;
    // The watches offered are the snapshot's, so the wait runs with the config it came from.
    const setting = this.snapshot === null ? settings().configPath.trim() : this.snapshotSetting;
    const candidates = this.snapshot === null ? [] : waitCandidates(this.snapshot);
    if (candidates.length > 0) {
      watch = (await pickWatch(candidates, `Which watch carries ${sha.slice(0, 7)}?`))?.id;
      if (watch === undefined) return;
    }
    const file = await this.resolve();
    if (file === null) return this.onProblem(missing());
    const args = withConfig({ ...settings(), configPath: setting }, ["wait", "--sha", sha, "--json", ...(watch === undefined ? [] : ["--watch", watch])]);
    const config = this.configFor(setting);
    let cancelled = false;
    let result;
    try {
      result = await vscode.window.withProgress(
        { location: vscode.ProgressLocation.Notification, title: `Bridgewatch: waiting for ${sha.slice(0, 7)}`, cancellable: true },
        (progress, token) => {
          const run = this.run(file, args);
          run.onStderr = (text) => {
            for (const line of messageLines(text)) {
              const clean = redact(line);
              this.output.info(`wait: ${clean}`);
              progress.report({ message: clean.replace(/^waiting: /, "") });
            }
          };
          token.onCancellationRequested(() => {
            cancelled = true;
            // SIGINT is the CLI's own "stop waiting": it exits 3 with nothing on stdout.
            run.child.kill("SIGINT");
          });
          return run.done;
        },
      );
    } catch (e) {
      return this.onProblem(isMissing(e as NodeJS.ErrnoException) ? missing() : { kind: "failed", code: null, message: (e as Error).message });
    }
    // Deactivated mid-wait: the window is going away, so say nothing.
    if (this.disposed) return;
    if (cancelled) {
      void vscode.window.showInformationMessage(`Stopped waiting for ${sha.slice(0, 7)}.`);
      return;
    }
    let parsed: WaitResult | null = null;
    try {
      parsed = waitResult(JSON.parse(result.stdout));
    } catch {
      parsed = null;
    }
    if (parsed === null) {
      const p = classifyExit(result.code, result.stderr);
      return void this.announce(p.kind === "failed" ? { ...p, message: `Wait for This Commit: ${p.message}` } : p, config);
    }
    const signIn = parsed.reason === null ? null : signInProblem(parsed.reason);
    if (signIn !== null) return void this.announce(signIn, config);
    await this.showWait(parsed, setting);
  }

  private async showWait(r: WaitResult, setting: string): Promise<void> {
    const { severity, text } = describeWait(r);
    const first = r.pipeline === null ? undefined : firstFailure(r.pipeline);
    const log = first === undefined ? null : first.job.web_url;
    const page = r.pipeline === null ? null : r.pipeline.web_url;
    // Its own, not the snapshot's: a wait can end before there is one.
    const source = { setting, account: r.account, origins: originsOf(r, r.account) };
    const show = severity === "error" ? vscode.window.showErrorMessage : severity === "warning" ? vscode.window.showWarningMessage : vscode.window.showInformationMessage;
    return offer(show, `Bridgewatch: ${text}`, [
      ...(log === null ? [] : [["Open Log", () => this.openLog(log, (first as FailedJob).job.name, source)] as [string, () => unknown]]),
      ...(page === null ? [] : [["Open in Browser", () => this.openInBrowser(page, source.origins)] as [string, () => unknown]]),
    ]);
  }
}
