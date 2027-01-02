// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The GitHub Actions endpoints bridgewatch uses, and nothing else.
//!
//! # How a workflow run becomes a pipeline
//!
//! GitHub has no object above a workflow run, so in this build **one run is one
//! [`Pipeline`]** and a watch names the workflow it wants:
//!
//! | model | from |
//! | --- | --- |
//! | `Pipeline.id` | run `id` |
//! | `Pipeline.iid` | run `run_number`, the `#42` the UI shows |
//! | `Pipeline.sha` / `ref_name` / `source` | `head_sha` / `head_branch` / `event` |
//! | `Pipeline.status` | [`Status::from_github`] over `status` + `conclusion` |
//! | `Pipeline.web_url` | `html_url` |
//! | `Pipeline.created_at` / `updated_at` / `started_at` | `created_at` / `updated_at` / `run_started_at` |
//! | `Job.*` | the run's `/jobs`, `filter=latest` |
//! | `Job.stage` | the caller of a `caller / callee` job name, else none |
//! | `Job.allow_failure` | always `false`: the API has no such field |
//! | `Job.steps` | the job's `steps`; GitLab jobs have none |
//! | `Bridge` | **none.** A run has no trigger jobs |
//!
//! ⛔ [`CiClient::pipeline_bridges`] therefore answers with an empty list and
//! issues no request, which is a real answer rather than a gap: a run's jobs are
//! all in one list, reusable workflows included.
//!
//! # The commit group
//!
//! A watch with `group = "commit"` asks for the other shape: every run one
//! commit and event started, folded into ONE synthetic pipeline whose bridges
//! are those runs. The folding, its key and its window live in [`group`]. The
//! list request is the same one; the group's own jobs are empty and cost
//! nothing, its bridges come from what the list returned, and a run's jobs are
//! fetched through [`CiClient::child_jobs`] only when `dive` selects it. A
//! watch's `expect` adds to both from the same list, still without a request:
//! a pending job per expected workflow not yet seen, then a dead bridge once
//! the group has settled past its window without it. Which
//! shape a row is cannot be read off its id (a group's id is its newest run's),
//! so the poller asks through [`CiClient::listed_detail`], which carries the
//! query that listed it.
//!
//! # What this module has to be careful about
//!
//! ⛔ **Pagination is a `Link` header, and its URLs are rewritten** to
//! `/repositories/<id>/...`, so a next page is FOLLOWED verbatim and never
//! rebuilt. The relations also change order between pages, so it is parsed by
//! `rel=` and never by position. A `Link` pointing at another host is refused
//! outright: following it would send the credential there.
//!
//! ⛔ **A 403 is not necessarily an auth failure.** An exhausted primary rate
//! limit arrives as a 403 (or a 429) carrying `x-ratelimit-remaining: 0`, and a
//! secondary limit as a 403 carrying `retry-after`, or carrying only a message
//! that says so. Classifying any of them as [`ClientError::Auth`] tells the
//! user to fix a token that works and backs off from the live interval rather
//! than waiting the limit out, which is why [`status_error`] here is not the
//! GitLab one.
//!
//! Every response is decoded into [`super::wire::github`] and converted into
//! [`crate::model`] before it leaves this module.

mod group;

/// `scheme://host` of GitHub's WEB UI for an account's `base_url`: one leading
/// `api.` comes off, and a GitHub Enterprise Server host is kept as it is.
///
/// The one rule for it, shared by the commit group's checks URL, the tray's
/// "Open pipelines page" and the shell's link check. A delegate rather than a
/// re-export so the rule stays where the commit group keeps it.
pub fn web_origin(base_url: &str) -> String {
    group::web_origin(base_url)
}

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use serde::de::DeserializeOwned;

use super::http::{Conn, HttpRequest, HttpResponse, ListSize, RequestRing, Transport};
use super::log::{self as joblog, JobActionOutcome, LogTail, LogView};
use super::reach::Reach;
use super::wire::github as wire;
use super::{AnnotationAnswer, CiClient, ClientError, ListQuery};
use crate::config::{Account, ProjectRef, Provider};
use crate::model::{Annotation, Bridge, Job, Pipeline, Project, TokenInfo, User};
use crate::status::Status;
use crate::token::Secret;

/// The REST API version this client pins.
///
/// GitHub versions its REST API by date and requires the header on every
/// request; a version is supported for at least 24 months after a newer one
/// ships, so pinning is the safe form and omitting it means "whatever is
/// current", which can change a response shape under a running tray.
/// `2022-11-28` is what `gh` itself sends today and what the responses this
/// client's decoders were written against were fetched with.
pub const API_VERSION: &str = "2022-11-28";

/// The media type GitHub wants for its JSON API.
pub const ACCEPT: &str = "application/vnd.github+json";

/// How many pages of 100 jobs one run may spend.
///
/// A `Link` chain is a sequence of URLs the SERVER chooses, so the loop that
/// follows it needs a bound of its own: without one a server that pointed page
/// 2 back at page 1 would be an infinite request loop, which is the GitHub
/// analogue of the "instance echoes the current page back" case GitLab's pager
/// already guards. A thousand jobs is far past anything a tray can draw; the
/// largest run either research lane measured was 108.
pub const JOB_PAGES: u32 = 10;

/// What the runs are called in a page of them.
const RUNS: Option<&str> = Some("workflow_runs");

/// What the jobs are called in a page of them.
const JOBS: Option<&str> = Some("jobs");

/// How many pages of runs one list of commit groups may spend.
///
/// One is enough unless every group on it may go on past its end: a push that
/// starts more workflow runs than the page holds. Only then is the next page
/// asked for, and after this many the list is an error.
pub const GROUP_PAGES: u32 = 5;

/// How many jobs' annotations one client remembers. A failed pipeline's first
/// blocking failure is the only job ever asked about, so this is that many
/// failed runs; past it the memo starts again, which costs one request per
/// failed run still on screen.
pub const ANNOTATION_MEMO: usize = 256;

/// The annotations already asked for, by job id, with the `completed_at` they
/// were asked for at.
///
/// ⛔ This is what makes polling cost nothing extra. A settled run is served
/// from the poller's own cache and is not asked again; a run that is still
/// going is fetched again every tick, and its failed job's annotations cannot
/// change once that job has completed. Keyed on the finish time as well as the id, so
/// a job GitHub re-runs under the same id is asked about again once it has
/// finished again. An answer that was an error is remembered as "nothing" too
/// (a fine-grained token without the Checks permission gets a 403 on every
/// one), except for the errors that say "later": a rate limit, a 5xx, a
/// dropped connection, which come back as [`AnnotationAnswer::Later`].
type AnnotationMemo = std::collections::HashMap<u64, (Option<String>, Option<Annotation>)>;

/// A client for one GitHub account.
///
/// Cloning is cheap: the transport, the ring and the token are shared.
///
/// ⛔ `Debug` is hand-written only because `clock` has none; the credential's
/// redaction is `http::Conn`'s, which this prints.
#[derive(Clone)]
pub struct GitHubClient {
    conn: Conn,
    /// The commit groups the last grouped list presented. See [`group::Memo`].
    groups: Arc<Mutex<group::Memo>>,
    /// What `expect` measures a group's window against. The wall clock, except
    /// in a test that has to step over a window without sleeping through it.
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    /// The account's `actions`: whether a re-run may be SENT.
    actions: bool,
    /// The annotations already fetched. See [`AnnotationMemo`].
    annotations: Arc<Mutex<AnnotationMemo>>,
}

impl std::fmt::Debug for GitHubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubClient")
            .field("conn", &self.conn)
            .field("actions", &self.actions)
            .finish_non_exhaustive()
    }
}

impl GitHubClient {
    /// Build a client from an account definition and an already-resolved token.
    pub fn new(
        account: &Account,
        token: &Secret,
        transport: Arc<dyn Transport>,
        ring: RequestRing,
    ) -> Self {
        Self {
            conn: Conn::new(account, token, transport, ring),
            groups: Arc::new(Mutex::new(group::Memo::default())),
            clock: Arc::new(Timestamp::now),
            actions: account.actions,
            annotations: Arc::default(),
        }
    }

    /// The same client, reading the time from `clock` rather than the wall.
    ///
    /// Only `expect` reads it: whether a commit group's window has passed is
    /// the one thing this client decides by the time rather than by a response,
    /// and a test that proves the passing has to be able to move it.
    pub fn with_clock(mut self, clock: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// The request ring this client records into.
    pub fn ring(&self) -> &RequestRing {
        self.conn.ring()
    }

    /// `GET /repos/{owner}/{repo}/actions/runs`, or that workflow's own runs
    /// when the watch named one.
    ///
    /// `branch` and `event` filter server-side **together**, which GitLab's
    /// `source` cannot do. ⚠️ [`ListQuery::order_by`] is ignored: GitHub always
    /// returns newest first and offers no ordering parameter, which is the
    /// ordering both of `order_by`'s values were asking for anyway.
    ///
    /// With [`ListQuery::commit_group`] set the rows are commit groups rather
    /// than runs, folded from this same page (see [`group`] and
    /// [`GROUP_PAGES`]), and the groups are remembered so the row's bridges
    /// cost no second request.
    pub async fn list_pipelines(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
    ) -> Result<Vec<Pipeline>, ClientError> {
        let repo = repo_segment(project)?;
        let path = list_path(&repo, query);
        let Some(window) = query.commit_group else {
            // The newest page is all that is asked for, so nothing reads what
            // comes after it.
            let page = self.newest_runs(&path).await?;
            return Ok(page.into_iter().map(Into::into).collect());
        };
        let groups = self.whole_groups(&repo, &path, query, window).await?;
        self.memo().replace(&path, window, &query.expect, &groups);
        Ok(groups.into_iter().map(|g| g.pipeline).collect())
    }

    /// The commit groups of the runs `path` lists, none of them missing a run.
    ///
    /// Whether there is more after a page is what its `Link` header says, not
    /// how many runs are on it: a page that is full to the last run can be the
    /// last one.
    ///
    /// ⛔ When every group on the page may go on past its end, the next page is
    /// read as well, and after [`GROUP_PAGES`] the list is an error. Such
    /// groups used to be shown as they were, and the run that was missing
    /// could be the one that failed.
    async fn whole_groups(
        &self,
        repo: &str,
        path: &str,
        query: &ListQuery,
        window: u64,
    ) -> Result<Vec<group::Group>, ClientError> {
        let mut runs: Vec<wire::WorkflowRun> = Vec::new();
        // A run that starts between two pages moves the last one of the first
        // onto the second.
        let mut seen: HashSet<u64> = HashSet::new();
        let mut from = path.to_string();
        let mut size = ListSize::of(path);
        for _ in 0..GROUP_PAGES {
            let (page, link) = self
                .get_page::<wire::RunsResponse>(&from, RUNS, &mut size)
                .await?;
            runs.extend(page.workflow_runs.into_iter().filter(|r| seen.insert(r.id)));
            let next = next_page(&from, link.as_deref())?;
            let workflow_url = |file: &str| self.workflow_url(repo, file);
            let expect = group::Expect::new(&query.expect, (self.clock)(), &workflow_url);
            let groups = group::fold(
                runs.clone(),
                window,
                &|sha| self.commit_url(repo, sha),
                next.is_some(),
                &expect,
            );
            match next {
                Some(next) if groups.is_empty() => from = self.local_path(&next)?,
                _ => return Ok(groups),
            }
        }
        Err(ClientError::Incomplete {
            message: format!(
                "the newest {} workflow runs do not hold one whole commit",
                runs.len()
            ),
        })
    }

    /// The workflow files the newest `commits` commits ran, newest first, from
    /// one page of runs. A run's `path` is `.github/workflows/ci.yml`; the file
    /// name is what `expect` matches. A run with no path (none seen) is left out.
    pub async fn recent_workflow_files(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
        commits: usize,
    ) -> Result<Vec<Vec<String>>, ClientError> {
        let repo = repo_segment(project)?;
        let runs = self.newest_runs(&list_path(&repo, query)).await?;
        // A full page may stop in the middle of its oldest commit's runs.
        let page_full = runs.len() >= query.per_page.clamp(1, 100) as usize;
        let last_sha = runs.last().map(|r| r.head_sha.clone());
        let mut by_commit: Vec<(String, Vec<String>)> = Vec::new();
        for run in runs {
            // ⛔ Through `workflow_file`, the one reading of a run's path that
            // `expect` matching uses too: a path can carry a ref suffix
            // (`.github/workflows/ci.yml@refs/pull/12/merge`), and splitting it
            // on `/` alone suggested `merge` (Seer, #84).
            let Some(file) = run
                .path
                .as_deref()
                .map(crate::config::workflow_file)
                .filter(|f| !f.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let full = by_commit.len() >= commits;
            match by_commit.iter_mut().find(|(sha, _)| *sha == run.head_sha) {
                Some((_, files)) => {
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
                None if !full => by_commit.push((run.head_sha, vec![file])),
                None => {}
            }
        }
        // ⛔ The page_full rule `group::fold` applies: on a full page the
        // commit the page ends in may have more runs past it, so its list is
        // not known to be whole and it is dropped (Seer, #84). Kept only when
        // it is the one commit there is, where a partial list is still all the
        // page can say.
        if page_full
            && by_commit.len() > 1
            && let Some(last) = last_sha
        {
            by_commit.retain(|(sha, _)| *sha != last);
        }
        Ok(by_commit.into_iter().map(|(_, files)| files).collect())
    }

    /// `GET /repos/{owner}/{repo}/actions/runs/{id}`.
    pub async fn get_pipeline(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Pipeline, ClientError> {
        let path = format!("/repos/{}/actions/runs/{id}", repo_segment(project)?);
        let (run, _) = self.get_json::<wire::WorkflowRun>(&path).await?;
        Ok(run.into())
    }

    /// `GET /repos/{owner}/{repo}/commits/{sha}`: a commit's full sha from
    /// any unambiguous prefix. A 404, or the 422 GitHub answers for a prefix
    /// it cannot resolve, is `None`.
    pub async fn commit_sha(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        #[derive(serde::Deserialize)]
        struct Commit {
            sha: String,
        }
        let path = format!(
            "/repos/{}/commits/{}",
            repo_segment(project)?,
            urlencoding::encode(sha)
        );
        match self.get_json::<Commit>(&path).await {
            Ok((commit, _)) => Ok(Some(commit.sha.to_ascii_lowercase())),
            Err(ClientError::NotFound { .. } | ClientError::Unexpected { status: 422, .. }) => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// `GET /repos/{owner}/{repo}/actions/runs/{id}/jobs`, all pages.
    ///
    /// `filter=latest` is pinned rather than relied on as a default: a re-run
    /// bumps `run_attempt` on the SAME run id, and the alternative value
    /// (`all`) would list every superseded attempt's jobs as though they were
    /// still current.
    ///
    /// ⛔ A list that has not ended after [`JOB_PAGES`] is an error, as on
    /// GitLab: the jobs read so far can all have passed while one further on
    /// failed.
    pub async fn pipeline_jobs(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Vec<Job>, ClientError> {
        let path = format!(
            "/repos/{}/actions/runs/{id}/jobs?filter=latest&per_page=100",
            repo_segment(project)?
        );
        let (pages, more) = self
            .get_paginated::<wire::JobsResponse>(&path, JOB_PAGES, JOBS)
            .await?;
        if more {
            return Err(ClientError::Incomplete {
                message: format!("run {id} has more than {JOB_PAGES} pages of 100 jobs"),
            });
        }
        Ok(pages
            .into_iter()
            .flat_map(|p| p.jobs)
            .map(Into::into)
            .collect())
    }

    /// `GET /repos/{repo}/check-runs/{id}/annotations`: the first failure
    /// annotation of one failed job, whose id IS its check run's id. See
    /// [`CiClient::failure_annotation`].
    ///
    /// ⚠️ The POLLER picks the job, one per pipeline: its first blocking
    /// failure under the watch's `[watches.jobs]` rules. A run with twelve
    /// failed shards costs one request, not twelve, and a job the rules ignore
    /// or call a warning is never the one asked about.
    ///
    /// Asked once per (job id, `completed_at`); see [`AnnotationMemo`]. Never
    /// an error: an annotation is a nicety on top of a job list that is already
    /// right, and a token that may read Actions but not Checks still gets every
    /// verdict.
    pub async fn failure_annotation(&self, project: &ProjectRef, job: &Job) -> AnnotationAnswer {
        if job.status != Status::Failed {
            return AnnotationAnswer::Known(None);
        }
        let at = job.finished_at.clone();
        if let Some((seen_at, cached)) = self.annotation_memo().get(&job.id)
            && *seen_at == at
        {
            return AnnotationAnswer::Known(cached.clone());
        }
        let Ok(repo) = repo_segment(project) else {
            return AnnotationAnswer::Known(None);
        };
        let path = format!(
            "/repos/{repo}/check-runs/{}/annotations?per_page=50",
            job.id
        );
        let found = match self.get_json::<Vec<wire::Annotation>>(&path).await {
            Ok((list, _)) => first_failure(list),
            Err(
                e @ (ClientError::RateLimited { .. }
                | ClientError::Server { .. }
                | ClientError::Transport(_)),
            ) => {
                // None of these is an answer: the poller asks again next tick.
                tracing::debug!(job = job.id, error = %e, "annotations not fetched; will ask again");
                return AnnotationAnswer::Later;
            }
            Err(e) => {
                tracing::debug!(job = job.id, error = %e, "annotations not readable; not asked again");
                None
            }
        };
        let mut memo = self.annotation_memo();
        if memo.len() >= ANNOTATION_MEMO {
            memo.clear();
        }
        memo.insert(job.id, (at, found.clone()));
        AnnotationAnswer::Known(found)
    }

    /// The annotation memo, whatever a panicking holder left in it: it is a
    /// cache, and the worst a half-written entry does is cost a request.
    fn annotation_memo(&self) -> std::sync::MutexGuard<'_, AnnotationMemo> {
        self.annotations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `GET /user`: who the token authenticates as.
    pub async fn current_user(&self) -> Result<User, ClientError> {
        let (user, _) = self.get_json::<wire::User>("/user").await?;
        Ok(user.into())
    }

    /// What can be said about the token itself, which on GitHub is not much.
    ///
    /// ⛔ There is no introspection endpoint: nothing answers "what is this
    /// token". What exists is a response header, `X-OAuth-Scopes`, which a
    /// **classic** personal access token gets on every response and a
    /// fine-grained token or App installation token never gets at all. So the
    /// scopes are read from `GET /user`'s own response, and the absence of the
    /// header is reported as "could not be established", the same answer a
    /// GitLab instance too old for `/personal_access_tokens/self` gives, and the
    /// one the wizard already turns into `TokenKind::Unknown`.
    ///
    /// ⚠️ Nothing here is invented. There is no token id (the user's own id
    /// stands in, so the field can be filled at all), no token name, no
    /// `active` flag, and no expiry here: the expiry header GitHub sends is
    /// read on every response by token health instead ([`crate::health`]).
    pub async fn token_self(&self) -> Result<TokenInfo, ClientError> {
        let (user, meta) = self.get_json::<wire::User>("/user").await?;
        let Some(raw) = meta.oauth_scopes else {
            return Err(ClientError::NotFound {
                path: "the token's scopes (GitHub has no token-introspection endpoint, and \
                       this credential sent no X-OAuth-Scopes header, which is what a \
                       fine-grained token does)"
                    .to_string(),
            });
        };
        Ok(TokenInfo {
            id: user.id,
            name: None,
            scopes: raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            expires_at: None,
            active: None,
        })
    }

    /// `GET /user/repos`, most recently pushed first, for at most `max_pages`
    /// pages of 100.
    ///
    /// ⚠️ `search` filters **the pages that were fetched**, not the account.
    /// GitHub's repository search is a different endpoint with its own much
    /// smaller rate-limit budget and a query grammar of its own, and it cannot
    /// be asked for "mine" without first knowing the login; filtering what is
    /// already in hand keeps the picker to one budget and one request shape.
    /// The consequence is worth saying out loud: a repository outside the newest
    /// `max_pages × 100` is typed in rather than picked, which is exactly what
    /// the truncated flag is for.
    pub async fn list_projects(
        &self,
        search: Option<&str>,
        max_pages: u32,
    ) -> Result<(Vec<Project>, bool), ClientError> {
        let path = "/user/repos?sort=pushed&direction=desc&per_page=100&page=1";
        let (pages, truncated) = self
            .get_paginated::<Vec<wire::Repository>>(path, max_pages.max(1), None)
            .await?;
        let needle = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let projects = pages
            .into_iter()
            .flatten()
            .map(Project::from)
            .filter(|p| match &needle {
                Some(n) => p.path_with_namespace.to_lowercase().contains(n),
                None => true,
            })
            .collect();
        Ok((projects, truncated))
    }

    /// `GET /repos/{owner}/{repo}`.
    pub async fn project(&self, project: &ProjectRef) -> Result<Project, ClientError> {
        let path = format!("/repos/{}", repo_segment(project)?);
        let (repo, _) = self.get_json::<wire::Repository>(&path).await?;
        Ok(repo.into())
    }

    /// `GET /repos/{owner}/{repo}/actions/jobs/{id}/logs`: the end of one
    /// job's log.
    ///
    /// GitHub answers with a `302` to a signed blob URL, which is followed
    /// ONCE, by hand, without the token (see [`super::log`]). An instance that
    /// answers `200` with the log itself is read the same way, tail only.
    ///
    /// As much of its end read and as many lines kept as `view` asks, with
    /// its sections and, when asked, its styles.
    pub async fn job_log(
        &self,
        project: &ProjectRef,
        job_id: u64,
        view: &LogView,
    ) -> Result<LogTail, ClientError> {
        let max_bytes = view.max_bytes.max(1);
        let path = format!(
            "/repos/{}/actions/jobs/{job_id}/logs",
            repo_segment(project)?
        );
        let mut request = self.request("GET", &path);
        request.tail_bytes = Some(max_bytes);
        let first = self
            .conn
            .send(request, |r| match r.status {
                s if joblog::is_redirect(s) => None,
                s => status_error(s, &path, r),
            })
            .await?;
        let response = if joblog::is_redirect(first.status) {
            // No `Range`: the blob store was measured ignoring a suffix range,
            // and the transport keeps only the tail either way.
            let next = joblog::follow(
                first.location.as_deref(),
                max_bytes,
                false,
                &path,
                Reach::of_log(self.conn.base_url()),
            )?;
            let next_path = next.path.clone();
            self.conn
                .send(next, |r| joblog::blob_error(r.status, &next_path))
                .await?
        } else {
            first
        };
        Ok(LogTail::from_view(
            &response.body,
            Provider::Github,
            response.truncated,
            view,
        ))
    }

    /// `POST /repos/{owner}/{repo}/actions/jobs/{id}/rerun`. A WRITE; see
    /// [`CiClient::retry_job`]. GitHub re-runs the job under the same id, as a
    /// new attempt of its run, and answers `201` with no body.
    pub async fn retry_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        self.post(project, &format!("jobs/{job_id}/rerun")).await?;
        Ok(JobActionOutcome::default())
    }

    /// Cancel the workflow run job `job_id` belongs to, since GitHub cancels
    /// runs and not jobs: `GET /repos/{owner}/{repo}/actions/jobs/{id}` for its
    /// `run_id` and attempt, the run for the attempt it is on now (an older
    /// one's job is refused), then [`Self::cancel_pipeline`]. A WRITE; see
    /// [`CiClient::cancel_job`]. Refused before the read, too, when the
    /// account has no `actions = true`.
    pub async fn cancel_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        if !self.actions {
            return Err(ClientError::ActionsDisabled);
        }
        #[derive(serde::Deserialize)]
        struct Job {
            run_id: u64,
            run_attempt: Option<u64>,
        }
        #[derive(serde::Deserialize)]
        struct Run {
            run_attempt: u64,
        }
        let repo = repo_segment(project)?;
        let path = format!("/repos/{repo}/actions/jobs/{job_id}");
        let (job, _) = self.get_json::<Job>(&path).await?;
        // ⛔ A job belongs to one attempt, and a cancel stops the attempt running
        // now: from an old attempt's job it would stop work nobody asked about.
        if let Some(of) = job.run_attempt {
            let path = format!("/repos/{repo}/actions/runs/{}", job.run_id);
            let now = self.get_json::<Run>(&path).await?.0.run_attempt;
            if of < now {
                return Err(ClientError::Unsupported {
                    message: format!(
                        "job {job_id} is from attempt {of} of its workflow run, which is now on \
                         attempt {now}. Nothing was sent."
                    ),
                });
            }
        }
        self.cancel_pipeline(project, job.run_id).await?;
        Ok(JobActionOutcome::default())
    }

    /// `POST /repos/{owner}/{repo}/actions/runs/{id}/cancel`, answered `202`.
    /// A WRITE; see [`CiClient::cancel_pipeline`].
    pub async fn cancel_pipeline(
        &self,
        project: &ProjectRef,
        run_id: u64,
    ) -> Result<(), ClientError> {
        self.post(project, &format!("runs/{run_id}/cancel")).await
    }

    /// `POST /repos/{owner}/{repo}/actions/runs/{id}/rerun-failed-jobs`,
    /// answered `201`: the run's failed jobs, and the jobs that need them, run
    /// again as a new attempt. A WRITE; see [`CiClient::retry_pipeline`].
    pub async fn retry_pipeline(
        &self,
        project: &ProjectRef,
        run_id: u64,
    ) -> Result<(), ClientError> {
        self.post(project, &format!("runs/{run_id}/rerun-failed-jobs"))
            .await
    }

    /// One write below `/repos/{owner}/{repo}/actions/`. Its answer has no
    /// body worth reading.
    async fn post(&self, project: &ProjectRef, rest: &str) -> Result<(), ClientError> {
        // ⛔ Before anything is built, let alone sent.
        if !self.actions {
            return Err(ClientError::ActionsDisabled);
        }
        let path = format!("/repos/{}/actions/{rest}", repo_segment(project)?);
        let request = self.request("POST", &path);
        self.conn
            .send(request, |r| write_status_error(r, &path))
            .await?;
        Ok(())
    }

    /// A request to this account's API, credential and GitHub's two pinned
    /// headers included. Every request this client sends to the API starts
    /// here.
    fn request(&self, method: &'static str, path: &str) -> HttpRequest {
        let mut request = self.conn.request(method, path);
        request
            .headers
            .push(("Accept".to_string(), ACCEPT.to_string()));
        request
            .headers
            .push(("X-GitHub-Api-Version".to_string(), API_VERSION.to_string()));
        request
    }

    /// The jobs and bridges of a commit-group row: one bridge per run in the
    /// group, plus what its `expect` adds (see [`group`]).
    ///
    /// Answered from what the list that produced the row returned, which is the
    /// normal case and costs nothing. A row this client did not just list (the
    /// memo is a cache of a response, not a source of truth) is answered by
    /// asking for that commit's runs by `head_sha` and folding them the same
    /// way, one request, rather than by guessing.
    async fn group_detail(
        &self,
        project: &ProjectRef,
        row: &Pipeline,
        query: &ListQuery,
        window: u64,
    ) -> Result<(Vec<Job>, Vec<Bridge>), ClientError> {
        let repo = repo_segment(project)?;
        let listed = list_path(&repo, query);
        if let Some(detail) = self.memo().detail(&listed, window, &query.expect, row.id) {
            return Ok(detail);
        }

        let mut parts: Vec<String> = Vec::new();
        if !row.ref_name.is_empty() {
            parts.push(format!("branch={}", urlencoding::encode(&row.ref_name)));
        }
        if let Some(event) = &row.source {
            parts.push(format!("event={}", urlencoding::encode(event)));
        }
        parts.push(format!("head_sha={}", urlencoding::encode(&row.sha)));
        // Held to the same actor as the list that made the row, or a `mine`
        // group would gain other people's runs as bridges (cubic, #66).
        if let Some(user) = &query.user {
            parts.push(format!("actor={}", urlencoding::encode(user)));
        }
        parts.push("exclude_pull_requests=true".to_string());
        parts.push("per_page=100".to_string());
        parts.push("page=1".to_string());
        let path = runs_path(&repo, query.workflow.as_deref(), &parts);
        let groups = self.whole_groups(&repo, &path, query, window).await?;
        // The group that IS this row, else the one holding its run: a run that
        // joined since the row was listed moves the group's id to its own.
        let found = groups.iter().find(|g| g.pipeline.id == row.id).or_else(|| {
            groups
                .iter()
                .find(|g| g.bridges.iter().any(|b| b.id == row.id))
        });
        let Some(found) = found else {
            return Err(ClientError::NotFound {
                path: format!("{path} (no commit group holds run {})", row.id),
            });
        };
        // Filed under the row's own id and its own list, so the children the
        // poller asks for next are recognised as runs this client handed out.
        let mut memo = self.memo();
        let mut filed = found.clone();
        filed.pipeline.id = row.id;
        memo.insert(&listed, window, &query.expect, &filed);
        Ok((found.jobs.clone(), found.bridges.clone()))
    }

    /// GitHub's page for one workflow file, which lists its runs. The link an
    /// expected workflow with no run in a group carries.
    fn workflow_url(&self, repo: &str, file: &str) -> String {
        format!(
            "{}/{repo}/actions/workflows/{}",
            group::web_origin(self.conn.base_url()),
            urlencoding::encode(file)
        )
    }

    /// GitHub's page for one commit's checks.
    fn commit_url(&self, repo: &str, sha: &str) -> String {
        format!(
            "{}/{repo}/commit/{}/checks",
            group::web_origin(self.conn.base_url()),
            urlencoding::encode(sha)
        )
    }

    /// The group memo, whatever a panicking holder left in it: it is a cache,
    /// and the worst a half-written slot does is cost a re-list.
    fn memo(&self) -> std::sync::MutexGuard<'_, group::Memo> {
        self.groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The runs of one page of a runs listing.
    async fn newest_runs(&self, path: &str) -> Result<Vec<wire::WorkflowRun>, ClientError> {
        self.get_page::<wire::RunsResponse>(path, RUNS, &mut ListSize::of(path))
            .await
            .map(|(page, _)| page.workflow_runs)
    }

    /// Follow `Link: rel="next"` from `first`, which already carries its query,
    /// for at most `max_pages` pages. `member` is what the list is called in
    /// each answer; see [`Conn::get_page`].
    ///
    /// The flag is true when a next page existed and was not fetched, which is
    /// the same answer GitLab's capped pager gives from its next-page number.
    async fn get_paginated<T: DeserializeOwned>(
        &self,
        first: &str,
        max_pages: u32,
        member: Option<&str>,
    ) -> Result<(Vec<T>, bool), ClientError> {
        let mut out = Vec::new();
        let mut path = first.to_string();
        let mut size = ListSize::of(first);
        for _ in 0..max_pages.max(1) {
            let (value, link) = self.get_page::<T>(&path, member, &mut size).await?;
            out.push(value);
            let Some(next) = next_page(&path, link.as_deref())? else {
                return Ok((out, false));
            };
            path = self.local_path(&next)?;
        }
        Ok((out, true))
    }

    /// Turn an absolute next-page URL from a `Link` header into a path this
    /// client may request.
    ///
    /// ⛔ **The origin is checked, and a foreign one is refused rather than
    /// followed.** The URL comes from a response, and the request built from it
    /// carries the credential header: following it to whatever host a header
    /// names is the same hole as following a redirect, which
    /// [`super::http::ReqwestTransport`] refuses for exactly this reason.
    /// Refusing loudly rather than stopping quietly is deliberate too, because
    /// the failure a silent stop produces is a short job list that looks like a
    /// short run.
    ///
    /// Both sides go through [`crate::oauth::origin_of`], so a `Link` whose host
    /// differs from `base_url` only by case or by a spelled-out default port is
    /// the same origin, and a URL carrying userinfo has none and is refused.
    fn local_path(&self, url: &str) -> Result<String, ClientError> {
        let base_origin = crate::oauth::origin_of(self.conn.base_url());
        let next_origin = crate::oauth::origin_of(url);
        if next_origin.is_none() || next_origin != base_origin {
            return Err(ClientError::Unsupported {
                message: format!(
                    "the next page of results is at {:?}, which is not this account's {:?}. \
                     bridgewatch will not send the token to a host a response header named; \
                     check base_url and any proxy in front of the API",
                    next_origin.as_deref().unwrap_or("an origin it cannot use"),
                    base_origin.as_deref().unwrap_or("base_url"),
                ),
            });
        }
        let rest = after_origin(url);
        // The prefix is stripped when it is there so the request log reads like
        // every other line. GitHub rewrites the path itself (to
        // `/repositories/<id>/...`), which is left exactly as it came.
        let api_path = self.conn.api_path();
        Ok(match rest.strip_prefix(api_path) {
            Some(p) if !api_path.is_empty() => p.to_string(),
            _ => rest.to_string(),
        })
    }

    /// One `GET`, decoded, with the response metadata the caller may need.
    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<(T, ResponseMeta), ClientError> {
        let (value, response) = self
            .conn
            .get_json::<T>(self.request("GET", path), |r| {
                status_error(r.status, path, r)
            })
            .await?;
        Ok((
            value,
            ResponseMeta {
                oauth_scopes: response.oauth_scopes,
            },
        ))
    }

    /// One page of a list, which `size` counts, with its `Link` as it came.
    async fn get_page<T: DeserializeOwned>(
        &self,
        path: &str,
        member: Option<&str>,
        size: &mut ListSize,
    ) -> Result<(T, Option<String>), ClientError> {
        let (page, response) = self
            .conn
            .get_page::<T>(self.request("GET", path), member, size, |r| {
                status_error(r.status, path, r)
            })
            .await?;
        Ok((page, response.link))
    }
}

/// The annotation a first failing line is made of: the first `failure` one
/// that points into the repository, else the first `failure` one at all
/// (GitHub's own "Process completed with exit code 1." is on `.github`).
/// Warnings and notices are not why a job failed, and are never chosen.
fn first_failure(list: Vec<wire::Annotation>) -> Option<Annotation> {
    let failures: Vec<wire::Annotation> = list
        .into_iter()
        .filter(|a| a.annotation_level.as_deref() == Some("failure"))
        .filter(|a| a.message.as_deref().is_some_and(|m| !m.trim().is_empty()))
        .collect();
    let in_repo = failures.iter().position(|a| {
        a.path
            .as_deref()
            .is_some_and(|p| !p.is_empty() && p != ".github")
    });
    let chosen = match in_repo {
        Some(i) => failures.into_iter().nth(i),
        None => failures.into_iter().next(),
    };
    chosen.map(Into::into)
}

/// The path of the runs listing a query asks for.
///
/// One function because the commit group keys what it remembers on this exact
/// string: the row's bridges are looked up under the path of the list that
/// produced the row, so the two must be spelled identically.
fn list_path(repo: &str, query: &ListQuery) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(r) = &query.ref_name {
        parts.push(format!("branch={}", urlencoding::encode(r)));
    }
    if let Some(s) = &query.source {
        parts.push(format!("event={}", urlencoding::encode(s)));
    }
    if let Some(sha) = &query.sha {
        parts.push(format!("head_sha={}", urlencoding::encode(sha)));
    }
    if let Some(user) = &query.user {
        parts.push(format!("actor={}", urlencoding::encode(user)));
    }
    // Drops the `pull_requests` array, which is never read and was 45
    // entries on one sampled run.
    parts.push("exclude_pull_requests=true".to_string());
    parts.push(format!("per_page={}", query.per_page.clamp(1, 100)));
    parts.push("page=1".to_string());
    runs_path(repo, query.workflow.as_deref(), &parts)
}

/// `/repos/{repo}/actions/runs?...`, or one workflow's own runs.
fn runs_path(repo: &str, workflow: Option<&str>, parts: &[String]) -> String {
    match workflow.map(str::trim).filter(|w| !w.is_empty()) {
        Some(workflow) => format!(
            "/repos/{repo}/actions/workflows/{}/runs?{}",
            urlencoding::encode(workflow),
            parts.join("&")
        ),
        None => format!("/repos/{repo}/actions/runs?{}", parts.join("&")),
    }
}

/// What a caller may need from the response beyond its body.
struct ResponseMeta {
    oauth_scopes: Option<String>,
}

/// The path segment for `/repos/{...}`.
///
/// ⛔ GitHub addresses a repository as `owner/repo` with the slash **left
/// alone**, which is the opposite of GitLab's percent-encoded
/// `group%2Fproject`. Each segment is still encoded individually, so a name
/// with an unusual character cannot break out of its segment.
///
/// A numeric project is refused with an explanation rather than sent: there is
/// no `/repos/<id>` endpoint, and a numeric id in a GitHub watch is nearly
/// always a GitLab project id left behind by moving a watch between accounts.
/// `validate` says the same thing about the file before it ever loads; this is
/// the second line of the same defence.
fn repo_segment(project: &ProjectRef) -> Result<String, ClientError> {
    match project {
        ProjectRef::Path(_) => Ok(project.url_segment_for(Provider::Github)),
        ProjectRef::Id(id) => Err(ClientError::Unsupported {
            message: format!(
                "GitHub addresses a repository as owner/repo, and this watch names the \
                 numeric project {id}. Write project = \"owner/repo\""
            ),
        }),
    }
}

/// Where the list goes on after the page at `path`, by its `Link` header:
/// `None` when it has none or names no next page.
///
/// ⛔ A header that is there and cannot be read is an error. Taking it for the
/// end handed back the pages read so far as the whole list.
fn next_page(path: &str, link: Option<&str>) -> Result<Option<String>, ClientError> {
    let Some(link) = link else {
        return Ok(None);
    };
    next_link(link).map_err(|why| ClientError::Incomplete {
        message: format!("the Link header of {path} {why}, so the list cannot be read to its end"),
    })
}

/// The `rel="next"` URL of a `Link` header, or `None` when there is not one,
/// or what about the header cannot be read.
///
/// ⚠️ Parsed by relation and never by position: measured on two consecutive
/// pages of the same listing, page 1 answered `next, last` and page 2 answered
/// `prev, next, last, first`. Taking "the first URL" would have paged forwards
/// once and then backwards forever.
/// ⚠️ A comma is the separator BETWEEN links and is also legal inside a URL's
/// query and inside a quoted parameter, so a link ends at the first comma that
/// is in neither. The same goes for the semicolon between two parameters:
/// `title="a; rel=prev"` says nothing about the relation.
fn next_link(header: &str) -> Result<Option<String>, &'static str> {
    let mut next: Option<&str> = None;
    let mut rest = header;
    loop {
        rest = rest.trim_start_matches([',', ' ', '\t']);
        if rest.is_empty() {
            return Ok(next.map(str::to_string));
        }
        let (url, mut after) = rest
            .strip_prefix('<')
            .and_then(|link| link.split_once('>'))
            .ok_or("is not a list of links")?;
        let mut relation = None;
        loop {
            let (parameter, others) = parameter(after).ok_or("has a quote that does not end")?;
            if let Some((name, value)) = parameter.split_once('=')
                && name.trim().eq_ignore_ascii_case("rel")
                && relation.replace(value.trim().trim_matches('"')).is_some()
            {
                return Err("has a link with more than one relation");
            }
            match others.strip_prefix(';') {
                Some(more) => after = more,
                None => {
                    rest = others;
                    break;
                }
            }
        }
        // What of the header is not text arrives as this character.
        let readable = |text: &str| !text.contains(char::REPLACEMENT_CHARACTER);
        let relation = relation
            .filter(|relation| readable(relation) && !relation.trim().is_empty())
            .ok_or("has a link that does not say what it is")?;
        if !relation
            .split_ascii_whitespace()
            .any(|r| r.eq_ignore_ascii_case("next"))
        {
            continue;
        }
        let url = url.trim();
        if !readable(url) || next.is_some_and(|known| known != url) {
            return Err("does not name one next page");
        }
        next = Some(url);
    }
}

/// The first parameter of a link, and what follows it from its separator on: a
/// semicolon before the next one, or the comma before the next link. A
/// separator inside a quoted string is text, and so is a quote after a
/// backslash there. `None` when a quoted string does not end.
fn parameter(text: &str) -> Option<(&str, &str)> {
    let (mut quoted, mut escaped) = (false, false);
    let end = text.find(|c: char| {
        match c {
            _ if std::mem::take(&mut escaped) => {}
            '\\' => escaped = quoted,
            '"' => quoted = !quoted,
            _ => {}
        }
        !quoted && matches!(c, ';' | ',')
    });
    (!quoted).then(|| text.split_at(end.unwrap_or(text.len())))
}

/// What follows `scheme://authority` in a URL: its path, query and fragment.
/// Empty when there is nothing after the authority.
fn after_origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    match url[after_scheme..].find(['/', '?', '#']) {
        Some(end) => &url[after_scheme + end..],
        None => "",
    }
}

/// The provider-neutral surface, delegating to the inherent methods above.
#[async_trait::async_trait]
impl CiClient for GitHubClient {
    fn ring(&self) -> &RequestRing {
        GitHubClient::ring(self)
    }

    async fn commit_sha(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        GitHubClient::commit_sha(self, project, sha).await
    }

    async fn recent_workflow_files(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
        commits: usize,
    ) -> Result<Vec<Vec<String>>, ClientError> {
        GitHubClient::recent_workflow_files(self, project, query, commits).await
    }

    async fn list_pipelines(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
    ) -> Result<Vec<Pipeline>, ClientError> {
        GitHubClient::list_pipelines(self, project, query).await
    }

    async fn get_pipeline(&self, project: &ProjectRef, id: u64) -> Result<Pipeline, ClientError> {
        GitHubClient::get_pipeline(self, project, id).await
    }

    async fn pipeline_jobs(&self, project: &ProjectRef, id: u64) -> Result<Vec<Job>, ClientError> {
        GitHubClient::pipeline_jobs(self, project, id).await
    }

    /// Empty, and no request: a workflow run has no trigger jobs. A commit
    /// group's bridges are answered by [`CiClient::listed_detail`], which knows
    /// the row is a group; an id alone does not.
    async fn pipeline_bridges(
        &self,
        _project: &ProjectRef,
        _id: u64,
    ) -> Result<Vec<Bridge>, ClientError> {
        Ok(Vec::new())
    }

    /// One run per row: its jobs, and no bridges, which costs no request.
    /// A commit group: its runs as bridges, and no jobs of its own beyond a
    /// `pending` one per expected workflow it is still waiting for.
    ///
    /// ⛔ The group's EMPTY job list is a real answer, and the poller stores it
    /// as fetched (`DetailSource::Fetched`), so the verdict engine reads "the
    /// parent has no failing jobs" rather than "nothing is known". The group's
    /// state comes from its bridges, which always number at least one.
    async fn listed_detail(
        &self,
        project: &ProjectRef,
        row: &Pipeline,
        query: &ListQuery,
    ) -> Result<(Vec<Job>, Vec<Bridge>), ClientError> {
        match query.commit_group {
            None => {
                let jobs = GitHubClient::pipeline_jobs(self, project, row.id).await?;
                Ok((jobs, Vec::new()))
            }
            Some(window) => self.group_detail(project, row, query, window).await,
        }
    }

    /// A run's jobs, for a run a commit group handed out as a bridge; empty
    /// and no request for anything else.
    ///
    /// The membership check is what keeps a one-run-per-row watch exactly as
    /// it was (it has no bridges, so nothing asks), and it means this client
    /// only ever fetches jobs for a run it presented itself.
    async fn child_jobs(
        &self,
        child_project: &ProjectRef,
        child_id: u64,
    ) -> Result<Vec<Job>, ClientError> {
        let presented = match child_project {
            ProjectRef::Path(_) => {
                let prefix = format!("/repos/{}/", repo_segment(child_project)?);
                self.memo().presents(&prefix, child_id)
            }
            ProjectRef::Id(_) => false,
        };
        if !presented {
            return Ok(Vec::new());
        }
        GitHubClient::pipeline_jobs(self, child_project, child_id).await
    }

    async fn current_user(&self) -> Result<User, ClientError> {
        GitHubClient::current_user(self).await
    }

    async fn failure_annotation(&self, project: &ProjectRef, job: &Job) -> AnnotationAnswer {
        GitHubClient::failure_annotation(self, project, job).await
    }

    async fn token_self(&self) -> Result<TokenInfo, ClientError> {
        GitHubClient::token_self(self).await
    }

    async fn owner(&self) -> Result<String, ClientError> {
        self.conn
            .owner(|| async { self.current_user().await.map(|u| u.username) })
            .await
    }

    fn credential(&self) -> crate::health::Observed {
        self.conn.probe().get()
    }

    async fn read_token_expiry(&self) -> Result<(), ClientError> {
        self.current_user().await.map(|_| ())
    }

    async fn list_projects(
        &self,
        search: Option<&str>,
        max_pages: u32,
    ) -> Result<(Vec<Project>, bool), ClientError> {
        GitHubClient::list_projects(self, search, max_pages).await
    }

    async fn project(&self, project: &ProjectRef) -> Result<Project, ClientError> {
        GitHubClient::project(self, project).await
    }

    async fn job_log(
        &self,
        project: &ProjectRef,
        job_id: u64,
        view: &LogView,
    ) -> Result<LogTail, ClientError> {
        GitHubClient::job_log(self, project, job_id, view).await
    }

    async fn retry_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        GitHubClient::retry_job(self, project, job_id).await
    }

    /// Refused without a request: a GitHub Actions job has no manual state to
    /// start from. The nearest thing, a `workflow_dispatch`, starts a whole
    /// workflow with inputs, which is not what "play" means.
    async fn play_job(
        &self,
        _project: &ProjectRef,
        _job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        Err(ClientError::Unsupported {
            message: "GitHub Actions has no manual jobs to start; play is a GitLab action"
                .to_string(),
        })
    }

    async fn cancel_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        GitHubClient::cancel_job(self, project, job_id).await
    }

    async fn cancel_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        GitHubClient::cancel_pipeline(self, project, pipeline_id).await
    }

    async fn retry_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        GitHubClient::retry_pipeline(self, project, pipeline_id).await
    }
}

/// Map an HTTP status onto a [`ClientError`], or `None` when it is a success.
///
/// ⛔ **This is not [`super::gitlab::status_error`], and the difference is the
/// single highest-severity thing a naive port would have inherited.** GitLab
/// signals rate limiting with a 429 and nothing else, so it can read a 403 as
/// "not authorised". GitHub signals an exhausted PRIMARY limit with a **403 or
/// a 429 carrying `x-ratelimit-remaining: 0`**, and a SECONDARY limit with a
/// **403 carrying `retry-after`**. Reading either as [`ClientError::Auth`]
/// tells the user "check the token's scope" about a token that works, and the
/// poller then backs off from its live interval, as it does on any error, rather
/// than waiting until the limit says it will clear.
///
/// ⛔ **A secondary limit can also arrive with NEITHER header**, a 403 whose
/// body says "You have exceeded a secondary rate limit" and a budget nowhere
/// near spent. GitHub documents that case as "wait at least one minute", so a
/// 403 or 429 whose message mentions a rate limit is one, and when no header
/// says how long, it waits [`SECONDARY_LIMIT_WAIT_SECS`]. Read as auth it told
/// the user to fix a working token and asked again on the live interval,
/// which is what extends a secondary limit.
///
/// So the signals decide, and only a 401, or a 403 with no signal at all,
/// which is the shape of a token that genuinely cannot see the repository, is
/// auth.
///
/// ⚠️ The header signals are read from the RESPONSE and never from
/// `GET /rate_limit`, which was measured reporting `used: 0` while a response
/// on the same token seconds earlier reported 138, on two different
/// fine-grained tokens on two machines. The headers are authoritative; the
/// endpoint is not, and it is not called.
pub fn status_error(status: u16, path: &str, response: &HttpResponse) -> Option<ClientError> {
    let exhausted = response.ratelimit_remaining == Some(0);
    let told_to_wait = response.retry_after.is_some();
    let says_rate_limit = matches!(status, 403 | 429)
        && joblog::sanitize_message(&response.body)
            .is_some_and(|m| m.to_ascii_lowercase().contains("rate limit"));
    let limited = || ClientError::RateLimited {
        // An exhausted primary limit has its reset; anything else the body
        // alone called a limit waits GitHub's documented minute.
        retry_after: response
            .retry_after
            .or((says_rate_limit && !exhausted).then_some(SECONDARY_LIMIT_WAIT_SECS)),
        reset: response.ratelimit_reset,
    };
    match status {
        200..=299 => None,
        401 => Some(ClientError::Auth {
            status,
            provider: Provider::Github,
        }),
        403 if exhausted || told_to_wait || says_rate_limit => Some(limited()),
        403 => Some(ClientError::Auth {
            status,
            provider: Provider::Github,
        }),
        404 => Some(ClientError::NotFound {
            path: path.to_string(),
        }),
        // A revalidated response. Only `ConditionalTransport` produces one that
        // reaches here, carrying the body the server has just confirmed, and it
        // keeps the status so the request log shows the saving. See
        // `client::conditional`.
        304 => None,
        // Never followed, for the same reason GitLab's are not: the credential
        // would travel to whatever host the redirect names.
        300..=399 => Some(ClientError::Redirect {
            status,
            path: path.to_string(),
        }),
        429 => Some(limited()),
        500..=599 => Some(ClientError::Server { status }),
        other => Some(ClientError::Unexpected {
            status: other,
            path: path.to_string(),
        }),
    }
}

/// How long a secondary limit that named no wait is waited out, in seconds.
///
/// GitHub's own words for a secondary limit with no `retry-after` and a budget
/// left: "wait for at least one minute before retrying".
pub const SECONDARY_LIMIT_WAIT_SECS: u64 = 60;

/// [`status_error`] for a WRITE.
///
/// The rate-limit reading is kept whole: a 403 carrying
/// `x-ratelimit-remaining: 0` or `retry-after` is still a rate limit on a
/// write, never a permission problem. Otherwise a 403 is the token's
/// PERMISSION to write ([`ClientError::WriteForbidden`]), whose shapes were
/// "Resource not accessible by integration" (the GitHub App),
/// "... by personal access token" (fine-grained) and "Must have admin
/// rights"; any other 403 message, and a 409 or 422, is GitHub refusing this
/// job (one whose run is still in progress, say) and is shown as it stands.
/// A 401 is still a bad token.
pub fn write_status_error(response: &HttpResponse, path: &str) -> Option<ClientError> {
    match status_error(response.status, path, response) {
        Some(ClientError::Auth { status: 403, .. }) => {
            let message = joblog::sanitize_message(&response.body);
            let about_permission = message.as_deref().is_none_or(|m| {
                let m = m.to_ascii_lowercase();
                m.contains("not accessible")
                    || m.contains("admin rights")
                    || m.contains("permission")
            });
            Some(if about_permission {
                ClientError::WriteForbidden {
                    status: 403,
                    provider: Provider::Github,
                }
            } else {
                ClientError::JobRefused {
                    provider: Provider::Github,
                    message: message.unwrap_or_default(),
                }
            })
        }
        Some(ClientError::Unexpected {
            status: status @ (409 | 422),
            ..
        }) => Some(ClientError::JobRefused {
            provider: Provider::Github,
            message: joblog::sanitize_message(&response.body)
                .unwrap_or_else(|| format!("the request was refused ({status})")),
        }),
        other => other,
    }
}
