// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The API clients, and the two seams that let everything above them be tested
//! without a network.
//!
//! [`Transport`] is the lower seam and abstracts HTTP: one method, no provider
//! in it, and [`FixtureTransport`] is what makes the whole verdict engine
//! testable from recorded bytes. [`CiClient`] is the upper seam and abstracts
//! the PROVIDER: the poller, the fixture recorder and the setup wizard hold one
//! of these and never name GitLab.

pub mod conditional;
pub mod fixture;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod log;
pub mod script;
pub mod wire;

use std::sync::Arc;

pub use conditional::ConditionalTransport;
pub use fixture::FixtureTransport;
pub use github::GitHubClient;
pub use gitlab::{GitLabClient, ListQuery};
pub use http::{
    HttpRequest, HttpResponse, InFlight, MAX_IN_FLIGHT, RequestLog, RequestRing, ReqwestTransport,
    Transport, in_order, in_order2,
};
pub use log::{
    JobActionOutcome, LOG_ALL_BYTES, LOG_TAIL_BYTES, LOG_TAIL_LINES, LogSection, LogTail, LogView,
    StyleSpan,
};
pub use script::ScriptTransport;

use crate::config::{Account, ProjectRef, Provider};
use crate::model::{Bridge, Job, Pipeline, Project, TokenInfo, User};
use crate::token::Secret;

/// What [`CiClient::failure_annotation`] found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnotationAnswer {
    /// An answer, which may be "there is none" (including "this token may not
    /// read it"). Not asked again for the same job.
    Known(Option<crate::model::Annotation>),
    /// No answer yet: a rate limit, a 5xx or a dropped connection. The poller
    /// stores the pipeline as incomplete, so it is asked again next tick even
    /// when the pipeline has settled.
    Later,
}

/// One CI provider, as everything above the client sees it.
///
/// The methods are exactly what the poller, the fixture recorder and the setup
/// wizard ask for, and the types they hand back are [`crate::model`]'s: a
/// provider's own JSON is decoded and converted inside its client, so nothing
/// above this trait has ever seen a wire type.
///
/// ⚠️ [`ListQuery`] is still spelled in GitLab's vocabulary (`order_by` is a
/// GitLab parameter name). It carries no GitLab semantics a second provider
/// cannot answer: a ref, an optional source, a page size, and a preference for
/// newest-first. A client that has no equivalent of a field ignores it.
#[async_trait::async_trait]
pub trait CiClient: Send + Sync + std::fmt::Debug {
    /// The request ring this client records into, for the debug pane.
    fn ring(&self) -> &RequestRing;

    /// Recent pipelines of a project, newest first.
    async fn list_pipelines(
        &self,
        project: &ProjectRef,
        query: &ListQuery,
    ) -> Result<Vec<Pipeline>, ClientError>;

    /// One pipeline by id.
    async fn get_pipeline(&self, project: &ProjectRef, id: u64) -> Result<Pipeline, ClientError>;

    /// The full sha of a commit given by any unambiguous prefix, or `None`
    /// when the project has no such commit (yet: a push may still be on its
    /// way). `bridgewatch wait` needs it because both providers match a
    /// pipeline's `sha` in full only.
    ///
    /// No default: both clients answer it.
    async fn commit_sha(
        &self,
        project: &ProjectRef,
        sha: &str,
    ) -> Result<Option<String>, ClientError>;

    /// A commit's title (its first line), for a provider whose pipelines do
    /// not carry it: GitLab. `Ok(None)` when the commit has none to show or
    /// does not exist. The default answers `None` without a request: GitHub's
    /// runs carry the title already.
    async fn commit_title(
        &self,
        _project: &ProjectRef,
        _sha: &str,
    ) -> Result<Option<String>, ClientError> {
        Ok(None)
    }

    /// The workflow FILES (`ci.yml`) each of the newest commits ran on GitHub,
    /// newest commit first, one list per commit, at most `commits` of them,
    /// from ONE page of runs (`query` as for [`Self::list_pipelines`]). The
    /// setup wizard's `expect` suggestions. The default answers empty without
    /// a request: a GitLab project has no workflows.
    async fn recent_workflow_files(
        &self,
        _project: &ProjectRef,
        _query: &ListQuery,
        _commits: usize,
    ) -> Result<Vec<Vec<String>>, ClientError> {
        Ok(Vec::new())
    }

    /// The first failure annotation of a failed job: what its first failing
    /// line is made of (F2). The poller asks this for each pipeline's first
    /// BLOCKING failure under the watch's `[watches.jobs]` rules, which only
    /// it knows.
    ///
    /// The default answers "nothing" without a request: GitLab says why in
    /// `failure_reason`, already in the jobs list. GitHub reads the job's
    /// check-run annotations once per job and remembers the answer.
    async fn failure_annotation(&self, _project: &ProjectRef, _job: &Job) -> AnnotationAnswer {
        AnnotationAnswer::Known(None)
    }

    /// Every job of a pipeline, all pages.
    async fn pipeline_jobs(&self, project: &ProjectRef, id: u64) -> Result<Vec<Job>, ClientError>;

    /// Every bridge (trigger job) of a pipeline, all pages. A provider with no
    /// such concept answers with an empty list rather than an error.
    async fn pipeline_bridges(
        &self,
        project: &ProjectRef,
        id: u64,
    ) -> Result<Vec<Bridge>, ClientError>;

    /// A LISTED pipeline's own jobs and its bridges: what the poller fetches
    /// for every row it refreshes.
    ///
    /// The default is [`Self::pipeline_jobs`] and [`Self::pipeline_bridges`],
    /// which is GitLab's answer and exactly the two requests the poller made
    /// before this method existed. They are sent together, and recorded in the
    /// ring in that order (see [`in_order2`]).
    ///
    /// ⛔ It takes the row and the query that listed it, not an id, because a
    /// provider may SYNTHESISE rows. GitHub's commit group is one: a group's id
    /// is its newest run's id, so an id alone cannot say whether the caller
    /// means that run (whose jobs are real) or the group (which has none of its
    /// own and whose bridges are its runs). The query can.
    async fn listed_detail(
        &self,
        project: &ProjectRef,
        row: &Pipeline,
        _query: &ListQuery,
    ) -> Result<(Vec<Job>, Vec<Bridge>), ClientError> {
        // Side by side, and recorded in this order whichever answers first.
        // ⚠ Both are asked even when the first fails, which the sequential
        // version did not do: one extra request on a failing tick, against
        // one round trip saved on every tick that does not fail.
        let (jobs, bridges) = in_order2(
            self.pipeline_jobs(project, row.id),
            self.pipeline_bridges(project, row.id),
        )
        .await;
        Ok((jobs?, bridges?))
    }

    /// The jobs of a child pipeline, which may live in another project.
    async fn child_jobs(
        &self,
        child_project: &ProjectRef,
        child_id: u64,
    ) -> Result<Vec<Job>, ClientError>;

    /// Who the token authenticates as. The wizard's "test connection".
    async fn current_user(&self) -> Result<User, ClientError>;

    /// The token's own name, scopes and expiry, where the provider exposes
    /// them. A failure here is an answer ("kind unknown"), not an outage.
    async fn token_self(&self) -> Result<TokenInfo, ClientError>;

    /// The login this client's credential belongs to: the signed-in user, or
    /// the owner of the token. What a `mine = true` watch filters on (F3).
    ///
    /// ⛔ A successful answer is remembered per client (GitLab and GitHub keep
    /// it on their connection), so a `mine` watch costs one `GET /user` for
    /// the life of the poller, and none when the sign-in already names the
    /// user. A failed lookup is not remembered: it is asked again on a later
    /// tick (the poller asks once per account per tick).
    async fn owner(&self) -> Result<String, ClientError>;

    /// What the requests this client has sent show of its credential: a
    /// stated expiry, and the last refusal. No request. See [`crate::health`].
    fn credential(&self) -> crate::health::Observed;

    /// Ask for the credential's expiry where the provider states it only on
    /// request: GitLab's `GET /personal_access_tokens/self`, and GitHub's
    /// `GET /user` (whose answer carries the expiry header). The answer lands
    /// in [`Self::credential`]. The poller asks this of a GitLab token once;
    /// a GitHub poll carries the header on every response anyway.
    async fn read_token_expiry(&self) -> Result<(), ClientError>;

    /// Projects this token can pick from, and whether the listing was cut
    /// short.
    async fn list_projects(
        &self,
        search: Option<&str>,
        max_pages: u32,
    ) -> Result<(Vec<Project>, bool), ClientError>;

    /// One project by id or path.
    async fn project(&self, project: &ProjectRef) -> Result<Project, ClientError>;

    /// The end of one job's log: at most `view.max_bytes` of it read, the
    /// last `view.max_lines` lines kept, cleaned for display as plain text,
    /// with its sections and, when `view` asks, its styles (see [`log`]).
    ///
    /// Read on demand only, never by the poller: a log is the most expensive
    /// thing a provider serves, and nothing about a verdict depends on one.
    async fn job_log(
        &self,
        project: &ProjectRef,
        job_id: u64,
        view: &LogView,
    ) -> Result<LogTail, ClientError>;

    /// [`Self::job_log`] as the tray reads it ([`LogView::tail`]), with at
    /// most `max_bytes` read.
    async fn job_log_tail(
        &self,
        project: &ProjectRef,
        job_id: u64,
        max_bytes: usize,
    ) -> Result<LogTail, ClientError> {
        self.job_log(
            project,
            job_id,
            &LogView {
                max_bytes,
                ..LogView::tail()
            },
        )
        .await
    }

    /// Retry one job: GitLab's `retry`, GitHub's `rerun`. A WRITE.
    ///
    /// ⛔ Refused before anything is sent unless the account has
    /// `actions = true`: see [`ClientError::ActionsDisabled`].
    async fn retry_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError>;

    /// Start one manual job: GitLab's `play`. A WRITE, guarded exactly as
    /// [`Self::retry_job`] is. GitHub has no manual jobs and answers
    /// [`ClientError::Unsupported`] without a request.
    async fn play_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError>;

    /// Stop one running or pending job: GitLab's job `cancel`. GitHub cancels
    /// workflow runs, not jobs, so there it cancels the job's run. A WRITE,
    /// guarded exactly as [`Self::retry_job`] is.
    async fn cancel_job(
        &self,
        project: &ProjectRef,
        job_id: u64,
    ) -> Result<JobActionOutcome, ClientError>;

    /// Stop a pipeline (a GitHub workflow run): GitLab's pipeline `cancel`,
    /// GitHub's run `cancel`. That pipeline only, never a child behind one of
    /// its bridges. A WRITE, guarded exactly as [`Self::retry_job`] is.
    async fn cancel_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError>;

    /// Run a pipeline's failed jobs again: GitLab's pipeline `retry`,
    /// GitHub's `rerun-failed-jobs`. That pipeline only. A WRITE, guarded
    /// exactly as [`Self::retry_job`] is.
    async fn retry_pipeline(
        &self,
        project: &ProjectRef,
        pipeline_id: u64,
    ) -> Result<(), ClientError>;
}

/// Build the client an account's `provider` asks for.
///
/// ⛔ The ONE place a provider is turned into a client, and the only place in
/// the tree that names both: the poller, the wizard and the CLI hold a
/// `dyn CiClient` and cannot tell which they have.
///
/// The `Result` remains although both arms now succeed. A client is built from
/// a credential and a transport, which is exactly the sort of thing that grows
/// a failure case (an App installation token has to be exchanged before it can
/// be used), and an infallible signature here would make adding one a change at
/// every call site.
///
/// ⚠️ GitHub's client is handed its transport wrapped in a
/// [`ConditionalTransport`], one per client and so one per account: GitHub does
/// not charge an authenticated 304 against the rate limit, which is what lets a
/// settled watch poll for free. GitLab's is not wrapped. gitlab.com answers
/// `If-None-Match` too, but a 304 is a status GitLab's classifier reads as a
/// redirect, its budget is 24 times larger, and no recorded fixture carries an
/// `ETag` that could prove a GitLab watch reads the same with it on as off.
/// Switching it on is this line and a 304 arm in `gitlab::status_error`, and it
/// deserves a packet of its own.
pub fn client_for(
    account: &Account,
    token: &Secret,
    transport: Arc<dyn Transport>,
    ring: RequestRing,
) -> Result<Arc<dyn CiClient>, ClientError> {
    match account.provider {
        Provider::Gitlab => Ok(Arc::new(GitLabClient::new(account, token, transport, ring))),
        Provider::Github => {
            let conditional: Arc<dyn Transport> = Arc::new(ConditionalTransport::new(transport));
            Ok(Arc::new(GitHubClient::new(
                account,
                token,
                conditional,
                ring,
            )))
        }
    }
}

/// The sentence [`ClientError::Auth`] displays.
///
/// ⛔ GitLab's wording is byte for byte what it has always been. It is what a
/// GitLab user has already seen and learned to act on, and only the GitHub arm
/// is new; a "tidy" of the shared half would change an error message for people
/// this packet is not about.
///
/// GitHub's names both credential kinds because the two look for different
/// things: a classic token has a scope list with `repo` on it, a fine-grained
/// token has repository permissions and no scope list, and `actions:read` is
/// not a classic scope anybody will find on the token page.
fn auth_message(status: &u16, provider: &Provider) -> String {
    match provider {
        Provider::Gitlab => format!(
            "not authorised ({status}): check the token's scope (read_api) and that it can see this project"
        ),
        Provider::Github => format!(
            "not authorised ({status}): check that the token can read Actions on this \
             repository (a classic token needs the repo scope for a private repository; a \
             fine-grained token needs Actions: read)"
        ),
    }
}

/// A provider's name as a sentence spells it.
fn provider_name(provider: &Provider) -> &'static str {
    match provider {
        Provider::Gitlab => "GitLab",
        Provider::Github => "GitHub",
    }
}

/// The sentence [`ClientError::WriteForbidden`] displays: what the credential
/// needs to be allowed to run jobs, per provider.
///
/// ⛔ NOT [`auth_message`]. A 403 on a write from a token that reads fine is
/// the token's SCOPE (or the user's role), and "check the token" sends people
/// to replace a token that works. The GitLab arm names `api` because
/// `read_api`, which every read of this app needs and which a GitLab user
/// has therefore already granted, cannot retry or play anything.
fn write_forbidden_message(status: &u16, provider: &Provider) -> String {
    match provider {
        Provider::Gitlab => format!(
            "this token cannot run jobs ({status}): it needs the api scope (read_api can \
             only read), and a role on the project that may run pipelines (Developer or above)"
        ),
        Provider::Github => format!(
            "this token cannot re-run jobs ({status}): it needs Actions: write on this \
             repository (a fine-grained token or the GitHub App), or the repo scope on a \
             classic token, and write access to the repository"
        ),
    }
}

/// A provider write-refusal category safe to carry into logs and user output.
///
/// Provider response bodies are untrusted and can reflect the credential they
/// received. Classifiers may inspect those bodies, but reduce them to one of
/// these local categories before constructing [`ClientError::JobRefused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobRefusal {
    /// GitLab says the job cannot be retried in its current state.
    NotRetryable,
    /// GitLab says the job cannot be played in its current state.
    NotPlayable,
    /// GitHub says the workflow run is still active.
    InProgress,
    /// GitHub says the workflow run has already completed.
    Completed,
    /// No narrower local category was available.
    Status(u16),
}

impl std::fmt::Display for JobRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRetryable => f.write_str("the job is not retryable"),
            Self::NotPlayable => f.write_str("the job is not playable"),
            Self::InProgress => f.write_str("the workflow run is still in progress"),
            Self::Completed => f.write_str("the workflow run is already completed"),
            Self::Status(status) => write!(f, "the request was refused ({status})"),
        }
    }
}

/// Everything a GitLab call can fail with.
///
/// The variants are the ones a user acts on differently: `Auth` means fix the
/// token, `RateLimited` carries how long to wait, and `Transport` is usually
/// somebody's Wi-Fi. The poller backs off on every one of them alike (see
/// [`crate::poll::PollPolicy::on_error`]); only a `RateLimited` answer's
/// `retry-after` or reset sets the wait.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ClientError {
    /// 401 or 403: the token is missing, wrong, or lacks the scope.
    ///
    /// ⚠️ The advice differs per provider, so the provider travels with the
    /// error rather than being looked up by whoever prints it: `read_api` is a
    /// GitLab scope name that exists nowhere on GitHub, and a fine-grained
    /// GitHub token has no scope list to check at all.
    #[error("{}", auth_message(.status, .provider))]
    Auth {
        /// The status that was returned.
        status: u16,
        /// Which provider refused it.
        provider: Provider,
    },
    /// 404: the project, pipeline or job does not exist, or the token cannot
    /// see it, which GitLab deliberately does not distinguish.
    #[error("not found: {path}")]
    NotFound {
        /// The path that 404'd.
        path: String,
    },
    /// Rate limited: a 429, or on GitHub a 403 that carries a rate-limit
    /// signal. See [`github::status_error`].
    #[error("rate limited; retry after {}s", retry_after.map(|r| r.to_string()).unwrap_or_else(|| "?".into()))]
    RateLimited {
        /// `retry-after` in seconds, when the server supplied one.
        retry_after: Option<u64>,
        /// `x-ratelimit-reset`, a Unix timestamp, when the server supplied one.
        ///
        /// ⚠️ GitHub sends `retry-after` only for a SECONDARY limit; when the
        /// primary hourly budget is exhausted the recovery time is here and
        /// nowhere else, so a backoff that read only `retry_after` would fall
        /// back to doubling an interval against a window that is an hour long.
        /// [`crate::poll::PollPolicy::on_error`] derives one from the other.
        /// GitLab's classifier leaves this `None`: it sends `retry-after` on
        /// the 429s that matter, and reading its reset header here would change
        /// a backoff that is doing its job.
        reset: Option<u64>,
    },
    /// 5xx.
    #[error("server error ({status})")]
    Server {
        /// The status that was returned.
        status: u16,
    },
    /// 3xx: the server wants us somewhere else, and we will not go.
    ///
    /// Following it would send the `PRIVATE-TOKEN` header to whatever host the
    /// redirect names, which is the one thing this client must never do.
    #[error(
        "{path} answered {status}, a redirect. bridgewatch does not follow redirects, \
         because the token header would travel to the redirect's target; check base_url \
         and api_path (an instance served under a path prefix, or http:// where the \
         server redirects to https://, is the usual cause)"
    )]
    Redirect {
        /// The 3xx status that was returned.
        status: u16,
        /// The path that redirected.
        path: String,
    },
    /// The request never completed: DNS, TLS, timeout, connection reset.
    #[error("transport error: {0}")]
    Transport(String),
    /// The response was not the JSON we expected.
    #[error("could not decode {path}: {message}")]
    Decode {
        /// The path whose body failed to decode.
        path: String,
        /// The decoder's complaint.
        message: String,
    },
    /// An unexpected status that is none of the above.
    #[error("unexpected status {status} for {path}")]
    Unexpected {
        /// The status that was returned.
        status: u16,
        /// The path that returned it.
        path: String,
    },
    /// The request cannot be made as asked, decided before anything is sent.
    ///
    /// ⚠️ This replaced `UnsupportedProvider`, which existed only while there
    /// was a provider with no client. Both of today's uses are GitHub's and
    /// both are decisions rather than responses: a repository addressed by a
    /// numeric id, which GitHub has no URL for, and a pagination `Link` naming
    /// another host, which must not be followed with the token attached.
    #[error("{message}")]
    Unsupported {
        /// What cannot be done, and what to write instead.
        message: String,
    },
    /// The account does not allow writes: `actions` is not `true` on it.
    ///
    /// ⛔ Decided in the client, before anything is sent, whatever asked. The
    /// tray only offers Retry and Play when the account allows them, but the
    /// tray is a webview reachable by any script in it, and the CLI is a
    /// command line; neither is where a write should be stopped.
    #[error(
        "running jobs is switched off for this account: set actions = true under its \
         [accounts.<name>] table (Settings, Accounts) to allow retry and play"
    )]
    ActionsDisabled,
    /// A write was refused with a 403 that is not a rate limit: the token can
    /// read but may not run jobs. See [`write_forbidden_message`].
    #[error("{}", write_forbidden_message(.status, .provider))]
    WriteForbidden {
        /// The status that was returned.
        status: u16,
        /// Which provider refused it.
        provider: Provider,
    },
    /// The provider refused a write for a reason of the JOB's, not the
    /// token's: GitLab's "Job is not retryable", a play on a job that is not
    /// manual, GitHub's refusal to re-run a job whose run is still going.
    #[error("{} refused: {message}", provider_name(.provider))]
    JobRefused {
        /// Which provider refused it.
        provider: Provider,
        /// A fixed local category rendered by [`ClientError::job_refused`];
        /// never provider-controlled response text.
        message: String,
    },
    /// A write on a GitLab sign-in that was granted `read_api` only. Refused
    /// before it is sent; see [`crate::oauth::session::OAuthSession::may_write`].
    #[error(
        "the {} sign-in of account \"{account}\" may only read: sign in again to allow \
         running jobs (Settings, Accounts, Token source, or bridgewatch auth login --account \
         {account})",
        provider_name(.provider)
    )]
    SignInForActions {
        /// The `[accounts.*]` key.
        account: String,
        /// Which provider to sign in to.
        provider: Provider,
    },
    /// An account that signs in (`token = { oauth = .. }`) has no usable
    /// sign-in: never signed in, or its refresh was refused. Nothing is sent
    /// until the user signs in again, and the message says where.
    #[error("{}", sign_in_again_message(.account, .provider, *.never_signed_in))]
    SignInAgain {
        /// The `[accounts.*]` key.
        account: String,
        /// Which provider to sign in to.
        provider: Provider,
        /// True when nothing was ever stored, rather than a sign-in that ran
        /// out.
        never_signed_in: bool,
    },
    /// The account's token could not be resolved when the poller was built
    /// (a missing entry, a token bound to another server, a failing command).
    /// Nothing is sent for that account; its watches show this until the
    /// configuration or the token changes. The other accounts poll on.
    #[error("account {account}: {message}")]
    Token {
        /// The `[accounts.*]` key.
        account: String,
        /// The token error, as it displays. Never a token.
        message: String,
    },
}

/// The sentence [`ClientError::SignInAgain`] displays: what happened and the
/// two places to fix it. Plain words, because it is shown in the popover as it
/// stands.
fn sign_in_again_message(account: &str, provider: &Provider, never_signed_in: bool) -> String {
    let name = provider_name(provider);
    let what = if never_signed_in {
        format!("account \"{account}\" is not signed in to {name}")
    } else {
        format!("the {name} sign-in of account \"{account}\" has expired or was revoked")
    };
    format!(
        "{what}: sign in again in Settings (Accounts, Token source), or run \
         bridgewatch auth login --account {account}"
    )
}

impl ClientError {
    /// Reduce an inspected provider body to a safe local refusal message before
    /// the error can reach the request ring, logs, CLI, or IPC.
    pub(crate) fn job_refused(provider: Provider, reason: JobRefusal) -> Self {
        Self::JobRefused {
            provider,
            message: reason.to_string(),
        }
    }

    /// True when the server or the network is asking to be asked less often.
    ///
    /// Read by the OAuth device flow's polling loop, which slows down on these
    /// and only these. The poller does not need it: it backs off on every
    /// error (see [`crate::poll::PollPolicy::on_error`]).
    pub fn should_back_off(&self) -> bool {
        matches!(
            self,
            ClientError::RateLimited { .. }
                | ClientError::Server { .. }
                | ClientError::Transport(_)
        )
    }

    /// `retry-after`, when the server gave one.
    pub fn retry_after(&self) -> Option<u64> {
        match self {
            ClientError::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// The Unix timestamp the rate limit resets at, when the server gave one.
    /// A caller uses it only where [`ClientError::retry_after`] answered
    /// nothing; see the field's documentation.
    pub fn rate_limit_reset(&self) -> Option<u64> {
        match self {
            ClientError::RateLimited { reset, .. } => *reset,
            _ => None,
        }
    }
}
