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

  // Every way a module is named, in either quote: `from "x"`, `import "x"`, `import("x")`, `require("x")`.
  const MODULE = /\b(?:from|import|require)\s*\(?\s*["'`]([^"'`]+)["'`]/g;
  // Every import of child_process, whatever its form, with what it imports.
  const CHILD_PROCESS = /\bimport\s+([^;]*?)\s+from\s+["'`]node:child_process["'`]/g;
  /** The names a child_process import takes, or null when it is not a plain named import. */
  const imported = (clause: string): string[] | null => {
    const braces = /^(?:type\s+)?\{([^}]*)\}$/.exec(clause.trim());
    return braces === null ? null : braces[1].split(",").map((n) => n.trim().replace(/^type\s+/, "")).filter((n) => n !== "");
  };

  it("catches what it is meant to: either quote, and every form of import", () => {
    const modules = (c: string) => [...c.matchAll(MODULE)].map((m) => m[1]);
    expect(modules(`import { get } from 'node:https'; import "undici"; const n = require("net"); await import(\`tls\`);`)).toEqual(["node:https", "undici", "net", "tls"]);
    const clauses = (c: string) => [...c.matchAll(CHILD_PROCESS)].map((m) => imported(m[1]));
    expect(clauses(`import * as cp from "node:child_process"; import cp2 from 'node:child_process'; import { exec, type ChildProcess } from "node:child_process";`)).toEqual([null, null, ["exec", "ChildProcess"]]);
  });

  it("opens no network connection of its own: it loads only vscode, its own files and a few local node modules", () => {
    const ALLOWED = new Set(["vscode", "node:child_process", "node:fs", "node:os", "node:path", "node:string_decoder"]);
    let seen = 0;
    for (const f of files) {
      const c = code(f);
      for (const [, m] of c.matchAll(MODULE)) {
        seen += 1;
        expect(m.startsWith("./") || ALLOWED.has(m), `${f}: ${m}`).toBe(true);
      }
      // Nothing loaded by a name made at run time.
      expect(c, f).not.toMatch(/\b(?:require|import)\s*\(\s*[^"'`\s]/);
      expect(c, f).not.toMatch(/\bfetch\s*\(|XMLHttpRequest|WebSocket/);
    }
    expect(seen).toBeGreaterThan(20);
  });

  it("keeps no secret: no SecretStorage, and no state saved through the extension context", () => {
    for (const f of files) {
      const c = code(f);
      expect(c, f).not.toMatch(/\bsecrets\b|SecretStorage|globalState|workspaceState/);
    }
  });

  it("starts processes in one place only, cli.ts's spawner, never through a shell", () => {
    // Only named imports of child_process, and only these names.
    const clauses = files.flatMap((f) => [...code(f).matchAll(CHILD_PROCESS)].map((m) => [f, m[1]] as const));
    expect(clauses.length).toBeGreaterThan(0);
    for (const [f, clause] of clauses) {
      const names = imported(clause);
      expect(names, `${f}: import ${clause}`).not.toBeNull();
      expect(names!.every((n) => n === "ChildProcess" || n === "spawn"), `${f}: ${names!.join(", ")}`).toBe(true);
    }
    expect(clauses.filter(([, clause]) => /\bspawn\b/.test(clause)).map(([f]) => f)).toEqual(["cli.ts"]);
    expect(code("cli.ts")).toMatch(/shell:\s*false/);
  });

  it("sends a retry or play only as the CLI's own subcommand, with --yes after its own confirm", () => {
    const c = code("extension.ts");
    expect(c).toMatch(/\[action, url, \.\.\.asAccount\(account\), "--yes"\]/);
    // The confirm comes first, and is a modal.
    expect(c.indexOf("{ modal: true }")).toBeGreaterThan(-1);
    expect(c.indexOf("{ modal: true }")).toBeLessThan(c.indexOf('[action, url, ...asAccount(account), "--yes"]'));
  });

  it("sends a pipeline's cancel or retry only as the CLI's own subcommands, every write through the one confirmed path", () => {
    const c = code("extension.ts");
    expect(c).toMatch(/\["cancel", p\.url, \.\.\.as, "--yes"\]/);
    expect(c).toMatch(/\["retry", p\.url, "--failed", \.\.\.as, "--yes"\]/);
    // `--yes` is written only in those argument lists, and they are handed to `write`, which
    // asks in a modal before it runs anything.
    expect(c.match(/"--yes"/g)).toHaveLength(3);
    const write = c.indexOf("private async write(");
    expect(write).toBeGreaterThan(-1);
    expect(c.indexOf("{ modal: true }", write)).toBeLessThan(c.indexOf("this.run(file", write));
    expect(c.match(/this\.write\(/g)).toHaveLength(2);
  });
});
