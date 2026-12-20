// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// A job's log as a read-only document. Each log opened is held here under a counter, and
// its URI carries that key and nothing the CLI is run with: the job URL and the config
// stay in memory, so a `bridgewatch-log:` URI from anywhere else can show only a log the
// person opened, and can never choose what is read or with which config.
//
// The log of a job still running is followed: read again every `bridgewatch.followLogSeconds`
// while its tab is visible, one read at a time per log, until the job settles (then read
// once more) or the tab is closed. A read that fails backs off and says so in the header;
// it is never a notification. A tab scrolled to its end stays there as lines arrive.

import * as vscode from "vscode";

import type { LogTail } from "./snapshot";
import type { Timers } from "./watcher";

export const LOG_SCHEME = "bridgewatch-log";

/** How long to wait after the nth failed read in a row: 5, 10, 20, 40, then 60 seconds. */
export function backoffSeconds(failures: number): number {
  return Math.min(60, 5 * 2 ** (failures - 1));
}

/** `bridgewatch.followLogSeconds` as a whole number of seconds; 0 turns following off. */
export function followSeconds(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return 0;
  return Math.min(300, Math.max(2, Math.round(value)));
}

export type LogRead = { ok: true; tail: LogTail } | { ok: false; message: string };

export type LogDeps = {
  /** Read the log's tail with the CLI, as the first read did. */
  read(url: string, setting: string): Promise<LogRead>;
  /** Whether the job is still running in the newest snapshot. */
  live(url: string): boolean;
  /** `bridgewatch.followLogSeconds`, through {@link followSeconds}. */
  seconds(): number;
  timers: Timers;
};

/**
 * following  the job is running: read again on a timer while visible
 * finished   it was followed and has settled: this is its last read
 * still      never followed (a job that had finished), or following was switched off
 */
type Mode = "following" | "finished" | "still";

type Entry = {
  key: string;
  uri: vscode.Uri;
  url: string;
  name: string;
  setting: string;
  tail: LogTail;
  mode: Mode;
  /** Failed reads in a row, and the last one's message. */
  failures: number;
  error: string;
  timer: unknown;
  reading: boolean;
  /** Scrolled to the end before the last read, so the next change scrolls there again. */
  stick: boolean;
};

const CLOSED = "# This log is closed. Open it again from the Bridgewatch view.\n";

export class LogDocuments implements vscode.TextDocumentContentProvider, vscode.Disposable {
  private readonly entries = new Map<string, Entry>();
  private readonly byUrl = new Map<string, string>();
  private next = 0;
  private readonly changed = new vscode.EventEmitter<vscode.Uri>();
  readonly onDidChange = this.changed.event;
  private readonly subscriptions: vscode.Disposable[];

  constructor(private readonly deps: LogDeps) {
    this.subscriptions = [
      vscode.workspace.registerTextDocumentContentProvider(LOG_SCHEME, this),
      vscode.window.onDidChangeVisibleTextEditors(() => this.visibility()),
      vscode.workspace.onDidCloseTextDocument((d) => this.closed(d.uri)),
      vscode.workspace.onDidChangeTextDocument((e) => this.scrolled(e.document)),
    ];
  }

  provideTextDocumentContent(uri: vscode.Uri): string {
    const key = /^\/(\d+)\//.exec(uri.path)?.[1];
    const e = key === undefined ? undefined : this.entries.get(key);
    return e === undefined ? CLOSED : render(e, this.deps.seconds());
  }

  /** Show a log read once already; follow it when its job is still running. */
  async open(url: string, name: string, setting: string, tail: LogTail): Promise<void> {
    const known = this.byUrl.get(url);
    let e = known === undefined ? undefined : this.entries.get(known);
    if (e === undefined) {
      this.next += 1;
      const key = String(this.next);
      const file = name.replace(/[^A-Za-z0-9._-]+/g, "-").slice(0, 60) || "job";
      e = { key, uri: vscode.Uri.parse(`${LOG_SCHEME}:/${key}/${file}.log`), url, name, setting, tail, mode: "still", failures: 0, error: "", timer: null, reading: false, stick: false };
      this.entries.set(key, e);
      this.byUrl.set(url, key);
    }
    e.tail = tail;
    e.setting = setting;
    e.failures = 0;
    e.mode = this.deps.live(url) && this.deps.seconds() > 0 ? "following" : "still";
    // A read armed for the log as it was is replaced by one for the log as it is now.
    this.deps.timers.clear(e.timer);
    e.timer = null;
    this.changed.fire(e.uri);
    const doc = await vscode.workspace.openTextDocument(e.uri);
    await vscode.window.showTextDocument(doc, { preview: true });
    this.schedule(e);
  }

  dispose(): void {
    for (const e of this.entries.values()) this.deps.timers.clear(e.timer);
    this.entries.clear();
    this.byUrl.clear();
    for (const d of this.subscriptions.splice(0)) d.dispose();
    this.changed.dispose();
  }

  private editors(e: Entry): readonly vscode.TextEditor[] {
    return vscode.window.visibleTextEditors.filter((ed) => ed.document.uri.toString() === e.uri.toString());
  }

  /** Arm the next read: only while following and visible, and never beside one already armed or running. */
  private schedule(e: Entry): void {
    if (e.mode !== "following" || e.timer !== null || e.reading || this.editors(e).length === 0) return;
    const seconds = e.failures === 0 ? this.deps.seconds() : backoffSeconds(e.failures);
    e.timer = this.deps.timers.set(() => void this.read(e), seconds * 1000);
  }

  private async read(e: Entry): Promise<void> {
    e.timer = null;
    if (this.deps.seconds() === 0) {
      e.mode = "still";
      return this.changed.fire(e.uri);
    }
    // Settled before this read started, so this read is the one after the end.
    const settled = !this.deps.live(e.url);
    e.reading = true;
    const r = await this.deps.read(e.url, e.setting);
    e.reading = false;
    if (this.entries.get(e.key) !== e) return;
    if (r.ok) {
      e.tail = r.tail;
      e.failures = 0;
      if (settled) e.mode = "finished";
    } else {
      e.failures += 1;
      e.error = r.message;
    }
    e.stick = this.editors(e).some((ed) => atEnd(ed));
    this.changed.fire(e.uri);
    this.schedule(e);
  }

  /** A tab shown again resumes reading; a hidden one stops until it is shown. */
  private visibility(): void {
    for (const e of this.entries.values()) {
      if (this.editors(e).length > 0) this.schedule(e);
      else if (e.timer !== null) {
        this.deps.timers.clear(e.timer);
        e.timer = null;
      }
    }
  }

  private closed(uri: vscode.Uri): void {
    const e = [...this.entries.values()].find((x) => x.uri.toString() === uri.toString());
    if (e === undefined) return;
    this.deps.timers.clear(e.timer);
    this.entries.delete(e.key);
    this.byUrl.delete(e.url);
  }

  private scrolled(doc: vscode.TextDocument): void {
    const e = [...this.entries.values()].find((x) => x.uri.toString() === doc.uri.toString());
    if (e === undefined || !e.stick) return;
    e.stick = false;
    const last = doc.lineCount - 1;
    for (const ed of this.editors(e)) ed.revealRange(new vscode.Range(last, 0, last, 0));
  }
}

/** Whether the editor shows the document's last line (its final empty line or the one before). */
function atEnd(ed: vscode.TextEditor): boolean {
  const end = ed.visibleRanges.at(-1)?.end.line ?? 0;
  return end >= ed.document.lineCount - 2;
}

function render(e: Entry, seconds: number): string {
  const header = [`# ${e.name}: ${e.url}`];
  if (e.mode === "following" && e.failures > 0) {
    header.push(`# Following the running job. The last read failed (${e.error}); trying again in ${backoffSeconds(e.failures)}s.`);
  } else if (e.mode === "following") {
    header.push(`# Following the running job: read again every ${seconds}s while this tab is visible.`);
  } else if (e.mode === "finished") {
    header.push("# The job finished; this is its log as it ended.");
  }
  if (e.tail.truncated) header.push("# The log is long; this is its end.");
  if (e.tail.lines.length === 0) header.push("# The log is empty.");
  return [...header, "", ...e.tail.lines].join("\n") + "\n";
}
