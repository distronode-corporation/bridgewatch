// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The GitHub client: the status table, the run-to-pipeline mapping, `Link`
//! pagination, what a 403 means, and one whole tick end to end.
//!
//! ⛔ **Every body here is hand-written, holds only the keys the client
//! decodes, and is about `acme-corp/monorepo`.** Fixtures are recorded from a
//! real repository and are a later packet's work with a privacy allow-list of
//! its own; nothing in this file has been near the GitHub API, and it must stay
//! that way, because a pasted response carries commit messages and the names
//! and email addresses of whoever wrote them.
//!
//! ⚠️ The transport double is this file's own rather than `client.rs`'s: a
//! GitHub response has to carry `Link` and `X-OAuth-Scopes`, which are exactly
//! the two things the GitLab one has no room for.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bridgewatch_core::client::http::{HttpRequest, HttpResponse, MAX_LIST_ITEMS, Transport};
use bridgewatch_core::client::{CiClient, ClientError, GitHubClient, ListQuery, RequestRing};
use bridgewatch_core::config::{Account, AuthHeader, Config, ProjectRef, Provider};
use bridgewatch_core::poll::Poller;
use bridgewatch_core::status::Status;
use bridgewatch_core::token::Secret;

/// One scripted response.
#[derive(Clone, Debug)]
struct Reply {
    status: u16,
    body: String,
    link: Option<String>,
    oauth_scopes: Option<String>,
    ratelimit_remaining: Option<u64>,
    ratelimit_reset: Option<u64>,
    retry_after: Option<u64>,
}

impl Reply {
    fn ok(body: &str) -> Self {
        Self {
            status: 200,
            body: body.to_string(),
            link: None,
            oauth_scopes: None,
            ratelimit_remaining: Some(4_998),
            ratelimit_reset: Some(1_789_669_380),
            retry_after: None,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            body: r#"{"message":"scripted"}"#.to_string(),
            ..Reply::ok("")
        }
    }

    fn link(mut self, link: &str) -> Self {
        self.link = Some(link.to_string());
        self
    }

    fn scopes(mut self, scopes: &str) -> Self {
        self.oauth_scopes = Some(scopes.to_string());
        self
    }

    fn remaining(mut self, remaining: u64) -> Self {
        self.ratelimit_remaining = Some(remaining);
        self
    }

    fn retry_after(mut self, secs: u64) -> Self {
        self.retry_after = Some(secs);
        self
    }

    fn reset(mut self, at: u64) -> Self {
        self.ratelimit_reset = Some(at);
        self
    }

    fn body(mut self, body: &str) -> Self {
        self.body = body.to_string();
        self
    }
}

/// A transport that replays scripted responses in order and records what it was
/// asked for, headers included.
///
/// ⛔ An unscripted request PANICS rather than being answered with something
/// plausible. A test whose client made one more request than it meant to would
/// otherwise pass against a default, which is how a request-count claim stops
/// being a claim.
#[derive(Debug, Default)]
struct Scripted {
    replies: Mutex<Vec<Reply>>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Scripted {
    fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn paths(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.path.clone())
            .collect()
    }

    fn headers(&self) -> Vec<(String, String)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|r| r.headers.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl Transport for Scripted {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ClientError> {
        let path = request.path.clone();
        self.seen.lock().unwrap().push(request);
        let mut replies = self.replies.lock().unwrap();
        if replies.is_empty() {
            panic!("unscripted request: {path}");
        }
        let reply = replies.remove(0);
        Ok(HttpResponse {
            status: reply.status,
            body: reply.body,
            next_page: None,
            ratelimit_remaining: reply.ratelimit_remaining,
            ratelimit_reset: reply.ratelimit_reset,
            retry_after: reply.retry_after,
            etag: Some("W/\"a-weak-validator\"".to_string()),
            link: reply.link,
            oauth_scopes: reply.oauth_scopes,
            token_expiration: None,
            location: None,
            truncated: false,
        })
    }
}

/// ⚠️ `Account::for_provider`, never `Account { provider, ..default() }`: the
/// struct-update form takes GitLab's base URL, API path and header first and
/// then overwrites only the provider, which is a GitHub account pointed at
/// gitlab.com.
fn account() -> Account {
    Account::for_provider(Provider::Github)
}

fn github_client(transport: Arc<dyn Transport>) -> (GitHubClient, RequestRing) {
    let ring = RequestRing::new(10);
    (
        GitHubClient::new(
            &account(),
            &Secret::new("ghp_SECRET"),
            transport,
            ring.clone(),
        ),
        ring,
    )
}

fn repo() -> ProjectRef {
    ProjectRef::Path("acme-corp/monorepo".into())
}

/// One workflow run, with only the keys the client decodes.
fn run_body(status: &str, conclusion: &str) -> String {
    let conclusion = if conclusion.is_empty() {
        "null".to_string()
    } else {
        format!("\"{conclusion}\"")
    };
    format!(
        r#"{{"id":4001,"run_number":42,"head_sha":"0f1e2d3c4b5a69788796a5b4c3d2e1f00fedcba9",
            "head_branch":"main","status":"{status}","conclusion":{conclusion},"event":"push",
            "html_url":"https://github.example/acme-corp/monorepo/actions/runs/4001",
            "created_at":"2026-09-18T09:00:00Z","updated_at":"2026-09-18T09:04:00Z",
            "run_started_at":"2026-09-18T09:00:30Z"}}"#
    )
}

fn runs_body(status: &str, conclusion: &str) -> String {
    format!(
        r#"{{"total_count":1,"workflow_runs":[{}]}}"#,
        run_body(status, conclusion)
    )
}

/// One job, with only the keys the client decodes.
fn job_body(id: u64, name: &str, conclusion: &str, from: &str, to: &str) -> String {
    format!(
        r#"{{"id":{id},"name":"{name}","status":"completed","conclusion":"{conclusion}",
            "started_at":"{from}","completed_at":"{to}",
            "html_url":"https://github.example/acme-corp/monorepo/actions/runs/4001/job/{id}"}}"#
    )
}

fn jobs_body(jobs: &[String]) -> String {
    format!(
        r#"{{"total_count":{},"jobs":[{}]}}"#,
        jobs.len(),
        jobs.join(",")
    )
}

// ---------------------------------------------------------------------------
// The status table
// ---------------------------------------------------------------------------

/// GitHub's `status` + `conclusion` pair, folded onto the one vocabulary the
/// verdict engine reads. This is section 2.6 of the scoping report, whole.
#[test]
fn the_two_github_fields_fold_onto_one_status() {
    let cases: &[(&str, Option<&str>, Status)] = &[
        ("queued", None, Status::Pending),
        ("in_progress", None, Status::Running),
        ("requested", None, Status::Created),
        ("pending", None, Status::Created),
        ("waiting", None, Status::Manual),
        ("completed", Some("success"), Status::Success),
        ("completed", Some("failure"), Status::Failed),
        ("completed", Some("startup_failure"), Status::Failed),
        ("completed", Some("timed_out"), Status::Failed),
        ("completed", Some("cancelled"), Status::Canceled),
        ("completed", Some("skipped"), Status::Skipped),
        ("completed", Some("stale"), Status::Skipped),
        ("completed", Some("action_required"), Status::Manual),
        (
            "completed",
            Some("neutral"),
            Status::Unknown("neutral".into()),
        ),
        ("completed", None, Status::Unknown("completed".into())),
    ];
    for (status, conclusion, expected) in cases {
        assert_eq!(
            Status::from_github(status, *conclusion),
            *expected,
            "{status}/{conclusion:?}"
        );
    }

    // ⛔ The two that decide whether a fork PR reds the tray and whether the
    // fast poll interval is held open all weekend.
    assert!(Status::from_github("completed", Some("action_required")).is_gate());
    assert!(!Status::from_github("completed", Some("action_required")).is_failed());
    assert!(!Status::from_github("waiting", None).is_live());

    // And the open vocabulary: a value GitHub adds tomorrow keeps its name and
    // draws the question mark rather than a wrong colour.
    let new = Status::from_github("completed", Some("quantum_superposition"));
    assert_eq!(new, Status::Unknown("quantum_superposition".into()));
    assert!(!new.is_live() && !new.is_failed() && !new.is_success());
    assert_eq!(
        Status::from_github("hibernating", None),
        Status::Unknown("hibernating".into()),
        "the phase is open too: neither field is enumerated on a run"
    );
}

// ---------------------------------------------------------------------------
// Decoding and the mapping
// ---------------------------------------------------------------------------

/// A run becomes a pipeline, field by field.
#[tokio::test]
async fn a_workflow_run_becomes_a_pipeline() {
    let transport = Scripted::new(vec![Reply::ok(&run_body("completed", "success"))]);
    let (client, _) = github_client(transport.clone());

    let pipeline = client.get_pipeline(&repo(), 4001).await.unwrap();

    assert_eq!(pipeline.id, 4001);
    assert_eq!(pipeline.iid, Some(42), "the #42 GitHub's own UI shows");
    assert_eq!(pipeline.sha7(), "0f1e2d3");
    assert_eq!(pipeline.ref_name, "main");
    assert_eq!(pipeline.source.as_deref(), Some("push"));
    assert_eq!(pipeline.status, Status::Success);
    assert_eq!(
        pipeline.web_url.as_deref(),
        Some("https://github.example/acme-corp/monorepo/actions/runs/4001")
    );
    assert_eq!(pipeline.created_at.as_deref(), Some("2026-09-18T09:00:00Z"));
    assert_eq!(pipeline.updated_at.as_deref(), Some("2026-09-18T09:04:00Z"));
    assert_eq!(
        pipeline.started_at.as_deref(),
        Some("2026-09-18T09:00:30Z"),
        "run_started_at, which is not created_at for a run that queued"
    );
    assert_eq!(
        pipeline.finished_at, None,
        "GitHub reports no finish time for a run, and updated_at is not the same claim"
    );
    assert_eq!(
        pipeline.project_id, None,
        "the run's repository object is not decoded, and nothing needs it"
    );
    assert_eq!(
        transport.paths(),
        ["/repos/acme-corp/monorepo/actions/runs/4001"]
    );
}

/// Jobs decode, and the only structure a GitHub run has, a called workflow's
/// jobs, flattened into the caller's list, becomes the stage.
#[tokio::test]
async fn jobs_decode_and_a_called_workflows_jobs_carry_their_caller_as_the_stage() {
    let body = jobs_body(&[
        job_body(
            9001,
            "build",
            "success",
            "2026-09-18T09:00:30Z",
            "2026-09-18T09:01:00Z",
        ),
        job_body(
            9002,
            "release / publish",
            "success",
            "2026-09-18T09:01:00Z",
            "2026-09-18T09:02:00Z",
        ),
        // Ten levels of nesting are allowed, so a name can carry several
        // separators; the top-level caller is the useful grouping.
        job_body(
            9003,
            "release / sign / notarize",
            "skipped",
            "2026-09-18T09:02:00Z",
            "2026-09-18T09:02:00Z",
        ),
    ]);
    let transport = Scripted::new(vec![Reply::ok(&body)]);
    let (client, _) = github_client(transport.clone());

    let jobs = client.pipeline_jobs(&repo(), 4001).await.unwrap();

    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].name, "build");
    assert_eq!(jobs[0].stage, None, "a plain job belongs to no group");
    assert_eq!(jobs[0].status, Status::Success);
    assert_eq!(
        jobs[1].name, "release / publish",
        "the name is kept verbatim: it is what deploy_markers match"
    );
    assert_eq!(jobs[1].stage.as_deref(), Some("release"));
    assert_eq!(
        jobs[2].stage.as_deref(),
        Some("release"),
        "split on the FIRST separator"
    );
    assert_eq!(jobs[2].status, Status::Skipped);
    assert!(
        jobs.iter().all(|j| !j.allow_failure),
        "continue-on-error appears nowhere in the jobs API, so nothing can set this"
    );
    assert!(
        jobs.iter().all(|j| j.duration.is_none()),
        "GitHub sends no duration; the view derives one from the two timestamps"
    );
    assert_eq!(jobs[0].finished_at.as_deref(), Some("2026-09-18T09:01:00Z"));
    assert!(
        transport.paths()[0].contains("filter=latest"),
        "pinned rather than relied on: a re-run bumps run_attempt on the SAME id, \
         and filter=all would list every superseded attempt: {:?}",
        transport.paths()
    );
}

/// A job that never ran carries no `steps` key at all, which is a different
/// fact from an empty list and is why the field is an `Option`.
#[tokio::test]
async fn steps_decode_when_they_are_there_and_are_absent_when_they_are_not() {
    let body = r#"{"total_count":2,"jobs":[
        {"id":9101,"name":"build","status":"completed","conclusion":"failure",
         "steps":[{"name":"Set up job","number":1,"status":"completed","conclusion":"success"},
                  {"name":"cargo test","number":2,"status":"completed","conclusion":"failure"}]},
        {"id":9102,"name":"publish","status":"completed","conclusion":"skipped"}]}"#;
    let decoded: bridgewatch_core::client::wire::github::JobsResponse =
        serde_json::from_str(body).expect("the wrapper object decodes");

    let steps = decoded.jobs[0].steps.as_ref().expect("this job ran");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1].name, "cargo test");
    assert_eq!(steps[1].status(), Status::Failed);
    assert_eq!(steps[0].status(), Status::Success);
    assert!(
        decoded.jobs[1].steps.is_none(),
        "absent, not empty: a job that never ran has no steps key"
    );
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

/// The list query becomes GitHub's own filters, and a watch that named a
/// workflow asks that workflow's endpoint.
#[tokio::test]
async fn the_list_query_becomes_githubs_filters() {
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "success")),
        Reply::ok(&runs_body("completed", "success")),
    ]);
    let (client, _) = github_client(transport.clone());

    client
        .list_pipelines(&repo(), &ListQuery::exact("main", Some("push".into()), 20))
        .await
        .unwrap();
    client
        .list_pipelines(
            &repo(),
            &ListQuery::exact("main", Some("push".into()), 20).for_workflow(Some("ci.yml")),
        )
        .await
        .unwrap();

    let paths = transport.paths();
    assert!(
        paths[0].starts_with("/repos/acme-corp/monorepo/actions/runs?"),
        "{paths:?}"
    );
    for expected in [
        "branch=main",
        "event=push",
        "exclude_pull_requests=true",
        "per_page=20",
        "page=1",
    ] {
        assert!(
            paths[0].contains(expected),
            "{paths:?} is missing {expected}"
        );
    }
    assert!(
        paths[1].starts_with("/repos/acme-corp/monorepo/actions/workflows/ci.yml/runs?"),
        "a named workflow asks that workflow's own endpoint: {paths:?}"
    );
    assert!(paths[1].contains("branch=main"), "{paths:?}");
}

/// ⛔ The slash in `owner/repo` survives, which is the opposite of GitLab's
/// percent-encoded `group%2Fproject`. Encoding it gives a 404 that reads like a
/// missing repository.
#[test]
fn a_repository_path_keeps_its_slash_and_a_gitlab_path_does_not() {
    let project = ProjectRef::Path("acme-corp/monorepo".into());
    assert_eq!(
        project.url_segment_for(Provider::Github),
        "acme-corp/monorepo"
    );
    assert_eq!(
        project.url_segment_for(Provider::Gitlab),
        "acme-corp%2Fmonorepo"
    );
    assert_eq!(
        project.url_segment(),
        "acme-corp%2Fmonorepo",
        "the unqualified spelling is still GitLab's, so no existing call site moved"
    );
    assert_eq!(
        ProjectRef::Path("acme corp/mono repo".into()).url_segment_for(Provider::Github),
        "acme%20corp/mono%20repo",
        "each segment is still encoded on its own, so nothing breaks out of one"
    );
}

/// ⛔ A numeric project is refused before anything is sent. There is no
/// `/repos/<id>` endpoint, and the value is nearly always a GitLab project id
/// left behind by moving a watch between accounts.
#[tokio::test]
async fn a_numeric_project_is_refused_without_a_request() {
    let transport = Scripted::new(vec![]);
    let (client, _) = github_client(transport.clone());

    let error = client
        .get_pipeline(&ProjectRef::Id(12345678), 1)
        .await
        .expect_err("GitHub cannot address a repository by id");

    assert!(
        matches!(error, ClientError::Unsupported { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("owner/repo"),
        "the message says what to write: {error}"
    );
    assert!(
        transport.paths().is_empty(),
        "and nothing was sent anywhere"
    );
}

/// The headers GitHub requires, on every request.
///
/// ⚠️ The user agent is NOT among them: `ReqwestTransport` sets
/// `bridgewatch/<version>` on the client itself, which is asserted against a
/// real socket in `client.rs`. Adding a second one here would put two
/// `User-Agent` headers on the wire.
#[tokio::test]
async fn every_request_carries_the_accept_and_api_version_headers() {
    let transport = Scripted::new(vec![Reply::ok(&runs_body("completed", "success"))]);
    let account = Account {
        header: AuthHeader::AuthorizationBearer,
        ..Account::for_provider(Provider::Github)
    };
    let client = GitHubClient::new(
        &account,
        &Secret::new("ghp_SECRET"),
        transport.clone(),
        RequestRing::new(4),
    );

    client
        .list_pipelines(&repo(), &ListQuery::exact("main", None, 5))
        .await
        .unwrap();

    let headers = transport.headers();
    assert!(
        headers.contains(&(
            "Accept".to_string(),
            "application/vnd.github+json".to_string()
        )),
        "{headers:?}"
    );
    assert!(
        headers.contains(&("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string())),
        "the version is pinned, because unpinned means whatever is current: {headers:?}"
    );
    assert!(
        headers.contains(&("Authorization".to_string(), "Bearer ghp_SECRET".to_string())),
        "{headers:?}"
    );
}

/// The credential does not reach a `{:?}` or the request ring.
///
/// ⚠️ The DEBUG LINE is held in `logging.rs` rather than here, and the reason is
/// worth knowing before moving it back: `tracing` caches a callsite's interest
/// globally, so a test that runs under a scoped subscriber can be raced by a
/// sibling test in the same binary that hits the same callsite with no
/// subscriber at all, and the assertion then reads an EMPTY log. Every test in
/// `logging.rs` runs under one. Measured: this test failed roughly one run in
/// two here, and passes under `--test-threads=1`.
#[test]
fn the_github_client_never_prints_its_credential() {
    let (client, _) = github_client(Scripted::new(vec![]));
    let rendered = format!("{client:?} {client:#?}");
    assert!(!rendered.contains("ghp_SECRET"), "{rendered}");
    assert!(rendered.contains("<redacted>"), "{rendered}");

    let runtime = support::runtime();
    let transport = Scripted::new(vec![Reply::ok(&runs_body("completed", "success"))]);
    let (client, ring) = github_client(transport);
    runtime
        .block_on(client.list_pipelines(&repo(), &ListQuery::exact("main", None, 5)))
        .expect("the scripted page");

    assert_eq!(ring.len(), 1, "the request is in the ring");
    let serialised = serde_json::to_string(&ring.entries()).unwrap();
    assert!(
        !serialised.contains("ghp_SECRET"),
        "the ring is shown in a debug pane and pasted into issues: {serialised}"
    );
    assert!(
        serialised.contains("/repos/acme-corp/monorepo/actions/runs"),
        "and the path is what makes an entry worth keeping: {serialised}"
    );
}

// ---------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------

/// ⛔ The next page is FOLLOWED, not rebuilt. GitHub rewrites
/// `/repos/{owner}/{repo}/` to `/repositories/{id}/` in its `Link` URLs, and
/// the relations arrive in a different ORDER on each page, so this is parsed by
/// `rel=` and never by position.
#[tokio::test]
async fn jobs_paginate_by_following_the_link_header() {
    let page1 = jobs_body(&[job_body(
        9001,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )]);
    let page2 = jobs_body(&[job_body(
        9002,
        "publish",
        "failure",
        "2026-09-18T09:01:00Z",
        "2026-09-18T09:02:00Z",
    )]);
    let transport = Scripted::new(vec![
        Reply::ok(&page1).link(
            "<https://api.github.com/repositories/1374862400/actions/runs/4001/jobs?filter=latest&per_page=100&page=2>; rel=\"next\", \
             <https://api.github.com/repositories/1374862400/actions/runs/4001/jobs?filter=latest&per_page=100&page=2>; rel=\"last\"",
        ),
        // Page 2 answers `prev, next, last, first` on the live API even when
        // there is nothing after it; here it simply has no next.
        Reply::ok(&page2).link(
            "<https://api.github.com/repositories/1374862400/actions/runs/4001/jobs?page=1>; rel=\"prev\", \
             <https://api.github.com/repositories/1374862400/actions/runs/4001/jobs?page=1>; rel=\"first\"",
        ),
    ]);
    let (client, _) = github_client(transport.clone());

    let jobs = client.pipeline_jobs(&repo(), 4001).await.unwrap();

    assert_eq!(jobs.len(), 2, "both pages");
    assert_eq!(jobs[1].name, "publish");
    let paths = transport.paths();
    assert_eq!(paths.len(), 2);
    assert_eq!(
        paths[1],
        "/repositories/1374862400/actions/runs/4001/jobs?filter=latest&per_page=100&page=2",
        "the rewritten URL is used exactly as it was given: {paths:?}"
    );
}

/// ⛔ A `Link` naming another host is REFUSED, because the request built from it
/// would carry the token there. Refusing loudly rather than stopping quietly is
/// the point: a silent stop produces a short job list that looks like a short
/// run.
#[tokio::test]
async fn a_next_page_on_another_host_is_refused_rather_than_followed() {
    let transport = Scripted::new(vec![
        Reply::ok(&jobs_body(&[job_body(
            9001,
            "build",
            "success",
            "2026-09-18T09:00:30Z",
            "2026-09-18T09:01:00Z",
        )]))
        .link("<https://evil.example/repositories/1/jobs?page=2>; rel=\"next\""),
    ]);
    let (client, _) = github_client(transport.clone());

    let error = client
        .pipeline_jobs(&repo(), 4001)
        .await
        .expect_err("the token must not travel");

    assert!(
        matches!(error, ClientError::Unsupported { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("evil.example"),
        "the message names where it was being sent: {error}"
    );
    assert_eq!(
        transport.paths().len(),
        1,
        "and the second request was never made"
    );
}

/// The origin check compares instances, not spellings: a `Link` whose host
/// differs from `base_url` only by case or by a spelled-out default port is
/// this account's own next page. It used to compare the raw text, so GitHub
/// pagination refused its own header.
#[tokio::test]
async fn a_next_page_on_the_same_origin_spelled_differently_is_followed() {
    for link in [
        "<https://API.GitHub.com/repositories/1/jobs?page=2>; rel=\"next\"",
        "<https://api.github.com:443/repositories/1/jobs?page=2>; rel=\"next\"",
    ] {
        let page = |id, name| {
            jobs_body(&[job_body(
                id,
                name,
                "success",
                "2026-09-18T09:00:30Z",
                "2026-09-18T09:01:00Z",
            )])
        };
        let transport = Scripted::new(vec![
            Reply::ok(&page(9001, "build")).link(link),
            Reply::ok(&page(9002, "publish")),
        ]);
        let (client, _) = github_client(transport.clone());
        let jobs = client.pipeline_jobs(&repo(), 4001).await.unwrap();
        assert_eq!(jobs.len(), 2, "{link}");
        assert_eq!(
            transport.paths()[1],
            "/repositories/1/jobs?page=2",
            "{link}"
        );
    }

    // ...while one carrying userinfo still has no origin, and is refused.
    let transport =
        Scripted::new(vec![Reply::ok(&jobs_body(&[])).link(
            "<https://user@api.github.com/repositories/1/jobs?page=2>; rel=\"next\"",
        )]);
    let (client, _) = github_client(transport.clone());
    let error = client.pipeline_jobs(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Unsupported { .. }),
        "{error:?}"
    );
    assert_eq!(transport.paths().len(), 1);
}

// ---------------------------------------------------------------------------
// What a 403 means
// ---------------------------------------------------------------------------

/// ⛔ The inherited defect, fixed: an exhausted GitHub rate limit arrives as a
/// **403**, and GitLab's classifier reads a 403 as `Auth`. That tells the user
/// "check the token's scope" about a token that works, and backs off from the
/// live interval instead of waiting the limit out. The signals decide instead.
#[tokio::test]
async fn a_403_is_a_rate_limit_when_the_headers_say_so_and_auth_when_they_do_not() {
    // The primary hourly budget: 403, remaining 0, and a reset rather than a
    // retry-after.
    let transport = Scripted::new(vec![Reply::status(403).remaining(0).reset(1_789_672_980)]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    let ClientError::RateLimited { retry_after, reset } = &error else {
        panic!("an exhausted primary limit is not an auth failure: {error:?}");
    };
    assert_eq!(*retry_after, None, "GitHub sends none for a primary limit");
    assert_eq!(*reset, Some(1_789_672_980));
    assert!(error.should_back_off());

    // A secondary limit: 403 with a retry-after and a budget that is not spent.
    let transport = Scripted::new(vec![Reply::status(403).remaining(3_912).retry_after(60)]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(
            error,
            ClientError::RateLimited {
                retry_after: Some(60),
                ..
            }
        ),
        "{error:?}"
    );

    // A 429, which GitHub also uses for the primary limit.
    let transport = Scripted::new(vec![Reply::status(429).remaining(0)]);
    let (client, _) = github_client(transport);
    assert!(matches!(
        client.get_pipeline(&repo(), 4001).await.unwrap_err(),
        ClientError::RateLimited { .. }
    ));

    // ⚠️ And a 403 with NEITHER signal really is a permission problem: a token
    // that cannot see this repository. It stays auth.
    let transport = Scripted::new(vec![Reply::status(403).remaining(4_900)]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Auth { status: 403, .. }),
        "{error:?}"
    );

    // As does a 401, whatever the headers say.
    let transport = Scripted::new(vec![Reply::status(401).remaining(0)]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Auth { status: 401, .. }),
        "{error:?}"
    );
}

/// ⛔ GitHub's documented secondary limit can arrive with NO header at all: a
/// 403 with a budget nowhere near spent and only the body saying so. Read as
/// `Auth` it told the user to fix a working token and asked again on the live
/// interval, which extends the limit. GitHub says to wait at least a minute.
#[tokio::test]
async fn a_403_whose_body_names_a_secondary_limit_waits_a_minute_with_no_header() {
    const SECONDARY: &str = r#"{"message":"You have exceeded a secondary rate limit. Please wait a few minutes before you try again.","documentation_url":"https://docs.github.com/rest/overview/rate-limits-for-the-rest-api#about-secondary-rate-limits","status":"403"}"#;

    let transport = Scripted::new(vec![Reply::status(403).remaining(4_812).body(SECONDARY)]);
    let (client, ring) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(
            error,
            ClientError::RateLimited {
                retry_after: Some(60),
                ..
            }
        ),
        "a secondary limit with no header waits GitHub's minute: {error:?}"
    );
    assert_eq!(
        ring.entries()[0].error.as_deref(),
        Some("rate limited; retry after 60s")
    );

    // A 429 with the same body and no header is the same minute.
    let transport = Scripted::new(vec![Reply::status(429).remaining(4_812).body(SECONDARY)]);
    let (client, _) = github_client(transport);
    assert!(matches!(
        client.get_pipeline(&repo(), 4001).await.unwrap_err(),
        ClientError::RateLimited {
            retry_after: Some(60),
            ..
        }
    ));

    // A header still wins over the default.
    let transport = Scripted::new(vec![
        Reply::status(403)
            .remaining(4_812)
            .retry_after(90)
            .body(SECONDARY),
    ]);
    let (client, _) = github_client(transport);
    assert!(matches!(
        client.get_pipeline(&repo(), 4001).await.unwrap_err(),
        ClientError::RateLimited {
            retry_after: Some(90),
            ..
        }
    ));

    // An exhausted primary limit whose body says "rate limit" keeps waiting for
    // its reset, not a minute: the reset is the authoritative time.
    let transport = Scripted::new(vec![
        Reply::status(403)
            .remaining(0)
            .reset(1_789_672_980)
            .body(r#"{"message":"API rate limit exceeded for user ID 1."}"#),
    ]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(
            error,
            ClientError::RateLimited {
                retry_after: None,
                reset: Some(1_789_672_980)
            }
        ),
        "{error:?}"
    );

    // ⚠️ And a permission 403 whose message says nothing about a limit stays
    // auth, exactly as before.
    let transport =
        Scripted::new(vec![Reply::status(403).remaining(4_812).body(
            r#"{"message":"Resource not accessible by personal access token"}"#,
        )]);
    let (client, _) = github_client(transport);
    let error = client.get_pipeline(&repo(), 4001).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Auth { status: 403, .. }),
        "{error:?}"
    );
}

/// The backoff has to come from `x-ratelimit-reset` when there is no
/// `retry-after`, because GitHub's primary window is an HOUR: doubling a
/// five-second interval against it spends the whole hour being refused.
#[test]
fn a_rate_limit_reset_becomes_the_retry_after_when_no_header_was_sent() {
    use bridgewatch_core::config::{PollConfig, RateLimitBackoff};
    use bridgewatch_core::poll::PollPolicy;

    let in_ten_minutes = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    let mut policy = PollPolicy::new(
        &PollConfig {
            live_secs: 30,
            idle_secs: 120,
        },
        &RateLimitBackoff { max_secs: 900 },
    );
    policy.on_error(&ClientError::RateLimited {
        retry_after: None,
        reset: Some(in_ten_minutes),
    });

    let interval = policy.interval(true);
    assert!(
        interval >= std::time::Duration::from_secs(595)
            && interval <= std::time::Duration::from_secs(600),
        "about ten minutes, not the 60s the doubling would have chosen: {interval:?}"
    );

    // A reset already in the past is not an instruction to wait; the ordinary
    // doubling takes over.
    let mut policy = PollPolicy::new(
        &PollConfig {
            live_secs: 30,
            idle_secs: 120,
        },
        &RateLimitBackoff { max_secs: 900 },
    );
    policy.on_error(&ClientError::RateLimited {
        retry_after: None,
        reset: Some(1),
    });
    assert_eq!(policy.interval(true), std::time::Duration::from_secs(60));

    // ⚠️ And a GitLab 429 is untouched: its classifier leaves `reset` empty, so
    // nothing about an existing account's backoff moved.
    let mut policy = PollPolicy::new(
        &PollConfig {
            live_secs: 5,
            idle_secs: 60,
        },
        &RateLimitBackoff { max_secs: 300 },
    );
    policy.on_error(&ClientError::RateLimited {
        retry_after: Some(120),
        reset: None,
    });
    assert_eq!(policy.interval(true), std::time::Duration::from_secs(120));
}

// ---------------------------------------------------------------------------
// The wizard's four calls
// ---------------------------------------------------------------------------

/// `GET /user` answers who the token is.
#[tokio::test]
async fn the_current_user_is_read_from_the_user_endpoint() {
    let transport = Scripted::new(vec![Reply::ok(
        r#"{"id":7,"login":"acme-bot","name":"Acme Release Bot","type":"Bot"}"#,
    )]);
    let (client, _) = github_client(transport.clone());

    let user = client.current_user().await.unwrap();
    assert_eq!(user.id, 7);
    assert_eq!(user.username, "acme-bot");
    assert_eq!(user.name.as_deref(), Some("Acme Release Bot"));
    assert!(user.bot, "an App installation token authenticates as a Bot");
    assert_eq!(transport.paths(), ["/user"]);

    let transport = Scripted::new(vec![Reply::ok(
        r#"{"id":8,"login":"a-person","name":null,"type":"User"}"#,
    )]);
    let (client, _) = github_client(transport);
    let user = client.current_user().await.unwrap();
    assert!(!user.bot);
    assert_eq!(user.name, None, "a display name nobody set is absent");
}

/// ⛔ GitHub has no token-introspection endpoint. What a **classic** token has
/// is a response header; a fine-grained one has nothing at all, and saying so
/// is the honest answer rather than reporting an empty scope list as fact.
#[tokio::test]
async fn token_self_reports_a_classic_tokens_scopes_and_refuses_to_guess_otherwise() {
    let transport = Scripted::new(vec![
        Reply::ok(r#"{"id":7,"login":"a-person","type":"User"}"#).scopes("repo, read:org"),
    ]);
    let (client, _) = github_client(transport);
    let info = client.token_self().await.expect("a classic token says");
    assert_eq!(info.scopes, ["repo", "read:org"]);
    assert_eq!(info.id, 7, "there is no token id; the user's stands in");
    assert_eq!(info.name, None, "and no token name exists to report");
    assert_eq!(info.expires_at, None);

    // ⚠️ An EMPTY header is a classic token that was granted no scopes, which
    // is a real answer and not the same as no header.
    let transport = Scripted::new(vec![
        Reply::ok(r#"{"id":7,"login":"a-person","type":"User"}"#).scopes(""),
    ]);
    let (client, _) = github_client(transport);
    let info = client.token_self().await.expect("still an answer");
    assert!(info.scopes.is_empty());

    // No header: a fine-grained token or an App installation. The wizard reads
    // the failure as "kind unknown", exactly as it does for a GitLab instance
    // with no /personal_access_tokens/self.
    let transport = Scripted::new(vec![Reply::ok(
        r#"{"id":7,"login":"a-person","type":"User"}"#,
    )]);
    let (client, _) = github_client(transport);
    let error = client.token_self().await.expect_err("nothing to report");
    assert!(
        error.to_string().contains("X-OAuth-Scopes"),
        "the message says why rather than looking like an outage: {error}"
    );
}

/// The project picker lists repositories, newest push first, and its search
/// filters what it fetched.
#[tokio::test]
async fn repositories_are_listed_newest_push_first_and_searched_client_side() {
    let page = r#"[{"id":1,"full_name":"acme-corp/monorepo","name":"monorepo",
                    "default_branch":"main","html_url":"https://github.example/acme-corp/monorepo"},
                   {"id":2,"full_name":"acme-corp/website","name":"website",
                    "default_branch":"trunk","html_url":"https://github.example/acme-corp/website"}]"#;
    let transport = Scripted::new(vec![Reply::ok(page)]);
    let (client, _) = github_client(transport.clone());

    let (projects, truncated) = client.list_projects(None, 3).await.unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].path_with_namespace, "acme-corp/monorepo");
    assert_eq!(projects[0].default_branch.as_deref(), Some("main"));
    assert!(!truncated, "one short page is the whole listing");
    assert_eq!(
        transport.paths(),
        ["/user/repos?sort=pushed&direction=desc&per_page=100&page=1"]
    );

    let transport = Scripted::new(vec![Reply::ok(page)]);
    let (client, _) = github_client(transport);
    let (projects, _) = client.list_projects(Some("WEB"), 3).await.unwrap();
    assert_eq!(
        projects.iter().map(|p| p.id).collect::<Vec<_>>(),
        [2],
        "the search is case-insensitive over owner/repo"
    );
}

/// A cut-short listing says so, which is what makes the picker offer a search
/// box rather than pretend it showed everything.
#[tokio::test]
async fn a_listing_stopped_at_the_page_cap_reports_itself_truncated() {
    let one = r#"[{"id":1,"full_name":"acme-corp/monorepo","name":"monorepo"}]"#;
    let next = "<https://api.github.com/user/repos?sort=pushed&per_page=100&page=2>; rel=\"next\"";
    let transport = Scripted::new(vec![Reply::ok(one).link(next), Reply::ok(one).link(next)]);
    let (client, _) = github_client(transport.clone());

    let (projects, truncated) = client.list_projects(None, 2).await.unwrap();
    assert_eq!(projects.len(), 2);
    assert!(truncated, "a next page existed and was not fetched");
    assert_eq!(transport.paths().len(), 2, "the cap held");
}

/// One repository, by path.
#[tokio::test]
async fn one_repository_resolves_by_owner_and_name() {
    let transport = Scripted::new(vec![Reply::ok(
        r#"{"id":1,"full_name":"acme-corp/monorepo","name":"monorepo","default_branch":"main",
            "html_url":"https://github.example/acme-corp/monorepo"}"#,
    )]);
    let (client, _) = github_client(transport.clone());

    let project = client.project(&repo()).await.unwrap();
    assert_eq!(project.id, 1);
    assert_eq!(project.path_with_namespace, "acme-corp/monorepo");
    assert_eq!(transport.paths(), ["/repos/acme-corp/monorepo"]);
}

/// ⛔ Bridges and child jobs answer empty and send NOTHING. A workflow run has
/// no trigger jobs: its own jobs are the whole picture, a called workflow's
/// included. This is a real answer rather than a gap, and it is what keeps a
/// GitHub tick at one request per pipeline plus the list.
#[tokio::test]
async fn bridges_and_child_jobs_are_empty_without_a_request() {
    let transport = Scripted::new(vec![]);
    let (client, _) = github_client(transport.clone());

    assert!(
        CiClient::pipeline_bridges(&client, &repo(), 4001)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        CiClient::child_jobs(&client, &repo(), 4002)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(transport.paths().is_empty(), "and nothing was sent");
}

// ---------------------------------------------------------------------------
// One whole tick
// ---------------------------------------------------------------------------

fn github_config(extra: &str) -> Config {
    let raw = format!(
        r#"
[accounts.gh]
provider = "github"
token = {{ env = "TOK" }}

[[watches]]
id = "bw-ci"
account = "gh"
project = "acme-corp/monorepo"
ref = "main"
sources = ["push"]
workflow = "ci.yml"
deploy_markers = ["publish"]
{extra}
"#
    );
    bridgewatch_core::config::parse_str(&raw, std::path::Path::new("test.toml"))
        .expect("a GitHub configuration loads")
        .config
}

fn github_poller(config: &Config, transport: Arc<Scripted>) -> Poller {
    let ring = RequestRing::new(50);
    let mut clients: BTreeMap<String, Arc<dyn CiClient>> = BTreeMap::new();
    for (name, account) in &config.accounts {
        clients.insert(
            name.clone(),
            bridgewatch_core::client::client_for(
                account,
                &Secret::new("ghp_SECRET"),
                transport.clone(),
                ring.clone(),
            )
            .expect("the factory builds a GitHub client"),
        );
    }
    Poller::with_clients(config, clients, ring).expect("poller builds")
}

/// ⛔ The end-to-end claim: a GitHub watch produces a row that is the run, jobs
/// that are the run's jobs, and a verdict that follows `deploy_markers` exactly
/// as a GitLab pipeline's would. Nothing in the verdict engine knows which
/// provider it is reading.
#[tokio::test]
async fn a_github_watch_produces_a_row_whose_verdict_follows_the_deploy_markers() {
    let jobs = jobs_body(&[
        job_body(
            9001,
            "build",
            "success",
            "2026-09-18T09:00:30Z",
            "2026-09-18T09:01:00Z",
        ),
        job_body(
            9002,
            "publish",
            "success",
            "2026-09-18T09:01:00Z",
            "2026-09-18T09:02:30Z",
        ),
    ]);
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "success")),
        Reply::ok(&jobs),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    let snapshot = poller.tick().await.snapshot;

    assert_eq!(snapshot.icon_state.as_str(), "deployed");
    let watch = &snapshot.watches[0];
    let row = &watch.rows[0];
    assert_eq!(row.id, 4001);
    assert_eq!(row.sha7, "0f1e2d3");
    assert_eq!(row.ref_name, "main");
    assert_eq!(row.source.as_deref(), Some("push"));
    assert_eq!(row.status, "success");
    assert_eq!(
        row.deploy, "live",
        "the deploy engine's word for a marker that succeeded: it is out"
    );
    assert_eq!(
        row.deploy_marker.as_ref().map(|m| m.name.as_str()),
        Some("publish")
    );
    assert!(row.failures.is_empty());
    assert_eq!(
        row.parent_jobs
            .iter()
            .map(|j| j.name.as_str())
            .collect::<Vec<_>>(),
        ["build", "publish"],
        "the row's jobs are the run's jobs"
    );
    assert_eq!(
        row.parent_jobs[1].duration,
        Some(90.0),
        "derived from the two GitHub timestamps, exactly as a recorded GitLab \
         fixture's is"
    );
    assert!(row.bridges.is_empty(), "a run has no trigger jobs");

    // ⚠️ Two requests, not three: the bridges call costs nothing on GitHub.
    let paths = transport.paths();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(
        paths[0].starts_with("/repos/acme-corp/monorepo/actions/workflows/ci.yml/runs?"),
        "the watch's workflow reached the client through the list query: {paths:?}"
    );
    assert_eq!(
        paths[1],
        "/repos/acme-corp/monorepo/actions/runs/4001/jobs?filter=latest&per_page=100"
    );
}

/// A GitHub job's steps reach its view in order, numbered, in GitHub's own
/// words; a job that reported none serialises with no `steps` key at all, so
/// every snapshot without steps is byte-identical to before.
#[tokio::test]
async fn a_github_jobs_steps_reach_its_view_and_a_job_without_steps_has_no_key() {
    let with_steps = job_body(
        9001,
        "build",
        "failure",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )
    .replacen(
        r#""id":9001,"#,
        r#""id":9001,"steps":[
            {"name":"Set up job","number":1,"status":"completed","conclusion":"success",
             "started_at":"2026-09-18T09:00:30Z","completed_at":"2026-09-18T09:00:32Z"},
            {"name":"cargo test","status":"completed","conclusion":"failure",
             "started_at":"2026-09-18T09:00:32Z","completed_at":"2026-09-18T09:01:00Z"},
            {"name":"Post checkout","number":7,"status":"queued"}],"#,
        1,
    );
    let jobs = jobs_body(&[
        with_steps,
        job_body(
            9002,
            "publish",
            "skipped",
            "2026-09-18T09:01:00Z",
            "2026-09-18T09:01:00Z",
        ),
    ]);
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "failure")),
        Reply::ok(&jobs),
        Reply::ok("[]"),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport);
    let snapshot = poller.tick().await.snapshot;
    let row = &snapshot.watches[0].rows[0];

    let build = &row.parent_jobs[0];
    assert_eq!(
        build
            .steps
            .iter()
            .map(|s| (
                s.number,
                s.name.as_str(),
                s.status.as_str(),
                s.conclusion.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            (1, "Set up job", "completed", Some("success")),
            (2, "cargo test", "completed", Some("failure")),
            (7, "Post checkout", "queued", None),
        ],
        "a step GitHub did not number takes its place in the list"
    );
    assert_eq!(
        build.steps[1].completed_at.as_deref(),
        Some("2026-09-18T09:01:00Z")
    );
    let json = serde_json::to_value(build).unwrap();
    assert_eq!(
        json["steps"][2],
        serde_json::json!({"number": 7, "name": "Post checkout", "status": "queued",
                           "conclusion": null, "started_at": null, "completed_at": null})
    );
    let publish = serde_json::to_string(&row.parent_jobs[1]).unwrap();
    assert!(!publish.contains("steps"), "{publish}");
}

/// The same watch, with the marker job failed: `failed`, and the failing job is
/// named. The marker is what decides, not the run's own conclusion.
#[tokio::test]
async fn a_failed_deploy_marker_reds_a_github_watch() {
    let jobs = jobs_body(&[
        job_body(
            9001,
            "build",
            "success",
            "2026-09-18T09:00:30Z",
            "2026-09-18T09:01:00Z",
        ),
        job_body(
            9002,
            "publish",
            "failure",
            "2026-09-18T09:01:00Z",
            "2026-09-18T09:02:30Z",
        ),
    ]);
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "failure")),
        Reply::ok(&jobs),
        // The failed marker's annotations: none, which costs the line only.
        Reply::ok("[]"),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport);

    let snapshot = poller.tick().await.snapshot;
    let row = &snapshot.watches[0].rows[0];

    assert_eq!(snapshot.icon_state.as_str(), "failed");
    assert_eq!(row.deploy, "failed");
    assert_eq!(row.failures, ["publish"]);
}

/// ⛔ A fork pull request from a first-time contributor: `completed` with
/// `conclusion: action_required` and **zero jobs**, waiting for a maintainer to
/// press Approve. It must read as parked, never as failed and never as green.
///
/// ⚠️ **Hand-built from the documented shape.** Neither research lane could
/// capture one (it needs a fork PR or a first-time contributor), so the pair of
/// fields and the empty job list are taken from GitHub's documentation and from
/// the histogram the scoping report measured, where it was 13% of all runs.
#[tokio::test]
async fn a_run_awaiting_a_maintainers_approval_is_parked_rather_than_failed_or_green() {
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "action_required")),
        Reply::ok(r#"{"total_count":0,"jobs":[]}"#),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport);

    let snapshot = poller.tick().await.snapshot;
    let row = &snapshot.watches[0].rows[0];

    assert_eq!(
        snapshot.icon_state.as_str(),
        "parked_gate",
        "not `failed`, which would red the tray on one run in eight, and not \
         `succeeded_no_deploy`, which would call an unapproved run green"
    );
    assert_eq!(row.status, "manual");
    assert!(row.parent_jobs.is_empty(), "the run has no jobs at all");
    assert!(row.failures.is_empty());
    assert!(!row.live, "nobody is working on it until a human acts");
}

// ---------------------------------------------------------------------------
// The first failing line: check-run annotations
// ---------------------------------------------------------------------------

/// One of the hand-written bodies in `tests/fixtures/gh-annotations/` (see its
/// README: not a recording).
fn gh_fixture(name: &str) -> String {
    let path = support::fixtures_dir().join("gh-annotations").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

const ANNOTATIONS_OF_9102: &str =
    "/repos/acme-corp/monorepo/check-runs/9102/annotations?per_page=50";

fn annotation_requests(paths: &[String]) -> Vec<&String> {
    paths
        .iter()
        .filter(|p| p.contains("/annotations"))
        .collect()
}

/// ⛔ A run with failed jobs costs ONE more request, for its FIRST failed job
/// (`test`, not `lint` too), and the job then carries the first failing line:
/// the first `failure` annotation that points into the repository, so neither
/// GitHub's own "Process completed with exit code" on `.github` nor the
/// warning before it.
#[tokio::test]
async fn a_failed_run_costs_one_annotation_request_and_its_job_says_the_first_failing_line() {
    let transport = Scripted::new(vec![
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::ok(&gh_fixture("gh-annotations.json")),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    let snapshot = poller.tick().await.snapshot;

    let paths = transport.paths();
    assert_eq!(
        annotation_requests(&paths),
        [ANNOTATIONS_OF_9102],
        "{paths:?}"
    );
    assert_eq!(paths.len(), 3, "{paths:?}");
    let row = &snapshot.watches[0].rows[0];
    let failure_of = |name: &str| {
        row.parent_jobs
            .iter()
            .find(|j| j.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .failure
            .clone()
    };
    assert_eq!(
        failure_of("test").as_deref(),
        Some("src/parser.rs:142: assertion `left == right` failed"),
        "the first line of the message, at the file and line it points at"
    );
    assert_eq!(failure_of("lint"), None, "not asked: one request per run");
    assert_eq!(failure_of("build"), None);
    assert_eq!(failure_of("publish"), None);
    assert_eq!(
        bridgewatch_core::notify::first_failure_line(row).as_deref(),
        Some("src/parser.rs:142: assertion `left == right` failed"),
        "and it is the row's first failing line, which the notification says"
    );
}

/// ⛔ Polling costs nothing extra: the run is still going, so the poller asks
/// for its jobs again on the next tick, and the failed job's annotations are
/// answered from memory because that job finished at the same time as before.
#[tokio::test]
async fn the_annotations_of_a_job_are_fetched_once_across_polls() {
    let transport = Scripted::new(vec![
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::ok(&gh_fixture("gh-annotations.json")),
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    poller.tick().await;
    poller.tick().await;
    let third = poller.tick().await.snapshot;

    let paths = transport.paths();
    assert_eq!(
        paths.len(),
        7,
        "three ticks of runs + jobs, and ONE annotations call: {paths:?}"
    );
    assert_eq!(annotation_requests(&paths), [ANNOTATIONS_OF_9102]);
    let test = third.watches[0].rows[0]
        .parent_jobs
        .iter()
        .find(|j| j.name == "test")
        .unwrap();
    assert_eq!(
        test.failure.as_deref(),
        Some("src/parser.rs:142: assertion `left == right` failed"),
        "the remembered answer, not a blank"
    );
}

/// A passing run never asks: no failed job, no annotations request.
#[tokio::test]
async fn a_passing_run_costs_no_annotation_request() {
    let jobs = jobs_body(&[job_body(
        9001,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )]);
    let transport = Scripted::new(vec![
        Reply::ok(&runs_body("completed", "success")),
        Reply::ok(&jobs),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    let snapshot = poller.tick().await.snapshot;

    assert!(annotation_requests(&transport.paths()).is_empty());
    assert_eq!(transport.paths().len(), 2);
    assert_eq!(snapshot.watches[0].rows[0].parent_jobs[0].failure, None);
}

/// ⚠️ A fine-grained token with Actions but not Checks gets a 403 for the
/// annotations. That costs the line, never the verdict, and it is not asked
/// again on the next poll; a rate limit IS asked again, since it says "later".
#[tokio::test]
async fn an_unreadable_annotation_list_costs_the_line_and_never_the_verdict() {
    let transport = Scripted::new(vec![
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::status(403),
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    let first = poller.tick().await.snapshot;
    let second = poller.tick().await.snapshot;

    assert_eq!(
        annotation_requests(&transport.paths()).len(),
        1,
        "{:?}",
        transport.paths()
    );
    for snapshot in [&first, &second] {
        assert!(snapshot.errors.is_empty(), "{:?}", snapshot.errors);
        let row = &snapshot.watches[0].rows[0];
        assert_eq!(row.failures, ["test", "lint"]);
        assert!(row.parent_jobs.iter().all(|j| j.failure.is_none()));
    }

    let limited = Scripted::new(vec![
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::status(429).retry_after(1),
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::ok(&gh_fixture("gh-annotations.json")),
    ]);
    let mut poller = github_poller(&config, limited.clone());
    poller.tick().await;
    let after = poller.tick().await.snapshot;
    assert_eq!(
        annotation_requests(&limited.paths()).len(),
        2,
        "{:?}",
        limited.paths()
    );
    assert!(
        after.watches[0].rows[0]
            .parent_jobs
            .iter()
            .any(|j| j.failure.is_some())
    );
}

/// A completed version of the annotation fixtures: the run and every job
/// settled, so the poller's cache would never ask about the run again.
fn settled(body: &str) -> String {
    body.replace("\"in_progress\"", "\"completed\"")
        .replace("\"conclusion\": null", "\"conclusion\": \"success\"")
}

/// ⛔ Seer, #64: a rate limit on the annotations of a SETTLED run used to be
/// swallowed, the detail cached as complete, and the run never asked about
/// again, so its first failing line was missing for good. The answer that says
/// "later" now stores the detail as incomplete: the next tick fetches the run
/// again and gets the line. No error is shown for it.
#[tokio::test]
async fn a_settled_runs_annotations_that_were_rate_limited_are_asked_for_again() {
    let transport = Scripted::new(vec![
        Reply::ok(&settled(&gh_fixture("gh-runs.json"))),
        Reply::ok(&settled(&gh_fixture("gh-jobs.json"))),
        Reply::status(429).retry_after(1),
        Reply::ok(&settled(&gh_fixture("gh-runs.json"))),
        Reply::ok(&settled(&gh_fixture("gh-jobs.json"))),
        Reply::ok(&gh_fixture("gh-annotations.json")),
        Reply::ok(&settled(&gh_fixture("gh-runs.json"))),
    ]);
    let config = github_config("");
    let mut poller = github_poller(&config, transport.clone());

    let first = poller.tick().await.snapshot;
    assert!(
        first.errors.is_empty(),
        "a nicety is not an error: {:?}",
        first.errors
    );
    assert!(
        first.watches[0].error.is_none(),
        "{:?}",
        first.watches[0].error
    );
    let second = poller.tick().await.snapshot;
    let third = poller.tick().await.snapshot;

    let paths = transport.paths();
    assert_eq!(
        annotation_requests(&paths),
        [ANNOTATIONS_OF_9102, ANNOTATIONS_OF_9102],
        "{paths:?}"
    );
    assert_eq!(
        paths.len(),
        7,
        "the third tick is served from the cache: {paths:?}"
    );
    for snapshot in [&second, &third] {
        let test = snapshot.watches[0].rows[0]
            .parent_jobs
            .iter()
            .find(|j| j.name == "test")
            .unwrap();
        assert_eq!(
            test.failure.as_deref(),
            Some("src/parser.rs:142: assertion `left == right` failed")
        );
    }
}

/// ⛔ Seer, #64: the job asked about is the first BLOCKING failure under the
/// watch's `[watches.jobs]` rules, which only the poller knows. With `test`
/// ignored, `lint` is the failure the notification names, so `lint` is the
/// job whose annotations are read, and `test` is never asked about.
#[tokio::test]
async fn the_job_asked_about_is_the_first_blocking_failure_under_the_rules() {
    let transport = Scripted::new(vec![
        Reply::ok(&gh_fixture("gh-runs.json")),
        Reply::ok(&gh_fixture("gh-jobs.json")),
        Reply::ok(&gh_fixture("gh-annotations.json")),
    ]);
    let config = github_config("[watches.jobs]\ntest = \"ignore\"");
    let mut poller = github_poller(&config, transport.clone());

    let snapshot = poller.tick().await.snapshot;

    let paths = transport.paths();
    assert_eq!(
        annotation_requests(&paths),
        ["/repos/acme-corp/monorepo/check-runs/9103/annotations?per_page=50"],
        "{paths:?}"
    );
    let row = &snapshot.watches[0].rows[0];
    assert_eq!(row.failures, ["lint"]);
    assert_eq!(
        bridgewatch_core::notify::first_failure_line(row).as_deref(),
        Some("src/parser.rs:142: assertion `left == right` failed"),
        "the line of the failure the notification names"
    );
}

/// Commit titles (2.1): GitHub's run carries `display_title`, so a title costs
/// no request; it reaches the row only when the poller asks for titles, and it
/// is the first line.
#[tokio::test]
async fn a_runs_display_title_is_the_rows_title_only_when_titles_are_on() {
    let run = run_body("completed", "success").replacen(
        r#""event":"push","#,
        r#""event":"push","display_title":"Ship the popover keys\n\nLonger body","#,
        1,
    );
    let runs = format!(r#"{{"total_count":1,"workflow_runs":[{run}]}}"#);
    let jobs = jobs_body(&[job_body(
        9002,
        "publish",
        "success",
        "2026-09-18T09:01:00Z",
        "2026-09-18T09:02:30Z",
    )]);
    let config = github_config("");

    for titles in [true, false] {
        let transport = Scripted::new(vec![Reply::ok(&runs), Reply::ok(&jobs)]);
        let mut poller = github_poller(&config, transport.clone()).with_commit_titles(titles);
        let snapshot = poller.tick().await.snapshot;
        let row = &snapshot.watches[0].rows[0];
        assert_eq!(
            row.title.as_deref(),
            titles.then_some("Ship the popover keys"),
            "titles {titles}"
        );
        assert_eq!(
            transport.paths().len(),
            2,
            "no request for a title on GitHub"
        );
    }
}

// ---------------------------------------------------------------------------
// The edges: the provider-neutral surface, a commit lookup, pagination's two
// limits, annotations that cost nothing, and the statuses no other test sends
// ---------------------------------------------------------------------------

const FULL_SHA: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00fedcba9";

/// Through `dyn CiClient`, which is how the poller and the CLI hold a client.
#[tokio::test]
async fn the_provider_neutral_surface_answers_as_the_github_methods_do() {
    let transport = Scripted::new(vec![
        Reply::ok(&format!(r#"{{"sha":"{}"}}"#, FULL_SHA.to_ascii_uppercase())),
        Reply::status(404),
        Reply::status(422),
        Reply::status(500),
        Reply::ok(&run_body("completed", "success")),
        Reply::ok(&runs_body("completed", "success")),
    ]);
    let (github, ring) = github_client(transport.clone());
    let client: &dyn CiClient = &github;
    assert_eq!(
        client
            .commit_sha(&repo(), "0F1E2D")
            .await
            .unwrap()
            .as_deref(),
        Some(FULL_SHA)
    );
    assert_eq!(client.commit_sha(&repo(), "0f1e2d").await.unwrap(), None);
    assert_eq!(client.commit_sha(&repo(), "0").await.unwrap(), None);
    assert!(matches!(
        client.commit_sha(&repo(), "0f1e2d").await,
        Err(ClientError::Server { status: 500 })
    ));
    assert_eq!(client.get_pipeline(&repo(), 4001).await.unwrap().id, 4001);
    // A run whose workflow file is not named counts for nothing.
    let files = client
        .recent_workflow_files(&repo(), &ListQuery::exact("main", None, 5), 3)
        .await
        .unwrap();
    assert!(files.is_empty(), "{files:?}");
    assert_eq!(client.ring().entries().len(), ring.entries().len());
    assert_eq!(
        transport.paths()[0],
        "/repos/acme-corp/monorepo/commits/0F1E2D"
    );
}

/// A lookup of one commit asks for that commit's runs only.
#[tokio::test]
async fn a_list_for_one_commit_asks_by_head_sha() {
    let transport = Scripted::new(vec![Reply::ok(&runs_body("completed", "success"))]);
    let (client, _) = github_client(transport.clone());
    client
        .list_pipelines(
            &repo(),
            &ListQuery::exact("main", None, 5).for_sha(FULL_SHA),
        )
        .await
        .unwrap();
    assert!(
        transport.paths()[0].contains(&format!("head_sha={FULL_SHA}")),
        "{:?}",
        transport.paths()
    );
}

/// A redirect is refused and an unlisted status is reported as it is.
#[tokio::test]
async fn a_redirect_and_an_unlisted_status_are_errors_of_their_own() {
    let transport = Scripted::new(vec![Reply::status(302), Reply::status(418)]);
    let (client, _) = github_client(transport);
    assert!(matches!(
        client.get_pipeline(&repo(), 1).await,
        Err(ClientError::Redirect { status: 302, .. })
    ));
    assert!(matches!(
        client.get_pipeline(&repo(), 1).await,
        Err(ClientError::Unexpected { status: 418, .. })
    ));
}

/// The jobs pagination stops at its cap with an error, rather than reading
/// forever or handing back the jobs read so far; a list that ends on the last
/// page is whole; and a next link naming only the origin is the API root.
#[tokio::test]
async fn jobs_pagination_stops_at_its_cap_and_follows_a_bare_origin() {
    let next =
        "<https://api.github.com/repositories/1/actions/runs/4001/jobs?page=2>; rel=\"next\"";
    let page = jobs_body(&[job_body(
        1,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )]);
    let pages = bridgewatch_core::client::github::JOB_PAGES as usize;
    let transport = Scripted::new((0..pages).map(|_| Reply::ok(&page).link(next)).collect());
    let (client, _) = github_client(transport.clone());
    let error = client.pipeline_jobs(&repo(), 4001).await.unwrap_err();
    assert!(error.to_string().contains("run 4001"), "{error}");
    assert_eq!(transport.paths().len(), pages, "no page past the cap");

    let transport = Scripted::new(
        (1..=pages)
            .map(|n| match n == pages {
                true => Reply::ok(&page),
                false => Reply::ok(&page).link(next),
            })
            .collect(),
    );
    let (client, _) = github_client(transport.clone());
    let jobs = client.pipeline_jobs(&repo(), 4001).await.unwrap();
    assert_eq!(jobs.len(), pages, "ten pages and no eleventh are the list");

    let transport = Scripted::new(vec![
        Reply::ok(&page).link("<https://api.github.com>; rel=\"next\""),
        Reply::ok(&jobs_body(&[])),
    ]);
    let (client, _) = github_client(transport.clone());
    assert_eq!(client.pipeline_jobs(&repo(), 4001).await.unwrap().len(), 1);
    assert_eq!(transport.paths()[1], "");
}

/// ⛔ A `Link` header that is there and cannot be read is an error: it used to
/// pass for the end of the list, and the job that failed can be on the page it
/// names. The jobs of a run and the runs of a commit group alike.
#[tokio::test]
async fn a_link_header_that_cannot_be_read_is_an_error_not_the_end_of_the_list() {
    let page = jobs_body(&[job_body(
        1,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )]);
    let to =
        |n: u32| format!("<https://api.github.com/repositories/1/actions/runs/4001/jobs?page={n}>");
    for (link, why) in [
        ("page 2".to_string(), "is not a list of links"),
        ("\u{fffd}".to_string(), "is not a list of links"),
        (
            to(2).replace('>', "; rel=\"next\""),
            "is not a list of links",
        ),
        (
            format!("{}; rel=\"prev\", page 3", to(1)),
            "is not a list of links",
        ),
        (to(2), "has a link that does not say what it is"),
        (
            format!("{}; title=\"example; rel=next; example\"", to(2)),
            "has a link that does not say what it is",
        ),
        (
            format!("{}; rel=\"prev, {}; rel=next", to(1), to(2)),
            "has a quote that does not end",
        ),
        (
            format!("{}; title=\"a\\\"; rel=next", to(2)),
            "has a quote that does not end",
        ),
        (
            format!("{}; rel=\"prev\"; rel=\"next\"", to(2)),
            "has a link with more than one relation",
        ),
        (
            format!("{}; rel=\"\"", to(2)),
            "has a link that does not say what it is",
        ),
        (
            format!("{}; rel=\"ne\u{fffd}t\"", to(2)),
            "has a link that does not say what it is",
        ),
        (
            format!("{}\u{fffd}>; rel=\"next\"", to(2).trim_end_matches('>')),
            "does not name one next page",
        ),
        (
            format!("{}; rel=\"next\", {}; rel=\"next\"", to(2), to(3)),
            "does not name one next page",
        ),
    ] {
        let transport = Scripted::new(vec![Reply::ok(&page).link(&link)]);
        let (client, _) = github_client(transport.clone());
        let error = client.pipeline_jobs(&repo(), 4001).await.expect_err(&link);
        assert!(matches!(error, ClientError::Incomplete { .. }), "{error:?}");
        let error = error.to_string();
        assert!(error.contains(why), "{link}: {error}");
        assert!(error.contains("/actions/runs/4001/jobs"), "{error}");
        assert_eq!(transport.paths().len(), 1);

        let transport = Scripted::new(vec![
            Reply::ok(&runs_body("completed", "success")).link(&link),
        ]);
        let (client, _) = github_client(transport);
        let query = ListQuery::exact("main", None, 5).in_commit_groups(Some(90));
        let error = client
            .list_pipelines(&repo(), &query)
            .await
            .expect_err(&link);
        assert!(error.to_string().contains(why), "{link}: {error}");
    }
}

/// The next page is found wherever the header names it: after another link,
/// which is also how a second `Link` header arrives, among several relations,
/// in any case, without quotes, and past a comma inside a link or whatever a
/// quoted parameter holds.
#[tokio::test]
async fn the_next_page_is_found_wherever_the_link_header_names_it() {
    let page = jobs_body(&[job_body(
        1,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    )]);
    let to =
        |n: u32| format!("<https://api.github.com/repositories/1/actions/runs/4001/jobs?page={n}>");
    let first = |rest: &str| format!("{}; rel=\"first\", {rest}", to(1));
    for (link, more) in [
        (first(&format!("{}; rel=\"next\"", to(2))), true),
        (first(&format!("{}; title=\"a, b\"; REL=Next", to(2))), true),
        (
            first(&format!(
                "{}; title=\"example; rel=prev; example\"; rel=\"next\"",
                to(2)
            )),
            true,
        ),
        (
            first(&format!(
                "{}; title=\"a\\\"; rel=prev, b\"; rel=\"next\"",
                to(2)
            )),
            true,
        ),
        (first(&format!("{}; rel=\"next last\"", to(2))), true),
        (
            first(&format!("{0}; rel=next, {0}; rel=\"next\"", to(2))),
            true,
        ),
        (
            first(
                "<https://api.github.com/repositories/1/actions/runs/4001/jobs?a=1,2&page=2>; rel=\"next\",",
            ),
            true,
        ),
        (first(&format!("{}; rel=\"last\"", to(1))), false),
    ] {
        let mut replies = vec![Reply::ok(&page).link(&link)];
        replies.extend(more.then(|| Reply::ok(&page)));
        let transport = Scripted::new(replies);
        let (client, _) = github_client(transport.clone());
        let jobs = client.pipeline_jobs(&repo(), 4001).await.expect(&link);
        assert_eq!(jobs.len(), if more { 2 } else { 1 }, "{link}");
        let last = transport.paths().pop().unwrap();
        assert_eq!(last.ends_with("page=2"), more, "{link}: {last}");
    }
}

/// ⛔ The jobs of a page are counted before one of them is built, and so are
/// the runs. These are no jobs and no runs at all, so decoding the page first
/// says that instead.
#[tokio::test]
async fn a_page_with_too_many_entries_is_refused_before_it_is_decoded() {
    let zeros = vec!["0"; MAX_LIST_ITEMS + 1].join(",");
    let answer = |list: &str| {
        Scripted::new(vec![Reply::ok(&format!(
            r#"{{"total_count":1,"{list}":[{zeros}]}}"#
        ))])
    };
    let (client, _) = github_client(answer("jobs"));
    let error = client.pipeline_jobs(&repo(), 4001).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the list /repos/acme-corp/monorepo/actions/runs/4001/jobs has more than 10000 entries"
    );

    let (client, _) = github_client(answer("workflow_runs"));
    let error = client
        .list_pipelines(&repo(), &ListQuery::exact("main", None, 5))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the list /repos/acme-corp/monorepo/actions/runs has more than 10000 entries"
    );
}

/// An answer that is no object, or has something else where its list belongs, says what
/// was expected.
#[tokio::test]
async fn a_page_that_holds_no_list_is_a_decode_error() {
    for (body, expected) in [
        (
            "[]",
            "invalid type: sequence, expected an answer with a list named jobs",
        ),
        (
            r#"{"total_count":0,"jobs":null}"#,
            "invalid type: null, expected a list",
        ),
    ] {
        let (client, _) = github_client(Scripted::new(vec![Reply::ok(body)]));
        let jobs = client.pipeline_jobs(&repo(), 4001).await;
        let said = jobs.unwrap_err().to_string();
        assert!(said.contains("/actions/runs/4001/jobs"), "{said}");
        assert!(said.contains(expected), "{said}");
    }
}

/// A page with more jobs than a list may have is an error, whatever its place.
#[tokio::test]
async fn a_run_with_more_jobs_than_a_list_may_have_is_an_error() {
    let job = job_body(
        1,
        "build",
        "success",
        "2026-09-18T09:00:30Z",
        "2026-09-18T09:01:00Z",
    );
    let transport = Scripted::new(vec![Reply::ok(&jobs_body(&vec![job; MAX_LIST_ITEMS + 1]))]);
    let (client, _) = github_client(transport);
    let error = client.pipeline_jobs(&repo(), 4001).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the list /repos/acme-corp/monorepo/actions/runs/4001/jobs has more than 10000 entries"
    );
}

/// A job that did not fail, or a project that is not `owner/repo`, costs no
/// request; and the memo of answers is bounded.
#[tokio::test]
async fn annotations_cost_nothing_when_there_is_nothing_to_ask_and_the_memo_is_bounded() {
    let memo = bridgewatch_core::client::github::ANNOTATION_MEMO;
    let failed: Vec<String> = (1..=memo as u64 + 1)
        .map(|id| {
            job_body(
                id,
                "test",
                "failure",
                "2026-09-18T09:00:30Z",
                "2026-09-18T09:01:00Z",
            )
        })
        .collect();
    let mut replies = vec![
        Reply::ok(&jobs_body(&failed)),
        Reply::ok(&jobs_body(&[job_body(
            9,
            "lint",
            "success",
            "2026-09-18T09:00:30Z",
            "2026-09-18T09:01:00Z",
        )])),
    ];
    replies.extend((0..=memo).map(|_| Reply::ok("[]")));
    let transport = Scripted::new(replies);
    let (client, _) = github_client(transport.clone());
    let failed = client.pipeline_jobs(&repo(), 4001).await.unwrap();
    let passed = client.pipeline_jobs(&repo(), 4002).await.unwrap();

    let known_none = |a: bridgewatch_core::client::AnnotationAnswer| {
        matches!(a, bridgewatch_core::client::AnnotationAnswer::Known(None))
    };
    assert!(known_none(
        client.failure_annotation(&repo(), &passed[0]).await
    ));
    assert!(known_none(
        client
            .failure_annotation(&ProjectRef::Id(1), &failed[0])
            .await
    ));
    assert_eq!(transport.paths().len(), 2, "neither asked anything");
    for job in &failed {
        assert!(known_none(client.failure_annotation(&repo(), job).await));
    }
    assert_eq!(transport.paths().len(), 2 + failed.len());
}
