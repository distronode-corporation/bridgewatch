// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { expect, test } from "claude-code/testing";

import { MAX_TEXT, plain } from "../hooks/text";

const ESC = "\u001b";
const BEL = "\u0007";

for (const [what, text, shown] of [
  ["an ordinary name", "feature/häppy-path №1", "feature/häppy-path №1"],
  ["a colour", `${ESC}[1;31mred${ESC}[0m`, "red"],
  ["cursor moves and a cleared screen", `a${ESC}[2J${ESC}[10;20Hb${ESC}[?25lc`, "abc"],
  ["a window title", `a${ESC}]0;owned${BEL}b`, "ab"],
  ["a link of its own", `${ESC}]8;;https://evil.example${ESC}\\here${ESC}]8;;${ESC}\\`, "here"],
  ["a clipboard write", `a${ESC}]52;c;cm0gLXJmIH4=${BEL}b`, "ab"],
  ["a device string, a private message and an application command", `a${ESC}Pq#0${ESC}\\b${ESC}^x${ESC}\\c${ESC}_Gf=100${ESC}\\d`, "abcd"],
  ["the same sequences in their one-character form", "a\u009b31mb\u009d0;owned\u009cc\u0090q\u009cd", "abcd"],
  ["short sequences", `a${ESC}cb${ESC}(Bc${ESC}7d${ESC}=e`, "abcde"],
  ["a sequence without its end, which hides nothing behind it", `a${ESC}]0;still here`, "a0;still here"],
  ["an escape character at the very end", `a${ESC}`, "a"],
  ["a sequence inside a sequence", `a${ESC}${ESC}[31m[31mb`, "a[31mb"],
  ["control characters", "a\u0000b\u0008c\u007fd\u0085e", "abcd e"],
  ["text that turns around", "gp\u202egnp.exe\u2066\u200f", "gpgnp.exe"],
  ["what nobody sees", "a\u200bb\u00adc\u2060d\ufefff\u{e0041}g\u3164h", "abcdfgh"],
  ["lines, tabs and wide spaces", "one\r\n  two\tthree\u2028four\u00a0\u3000five ", "one two three four five"],
  ["half a character", "a\ud83d b\udc00", "a\ufffd b\ufffd"],
  ["a whole one", "done 🚀", "done 🚀"],
  ["nothing", "", ""],
] as const) {
  test(`plain: ${what}`, () => {
    expect(plain(text)).toBe(shown);
  });
}

test("plain: a long text is cut by what is seen, and says so", () => {
  expect(plain("x".repeat(MAX_TEXT))).toBe("x".repeat(MAX_TEXT));
  expect(plain("x".repeat(MAX_TEXT + 1))).toBe(`${"x".repeat(MAX_TEXT - 1)}…`);
  expect(plain("🚀".repeat(5), 4)).toBe("🚀🚀🚀…");
  // Far too long is cut before anything is looked at, and a character cut in two is no character.
  expect(plain(`${ESC}[31m`.repeat(1_000_000), 10)).toBe("…");
  expect(plain(`x${"🚀".repeat(1_000)}`, 300)).toBe(`x${"🚀".repeat(298)}…`);
});

test("plain: cleaning what is clean changes nothing", () => {
  const once = plain(`a${ESC}[31mb\u202e\n c${ESC}]0;x`);
  expect(plain(once)).toBe(once);
});
