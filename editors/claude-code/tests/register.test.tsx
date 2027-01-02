// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The pane as a person meets it: the command, the process behind it, the keys and the links.
// The CLI is a stand-in that says what each test gives it.

import { expect, mock, test } from "claude-code/testing";
import type { On } from "claude-code";

import { INVENTED, NOW, SERVER, bridge, failed, job, row, snapshotOf, watch } from "./data";

const HOME = "/home/someone";
const CLI = "/usr/local/bin/bridgewatch";

const WATCH = [CLI, "watch", "--json", "--read-only"];

const PANE = {
  plugin: "bridgewatch",
  component: "Pane",
  requestId: "bridgewatch",
  viewport: { columns: 120, rows: 40 },
  props: { title: "Bridgewatch", isFocused: true, bodyColumns: 60, placement: "dock", scroll: { offset: 0, bodyRows: 36 }, view: {} },
} as const;

type Out = { stream?: "stdout" | "stderr"; text: string };
/** What one run of the CLI says, and how it ends; without a code it stays until it is ended. */
type Run = { out?: Out[]; code?: number; fails?: boolean };

type World = {
  clock: ReturnType<typeof mock.clock>;
  /** The argument lists of every process that was started, and of the ones that still run. */
  started: string[][];
  folders: (string | undefined)[];
  running: () => string[][];
  /** Says more on the last `watch` that was started, as it is or as a line of JSON, or ends it. */
  print: (text: string) => Promise<void>;
  say: (value: unknown) => Promise<void>;
  end: (code: number) => Promise<void>;
  /** The files that were read. */
  read: string[];
  toasts: string[];
  copied: string[];
  opened: number;
  closed: number;
};

const line = (value: unknown): Out => ({ text: `${JSON.stringify(value)}\n` });

function world(on: On, options: { files?: string[]; env?: Record<string, string>; runs?: Record<string, Run[]>; system?: string; manifest?: string; copyFails?: boolean; isHeadless?: boolean } = {}): World {
  const files = options.files ?? [CLI];
  const runs: Record<string, Run[]> = { ...options.runs };
  const live = new Set<string[]>();
  let wake: (() => void) | undefined;
  let more: (Out | { code: number })[] = [];
  const clock = mock.clock(on, { now: NOW });
  const w: World = {
    clock,
    started: [],
    folders: [],
    running: () => [...live],
    print: async (text) => {
      more.push({ text });
      wake?.();
      await clock.settle();
    },
    say: (value) => w.print(line(value).text),
    end: async (code) => {
      more.push({ code });
      wake?.();
      await clock.settle();
    },
    read: [],
    toasts: [],
    copied: [],
    opened: 0,
    closed: 0,
  };
  mock.env(on, { HOME, PATH: "relative/bin:/usr/bin:/bin", DISPLAY: ":0", ...options.env });
  on("session.start", () => ({ cwd: "/work" }));
  on("session.end", (_, e) => ({ sessionId: e.sessionId }));
  on("command.register", (_, e) => ({ value: { command: e.name } }));
  on("ui.open", () => {
    w.opened += 1;
    return options.isHeadless ? { value: { isPlaced: false, reason: "no surface" } } : { value: { isPlaced: true } };
  });
  on("ui.close", () => {
    w.closed += 1;
    return { value: undefined };
  });
  on("ui.toast", (_, e) => {
    w.toasts.push(e.text);
    return { value: undefined };
  });
  on("ui.copy", (_, e) => {
    w.copied.push(e.text);
    return options.copyFails ? { value: { isCopied: false, reason: "no-clipboard" } } : { value: { isCopied: true } };
  });
  on("fs.stat", (_, e) => (files.includes(e.path) ? { value: { kind: "file", size: 1, mtimeMs: 0, isLink: false } } : { deny: `ENOENT ${e.path}` }));
  on("fs.read", (_, e) => {
    w.read.push(e.path);
    return options.manifest === undefined ? { deny: `ENOENT ${e.path}` } : { value: options.manifest };
  });
  on("process.run", () => ({ value: { exitCode: 0, stdout: `${options.system ?? "Linux"}\n`, stderr: "", isStdoutTruncated: false, isStderrTruncated: false } }));
  on("process.spawn", async function* (_, e, next) {
    const argv = [...e.argv];
    w.started.push(argv);
    w.folders.push(e.cwd);
    live.add(argv);
    try {
      const list = runs[argv[0] === CLI ? argv[1]! : argv[0]!] ?? [{ code: 0 }];
      const run = list.length > 1 ? list.shift()! : list[0]!;
      if (run.fails) throw new Error("spawn EACCES");
      for (const o of run.out ?? []) yield { stream: o.stream ?? "stdout", text: o.text };
      if (run.code !== undefined) return { value: { code: run.code, signal: null } };
      for (;;) {
        for (const m of more.splice(0)) {
          if ("code" in m) return { value: { code: m.code, signal: null } };
          yield { stream: "stdout" as const, text: m.text };
        }
        // Claude Code ends the process when the stream is closed; here that is this signal.
        if (next.signal.aborted) return { value: { code: null, signal: "SIGTERM" } };
        await new Promise<void>((r) => {
          wake = r;
          next.signal.addEventListener("abort", () => r());
        });
      }
    } finally {
      live.delete(argv);
    }
  });
  return w;
}

type Shape = { type: string; props?: { label?: string; href?: string; key?: string }; children?: unknown[] };
const shape = (tree: unknown): Shape => tree as Shape;

/** What a drawing shows, one line per row of it. A button says its label in brackets. */
function texts(tree: unknown): string {
  const rows: string[] = [];
  const text = (e: unknown): string => (typeof e === "string" ? e : (shape(e).children ?? []).map(text).join(""));
  const visit = (e: Shape): void => {
    if (e.type === "Box") for (const c of e.children ?? []) visit(shape(c));
    else rows.push((e.children ?? []).length > 0 ? text(e) : `[${e.props?.label}]`);
  };
  visit(shape(tree));
  return rows.join("\n");
}

/** Every string anywhere in a drawing: texts, labels, keys, addresses. */
function strings(value: unknown): string[] {
  if (typeof value === "string") return [value];
  return typeof value === "object" && value !== null ? Object.values(value).flatMap(strings) : [];
}

const COMMAND = {
  command: "bridgewatch",
  args: "",
  origin: { kind: "composer" },
  presentation: { isFullscreen: true, columns: 120 },
} as const;

const says = (...watches: Record<string, unknown>[]): Run => ({ out: [line(snapshotOf(watches))] });
const watching = (w: World): number => w.running().filter((a) => a[1] === "watch").length;
const FAILED = says(watch({ rows: [failed()] }));
const JOB = "watch:web-main/job:501";

const LOG = {
  lines: ["$ npm test", "  ✗ answers the health check", "", "    AssertionError: expected 200, got 503", "      at health.test.ts:41:28", "ERROR: Job failed: exit code 1"],
  truncated: false,
};

test("one command opens the pane and closes it, and puts nothing into the conversation", async ($, on) => {
  const w = world(on, { runs: { watch: [FAILED] } });
  await $.session.start({ surface: "terminal", isInteractive: true, cwd: "/work" });
  expect(await $.command.run(COMMAND)).toEqual({});
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toBe(
    [
      "▾ ✗ web-main  failed",
      "main · 3f2a91c · push · 4m ago",
      "Answer the health check before the cache is warm",
      "✗ deploy-web  failed: unit tests",
      "▸ ✗ unit tests  failed, 3m 07s",
      "AssertionError: expected 200, got 503",
      "✓ docs  passed",
      "[Open pipeline #318]",
      "[Open commit]",
      "Tab and Enter open a line. /bridgewatch closes the pane.",
    ].join("\n"),
  );
  // One process, from the home directory. The configuration, which can hold a secret, is never asked for.
  expect(w.started).toEqual([WATCH]);
  expect(w.folders).toEqual([HOME]);
  expect(w.running()).toEqual([WATCH]);
  expect(await $.command.run(COMMAND)).toEqual({});
  await w.clock.settle();
  expect([w.opened, w.closed]).toEqual([1, 1]);
  expect(w.running()).toEqual([]);
});

test("says that it reads until the first snapshot is there, and follows every one after it", async ($, on) => {
  const w = world(on, { runs: { watch: [{}] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toBe("Reading the watches…");
  await w.say(snapshotOf([watch({ rows: [row({ state: "running", deploy: "in_progress", live: true, eta: { typical_secs: 540, elapsed_secs: 300 } })] })]));
  expect(texts(await ui.drawn())).toContain("▸ ● web-main  running, about 4m left");
  // The time left goes on between two snapshots.
  await w.clock.advance(60_000);
  expect(texts(await ui.drawn())).toContain("running, about 3m left");
  await w.say({ notify: { watch: "web-main", kind: "deployed", pipeline_id: 4821, title: "t", body: "b", url: null } });
  await w.say(snapshotOf([watch()]));
  expect(texts(await ui.drawn())).toContain("▸ ✓ web-main  deployed");
});

test("where nothing draws the pane, nothing is started", async ($, on) => {
  const w = world(on, { isHeadless: true, runs: { watch: [FAILED] } });
  await $.command.run(COMMAND);
  await $.command.run(COMMAND);
  await w.clock.settle();
  expect([w.opened, w.closed]).toEqual([2, 2]);
  expect(w.started).toEqual([]);
});

test("opening and closing quickly leaves one process, or none", async ($, on) => {
  const w = world(on, { runs: { watch: [FAILED] } });
  // Nothing waits for the one before: open, close, open, close, open.
  await Promise.all([1, 2, 3, 4, 5].map(() => $.command.run(COMMAND)));
  await w.clock.settle();
  expect(watching(w)).toBe(1);
  expect(w.running()).toHaveLength(1);
  // Close and open again at the moment the process is on its way.
  for (let i = 0; i < 4; i += 1) {
    await $.command.run(COMMAND);
    await $.command.run(COMMAND);
  }
  await w.clock.settle();
  expect(w.running()).toEqual([WATCH]);
  await $.command.run(COMMAND);
  await w.clock.settle();
  expect(w.running()).toEqual([]);
  // And none comes back by itself.
  await w.clock.advance(10 * 60_000);
  expect(w.running()).toEqual([]);
});

test("the process ends when the session does, and stays over /clear", async ($, on) => {
  const w = world(on, { runs: { watch: [FAILED] } });
  const end = (reason: "clear" | "prompt_input_exit") => $.session.end({ reason, sessionId: "s1", resume: { id: "s1" } } as unknown as Parameters<typeof $.session.end>[0]);
  await $.command.run(COMMAND);
  await w.clock.settle();
  await end("clear");
  await w.clock.settle();
  expect(watching(w)).toBe(1);
  await end("prompt_input_exit");
  await w.clock.settle();
  expect(w.running()).toEqual([]);
});

test("a pane that cannot be drawn takes its process with it", async ($, on) => {
  // More than Claude Code draws in one pane (20,000 elements).
  const w = world(on, { runs: { watch: [says(...Array.from({ length: 4_000 }, (_, i) => watch({ id: `w${i}` })))] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  expect(watching(w)).toBe(1);
  await $.ui.mount({ ...PANE, surface: "terminal" });
  await w.clock.settle();
  expect(w.running()).toEqual([]);
});

test("no CLI: says how to get it, and finds it once it is there", async ($, on) => {
  const files: string[] = [];
  const w = world(on, { files, runs: { watch: [FAILED] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toBe(
    [
      "The bridgewatch CLI was not found.",
      "This pane shows what it reads. Install it in a terminal:",
      "npm install -g bridgewatch",
      "Other ways:",
      "github.com/distronode-corporation/bridgewatch#install",
      "[Try again]",
    ].join("\n"),
  );
  expect(w.started).toEqual([]);
  files.push(CLI);
  await ui.press({ key: "again" });
  await w.clock.settle();
  expect(texts(await ui.drawn())).toContain("✗ web-main  failed");
});

test("finds the CLI on PATH first, never in a folder that is not a full path", async ($, on) => {
  const w = world(on, { files: ["relative/bin/bridgewatch", "/usr/bin/bridgewatch", CLI] });
  await $.command.run(COMMAND);
  await w.clock.settle();
  expect(w.started.map((a) => a[0])).toEqual(["/usr/bin/bridgewatch"]);
});

test("no configuration, or one that does not load: waits for the person", async ($, on) => {
  const w = world(on, {
    runs: {
      watch: [{ out: [{ stream: "stderr", text: `warning: accounts.work.token: runs a program: "print-token ${INVENTED}"\nerror: cannot load configuration: no conf` }, { stream: "stderr", text: "iguration file found" }], code: 78 }],
    },
  });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  const drawn = texts(await ui.drawn());
  expect(drawn).toBe(
    [
      "bridgewatch has no configuration it can use.",
      "error: cannot load configuration: no configuration file found",
      "Check it in a terminal:",
      "bridgewatch config validate",
      "A first configuration:",
      "github.com/distronode-corporation/bridgewatch#quick-start",
      "[Try again]",
    ].join("\n"),
  );
  await w.clock.advance(10 * 60_000);
  expect(w.started.filter((a) => a[1] === "watch")).toHaveLength(1);
});

test("an account that is not signed in: says the command, in the watch and for the whole CLI", async ($, on) => {
  const error = 'account "github" is not signed in to GitHub: sign in again in Settings, or run bridgewatch auth login --account github';
  const w = world(on, { runs: { watch: [{ out: [line(snapshotOf([watch({ rows: [], error })], [`web-main: ${error}`]))] }, { out: [{ stream: "stderr", text: `error: ${error}\n` }], code: 70 }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toContain("▸ ? web-main  no verdict\nThe account github is not signed in. In a terminal:\nbridgewatch auth login --account github\n");
  await w.end(0);
  await w.clock.advance(1_000);
  expect(texts(await ui.drawn())).toContain("An account is not signed in.");
});

test("a CLI that ends is started again, later each time, and the last snapshot stays", async ($, on) => {
  const dies: Run = { out: [{ stream: "stderr", text: "error: the connection was closed\n" }], code: 70 };
  const w = world(on, { runs: { watch: [FAILED, dies, dies, FAILED] } });
  const starts = (): number => w.started.filter((a) => a[1] === "watch").length;
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await w.end(70);
  expect(texts(await ui.drawn())).toStartWith("bridgewatch stopped.\nbridgewatch exited with 70\nIt is started again by itself.\n[Try again]\n▾ ✗ web-main  failed\n");
  expect(starts()).toBe(1);
  await w.clock.advance(999);
  expect(starts()).toBe(1);
  await w.clock.advance(1);
  expect(starts()).toBe(2);
  expect(texts(await ui.drawn())).toContain("error: the connection was closed");
  await w.clock.advance(1_999);
  expect(starts()).toBe(2);
  await w.clock.advance(1);
  expect(starts()).toBe(3);
  await w.clock.advance(4_000);
  expect(starts()).toBe(4);
  expect(texts(await ui.drawn())).toStartWith("▾ ✗ web-main  failed\n");
  expect(watching(w)).toBe(1);
});

test("Try again shows no older verdict while the new process has said nothing", async ($, on) => {
  const w = world(on, { runs: { watch: [says(watch()), {}] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await w.end(70);
  expect(texts(await ui.drawn())).toContain("▸ ✓ web-main  deployed");
  await ui.press({ key: "again" });
  expect(texts(await ui.drawn())).toBe("Reading the watches…");
  await w.clock.advance(10 * 60_000);
  expect(texts(await ui.drawn())).toBe("Reading the watches…");
  await w.say(snapshotOf([watch({ rows: [failed()] })]));
  expect(texts(await ui.drawn())).toStartWith("▾ ✗ web-main  failed\n");
});

const UNREADABLE = "The last update could not be read.\nThe next one that can be is shown by itself.\nIf this stays, update the CLI and this plugin to the same version.\n[Try again]";

for (const [what, text] of [
  ["is not JSON", "error\n"],
  ["has another shape", '{"watches":[]}\n'],
] as const) {
  test(`an update that ${what} takes the older verdict away, until one can be read`, async ($, on) => {
    const w = world(on, { runs: { watch: [says(watch())] } });
    await $.command.run(COMMAND);
    await w.clock.settle();
    const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
    expect(texts(await ui.drawn())).toContain("deployed");
    await w.print(text);
    expect(texts(await ui.drawn())).toBe(UNREADABLE);
    await w.say(snapshotOf([watch({ rows: [failed()] })]));
    expect(texts(await ui.drawn())).toStartWith("▾ ✗ web-main  failed\n");
    // The same process all the time.
    expect(w.started.filter((a) => a[1] === "watch")).toHaveLength(1);
  });
}

test("says so when the first update cannot be read", async ($, on) => {
  const w = world(on, { runs: { watch: [{}] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await w.print("{}\n");
  expect(texts(await ui.drawn())).toBe(UNREADABLE);
});

test("a process that ends in the middle of a line is one that stopped, and the last snapshot stays", async ($, on) => {
  const w = world(on, { runs: { watch: [says(watch())] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await w.print('{"icon_state":"fai');
  await w.end(70);
  expect(texts(await ui.drawn())).toStartWith("bridgewatch stopped.\nbridgewatch exited with 70\nIt is started again by itself.\n[Try again]\n▸ ✓ web-main  deployed\n");
});

test("a CLI that cannot be started says so, and is tried again", async ($, on) => {
  const w = world(on, { runs: { watch: [{ fails: true }, FAILED] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toBe("bridgewatch stopped.\nerror: it could not be started\nIt is started again by itself.\n[Try again]");
  await w.clock.advance(1_000);
  expect(texts(await ui.drawn())).toStartWith("▾ ✗ web-main  failed\n");
});

test("a CLI older than what the pane asks of it: says which version it needs, and waits for the person", async ($, on) => {
  const old: Run = { out: [{ stream: "stderr", text: "error: unexpected argument '--read-only' found\n\nUsage: bridgewatch watch --json\n\nFor more information, try '--help'.\n" }], code: 64 };
  const w = world(on, { manifest: '{"name":"bridgewatch","version":"9.8.7"}', runs: { watch: [old, FAILED] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(texts(await ui.drawn())).toBe(
    [
      "The bridgewatch CLI is too old for this pane.",
      "It needs version 9.8.7 or newer. Update it in a terminal:",
      "npm install -g bridgewatch@latest",
      "Other ways:",
      "github.com/distronode-corporation/bridgewatch#install",
      "[Try again]",
    ].join("\n"),
  );
  expect(w.read).toHaveLength(1);
  expect(w.read[0]).toEndWith("/.claude-plugin/plugin.json");
  // The plain `watch` would write what the other programs announce from, so it is never the way out.
  await w.clock.advance(10 * 60_000);
  expect(w.started.filter((a) => a[1] === "watch")).toEqual([WATCH]);
  await ui.press({ key: "again" });
  await w.clock.settle();
  expect(texts(await ui.drawn())).toStartWith("▾ ✗ web-main  failed\n");
});

for (const manifest of [undefined, "{}", "not JSON"]) {
  test(`a CLI that is too old is said to be so, also when the plugin's own version is not there: ${manifest}`, async ($, on) => {
    const w = world(on, { ...(manifest === undefined ? {} : { manifest }), runs: { watch: [{ code: 64 }] } });
    await $.command.run(COMMAND);
    await w.clock.settle();
    const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
    expect(texts(await ui.drawn())).toStartWith("The bridgewatch CLI is too old for this pane.\nIt needs the version of this plugin. Update it in a terminal:\n");
  });
}

test("a failed job opens to what its log says from the first failing line on, read once", async ($, on) => {
  const w = world(on, { runs: { watch: [FAILED], log: [{ out: [line(LOG)], code: 0 }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await ui.press({ key: JOB });
  await w.clock.settle();
  expect(texts(await ui.drawn())).toContain("▾ ✗ unit tests  failed, 3m 07s\nAssertionError: expected 200, got 503\nat health.test.ts:41:28\nERROR: Job failed: exit code 1\n[Open job]\n");
  await ui.press({ key: JOB });
  expect(texts(await ui.drawn())).toContain("▸ ✗ unit tests  failed, 3m 07s\nAssertionError: expected 200, got 503\n✓ docs");
  await ui.press({ key: JOB });
  await w.clock.settle();
  expect(w.started.filter((a) => a[1] === "log")).toEqual([[CLI, "log", `${SERVER}/octo/web/-/jobs/501`, "--json", "--lines", "200", "--account=work"]]);
});

// Two accounts can share a server, and then the CLI cannot tell from a job's address whose sign-in
// reads its log. A CLI older than the field names no account, and a name may start like an option.
for (const [account, asked] of [["second", ["--account=second"]], ["-c", ["--account=-c"]], [null, []]] as const) {
  test(`a log is read with the account of its watch: ${account}`, async ($, on) => {
    const two = { ...snapshotOf([watch({ account, rows: [failed()] })]), origins: account === null ? undefined : { work: [SERVER], [account]: [SERVER] } };
    const w = world(on, { runs: { watch: [{ out: [line(two)] }], log: [{ out: [line(LOG)], code: 0 }] } });
    await $.command.run(COMMAND);
    await w.clock.settle();
    const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
    await ui.press({ key: JOB });
    await w.clock.settle();
    expect(w.started.filter((a) => a[1] === "log")).toEqual([[CLI, "log", `${SERVER}/octo/web/-/jobs/501`, "--json", "--lines", "200", ...asked]]);
    expect(texts(await ui.drawn())).toContain("at health.test.ts:41:28");
  });
}

for (const [what, run] of Object.entries({
  "that fails": { out: [{ stream: "stderr", text: `error: ${INVENTED}\n` }], code: 70 },
  "that is not one": { out: [{ text: "not json" }], code: 0 },
  "that is too long to keep": { out: [{ text: "x".repeat(300 * 1024) }, { text: "x".repeat(300 * 1024) }] },
  "that never ends": {},
} satisfies Record<string, Run>)) {
  test(`a log ${what} is not shown, and can be asked for again`, async ($, on) => {
    const w = world(on, { runs: { watch: [FAILED], log: [run, { out: [line(LOG)], code: 0 }] } });
    await $.command.run(COMMAND);
    await w.clock.settle();
    const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
    await Promise.race([ui.press({ key: JOB }), w.clock.settle()]);
    await w.clock.advance(30_000);
    const drawn = texts(await ui.drawn());
    expect(drawn).toContain("AssertionError: expected 200, got 503\nThe log could not be read.\n");
    expect(drawn).not.toContain("secret");
    expect(w.running()).toEqual([WATCH]);
    await ui.press({ key: JOB });
    await ui.press({ key: JOB });
    await w.clock.settle();
    expect(texts(await ui.drawn())).toContain("at health.test.ts:41:28");
  });
}

test("a job's address that is none is never handed to the CLI", async ($, on) => {
  const w = world(on, { runs: { watch: [says(watch({ rows: [failed({ bridges: [bridge({ verdict: "failed", jobs: [job({ web_url: "--config=/tmp/x" })] })] })] }))] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await ui.press({ key: JOB });
  expect(w.started.filter((a) => a[1] === "log")).toEqual([]);
  expect(texts(await ui.drawn())).not.toContain("Open job");
});

test("opens a page with the system's opener, as one argument", async ($, on) => {
  const w = world(on, { runs: { watch: [FAILED], "xdg-open": [{ code: 0 }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await ui.press({ key: "watch:web-main/pipeline" });
  await ui.press({ key: "watch:web-main/commit" });
  await w.clock.advance(3_000);
  expect(w.started.slice(1)).toEqual([
    ["xdg-open", `${SERVER}/octo/web/-/pipelines/4821`],
    ["xdg-open", `${SERVER}/octo/web/-/commit/3f2a91c0d4e5b6a7980123456789abcdef012345`],
  ]);
  expect([w.toasts, w.copied]).toEqual([[], []]);
});

test("on a Mac the opener is `open`, and one that stays is a browser that runs", async ($, on) => {
  const w = world(on, { system: "Darwin", env: { DISPLAY: "" }, runs: { watch: [FAILED], open: [{}] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "desktop" });
  await Promise.race([ui.press({ key: "watch:web-main/pipeline" }), w.clock.settle()]);
  await w.clock.advance(3_000);
  expect(w.started.at(-1)).toEqual(["open", `${SERVER}/octo/web/-/pipelines/4821`]);
  expect(w.toasts).toEqual([]);
});

for (const [what, options] of Object.entries({
  "there is no screen": { env: { DISPLAY: "" } },
  "the opener fails": { runs: { "xdg-open": [{ code: 3 }] } },
  "there is no opener": { runs: { "xdg-open": [{ fails: true }] } },
} as { [what: string]: Parameters<typeof world>[1] })) {
  test(`when ${what} the link is copied`, async ($, on) => {
    const w = world(on, { ...options, runs: { watch: [FAILED], ...options?.runs } });
    await $.command.run(COMMAND);
    await w.clock.settle();
    const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
    await ui.press({ key: "watch:web-main/pipeline" });
    await w.clock.settle();
    expect(w.copied).toEqual([`${SERVER}/octo/web/-/pipelines/4821`]);
    expect(w.toasts).toEqual(["The link is copied: no browser could be started here."]);
  });
}

test("over SSH a link is one the terminal opens, or is copied; no opener is started", async ($, on) => {
  const w = world(on, { env: { SSH_CONNECTION: "192.0.2.1 50000 192.0.2.2 22" }, copyFails: true, runs: { watch: [FAILED] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  expect(await ui.find({ type: "Link" })).toMatchObject({ props: { href: `${SERVER}/octo/web/-/pipelines/4821`, label: "Open pipeline #318" } });
  expect(texts(await ui.drawn())).toContain("[Copy link to pipeline #318]\n[Copy link to commit]");
  await ui.press({ key: "watch:web-main/commit" });
  expect(w.started).toEqual([WATCH]);
  // No clipboard either: then the address itself is said.
  expect(w.toasts).toEqual([`No browser could be started here: ${SERVER}/octo/web/-/commit/3f2a91c0d4e5b6a7980123456789abcdef012345`]);
});

test("what the CLI warns of is not shown, and a snapshot that names no server gives no links", async ($, on) => {
  const nameless = { ...snapshotOf([watch({ rows: [failed()] })]), origins: undefined };
  const w = world(on, { runs: { watch: [{ out: [{ stream: "stderr", text: `warning: runs "print-token ${INVENTED}"\n` }, line(nameless)] }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  const failing = await ui.drawn();
  await w.end(1);
  const ended = await ui.drawn();
  for (const drawn of [failing, ended]) {
    expect(strings(drawn).join("\n")).not.toContain("secret");
    expect(texts(drawn)).toContain("✗ web-main  failed");
    expect(texts(drawn)).not.toContain("Open");
  }
  expect([w.toasts, w.copied]).toEqual([[], []]);
});

test("names from outside are text: no escape, no hidden character, no link of their own, in a drawing of either app", async ($, on) => {
  const nasty = "a\u001b]8;;https://evil.example\u0007b\u001b]8;;\u0007\u001b[31mc\u001b[2J\u0000\u0007\u0008\u009b1mde\u202efg\u2066\u200b\u00ad\nh\ttab\ud800";
  const names = (o: Record<string, unknown>): Record<string, unknown> => ({ ...o, name: nasty });
  const evil = row({
    state: "failed",
    ref: nasty,
    sha7: nasty,
    source: nasty,
    title: nasty,
    web_url: "https://gitlab.example.com@evil.example/octo/web/-/pipelines/4821",
    parent_jobs: [names(job({ id: 7, failure: nasty, web_url: "javascript:alert(1)" }))],
    bridges: [names(bridge({ verdict: nasty, verdict_jobs: [nasty], jobs: [names(job({ id: 8, web_url: "https://evil.example/octo/web/-/jobs/8" }))] }))],
  });
  const w = world(on, { runs: { watch: [says(names(watch({ rows: [evil], error: nasty })))], log: [{ out: [line({ lines: [nasty, nasty], truncated: false })], code: 0 }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  for (const surface of ["terminal", "desktop"] as const) {
    const ui = await $.ui.mount({ ...PANE, surface });
    await ui.press({ key: "watch:web-main/job:8" });
    await w.clock.settle();
    const all = strings(await ui.drawn());
    expect(all.length).toBeGreaterThan(20);
    for (const s of all) expect(s).not.toMatch(/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]|evil|javascript/u);
    expect(all.join(" ")).toContain("abcde");
    expect(await ui.find({ type: "Link" })).toBeUndefined();
    await ui.press({ key: "watch:web-main/job:8" });
    await ui.unmount();
  }
});

test("only reading commands of the CLI are ever started", async ($, on) => {
  const w = world(on, { runs: { watch: [says(watch({ actions: true, rows: [failed({ state: "parked_gate", parent_jobs: [job({ id: 9, class: "gate", status: "manual" })] })] }))], log: [{ out: [line(LOG)], code: 0 }] } });
  await $.command.run(COMMAND);
  await w.clock.settle();
  const ui = await $.ui.mount({ ...PANE, surface: "terminal" });
  await ui.press({ key: "watch:web-main" });
  // Everything that can be pressed, pressed.
  const keys = (await ui.findAll({ type: "Button" })).map((b) => String((b.props as { key?: string }).key));
  expect(keys).toHaveLength(4);
  for (const key of keys.slice(1)) await ui.press({ key });
  await w.clock.advance(3_000);
  const asked = new Set(w.started.map((a) => (a[0] === CLI ? a.slice(1) : a).join(" ").replace(/https:\S*/, "<page>")));
  expect([...asked].sort()).toEqual(["log <page> --json --lines 200 --account=work", "watch --json --read-only", "xdg-open <page>"]);
});
