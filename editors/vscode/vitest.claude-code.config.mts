// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { fileURLToPath } from "node:url";

import { defineConfig } from "vitest/config";

// The Claude Code plugin next door (../claude-code), from here because that folder is what a
// person installs and has no packages of its own. `claude plugin test` runs all its tests, in
// Claude Code's own test kit, which measures no coverage. This runs the ones that need no
// Claude Code once more and measures the files they are about:
//
//   npx vitest run --config vitest.claude-code.config.mts --coverage
export default defineConfig({
  root: fileURLToPath(new URL("../claude-code", import.meta.url)),
  resolve: { alias: { "claude-code/testing": fileURLToPath(import.meta.resolve("vitest")) } },
  test: {
    environment: "node",
    include: ["tests/*.test.ts"],
    globals: false,
    // register.tsx is drawn by Claude Code alone, so its tests are register.test.tsx; shared/
    // is measured with the VS Code extension.
    coverage: {
      provider: "v8",
      include: ["hooks/*.ts"],
      reportsDirectory: fileURLToPath(new URL("./coverage/claude-code", import.meta.url)),
      reporter: ["text", "text-summary"],
      thresholds: { statements: 100, branches: 100, functions: 100, lines: 100 },
    },
  },
});
