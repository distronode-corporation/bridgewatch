// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { fileURLToPath } from "node:url";

import { defineConfig } from "vitest/config";

// The extension's own suite, apart from the app's (the root vitest.config.ts collects
// src/** only). `vscode` is the small fake in test/fake-vscode.ts; the CLI is a real
// child process, test/fixtures/fake-bridgewatch.mjs.
export default defineConfig({
  resolve: {
    // Some files in src/ are links into ../claude-code/shared (see CONTRIBUTING.md). They are
    // loaded under their name here, so the tests and the coverage below count them as src/.
    preserveSymlinks: true,
    alias: { vscode: fileURLToPath(new URL("./test/fake-vscode.ts", import.meta.url)) },
  },
  test: {
    environment: "node",
    include: ["test/**/*.test.ts"],
    setupFiles: ["test/setup.ts"],
    globals: false,
    // Real processes: a loaded machine can take more than the default 5 s.
    testTimeout: 20_000,
    // `npx vitest run --coverage` (CI's `vscode` job) fails under these floors. Every
    // file under src/ is measured, loaded by a test or not, with no exclusion list. The
    // floors are the measured level and only go up, as for the app's frontend.
    coverage: {
      provider: "v8",
      include: ["src/**"],
      reporter: ["text", "text-summary"],
      thresholds: { statements: 100, branches: 100, functions: 100, lines: 100 },
    },
  },
});
