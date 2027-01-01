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
//
// A log's sections (GitLab's collapsible sections, GitHub's groups and steps) fold and are
// its outline, so breadcrumbs and Go to Symbol move between them. The editor title offers
// Refresh, Scroll to Bottom, Open in Browser and Save Log As.
//
// With `--styles` the CLI says where the log's colours, bold, italic and underline were;
// each distinct style is one decoration type, a named colour the theme's terminal colour.

import * as vscode from "vscode";

import type { LogSection, LogTail, StyleSpan } from "./snapshot";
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

/**
 * What a log is read with: `bridgewatch.configPath` as it was, and the watch's account (null:
 * the CLI finds it by the host); and the origins its job's page is opened on (null: any).
 */
export type LogSource = { setting: string; account: string | null; origins: string[] | null };

function sameSource(a: LogSource, b: LogSource): boolean {
  return a.setting === b.setting && a.account === b.account;
}

export type LogDeps = {
  /** Read the log's tail with the CLI, as the first read did. */
  read(url: string, source: LogSource): Promise<LogRead>;
  /**
   * Whether the job is still running in the newest snapshot; null when the snapshot no
   * longer lists it (its pipeline scrolled off the watch's rows), so nobody knows.
   */
  live(url: string): boolean | null;
  /** Open the job's page in the browser, when it is on one of `origins`. */
  browse(url: string, origins: string[] | null): Promise<void>;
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
  source: LogSource;
  tail: LogTail;
  mode: Mode;
  /** Failed reads in a row, and the last one's message. */
  failures: number;
  error: string;
  timer: unknown;
  reading: boolean;
  /** Counts the opens: a read that started before the latest open is dropped, since the open had newer text. */
  generation: number;
  /** Scrolled to the end before the last read, so the next change scrolls there again. */
  stick: boolean;
  /** A step asked for while a read was on its way, revealed once that read is shown. */
  reveal: string | null;
};

const CLOSED = "# This log is closed. Open it again from the Bridgewatch view.\n";

/** Distinct styles given a decoration type; a span in any style past these is shown plain. */
export const MAX_LOOKS = 128;

/** The decoration for a style: a named colour as the theme's `terminal.ansi*` colour, `#rrggbb` as is. */
export function look(s: StyleSpan): vscode.DecorationRenderOptions {
  const colour = (c: string | null) => (c === null ? undefined : c.startsWith("#") ? c : new vscode.ThemeColor(`terminal.ansi${c.replace(/(?:^|_)([a-z])/g, (_m, l: string) => l.toUpperCase())}`));
  const options: vscode.DecorationRenderOptions = {};
  const fg = colour(s.fg);
  const bg = colour(s.bg);
  if (fg !== undefined) options.color = fg;
  if (bg !== undefined) options.backgroundColor = bg;
  if (s.bold) options.fontWeight = "bold";
  if (s.italic) options.fontStyle = "italic";
  if (s.underline) options.textDecoration = "underline";
  return options;
}

/** How often a log is read whose job the snapshot no longer lists: it may still run, but nothing says. */
export const UNLISTED_SECONDS = 60;

/**
 * Reads after the job finished before a tab gives up on a failing one: with the back-off,
 * about two minutes, so a passing 502 does not leave the log short, and a log that cannot
 * be read is not tried forever.
 */
export const FINAL_TRIES = 5;

/** The commands on a log's editor title, each taking the log's URI (or the active editor's). */
export const LOG_COMMANDS = ["bridgewatch.refreshLog", "bridgewatch.scrollLogToBottom", "bridgewatch.openLogInBrowser", "bridgewatch.saveLogAs"] as const;

export class LogDocuments implements vscode.TextDocumentContentProvider, vscode.FoldingRangeProvider, vscode.DocumentSymbolProvider, vscode.Disposable {
  private readonly entries = new Map<string, Entry>();
  private readonly byUrl = new Map<string, string>();
  private next = 0;
  private readonly changed = new vscode.EventEmitter<vscode.Uri>();
  readonly onDidChange = this.changed.event;
  private readonly subscriptions: vscode.Disposable[];
  /** One decoration type per distinct style, by the style's key. */
  private readonly looks = new Map<string, vscode.TextEditorDecorationType>();

  constructor(private readonly deps: LogDeps) {
    this.subscriptions = [
      vscode.workspace.registerTextDocumentContentProvider(LOG_SCHEME, this),
      vscode.window.onDidChangeVisibleTextEditors(() => this.visibility()),
      vscode.workspace.onDidCloseTextDocument((d) => this.closed(d.uri)),
      vscode.workspace.onDidChangeTextDocument((e) => this.changedText(e.document)),
      vscode.languages.registerFoldingRangeProvider({ scheme: LOG_SCHEME }, this),
      vscode.languages.registerDocumentSymbolProvider({ scheme: LOG_SCHEME }, this),
      vscode.commands.registerCommand(LOG_COMMANDS[0], (uri?: vscode.Uri) => this.refresh(uri)),
      vscode.commands.registerCommand(LOG_COMMANDS[1], (uri?: vscode.Uri) => this.scrollToBottom(uri)),
      vscode.commands.registerCommand(LOG_COMMANDS[2], (uri?: vscode.Uri) => this.openInBrowser(uri)),
      vscode.commands.registerCommand(LOG_COMMANDS[3], (uri?: vscode.Uri) => this.saveAs(uri)),
      vscode.workspace.onDidChangeConfiguration((c) => {
        if (c.affectsConfiguration("bridgewatch.followLogSeconds")) this.followAgain();
      }),
    ];
  }

  provideTextDocumentContent(uri: vscode.Uri): string {
    const e = this.byUri(uri);
    return e === undefined ? CLOSED : render(e, this.deps.seconds(), this.deps.live(e.url));
  }

  /** One fold per section of more than one line. */
  provideFoldingRanges(doc: vscode.TextDocument): vscode.FoldingRange[] {
    const e = this.byUri(doc.uri);
    if (e === undefined) return [];
    const at = offset(e, this.deps.seconds());
    return sections(e.tail)
      .filter((s) => s.end > s.start)
      .map((s) => new vscode.FoldingRange(at + s.start, at + s.end, vscode.FoldingRangeKind.Region));
  }

  /** The sections as the outline, a section inside another as its child. */
  provideDocumentSymbols(doc: vscode.TextDocument): vscode.DocumentSymbol[] {
    const e = this.byUri(doc.uri);
    if (e === undefined) return [];
    const at = offset(e, this.deps.seconds());
    const lines = e.tail.lines;
    const roots: vscode.DocumentSymbol[] = [];
    const open: { end: number; symbol: vscode.DocumentSymbol }[] = [];
    for (const s of sections(e.tail)) {
      while (open.length > 0 && open[open.length - 1].end < s.start) open.pop();
      const symbol = new vscode.DocumentSymbol(
        s.name.trim() || "section",
        s.end > s.start ? `lines ${s.start + 1} to ${s.end + 1}` : `line ${s.start + 1}`,
        vscode.SymbolKind.Namespace,
        new vscode.Range(at + s.start, 0, at + s.end, lines[s.end].length),
        new vscode.Range(at + s.start, 0, at + s.start, lines[s.start].length),
      );
      (open.length > 0 ? open[open.length - 1].symbol.children : roots).push(symbol);
      open.push({ end: s.end, symbol });
    }
    return roots;
  }

  /** Show a log read once already; follow it when its job is still running. */
  async open(url: string, name: string, source: LogSource, tail: LogTail): Promise<void> {
    const known = this.byUrl.get(url);
    let e = known === undefined ? undefined : this.entries.get(known);
    if (e === undefined) {
      this.next += 1;
      const key = String(this.next);
      const file = name.replace(/[^A-Za-z0-9._-]+/g, "-").slice(0, 60) || "job";
      e = { key, uri: vscode.Uri.parse(`${LOG_SCHEME}:/${key}/${file}.log`), url, name, source, tail, mode: "still", failures: 0, error: "", timer: null, reading: false, generation: 0, stick: false, reveal: null };
      this.entries.set(key, e);
      this.byUrl.set(url, key);
    }
    e.tail = tail;
    e.source = source;
    e.failures = 0;
    e.generation += 1;
    // Only a job the snapshot says runs is followed from the start; one that drops out of the
    // snapshot later is followed on, more slowly, since it may still run.
    e.mode = this.deps.live(url) === true && this.deps.seconds() > 0 ? "following" : "still";
    // A read armed for the log as it was is replaced by one for the log as it is now.
    this.deps.timers.clear(e.timer);
    e.timer = null;
    this.changed.fire(e.uri);
    const doc = await vscode.workspace.openTextDocument(e.uri);
    await vscode.window.showTextDocument(doc, { preview: true });
    this.paint(e);
    this.revealAsked(e);
    this.schedule(e);
  }

  dispose(): void {
    for (const e of this.entries.values()) this.deps.timers.clear(e.timer);
    this.entries.clear();
    this.byUrl.clear();
    for (const d of this.subscriptions.splice(0)) d.dispose();
    for (const l of this.looks.values()) l.dispose();
    this.looks.clear();
    this.changed.dispose();
  }

  /**
   * Show the tab of `url` when a read of it is already on its way, and say so: that read
   * brings the log up to date, so an open meanwhile starts no second one.
   */
  async showReading(url: string, source: LogSource): Promise<boolean> {
    const key = this.byUrl.get(url);
    const e = key === undefined ? undefined : this.entries.get(key);
    // A read with another config or account is not this one: the open reads again with its own.
    if (e === undefined || !e.reading || !sameSource(e.source, source)) return false;
    await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(e.uri), { preview: true });
    return true;
  }

  /** `bridgewatch.followLogSeconds` turned on again: a log left still because it was off follows its running job again. */
  private followAgain(): void {
    if (this.deps.seconds() === 0) return;
    for (const e of this.entries.values()) {
      if (e.mode !== "still" || this.deps.live(e.url) !== true) continue;
      e.mode = "following";
      this.changed.fire(e.uri);
      this.schedule(e);
    }
  }

  /**
   * Scroll the log of `url` to the section of a GitHub step: the one named after it, or
   * `Run <name>`, the title GitHub gives a `run:` step's group. False, and nothing moved,
   * when the log read has no such section (the step printed none, or the line limit left
   * it out).
   */
  reveal(url: string, step: string): boolean {
    const key = this.byUrl.get(url);
    const e = key === undefined ? undefined : this.entries.get(key);
    if (e === undefined) return false;
    // A read on its way may bring the step's section: try again once it is shown.
    if (e.reading) e.reveal = step;
    return this.revealIn(e, step);
  }

  /** The step asked for during the last read, now that its text is shown. */
  private revealAsked(e: Entry): void {
    if (e.reveal === null) return;
    const step = e.reveal;
    e.reveal = null;
    // The step was asked for, so it wins over staying at the end.
    e.stick = false;
    this.revealIn(e, step);
  }

  private revealIn(e: Entry, step: string): boolean {
    const found = sections(e.tail).find((s) => s.name === step || s.name === `Run ${step}`);
    if (found === undefined) return false;
    const line = offset(e, this.deps.seconds()) + found.start;
    for (const ed of this.editors(e)) ed.revealRange(new vscode.Range(line, 0, line, 0), vscode.TextEditorRevealType.AtTop);
    return true;
  }

  /** The entry a URI names by its key, or the active editor's when none is given. */
  private byUri(uri: vscode.Uri | undefined): Entry | undefined {
    const target = uri ?? vscode.window.activeTextEditor?.document.uri;
    if (target === undefined || target.scheme !== LOG_SCHEME) return undefined;
    const key = /^\/(\d+)\//.exec(target.path)?.[1];
    return key === undefined ? undefined : this.entries.get(key);
  }

  /** Read the log again into the same tab, now, whatever its timer. */
  async refresh(uri?: vscode.Uri): Promise<void> {
    const e = this.byUri(uri);
    if (e === undefined || e.reading) return;
    this.deps.timers.clear(e.timer);
    e.timer = null;
    e.reading = true;
    const r = await this.deps.read(e.url, e.source);
    e.reading = false;
    if (this.entries.get(e.key) !== e) return;
    if (r.ok) return this.open(e.url, e.name, e.source, r.tail);
    // Asked for by a click, so a failure is said where the click was.
    void vscode.window.showWarningMessage(`Bridgewatch: could not read the log of ${e.name}: ${r.message}`);
    this.schedule(e);
  }

  scrollToBottom(uri?: vscode.Uri): void {
    const e = this.byUri(uri);
    if (e === undefined) return;
    for (const ed of this.editors(e)) {
      const last = ed.document.lineCount - 1;
      ed.revealRange(new vscode.Range(last, 0, last, 0));
    }
  }

  async openInBrowser(uri?: vscode.Uri): Promise<void> {
    const e = this.byUri(uri);
    if (e !== undefined) await this.deps.browse(e.url, e.source.origins);
  }

  /** Write the text the tab shows to a file the person picks. */
  async saveAs(uri?: vscode.Uri): Promise<void> {
    const e = this.byUri(uri);
    if (e === undefined) return;
    const text = render(e, this.deps.seconds(), this.deps.live(e.url));
    const target = await vscode.window.showSaveDialog({ saveLabel: "Save Log", filters: { Log: ["log", "txt"] } });
    if (target !== undefined) await vscode.workspace.fs.writeFile(target, new TextEncoder().encode(text));
  }

  private editors(e: Entry): readonly vscode.TextEditor[] {
    return vscode.window.visibleTextEditors.filter((ed) => ed.document.uri.toString() === e.uri.toString());
  }

  /** Arm the next read: only while following and visible, and never beside one already armed or running. */
  private schedule(e: Entry): void {
    if (e.mode !== "following" || e.timer !== null || e.reading || this.editors(e).length === 0) return;
    const seconds = e.failures > 0 ? backoffSeconds(e.failures) : this.deps.live(e.url) === null ? UNLISTED_SECONDS : this.deps.seconds();
    e.timer = this.deps.timers.set(() => void this.read(e), seconds * 1000);
  }

  private async read(e: Entry): Promise<void> {
    e.timer = null;
    if (this.deps.seconds() === 0) {
      e.mode = "still";
      return this.changed.fire(e.uri);
    }
    // Settled before this read started, so this read is the one after the end.
    const settled = this.deps.live(e.url) === false;
    const generation = e.generation;
    e.reading = true;
    const r = await this.deps.read(e.url, e.source);
    e.reading = false;
    // Closed meanwhile, or opened again with a newer read: this one has nothing to add.
    if (this.entries.get(e.key) !== e || e.generation !== generation) return;
    const before = render(e, this.deps.seconds(), this.deps.live(e.url));
    if (r.ok) {
      e.tail = r.tail;
      e.failures = 0;
    } else {
      e.failures += 1;
      // One line, or each line after the first would move the tail down the document.
      e.error = r.message.replace(/\s*\n\s*/g, " ").trim();
    }
    // The read after the end is the last once it works, or once it has failed FINAL_TRIES
    // times in a row; until then it is retried with the back-off.
    if (settled && (r.ok || e.failures >= FINAL_TRIES)) e.mode = "finished";
    e.stick = this.editors(e).some((ed) => atEnd(ed));
    this.changed.fire(e.uri);
    // The same text with other colours (a line redrawn after a carriage return) changes no
    // document, so nothing else would paint it.
    if (render(e, this.deps.seconds(), this.deps.live(e.url)) === before) {
      this.paint(e);
      this.revealAsked(e);
    }
    this.schedule(e);
  }

  /**
   * Each visible tab of the log gets every style's ranges, and an empty list for a style
   * it no longer has. A tab is painted when it is shown and whenever its text changes.
   */
  private paint(e: Entry): void {
    const editors = this.editors(e);
    if (editors.length === 0) return;
    const at = offset(e, this.deps.seconds());
    const ranges = new Map<vscode.TextEditorDecorationType, vscode.Range[]>();
    (e.tail.styles ?? []).forEach((spans, i) => {
      for (const s of spans) {
        const type = this.lookFor(s);
        if (type === undefined) continue;
        const list = ranges.get(type) ?? [];
        list.push(new vscode.Range(at + i, s.start, at + i, s.end));
        ranges.set(type, list);
      }
    });
    for (const ed of editors) for (const type of this.looks.values()) ed.setDecorations(type, ranges.get(type) ?? []);
  }

  private lookFor(s: StyleSpan): vscode.TextEditorDecorationType | undefined {
    const key = JSON.stringify([s.fg, s.bg, s.bold, s.italic, s.underline]);
    let type = this.looks.get(key);
    if (type === undefined && this.looks.size < MAX_LOOKS) {
      type = vscode.window.createTextEditorDecorationType(look(s));
      this.looks.set(key, type);
    }
    return type;
  }

  /** A tab shown again resumes reading; a hidden one stops until it is shown. */
  private visibility(): void {
    for (const e of this.entries.values()) {
      if (this.editors(e).length > 0) {
        this.paint(e);
        this.schedule(e);
      } else if (e.timer !== null) {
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

  private changedText(doc: vscode.TextDocument): void {
    const e = [...this.entries.values()].find((x) => x.uri.toString() === doc.uri.toString());
    if (e === undefined) return;
    this.paint(e);
    this.revealAsked(e);
    if (!e.stick) return;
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

/** The sections that name lines this tail has, in the core's order (outer before inner). */
function sections(tail: LogTail): LogSection[] {
  return tail.sections.filter((s) => s.start <= s.end && s.end < tail.lines.length);
}

/** The document line of the tail's first line: after the header and its blank line. */
function offset(e: Entry, seconds: number): number {
  // Every following header is one line, so how many there are does not depend on `live`.
  return header(e, seconds, true).length + 1;
}

function render(e: Entry, seconds: number, live: boolean | null): string {
  return [...header(e, seconds, live), "", ...e.tail.lines].join("\n") + "\n";
}

function header(e: Entry, seconds: number, live: boolean | null): string[] {
  const header = [`# ${e.name}: ${e.url}`];
  if (e.mode === "following" && e.failures > 0) {
    header.push(`# Following the running job. The last read failed (${e.error}); trying again in ${backoffSeconds(e.failures)}s.`);
  } else if (e.mode === "following" && live === null) {
    header.push(`# Following: the watch no longer lists this job, so it is read again every ${UNLISTED_SECONDS}s while this tab is visible.`);
  } else if (e.mode === "following") {
    header.push(`# Following the running job: read again every ${seconds}s while this tab is visible.`);
  } else if (e.mode === "finished" && e.failures > 0) {
    header.push(`# The job finished, and the last read failed (${e.error}); this is the log as last read. Refresh Log reads it again.`);
  } else if (e.mode === "finished") {
    header.push("# The job finished; this is its log as it ended.");
  }
  if (e.tail.truncated) header.push("# The log is long; this is its end.");
  else if (e.tail.omitted > 0) header.push(`# ${e.tail.omitted} earlier lines are left out (bridgewatch.logLines).`);
  if (e.tail.lines.length === 0) header.push("# The log is empty.");
  return header;
}
