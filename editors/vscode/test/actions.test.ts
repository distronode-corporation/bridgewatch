// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { canPlay, canRetry, codeSpan, confirmText, failureMarkdown, pipelineActions, projectOf } from "../src/actions";

describe("Copy Failure", () => {
  // The same three cases, inputs and outputs as the tray's own tests
  // (src/components/jobs/FailureLine.test.ts), so the two copies cannot drift apart unseen.
  it("says what failed and where, the line in a fence, and the link, as the tray does", () => {
    const failed = { name: "verify:android", web_url: "https://gitlab.com/acme-corp/monorepo/-/jobs/16558670141", failure: "script failure" };
    expect(failureMarkdown(failed, "pipeline #13074")).toBe(
      "`verify:android` failed in acme-corp/monorepo, pipeline #13074.\n\n" + "```\nscript failure\n```\n\n" + "https://gitlab.com/acme-corp/monorepo/-/jobs/16558670141\n",
    );
  });

  it("survives backticks in the line and in the name, and leaves out what it lacks, as the tray does", () => {
    const github = { name: "test `unit`", web_url: "https://github.com/acme-corp/monorepo/actions/runs/4101/job/9102", failure: "src/parser.rs:142: assertion ```left == right``` failed" };
    expect(failureMarkdown(github, "workflow run #77")).toBe(
      "`` test `unit` `` failed in acme-corp/monorepo, workflow run #77.\n\n" +
        "````\nsrc/parser.rs:142: assertion ```left == right``` failed\n````\n\n" +
        "https://github.com/acme-corp/monorepo/actions/runs/4101/job/9102\n",
    );
    expect(failureMarkdown({ name: "lint", web_url: null, failure: null }, "")).toBe("`lint` failed.\n");
    expect(failureMarkdown({ name: "lint", web_url: null, failure: "  " }, "pipeline #1")).toBe("`lint` failed in pipeline #1.\n");
    expect(codeSpan("`a`")).toBe("`` `a` ``");
    expect(codeSpan("a`")).toBe("`` a` ``");
  });

  it("reads the project out of a job page, for words only", () => {
    expect(projectOf("https://gitlab.example/group/sub/proj/-/jobs/7")).toBe("group/sub/proj");
    expect(projectOf("https://gitlab.example/-/jobs/7")).toBeNull();
    expect(projectOf("https://github.com/o/r/actions/runs/1/job/2")).toBe("o/r");
    expect(projectOf("https://example.com/elsewhere")).toBeNull();
    expect(projectOf("not a url")).toBeNull();
    expect(projectOf(null)).toBeNull();
  });
});

describe("Retry and Play", () => {
  const page = "https://gitlab.example/p/-/jobs/1";
  it("offers Retry on a failed or canceled job with a page, only where the account allows it", () => {
    expect([canRetry({ status: "failed", web_url: page }, true), canRetry({ status: "canceled", web_url: page }, true)]).toEqual([true, true]);
    expect([canRetry({ status: "failed", web_url: page }, false), canRetry({ status: "failed", web_url: null }, true), canRetry({ status: "success", web_url: page }, true)]).toEqual([false, false, false]);
  });

  it("offers Play on a GitLab manual job with a page, only where the account allows it", () => {
    expect(canPlay({ status: "manual", web_url: page }, true, "gitlab")).toBe(true);
    expect([canPlay({ status: "manual", web_url: page }, true, "github"), canPlay({ status: "manual", web_url: page }, false, "gitlab"), canPlay({ status: "manual", web_url: null }, true, "gitlab"), canPlay({ status: "failed", web_url: page }, true, "gitlab")]).toEqual([
      false,
      false,
      false,
      false,
    ]);
  });

  it("asks naming the job, where it is and the watch", () => {
    expect(confirmText("retry", "test:unit", "pipeline #42", "main-push")).toBe("Retry job test:unit in pipeline #42 on main-push?");
    expect(confirmText("play", "deploy", "child pipeline #9 of trigger:web", "main-push")).toBe("Start manual job deploy in child pipeline #9 of trigger:web on main-push?");
  });
});

describe("Pipeline Actions", () => {
  const row = { number: "#42", url: "https://gitlab.example/p/-/pipelines/42", detail: "abcdef0 on main, push, 4m ago" };
  const failure = { name: "test:unit", line: "expected 1 to be 2", url: "https://gitlab.example/p/-/jobs/7", retry: true };
  it("puts a failure's log and retry first, then the page, Wait, Show and Restart", () => {
    expect(pipelineActions({ row, failure, trusted: true })).toEqual([
      { action: "log", label: "$(output) Open Log of test:unit", detail: "expected 1 to be 2" },
      { action: "retry", label: "$(debug-restart) Retry test:unit" },
      { action: "open", label: "$(link-external) Open Pipeline #42 in Browser", detail: "abcdef0 on main, push, 4m ago" },
      { action: "wait", label: "$(watch) Wait for This Commit" },
      { action: "show", label: "$(list-tree) Show Watches" },
      { action: "restart", label: "$(refresh) Restart the Watch" },
    ]);
  });

  it("leaves out what does not apply", () => {
    const kinds = (input: Parameters<typeof pipelineActions>[0]) => pipelineActions(input).map((i) => i.action);
    expect(kinds({ row, failure: null, trusted: true })).toEqual(["open", "wait", "show", "restart"]);
    expect(kinds({ row: null, failure: { ...failure, url: null, retry: false }, trusted: false })).toEqual(["show", "restart"]);
    expect(pipelineActions({ row, failure: { ...failure, line: null, retry: false }, trusted: false })[0]).toEqual({ action: "log", label: "$(output) Open Log of test:unit" });
  });
});
