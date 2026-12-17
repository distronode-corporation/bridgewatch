#!/usr/bin/env node
// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// A stand-in for the bridgewatch CLI, run as a real child process by the tests. What it
// does is read from the JSON file named by $FAKE_BW_SCENARIO, keyed by subcommand
// (`watch`, `wait`, `log`, ...):
//
//   { "watch": { "stdout": ["raw text", ...], "delayMs": 5, "stderr": "...",
//                "exit": 0, "hang": true, "ignoreTerm": false, "runs": [ ... ] } }
//
//   stdout      written as is, one write per entry, `delayMs` apart, so a test can split
//               a line across writes (a UTF-8 character split between chunks is tested
//               on LineDecoder directly, with bytes: these entries are strings)
//   stderr      written first: a string in one write, or a list of strings, one write per
//               entry, `delayMs` apart, so a test can split a stderr line too
//   exit        the exit code once stdout is written (default 0)
//   hang        stay running after stdout until a signal: SIGINT exits 3, as the CLI's
//               `wait` and `watch` do; SIGTERM ends the process unless `ignoreTerm`
//   runs        a list of the above, one per run of that subcommand, counted in
//               $FAKE_BW_SCENARIO.count (the last entry repeats)
//
// Every run appends its argv as one JSON line to $FAKE_BW_ARGS, so a test can check what
// it was called with.

import { appendFileSync, readFileSync, writeFileSync } from "node:fs";

const argv = process.argv.slice(2);
if (process.env.FAKE_BW_ARGS) appendFileSync(process.env.FAKE_BW_ARGS, `${JSON.stringify(argv)}\n`);

const scenarioPath = process.env.FAKE_BW_SCENARIO;
const scenario = scenarioPath ? JSON.parse(readFileSync(scenarioPath, "utf8")) : {};

// The subcommand is the first argument that is not `--config <path>`.
let command = "";
for (let i = 0; i < argv.length; i += 1) {
  if (argv[i] === "--config" || argv[i] === "-c") {
    i += 1;
    continue;
  }
  command = argv[i];
  break;
}

let plan = scenario[command] ?? { stderr: `error: the fake has no "${command}"\n`, exit: 70 };
if (Array.isArray(plan.runs)) {
  const counter = `${scenarioPath}.${command}.count`;
  let n = 0;
  try {
    n = Number(readFileSync(counter, "utf8"));
  } catch (e) {
    if (e.code !== "ENOENT") throw e;
  }
  writeFileSync(counter, String(n + 1));
  plan = plan.runs[Math.min(n, plan.runs.length - 1)];
}

process.on("SIGINT", () => process.exit(3));
if (plan.ignoreTerm) process.on("SIGTERM", () => {});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
for (const chunk of [plan.stderr ?? []].flat()) {
  process.stderr.write(chunk);
  await sleep(plan.delayMs ?? 5);
}
for (const chunk of plan.stdout ?? []) {
  process.stdout.write(chunk);
  await sleep(plan.delayMs ?? 5);
}
if (plan.hang) {
  setInterval(() => {}, 1 << 30);
} else {
  // Exit by running out of work, not process.exit(), so both pipes drain first.
  process.exitCode = plan.exit ?? 0;
  process.stdout.end();
}
