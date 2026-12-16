// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Reads a packaged .vsix back before anything ships it: its name and the version inside
// it are the expected version, and it holds exactly the files below. .vscodeignore is an
// allow-list, so a wrong pattern would package cleanly without the bundle, or with
// something that was never meant to leave the repository. Prints the file's SHA-256.
//
//   node scripts/check-vsix.mjs <path/to/bridgewatch-X.Y.Z.vsix> <X.Y.Z>
//
// Run by ci.yml's `vscode` job and by release.yml before each publish. Needs `unzip`.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { basename } from "node:path";

const EXPECTED = [
  "[Content_Types].xml",
  "extension.vsixmanifest",
  "extension/LICENSE.txt",
  "extension/NOTICE",
  "extension/changelog.md",
  "extension/dist/extension.js",
  "extension/media/bridgewatch.svg",
  "extension/media/icon.png",
  "extension/package.json",
  "extension/readme.md",
];

function fail(message) {
  console.error(`error: ${message}`);
  process.exit(1);
}

const [path, version] = process.argv.slice(2);
if (path === undefined || version === undefined || !/^\d+\.\d+\.\d+$/.test(version)) {
  fail("usage: node scripts/check-vsix.mjs <path/to/bridgewatch-X.Y.Z.vsix> <X.Y.Z>");
}

const name = basename(path);
if (name !== `bridgewatch-${version}.vsix`) fail(`${name} is not bridgewatch-${version}.vsix`);

const unzip = (...args) => execFileSync("unzip", [...args], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });

const listed = unzip("-Z1", path).split("\n").filter((l) => l !== "").sort();
const duplicated = listed.filter((f, i) => i > 0 && listed[i - 1] === f);
if (duplicated.length > 0) fail(`${name} holds more than one entry named ${[...new Set(duplicated)].join(", ")}`);
const expected = [...EXPECTED].sort();
const extra = listed.filter((f) => !expected.includes(f));
const missing = expected.filter((f) => !listed.includes(f));
if (extra.length > 0 || missing.length > 0) {
  fail(`${name} does not hold the expected files.\n  unexpected: ${extra.join(", ") || "none"}\n  missing: ${missing.join(", ") || "none"}`);
}

const manifest = JSON.parse(unzip("-p", path, "extension/package.json"));
const id = `${manifest.publisher}.${manifest.name}`;
if (id !== "distronode.bridgewatch") fail(`${name} is ${id}, not distronode.bridgewatch`);
if (manifest.version !== version) fail(`${name} carries version ${manifest.version}, not ${version}`);

const sha256 = createHash("sha256").update(readFileSync(path)).digest("hex");
console.log(`${name}: ${id}@${version}, ${listed.length} files, sha256 ${sha256}`);
