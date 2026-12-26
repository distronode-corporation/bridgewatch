// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { ICON_STATES, snapshot } from "../src/snapshot";
import { JOB_SEVERITY, LOOKS, STARTING, age, approxDuration, jobLook, jobRan, bridgeState, etaRemaining, etaWords, formatDuration, jobSeconds, problemStatusBar, statusBar, stepLook, stepSeconds, verdictWords } from "../src/status";
import { recorded, row } from "./helpers";

const NOW = Date.parse("2026-12-16T12:00:00Z");

describe("looks", () => {
  it("has a codicon and words for every state, and colours only the two that need attention", () => {
    for (const s of ICON_STATES) {
      expect(LOOKS[s].icon).toMatch(/^[a-z-]+(~spin)?$/);
      expect(LOOKS[s].words).not.toBe("");
    }
    expect(ICON_STATES.filter((s) => LOOKS[s].background !== null)).toEqual(["failed", "deployed_with_failure"]);
  });

  it("maps each bridge verdict", () => {
    expect(
      ["passed", "passed_with_warnings", "failed", "dead", "running", "awaiting_gate", "canceled", "skipped", "unknown", "new_word"].map(bridgeState),
    ).toEqual(["succeeded_no_deploy", "deployed_with_failure", "failed", "failed", "running", "parked_gate", "canceled", "canceled", "unknown", "unknown"]);
    expect(verdictWords("passed_with_warnings")).toBe("passed with warnings");
  });

  it("words an age", () => {
    expect(age(null, NOW)).toBe("");
    expect(age("yesterday", NOW)).toBe("");
    expect(age("2026-12-16T12:00:30Z", NOW)).toBe("just now");
    expect(age("2026-12-16T11:59:10Z", NOW)).toBe("just now");
    expect(age("2026-12-16T11:56:00Z", NOW)).toBe("4m ago");
    expect(age("2026-12-16T09:00:00Z", NOW)).toBe("3h ago");
    expect(age("2026-12-14T13:00:00Z", NOW)).toBe("47h ago");
    expect(age("2026-12-13T12:00:00Z", NOW)).toBe("3d ago");
  });
});

describe("jobs", () => {
  it("has a look for every class, and ranks every class but ignored", () => {
    const looks = ["passed", "live", "blocking_failure", "warning_failure", "gate", "not_built", "unknown", "new_class"].map((c) => jobLook({ class: c, status: c === "not_built" ? "canceled" : "in_progress" }));
    expect(looks.map((l) => [l.icon, l.words])).toEqual([
      ["pass", "passed"],
      ["sync~spin", "in progress"],
      ["error", "failed"],
      ["warning", "failed, allowed to fail"],
      ["debug-pause", "manual"],
      ["circle-slash", "canceled"],
      ["question", "in progress"],
      ["question", "in progress"],
    ]);
    expect(jobLook({ class: "not_built", status: "skipped" }).icon).toBe("debug-step-over");
    expect(JOB_SEVERITY).toHaveLength(7);
  });

  it("knows a job that never started from one that ran", () => {
    expect(jobRan({ status: "manual", started_at: null })).toBe(false);
    expect(jobRan({ status: "canceled", started_at: null })).toBe(false);
    expect(jobRan({ status: "canceled", started_at: "2026-12-16T11:00:00Z" })).toBe(true);
    expect(jobRan({ status: "failed", started_at: null })).toBe(true);
  });
});

describe("durations", () => {
  it("words a time as the popover does", () => {
    expect([0, 42.9, 60, 187, 3599, 3600, 3725].map(formatDuration)).toEqual(["0s", "42s", "1m 00s", "3m 07s", "59m 59s", "1h 00m", "1h 02m"]);
    expect(formatDuration(-3)).toBe("0s");
  });

  it("times a running job from its start, a finished one from its duration or its two times, and not one that never ran", () => {
    const j = { class: "passed", started_at: null, finished_at: null, duration: null } as const;
    expect(jobSeconds({ ...j, class: "live", started_at: "2026-12-16T11:59:00Z" }, NOW)).toBe(60);
    // A clock a little behind the provider's reads 0, not a negative time.
    expect(jobSeconds({ ...j, class: "live", started_at: "2026-12-16T12:00:05Z" }, NOW)).toBe(0);
    // Live with no start (pending): the provider's figure, if any.
    expect(jobSeconds({ ...j, class: "live", duration: 3 }, NOW)).toBe(3);
    expect(jobSeconds({ ...j, duration: 12.5 }, NOW)).toBe(12.5);
    expect(jobSeconds({ ...j, started_at: "2026-12-16T11:00:00Z", finished_at: "2026-12-16T11:01:30Z" }, NOW)).toBe(90);
    expect(jobSeconds({ ...j, started_at: "2026-12-16T11:02:00Z", finished_at: "2026-12-16T11:01:30Z" }, NOW)).toBe(0);
    expect(jobSeconds({ ...j, started_at: "2026-12-16T11:00:00Z" }, NOW)).toBeNull();
    expect(jobSeconds(j, NOW)).toBeNull();
  });
});

describe("GitHub steps", () => {
  it("has a look for every status and conclusion GitHub gives a step", () => {
    const words = (status: string, conclusion: string | null) => {
      const l = stepLook({ status, conclusion });
      return [l.icon, l.color, l.words, l.background];
    };
    expect(words("in_progress", null)).toEqual(["sync~spin", null, "running", null]);
    expect(words("queued", null)).toEqual(["clock", "disabledForeground", "queued", null]);
    expect(words("waiting_for_runner", null)).toEqual(["clock", "disabledForeground", "waiting for runner", null]);
    expect(words("completed", "success")).toEqual(["pass", "testing.iconPassed", "passed", null]);
    expect(words("completed", "failure")).toEqual(["error", "testing.iconFailed", "failed", null]);
    expect(words("completed", "timed_out")).toEqual(["error", "testing.iconFailed", "timed out", null]);
    expect(words("completed", "startup_failure")).toEqual(["error", "testing.iconFailed", "startup failure", null]);
    expect(words("completed", "skipped")).toEqual(["debug-step-over", "disabledForeground", "skipped", null]);
    expect(words("completed", "cancelled")).toEqual(["circle-slash", "disabledForeground", "canceled", null]);
    expect(words("completed", "stale")).toEqual(["debug-step-over", "disabledForeground", "skipped", null]);
    expect(words("completed", "action_required")).toEqual(["debug-pause", "list.warningForeground", "waiting for approval", null]);
    expect(words("completed", "neutral")).toEqual(["question", "disabledForeground", "neutral", null]);
    expect(words("completed", null)).toEqual(["question", "disabledForeground", "finished", null]);
  });

  it("times a running step to now, a finished one to its end, and not one that never started", () => {
    const s = { status: "completed", started_at: "2026-12-16T11:00:00Z", completed_at: "2026-12-16T11:00:42Z" };
    expect(stepSeconds(s, NOW)).toBe(42);
    expect(stepSeconds({ ...s, status: "in_progress", completed_at: null }, NOW)).toBe(3600);
    // A clock behind GitHub's reads 0, not a negative time.
    expect(stepSeconds({ ...s, status: "in_progress", started_at: "2026-12-16T12:00:05Z" }, NOW)).toBe(0);
    expect(stepSeconds({ ...s, completed_at: null }, NOW)).toBeNull();
    expect(stepSeconds({ ...s, completed_at: "not a time" }, NOW)).toBeNull();
    expect(stepSeconds({ ...s, started_at: null }, NOW)).toBeNull();
    expect(stepSeconds({ ...s, started_at: "not a time" }, NOW)).toBeNull();
  });
});

describe("a named watch", () => {
  it("is called by its name in the status bar and its tooltip", () => {
    const watch = { id: "main-push", role: "primary", icon_state: "deployed", rows: [row({ sha: "b".repeat(40), sha7: "bbbbbbb", state: "deployed" })], error: null };
    const bar = (more: object) => statusBar(snapshot({ icon_state: "deployed", watches: [{ ...watch, ...more }], errors: [], last_poll: "x" }), NOW, { heads: new Map([["b".repeat(40), null]]) });
    const named = bar({ name: "Website" });
    expect(named.text).toBe("$(rocket) Website: deployed");
    expect(named.tooltip).toContain("deployed (Website)");
    expect(named.tooltip).toContain("\nWebsite: deployed");
    expect(named.tooltip).not.toContain("main-push");
    expect(bar({}).text).toBe("$(rocket) main-push: deployed");
  });
});

describe("the deploy estimate", () => {
  it("says a typical time as the popover does", () => {
    expect([0, 45, 59, 60, 89, 90, 660, 3580, 3900, -5].map(approxDuration)).toEqual(["~0s", "~45s", "~59s", "~1m", "~1m", "~2m", "~11m", "~1h 00m", "~1h 05m", "~0s"]);
  });

  it("ticks the time left from the local clock, never backwards for a clock behind", () => {
    const e = { typical_secs: 540, elapsed_secs: 300 };
    expect(etaRemaining(e, 0)).toBe(240);
    expect(etaRemaining(e, 15_000)).toBe(225);
    expect(etaRemaining(e, -5_000)).toBe(240);
  });

  it("words the time left before the usual time, and how far over after it", () => {
    expect([3900, 240, 225, 61, 60, 59, 1, 0, -59, -60, -125, -3900].map(etaWords)).toEqual([
      "about 1h 05m left",
      "about 4m left",
      "about 4m left",
      "about 2m left",
      "about 1m left",
      "under a minute left",
      "under a minute left",
      "due now",
      "due now",
      "1m over",
      "2m over",
      "1h 05m over",
    ]);
  });

  it("puts the time left in the status bar of a running primary watch, and the usual time in its tooltip", () => {
    const running = (eta: unknown, state = "running") =>
      snapshot({
        icon_state: state,
        watches: [
          { id: "side", role: "primary", icon_state: "running", rows: [row({ id: 3, state: "running" })], error: null },
          { id: "main-push", role: "primary", icon_state: state, rows: [row({ state, eta })], error: null },
          { id: "empty", role: "primary", icon_state: null, rows: [], error: null },
        ],
        errors: [],
        last_poll: "x",
      });
    const s = running({ typical_secs: 540, elapsed_secs: 300 });
    const at = statusBar(s, NOW);
    expect(at.text).toBe("$(sync~spin) bridgewatch: running, about 4m left");
    expect(at.tooltip).toContain("main-push: running (abcdef0 on main, push, 2h ago), usually deploys in ~9m, about 4m left");
    expect(at.tooltip).toContain("side: running (abcdef0 on main, push, 2h ago)\n");
    // Six minutes on, with no new snapshot: past the usual time.
    expect(statusBar(s, NOW + 360_000, { received: NOW }).text).toBe("$(sync~spin) bridgewatch: running, 2m over");
    // Settled, or no estimate: nothing new.
    expect(statusBar(running({ typical_secs: 540, elapsed_secs: 300 }, "deployed"), NOW).text).toBe("$(rocket) bridgewatch: deployed");
    expect(statusBar(running(undefined), NOW).text).toBe("$(sync~spin) bridgewatch: running");
  });
});

describe("the checked-out commit in the status bar", () => {
  const s = (newest: string, older: string) =>
    snapshot({
      icon_state: newest,
      watches: [
        { id: "side", role: "secondary", icon_state: null, rows: [row({ id: 9, sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" })], error: null },
        { id: "main-push", role: "primary", icon_state: newest, rows: [row({ id: 2, state: newest, sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", sha7: "aaaaaaa" }), row({ id: 1, state: older, sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", sha7: "bbbbbbb" })], error: null },
      ],
      errors: [],
      last_poll: "x",
    });

  it("leads the tooltip with it, and names it in the text when its state differs from the newest's", () => {
    const v = statusBar(s("running", "failed"), NOW, { heads: new Map([["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", null]]) });
    expect(v.text).toBe("$(sync~spin) main-push: running · $(git-commit) bbbbbbb: failed");
    expect(v.tooltip.split("\n")[0]).toBe("your commit bbbbbbb: failed (main-push)");
    // The same state: only the tooltip.
    expect(statusBar(s("deployed", "deployed"), NOW, { heads: new Map([["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "api"]]) })).toMatchObject({ text: "$(rocket) main-push: deployed" });
    expect(statusBar(s("deployed", "deployed"), NOW, { heads: new Map([["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "api"]]) }).tooltip.split("\n")[0]).toBe("your commit bbbbbbb in api: deployed (main-push)");
    // The newest row is the commit: named in the tooltip, nothing added to the text.
    expect(statusBar(s("running", "failed"), NOW, { heads: new Map([["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", null]]) }).text).toBe("$(sync~spin) main-push: running");
  });

  it("says nothing new when the commit is in no primary watch's rows", () => {
    const plain = statusBar(s("running", "failed"), NOW);
    expect(statusBar(s("running", "failed"), NOW, { heads: new Map([["c".repeat(40), null]]) })).toEqual(plain);
    expect(plain.tooltip.startsWith("Bridgewatch: running")).toBe(true);
  });
});

describe("statusBar", () => {
  it("names the one primary watch and its verdict, from a real snapshot", () => {
    const v = statusBar(snapshot(recorded("watch-deployed-with-failure.jsonl")), NOW);
    expect(v.text).toBe("$(warning) main-push: deployed, and something failed");
    expect(v.background).toBe("warning");
    expect(v.tooltip.split("\n")).toEqual([
      "Bridgewatch: deployed, and something failed",
      "main-push: deployed, and something failed (ca41ab2 on main, push, 90d ago)",
      "",
      "Click to show the watches.",
    ]);
  });

  it("says bridgewatch with several primary watches, or none, and shows a watch's error", () => {
    const s = snapshot({
      icon_state: "failed",
      watches: [
        { id: "a", role: "primary", icon_state: "failed", rows: [row({ source: null, created_at: null })], error: null },
        { id: "b", role: "primary", icon_state: null, rows: [], error: "server error (502)" },
      ],
      errors: [],
      last_poll: "2026-12-16T10:00:00Z",
    });
    const v = statusBar(s, NOW);
    expect(v.text).toBe("$(error) bridgewatch: failed");
    expect(v.background).toBe("error");
    expect(v.tooltip).toContain("a: failed (abcdef0 on main)");
    expect(v.tooltip).toContain("b: no verdict: server error (502)");
    const none = statusBar({ ...s, icon_state: "unknown", watches: [], errors: ["cannot reach gitlab.example"] }, NOW);
    expect(none.text).toBe("$(question) bridgewatch: no verdict");
    expect(none.tooltip).toContain("No primary watch is configured");
    // An error the CLI could not tie to one watch.
    expect(none.tooltip).toContain("error: cannot reach gitlab.example");
    expect(none.background).toBeNull();
  });

  it("says what is wrong when the CLI cannot answer", () => {
    expect(problemStatusBar({ kind: "missing", configured: null }).text).toBe("$(warning) bridgewatch: CLI not found");
    expect(problemStatusBar({ kind: "not_signed_in", account: "a", message: "m" })).toEqual({ text: "$(account) bridgewatch: sign in", tooltip: "m", background: "warning" });
    expect(problemStatusBar({ kind: "config", message: "c" }).text).toBe("$(gear) bridgewatch: check config");
    expect(problemStatusBar({ kind: "failed", code: 70, message: "f" })).toEqual({ text: "$(debug-disconnect) bridgewatch", tooltip: "f", background: null });
    expect(STARTING.text).toBe("$(sync~spin) bridgewatch");
  });
});
