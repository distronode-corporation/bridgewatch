// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// A small fake of the parts of the `vscode` API the extension uses; vitest aliases
// `vscode` to this file. Each piece answers the way the real API does for the calls made
// here (a dismissed message resolves `undefined`, a duplicate command id throws,
// `<view>.focus` exists only for a contributed view), and `fake` lets a test play the
// person: answer a message, pick from a quick pick, cancel a progress notification.

import { readFileSync } from "node:fs";

type Listener<T> = (e: T) => unknown;
export type Disposable = { dispose(): unknown };

export class EventEmitter<T> {
  private listeners = new Set<Listener<T>>();
  readonly event = (fn: Listener<T>): Disposable => {
    this.listeners.add(fn);
    return { dispose: () => this.listeners.delete(fn) };
  };
  fire(e: T): void {
    for (const fn of [...this.listeners]) fn(e);
  }
  dispose(): void {
    this.listeners.clear();
  }
}

export class Uri {
  private constructor(
    readonly scheme: string,
    readonly path: string,
    private readonly text: string,
  ) {}
  static parse(text: string): Uri {
    const m = /^([a-z][a-z0-9+.-]*):(.*)$/i.exec(text);
    if (m === null) throw new Error(`not a URI: ${text}`);
    return new Uri(m[1].toLowerCase(), m[2], text);
  }
  static file(path: string): Uri {
    return new Uri("file", path, `file://${path}`);
  }
  get fsPath(): string {
    return this.path;
  }
  toString(): string {
    return this.text;
  }
}

export class ThemeColor {
  constructor(readonly id: string) {}
}

export class ThemeIcon {
  constructor(
    readonly id: string,
    readonly color?: ThemeColor,
  ) {}
}

export class Position {
  constructor(
    readonly line: number,
    readonly character: number,
  ) {}
}

export class Range {
  readonly start: Position;
  readonly end: Position;
  constructor(startLine: number, startCharacter: number, endLine: number, endCharacter: number) {
    this.start = new Position(startLine, startCharacter);
    this.end = new Position(endLine, endCharacter);
  }
}

export const TextEditorRevealType = { Default: 0, InCenter: 1, InCenterIfOutsideViewport: 2, AtTop: 3 } as const;

export const FoldingRangeKind = { Comment: 1, Imports: 2, Region: 3 } as const;

export class FoldingRange {
  constructor(
    readonly start: number,
    readonly end: number,
    readonly kind?: number,
  ) {}
}

export const SymbolKind = { Module: 1, Namespace: 2 } as const;

export class DocumentSymbol {
  readonly children: DocumentSymbol[] = [];
  constructor(
    readonly name: string,
    readonly detail: string,
    readonly kind: number,
    readonly range: Range,
    readonly selectionRange: Range,
  ) {
    // As the real one: an empty name is refused.
    if (name.trim() === "") throw new Error("name must not be falsy");
  }
}

export const DiagnosticSeverity = { Error: 0, Warning: 1, Information: 2, Hint: 3 } as const;

export class Diagnostic {
  source?: string;
  constructor(
    readonly range: Range,
    readonly message: string,
    readonly severity: number,
  ) {}
}

export type FakeDecorationType = { options: Record<string, unknown>; disposed: boolean; dispose(): void };

/** An open document, as a content provider answers for it. */
export class FakeDocument {
  constructor(
    readonly uri: Uri,
    public language: string,
    public content: string,
  ) {}
  getText(): string {
    return this.content;
  }
  /** As the real one counts: a final newline starts one more, empty, line. */
  get lineCount(): number {
    return this.content.split("\n").length;
  }
}

/** A visible editor. Every line shows until a test scrolls it by setting `visibleRanges`. */
export class FakeEditor {
  visibleRanges: Range[];
  readonly reveals: Range[] = [];
  constructor(readonly document: FakeDocument) {
    const last = document.lineCount - 1;
    this.visibleRanges = [new Range(0, 0, last, 0)];
  }
  /** The ranges set for each decoration type, by the type. */
  readonly decorations = new Map<FakeDecorationType, Range[]>();
  setDecorations(type: FakeDecorationType, ranges: Range[]): void {
    if (type.disposed) throw new Error("a disposed decoration type");
    this.decorations.set(type, ranges);
  }
  /** Records the call and scrolls as the real one does: a line out of view comes into it, at the top when asked. */
  revealRange(range: Range, type?: number): void {
    this.reveals.push(range);
    const shown = this.visibleRanges[0];
    if (shown === undefined) return;
    const height = shown.end.line - shown.start.line;
    const line = range.start.line;
    const top = type === TextEditorRevealType.AtTop ? line : line < shown.start.line ? line : line > shown.end.line ? line - height : shown.start.line;
    this.visibleRanges = [new Range(top, 0, top + height, 0)];
  }
}

type ContentProvider = { provideTextDocumentContent(uri: Uri): string; onDidChange?: (fn: Listener<Uri>) => Disposable };

export const TreeItemCollapsibleState = { None: 0, Collapsed: 1, Expanded: 2 } as const;

export class TreeItem {
  id?: string;
  description?: string;
  tooltip?: string;
  iconPath?: ThemeIcon;
  contextValue?: string;
  command?: { command: string; title: string; arguments?: unknown[] };
  constructor(
    readonly label: string,
    readonly collapsibleState: number,
  ) {}
}

export const StatusBarAlignment = { Left: 1, Right: 2 } as const;
export const ProgressLocation = { SourceControl: 1, Window: 10, Notification: 15 } as const;

// ---- the state a test inspects and drives ----

type Command = (...args: unknown[]) => unknown;
type Message = { severity: "info" | "warning" | "error"; text: string; actions: string[]; modal?: true };
type Progress = { title: string; location: number; cancellable: boolean; reports: string[]; cancel(): void };
type Folder = { uri: Uri; name: string; index: number };
type Repo = { state: { HEAD?: { commit?: string } } };
/** A repository the git extension has open, as its API lists it; `changed` fires its state's onDidChange. */
export type FakeRepo = { rootUri: Uri; state: { HEAD?: { commit?: string }; onDidChange: (fn: Listener<void>) => Disposable }; changed: EventEmitter<void> };

/** A repository at `root` with HEAD at `commit`; move HEAD with `repo.state.HEAD = ...` then `repo.changed.fire()`. */
export function repo(root: string, commit?: string): FakeRepo {
  const changed = new EventEmitter<void>();
  return { rootUri: Uri.file(root), state: { HEAD: commit === undefined ? undefined : { commit }, onDidChange: changed.event }, changed };
}

const contributed = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as {
  contributes: { views: Record<string, { id: string }[]>; commands: { command: string }[] };
};
const VIEW_IDS = new Set(Object.values(contributed.contributes.views).flatMap((l) => l.map((v) => v.id)));

function fresh() {
  return {
    commands: new Map<string, Command>(),
    executed: [] as { id: string; args: unknown[] }[],
    /** Context keys set through `setContext`. */
    contexts: new Map<string, unknown>(),
    config: new Map<string, unknown>(),
    configEvents: new EventEmitter<{ affectsConfiguration(section: string): boolean }>(),
    messages: [] as Message[],
    /** Answers to messages, in order: an action title, undefined for "dismissed", or a promise of either (an answer the person gives later). */
    answers: [] as (string | undefined | Promise<string | undefined>)[],
    quickPicks: [] as { items: readonly string[]; placeHolder?: string }[],
    quickPickAnswers: [] as (string | undefined | Promise<string | undefined>)[],
    folderPickAnswer: undefined as Folder | undefined,
    progress: [] as Progress[],
    /** When set, every cancellable progress is cancelled this many ms after it starts. */
    cancelAfterMs: null as number | null,
    opened: [] as string[],
    clipboard: "",
    documents: [] as FakeDocument[],
    shown: [] as FakeDocument[],
    /** Content providers by scheme, and the documents they answer for that are open, by URI. */
    providers: new Map<string, ContentProvider>(),
    open: new Map<string, FakeDocument>(),
    editors: [] as FakeEditor[],
    editorsChanged: new EventEmitter<readonly FakeEditor[]>(),
    documentClosed: new EventEmitter<FakeDocument>(),
    documentChanged: new EventEmitter<{ document: FakeDocument }>(),
    /** Folding and symbol providers by selector scheme. */
    folding: new Map<string, { provideFoldingRanges(doc: FakeDocument): FoldingRange[] }>(),
    symbols: new Map<string, { provideDocumentSymbols(doc: FakeDocument): DocumentSymbol[] }>(),
    /** What the save dialog answers, and every file written through `workspace.fs`. */
    saveAnswer: undefined as Uri | undefined,
    saveDialogs: [] as { saveLabel?: string; filters?: Record<string, string[]> }[],
    written: [] as { uri: string; text: string }[],
    /** Every decoration type created, in order. */
    decorationTypes: [] as FakeDecorationType[],
    /** Files on disk that `openTextDocument` can open, by path. */
    files: new Map<string, string>(),
    documentSaved: new EventEmitter<FakeDocument>(),
    /** Each diagnostic collection's entries, by collection name then URI. */
    diagnostics: new Map<string, Map<string, Diagnostic[]>>(),
    terminals: [] as { name: string; sent: string[]; shown: boolean }[],
    output: [] as { level: string; text: string }[],
    outputShown: 0,
    statusBar: null as null | { text: string; tooltip: string; backgroundColor?: ThemeColor; command?: string; shown: boolean; name?: string },
    treeViews: [] as {
      id: string;
      provider: { getChildren(n?: unknown): unknown[]; getTreeItem(n: unknown): TreeItem; getParent?(n: unknown): unknown; onDidChangeTreeData: (fn: Listener<unknown>) => Disposable };
      /** Every `reveal` call, in order. */
      reveals: { node: unknown; options: { expand?: boolean | number; select?: boolean; focus?: boolean } }[];
    }[],
    trusted: true,
    folders: [] as Folder[],
    activeFile: null as Uri | null,
    gitRepo: null as Repo | null,
    /** The repositories the git extension lists, and its open and close events. */
    gitRepos: [] as FakeRepo[],
    gitOpened: new EventEmitter<FakeRepo>(),
    gitClosed: new EventEmitter<FakeRepo>(),
    /** How many times the git API was asked for. */
    gitApiCalls: 0,
    /** When set, activating the git extension waits for it. */
    gitActivation: null as Promise<void> | null,
    trustGranted: new EventEmitter<void>(),
    gitExtension: true,
    gitActive: true,
    gitThrows: false,
    disposed: 0,
  };
}

export const fake = {
  state: fresh(),
  reset(): void {
    fake.state = fresh();
  },
  /** The person switches away from every tab showing `uri` (or back, with `show`). */
  hide(uri: Uri): void {
    fake.state.editors = fake.state.editors.filter((e) => e.document.uri.toString() !== uri.toString());
    fake.state.editorsChanged.fire(fake.state.editors);
  },
  /** The person closes `uri`'s tab, and VS Code lets the document go. */
  close(uri: Uri): void {
    const doc = fake.state.open.get(uri.toString());
    fake.hide(uri);
    if (doc === undefined) return;
    fake.state.open.delete(uri.toString());
    fake.state.documentClosed.fire(doc);
  },
  editor(uri: Uri): FakeEditor | undefined {
    return fake.state.editors.find((e) => e.document.uri.toString() === uri.toString());
  },
};

/** Resolves once `n` messages have been shown (or rejects after a while). */
export async function messagesAtLeast(n: number, timeoutMs = 4000): Promise<Message[]> {
  const until = Date.now() + timeoutMs;
  while (fake.state.messages.length < n) {
    if (Date.now() > until) throw new Error(`expected ${n} messages, saw ${JSON.stringify(fake.state.messages)}`);
    await new Promise((r) => setTimeout(r, 5));
  }
  return fake.state.messages;
}

function message(severity: Message["severity"]) {
  // The real API takes an options object before the actions: `{ modal: true }` makes it a dialog.
  return (text: string, ...rest: (string | { modal?: boolean })[]): Promise<string | undefined> => {
    const modal = typeof rest[0] === "object" && rest[0].modal === true;
    const actions = rest.filter((a): a is string => typeof a === "string");
    fake.state.messages.push(modal ? { severity, text, actions, modal } : { severity, text, actions });
    return Promise.resolve(fake.state.answers.shift());
  };
}

// ---- the namespaces ----

export const window = {
  createOutputChannel(name: string, options: { log: true }) {
    if (!options.log) throw new Error("a plain output channel");
    const line = (level: string) => (text: string) => void fake.state.output.push({ level, text });
    return { name, info: line("info"), warn: line("warn"), error: line("error"), show: () => void (fake.state.outputShown += 1), dispose: () => void (fake.state.disposed += 1) };
  },
  createStatusBarItem(_id: string, _alignment: number, _priority: number) {
    const item = { text: "", tooltip: "", shown: false, show() {
      item.shown = true;
    }, dispose: () => void (fake.state.disposed += 1) } as NonNullable<ReturnType<typeof fresh>["statusBar"]> & { show(): void; dispose(): void };
    fake.state.statusBar = item;
    return item;
  },
  createTreeView(id: string, options: { treeDataProvider: ReturnType<typeof fresh>["treeViews"][number]["provider"]; showCollapseAll?: boolean }) {
    if (!VIEW_IDS.has(id)) throw new Error(`no view ${id} is contributed`);
    const view = { id, provider: options.treeDataProvider, reveals: [] as ReturnType<typeof fresh>["treeViews"][number]["reveals"] };
    fake.state.treeViews.push(view);
    return {
      // The real reveal needs getParent to find the node's path, and rejects without it.
      reveal(node: unknown, opts: ReturnType<typeof fresh>["treeViews"][number]["reveals"][number]["options"] = {}) {
        if (typeof view.provider.getParent !== "function") return Promise.reject(new Error("TreeDataProvider must implement getParent"));
        view.reveals.push({ node, options: opts });
        return Promise.resolve();
      },
      dispose: () => void (fake.state.disposed += 1),
    };
  },
  showInformationMessage: message("info"),
  showWarningMessage: message("warning"),
  showErrorMessage: message("error"),
  /** Strings, or items with a label; an answer is the label picked, and the item itself comes back. */
  async showQuickPick(items: readonly (string | { label: string })[], options: { placeHolder?: string }) {
    fake.state.quickPicks.push({ items: items.map((i) => (typeof i === "string" ? i : i.label)), placeHolder: options.placeHolder });
    const answer = await fake.state.quickPickAnswers.shift();
    return items.find((i) => (typeof i === "string" ? i : i.label) === answer);
  },
  showWorkspaceFolderPick() {
    return Promise.resolve(fake.state.folderPickAnswer);
  },
  async withProgress<T>(options: { title?: string; location: number; cancellable?: boolean }, task: (p: { report(v: { message?: string }): void }, t: { onCancellationRequested(fn: () => void): Disposable }) => Promise<T>): Promise<T> {
    const cancelListeners: (() => void)[] = [];
    const record: Progress = {
      title: options.title ?? "",
      location: options.location,
      cancellable: options.cancellable === true,
      reports: [],
      cancel: () => {
        for (const fn of cancelListeners) fn();
      },
    };
    fake.state.progress.push(record);
    const token = {
      onCancellationRequested(fn: () => void) {
        cancelListeners.push(fn);
        return { dispose: () => undefined };
      },
    };
    const ms = fake.state.cancelAfterMs;
    if (record.cancellable && ms !== null) setTimeout(record.cancel, ms);
    return task({ report: (v) => void record.reports.push(v.message ?? "") }, token);
  },
  createTerminal(options: { name: string }) {
    const t = { name: options.name, sent: [] as string[], shown: false };
    fake.state.terminals.push(t);
    return { show: () => void (t.shown = true), sendText: (s: string) => void t.sent.push(s) };
  },
  get activeTextEditor() {
    const uri = fake.state.activeFile;
    return uri === null ? undefined : { document: { uri } };
  },
  showTextDocument(doc: FakeDocument, _options?: { preview?: boolean }) {
    fake.state.shown.push(doc);
    let ed = fake.state.editors.find((e) => e.document === doc);
    if (ed === undefined) {
      ed = new FakeEditor(doc);
      fake.state.editors.push(ed);
      fake.state.editorsChanged.fire(fake.state.editors);
    }
    return Promise.resolve(ed);
  },
  createTextEditorDecorationType(options: Record<string, unknown>): FakeDecorationType {
    const type: FakeDecorationType = { options, disposed: false, dispose: () => void (type.disposed = true) };
    fake.state.decorationTypes.push(type);
    return type;
  },
  showSaveDialog(options: { saveLabel?: string; filters?: Record<string, string[]> }) {
    fake.state.saveDialogs.push(options);
    return Promise.resolve(fake.state.saveAnswer);
  },
  get visibleTextEditors(): readonly FakeEditor[] {
    return fake.state.editors;
  },
  onDidChangeVisibleTextEditors(fn: Listener<readonly FakeEditor[]>) {
    return fake.state.editorsChanged.event(fn);
  },
};

export const workspace = {
  getConfiguration(section: string) {
    return {
      get<T>(key: string, fallback: T): T {
        const full = `${section}.${key}`;
        return fake.state.config.has(full) ? (fake.state.config.get(full) as T) : fallback;
      },
    };
  },
  onDidChangeConfiguration(fn: Listener<{ affectsConfiguration(section: string): boolean }>) {
    return fake.state.configEvents.event(fn);
  },
  get isTrusted() {
    return fake.state.trusted;
  },
  onDidGrantWorkspaceTrust(fn: Listener<void>) {
    return fake.state.trustGranted.event(fn);
  },
  get workspaceFolders() {
    return fake.state.folders.length === 0 ? undefined : fake.state.folders;
  },
  getWorkspaceFolder(uri: Uri) {
    return fake.state.folders.find((f) => uri.path.startsWith(`${f.uri.path}/`));
  },
  /** A content provider's document, its language from the path's extension as VS Code picks one. */
  openTextDocument(arg: Uri) {
    if (arg.scheme === "file") {
      const text = fake.state.files.get(arg.fsPath);
      if (text === undefined) return Promise.reject(new Error(`cannot open ${arg.toString()}: the file does not exist`));
      const doc = new FakeDocument(arg, arg.path.endsWith(".toml") ? "toml" : "plaintext", text);
      fake.state.documents.push(doc);
      return Promise.resolve(doc);
    }
    const provider = fake.state.providers.get(arg.scheme);
    if (provider === undefined) return Promise.reject(new Error(`no provider for ${arg.scheme}`));
    let doc = fake.state.open.get(arg.toString());
    if (doc === undefined) {
      doc = new FakeDocument(arg, arg.path.endsWith(".log") ? "log" : "plaintext", provider.provideTextDocumentContent(arg));
      fake.state.open.set(arg.toString(), doc);
      fake.state.documents.push(doc);
    }
    return Promise.resolve(doc);
  },
  registerTextDocumentContentProvider(scheme: string, provider: ContentProvider) {
    if (fake.state.providers.has(scheme)) throw new Error(`a provider for ${scheme} is registered`);
    fake.state.providers.set(scheme, provider);
    // An open document asks its provider again when the provider says it changed, and reports the change only if the text did.
    const sub = provider.onDidChange?.((uri) => {
      const doc = fake.state.open.get(uri.toString());
      if (doc === undefined) return;
      const text = provider.provideTextDocumentContent(uri);
      if (text === doc.content) return;
      doc.content = text;
      fake.state.documentChanged.fire({ document: doc });
    });
    return {
      dispose: () => {
        sub?.dispose();
        fake.state.providers.delete(scheme);
      },
    };
  },
  fs: {
    writeFile(uri: Uri, bytes: Uint8Array) {
      fake.state.written.push({ uri: uri.toString(), text: new TextDecoder().decode(bytes) });
      return Promise.resolve();
    },
  },
  onDidSaveTextDocument(fn: Listener<FakeDocument>) {
    return fake.state.documentSaved.event(fn);
  },
  onDidCloseTextDocument(fn: Listener<FakeDocument>) {
    return fake.state.documentClosed.event(fn);
  },
  onDidChangeTextDocument(fn: Listener<{ document: FakeDocument }>) {
    return fake.state.documentChanged.event(fn);
  },
};

export const languages = {
  createDiagnosticCollection(name: string) {
    if (fake.state.diagnostics.has(name)) throw new Error(`a diagnostic collection ${name} exists`);
    const entries = new Map<string, Diagnostic[]>();
    fake.state.diagnostics.set(name, entries);
    return {
      set: (uri: Uri, list: Diagnostic[]) => void entries.set(uri.toString(), list),
      delete: (uri: Uri) => void entries.delete(uri.toString()),
      dispose: () => {
        entries.clear();
        fake.state.diagnostics.delete(name);
      },
    };
  },
  registerFoldingRangeProvider(selector: { scheme: string }, provider: { provideFoldingRanges(doc: FakeDocument): FoldingRange[] }) {
    fake.state.folding.set(selector.scheme, provider);
    return { dispose: () => fake.state.folding.delete(selector.scheme) };
  },
  registerDocumentSymbolProvider(selector: { scheme: string }, provider: { provideDocumentSymbols(doc: FakeDocument): DocumentSymbol[] }) {
    fake.state.symbols.set(selector.scheme, provider);
    return { dispose: () => fake.state.symbols.delete(selector.scheme) };
  },
};

export const commands = {
  registerCommand(id: string, fn: Command) {
    if (fake.state.commands.has(id)) throw new Error(`command '${id}' already exists`);
    fake.state.commands.set(id, fn);
    return { dispose: () => fake.state.commands.delete(id) };
  },
  async executeCommand(id: string, ...args: unknown[]) {
    fake.state.executed.push({ id, args });
    const viewFocus = /^(.*)\.focus$/.exec(id);
    if (viewFocus !== null && VIEW_IDS.has(viewFocus[1])) return undefined;
    if (id === "workbench.action.openSettings" || id === "workbench.actions.view.problems") return undefined;
    if (id === "setContext") {
      fake.state.contexts.set(args[0] as string, args[1]);
      return undefined;
    }
    const fn = fake.state.commands.get(id);
    if (fn === undefined) throw new Error(`command '${id}' not found`);
    return fn(...args);
  },
};

export const env = {
  openExternal(uri: Uri) {
    fake.state.opened.push(uri.toString());
    return Promise.resolve(true);
  },
  clipboard: {
    writeText(text: string) {
      fake.state.clipboard = text;
      return Promise.resolve();
    },
  },
};

export const extensions = {
  getExtension(id: string) {
    if (id !== "vscode.git" || !fake.state.gitExtension) return undefined;
    const api = {
      getAPI(version: number) {
        if (version !== 1) throw new Error("only version 1");
        fake.state.gitApiCalls += 1;
        if (fake.state.gitThrows) throw new Error("git is still opening the repository");
        return {
          getRepository: (_uri: Uri) => fake.state.gitRepo,
          get repositories() {
            return fake.state.gitRepos;
          },
          onDidOpenRepository: fake.state.gitOpened.event,
          onDidCloseRepository: fake.state.gitClosed.event,
        };
      },
    };
    return {
      isActive: fake.state.gitActive,
      exports: api,
      activate: async () => {
        await fake.state.gitActivation;
        return api;
      },
    };
  },
};

/** The command ids the manifest contributes, for the test that holds code and manifest together. */
export const CONTRIBUTED_COMMANDS = contributed.contributes.commands.map((c) => c.command);
