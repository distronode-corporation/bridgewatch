// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The extension stores no token and talks to no provider itself: every read and every
// write (retry, play, cancel, a pipeline's retry) is a run of the bridgewatch CLI, which holds the sign-in. These pin
// that by reading the source, so a later change that reaches for the network, a secret
// store or a second way to start a process fails here, not in review.

import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));
const files = readdirSync(SRC).filter((f) => f.endsWith(".ts"));
const source = (f: string): string => readFileSync(`${SRC}${f}`, "utf8");
/** Code only: comments may name what the code must not do. */
const code = (f: string): string => source(f).replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:"'`])\/\/.*$/gm, "$1");

describe("the extension holds no token and sends nothing itself", () => {
  it("reads every source file", () => {
    expect(files.length).toBeGreaterThanOrEqual(9);
  });

  it("opens no network connection of its own", () => {
    for (const f of files) {
      const c = code(f);
      expect(c, f).not.toMatch(/from\s+"(node:)?(https?|http2|net|tls|dgram|undici)"/);
      expect(c, f).not.toMatch(/\bfetch\s*\(|XMLHttpRequest|WebSocket/);
    }
  });

  it("keeps no secret: no SecretStorage, and no state saved through the extension context", () => {
    for (const f of files) {
      const c = code(f);
      expect(c, f).not.toMatch(/\bsecrets\b|SecretStorage|globalState|workspaceState/);
    }
  });

  it("starts processes in one place only, cli.ts's spawner, never through a shell", () => {
    const spawning = files.filter((f) => /from\s+"node:child_process"/.test(code(f)) && /import\s+\{[^}]*\bspawn\b/.test(code(f)));
    expect(spawning).toEqual(["cli.ts"]);
    // Nothing else is taken from child_process: no exec (a shell), no execFile, fork or sync runs.
    for (const f of files) {
      for (const m of code(f).matchAll(/import\s+(type\s+)?\{([^}]*)\}\s+from\s+"node:child_process"/g)) {
        const names = m[2].split(",").map((n) => n.trim().replace(/^type\s+/, "")).filter((n) => n !== "");
        expect(names.every((n) => n === "ChildProcess" || n === "spawn"), `${f}: ${names.join(", ")}`).toBe(true);
      }
    }
    expect(code("cli.ts")).toMatch(/shell:\s*false/);
  });

  it("sends a retry or play only as the CLI's own subcommand, with --yes after its own confirm", () => {
    const c = code("extension.ts");
    expect(c).toMatch(/\[action, url, "--yes"\]/);
    // The confirm comes first, and is a modal.
    expect(c.indexOf("{ modal: true }")).toBeGreaterThan(-1);
    expect(c.indexOf("{ modal: true }")).toBeLessThan(c.indexOf('[action, url, "--yes"]'));
  });

  it("sends a pipeline's cancel or retry only as the CLI's own subcommands, every write through the one confirmed path", () => {
    const c = code("extension.ts");
    expect(c).toMatch(/\["cancel", p\.url, "--yes"\]/);
    expect(c).toMatch(/\["retry", p\.url, "--failed", "--yes"\]/);
    // `--yes` is written only in those argument lists, and they are handed to `write`, which
    // asks in a modal before it runs anything.
    expect(c.match(/"--yes"/g)).toHaveLength(3);
    const write = c.indexOf("private async write(");
    expect(write).toBeGreaterThan(-1);
    expect(c.indexOf("{ modal: true }", write)).toBeLessThan(c.indexOf("this.run(file", write));
    expect(c.match(/this\.write\(/g)).toHaveLength(2);
  });
});
