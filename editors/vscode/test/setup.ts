// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Runs after each test's own afterEach hooks (vitest runs after-hooks in reverse order of
// registration, and a setup file registers first), so the extension is deactivated and
// its children are gone before their scratch directories are removed.

import { afterEach } from "vitest";
import { cleanupRigs } from "./helpers";

afterEach(() => {
  cleanupRigs();
});
