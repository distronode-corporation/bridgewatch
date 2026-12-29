// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! One job or pipeline, named by its URL: which account and project it
//! belongs to, the end of a job's log, and what can be done to each (a job's
//! retry, play and cancel; a pipeline's cancel and retry of its failed jobs).
//!
//! The tray and the CLI both start from a job's page URL, because that is what
//! a person has: the popover's job rows link to it, and it is what gets pasted
//! into a terminal. [`locate`] turns it into an account, a project and a job
//! id by the same host rule the shell's link opener uses (an account's
//! `base_url`, or for a github account the web host it implies), so a URL on a
//! host no account names is refused rather than guessed at.
//!
//! [`perform`] and [`perform_pipeline`] are the only places a write is sent
//! from and the only places one is logged: at `info`, with the account, the
//! project, the job or pipeline, the action and how it ended. Never a token: nothing here holds one, and every error's
//! `Display` is built without one.

use crate::client::{CiClient, ClientError, JobActionOutcome, LogTail, LogView};
use crate::config::{Account, Config, ProjectRef, Provider};

/// The normalised web origins an account may open in a browser.
///
/// GitLab serves its UI on the configured instance origin. GitHub's API may
/// live on a distinct `api.` host, so its documented web origin is trusted as
/// well. Invalid account URLs contribute no origin rather than widening trust.
pub fn web_origins(account: &Account) -> Vec<String> {
    let mut roots = vec![account.base_url.clone()];
    if account.provider == Provider::Github {
        roots.push(crate::client::github::web_origin(&account.base_url));
    }
    let mut origins = Vec::new();
    for root in roots {
        if let Some(origin) = crate::oauth::origin_of(&root)
            && !origins.contains(&origin)
        {
            origins.push(origin);
        }
    }
    origins
}

/// A job, resolved against the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobTarget {
    /// The `[accounts.*]` key it belongs to.
    pub account: String,
    /// That account's provider.
    pub provider: Provider,
    /// The project (`group/project`) or repository (`owner/repo`).
    pub project: ProjectRef,
    /// The job's id.
    pub job_id: u64,
}

/// What can be done to a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    /// Run a finished job again: GitLab's retry, GitHub's re-run.
    Retry,
    /// Start a manual job (GitLab only).
    Play,
    /// Stop a running or pending job. GitHub cancels workflow runs, not jobs,
    /// so there it cancels the run the job belongs to.
    Cancel,
}

impl JobAction {
    /// The word for a log line and a sentence.
    pub fn as_str(&self) -> &'static str {
        match self {
            JobAction::Retry => "retry",
            JobAction::Play => "play",
            JobAction::Cancel => "cancel",
        }
    }
}

/// A pipeline (a GitLab pipeline, a GitHub workflow run), resolved against
/// the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineTarget {
    /// The `[accounts.*]` key it belongs to.
    pub account: String,
    /// That account's provider.
    pub provider: Provider,
    /// The project (`group/project`) or repository (`owner/repo`).
    pub project: ProjectRef,
    /// The pipeline's id, or the workflow run's.
    pub pipeline_id: u64,
}

/// What can be done to a whole pipeline. Each acts on that pipeline only: a
/// child pipeline behind a bridge is acted on from its own URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineAction {
    /// Stop every job of it still running or pending.
    Cancel,
    /// Run its failed jobs again: GitLab's pipeline retry, GitHub's
    /// re-run of failed jobs.
    RetryFailed,
}

impl PipelineAction {
    /// The word for a log line and a sentence.
    pub fn as_str(&self) -> &'static str {
        match self {
            PipelineAction::Cancel => "cancel",
            PipelineAction::RetryFailed => "retry_failed",
        }
    }
}

/// Why a URL could not be resolved to a job. The message says what to do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LocateError(pub String);

/// Resolve a job's page URL against the configuration.
///
/// `account`, when given, is the only account considered: the popover passes
/// the job's own watch's account, and `--account` does on the command line.
/// Otherwise the accounts whose host the URL is on are tried, and more than
/// one match is refused with their names rather than resolved by order.
///
/// Recognised shapes:
///
/// - GitLab: `<base_url>/<group>/<project>/-/jobs/<id>` (subgroups and a
///   `base_url` served under a path prefix included);
/// - GitHub: `<web host>/<owner>/<repo>/actions/runs/<run>/job/<id>`.
pub fn locate(config: &Config, url: &str, account: Option<&str>) -> Result<JobTarget, LocateError> {
    let (account, provider, project, job_id) = find(
        config,
        url,
        account,
        Page {
            what: "a job's page",
            shapes: "<host>/<group>/<project>/-/jobs/<id> on GitLab, or \
                     https://github.com/<owner>/<repo>/actions/runs/<run>/job/<id> on GitHub",
            parse: parse_path,
        },
    )?;
    Ok(JobTarget {
        account,
        provider,
        project,
        job_id,
    })
}

/// Resolve a pipeline's page URL against the configuration, by the rules of
/// [`locate`]. Recognised shapes:
///
/// - GitLab: `<base_url>/<group>/<project>/-/pipelines/<id>`;
/// - GitHub: `<web host>/<owner>/<repo>/actions/runs/<run>`, with or without
///   `/attempts/<n>` (a job's page is not a run's).
pub fn locate_pipeline(
    config: &Config,
    url: &str,
    account: Option<&str>,
) -> Result<PipelineTarget, LocateError> {
    let (account, provider, project, pipeline_id) = find(
        config,
        url,
        account,
        Page {
            what: "a pipeline's page",
            shapes: "<host>/<group>/<project>/-/pipelines/<id> on GitLab, or \
                     https://github.com/<owner>/<repo>/actions/runs/<run> on GitHub",
            parse: parse_pipeline_path,
        },
    )?;
    Ok(PipelineTarget {
        account,
        provider,
        project,
        pipeline_id,
    })
}

/// The kind of page a URL must be, for [`find`].
struct Page {
    /// "a job's page", for the messages.
    what: &'static str,
    /// The shapes it may take, for the message when it takes none.
    shapes: &'static str,
    /// `(project, id)` out of the path below an account's root.
    parse: fn(Provider, &str) -> Option<(ProjectRef, u64)>,
}

/// The account, provider, project and id a URL names, by [`locate`]'s rules.
fn find(
    config: &Config,
    url: &str,
    account: Option<&str>,
    page: Page,
) -> Result<(String, Provider, ProjectRef, u64), LocateError> {
    let what = page.what;
    let url = url.trim();
    let Some(url_origin) = crate::oauth::origin_of(url) else {
        return Err(LocateError(format!(
            "{url:?} is not an http(s) URL of {what}"
        )));
    };
    if let Some(name) = account
        && !config.accounts.contains_key(name)
    {
        return Err(LocateError(format!(
            "no account named {name:?} is configured"
        )));
    }
    let mut on_host = 0usize;
    let mut found: Vec<(String, Provider, ProjectRef, u64)> = Vec::new();
    for (name, acct) in &config.accounts {
        if account.is_some_and(|wanted| wanted != name) {
            continue;
        }
        let Some(rest) = rest_on(acct.provider, &acct.base_url, &url_origin, url) else {
            continue;
        };
        on_host += 1;
        if let Some((project, id)) = (page.parse)(acct.provider, &rest) {
            found.push((name.clone(), acct.provider, project, id));
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 if on_host > 0 => Err(LocateError(format!(
            "{url:?} is not {what}: expected {}",
            page.shapes
        ))),
        0 => Err(LocateError(match account {
            Some(name) => format!("{url:?} is not on the host of account {name:?}"),
            None => format!(
                "{url:?} is not on the host of any configured account, so bridgewatch has no \
                 token for it"
            ),
        })),
        _ => Err(LocateError(format!(
            "{url:?} is on the host of more than one account ({}); name one with --account",
            found
                .iter()
                .map(|t| t.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// The part of `url` after an instance's web root, when the URL is on it: the
/// path below a GitLab `base_url` (path prefix included), or below a github
/// account's web origin. Query and fragment are dropped.
pub(crate) fn rest_on(
    provider: Provider,
    base_url: &str,
    url_origin: &str,
    url: &str,
) -> Option<String> {
    let root = match provider {
        Provider::Gitlab => base_url.trim().trim_end_matches('/').to_string(),
        Provider::Github => crate::client::github::web_origin(base_url)
            .trim_end_matches('/')
            .to_string(),
    };
    let root_origin = crate::oauth::origin_of(&root)?;
    if root_origin != url_origin {
        return None;
    }
    let root_path = root
        .split_once("://")
        .map(|(_, r)| r)
        .and_then(|r| r.find('/').map(|i| r[i..].to_string()))
        .unwrap_or_default();
    let after_origin = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = after_origin
        .find('/')
        .map(|i| &after_origin[i..])
        .unwrap_or("/");
    let path = path.split(['?', '#']).next().unwrap_or("");
    let rest = path.strip_prefix(root_path.as_str())?;
    if !root_path.is_empty() && !rest.starts_with('/') {
        return None;
    }
    Some(rest.to_string())
}

/// `(project, job id)` out of the path below an account's root.
fn parse_path(provider: Provider, rest: &str) -> Option<(ProjectRef, u64)> {
    let rest = rest.trim_matches('/');
    match provider {
        Provider::Gitlab => {
            let (project, after) = rest.split_once("/-/jobs/")?;
            let id = after.split('/').next()?.parse::<u64>().ok()?;
            let project = project.trim_matches('/');
            if !project.contains('/') || !project.split('/').all(is_path_segment) {
                return None;
            }
            Some((ProjectRef::Path(project.to_string()), id))
        }
        Provider::Github => {
            let parts: Vec<&str> = rest.split('/').collect();
            match parts.as_slice() {
                [owner, repo, "actions", "runs", run, "job", id, ..]
                    if is_path_segment(owner)
                        && is_path_segment(repo)
                        && run.parse::<u64>().is_ok() =>
                {
                    let id = id.parse::<u64>().ok()?;
                    Some((ProjectRef::Path(format!("{owner}/{repo}")), id))
                }
                _ => None,
            }
        }
    }
}

/// `(project, pipeline or run id)` out of the path below an account's root.
fn parse_pipeline_path(provider: Provider, rest: &str) -> Option<(ProjectRef, u64)> {
    let rest = rest.trim_matches('/');
    match provider {
        Provider::Gitlab => {
            let (project, after) = rest.split_once("/-/pipelines/")?;
            let id = after.split('/').next()?.parse::<u64>().ok()?;
            let project = project.trim_matches('/');
            if !project.contains('/') || !project.split('/').all(is_path_segment) {
                return None;
            }
            Some((ProjectRef::Path(project.to_string()), id))
        }
        Provider::Github => {
            let parts: Vec<&str> = rest.split('/').collect();
            let (owner, repo, run) = match parts.as_slice() {
                [owner, repo, "actions", "runs", run] => (owner, repo, run),
                [owner, repo, "actions", "runs", run, "attempts", n]
                    if n.parse::<u64>().is_ok() =>
                {
                    (owner, repo, run)
                }
                _ => return None,
            };
            if !is_path_segment(owner) || !is_path_segment(repo) {
                return None;
            }
            let id = run.parse::<u64>().ok()?;
            Some((ProjectRef::Path(format!("{owner}/{repo}")), id))
        }
    }
}

/// A group, project, owner or repository name: the characters GitLab and
/// GitHub allow in one, and nothing that could escape a path segment.
fn is_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// The end of a job's log, as the tray shows it: [`LogView::tail`].
pub async fn log_tail(client: &dyn CiClient, target: &JobTarget) -> Result<LogTail, ClientError> {
    log(client, target, &LogView::tail()).await
}

/// A job's log, as much of it as `view` asks for.
pub async fn log(
    client: &dyn CiClient,
    target: &JobTarget,
    view: &LogView,
) -> Result<LogTail, ClientError> {
    client.job_log(&target.project, target.job_id, view).await
}

/// Retry or play one job, and log that it was done.
///
/// ⛔ The client refuses a write unless the account has `actions = true`
/// ([`ClientError::ActionsDisabled`]), whoever asks; the caller's own check,
/// where it has one, is a courtesy and never the guard.
///
/// Every outcome is logged at `info`, refusals included: a write is rare, it
/// is the one thing this app does that changes somebody else's system, and
/// "did the tray just retry that?" deserves an answer in the log file.
pub async fn perform(
    client: &dyn CiClient,
    target: &JobTarget,
    action: JobAction,
) -> Result<JobActionOutcome, ClientError> {
    let result = match action {
        JobAction::Retry => client.retry_job(&target.project, target.job_id).await,
        JobAction::Play => client.play_job(&target.project, target.job_id).await,
        JobAction::Cancel => client.cancel_job(&target.project, target.job_id).await,
    };
    match &result {
        Ok(outcome) => tracing::info!(
            account = %target.account,
            project = %target.project,
            job = target.job_id,
            action = action.as_str(),
            outcome = "done",
            new_job = ?outcome.job_id,
            "job action"
        ),
        Err(e) => tracing::info!(
            account = %target.account,
            project = %target.project,
            job = target.job_id,
            action = action.as_str(),
            outcome = "refused",
            error = %e,
            "job action"
        ),
    }
    result
}

/// Cancel a pipeline or retry its failed jobs, and log that it was done, as
/// [`perform`] does for a job. Guarded in the client by `actions = true`.
pub async fn perform_pipeline(
    client: &dyn CiClient,
    target: &PipelineTarget,
    action: PipelineAction,
) -> Result<(), ClientError> {
    let result = match action {
        PipelineAction::Cancel => {
            client
                .cancel_pipeline(&target.project, target.pipeline_id)
                .await
        }
        PipelineAction::RetryFailed => {
            client
                .retry_pipeline(&target.project, target.pipeline_id)
                .await
        }
    };
    match &result {
        Ok(()) => tracing::info!(
            account = %target.account,
            project = %target.project,
            pipeline = target.pipeline_id,
            action = action.as_str(),
            outcome = "done",
            "pipeline action"
        ),
        Err(e) => tracing::info!(
            account = %target.account,
            project = %target.project,
            pipeline = target.pipeline_id,
            action = action.as_str(),
            outcome = "refused",
            error = %e,
            "pipeline action"
        ),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_origins_are_normalised_and_held_to_the_account() {
        let gitlab = Account::for_instance(Provider::Gitlab, "https://GitLab.example:443/root");
        assert_eq!(web_origins(&gitlab), ["https://gitlab.example"]);

        let github = Account::for_instance(Provider::Github, "https://api.github.com");
        assert_eq!(
            web_origins(&github),
            ["https://api.github.com", "https://github.com"]
        );

        let server = Account::for_instance(Provider::Github, "https://ghe.example/api/v3");
        assert_eq!(web_origins(&server), ["https://ghe.example"]);
    }
}
