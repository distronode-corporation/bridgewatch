// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The GitLab endpoints bridgewatch uses, and nothing else.
//!
//! The poller's five are all `GET` under `{base_url}{api_path}/projects/{project}`.
//! The setup wizard adds four more, also `GET`: `/user`,
//! `/personal_access_tokens/self`, `/projects` and `/projects/{project}`.
//! On demand only, never polled: one job's log (`GET .../jobs/{id}/trace`),
//! and the five writes, `POST .../jobs/{id}/retry`, `.../jobs/{id}/play` and
//! `.../jobs/{id}/cancel`, and `POST .../pipelines/{id}/cancel` and
//! `.../pipelines/{id}/retry`, which are refused before they are sent unless
//! the account has `actions = true`.
//! Pagination follows `x-next-page`, which is the only paging header GitLab
//! guarantees for these collections.
//!
//! Every response is decoded into [`super::wire::gitlab`] and converted into
//! [`crate::model`] before it leaves this module: GitLab's JSON is a detail of
//! this file, and [`CiClient`] is what everything above it holds.

use std::sync::Arc;

use serde::de::DeserializeOwned;

use super::http::{Conn, HttpResponse, ListSize, RequestRing, Transport};
use super::log::{self as joblog, JobActionOutcome, LogTail, LogView};
use super::reach::Reach;
use super::wire::gitlab as wire;
use super::{CiClient, ClientError};
use crate::config::{Account, ProjectRef, Provider};
use crate::model::{Bridge, Job, Pipeline, Project, TokenInfo, User};
use crate::token::Secret;

/// How many pages of 100 a pipeline's jobs or bridges may have.
const MAX_PAGES: u32 = 100;

/// How to list pipelines.
///
/// `source` is only sent when exactly one is configured: GitLab's `source`
/// parameter takes a single value, so anything else is filtered client-side.
/// Likewise `ref` is only sent for an exact ref, because a glob or regex cannot
/// be expressed to the API.
#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    /// Exact ref to ask for, when the watch's pattern is an exact one.
    pub ref_name: Option<String>,
    /// Single pipeline source to ask for.
    pub source: Option<String>,
    /// How many rows to request.
    pub per_page: u32,
    /// `id` for an exact ref (newest pipeline first, deterministically);
    /// `updated_at` when filtering client-side, so recently-touched pipelines
    /// on other refs are not missed.
    pub order_by: &'static str,
    /// The single workflow a GitHub watch is for, as a file name (`ci.yml`) or
    /// a numeric workflow id. `None` means every workflow.
    ///
    /// ⚠️ Lives on the shared query because the client is the only thing that
    /// knows how to ask for it and the poller is the only thing that knows it
    /// was configured. **GitLab ignores it**, as the [`super::CiClient`]
    /// documentation says a client does with a field it has no equivalent of:
    /// a GitLab project has no such subdivision, and the request it builds is
    /// unchanged whatever this holds.
    pub workflow: Option<String>,
    /// GitHub's commit group: fold the runs of one commit and event created
    /// within this many seconds of the newest into one pipeline. `None` is one
    /// run per pipeline.
    ///
    /// ⚠️ On the shared query for the same reason as [`Self::workflow`], and
    /// **GitLab ignores it** for the same reason too: a GitLab pipeline already
    /// is the whole commit, and its requests are unchanged whatever this holds.
    pub commit_group: Option<u64>,
    /// GitHub's `expect`: the workflow files every commit group must hold a
    /// run of. Read only with [`Self::commit_group`] set.
    ///
    /// ⚠️ On the shared query for the same reason as [`Self::workflow`], and
    /// **GitLab ignores it**: a GitLab pipeline that never created a child
    /// already says so itself, as a bridge with no downstream pipeline.
    pub expect: Vec<String>,
    /// One commit, as a FULL sha: GitLab's `sha`, GitHub's `head_sha`. Only
    /// `bridgewatch wait` sets it, to look a commit's pipelines up directly
    /// when they are not among the rows a watch shows. Both providers match
    /// the full sha only; [`super::CiClient::commit_sha`] expands a short one.
    pub sha: Option<String>,
    /// Only what this user started, by login: GitLab's `username`, GitHub's
    /// `actor`. Set by the poller for a watch with `mine = true`, from
    /// [`super::CiClient::owner`].
    pub user: Option<String>,
}

impl ListQuery {
    /// The cheap, exact form: one ref, optionally one source.
    pub fn exact(ref_name: impl Into<String>, source: Option<String>, per_page: u32) -> Self {
        Self {
            ref_name: Some(ref_name.into()),
            source,
            per_page,
            order_by: "id",
            workflow: None,
            commit_group: None,
            expect: Vec::new(),
            sha: None,
            user: None,
        }
    }

    /// The scanning form, for a glob or regex ref: recent pipelines across all
    /// refs, filtered client-side.
    pub fn scan(per_page: u32) -> Self {
        Self {
            ref_name: None,
            source: None,
            per_page,
            order_by: "updated_at",
            workflow: None,
            commit_group: None,
            expect: Vec::new(),
            sha: None,
            user: None,
        }
    }

    /// The same query, for one workflow. A `None` or blank name is no
    /// restriction, so an unset `workflow` key needs no special case upstream.
    pub fn for_workflow(mut self, workflow: Option<&str>) -> Self {
        self.workflow = workflow
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(str::to_string);
        self
    }

    /// The same query, folded into commit groups of `window` seconds, or one
    /// run per pipeline when `None`.
    pub fn in_commit_groups(mut self, window: Option<u64>) -> Self {
        self.commit_group = window;
        self
    }

    /// The same query, with the workflows every commit group must hold.
    pub fn expecting(mut self, workflows: &[String]) -> Self {
        self.expect = workflows.to_vec();
        self
    }

    /// The same query, narrowed to one commit's pipelines. `sha` must be the
    /// full sha; see [`Self::sha`].
    pub fn for_sha(mut self, sha: &str) -> Self {
        self.sha = Some(sha.to_string());
        self
    }

    /// The same query, narrowed to what `login` started. A `None` or blank
    /// login is no restriction.
    pub fn for_user(mut self, login: Option<&str>) -> Self {
        self.user = login
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string);
        self
    }

    fn to_query(&self) -> String {
        let mut parts = Vec::new();
        if let Some(r) = &self.ref_name {
            parts.push(format!("ref={}", urlencoding::encode(r)));
        }
        if let Some(user) = &self.user {
            parts.push(format!("username={}", urlencoding::encode(user)));
        }
        if let Some(sha) = &self.sha {
            parts.push(format!("sha={}", urlencoding::encode(sha)));
        }
        if let Some(s) = &self.source {
            parts.push(format!("source={}", urlencoding::encode(s)));
        }
        parts.push(format!("order_by={}", self.order_by));
        parts.push("sort=desc".to_string());
        parts.push(format!("per_page={}", self.per_page.clamp(1, 100)));
        parts.join("&")
    }
}

/// A client for one GitLab account.
///
/// Cloning is cheap: the transport, the ring and the token are shared.
///
/// `Debug` is derived: the credential's redaction is `http::Conn`'s.
#[derive(Clone, Debug)]
pub struct GitLabClient {
    conn: Conn,
    /// The account's `actions`: whether retry and play may be SENT.
    actions: bool,
}

impl GitLabClient {
    /// Build a client from an account definition and an already-resolved token.
    pub fn new(
        account: &Account,
        token: &Secret,
        transport: Arc<dyn Transport>,
        ring: RequestRing,
    ) -> Self {
        Self {
            conn: Conn::new(account, token, transport, ring),
            actions: account.actions,
        }
    }

    /// The request ring this client records into.
    pub fn ring(&self) -> &RequestRing {
        self.conn.ring()
    }

    /// `GET /projects/{project}/pipelines`.
    pub async fn list_pipelines(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
    ) -> Result<Vec<Pipeline>, ClientError> {
        let path = format!(
            "/projects/{}/pipelines?{}",
            project.url_segment(),
            query.to_query()
        );
        // The newest page is all that is asked for, so nothing reads what comes
        // after it.
        self.get_page::<wire::Pipeline>(&path, &mut ListSize::of(&path))
            .await
            .map(|(rows, _)| normalise(rows))
    }

    /// `GET /projects/{project}/pipelines/{id}`.
    pub async fn get_pipeline(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Pipeline, ClientError> {
        let path = format!("/projects/{}/pipelines/{id}", project.url_segment());
        self.get_json::<wire::Pipeline>(&path).await.map(Into::into)
    }

    /// `GET /projects/{project}/repository/commits/{sha}`: a commit's full
    /// sha from any unambiguous prefix. A 404 is `None`: no such commit, or
    /// not pushed yet.
    pub async fn commit_sha(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        #[derive(serde::Deserialize)]
        struct Commit {
            id: String,
        }
        let path = format!(
            "/projects/{}/repository/commits/{}",
            project.url_segment(),
            urlencoding::encode(sha)
        );
        match self.get_json::<Commit>(&path).await {
            Ok(commit) => Ok(Some(commit.id.to_ascii_lowercase())),
            Err(ClientError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `GET /projects/{project}/repository/commits/{sha}`: the commit's title,
    /// its first line. A 404 is `None`.
    pub async fn commit_title(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        #[derive(serde::Deserialize)]
        struct Commit {
            #[serde(default)]
            title: Option<String>,
        }
        let path = format!(
            "/projects/{}/repository/commits/{}",
            project.url_segment(),
            urlencoding::encode(sha)
        );
        match self.get_json::<Commit>(&path).await {
            Ok(commit) => Ok(commit.title.as_deref().and_then(crate::model::first_line)),
            Err(ClientError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `GET /projects/{project}/pipelines/{id}/jobs`, all pages.
    pub async fn pipeline_jobs(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Vec<Job>, ClientError> {
        let base = format!("/projects/{}/pipelines/{id}/jobs", project.url_segment());
        self.get_paginated::<wire::Job>(&base).await.map(normalise)
    }

    /// `GET /projects/{project}/pipelines/{id}/bridges`, all pages.
    pub async fn pipeline_bridges(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Vec<Bridge>, ClientError> {
        let base = format!("/projects/{}/pipelines/{id}/bridges", project.url_segment());
        self.get_paginated::<wire::Bridge>(&base)
            .await
            .map(normalise)
    }

    /// The jobs of a child pipeline, which may live in another project.
    ///
    /// A multi-project trigger creates its child elsewhere; asking the parent's
    /// project for those jobs returns 404, which is why the downstream's own
    /// `project_id` is threaded through.
    pub async fn child_jobs(
        &self,
        child_project: &ProjectRef,
        child_id: u64,
    ) -> Result<Vec<Job>, ClientError> {
        self.pipeline_jobs(child_project, child_id).await
    }

    /// `GET /user`: who the token authenticates as.
    pub async fn current_user(&self) -> Result<User, ClientError> {
        self.get_json::<wire::User>("/user").await.map(Into::into)
    }

    /// `GET /personal_access_tokens/self`: the token's own name, scopes and
    /// expiry. Older instances and non-PAT credentials (OAuth, job tokens)
    /// answer 401/403/404, which the wizard treats as "kind unknown".
    ///
    /// Its `expires_at` is also recorded as the credential's expiry
    /// ([`crate::health`]): a token without one does not expire.
    pub async fn token_self(&self) -> Result<TokenInfo, ClientError> {
        // ⚠ A credential that is not a personal, project or group access
        // token (a CI job token, say) can be answered 401 here and nowhere
        // else, so this endpoint's
        // refusal is not the credential's: what was known before is kept,
        // and the watches' own requests say whether it works (cubic, #66).
        let before = self.conn.probe().get().refused;
        let info: TokenInfo = match self
            .get_json::<wire::TokenInfo>("/personal_access_tokens/self")
            .await
        {
            Ok(info) => info.into(),
            // Only this endpoint's 401 is ignored. A decode error follows a
            // 2xx, which accepted the credential, and that stands (cubic, #67).
            Err(e @ ClientError::Auth { status: 401, .. }) => {
                self.conn.probe().restore_refusal(before);
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        match info
            .expires_at
            .as_deref()
            .and_then(crate::health::parse_gitlab_date)
        {
            Some(at) => self.conn.probe().expires(crate::health::Expiry {
                at,
                of: crate::health::ExpiryOf::Token,
            }),
            None => self.conn.probe().never_expires(),
        }
        Ok(info)
    }

    /// [`super::CiClient::owner`]: asked once, then remembered.
    pub async fn owner(&self) -> Result<String, ClientError> {
        self.conn
            .owner(|| async { self.current_user().await.map(|u| u.username) })
            .await
    }

    /// `GET /projects?membership=true`, most recently active first, following
    /// `x-next-page` for at most `max_pages` pages of 100.
    ///
    /// Returns the projects and whether the listing was cut short: a user in a
    /// large group can see thousands, and the wizard wants a search box, not a
    /// ten-second wait.
    pub async fn list_projects(
        &self,
        search: Option<&str>,
        max_pages: u32,
    ) -> Result<(Vec<Project>, bool), ClientError> {
        let mut query = String::from(
            "membership=true&simple=true&archived=false&order_by=last_activity_at&sort=desc",
        );
        if let Some(s) = search.map(str::trim).filter(|s| !s.is_empty()) {
            query.push_str(&format!("&search={}", urlencoding::encode(s)));
        }
        let (projects, truncated) = self
            .get_paginated_capped::<wire::Project>(&format!("/projects?{query}&"), max_pages.max(1))
            .await?;
        Ok((normalise(projects), truncated))
    }

    /// `GET /projects/{project}`.
    pub async fn project(&self, project: &ProjectRef) -> Result<Project, ClientError> {
        self.get_json::<wire::Project>(&format!("/projects/{}", project.url_segment()))
            .await
            .map(Into::into)
    }

    /// `GET /projects/{project}/jobs/{id}/trace`: the end of one job's log.
    ///
    /// Asked for as `Range: bytes=-{max_bytes}` so a server that honours it
    /// sends only the tail; one that does not sends the whole log, which the
    /// transport reads through keeping only its end. A `416` is an empty log
    /// (there is no last N bytes of nothing). A redirect (an archived log in
    /// object storage) is followed ONCE, without the token; see
    /// [`super::log`].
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
        let path = format!("/projects/{}/jobs/{job_id}/trace", project.url_segment());
        let mut request = self.conn.request("GET", &path);
        request
            .headers
            .push(("Range".to_string(), format!("bytes=-{max_bytes}")));
        // A range of a gzipped body is a slice of compressed bytes.
        request
            .headers
            .push(("Accept-Encoding".to_string(), "identity".to_string()));
        request.tail_bytes = Some(max_bytes);
        let first = self
            .conn
            .send(request, |r| match r.status {
                416 => None,
                s if joblog::is_redirect(s) => None,
                s => status_error(s, &path, r.retry_after),
            })
            .await?;
        let response = if joblog::is_redirect(first.status) {
            let next = joblog::follow(
                first.location.as_deref(),
                max_bytes,
                true,
                &path,
                Reach::of_log(self.conn.base_url()),
            )?;
            let next_path = next.path.clone();
            self.conn
                .send(next, |r| match r.status {
                    416 => None,
                    s => joblog::blob_error(s, &next_path),
                })
                .await?
        } else {
            first
        };
        if response.status == 416 {
            return Ok(LogTail::empty());
        }
        Ok(LogTail::from_view(
            &response.body,
            Provider::Gitlab,
            response.truncated,
            view,
        ))
    }

    /// `POST /projects/{project}/jobs/{id}/retry`. A WRITE; see
    /// [`CiClient::retry_job`].
    pub async fn retry_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        self.job_action(project, job_id, "retry").await
    }

    /// `POST /projects/{project}/jobs/{id}/play`. A WRITE; see
    /// [`CiClient::play_job`].
    pub async fn play_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        self.job_action(project, job_id, "play").await
    }

    /// `POST /projects/{project}/jobs/{id}/cancel`. A WRITE; see
    /// [`CiClient::cancel_job`].
    pub async fn cancel_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        self.job_action(project, job_id, "cancel").await
    }

    /// `POST /projects/{project}/pipelines/{id}/cancel`. A WRITE; see
    /// [`CiClient::cancel_pipeline`].
    pub async fn cancel_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        self.post(&format!(
            "/projects/{}/pipelines/{pipeline_id}/cancel",
            project.url_segment()
        ))
        .await
        .map(drop)
    }

    /// `POST /projects/{project}/pipelines/{id}/retry`, which retries the
    /// pipeline's failed and canceled jobs. A WRITE; see
    /// [`CiClient::retry_pipeline`].
    pub async fn retry_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        self.post(&format!(
            "/projects/{}/pipelines/{pipeline_id}/retry",
            project.url_segment()
        ))
        .await
        .map(drop)
    }

    async fn job_action(
        &self,
        project: &ProjectRef,
        job_id: u64,
        verb: &str,
    ) -> Result<JobActionOutcome, ClientError> {
        let body = self
            .post(&format!(
                "/projects/{}/jobs/{job_id}/{verb}",
                project.url_segment()
            ))
            .await?;
        Ok(JobActionOutcome::from_body(&body))
    }

    /// One write, and the body it was answered with.
    async fn post(&self, path: &str) -> Result<String, ClientError> {
        // ⛔ Before anything is built, let alone sent.
        if !self.actions {
            return Err(ClientError::ActionsDisabled);
        }
        let request = self.conn.request("POST", path);
        let response = self
            .conn
            .send(request, |r| write_status_error(r, path))
            .await?;
        Ok(response.body)
    }

    /// Follow `x-next-page` from `prefix` (which ends in `?` or `&`) for at
    /// most `max_pages` pages. The flag is true when a next page existed and
    /// was not fetched.
    ///
    /// ⛔ The list ends where GitLab names no next page, and only there. A
    /// next page that is not the one after this one (this page again, an
    /// earlier one, one further on, or no number at all) is an error: taking
    /// it for the end used to hand back the first pages as the whole list.
    async fn get_paginated_capped<T: DeserializeOwned>(
        &self,
        prefix: &str,
        max_pages: u32,
    ) -> Result<(Vec<T>, bool), ClientError> {
        let mut out: Vec<T> = Vec::new();
        let mut page = 1u32;
        let mut size = ListSize::of(prefix);
        loop {
            let path = format!("{prefix}per_page=100&page={page}");
            let (items, next) = self.get_page::<T>(&path, &mut size).await?;
            out.extend(items);
            let next = match next.as_deref().map(str::trim) {
                None | Some("") => return Ok((out, false)),
                Some(next) => next,
            };
            if next.parse() != Ok(page + 1) {
                return Err(ClientError::Incomplete {
                    message: format!(
                        "{path} names {next:?} as its next page, so the list cannot be read to \
                         its end"
                    ),
                });
            }
            if page >= max_pages {
                return Ok((out, true));
            }
            page += 1;
        }
    }

    /// Every page of `base`. A list that has not ended after [`MAX_PAGES`] is
    /// an error: a pipeline judged by some of its jobs could read as passed.
    async fn get_paginated<T: DeserializeOwned>(&self, base: &str) -> Result<Vec<T>, ClientError> {
        let (out, more) = self
            .get_paginated_capped(&format!("{base}?"), MAX_PAGES)
            .await?;
        if more {
            return Err(ClientError::Incomplete {
                message: format!("{base} has more than {MAX_PAGES} pages of 100"),
            });
        }
        Ok(out)
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.conn
            .get_json::<T>(self.conn.request("GET", path), |r| {
                status_error(r.status, path, r.retry_after)
            })
            .await
            .map(|(value, _)| value)
    }

    /// One page of a list, which `size` counts, with `x-next-page` as it came.
    async fn get_page<T: DeserializeOwned>(
        &self,
        path: &str,
        size: &mut ListSize,
    ) -> Result<(Vec<T>, Option<String>), ClientError> {
        let (items, response) = self
            .conn
            .get_page(self.conn.request("GET", path), None, size, |r| {
                status_error(r.status, path, r.retry_after)
            })
            .await?;
        Ok((items, response.next_page))
    }
}

/// Convert a page of decoded wire objects into the normalised model.
fn normalise<W, M: From<W>>(items: Vec<W>) -> Vec<M> {
    items.into_iter().map(Into::into).collect()
}

/// The provider-neutral surface, delegating to the inherent methods above.
///
/// ⚠️ The inherent methods are kept rather than moved into this impl, so that
/// code holding a concrete `GitLabClient` (the fixture recorder, the tests, the
/// setup wizard's own construction path) does not need the trait in scope. They
/// are the same call either way; nothing here decides anything.
#[async_trait::async_trait]
impl CiClient for GitLabClient {
    fn ring(&self) -> &RequestRing {
        GitLabClient::ring(self)
    }

    async fn commit_sha(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        GitLabClient::commit_sha(self, project, sha).await
    }

    async fn commit_title(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError> {
        GitLabClient::commit_title(self, project, sha).await
    }

    async fn list_pipelines(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
    ) -> Result<Vec<Pipeline>, ClientError> {
        GitLabClient::list_pipelines(self, project, query).await
    }

    async fn get_pipeline(&self, project: &ProjectRef, id: u64) -> Result<Pipeline, ClientError> {
        GitLabClient::get_pipeline(self, project, id).await
    }

    async fn pipeline_jobs(&self, project: &ProjectRef, id: u64) -> Result<Vec<Job>, ClientError> {
        GitLabClient::pipeline_jobs(self, project, id).await
    }

    async fn pipeline_bridges(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Vec<Bridge>, ClientError> {
        GitLabClient::pipeline_bridges(self, project, id).await
    }

    async fn child_jobs(
        &self,
        child_project: &ProjectRef,
        child_id: u64,
    ) -> Result<Vec<Job>, ClientError> {
        GitLabClient::child_jobs(self, child_project, child_id).await
    }

    async fn current_user(&self) -> Result<User, ClientError> {
        GitLabClient::current_user(self).await
    }

    async fn token_self(&self) -> Result<TokenInfo, ClientError> {
        GitLabClient::token_self(self).await
    }

    async fn owner(&self) -> Result<String, ClientError> {
        GitLabClient::owner(self).await
    }

    fn credential(&self) -> crate::health::Observed {
        self.conn.probe().get()
    }

    async fn read_token_expiry(&self) -> Result<(), ClientError> {
        GitLabClient::token_self(self).await.map(|_| ())
    }

    async fn list_projects(
        &self,
        search: Option<&str>,
        max_pages: u32,
    ) -> Result<(Vec<Project>, bool), ClientError> {
        GitLabClient::list_projects(self, search, max_pages).await
    }

    async fn project(&self, project: &ProjectRef) -> Result<Project, ClientError> {
        GitLabClient::project(self, project).await
    }

    async fn job_log(
        &self,
        project: &ProjectRef,
        job_id: u64,
        view: &LogView,
    ) -> Result<LogTail, ClientError> {
        GitLabClient::job_log(self, project, job_id, view).await
    }

    async fn retry_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        GitLabClient::retry_job(self, project, job_id).await
    }

    async fn play_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        GitLabClient::play_job(self, project, job_id).await
    }

    async fn cancel_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError> {
        GitLabClient::cancel_job(self, project, job_id).await
    }

    async fn cancel_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        GitLabClient::cancel_pipeline(self, project, pipeline_id).await
    }

    async fn retry_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError> {
        GitLabClient::retry_pipeline(self, project, pipeline_id).await
    }
}

/// Map an HTTP status onto a [`ClientError`], or `None` when it is a success.
///
/// ⚠️ GitLab's, and deliberately not shared with
/// [`super::github::status_error`]. GitLab rate-limits with a 429 and nothing
/// else, so a 403 here really is "not authorised"; on GitHub the same status
/// is how an exhausted hourly budget arrives, and one function trying to serve
/// both would have to be told which it was talking to anyway.
pub fn status_error(status: u16, path: &str, retry_after: Option<u64>) -> Option<ClientError> {
    match status {
        200..=299 => None,
        401 | 403 => Some(ClientError::Auth {
            status,
            provider: Provider::Gitlab,
        }),
        404 => Some(ClientError::NotFound {
            path: path.to_string(),
        }),
        // ⛔ Before `Unexpected`, and never followed: the transport refuses
        // redirects so the credential header cannot reach another host, which
        // makes a 3xx a response bridgewatch has to explain rather than a
        // status it merely did not expect.
        300..=399 => Some(ClientError::Redirect {
            status,
            path: path.to_string(),
        }),
        // `reset` stays empty on purpose: GitLab sends `retry-after` on the
        // 429s this client sees, and filling it would change how long an
        // existing GitLab account backs off.
        429 => Some(ClientError::RateLimited {
            retry_after,
            reset: None,
        }),
        500..=599 => Some(ClientError::Server { status }),
        other => Some(ClientError::Unexpected {
            status: other,
            path: path.to_string(),
        }),
    }
}

/// [`status_error`] for a WRITE, which reads a 403 differently.
///
/// ⛔ A 403 on a read is a token that cannot see the project; on a write, from
/// a token that just read the same project, it is almost always the SCOPE: a
/// `read_api` token answers `{"error": "insufficient_scope"}`. So it is
/// [`ClientError::WriteForbidden`], whose sentence names `api`, and never
/// [`ClientError::Auth`], whose sentence says to check a token that works.
/// The exception is GitLab's own refusal about the JOB, which also arrives as
/// a 403 ("Job is not retryable"): its message says so, and it is shown as
/// it stands. A 400 ("Unplayable Job") and a 422 are the job's too. A 401 is
/// still a bad token.
pub fn write_status_error(response: &HttpResponse, path: &str) -> Option<ClientError> {
    let message = joblog::sanitize_message(&response.body);
    let about_the_job = message.as_deref().is_some_and(|m| {
        let m = m.to_ascii_lowercase();
        m.contains("not retryable") || m.contains("not playable") || m.contains("unplayable")
    });
    match response.status {
        403 if about_the_job => Some(ClientError::JobRefused {
            provider: Provider::Gitlab,
            message: message.unwrap_or_default(),
        }),
        403 => Some(ClientError::WriteForbidden {
            status: 403,
            provider: Provider::Gitlab,
        }),
        400 | 409 | 422 => Some(ClientError::JobRefused {
            provider: Provider::Gitlab,
            message: message
                .unwrap_or_else(|| format!("the request was refused ({})", response.status)),
        }),
        status => status_error(status, path, response.retry_after),
    }
}
