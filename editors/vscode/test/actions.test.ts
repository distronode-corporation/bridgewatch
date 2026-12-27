// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { canCancel, canPlay, canRetry, codeSpan, confirmText, failureMarkdown, isPipelinePage, pipelineActions, pipelineConfirmText, projectOf, writeKey } from "../src/actions";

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
  const row = { number: "#42", url: "https://gitlab.example/p/-/pipelines/42", detail: "abcdef0 on main, push, 4m ago", cancel: false, retryFailed: false };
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

describe("Cancel and Retry Failed Jobs", () => {
  it("offers Cancel only on a running job with a page, on an account that allows it", () => {
    const live = { class: "live", web_url: "https://gitlab.example/p/-/jobs/1" };
    expect([canCancel(live, true), canCancel(live, false), canCancel({ ...live, web_url: null }, true), canCancel({ ...live, class: "passed" }, true)]).toEqual([true, false, false, false]);
  });

  it("knows a pipeline's page, on either provider, and nothing else", () => {
    for (const url of [
      "https://gitlab.example/g/p/-/pipelines/42",
      "https://gitlab.example/g/p/-/pipelines/42/",
      "http://gitlab.local/g/sub/p/-/pipelines/1",
      "https://github.com/o/r/actions/runs/5",
    ]) {
      expect(isPipelinePage(url), url).toBe(true);
    }
    for (const url of [
      null,
      "not a url",
      "javascript:alert(1)//-/pipelines/1",
      "https://gitlab.example/g/p/-/jobs/42",
      "https://gitlab.example/g/p/-/pipelines/42/failures",
      "https://github.com/o/r/actions/runs/5/job/6",
      // One attempt: GitHub acts on the whole run, so the CLI refuses it.
      "https://github.com/o/r/actions/runs/5/attempts/2",
      "https://github.com/o/r/actions",
    ]) {
      expect(isPipelinePage(url), String(url)).toBe(false);
    }
  });

  it("keys a write on its page, and every page of a GitHub run on the run", () => {
    for (const [url, key] of [
      ["https://github.com/o/r/actions/runs/5/job/6", "https://github.com/o/r/actions/runs/5"],
      ["https://github.com/o/r/actions/runs/5/attempts/2", "https://github.com/o/r/actions/runs/5"],
      ["https://github.com/o/r/actions/runs/5", "https://github.com/o/r/actions/runs/5"],
      ["https://gitlab.example/g/p/-/pipelines/42", "https://gitlab.example/g/p/-/pipelines/42"],
      ["https://gitlab.example/g/p/-/jobs/42", "https://gitlab.example/g/p/-/jobs/42"],
      ["not a url", "not a url"],
    ]) {
      expect(writeKey(url), url).toBe(key);
    }
  });

  it("words each question, a child pipeline's note and GitHub's whole-run cancel", () => {
    expect(confirmText("cancel", "unit", "pipeline #4", "w")).toBe("Cancel job unit in pipeline #4 on w?");
    expect(confirmText("cancel", "unit", "workflow run #4", "w", "github")).toBe("Cancel the whole workflow run #4 on w? GitHub cancels workflow runs, not jobs, so every job in it stops, not only unit.");
    expect(confirmText("retry", "unit", "workflow run #4", "w", "github")).toBe("Retry job unit in workflow run #4 on w?");
    expect(pipelineConfirmText("cancel", "pipeline #4", "w", false)).toBe("Cancel pipeline #4 on w? Pipelines it started can be canceled with it, also ones not shown here.");
    expect(pipelineConfirmText("cancel", "workflow run #4", "w", false, "github")).toBe("Cancel workflow run #4 on w?");
    expect(pipelineConfirmText("retry", "pipeline #4", "w", true)).toBe("Retry the failed and canceled jobs of pipeline #4 on w? Child pipelines it already started are left as they are: act on each from its own row.");
    expect(pipelineConfirmText("retry", "workflow run #4", "w", true, "github")).toBe("Retry the failed jobs of workflow run #4 on w? Its child pipelines are left as they are: act on each from its own row.");
  });

  it("puts Cancel and Retry Failed Jobs of the pipeline after the failure's items", () => {
    const row = { number: "#42", url: "https://gitlab.example/p/-/pipelines/42", detail: "d", cancel: true, retryFailed: true };
    expect(pipelineActions({ row, failure: null, trusted: false }).map((i) => i.label).slice(0, 3)).toEqual([
      "$(debug-stop) Cancel Pipeline #42",
      "$(debug-restart) Retry Failed Jobs of Pipeline #42",
      "$(link-external) Open Pipeline #42 in Browser",
    ]);
  });
});
