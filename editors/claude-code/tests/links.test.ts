// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { expect, test } from "claude-code/testing";

import { commitUrl, pageUrl, webOrigins } from "../hooks/links";
import { SHA } from "./data";

/** What `bridgewatch config dump` prints, with invented accounts. */
const DUMP = `schema_version = 1

[accounts.work]
provider = "gitlab"
base_url = "https://gitlab.example.com:8443/"
username = ""

[accounts.work.token]
command = [
    "print-token",
    "base_url = \\"https://in-an-argument.example\\"",
]

[accounts.github]
provider = "github"
base_url = "https://api.github.com"

[accounts."my.server"]
base_url = "https://api.ghe.example.com/api/v3"
provider = "github"

[accounts.'old one']
provider = "gitlab"
base_url = "http://gitlab.internal.example"

[accounts.work2]
provider = "gitlab"
base_url = "https://gitlab.example.com:8443"

[[watches]]
id = "web-main"
base_url = "https://not-an-account.example"
`;

test("webOrigins: the server of every account, once, and of nothing else", () => {
  expect(webOrigins(DUMP)).toEqual(["https://gitlab.example.com:8443", "https://github.com", "https://ghe.example.com", "http://gitlab.internal.example"]);
});

for (const [what, dump] of [
  ["nothing", ""],
  ["a text that is none", "error: no configuration file found"],
  ["an account without a server", "[accounts.work]\nprovider = \"gitlab\"\n"],
  ["a server outside every account", "base_url = \"https://gitlab.example.com\"\n"],
  ["a table inside an account", "[accounts.work.proxy]\nbase_url = \"https://gitlab.example.com\"\n"],
  ["a server that is no address", "[accounts.work]\nbase_url = \"gitlab example com\"\n"],
  ["a server that is no web page", "[accounts.work]\nbase_url = \"file:///etc\"\n"],
  ["a server with a name and a password", "[accounts.work]\nbase_url = \"https://someone:invented-secret@gitlab.example.com\"\n"],
  ["a form this was not written for", "[accounts.work]\nbase_url = 'https://gitlab.example.com'\n"],
  ["JSON", "{\"accounts\":{\"work\":{\"base_url\":\"https://gitlab.example.com\"}}}"],
] as const) {
  test(`webOrigins: ${what} gives no server`, () => {
    expect(webOrigins(dump)).toEqual([]);
  });
}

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
