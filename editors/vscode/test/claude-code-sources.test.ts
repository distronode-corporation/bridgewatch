// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// What the Claude Code plugin (editors/claude-code/) can do at all, read from its source:
// every call to Claude Code, every event it hooks and every command of the CLI is on a list
// here. A call that writes to the conversation, a file or a server is on none, so a change
// that adds one has to say so. It is here because a test of `claude plugin test` cannot read
// files.

import { readFileSync, readdirSync } from "node:fs";

import { expect, test } from "vitest";

const read = (folder: string): string[] =>
  readdirSync(new URL(`../../claude-code/${folder}/`, import.meta.url))
    .filter((f) => /\.tsx?$/.test(f))
    .map((f) => readFileSync(new URL(`../../claude-code/${folder}/${f}`, import.meta.url), "utf8").replace(/^\s*(?:\/\/|\/?\*).*$/gm, ""));
const hooks = read("hooks").join("\n");
const all = [hooks, ...read("shared")].join("\n");
const found = (text: string, what: RegExp): string[] => [...new Set([...text.matchAll(what)].map((m) => m[1]!))].sort();

test("the calls to Claude Code are these, and none of them writes to the conversation", () => {
  expect(found(hooks, /\$\.(\w+(?:\.\w+)?)/g)).toEqual([
    "clock.after",
    "clock.every",
    "clock.now",
    "clock.sleep",
    "command.register",
    "env.get",
    "fs.read",
    "fs.stat",
    "plugin.root",
    "process.run",
    "process.spawn",
    "ui.close",
    "ui.copy",
    "ui.invalidate",
    "ui.open",
    "ui.resolve",
    "ui.toast",
  ]);
  // No other way to one of them: `$` is handed on, and never taken apart.
  expect(all.match(/\$\[|\$\?\.|\}\s*=\s*\$(?!\.)|=\s*\$\s*[;,\n]/g)).toBe(null);
});

test("the one file it reads is its own", () => {
  expect(found(hooks, /\$\.fs\.read\(([^)]*)\)/g)).toEqual(["`${$.plugin.root}/.claude-plugin/plugin.json`"]);
});

test("the events it hooks are these", () => {
  expect(found(hooks, /\bon\(\s*"([^"]+)"/g)).toEqual(["command.run", "session.end", "session.start", "ui.close", "ui.render"]);
});

test("the CLI is only asked to read", () => {
  expect(found(hooks, /\b(?:spawnCli|output)\(\$, \[([^\]]*)\]/g)).toEqual(['"log", url, "--json", "--lines", LOG_TAIL, ...account', '"watch", "--json", "--read-only"']);
  expect(found(hooks, /\baccount = (.*);/g)).toEqual(["line.job.account === null ? [] : [`--account=${line.job.account}`]"]);
  expect(found(hooks, /(\b(?:spawnCli|output)\(\$, [^[])/g)).toEqual(["spawnCli($, a"]);
  expect(found(hooks, /\bargv: (\[[^\]]*\])/g)).toEqual(["[cli, ...args]", "[opener, url]"]);
});

test("nothing is fetched, kept or run any other way, and every import is a file of the plugin", () => {
  expect(all.match(/\b(?:fetch|eval|Function|XMLHttpRequest|WebSocket|localStorage|import)\s*\(/g)).toBe(null);
  for (const from of found(all, /\bfrom "([^"]+)"/g)) expect(from === "claude-code" || /^\.\.?\/[\w/]+$/.test(from)).toBe(true);
  expect(all.match(/(?<!type )\{[^}]*\} from "claude-code"/g)).toBe(null);
});
