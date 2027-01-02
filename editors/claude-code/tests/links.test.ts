// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { expect, test } from "claude-code/testing";

import { commitUrl, pageUrl } from "../hooks/links";
import { SHA } from "./data";

const ORIGINS = ["https://gitlab.example.com", "https://github.com", "http://gitlab.internal.example:8080"];

for (const [what, url, opened] of [
  ["a pipeline", "https://gitlab.example.com/octo/web/-/pipelines/1", "https://gitlab.example.com/octo/web/-/pipelines/1"],
  ["the usual port, written out", "https://gitlab.example.com:443/octo", "https://gitlab.example.com/octo"],
  ["http, where that is the server", "http://gitlab.internal.example:8080/octo", "http://gitlab.internal.example:8080/octo"],
  ["an address built again from its parts", "HTTPS://GitLab.Example.com/a b/../c\"d\n?q=<x>#@e", "https://gitlab.example.com/c%22d?q=%3Cx%3E#%40e"],
  ["no address", null, null],
  ["a word", "pipelines/1", null],
  ["another server", "https://evil.example/octo/web", null],
  ["another port", "https://gitlab.example.com:8443/octo", null],
  ["http instead of https", "http://gitlab.example.com/octo", null],
  ["a server that only ends like ours", "https://evil-gitlab.example.com/octo", null],
  ["a server that only starts like ours", "https://gitlab.example.com.evil.example/octo", null],
  ["our server as the name of a person", "https://gitlab.example.com@evil.example/octo", null],
  ["a name in front of our server", "https://someone@gitlab.example.com/octo", null],
  ["a password in front of our server", "https://:secret@gitlab.example.com/octo", null],
  ["a script", "javascript:alert(1)", null],
  ["a file", "file:///etc/passwd", null],
  ["a program of its own", "vscode://gitlab.example.com/octo", null],
  ["an option", "--help", null],
  ["an address too long for a link", `https://github.com/${"a".repeat(2_040)}`, null],
] as const) {
  test(`pageUrl: ${what}`, () => {
    expect(pageUrl(url, ORIGINS)).toBe(opened);
  });
}

test("pageUrl: no configured server, no link", () => {
  expect(pageUrl("https://gitlab.com/octo", [])).toBe(null);
});

for (const [what, page, commit] of [
  ["GitLab", "https://gitlab.example.com/group/sub/web/-/pipelines/4821", `https://gitlab.example.com/group/sub/web/-/commit/${SHA}`],
  ["GitHub, a run", "https://github.com/octo/web/actions/runs/99", `https://github.com/octo/web/commit/${SHA}`],
  ["GitHub, another attempt of a run", "https://github.com/octo/web/actions/runs/99/attempts/2", `https://github.com/octo/web/commit/${SHA}`],
  ["GitHub, the checks of a commit", `https://github.com/octo/web/commit/${SHA}/checks`, `https://github.com/octo/web/commit/${SHA}`],
  ["a page of another kind", "https://github.com/octo", null],
  ["no page", null, null],
] as const) {
  test(`commitUrl: ${what}`, () => {
    expect(commitUrl(page, SHA)).toBe(commit);
  });
}

test("commitUrl: only for what is the name of a commit", () => {
  for (const sha of ["", "main", "../../settings", "3f2a91", "3F2A91C0", `${SHA}\n`]) expect(commitUrl("https://github.com/octo/web/actions/runs/99", sha)).toBe(null);
});
