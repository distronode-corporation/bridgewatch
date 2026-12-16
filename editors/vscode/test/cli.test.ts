// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, join, relative } from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import {
  EXIT,
  classifyExit,
  defaultSpawner,
  fallbackDirs,
  isMissing,
  messageLines,
  redact,
  resolveCli,
  runOnce,
  signInProblem,
  withConfig,
} from "../src/cli";
import { FAKE_CLI, Rig } from "./helpers";

const NOT_SIGNED_IN =
  'account "github" is not signed in to GitHub: sign in again in Settings (Accounts, Token source), or run bridgewatch auth login --account github';
const EXPIRED =
  'the GitLab sign-in of account "work" has expired or was revoked: sign in again in Settings (Accounts, Token source), or run bridgewatch auth login --account work';

let rig: Rig | null = null;
afterEach(() => {
  rig?.cleanup();
  rig = null;
});

function dirWith(names: { name: string; mode: number; dir?: boolean }[]): string {
  rig = new Rig();
  const dir = join(rig.dir, "bin");
  mkdirSync(dir);
  for (const n of names) {
    if (n.dir) mkdirSync(join(dir, n.name));
    else {
      writeFileSync(join(dir, n.name), "#!/bin/sh\n");
      chmodSync(join(dir, n.name), n.mode);
    }
  }
  return dir;
}

describe("resolveCli", () => {
  it("uses the configured path when it is an executable file", async () => {
    expect(await resolveCli(FAKE_CLI, undefined, [])).toBe(FAKE_CLI);
    expect(await resolveCli(`  ${FAKE_CLI}  `, undefined, [])).toBe(FAKE_CLI);
  });

  it("refuses a configured path that is not an executable file, or is relative", async () => {
    const dir = dirWith([{ name: "bridgewatch", mode: 0o644 }]);
    expect(await resolveCli(join(dir, "bridgewatch"), undefined, [])).toBeNull();
    expect(await resolveCli(dir, undefined, [])).toBeNull();
    expect(await resolveCli(join(dir, "nothing"), undefined, [])).toBeNull();
    expect(await resolveCli(relative(process.cwd(), FAKE_CLI), undefined, [])).toBeNull();
  });

  it("expands a leading ~ to the home directory", async () => {
    const underHome = FAKE_CLI.startsWith(`${homedir()}/`) ? `~${FAKE_CLI.slice(homedir().length)}` : null;
    if (underHome !== null) expect(await resolveCli(underHome, undefined, [])).toBe(FAKE_CLI);
    expect(await resolveCli("~", undefined, [])).toBeNull();
  });

  it("searches PATH, skipping relative and empty entries and what is not executable, then the fallbacks", async () => {
    const bad = dirWith([{ name: "bridgewatch", mode: 0o644 }]);
    const good = join(rig!.dir, "good");
    mkdirSync(good);
    writeFileSync(join(good, "bridgewatch"), "#!/bin/sh\n");
    chmodSync(join(good, "bridgewatch"), 0o755);
    const dirOnly = join(rig!.dir, "dironly");
    mkdirSync(join(dirOnly, "bridgewatch"), { recursive: true });
    expect(await resolveCli("", ["", "relative/bin", bad, dirOnly, good].join(delimiter), [])).toBe(join(good, "bridgewatch"));
    expect(await resolveCli("", bad, [good])).toBe(join(good, "bridgewatch"));
    expect(await resolveCli("", undefined, [bad])).toBeNull();
  });

  it("names the usual install locations as fallbacks", () => {
    expect(fallbackDirs("/home/u")).toEqual(["/opt/homebrew/bin", "/usr/local/bin", "/home/u/.cargo/bin", "/home/u/.local/bin", "/home/u/.npm-global/bin"]);
    expect(fallbackDirs()[2]).toBe(join(homedir(), ".cargo", "bin"));
  });
});

describe("arguments and text", () => {
  it("puts --config ahead of the subcommand only when one is set", () => {
    expect(withConfig({ cliPath: "", configPath: "" }, ["watch", "--json"])).toEqual(["watch", "--json"]);
    expect(withConfig({ cliPath: "", configPath: " /c/bw.toml " }, ["watch"])).toEqual(["--config", "/c/bw.toml", "watch"]);
  });

  it("redacts anything shaped like a token", () => {
    expect(redact("token glpat-AbCdEf0123456789xyz in a line")).toBe("token [redacted] in a line");
    expect(redact("ghp_0123456789abcdefghijABCDEFGHIJ and github_pat_11ABCDEFG0123456789_abcdefghijk")).toBe("[redacted] and [redacted]");
    expect(redact("Authorization: Bearer abc.def-ghi_jkl012")).toBe("Authorization: Bearer [redacted]");
    expect(redact("PRIVATE-TOKEN: abcdefghijklmnop")).toBe("PRIVATE-TOKEN: [redacted]");
    expect(redact("nothing secret here")).toBe("nothing secret here");
  });

  it("drops the CLI's log lines from stderr and keeps what it says to a person", () => {
    const stderr = [
      "2026-12-16T19:40:26.422620Z  INFO bridgewatch: using x.toml: 1 watch(es)",
      "warning: x.toml:10:1: watches.0.deploy_markers: primary watch with no deploy markers",
      "",
      "error: cannot load configuration: no configuration file found",
    ].join("\n");
    expect(messageLines(stderr)).toEqual(["warning: x.toml:10:1: watches.0.deploy_markers: primary watch with no deploy markers", "error: cannot load configuration: no configuration file found"]);
  });

  it("recognises both sign-in sentences and the account they name", () => {
    expect(signInProblem(NOT_SIGNED_IN)).toEqual({ kind: "not_signed_in", account: "github", message: NOT_SIGNED_IN });
    expect(signInProblem(EXPIRED)).toMatchObject({ kind: "not_signed_in", account: "work" });
    expect(signInProblem('account "x" is not signed in to GitLab')).toMatchObject({ account: null });
    expect(signInProblem("server error (502)")).toBeNull();
  });

  it("classifies an exit: sign-in first, then config, then the CLI's own error lines", () => {
    expect(classifyExit(EXIT.UNKNOWN, `${NOT_SIGNED_IN}\n`)).toMatchObject({ kind: "not_signed_in", account: "github" });
    // A warning printed before the error is not quoted in the sign-in message.
    expect(classifyExit(EXIT.UNKNOWN, `warning: slow network\nerror: ${NOT_SIGNED_IN}\n`)).toEqual({ kind: "not_signed_in", account: "github", message: `error: ${NOT_SIGNED_IN}` });
    expect(classifyExit(EXIT.CONFIG, "warning: w\nerror: cannot load configuration: no configuration file found\n")).toEqual({
      kind: "config",
      message: "error: cannot load configuration: no configuration file found",
    });
    expect(classifyExit(EXIT.ERROR, "something odd\n")).toEqual({ kind: "failed", code: EXIT.ERROR, message: "something odd" });
    expect(classifyExit(null, "")).toEqual({ kind: "failed", code: null, message: "bridgewatch exited with a signal" });
    expect(classifyExit(3, "")).toEqual({ kind: "failed", code: 3, message: "bridgewatch exited with 3" });
  });

  it("knows a spawn error that means the file is not there", () => {
    for (const code of ["ENOENT", "EACCES", "ENOTDIR"]) expect(isMissing(Object.assign(new Error(code), { code }))).toBe(true);
    expect(isMissing(Object.assign(new Error("x"), { code: "EMFILE" }))).toBe(false);
  });
});

describe("runOnce", () => {
  it("runs the CLI with an argument array, never a shell, and collects both streams", async () => {
    rig = new Rig({ log: { stdout: ['{"lines": ["a"], ', '"truncated": false}\n'], stderr: ["note: on ", "stderr\nand a last line"] } });
    const seen: string[] = [];
    const run = runOnce(rig.spawner, FAKE_CLI, ["log", "https://x.example/-/jobs/1; rm -rf ~", "--json"]);
    run.onStderr = (t) => void seen.push(t);
    const r = await run.done;
    expect(r).toEqual({ code: 0, signal: null, stdout: '{"lines": ["a"], "truncated": false}\n', stderr: "note: on stderr\nand a last line" });
    // Whole lines, however the pipe split them, and the last one at the end.
    expect(seen).toEqual(["note: on stderr", "and a last line"]);
    expect(rig.calls()).toEqual([["log", "https://x.example/-/jobs/1; rm -rf ~", "--json"]]);
  });

  it("rejects when the program cannot be started", async () => {
    rig = new Rig();
    await expect(runOnce(rig.spawner, join(rig.dir, "no-such-cli"), []).done).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("the default spawner runs from the home directory with no shell", async () => {
    const r = await runOnce(defaultSpawner, process.execPath, ["-e", "process.stdout.write(process.cwd() + '|' + process.env.NO_COLOR)"]).done;
    expect(r.stdout).toBe(`${homedir()}|1`);
  });
});
