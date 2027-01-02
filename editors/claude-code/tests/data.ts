// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Invented snapshots, in the shape `bridgewatch watch --json` prints them.

type Fields = Record<string, unknown>;

export const SERVER = "https://gitlab.example.com";
/** No real secret. In two pieces, so that no secret scanner takes it for one. */
export const INVENTED = "invented-secret-" + "0123456789";
export const SHA = "3f2a91c0d4e5b6a7980123456789abcdef012345";
/** The time of every test, and a job or pipeline some minutes before it. */
export const NOW = Date.parse("2027-01-15T15:00:00Z");
export const before = (minutes: number): string => new Date(NOW - minutes * 60_000).toISOString();

export const job = (over: Fields = {}): Fields => ({
  id: 501,
  name: "unit tests",
  class: "blocking_failure",
  status: "failed",
  allow_failure: false,
  stage: "test",
  web_url: `${SERVER}/octo/web/-/jobs/501`,
  started_at: before(8),
  finished_at: before(5),
  duration: 187,
  failure: "AssertionError: expected 200, got 503",
  ...over,
});

export const bridge = (over: Fields = {}): Fields => ({
  name: "deploy-web",
  status: "success",
  verdict: "passed",
  verdict_jobs: [],
  child_id: 42,
  child_url: `${SERVER}/octo/web/-/pipelines/42`,
  web_url: null,
  jobs: [],
  bridges: [],
  ...over,
});

export const row = (over: Fields = {}): Fields => ({
  id: 4821,
  iid: 318,
  sha: SHA,
  sha7: SHA.slice(0, 7),
  ref: "main",
  source: "push",
  status: "success",
  web_url: `${SERVER}/octo/web/-/pipelines/4821`,
  state: "deployed",
  deploy: "live",
  failures: [],
  bridges: [],
  parent_jobs: [],
  created_at: before(4),
  live: false,
  title: "Answer the health check before the cache is warm",
  ...over,
});

export const watch = (over: Fields = {}): Fields => ({ id: "web-main", role: "primary", icon_state: null, rows: [row()], error: null, account: "work", ...over });

export const snapshotOf = (watches: Fields[], errors: string[] = []): Fields => ({ icon_state: "deployed", watches, errors, last_poll: before(0), origins: { work: [SERVER] } });

/** A pipeline that failed: a job of its own child pipeline, next to one that passed. */
export const failed = (over: Fields = {}): Fields =>
  row({
    state: "failed",
    status: "failed",
    deploy: "failed",
    failures: ["unit tests"],
    bridges: [bridge({ name: "docs", child_id: 43 }), bridge({ verdict: "failed", status: "failed", verdict_jobs: ["unit tests"], jobs: [job()] })],
    ...over,
  });
