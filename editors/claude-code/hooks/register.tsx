// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The bridgewatch pane: /bridgewatch opens it and closes it again. While it is open one
// `bridgewatch watch --json --read-only` runs, and the pane draws what that says. Everything is
// read through the CLI, with the configuration and the sign-in it has; this plugin keeps no token
// and no file, runs no command that changes anything, and puts nothing into the conversation.

import type { EngineInterface, HookStream, ProcessSpawnChunk, ProcessSpawnResult, Register, RenderSurface } from "claude-code";

import { LineSplitter, lineEvents } from "../shared/events";
import { BACKOFF_MS, EXIT, classifyExit, installDirs } from "../shared/problems";
import { type JobView, type Snapshot, logTail } from "../shared/snapshot";
import { webOrigins } from "./links";
import { type Line, type LogView, type Tone, type Trouble, logView, problemLines, snapshotLines } from "./pane";

const PANE = "bridgewatch";
const COLORS = { good: "success", bad: "error", warn: "warning", busy: "suggestion", quiet: "inactive" } as const satisfies Record<Tone, string>;
/** How often the ages and the times left are written anew. */
const TICK_MS = 30_000;
/** The most text one short run of the CLI may hand over, and the longest it may take. */
const MAX_OUTPUT = 512 * 1024;
const MAX_WAIT_MS = 30_000;
/** How far back a job's log is read, in lines. */
const LOG_TAIL = "200";
/** What of the CLI's error output is kept, to explain why it ended. */
const MAX_ERRORS = 16 * 1024;
/** How long an opener gets to say that there is no browser. */
const OPEN_MS = 3_000;

type Child = HookStream<ProcessSpawnChunk, ProcessSpawnResult>;
type Timer = { cancel: () => void };

// Everything here lasts as long as the pane is open. A reload of the plugin starts it empty,
// and Claude Code ends the processes of the old one.
let isOpen = false;
/** The command that was typed last, until it is done. */
let turn: Promise<void> = Promise.resolve();
/** Counts up with every start and stop, so what an older run still does is for nothing. */
let run = 0;
let snapshot: Snapshot | null = null;
let received = 0;
let problem: Trouble | null = null;
/** The CLI that runs, and the servers a link may go to. */
let cli = "";
let home = "";
let origins: string[] = [];
/** The session runs on another computer, where a browser would be of no use. */
let isRemote = false;
const children = new Set<Child>();
const timers = new Set<Timer>();
const toggled = new Map<string, boolean>();
const logs = new Map<string, LogView>();

/** Ends every process and timer of this pane. Resolves once the processes are gone. */
async function stop(): Promise<void> {
  run += 1;
  for (const t of timers) t.cancel();
  timers.clear();
  await Promise.allSettled([...children].map((c) => c.return({ code: null, signal: null })));
}

/** `fn` once, unless the pane is closed before. */
function later($: EngineInterface, ms: number, fn: () => void): Timer {
  const timer: Timer = $.clock.after(ms, () => {
    timers.delete(timer);
    fn();
  });
  timers.add(timer);
  return timer;
}

function forget(): void {
  snapshot = null;
  problem = null;
  origins = [];
  toggled.clear();
  logs.clear();
}

/** Starts the CLI, after whatever ran before is gone: two at a time would both read the servers. */
async function start($: EngineInterface): Promise<void> {
  const stopped = stop();
  const mine = run;
  // ⛔ The verdicts go with the message above them: without it an old "deployed" reads as
  // today's, for as long as the new process says nothing.
  snapshot = null;
  problem = null;
  // What an older run was reading is not coming any more.
  logs.clear();
  $.ui.invalidate("ui.render");
  await stopped;
  if (mine !== run) return;
  timers.add($.clock.every(TICK_MS, () => $.ui.invalidate("ui.render")));
  await launch($, mine, 0);
}

/** Every place the CLI can be in, in the order they are searched: PATH, then where its installers put it. */
async function places($: EngineInterface): Promise<string[]> {
  home = (await $.env.get("HOME")) ?? "";
  isRemote = (await $.env.get("SSH_CONNECTION")) !== undefined;
  const path = ((await $.env.get("PATH")) ?? "").split(":").filter((d) => d.startsWith("/"));
  return [...path, ...installDirs(home)].map((d) => `${d}/bridgewatch`);
}

/** The first of them that is a file, or "". */
async function findCli($: EngineInterface): Promise<string> {
  for (const file of await places($)) {
    const found = await $.fs.stat(file).catch(() => null);
    if (found?.kind === "file") return file;
  }
  return "";
}

/** Runs the CLI with no shell, from the home directory: it reads its own configuration, and nothing of the project that is open. */
function spawnCli($: EngineInterface, args: string[]): Child {
  const child = $.process.spawn({ argv: [cli, ...args], cwd: home, env: { NO_COLOR: "1" } });
  children.add(child);
  return child;
}

/**
 * What a short run of the CLI printed, or null when it failed, took too long or printed more
 * than MAX_OUTPUT. Why is never said: the error output can quote the configuration.
 */
async function output($: EngineInterface, args: string[]): Promise<string | null> {
  const child = spawnCli($, args);
  const limit = later($, MAX_WAIT_MS, () => void child.return({ code: null, signal: null }).catch(() => undefined));
  let text = "";
  try {
    for (;;) {
      const step = await child.next();
      if (step.done === true) return step.value?.code === EXIT.OK ? text : null;
      if (step.value.stream === "stdout") text += step.value.text;
      if (text.length > MAX_OUTPUT) return null;
    }
  } catch {
    return null;
  } finally {
    limit.cancel();
    timers.delete(limit);
    await child.return({ code: null, signal: null }).catch(() => undefined);
    children.delete(child);
  }
}

/**
 * Which servers a link may go to, out of the CLI's configuration. Nothing else of that text is
 * kept (links.ts says why), and no answer means no links. Once the CLI has a field for it this
 * read goes away.
 */
async function readOrigins($: EngineInterface): Promise<string[]> {
  const dump = await output($, ["config", "dump"]);
  return dump === null ? [] : webOrigins(dump);
}

/** The version of this plugin, which is the one of the CLI it was made for. */
async function ownVersion($: EngineInterface): Promise<string | null> {
  try {
    return (JSON.parse(await $.fs.read(`${$.plugin.root}/.claude-plugin/plugin.json`)) as { version?: string }).version ?? null;
  } catch {
    return null;
  }
}

/** One run of `watch`, from finding the CLI to its end, and the next one after it. `attempt` counts the runs without a snapshot. */
async function launch($: EngineInterface, mine: number, attempt: number): Promise<void> {
  cli = await findCli($);
  if (mine !== run) return;
  if (cli === "") {
    show($, { kind: "missing", configured: null });
    return;
  }
  const servers = await readOrigins($);
  if (mine !== run) return;
  origins = servers;

  // ⛔ --read-only: the plain `watch` writes down what it saw for every program that announces
  // (the VS Code extension, a terminal), and the next of them to start would keep quiet about
  // it. It also ends by itself when Claude Code is gone and nobody ended it.
  const child = spawnCli($, ["watch", "--json", "--read-only"]);
  const lines = new LineSplitter();
  const errorLines = new LineSplitter();
  let errors = "";
  let tries = attempt;
  let end: { code: number | null; why: string };
  /** What complete lines say. True when there is something new to draw. */
  const take = (done: string[]): boolean => {
    const events = lineEvents(done);
    for (const e of events) {
      if (e.kind === "snapshot") {
        snapshot = e.snapshot;
        problem = null;
        tries = 0;
      } else if (e.kind === "malformed") {
        // ⛔ Something changed and nobody can say what, so the verdicts before it are not the
        // current ones any more.
        snapshot = null;
        problem = { kind: "unreadable" };
      }
    }
    return events.length > 0;
  };
  // Only what the CLI calls an error: its warnings quote the configuration.
  const takeErrors = (done: string[]): void => {
    for (const l of done) if (l.startsWith("error")) errors = `${errors}${l}\n`.slice(0, MAX_ERRORS);
  };
  try {
    for (;;) {
      const step = await child.next();
      if (mine !== run) return;
      if (step.done === true) {
        // A line it did not finish says nothing: the process ended, and that is said.
        takeErrors([errorLines.end()]);
        end = { code: step.value?.code ?? null, why: errors };
        break;
      }
      if (step.value.stream === "stderr") {
        takeErrors(errorLines.push(step.value.text));
      } else if (take(lines.push(step.value.text))) {
        received = await $.clock.now();
        $.ui.invalidate("ui.render");
      }
    }
  } catch {
    end = { code: null, why: "error: it could not be started" };
  } finally {
    children.delete(child);
  }
  if (mine !== run) return;
  // The command line is always the same, so a CLI that refuses it does not know the flag.
  const trouble: Trouble = end.code === EXIT.USAGE ? { kind: "old", needs: await ownVersion($) } : classifyExit(end.code, end.why);
  if (mine !== run) return;
  show($, trouble);
  // The same CLI and the same configuration give the same answer, so that waits for Try again.
  if (end.code === EXIT.CONFIG || end.code === EXIT.USAGE) return;
  later($, BACKOFF_MS[Math.min(tries, BACKOFF_MS.length - 1)]!, () => void launch($, mine, tries + 1));
}

function show($: EngineInterface, p: Trouble): void {
  problem = p;
  $.ui.invalidate("ui.render");
}

/** A press on a line that opens: turns it around, and reads a job's log the first time. */
async function fold($: EngineInterface, line: Line & { kind: "fold" }): Promise<void> {
  toggled.set(line.key, !line.open);
  $.ui.invalidate("ui.render");
  const url = line.job?.web_url ?? "";
  // An address, so never an option of the CLI, which checks the server itself.
  if (line.job === null || line.open || (logs.get(line.key)?.kind ?? "none") !== "none" || !/^https?:\/\//.test(url)) return;
  const mine = run;
  logs.set(line.key, { kind: "reading" });
  const log = readLog(await output($, ["log", url, "--json", "--lines", LOG_TAIL]), line.job.failure);
  if (mine !== run) return;
  logs.set(line.key, log);
  $.ui.invalidate("ui.render");
}

function readLog(text: string | null, failure: string | null): LogView {
  if (text === null) return { kind: "none" };
  try {
    return logView(logTail(JSON.parse(text)), failure);
  } catch {
    return { kind: "none" };
  }
}

/** Opens a page that `pageUrl` let through in the browser, or copies its address where there is none. */
async function openPage($: EngineInterface, url: string, surface: RenderSurface): Promise<void> {
  if (!isRemote && (await browse($, url))) return;
  const copied = await $.ui.copy({ text: url, surface }).catch(() => null);
  $.ui.toast(copied?.isCopied === true ? "The link is copied: no browser could be started here." : `No browser could be started here: ${url}`);
}

/** Hands `url` to the system's opener, as one argument and with no shell. False when that did not work. */
async function browse($: EngineInterface, url: string): Promise<boolean> {
  const system = await $.process.run(["uname", "-s"]).catch(() => null);
  const isMac = system?.stdout.trim() === "Darwin";
  if (!isMac && ((await $.env.get("DISPLAY")) ?? (await $.env.get("WAYLAND_DISPLAY")) ?? "") === "") return false;
  // xdg-open can stay as long as the browser it started, so an opener that has not ended by then did its work.
  return Promise.race([ends($, isMac ? "open" : "xdg-open", url), $.clock.sleep(OPEN_MS).then(() => true)]);
}

/** Whether `opener url` ended well. */
async function ends($: EngineInterface, opener: string, url: string): Promise<boolean> {
  try {
    const child = $.process.spawn({ argv: [opener, url], cwd: home });
    for (;;) {
      const step = await child.next();
      if (step.done === true) return step.value?.code === 0;
    }
  } catch {
    return false;
  }
}

async function toggle($: EngineInterface): Promise<void> {
  if (isOpen) {
    await $.ui.close({ id: PANE });
    close();
  } else {
    const opened = await $.ui.open({ id: PANE, title: "Bridgewatch", focus: true });
    // Nothing draws it (`claude -p`): then nothing is read either.
    if (!opened.isPlaced) return $.ui.close({ id: PANE });
    isOpen = true;
    void start($);
  }
}

/** The end of the pane, however it was closed. Nothing waits for the processes here; the next start does. */
function close(): void {
  isOpen = false;
  void stop();
  forget();
}

export const register: Register = (on) => {
  on("session.start", async ($, e, next) => {
    await $.command.register({ name: PANE, description: "Open or close the bridgewatch pane: did your push deploy?", immediate: true });
    return next(e);
  });

  on("command.run", { command: PANE }, async ($) => {
    // One after the other, so that typing it twice quickly opens the pane and closes it.
    turn = turn.catch(() => undefined).then(() => toggle($));
    await turn;
    return {};
  });

  // The close mark, the close key and $.ui.close all come through here.
  on("ui.close", { id: PANE }, async ($, e, next) => {
    const closed = await next(e);
    close();
    return closed;
  });

  // After /clear and /resume the window goes on, and so does the pane in it.
  on("session.end", async ($, e, next) => {
    if (e.reason !== "clear" && e.reason !== "resume") close();
    return next(e);
  });

  on("ui.render", { component: "Pane", requestId: PANE }, async ($, e) => {
    const { Box, Button, Link, Text } = $.ui.resolve(e);
    const now = await $.clock.now();
    const draw = (l: Line, i: number) => {
      switch (l.kind) {
        case "fold":
          return (
            <Box paddingLeft={l.depth}>
              <Button key={l.key} label={`${l.name}: ${l.words}`} plain onPress={() => void fold($, l)}>
                {l.open ? "▾ " : "▸ "}
                <Text color={COLORS[l.mark.tone]}>{l.mark.sign}</Text>
                {" "}
                <Text bold>{l.name}</Text>
                {"  "}
                <Text color={COLORS[l.mark.tone]}>{l.words}</Text>
              </Button>
            </Box>
          );
        case "item":
          return (
            <Box paddingLeft={l.depth}>
              <Text>
                <Text color={COLORS[l.mark.tone]}>{l.mark.sign}</Text>
                {` ${l.name}  `}
                <Text color={COLORS[l.mark.tone]}>{l.words}</Text>
              </Text>
            </Box>
          );
        case "text":
          return (
            <Box paddingLeft={l.depth}>
              <Text {...(l.tone === null ? {} : { color: COLORS[l.tone] })}>{l.text}</Text>
            </Box>
          );
        case "links":
          return (
            <Box paddingLeft={l.depth} columnGap={2}>
              {l.links.map((k) => (isRemote ? <Link href={k.url} label={k.label} /> : null))}
              {l.links.map((k) => (
                <Button key={k.key} label={isRemote ? k.label.replace("Open", "Copy link to") : k.label} onPress={(press) => void openPage($, k.url, press.surface)} />
              ))}
            </Box>
          );
      }
    };
    const missing = problem === null ? [] : problemLines(problem);
    const lines = snapshot === null ? [] : snapshotLines(snapshot, { now, received, toggled, logs, origins });
    return (
      <Box flexDirection="column">
        {problem === null ? null : (
          <Box flexDirection="column" marginBottom={1}>
            {missing.map(draw)}
            <Button key="again" label="Try again" onPress={() => void start($)} />
          </Box>
        )}
        {problem === null && snapshot === null ? <Text color={COLORS.quiet}>Reading the watches…</Text> : null}
        {lines.map(draw)}
        {lines.length === 0 ? null : (
          <Box marginTop={1}>
            <Text color={COLORS.quiet}>Tab and Enter open a line. /bridgewatch closes the pane.</Text>
          </Box>
        )}
      </Box>
    );
  }).catch(($, e, next) => {
    // A pane that cannot be drawn is gone, and nothing says so: its process must not stay.
    close();
    return next(e);
  });
};
