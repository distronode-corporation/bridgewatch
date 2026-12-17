// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Builds dist/extension.js, the one file the extension runs (`vscode` stays external:
// the editor provides it), and copies in the repository's LICENSE, NOTICE and
// CHANGELOG.md, which the packaged extension carries and the Marketplace and Open VSX
// show on the listing. Run with `npm run bundle` in editors/vscode.

import { build } from "esbuild";
import { copyFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const pkg = join(dirname(fileURLToPath(import.meta.url)), "..");
const root = join(pkg, "..", "..");

await build({
  entryPoints: [join(pkg, "src", "extension.ts")],
  outfile: join(pkg, "dist", "extension.js"),
  bundle: true,
  platform: "node",
  // CommonJS, which every VS Code the manifest admits (1.95 and later) loads. The
  // extension host there runs Node 20.
  format: "cjs",
  target: "node20",
  external: ["vscode"],
  sourcemap: false,
  legalComments: "eof",
  logLevel: "warning",
});

for (const name of ["LICENSE", "NOTICE", "CHANGELOG.md"]) await copyFile(join(root, name), join(pkg, name));
console.log("wrote dist/extension.js, LICENSE, NOTICE and CHANGELOG.md");
