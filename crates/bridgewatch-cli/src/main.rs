// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! `bridgewatch` — the command-line face of the bridge-aware GitLab monitor.
//!
//! Everything the tray does, without the tray: a one-shot verdict for scripts
//! and CI, config tooling, a headless watch loop, and the fixture recorder the
//! test suite is built from.

#![forbid(unsafe_code)]

mod auth;
mod render;
mod wait;

use std::future::Future;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use bridgewatch_core::actions::{self, JobAction, JobTarget, PipelineAction, PipelineTarget};
use bridgewatch_core::client::fixture::ScrubMode;
use bridgewatch_core::client::log::printable_line;
use bridgewatch_core::client::{
    CiClient, ClientError, FixtureTransport, LogView, RequestRing, ReqwestTransport, Transport,
    client_for,
};
use bridgewatch_core::config::{self, Config, ProjectRef};
use bridgewatch_core::eta::EtaHistory;
use bridgewatch_core::notify::NotifyLedger;
use bridgewatch_core::poll::Poller;
use bridgewatch_core::token::{Secret, SystemTokenProvider, TokenProvider};
use bridgewatch_core::verdict::{IconState, Snapshot};
use clap::{Args, Parser, Subcommand};

/// Exit codes, a stable and documented set.
///
/// ⛔ The verdict codes and the error codes never overlap. They used to: a
/// config that failed to load came back through `anyhow` as `1`, which is also
/// `failed`, and clap reports a usage error as `2`, which is also
/// `deployed_with_failure`. A script branching on "did it deploy" could not
/// tell a red pipeline from a typo in its own command line. The error codes
/// are the BSD `sysexits.h` ones, which nothing here uses for a verdict.
mod exit {
    /// `check`/`watch`/`wait`: deployed, or green with nothing to deploy. Every other
    /// command: it did what it was asked.
    pub const OK: i32 = 0;
    /// `check`/`watch`: something failed. `fixture scrub --check`: a fixture
    /// would change. `retry`/`play`: the person at the prompt said no, so
    /// nothing was sent.
    pub const FAILED: i32 = 1;
    /// `check`/`watch`: deployed, but something else failed.
    pub const DEPLOYED_WITH_FAILURE: i32 = 2;
    /// `check`/`watch`: still in flight, parked at a gate, or cancelled.
    pub const PENDING: i32 = 3;
    /// `check`/`watch`: no verdict. Nothing matched, or a request failed and
    /// what is known shows no failure; the errors are printed. `wait`: the
    /// commit's pipeline was skipped, it has none after the grace, or a
    /// request was refused for good (401, 403, 404, or an answer that cannot be
    /// read to its end).
    pub const UNKNOWN: i32 = 4;
    /// The command line is wrong: clap's own errors, a `--watch` or
    /// `--account` naming nothing configured, or a `fixture scrub` directory
    /// with no recordings in it. `EX_USAGE`.
    pub const USAGE: i32 = 64;
    /// Something else failed before there was a verdict: a token that would
    /// not resolve, an unreadable fixture, a failed recording, I/O.
    /// `EX_SOFTWARE`.
    pub const ERROR: i32 = 70;
    /// The configuration file is missing, is not TOML, or does not describe a
    /// workable setup. `EX_CONFIG`.
    pub const CONFIG: i32 = 78;
    /// `wait --timeout` ran out before the commit's pipeline had a verdict.
    /// The number `timeout(1)` uses, so a script can treat both alike.
    pub const TIMEOUT: i32 = 124;

    /// The table printed at the foot of `--help`, and the one the README
    /// quotes. A test holds it to the constants above.
    pub const HELP: &str = "\
Exit codes:
  0   check/watch/wait: deployed or succeeded_no_deploy; any other command: success
  1   check/watch/wait: failed; fixture scrub --check: a fixture would change; retry/play: answered no
  2   check/watch/wait: deployed_with_failure
  3   check/watch: running, parked_gate or canceled; wait: parked_gate or canceled, or interrupted
  4   check/watch: unknown (nothing matched, or a request failed; errors on stderr); wait: skipped, unknown for good, no pipeline after --no-pipeline-grace, or a request that no retry will change (401, 403, 404, or a list or an answer that is too long or does not say where it goes on)
  64  usage error: bad arguments, a --watch, --account or job URL that names nothing configured, a fixture scrub directory with no recordings, or retry/play with no terminal and no --yes
  70  any other error (token, fixture, recording, I/O, or a log or job request that failed)
  78  the configuration is missing, unreadable or invalid, or retry/play on an account without actions = true
  124 wait: --timeout ran out before the commit's pipeline had a verdict";
}

/// A failure, with the exit code it maps to.
///
/// `?` on an `anyhow::Error` lands on [`exit::ERROR`]; the two places that know
/// better — loading the config and naming a watch — say so explicitly.
#[derive(Debug)]
struct Failure {
    code: i32,
    error: anyhow::Error,
}

impl Failure {
    fn new(code: i32, error: impl Into<anyhow::Error>) -> Self {
        Self {
            code,
            error: error.into(),
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::new(exit::ERROR, error)
    }
}

type Outcome = std::result::Result<i32, Failure>;

#[derive(Debug, Parser)]
#[command(
    name = "bridgewatch",
    version,
    about = "Bridge-aware monitor for GitLab CI and GitHub Actions: walks each bridge (a trigger job, or one workflow run of a push) into its jobs and derives a deploy verdict.",
    long_about = None,
    after_help = exit::HELP,
)]
struct Cli {
    #[command(flatten)]
    config: ConfigArgs,
    #[command(subcommand)]
    command: Command,
}

/// ⛔ Declared once, on the top-level parser, with `global = true`: it was
/// flattened into each subcommand instead, so `bridgewatch --config x check`
/// — the order the README shows — was rejected, and so was `--config` on
/// `config schema` and `fixture scrub`, which took no config at all.
#[derive(Debug, Args, Clone)]
struct ConfigArgs {
    /// Path to config.toml. Falls back to $BRIDGEWATCH_CONFIG (an empty value
    /// counts as unset), then the platform config directory.
    //
    // ⚠ Not `env = "BRIDGEWATCH_CONFIG"`: clap reads an empty variable as an
    // empty path and refuses it with a usage error, while the app treats
    // `BRIDGEWATCH_CONFIG=""` as unset. `config::resolve_path` reads the
    // variable itself, so both front ends agree.
    #[arg(long, short, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the current verdict once and exit with a code that says what it is.
    Check(CheckArgs),
    /// Inspect and validate the configuration file.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Record a pipeline into a test fixture directory.
    Fixture {
        #[command(subcommand)]
        action: FixtureAction,
    },
    /// Poll continuously, printing one line per change.
    Watch(WatchArgs),
    /// Wait for one commit's pipeline on a watch to finish, then exit with its
    /// verdict code. For scripts and coding agents. Changes nothing on GitLab or
    /// GitHub; deploy times it learns are saved locally, as `check` does.
    Wait(wait::WaitArgs),
    /// Sign in with GitHub or GitLab, sign out, or show who is signed in, for
    /// an account whose token source is token = { oauth = .. }.
    Auth {
        #[command(subcommand)]
        action: auth::AuthAction,
    },
    /// Print the end of a job's log (the last 40 lines), from its page URL.
    ///
    /// Read-only. The URL is a GitLab job page
    /// (https://<host>/<group>/<project>/-/jobs/<id>) or a GitHub one
    /// (https://github.com/<owner>/<repo>/actions/runs/<run>/job/<id>), and
    /// is matched to a configured account by its host.
    Log(LogArgs),
    /// Retry a failed or canceled job, from its page URL; or, with --failed
    /// and a pipeline's page URL, run that pipeline's failed jobs again (on
    /// GitLab its canceled jobs too). A WRITE: the account needs actions = true, and it asks first unless --yes.
    Retry(RetryArgs),
    /// Start a manual GitLab job, from its page URL. A WRITE: the account
    /// needs actions = true, and it asks first unless --yes.
    Play(JobActionArgs),
    /// Cancel a running job, or a whole pipeline, from its page URL. On
    /// GitHub a job's whole workflow run is canceled, since GitHub cancels
    /// runs, not jobs. On GitLab, pipelines a pipeline started can be
    /// canceled with it. A WRITE: the account needs actions = true, and
    /// it asks first unless --yes.
    Cancel(JobActionArgs),
    /// Print the config.toml the setup wizard would write, from flags.
    ///
    /// Non-interactive and offline: nothing is fetched, no token is read, and
    /// nothing is written. When the config file already exists it is EDITED
    /// (comments and other watches kept) and the result printed. Write it to a
    /// NEW file, check it, then move it over the config: never redirect onto
    /// the config itself, which the shell empties before init reads it.
    Init(Box<InitArgs>),
}

/// `--provider`, spelled exactly as the config key is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum ProviderArg {
    Gitlab,
    Github,
}

impl From<ProviderArg> for config::Provider {
    fn from(p: ProviderArg) -> Self {
        match p {
            ProviderArg::Gitlab => config::Provider::Gitlab,
            ProviderArg::Github => config::Provider::Github,
        }
    }
}

#[derive(Debug, Args)]
struct InitArgs {
    /// Which CI provider the account talks to.
    #[arg(long, value_enum, default_value_t = ProviderArg::Gitlab)]
    provider: ProviderArg,
    /// Numeric project id or group/project path for GitLab, owner/repo for
    /// GitHub (a project or repository URL works too).
    #[arg(long)]
    project: String,
    /// Instance root. Defaults to https://gitlab.com, or to
    /// https://api.github.com with --provider github.
    //
    // ⚠ Not a clap `default_value`: the default depends on another flag, and a
    // fixed one would put https://gitlab.com on a github account, where it
    // parses, validates and then 404s every request against a host that has
    // never heard of the API path.
    #[arg(long, value_name = "URL")]
    base_url: Option<String>,
    /// The [accounts.<name>] key. Defaults to one derived from the URL.
    #[arg(long)]
    account: Option<String>,
    /// Branch to watch.
    #[arg(long = "ref", default_value = "main", value_name = "REF")]
    ref_name: String,
    /// The watch id. Defaults to <project>-<ref>.
    #[arg(long, value_name = "ID")]
    watch_id: Option<String>,
    /// GitHub only: the one workflow to follow, by file name (ci.yml) or id.
    /// Empty watches every workflow.
    #[arg(long, value_name = "WORKFLOW")]
    workflow: Option<String>,
    /// Pipeline source (GitLab) or workflow event (GitHub) to accept. May be
    /// repeated.
    #[arg(long = "source", default_value = "push", value_name = "SOURCE")]
    sources: Vec<String>,
    /// Deploy marker job name (or re:<regex>). May be repeated.
    #[arg(long = "deploy-marker", value_name = "JOB")]
    deploy_markers: Vec<String>,
    /// Add a secondary watch for scheduled pipelines on the same branch.
    #[arg(long)]
    schedule: bool,
    /// Add a secondary watch for this ref glob, e.g. "pf/*".
    #[arg(long, value_name = "GLOB")]
    preflight: Option<String>,
    /// Make the new watch primary even when the config already has a primary
    /// watch. Without it the new watch is added as a secondary one there.
    #[arg(long)]
    primary: bool,
    /// Poll interval while a pipeline is live, in seconds.
    #[arg(long, value_name = "SECS")]
    live_secs: Option<u64>,
    /// Sign in with GitHub or GitLab: token = { oauth = true }. With no token
    /// flag, a new account on github.com or gitlab.com gets this, and an
    /// account the file already has keeps its source. Sign in with
    /// `bridgewatch auth login --account <name>` once the file is saved.
    #[arg(long, group = "token")]
    oauth: bool,
    /// Sign in through an OAuth application of your own, as GitHub
    /// Enterprise Server and self-managed GitLab need: token = { oauth = {
    /// client_id = "..." } }. Implies --oauth.
    #[arg(
        long,
        value_name = "ID",
        conflicts_with_all = ["glab", "gh", "token_env", "token_keyring", "token_command"]
    )]
    oauth_client_id: Option<String>,
    /// Use glab's keyring item for this instance (glab:<host>:token).
    #[arg(long, group = "token")]
    glab: bool,
    /// Use gh's keyring item for this host (gh:<host>, active-account slot).
    #[arg(long, group = "token")]
    gh: bool,
    /// Read the token from this environment variable.
    #[arg(long, group = "token", value_name = "VAR")]
    token_env: Option<String>,
    /// Read the token from this keyring service (user "").
    #[arg(long, group = "token", value_name = "SERVICE")]
    token_keyring: Option<String>,
    /// Run this program for the token: the program and its arguments, which
    /// may start with '-'. Must come LAST: it takes everything after it.
    //
    // ⛔ `allow_hyphen_values`: without it clap refused `gh auth token
    // --hostname <host>`, the README's own GHES recipe, as an unexpected
    // argument. The price is that it swallows any flag written after it.
    #[arg(
        long,
        group = "token",
        value_name = "ARG",
        num_args = 1..,
        allow_hyphen_values = true
    )]
    token_command: Vec<String>,
}

#[derive(Debug, Args)]
struct LogArgs {
    /// The job's page URL.
    url: String,
    /// The account to use, when more than one is on the URL's host.
    #[arg(long)]
    account: Option<String>,
    /// Print the lines and whether the log was cut short as JSON.
    #[arg(long)]
    json: bool,
    /// Keep the last N lines instead of the last 40, reading more of the log's
    /// end to find them (at most 4 MiB).
    #[arg(long, value_name = "N", conflicts_with = "all", value_parser = clap::value_parser!(u32).range(1..))]
    lines: Option<u32>,
    /// Keep every line of the log's last 4 MiB.
    #[arg(long)]
    all: bool,
    /// With --json, add each line's colours and weights (`styles`).
    #[arg(long, requires = "json")]
    styles: bool,
}

#[derive(Debug, Args)]
struct RetryArgs {
    #[command(flatten)]
    target: JobActionArgs,
    /// The URL is a pipeline's page: run its failed jobs again (GitLab's
    /// pipeline retry, GitHub's re-run of failed jobs). That pipeline only,
    /// never a child pipeline behind one of its bridges.
    #[arg(long)]
    failed: bool,
}

#[derive(Debug, Args)]
struct JobActionArgs {
    /// The job's page URL (or the pipeline's, for cancel and retry --failed).
    url: String,
    /// The account to use, when more than one is on the URL's host.
    #[arg(long)]
    account: Option<String>,
    /// Do not ask. Required when there is no terminal to ask on.
    #[arg(long, short)]
    yes: bool,
}

#[derive(Debug, Args)]
struct CheckArgs {
    /// Only this watch. May be repeated.
    #[arg(long = "watch", value_name = "ID")]
    watches: Vec<String>,
    /// Print the Snapshot as JSON instead of a table.
    #[arg(long)]
    json: bool,
    /// Answer from a recorded fixture directory instead of the network. Every
    /// account is served by it, so no token is resolved and nothing is sent.
    #[arg(long, value_name = "DIR")]
    fixture: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct WatchArgs {
    /// Only this watch. May be repeated.
    #[arg(long = "watch", value_name = "ID")]
    watches: Vec<String>,
    /// Print one JSON object per line instead of text: the Snapshot on each
    /// change, and {"notify": {..}} for each notification.
    #[arg(long)]
    json: bool,
    /// With --json: only show the watches. No notification is announced and
    /// neither the notification ledger nor the deploy times are written, so the
    /// programs that announce still do. The snapshot is printed on every poll,
    /// and the run ends at the next one once nobody reads it. A sign-in that
    /// runs out is renewed and saved, as by every command.
    #[arg(long, requires = "json")]
    read_only: bool,
    /// Stop after this many ticks and exit with the last tick's verdict code.
    /// Mostly for testing.
    #[arg(long, value_name = "N")]
    ticks: Option<u32>,
    /// Answer from a recorded fixture directory instead of the network, as
    /// `check --fixture` does.
    #[arg(long, value_name = "DIR")]
    fixture: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Print the path that would be loaded.
    Path,
    /// Load it and report every problem with its line and column. Warnings do
    /// not fail it; an unusable file exits 78.
    Validate {
        /// Print `{"path", "ok", "problems"}` on stdout instead, with the same
        /// exit code.
        #[arg(long)]
        json: bool,
    },
    /// Print the JSON Schema for config.toml.
    Schema,
    /// Print the configuration as loaded, with every default filled in.
    Dump,
}

#[derive(Debug, Subcommand)]
enum FixtureAction {
    /// Re-apply the recording allow-list to fixture directories, in place.
    ///
    /// Recordings made before the allow-list existed, or before it changed,
    /// carry fields the engine does not read — and a raw GitLab payload
    /// includes real names, email addresses, commit messages and runner
    /// descriptions. Fixtures are committed to a public repository.
    Scrub {
        /// Fixture directories to rewrite.
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
        /// Report what would change, write nothing, and exit 1 if anything
        /// would.
        #[arg(long)]
        check: bool,
    },
    /// Walk one parent pipeline and write a fixture directory.
    Record {
        /// The parent pipeline id.
        pipeline_id: u64,
        /// Directory to write. Defaults to one named after the pipeline id, in
        /// the current directory.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Which account to use. Defaults to the only one, or to the first
        /// watch's.
        #[arg(long)]
        account: Option<String>,
        /// Project id or path. Defaults to the first watch's on that account.
        #[arg(long)]
        project: Option<String>,
        /// Also record the pipeline list page, not just the one row.
        #[arg(long)]
        list: bool,
    },
}

#[tokio::main]
async fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // `--help` and `--version` arrive here too, as "errors" clap wants
            // printed on stdout; they are successes. Everything else is a usage
            // error, and clap's own code for that (2) is a verdict here.
            let code = if e.use_stderr() {
                exit::USAGE
            } else {
                exit::OK
            };
            let _ = e.print();
            std::process::exit(code);
        }
    };
    let code = match run(cli).await {
        Ok(code) => code,
        Err(Failure { code, error }) => {
            eprintln!("error: {error:#}");
            code
        }
    };
    std::process::exit(code);
}

async fn run(cli: Cli) -> Outcome {
    let config = cli.config;
    match cli.command {
        Command::Config { action } => config_command(&config, action),
        Command::Check(args) => check(&config, args).await,
        Command::Watch(args) => watch(&config, args).await,
        Command::Wait(args) => wait::run(&config, args).await,
        Command::Fixture { action } => fixture(&config, action).await,
        Command::Init(args) => init(&config, *args, &SystemTokenProvider),
        Command::Auth { action } => auth_command(&config, action, &SystemTokenProvider).await,
        Command::Log(args) => job_log(&config, args).await,
        Command::Retry(args) if args.failed => {
            pipeline_action(&config, args.target, PipelineAction::RetryFailed).await
        }
        Command::Retry(args) => job_action(&config, args.target, JobAction::Retry).await,
        Command::Play(args) => job_action(&config, args, JobAction::Play).await,
        Command::Cancel(args) => cancel(&config, args).await,
    }
}

/// Resolve a job URL against the configuration: a URL no account matches is
/// the command line's fault, not the file's.
fn locate_job(
    config: &Config,
    url: &str,
    account: Option<&str>,
) -> std::result::Result<JobTarget, Failure> {
    actions::locate(config, url, account).map_err(|e| Failure::new(exit::USAGE, e))
}

/// The client for the one account a job belongs to, built exactly as the
/// poller builds it. This is where the token is read, so everything that can
/// refuse without one has already had its turn.
fn job_client(
    config: &Config,
    target: &JobTarget,
) -> std::result::Result<Arc<dyn CiClient>, Failure> {
    account_client(config, &target.account)
}

/// [`job_client`] for the account `name`, which `locate` or
/// `locate_pipeline` found in this configuration.
fn account_client(config: &Config, name: &str) -> std::result::Result<Arc<dyn CiClient>, Failure> {
    let account = &config.accounts[name];
    bridgewatch_core::poll::client_for_account(
        name,
        account,
        None,
        Arc::new(SystemTokenProvider),
        RequestRing::new(config.log.keep_requests),
    )
    .map_err(|e| Failure::new(exit::ERROR, e))
}

/// `bridgewatch log <job-url>`.
async fn job_log(config_args: &ConfigArgs, args: LogArgs) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let config = loaded.config;
    let target = locate_job(&config, &args.url, args.account.as_deref())?;
    let client = job_client(&config, &target)?;
    let view = match (args.lines, args.all) {
        (_, true) => LogView::all(),
        (Some(n), false) => LogView::lines(n as usize),
        (None, false) => LogView::tail(),
    }
    .with_styles(args.styles);
    let tail = actions::log(client.as_ref(), &target, &view)
        .await
        .map_err(|e| Failure::new(exit::ERROR, e))?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&tail)?);
        return Ok(exit::OK);
    }
    if tail.truncated {
        eprintln!("note: the log is long; only its end was read");
    } else if let Some(n) = tail.omitted {
        eprintln!("note: {n} earlier lines are left out; --all shows them");
    }
    if tail.lines.is_empty() {
        eprintln!("the log is empty");
    }
    for line in &tail.lines {
        println!("{line}");
    }
    Ok(exit::OK)
}

/// `bridgewatch retry <job-url>` and `bridgewatch play <job-url>`.
///
/// ⛔ Everything that can say no without a token says it first, in this
/// order: a URL no account matches, an account without `actions = true`, a
/// play on GitHub, and no way to ask (no terminal, no `--yes`). Only then is
/// the token read and the request sent. The client refuses the write again
/// if `actions` is off, whoever calls it; the check here only makes the
/// refusal a config error (78) that arrives before any credential prompt.
async fn job_action(config_args: &ConfigArgs, args: JobActionArgs, action: JobAction) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let config = loaded.config;
    let target = locate_job(&config, &args.url, args.account.as_deref())?;
    send_job_action(&config, target, args.yes, action).await
}

/// `bridgewatch cancel <url>`: a pipeline's page cancels that pipeline, a
/// job's page that job (on GitHub, its run). The same order of refusals as
/// [`job_action`].
async fn cancel(config_args: &ConfigArgs, args: JobActionArgs) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let config = loaded.config;
    let account = args.account.as_deref();
    let pipeline = match actions::locate_pipeline(&config, &args.url, account) {
        Ok(target) => {
            return send_pipeline_action(&config, target, args.yes, PipelineAction::Cancel).await;
        }
        Err(e) => e,
    };
    match actions::locate(&config, &args.url, account) {
        Ok(target) => send_job_action(&config, target, args.yes, JobAction::Cancel).await,
        // Neither: say what is wrong with the kind of page the URL is, so a
        // pipeline's page on two accounts' host asks for --account rather
        // than saying it is not a job's page.
        Err(job) => Err(Failure::new(
            exit::USAGE,
            if looks_like_pipeline_page(&args.url) {
                pipeline
            } else {
                job
            },
        )),
    }
}

/// Whether a URL's path has the shape of a pipeline's page rather than a
/// job's: GitLab's `<project>/-/pipelines/<id>`, or GitHub's
/// `<owner>/<repo>/actions/runs/<run>` (with or without `/attempts/<n>`). The
/// shape is read where each provider puts it, so a project path that only
/// contains those words is not taken for one. For choosing which error to
/// report only.
fn looks_like_pipeline_page(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = path.split('/').skip(1).filter(|p| !p.is_empty()).collect();
    let number = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    match parts.as_slice() {
        [.., "-", "pipelines", id] => number(id),
        [_, _, "actions", "runs", run] => number(run),
        [_, _, "actions", "runs", run, "attempts", n] => number(run) && number(n),
        _ => false,
    }
}

/// `bridgewatch retry --failed <pipeline-url>`.
async fn pipeline_action(
    config_args: &ConfigArgs,
    args: JobActionArgs,
    action: PipelineAction,
) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let config = loaded.config;
    let target = actions::locate_pipeline(&config, &args.url, args.account.as_deref())
        .map_err(|e| Failure::new(exit::USAGE, e))?;
    send_pipeline_action(&config, target, args.yes, action).await
}

/// Refused as a config error (78), before any token is read, unless the
/// account has `actions = true`.
fn actions_allowed(config: &Config, name: &str) -> std::result::Result<(), Failure> {
    if config.accounts[name].actions {
        return Ok(());
    }
    Err(Failure::new(
        exit::CONFIG,
        anyhow::anyhow!("account {name:?}: {}", ClientError::ActionsDisabled),
    ))
}

/// Ask on the terminal unless `yes`: `Ok(false)` when the answer was no.
fn asked(question: &str, verb: &str, yes: bool) -> std::result::Result<bool, Failure> {
    if yes {
        return Ok(true);
    }
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    confirmed(
        question,
        verb,
        terminal,
        &mut stdin.lock(),
        &mut std::io::stderr(),
    )
}

/// Cancel a pipeline or retry its failed jobs, once everything that can say
/// no without a token has.
async fn send_pipeline_action(
    config: &Config,
    target: PipelineTarget,
    yes: bool,
    action: PipelineAction,
) -> Outcome {
    actions_allowed(config, &target.account)?;
    let gitlab = target.provider == config::Provider::Gitlab;
    let noun = if gitlab { "pipeline" } else { "workflow run" };
    // GitLab's pipeline retry runs the canceled jobs again too; GitHub's re-run
    // is of the failed ones.
    let jobs = if gitlab {
        "failed and canceled jobs"
    } else {
        "failed jobs"
    };
    let mut question = format!(
        "{} {noun} {} in {} (account {:?})?",
        match action {
            PipelineAction::Cancel => "Cancel".to_string(),
            PipelineAction::RetryFailed => format!("Retry the {jobs} of"),
        },
        target.pipeline_id,
        target.project,
        target.account
    );
    // ⛔ GitLab cancels a child with its parent when the trigger job depends on
    // it, and nothing read here says whether this pipeline has one.
    if gitlab && action == PipelineAction::Cancel {
        question.push_str(" Pipelines it started can be canceled with it.");
    }
    let verb = match action {
        PipelineAction::Cancel => "cancel",
        PipelineAction::RetryFailed => "retry",
    };
    if !asked(&question, verb, yes)? {
        return Ok(exit::FAILED);
    }
    let client = account_client(config, &target.account)?;
    actions::perform_pipeline(client.as_ref(), &target, action)
        .await
        .map_err(|e| Failure::new(exit::ERROR, e))?;
    match action {
        PipelineAction::Cancel => println!("canceled {noun} {}", target.pipeline_id),
        PipelineAction::RetryFailed => {
            println!("retrying the {jobs} of {noun} {}", target.pipeline_id)
        }
    }
    Ok(exit::OK)
}

/// Retry, play or cancel a job, once everything that can say no without a
/// token has.
async fn send_job_action(
    config: &Config,
    target: JobTarget,
    yes: bool,
    action: JobAction,
) -> Outcome {
    actions_allowed(config, &target.account)?;
    if action == JobAction::Play && target.provider == config::Provider::Github {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!("GitHub Actions has no manual jobs to start; play is a GitLab action"),
        ));
    }
    let github_cancel = action == JobAction::Cancel && target.provider == config::Provider::Github;
    let question = format!(
        "{} job {} in {} (account {:?}){}?",
        match action {
            JobAction::Retry => "Retry",
            JobAction::Play => "Start manual",
            JobAction::Cancel if github_cancel => "Cancel the whole workflow run of",
            JobAction::Cancel => "Cancel",
        },
        target.job_id,
        target.project,
        target.account,
        if github_cancel {
            ", since GitHub cancels runs, not jobs"
        } else {
            ""
        }
    );
    if !asked(&question, action.as_str(), yes)? {
        return Ok(exit::FAILED);
    }
    let client = job_client(config, &target)?;
    let outcome = actions::perform(client.as_ref(), &target, action)
        .await
        .map_err(|e| Failure::new(exit::ERROR, e))?;
    let done = match action {
        JobAction::Retry => "retried",
        JobAction::Play => "started",
        JobAction::Cancel if github_cancel => "canceled the workflow run of",
        JobAction::Cancel => "canceled",
    };
    match (outcome.job_id, outcome.web_url) {
        (_, Some(url)) => println!("{done} job {}: {url}", target.job_id),
        (Some(id), None) => println!("{done} job {} as job {id}", target.job_id),
        (None, None) => println!("{done} job {}", target.job_id),
    }
    Ok(exit::OK)
}

/// Ask `question` on `err` and read the answer from `input`: only "y" or
/// "yes" sends. With no terminal there is nobody to ask, which is a usage
/// error rather than a no. `main` passes the process's stdin and stderr.
fn confirmed(
    question: &str,
    verb: &str,
    terminal: bool,
    input: &mut dyn std::io::BufRead,
    err: &mut dyn std::io::Write,
) -> std::result::Result<bool, Failure> {
    if !terminal {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!(
                "not sending a {verb} without a confirmation: there is no terminal to ask on, \
                 so pass --yes"
            ),
        ));
    }
    write!(err, "{question} [y/N] ")?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Ok(true);
    }
    writeln!(err, "nothing sent")?;
    Ok(false)
}

/// `bridgewatch init`: the wizard's `build_config`, answered from flags.
///
/// `store` is read only when `--account` moves an account that reads its own
/// entry to another server: see [`bind_before_repoint`].
fn init(config_args: &ConfigArgs, args: InitArgs, store: &dyn TokenProvider) -> Outcome {
    use bridgewatch_core::config::{OAuthSource, TokenSource};
    use bridgewatch_core::wizard::{self, WizardAnswers, WizardError};

    let usage = |e: WizardError| Failure::new(exit::USAGE, e);
    let provider: config::Provider = args.provider.into();
    let base_url = args.base_url.unwrap_or_else(|| provider.default_base_url());
    let project = wizard::parse_project_input(&args.project, provider, &base_url).map_err(usage)?;
    // ⛔ The two CLI flags are not interchangeable and neither is a synonym for
    // "the provider's CLI": `glab` and `gh` write different service names, so
    // the wrong one names an item that does not exist and the failure arrives
    // later as "no such entry" rather than here as a typo.
    if args.glab && provider == config::Provider::Github {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!("--glab is gitlab's keyring item; use --gh for a github account"),
        ));
    }
    if args.gh && provider == config::Provider::Gitlab {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!("--gh is github's keyring item; use --glab for a gitlab account"),
        ));
    }
    let path = config::resolve_path(config_args.config.as_deref());
    let existing = match std::fs::read_to_string(&path) {
        Ok(raw) => Some(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(Failure::new(
                exit::CONFIG,
                anyhow::anyhow!("{}: {e}", path.display()),
            ));
        }
    };
    let named = args.account.is_some();
    let account = args
        .account
        .unwrap_or_else(|| wizard::suggest_account_name(provider, &base_url));
    // The account the file already has under that name, read leniently and
    // without validation: one unknown key elsewhere in the file must not make
    // it look absent. A file that does not parse at all is refused by
    // `build_config` with its own message.
    let current = existing
        .as_deref()
        .and_then(|raw| config::parse_lenient(raw, &path).ok())
        .and_then(|(c, _)| c.accounts.get(&account).cloned());
    let same_instance = current
        .as_ref()
        .is_some_and(|a| same_instance(a, provider, &base_url));
    // ⛔ A derived name is the host's first label, so gitlab.com and
    // gitlab.acme.com are both "gitlab". Repointing the existing account to
    // another host silently is how one instance's token reaches the other;
    // only an explicit --account may do it.
    if let Some(a) = current.as_ref().filter(|_| !same_instance && !named) {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!(
                "account {account:?} in {} is on {} ({}), and this init is for {} ({}). Pass \
                 --account <new-name> to add a new account for {}, or edit the file to move \
                 {account:?}",
                path.display(),
                a.base_url,
                a.provider.as_str(),
                base_url,
                provider.as_str(),
                base_url,
            ),
        ));
    }
    // An explicit --account moving an existing account: where it was, and
    // whether it read its own entry there.
    let repointed_from = current
        .as_ref()
        .filter(|_| !same_instance)
        .map(|a| a.base_url.clone());
    let moved_own = current
        .as_ref()
        .filter(|_| !same_instance)
        .filter(|a| matches!(a.token, TokenSource::Own(true)));
    // The source already in the file, on this same instance only: a token
    // source never carries across hosts.
    let kept_source = current
        .as_ref()
        .filter(|_| same_instance)
        .map(|a| a.token.clone());
    let any_flag = args.glab
        || args.gh
        || args.token_env.is_some()
        || args.token_keyring.is_some()
        || !args.token_command.is_empty()
        || args.oauth
        || args.oauth_client_id.is_some();
    // Kept, not chosen now: the file accepted it, so it is not re-checked as
    // though it had just been typed. `--oauth` alone on an account that already
    // signs in keeps that source too, client id and all.
    let mut kept = false;
    let token = if args.glab || args.gh {
        let service = wizard::cli_service_for(provider, &base_url)
            .ok_or_else(|| Failure::new(exit::USAGE, anyhow::anyhow!("--base-url has no host")))?;
        TokenSource::Keyring {
            service,
            user: String::new(),
        }
    } else if let Some(var) = args.token_env {
        TokenSource::Env(var)
    } else if let Some(service) = args.token_keyring {
        TokenSource::Keyring {
            service,
            user: String::new(),
        }
    } else if !args.token_command.is_empty() {
        TokenSource::Command(args.token_command)
    } else if let Some(client_id) = args.oauth_client_id {
        TokenSource::Oauth(OAuthSource {
            client_id: Some(client_id),
        })
    } else if let Some(source @ TokenSource::Oauth(_)) = kept_source.clone().filter(|_| args.oauth)
    {
        kept = true;
        source
    } else if args.oauth {
        TokenSource::Oauth(OAuthSource::default())
    } else if let Some(source) = kept_source {
        kept = true;
        source
    } else {
        default_token_source(provider, &base_url)
    };
    // The sign-in step is printed when this run chose a sign-in: a flag, or the
    // default for a new account. A source kept without any flag is as it was.
    let announce = !(kept && !any_flag);
    let watch_id = args
        .watch_id
        .unwrap_or_else(|| wizard::suggest_watch_id(&project.to_string(), &args.ref_name));
    let answers = WizardAnswers {
        provider,
        account,
        base_url,
        token,
        project: Some(project),
        watch_id,
        ref_name: args.ref_name,
        workflow: args.workflow,
        group: Default::default(),
        expect: Vec::new(),
        sources: args.sources,
        deploy_markers: args.deploy_markers,
        schedule_watch: args.schedule,
        preflight_ref: args.preflight,
        primary: args.primary,
        notify: None,
        launch_at_login: None,
        live_secs: args.live_secs,
        watches: Vec::new(),
    };

    let built = if kept {
        wizard::build_config_keeping_token(&answers, existing.as_deref())
    } else {
        wizard::build_config(&answers, existing.as_deref())
    };
    match built {
        Ok(built) => {
            prepare_move(&answers.account, moved_own, store)?;
            for w in &built.warnings {
                eprintln!("warning: {}: {}", w.path, w.message);
            }
            if let Some(from) = repointed_from.as_deref()
                && let Some(note) = repoint_note(
                    from,
                    &answers.base_url,
                    moved_own.is_some(),
                    matches!(answers.token, TokenSource::Own(true)),
                )
            {
                eprintln!("{note}");
            }
            if let Some(primary) = &built.secondary_because {
                eprintln!(
                    "note: added {:?} as role = \"secondary\" because {primary:?} is already \
                     primary; pass --primary to make it primary too",
                    answers.watch_id
                );
            }
            eprintln!(
                "{} {} (nothing written)",
                if built.edited_existing {
                    "edited"
                } else {
                    "new file for"
                },
                path.display()
            );
            print!("{}", built.toml);
            if let Some(next) =
                next_step(&answers, &path, config_args.config.is_some()).filter(|_| announce)
            {
                eprintln!("{next}");
            }
            Ok(exit::OK)
        }
        Err(WizardError::Answers(issues)) => {
            for i in &issues {
                eprintln!("error: {:?} {}: {}", i.step, i.field, i.message);
            }
            Err(usage(WizardError::Answers(issues)))
        }
        Err(e @ (WizardError::Edit(_) | WizardError::Invalid(_))) => Err(Failure::new(
            exit::CONFIG,
            anyhow::Error::new(e).context(format!("cannot edit {}", path.display())),
        )),
        Err(e) => Err(Failure::new(exit::USAGE, e)),
    }
}

/// The token source `init` writes when no token flag is given: sign-in where
/// this build has a built-in application for the host (github.com and
/// gitlab.com), the wizard's preselection too; bridgewatch's own credential
/// entry anywhere else, where signing in would need a client id of the user's
/// own and so cannot be the silent default.
fn default_token_source(provider: config::Provider, base_url: &str) -> config::TokenSource {
    let account = config::Account::for_instance(provider, base_url);
    let builtin = bridgewatch_core::oauth::BuiltinClients::shipped();
    if bridgewatch_core::oauth::builtin_client_id(&account, &builtin).is_some() {
        config::TokenSource::Oauth(config::OAuthSource::default())
    } else {
        config::TokenSource::Own(true)
    }
}

/// True when an account in the file is on the instance `init` was asked
/// for: the same provider and the same base URL, compared as the core compares
/// instances (lowercase scheme and host, no default port, no trailing slash).
fn same_instance(account: &config::Account, provider: config::Provider, base_url: &str) -> bool {
    let wanted = config::Account::for_instance(provider, base_url);
    let key = |url: &str| {
        let url = url.trim().trim_end_matches('/');
        let origin = bridgewatch_core::oauth::origin_of(url);
        let rest = url
            .split_once("://")
            .and_then(|(_, r)| r.find('/').map(|i| r[i..].to_string()))
            .unwrap_or_default();
        (origin, rest)
    };
    account.provider == provider && key(&account.base_url) == key(&wanted.base_url)
}

/// What `init` tells the user to do after saving the file, when there is
/// something left: an account that signs in has no sign-in stored yet, and
/// nothing reaches the provider until it has.
fn next_step(
    answers: &bridgewatch_core::wizard::WizardAnswers,
    path: &std::path::Path,
    explicit_config: bool,
) -> Option<String> {
    matches!(answers.token, config::TokenSource::Oauth(_)).then(|| {
        // ⛔ Never `>` onto the config itself: the shell empties the file
        // before init reads it, and what is printed is then the new account
        // alone, with every other account, watch and comment gone.
        let config = if explicit_config {
            format!("--config {} ", shell_word(&path.display().to_string()))
        } else {
            String::new()
        };
        format!(
            "next: write this output to a new file, check it, and move it over {} (never \
             redirect it onto that file: the shell empties it before init reads it); then \
             sign in: bridgewatch {config}auth login --account {}",
            path.display(),
            shell_word(&answers.account)
        )
    })
}

/// When `init` moves an account that reads its own entry (`moved_own`, the
/// account as it was), [`bind_before_repoint`]; otherwise nothing.
fn prepare_move(
    account: &str,
    moved_own: Option<&config::Account>,
    store: &dyn TokenProvider,
) -> Result<(), Failure> {
    match moved_own {
        Some(old) => bind_before_repoint(account, old, store),
        None => Ok(()),
    }
}

/// Before `init` prints a file that moves an account which reads its own entry
/// to another server: tie a token bridgewatch 1.x stored for it (bound to no
/// server until first used) to the server it is leaving, so the move cannot
/// carry it to the new one. If that cannot be done (a locked store, a failed
/// read), nothing is printed: the move is refused, with the store's error.
///
/// ⚠️ This reads the credential store, which on macOS can prompt once. Only
/// this case reads it; every other `init` touches no credential.
fn bind_before_repoint(
    account: &str,
    old: &config::Account,
    store: &dyn TokenProvider,
) -> Result<(), Failure> {
    bridgewatch_core::token::bind_legacy_own(account, old, store)
        .map(|_| ())
        .map_err(|e| {
            // The store's own words. Only a store error can come back from a
            // read and a write, and its service name, which names the account
            // the user just typed, is left out of the line.
            let e = match e {
                bridgewatch_core::token::TokenError::Store { message, .. } => message,
                _ => "the credential store did not answer".to_string(),
            };
            Failure::new(
                exit::ERROR,
                anyhow::anyhow!(
                    "the token bridgewatch 1.x stored for this account is not tied to a server \
                     yet, and it could not be tied to {} before the move ({e}), so nothing was \
                     printed. Unlock the credential store, or make it readable, and run init \
                     again",
                    bridgewatch_core::oauth::origin_of(&old.base_url)
                        .unwrap_or_else(|| "the old server".into())
                ),
            )
        })
}

/// What `init` says when `--account` moves an account to another server and
/// the account reads its own entry there: a token it stored on the old server
/// (`kept`) is bound to that server and is not sent, so the account polls
/// nothing until a token is saved for the new one.
///
/// Takes only the two addresses: neither is a secret, and nothing the
/// account holds goes into the sentence.
fn repoint_note(from: &str, to: &str, kept: bool, own_now: bool) -> Option<String> {
    if !own_now {
        return None;
    }
    let from_host =
        bridgewatch_core::oauth::host_of(from).unwrap_or_else(|| "the old server".into());
    let to_host = bridgewatch_core::oauth::host_of(to).unwrap_or_else(|| "the new one".into());
    let consequence = if kept {
        format!("A token it stored stays with {from_host} and is not sent to {to_host}: save")
    } else {
        "It reads its own stored token from now on: save".to_string()
    };
    Some(format!(
        "note: this moves the account from {} to {}. {consequence} a token for the new server \
         in the app's Settings (Accounts, Token source) before checking it",
        from.trim_end_matches('/'),
        to.trim_end_matches('/'),
    ))
}

/// A word a POSIX shell reads back as itself: bare when it is only safe
/// characters, single-quoted otherwise.
fn shell_word(text: &str) -> String {
    let safe = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c));
    if safe {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The crates `[log].level` is scoped to: this binary and the engine under it.
///
/// ⚠ `CARGO_CRATE_NAME` rather than the literal: the package is
/// `bridgewatch-cli`, but the target is `[[bin]] name = "bridgewatch"`, so the
/// crate rustc compiles (and the target `tracing` stamps on every event from
/// this file) is `bridgewatch`.
const OWN_CRATES: &[&str] = &[env!("CARGO_CRATE_NAME"), "bridgewatch_core"];

/// Initialise tracing. A non-empty `RUST_LOG` wins; otherwise the config's
/// `log.level`, applied to bridgewatch's own crates with everything else left
/// at `warn`.
///
/// ⛔ This is the README's documented rule and it used to be the app's alone:
/// the level went to EVERY crate, and a set-but-empty `RUST_LOG` (a leftover
/// `export RUST_LOG=` in a shell profile) beat the config and silenced the
/// program. `config::log_directive` is now the single answer for both; the
/// other caller is `logging::directive` in `src-tauri/src/logging.rs`.
/// Returns the directive it installed, so the config-loaded line can quote it.
fn init_tracing(level: &str) -> String {
    let directive = tracing_filter(std::env::var("RUST_LOG").ok().as_deref(), level);
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(&directive))
        .with_writer(std::io::stderr)
        // The decision, and the reason it is not the default, are in
        // `config::use_ansi`; `logging::init` in `src-tauri` makes the same
        // call for the same reason.
        .with_ansi(config::use_ansi(
            std::io::stderr().is_terminal(),
            std::env::var("NO_COLOR").ok().as_deref(),
        ))
        .try_init();
    directive
}

/// Install tracing from the loaded file, then log the one `info` line that says
/// what was read.
///
/// ⛔ In this order, and not the other way round: the subscriber is what decides
/// whether the line is printed at all, so a line logged before it is installed
/// is simply lost. `info` is the level for "a person is debugging why the
/// verdict is wrong", and which file answered is the first thing they need.
fn start_logging(loaded: &config::Loaded) {
    let directive = init_tracing(&loaded.config.log.level);
    tracing::info!(
        "{}",
        config::describe_load(
            &format!("using {}", loaded.path.display()),
            Some(&loaded.config),
            &directive
        )
    );
}

/// The filter directive [`init_tracing`] installs, separated out so it can be
/// tested without touching the process-wide subscriber.
fn tracing_filter(rust_log: Option<&str>, level: &str) -> String {
    config::log_directive(rust_log, Some(level), OWN_CRATES)
}

/// `path:line:col` when the offset is known, else just the path.
fn location(path: &std::path::Path, raw: &str, offset: Option<usize>) -> String {
    match offset {
        Some(offset) => {
            let (line, col) = config::line_col(raw, offset);
            format!("{}:{line}:{col}", path.display())
        }
        None => path.display().to_string(),
    }
}

/// Load the configuration, printing every diagnostic with its location.
///
/// Any failure is [`exit::CONFIG`]: a file that cannot be used is never a
/// verdict about a pipeline.
fn load(args: &ConfigArgs) -> std::result::Result<config::Loaded, Failure> {
    let path = config::resolve_path(args.config.as_deref());
    match config::load(&path) {
        Ok(loaded) => {
            for w in &loaded.warnings {
                let where_ = location(&loaded.path, &loaded.raw, w.span.as_ref().map(|s| s.start));
                eprintln!("warning: {where_}: {}: {}", w.path, w.message);
            }
            Ok(loaded)
        }
        Err(config::ConfigError::Invalid {
            path,
            diagnostics,
            raw,
        }) => {
            for d in &diagnostics {
                let severity = match d.severity {
                    config::Severity::Error => "error",
                    config::Severity::Warning => "warning",
                };
                let where_ = location(&path, &raw, d.span.as_ref().map(|s| s.start));
                eprintln!("{severity}: {where_}: {}: {}", d.path, d.message);
            }
            Err(Failure::new(
                exit::CONFIG,
                anyhow::anyhow!("{} is not usable", path.display()),
            ))
        }
        // ⛔ M16. A TOML syntax error is the one problem a user most needs a
        // line number for, and it was the one printed without: the span was in
        // the error and nothing turned it into a position.
        Err(config::ConfigError::Parse {
            path,
            message,
            span,
            raw,
        }) => {
            let where_ = location(&path, &raw, span.map(|s| s.start));
            Err(Failure::new(
                exit::CONFIG,
                anyhow::anyhow!("{where_}: {}", message.trim_end()),
            ))
        }
        Err(e) => Err(Failure::new(
            exit::CONFIG,
            anyhow::Error::new(e).context("cannot load configuration"),
        )),
    }
}

/// `bridgewatch auth`, against the network and `store`: the OS credential
/// store, from `main`.
async fn auth_command(
    args: &ConfigArgs,
    action: auth::AuthAction,
    store: &dyn TokenProvider,
) -> Outcome {
    let loaded = load(args)?;
    start_logging(&loaded);
    let config = loaded.config;
    let now = bridgewatch_core::oauth::now();
    match action {
        auth::AuthAction::Login { account } => {
            // An unknown account is refused by `auth::login`; until then the
            // schema's own default stands in, not a copy of its number.
            let timeout = config.accounts.get(&account).map_or_else(
                || config::Account::default().timeout_secs,
                |a| a.timeout_secs,
            );
            let transport = Arc::new(ReqwestTransport::new(std::time::Duration::from_secs(
                timeout,
            ))?);
            // A repeated SIGINT must stay harmless: the npm launcher forwards
            // the terminal's Ctrl-C, which also arrives here directly through
            // the process group. The first completes this future and cancels
            // the sign-in; the rest find tokio's handler installed and do
            // nothing. See `watch`.
            let mut ctrl_c = std::pin::pin!(tokio::signal::ctrl_c());
            let cancel = std::future::poll_fn(move |cx| ctrl_c.as_mut().poll(cx).map(drop));
            auth::login(
                &config,
                &account,
                transport,
                store,
                &bridgewatch_core::oauth::BuiltinClients::shipped(),
                tokio::time::sleep,
                cancel,
                now,
                &mut std::io::stdout(),
            )
            .await
        }
        auth::AuthAction::Logout { account } => {
            auth::logout(&config, &account, store, &mut std::io::stdout())
        }
        auth::AuthAction::Status { account } => {
            // One request per bound own token, for its expiry (F3).
            let transport_for = |a: &config::Account| {
                ReqwestTransport::new(std::time::Duration::from_secs(a.timeout_secs))
                    .map(|t| Arc::new(t) as Arc<dyn bridgewatch_core::client::Transport>)
            };
            // One read per keyring item for the whole run: each can prompt.
            let once = auth::ReadOnce::new(store);
            let expiries =
                auth::own_expiries(&config, account.as_deref(), &once, &transport_for).await;
            // Read the clock after the lookups, which can take a while each.
            let now = bridgewatch_core::oauth::now();
            auth::status(
                &config,
                account.as_deref(),
                &once,
                &bridgewatch_core::oauth::BuiltinClients::shipped(),
                &expiries,
                now,
                &mut std::io::stdout(),
            )
        }
    }
}

fn config_command(args: &ConfigArgs, action: ConfigAction) -> Outcome {
    match action {
        ConfigAction::Path => {
            println!("{}", config::resolve_path(args.config.as_deref()).display());
            Ok(exit::OK)
        }
        ConfigAction::Validate { json: true } => validate_json(args),
        ConfigAction::Validate { json: false } => {
            let loaded = load(args)?;
            println!(
                "{}: ok ({} account(s), {} watch(es), {} warning(s))",
                loaded.path.display(),
                loaded.config.account_count(),
                loaded.config.watches.len(),
                loaded.warnings.len()
            );
            Ok(exit::OK)
        }
        ConfigAction::Schema => {
            let schema = schemars::schema_for!(Config);
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(exit::OK)
        }
        ConfigAction::Dump => {
            let loaded = load(args)?;
            println!("{}", toml::to_string_pretty(&loaded.config)?);
            Ok(exit::OK)
        }
    }
}

/// `config validate --json`: every problem as data, for an editor to place.
/// Nothing on stderr; the exit code is the text form's (0, or 78 for a file
/// that cannot be used).
fn validate_json(args: &ConfigArgs) -> Outcome {
    let resolved = config::resolve_path(args.config.as_deref());
    let problem =
        |severity: config::Severity, key: &str, message: &str, at: Option<(usize, usize)>| {
            serde_json::json!({
                "severity": severity,
                "path": key,
                "message": message.trim_end(),
                "line": at.map(|(line, _)| line),
                "column": at.map(|(_, column)| column),
            })
        };
    let listed = |raw: &str, list: &[config::Diagnostic]| -> Vec<serde_json::Value> {
        list.iter()
            .map(|d| problem(d.severity, &d.path, &d.message, d.line_col(raw)))
            .collect()
    };
    let (path, ok, problems) = match config::load(&resolved) {
        Ok(loaded) => (loaded.path, true, listed(&loaded.raw, &loaded.warnings)),
        Err(config::ConfigError::Invalid {
            path,
            diagnostics,
            raw,
        }) => (path, false, listed(&raw, &diagnostics)),
        Err(config::ConfigError::Parse {
            path,
            message,
            span,
            raw,
        }) => {
            let at = span.map(|s| config::line_col(&raw, s.start));
            (
                path,
                false,
                vec![problem(config::Severity::Error, "", &message, at)],
            )
        }
        Err(e) => (
            resolved,
            false,
            vec![problem(config::Severity::Error, "", &e.to_string(), None)],
        ),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "path": path.display().to_string(),
            "ok": ok,
            "problems": problems,
        }))?
    );
    Ok(if ok { exit::OK } else { exit::CONFIG })
}

/// Narrow a configuration to the named watches, if any were named.
///
/// A name that matches nothing is a usage error, not a config one: the file is
/// fine, the command line asked for something it does not contain.
fn filter_watches(config: &mut Config, ids: &[String]) -> std::result::Result<(), Failure> {
    if ids.is_empty() {
        return Ok(());
    }
    let known: Vec<String> = config.watches.iter().map(|w| w.id.clone()).collect();
    for id in ids {
        if !known.contains(id) {
            return Err(Failure::new(
                exit::USAGE,
                anyhow::anyhow!(
                    "no watch with id {id:?}; configured watches are [{}]",
                    known.join(", ")
                ),
            ));
        }
    }
    config.watches.retain(|w| ids.contains(&w.id));
    Ok(())
}

/// Build a poller, either against the network or against a fixture directory.
fn build_poller(config: &Config, fixture: Option<&PathBuf>) -> Result<Poller> {
    let ring = RequestRing::new(config.log.keep_requests);
    match fixture {
        Some(dir) => {
            let transport = Arc::new(
                FixtureTransport::load(dir)
                    .with_context(|| format!("cannot load fixture {}", dir.display()))?,
            );
            let mut clients = std::collections::BTreeMap::new();
            for (name, account) in &config.accounts {
                // A fixture serves recorded bytes; the token is never sent
                // anywhere, and resolving a real one would prompt for a
                // keychain unlock to answer a question from a file. The
                // provider still decides which client reads them.
                // Every provider has a client; `client_for` is where one without fails.
                let client = client_for(
                    account,
                    &Secret::new("fixture"),
                    transport.clone(),
                    ring.clone(),
                )
                .expect("a client for every provider");
                clients.insert(name.clone(), client);
            }
            Poller::with_clients(config, clients, ring).context("cannot build poller")
        }
        // The deploy-time history is shared with the app (see `EtaHistory`),
        // so a `check` both uses what the app learned and adds to it. Not for
        // a fixture: a rehearsal must not teach the real history how long a
        // recorded pipeline took. One read at start, and a write only on a
        // tick that saw a new deploy, so `check` pays nothing it can notice.
        None => Poller::from_config(config, &SystemTokenProvider)
            .context("cannot build poller")
            .map(|poller| poller.with_eta_history(EtaHistory::default_path())),
    }
}

async fn check(config_args: &ConfigArgs, args: CheckArgs) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let mut config = loaded.config;
    filter_watches(&mut config, &args.watches)?;

    let mut poller = build_poller(&config, args.fixture.as_ref())?;
    let mut tick = poller.tick().await;
    apply_selection_state(&mut tick.snapshot, &args.watches);

    if args.json {
        println!("{}", serde_json::to_string_pretty(&tick.snapshot)?);
    } else {
        print!("{}", render::snapshot(&tick.snapshot));
    }
    poller.save_pending();
    Ok(exit_code(&tick.snapshot))
}

/// Re-answer a snapshot's `icon_state` for an explicit `--watch` selection.
///
/// ⛔ The poller computes `icon_state` as the TRAY does, from primary watches
/// alone, which is right for the app and wrong the moment a person names a
/// watch on the command line: `check --watch <a secondary watch>` printed
/// `icon: unknown` and exited 4 over a verdict it had read perfectly well, so a
/// failed schedule never reached exit 1. Rewritten in ONE place, on the
/// snapshot itself, so the printed `icon:` line, `--json`'s `icon_state` and
/// the exit code cannot disagree: all three read this field. With no `--watch`
/// the snapshot is left exactly as the poller built it.
fn apply_selection_state(snapshot: &mut Snapshot, selected: &[String]) {
    if !selected.is_empty() {
        snapshot.icon_state = Snapshot::icon_from_selection(&snapshot.watches);
    }
}

/// The verdict code for a snapshot.
///
/// ⛔ B1's CLI half: a pipeline whose `/jobs` or `/bridges` request failed,
/// with nothing cached, used to be judged from an empty job list — "nothing
/// failed" — and `check` exited 0 over a red pipeline. The core now reports
/// that pipeline as `unknown`, and `unknown` is its own code here, distinct
/// from every verdict and from every error, so a script can tell "could not
/// see" from "saw green".
fn exit_code(snapshot: &Snapshot) -> i32 {
    code_for(snapshot.icon_state)
}

/// The verdict code for one state: what `check` exits with for the tray's
/// state, and what `wait` exits with for one pipeline's.
fn code_for(state: IconState) -> i32 {
    match state {
        IconState::Deployed | IconState::SucceededNoDeploy => exit::OK,
        IconState::Failed => exit::FAILED,
        IconState::DeployedWithFailure => exit::DEPLOYED_WITH_FAILURE,
        IconState::Running | IconState::ParkedGate | IconState::Canceled => exit::PENDING,
        IconState::Unknown => exit::UNKNOWN,
    }
}

async fn watch(config_args: &ConfigArgs, args: WatchArgs) -> Outcome {
    watch_until(config_args, args, stop_signal(), NotifyLedger::cli_path()).await
}

/// Ctrl-C or, where there is one, SIGTERM: how the VS Code extension stops its
/// `watch`, and what a service manager sends. Its default action would end the
/// process without the last save.
#[cfg(unix)]
async fn stop_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM can be handled");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

/// Ctrl-C.
#[cfg(not(unix))]
async fn stop_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Print `line`, and say whether somebody still reads: `false` once the other
/// end of the pipe is closed, where `println!` would panic.
fn print_to_reader(line: &str) -> std::io::Result<bool> {
    match writeln!(std::io::stdout(), "{line}") {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e),
    }
}

/// [`watch`], stopped by `interrupt` and keeping its notification ledger at
/// `ledger` (unless a fixture is played or it only reads): [`stop_signal`] and
/// the CLI's ledger, from `watch`.
async fn watch_until<F: Future>(
    config_args: &ConfigArgs,
    args: WatchArgs,
    interrupt: F,
    ledger: std::path::PathBuf,
) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let mut config = loaded.config;
    filter_watches(&mut config, &args.watches)?;
    let origins = render::origins(&config);

    let poller = build_poller(&config, args.fixture.as_ref())?;
    // A fixture run is a rehearsal: it must not write the real ledger, or the
    // next launch of the app would believe it had already announced a
    // recorded pipeline.
    let mut poller = if args.read_only {
        poller.read_only()
    } else if args.fixture.is_some() {
        poller
    } else {
        poller.with_ledger(ledger)
    };

    let mut previous: Option<String> = None;
    let mut ticks = 0u32;
    let limit = args.ticks;
    // The verdict to exit with if Ctrl-C arrives before the first tick has one.
    let mut verdict = exit::UNKNOWN;

    // ⛔ ONE Ctrl-C listener for the whole run, pinned here and raced against the
    // tick as well as the sleep. A fresh `ctrl_c()` per sleep registered nothing
    // while a tick was in flight: before the first sleep the default action still
    // applied (the process died of SIGINT, with no verdict), and after it a Ctrl-C
    // during a tick was delivered to no listener and dropped, so `watch` ran on.
    // Cancelling a tick here is safe: the ledger and the deploy-time history are
    // written synchronously and atomically inside it, never across an await.
    //
    // ⛔ A REPEATED SIGINT MUST STAY HARMLESS. The npm launcher
    // (packaging/npm/bin/bridgewatch.js) forwards every SIGINT it receives, and a
    // terminal's Ctrl-C also reaches this process directly through the process
    // group, so one keypress is two signals here. The first completes this
    // listener and `watch` returns its verdict; the rest find tokio's handler
    // still installed and do nothing. Never turn a second SIGINT into "force quit".
    tokio::pin!(interrupt);
    // `ctrl_c()` is an async fn: it installs the handler on its FIRST poll, not when
    // called (tokio 1.54.1, signal/ctrl_c.rs). Polled once here, so the handler is in
    // place before the first tick starts, whatever order `select!` polls in.
    if std::future::poll_fn(|cx| std::task::Poll::Ready(interrupt.as_mut().poll(cx)))
        .await
        .is_ready()
    {
        return Ok(verdict);
    }

    let mut wake = bridgewatch_core::poll::WakeWatch::new();
    let verdict = loop {
        wake.reset();
        let mut tick = tokio::select! {
            tick = poller.tick() => tick,
            _ = &mut interrupt => break verdict,
        };
        apply_selection_state(&mut tick.snapshot, &args.watches);
        verdict = exit_code(&tick.snapshot);
        ticks += 1;
        if args.read_only {
            // Announced by the programs that keep a ledger.
            tick.notifications.clear();
        }

        // Only print when something moved: a watch loop that repeats itself
        // every twenty seconds is a log nobody reads.
        let (line, fingerprint) = if args.json {
            let snapshot = serde_json::to_value(&tick.snapshot)?;
            (
                serde_json::to_string(&render::WatchLine {
                    snapshot: &tick.snapshot,
                    origins: &origins,
                })?,
                render::json_fingerprint(snapshot),
            )
        } else {
            (
                render::one_line(&tick.snapshot),
                render::fingerprint(&tick.snapshot),
            )
        };
        if args.read_only {
            // ⛔ On every poll: what started this may be gone without having
            // ended it (an editor that crashed), and only a write finds that
            // out. A quiet project printed nothing and was polled for ever.
            if !print_to_reader(&line)? {
                break verdict;
            }
        } else if previous.as_deref() != Some(fingerprint.as_str()) {
            println!("{line}");
            previous = Some(fingerprint);
        }
        // ⛔ In JSON mode a notification is a JSON object too, wrapped as
        // `{"notify": {..}}` so a reader can tell it from a snapshot. It was
        // printed as text between the snapshots, and `watch --json | jq -c .`
        // died on the first notification.
        for n in &tick.notifications {
            if args.json {
                println!("{}", serde_json::json!({ "notify": n }));
            } else {
                // One line per event: the default body's second line (the
                // first failing line) joins the first with a `; `.
                let body = n
                    .body
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("; ");
                let line = format!("notify [{}] {} — {}", n.kind.as_str(), n.title, body);
                println!("{}", printable_line(&line));
            }
        }

        if limit.is_some_and(|l| ticks >= l) {
            break verdict;
        }

        // A wake from sleep polls at once: the sleep runs on the monotonic
        // clock, which stops while the machine sleeps (`WakeWatch`).
        tokio::select! {
            _ = tokio::time::sleep(tick.next_interval) => {}
            _ = wake.woke() => {}
            _ = &mut interrupt => break verdict,
        }
    };
    poller.save_pending();
    Ok(verdict)
}

async fn fixture(config_args: &ConfigArgs, action: FixtureAction) -> Outcome {
    let (pipeline_id, out, account, project, list) = match action {
        FixtureAction::Scrub { dirs, check } => return scrub_fixtures(&dirs, check),
        FixtureAction::Record {
            pipeline_id,
            out,
            account,
            project,
            list,
        } => (pipeline_id, out, account, project, list),
    };
    let out = out.unwrap_or_else(|| PathBuf::from(pipeline_id.to_string()));

    let loaded = load(config_args)?;
    start_logging(&loaded);
    let config = loaded.config;

    // ⛔ A name the file does not contain is the command line's fault (64), as
    // it is for log, retry, play and auth. It came back through `anyhow` as
    // 70, so a script could not tell a typo from a failed recording.
    let account_name = match account {
        Some(a) => a,
        // `load` already refuses a file with no accounts (78); this keeps the
        // same code should that ever stop being true.
        None => config
            .watches
            .first()
            .map(|w| w.account.clone())
            .or_else(|| config.accounts.keys().next().cloned())
            // `load` refuses a configuration with no accounts.
            .expect("a loaded configuration has an account"),
    };
    let account_def = config.accounts.get(&account_name).ok_or_else(|| {
        Failure::new(
            exit::USAGE,
            anyhow::anyhow!(
                "no account named {account_name:?}; configured accounts are [{}]",
                config
                    .accounts
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    })?;

    // ⛔ Refused rather than recorded. The recorder below builds a GitLab
    // client unconditionally, so a github account would send `/api/v4/...`
    // paths to api.github.com; and even with the right client the fixture
    // LAYOUT is GitLab's (list.json, bridges.json, child-*) and both PII
    // allow-lists are GitLab's field names, so a GitHub run recorded through it
    // would be written to a public repository with `head_commit.author.email`,
    // `actor`, `runner_name` and the commit message in it, unscrubbed, because
    // no rule names those keys yet.
    if account_def.provider == config::Provider::Github {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!(
                "account {account_name:?} is a github account, and fixture recording is \
                 GitLab-only today. GitHub recording arrives with its own PII allow-list \
                 for the run and job payloads, which carry author and committer names and \
                 email addresses, the commit message, the actor, and runner names"
            ),
        ));
    }

    let project_ref = match project {
        Some(p) => match p.parse::<u64>() {
            Ok(id) => ProjectRef::Id(id),
            Err(_) => ProjectRef::Path(p),
        },
        None => config
            .watches
            .iter()
            .find(|w| w.account == account_name)
            .map(|w| w.project.clone())
            .ok_or_else(|| {
                Failure::new(
                    exit::USAGE,
                    anyhow::anyhow!(
                        "no watch on account {account_name:?} to take a project from; \
                         pass --project"
                    ),
                )
            })?,
    };

    let transport =
        ReqwestTransport::new(std::time::Duration::from_secs(account_def.timeout_secs))?;
    let client = recording_client(
        &account_name,
        account_def,
        Arc::new(SystemTokenProvider),
        Arc::new(transport),
        RequestRing::new(config.log.keep_requests),
    )?;

    let recorded = bridgewatch_core::client::fixture::record(
        client.as_ref(),
        &project_ref,
        pipeline_id,
        &out,
        list,
    )
    .await
    .context("recording failed")?;

    println!("wrote {}:", recorded.dir.display());
    for f in &recorded.files {
        println!("  {f}");
    }
    for (bridge, child) in &recorded.children {
        let bridge = printable_line(bridge);
        match child {
            Some(id) => println!("  bridge {bridge} -> child {id}"),
            None => println!("  bridge {bridge} -> no child (dead bridge)"),
        }
    }
    println!("\nNow write {}/expected.json.", recorded.dir.display());
    Ok(exit::OK)
}

/// The client `fixture record` records through: the poller's, so a sign-in
/// goes through its guarded session.
///
/// ⛔ It used to resolve the token and build a GitLab client by hand. For an
/// `oauth` account that sent the stored access token to whatever `base_url`
/// the file named now, even one the sign-in was never issued by, and sent it
/// as `PRIVATE-TOKEN`, which GitLab refuses for an OAuth token.
fn recording_client(
    name: &str,
    account: &config::Account,
    store: Arc<dyn TokenProvider>,
    transport: Arc<dyn Transport>,
    ring: RequestRing,
) -> std::result::Result<Arc<dyn CiClient>, Failure> {
    bridgewatch_core::poll::client_for_account_on(name, account, None, store, transport, ring)
        .map_err(|e| {
            Failure::new(
                exit::ERROR,
                anyhow::Error::new(e)
                    .context(format!("cannot resolve the token for account {name:?}")),
            )
        })
}

/// Re-apply the recording allow-list to fixture directories.
///
/// ⛔ `--check` READS. It used to scrub for real and then write the old bytes
/// back from a copy in memory, so the gate modified the tree it was checking
/// and an interrupt between the two writes lost the file.
fn scrub_fixtures(dirs: &[PathBuf], check: bool) -> Outcome {
    let mode = if check {
        ScrubMode::Check
    } else {
        ScrubMode::Write
    };
    // Every argument is vetted before anything is written, so a typo in the
    // third directory does not leave the first two scrubbed and the run red.
    // The vetting pass IS a check-mode scrub, so it reads exactly the files the
    // scrub would and its answer is the check's.
    let mut checked = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if !dir.is_dir() {
            return Err(Failure::new(
                exit::USAGE,
                anyhow::anyhow!("{} is not a directory", dir.display()),
            ));
        }
        // ⛔ A directory holding no recording is refused, not passed. The
        // scrub reads only the directory's own files, so `--check` on the
        // fixtures ROOT (a fixture one level down holding names and emails)
        // examined nothing and exited 0: a gate that cannot fail.
        let scrubbed = bridgewatch_core::client::fixture::scrub_dir_with(dir, ScrubMode::Check)
            .with_context(|| format!("cannot scrub {}", dir.display()))?;
        if scrubbed.examined == 0 {
            return Err(Failure::new(
                exit::USAGE,
                anyhow::anyhow!(
                    "{} holds no recorded files (list.json, pipeline-*, jobs*, bridges*, \
                     child-*); name each fixture directory itself, e.g. tests/fixtures/*",
                    dir.display()
                ),
            ));
        }
        checked.push(scrubbed.changed);
    }
    let mut total = 0usize;
    for (dir, would_change) in dirs.iter().zip(checked) {
        let changed = match mode {
            ScrubMode::Check => would_change,
            ScrubMode::Write => {
                bridgewatch_core::client::fixture::scrub_dir_with(dir, mode)
                    .with_context(|| format!("cannot scrub {}", dir.display()))?
                    .changed
            }
        };
        for path in &changed {
            println!(
                "{} {}",
                if check { "would scrub" } else { "scrubbed" },
                path.display()
            );
        }
        total += changed.len();
    }
    let verb = if check { "would change" } else { "changed" };
    println!("{total} file(s) {verb}");
    // `--check` is a gate: a dirty fixture must fail a pipeline.
    Ok(if check && total > 0 {
        exit::FAILED
    } else {
        exit::OK
    })
}

#[cfg(test)]
mod tests {
    use super::{OWN_CRATES, exit, looks_like_pipeline_page, tracing_filter};

    #[test]
    fn a_pipeline_page_is_read_from_where_each_provider_puts_it() {
        for url in [
            "https://gitlab.com/acme/app/-/pipelines/5",
            "https://gitlab.example/g/sub/app/-/pipelines/5/",
            "https://github.com/o/r/actions/runs/5",
            "https://github.com/o/r/actions/runs/5/attempts/2",
            "https://github.com/o/r/actions/runs/5?check_suite_focus=true",
        ] {
            assert!(looks_like_pipeline_page(url), "{url}");
        }
        for url in [
            "https://gitlab.com/actions/runs/-/jobs/7",
            "https://gitlab.com/acme/app/-/jobs/7",
            "https://gitlab.com/acme/app/-/pipelines/new",
            "https://github.com/o/r/actions/runs/5/job/6",
            "https://github.com/o/r/actions/runs/5/attempts/x",
            "https://github.com/o/r/actions/runs/x",
            "https://github.com/g/o/r/actions/runs/5",
            "not a url",
        ] {
            assert!(!looks_like_pipeline_page(url), "{url}");
        }
    }

    mod fixture_record {
        use std::sync::Arc;

        use bridgewatch_core::client::{
            ClientError, HttpRequest, RequestRing, ScriptTransport, Transport,
        };
        use bridgewatch_core::config::{Account, OAuthSource, ProjectRef, Provider, TokenSource};
        use bridgewatch_core::oauth::{TokenSet, store};
        use bridgewatch_core::token::{Secret, TokenProvider};

        use super::super::recording_client;
        use crate::auth::tests::Memory;

        fn account(base_url: &str) -> Account {
            let mut account = Account::for_provider(Provider::Gitlab);
            account.base_url = base_url.into();
            account.token = TokenSource::Oauth(OAuthSource {
                client_id: Some("self-app".into()),
            });
            account
        }

        /// What `gl` stored when it signed in to gitlab.com.
        fn store_issued_by_gitlab_com() -> Arc<Memory> {
            let memory = Arc::new(Memory::default());
            let set = TokenSet {
                access_token: Secret::new("gl-OAUTH-A"),
                refresh_token: None,
                expires_at: None,
                refresh_expires_at: None,
                scopes: vec!["read_api".into()],
                login: Some("alice".into()),
                client_id: "self-app".into(),
                base_url: "https://gitlab.com".into(),
                obtained_at: 1,
            };
            store::save("gl", &set, memory.as_ref()).unwrap();
            memory
        }

        fn header(request: &HttpRequest, name: &str) -> Option<String> {
            request
                .headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        }

        const PIPELINE_7: &str = r#"{"id":7,"iid":1,"project_id":1,"ref":"main","sha":"abc","status":"success","source":"push","web_url":"https://gitlab.com/a/b/-/pipelines/7","created_at":"2026-09-17T18:07:10Z","updated_at":"2026-09-17T18:15:12Z"}"#;

        /// ⛔ A sign-in is recorded with as `Authorization: Bearer`. It went
        /// as `PRIVATE-TOKEN`, which GitLab refuses for an OAuth token.
        #[tokio::test]
        async fn a_sign_in_is_sent_as_a_bearer_token() {
            let t = Arc::new(ScriptTransport::new());
            t.reply("/pipelines/7", 200, PIPELINE_7);
            let memory: Arc<dyn TokenProvider> = store_issued_by_gitlab_com();
            let client = recording_client(
                "gl",
                &account("https://gitlab.com"),
                memory,
                t.clone() as Arc<dyn Transport>,
                RequestRing::new(4),
            )
            .unwrap();
            client
                .get_pipeline(&ProjectRef::Id(1), 7)
                .await
                .expect("fetches");
            let sent = t.requests();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert_eq!(
                header(&sent[0], "authorization").as_deref(),
                Some("Bearer gl-OAUTH-A")
            );
            assert_eq!(header(&sent[0], "private-token"), None);
        }

        /// ⛔ The repro: signed in to gitlab.com, then `base_url` changed.
        /// The token went to the new host; now nothing is sent at all.
        #[tokio::test]
        async fn a_sign_in_issued_by_another_instance_is_not_sent() {
            let t = Arc::new(ScriptTransport::new());
            t.reply("/pipelines/7", 200, PIPELINE_7);
            let memory: Arc<dyn TokenProvider> = store_issued_by_gitlab_com();
            let client = recording_client(
                "gl",
                &account("https://gitlab.example.com"),
                memory,
                t.clone() as Arc<dyn Transport>,
                RequestRing::new(4),
            )
            .unwrap();
            let err = client
                .get_pipeline(&ProjectRef::Id(1), 7)
                .await
                .unwrap_err();
            assert!(matches!(err, ClientError::SignInAgain { .. }), "{err}");
            assert!(t.requests().is_empty(), "{:?}", t.requests());
        }
    }

    /// The `--help` table is prose, so nothing ties it to the constants but
    /// this: every constant has exactly one row, and every row is a constant.
    #[test]
    fn the_help_table_matches_the_exit_constants() {
        let mut documented: Vec<i32> = exit::HELP
            .lines()
            .skip(1)
            .map(|l| {
                l.split_whitespace()
                    .next()
                    .and_then(|c| c.parse().ok())
                    .expect("a row that starts with a code")
            })
            .collect();
        documented.sort_unstable();
        let mut defined = vec![
            exit::OK,
            exit::FAILED,
            exit::DEPLOYED_WITH_FAILURE,
            exit::PENDING,
            exit::UNKNOWN,
            exit::USAGE,
            exit::ERROR,
            exit::CONFIG,
            exit::TIMEOUT,
        ];
        defined.sort_unstable();
        assert_eq!(documented, defined);
    }

    /// An exported-but-blank `RUST_LOG` is a leftover in a shell profile, not a
    /// request to silence the program. It used to win here and produce an
    /// EnvFilter with no directives at all, which logged nothing whatever the
    /// config asked for.
    #[test]
    fn an_empty_rust_log_is_ignored() {
        for blank in ["", "   "] {
            assert_eq!(
                tracing_filter(Some(blank), "debug"),
                tracing_filter(None, "debug"),
                "{blank:?} should count as unset"
            );
        }
        assert_eq!(tracing_filter(Some(""), "warn"), "warn");
    }

    /// A non-empty `RUST_LOG` is the escape hatch: it wins whole, unmodified,
    /// and unscoped.
    #[test]
    fn a_non_empty_rust_log_wins() {
        assert_eq!(tracing_filter(Some("trace"), "error"), "trace");
        assert_eq!(
            tracing_filter(Some("hyper=debug,bridgewatch_core=trace"), "info"),
            "hyper=debug,bridgewatch_core=trace"
        );
    }

    /// `[log].level` says how loud BRIDGEWATCH should be, not the HTTP stack.
    #[test]
    fn the_file_level_scopes_to_bridgewatch_crates() {
        let filter = tracing_filter(None, "debug");
        assert!(filter.starts_with("warn,"), "{filter}");
        for name in OWN_CRATES {
            assert!(filter.contains(&format!("{name}=debug")), "{filter}");
        }
        assert_eq!(filter.matches("=debug").count(), OWN_CRATES.len());
        // Quieter than `warn` means quieter everywhere, so there is nothing to
        // scope; nonsense falls back to `warn` rather than failing a command.
        assert_eq!(tracing_filter(None, "off"), "off");
        assert_eq!(tracing_filter(None, "loud"), "warn");
    }

    /// The binary's crate name is its TARGET name, and the filter is useless if
    /// it names something `tracing` never stamps on an event.
    #[test]
    fn the_scoped_crate_names_are_the_ones_tracing_sees() {
        assert_eq!(OWN_CRATES[0], module_path!().split("::").next().unwrap());
        assert_eq!(OWN_CRATES[1], "bridgewatch_core");
    }

    /// `init --account` moving an account that reads its own entry.
    mod init_repoint {
        use bridgewatch_core::token::{TokenError, TokenProvider};
        use clap::Parser;

        use super::super::{Cli, Command, ConfigArgs, InitArgs, init, repoint_note};
        use crate::auth::tests::Memory;

        const OWN_ON_OLD: &str = "[accounts.lab]\nbase_url = \"https://gitlab.example.com\"\n\
                                  token = { own = true }\n";

        /// The `init` arguments of a command line, if it is an `init`.
        fn init_of(argv: &[&str]) -> Option<(ConfigArgs, Box<InitArgs>)> {
            let cli = Cli::try_parse_from(argv).expect("parses");
            match cli.command {
                Command::Init(args) => Some((cli.config, args)),
                _ => None,
            }
        }

        #[test]
        fn only_an_init_command_line_has_init_arguments() {
            assert!(init_of(&["bridgewatch", "config", "path"]).is_none());
        }

        /// Two spellings of one instance served under a path are the same
        /// instance; another path on the same host is not.
        #[test]
        fn an_instance_under_a_path_is_the_same_instance_only_at_that_path() {
            let at = |base: &str| bridgewatch_core::config::Account {
                base_url: base.into(),
                ..Default::default()
            };
            let gitlab = bridgewatch_core::config::Provider::Gitlab;
            let same = super::super::same_instance;
            assert!(same(
                &at("https://Git.Example.com/gitlab/"),
                gitlab,
                "https://git.example.com/gitlab"
            ));
            assert!(!same(
                &at("https://git.example.com/other"),
                gitlab,
                "https://git.example.com/gitlab"
            ));
        }

        /// An `init` that moves nothing reads no credential at all.
        #[test]
        fn an_init_that_moves_nothing_reads_no_credential() {
            struct Untouchable;
            impl TokenProvider for Untouchable {
                fn keyring_get(&self, _: &str, _: &str) -> Result<String, TokenError> {
                    Err(TokenError::Empty)
                }
                fn keyring_set(&self, _: &str, _: &str, _: &str) -> Result<(), TokenError> {
                    Err(TokenError::Empty)
                }
                fn keyring_delete(&self, _: &str, _: &str) -> Result<(), TokenError> {
                    Err(TokenError::Empty)
                }
                fn env(&self, _: &str) -> Option<String> {
                    None
                }
                fn run(&self, _: &[String]) -> Result<String, TokenError> {
                    Err(TokenError::Empty)
                }
            }
            let got = run_init(
                "fresh",
                "",
                &["--project", "1", "--token-env", "GL"],
                &Untouchable,
            );
            assert_eq!(got, Ok(super::exit::OK));
            assert!(Untouchable.keyring_get("s", "u").is_err());
            assert!(Untouchable.keyring_set("s", "u", "v").is_err());
            assert!(Untouchable.keyring_delete("s", "u").is_err());
            assert_eq!(Untouchable.env("x"), None);
            assert!(Untouchable.run(&[]).is_err());
        }

        /// Run `init` with `args` against a file holding `file`, through
        /// `store`.
        fn run_init(
            name: &str,
            file: &str,
            args: &[&str],
            store: &dyn TokenProvider,
        ) -> Result<i32, i32> {
            let dir = std::env::temp_dir().join(format!("bw-init-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("config.toml");
            std::fs::write(&path, file).unwrap();
            let mut argv = vec!["bridgewatch", "--config", path.to_str().unwrap(), "init"];
            argv.extend_from_slice(args);
            let (config, args) = init_of(&argv).expect("an init command line");
            let out = init(&config, *args, store).map_err(|f| f.code);
            let _ = std::fs::remove_dir_all(&dir);
            out
        }

        /// Run `init --account lab` against a file holding [`OWN_ON_OLD`],
        /// moving it to `https://gitlab.other.example`.
        fn repoint(name: &str, store: &dyn TokenProvider) -> Result<i32, i32> {
            run_init(
                name,
                OWN_ON_OLD,
                &[
                    "--base-url",
                    "https://gitlab.other.example",
                    "--account",
                    "lab",
                    "--project",
                    "team/app",
                ],
                store,
            )
        }

        fn entry(store: &Memory) -> Option<String> {
            store.keyring_get("bridgewatch:lab", "token").ok()
        }

        /// ⛔ The 1.x path the move used to open: a value bound to no server is
        /// tied to the server the account is leaving before init prints the
        /// moved file, so the first poll after it is refused, not sent.
        #[test]
        fn a_repoint_ties_a_1x_token_to_the_old_server() {
            let store = Memory::default();
            store
                .keyring_set("bridgewatch:lab", "token", "glpat-legacy")
                .unwrap();
            assert_eq!(repoint("legacy", &store), Ok(super::exit::OK));
            let raw = entry(&store).unwrap();
            assert!(
                raw.starts_with(bridgewatch_core::token::BOUND_V1)
                    && raw.contains(r#""origin":"https://gitlab.example.com""#),
                "the entry is bound to the old server"
            );
        }

        /// A locked keychain: the value cannot be bound, so init refuses and
        /// prints nothing, and the entry is left as it was.
        #[test]
        fn a_repoint_with_the_keychain_locked_is_refused() {
            struct Locked(Memory);
            impl TokenProvider for Locked {
                fn keyring_get(&self, service: &str, _: &str) -> Result<String, TokenError> {
                    Err(TokenError::Store {
                        service: service.into(),
                        message: "the keychain is locked".into(),
                    })
                }
                fn keyring_set(&self, service: &str, _: &str, _: &str) -> Result<(), TokenError> {
                    Err(TokenError::Store {
                        service: service.into(),
                        message: "the keychain is locked".into(),
                    })
                }
                fn keyring_delete(&self, s: &str, u: &str) -> Result<(), TokenError> {
                    self.0.keyring_delete(s, u)
                }
                fn env(&self, n: &str) -> Option<String> {
                    self.0.env(n)
                }
                fn run(&self, argv: &[String]) -> Result<String, TokenError> {
                    self.0.run(argv)
                }
            }
            let store = Locked(Memory::default());
            store
                .0
                .keyring_set("bridgewatch:lab", "token", "glpat-legacy")
                .unwrap();
            assert_eq!(repoint("locked", &store), Err(super::exit::ERROR));
            assert_eq!(entry(&store.0).as_deref(), Some("glpat-legacy"));
            // The fake's other halves.
            assert!(store.keyring_set("s", "u", "v").is_err());
            store.keyring_delete("s", "u").unwrap();
            assert_eq!(store.env("x"), None);
            assert!(store.run(&[]).is_err());
        }

        /// A prompt that was cancelled is not a store error, and its words
        /// are not the store's; an old base that is not a URL is named as
        /// the old server.
        #[test]
        fn a_repoint_whose_prompt_was_cancelled_is_refused_in_plain_words() {
            struct Cancelled;
            impl TokenProvider for Cancelled {
                fn keyring_get(&self, service: &str, _: &str) -> Result<String, TokenError> {
                    Err(TokenError::NeedsApproval {
                        service: service.into(),
                        refused: true,
                    })
                }
                fn keyring_set(&self, _: &str, _: &str, _: &str) -> Result<(), TokenError> {
                    Ok(())
                }
                fn keyring_delete(&self, _: &str, _: &str) -> Result<(), TokenError> {
                    Ok(())
                }
                fn env(&self, _: &str) -> Option<String> {
                    None
                }
                fn run(&self, _: &[String]) -> Result<String, TokenError> {
                    Err(TokenError::Empty)
                }
            }
            assert_eq!(repoint("cancelled", &Cancelled), Err(super::exit::ERROR));
            let odd = OWN_ON_OLD.replace("https://gitlab.example.com", "gitlab.example.com");
            let moved = run_init(
                "odd-base",
                &odd,
                &[
                    "--base-url",
                    "https://gitlab.other.example",
                    "--account",
                    "lab",
                    "--project",
                    "team/app",
                ],
                &Cancelled,
            );
            assert!(moved.is_err());
            assert!(Cancelled.keyring_set("s", "u", "v").is_ok());
            assert!(Cancelled.keyring_delete("s", "u").is_ok());
            assert_eq!(Cancelled.env("x"), None);
            assert!(Cancelled.run(&[]).is_err());
        }

        /// The note a move prints: none unless the account reads its own
        /// entry, whether a stored token stays behind, and a base that is not
        /// a URL named in words.
        #[test]
        fn a_repoint_note_says_what_stays_behind() {
            assert_eq!(
                repoint_note("https://a.example", "https://b.example", true, false),
                None
            );
            let kept = repoint_note("https://a.example", "https://b.example", true, true).unwrap();
            assert!(
                kept.contains("stays with a.example and is not sent to b.example"),
                "{kept}"
            );
            let fresh = repoint_note("a", "b", false, true).unwrap();
            assert!(
                fresh.contains("It reads its own stored token from now on"),
                "{fresh}"
            );
            let words = repoint_note("not a url", "nor this", true, true).unwrap();
            assert!(
                words.contains("the old server") && words.contains("the new one"),
                "{words}"
            );
        }

        /// Nothing stored, or a token already bound: nothing to do, and init
        /// goes ahead.
        #[test]
        fn a_repoint_with_nothing_to_bind_goes_ahead() {
            assert_eq!(repoint("empty", &Memory::default()), Ok(super::exit::OK));
        }
    }

    mod seams {
        use std::io::{BufRead as _, Read as _, Write as _};

        use super::super::{
            ConfigArgs, JobAction, WatchArgs, auth_command, confirmed, exit, watch_until,
        };
        use crate::auth::{AuthAction, tests::Memory};

        /// The write confirmation: only "y" or "yes" sends; no terminal is a
        /// usage error, not a no.
        #[test]
        fn a_write_is_confirmed_by_y_or_yes_and_refused_without_a_terminal() {
            for (answer, sends) in [("y\n", true), ("YES\n", true), ("n\n", false), ("", false)] {
                let mut err = Vec::new();
                let got = confirmed(
                    "Retry job 7?",
                    JobAction::Retry.as_str(),
                    true,
                    &mut answer.as_bytes(),
                    &mut err,
                )
                .ok();
                assert_eq!(got, Some(sends), "{answer:?}");
                let said = String::from_utf8(err).unwrap();
                assert!(said.starts_with("Retry job 7? [y/N] "), "{said}");
                assert_eq!(said.ends_with("nothing sent\n"), !sends, "{said}");
            }
            let refused = confirmed(
                "?",
                JobAction::Play.as_str(),
                false,
                &mut "y\n".as_bytes(),
                &mut Vec::new(),
            );
            assert!(matches!(refused, Err(f) if f.code == exit::USAGE));
        }

        fn temp_config(name: &str, raw: &str) -> ConfigArgs {
            let dir = std::env::temp_dir().join(format!("bw-cli-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("config.toml");
            std::fs::write(&path, raw).unwrap();
            ConfigArgs { config: Some(path) }
        }

        /// A Ctrl-C already pending when `watch` starts ends it with the
        /// unknown verdict, before the first tick.
        #[tokio::test]
        async fn a_watch_interrupted_before_its_first_tick_is_unknown() {
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../bridgewatch-core/tests/fixtures/4cfaced9-deployed");
            let config = temp_config(
                "watch-int",
                "[accounts.gl]\ntoken = { env = \"BW_NEVER\" }\n[[watches]]\nid = \"w\"\naccount = \"gl\"\nproject = 1\n",
            );
            let args = WatchArgs {
                watches: Vec::new(),
                json: false,
                read_only: false,
                ticks: None,
                fixture: Some(fixture),
            };
            let code = watch_until(&config, args, interrupt(true), ledger("int")).await;
            assert_eq!(code.ok(), Some(exit::UNKNOWN));
        }

        /// The one interrupt type the `watch` tests share, already fired or
        /// never, so one copy of the generic `watch_until` takes every path.
        async fn interrupt(now: bool) {
            if !now {
                std::future::pending::<()>().await;
            }
        }

        /// Two ticks of a recorded fixture, in both output forms, end with
        /// the last tick's verdict.
        #[tokio::test(start_paused = true)]
        async fn a_watch_of_a_fixture_runs_its_ticks_and_exits_with_the_verdict() {
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../bridgewatch-core/tests/fixtures/4cfaced9-deployed");
            let config = temp_config(
                "watch-ticks",
                "[accounts.gl]\ntoken = { env = \"BW_NEVER\" }\n[[watches]]\nid = \"w\"\naccount = \"gl\"\nproject = 12345678\nref = \"main\"\ndeploy_markers = [\"deploy:origins\"]\n",
            );
            for json in [false, true] {
                let args = WatchArgs {
                    watches: Vec::new(),
                    json,
                    read_only: false,
                    ticks: Some(2),
                    fixture: Some(fixture.clone()),
                };
                let code = watch_until(&config, args, interrupt(false), ledger("ticks")).await;
                assert_eq!(code.ok(), Some(exit::OK), "json: {json}");
            }
        }

        /// A ledger file of this test's own, never the CLI's.
        fn ledger(name: &str) -> std::path::PathBuf {
            std::env::temp_dir().join(format!("bw-cli-ledger-{name}-{}.json", std::process::id()))
        }

        /// Against a GitLab on loopback, a pipeline that fails between two
        /// ticks is one notification, in both output forms, and the ledger
        /// remembers it.
        #[tokio::test]
        async fn a_watch_of_a_live_gitlab_notifies_once_in_either_form() {
            let row = |status: &str| {
                format!(
                    r#"[{{"id":7,"iid":7,"project_id":1,"sha":"0123456789abcdef0123456789abcdef01234567","ref":"main","status":"{status}","source":"push","created_at":"2026-11-01T10:00:00Z","updated_at":"2026-11-01T10:05:00Z"}}]"#
                )
            };
            let failed_job = r#"[{"id":70,"name":"test","stage":"test","status":"failed","allow_failure":false}]"#;
            for json in [false, true] {
                let base = serve(|_| {
                    vec![
                        (200, r#"{"id":9,"name":"bw","scopes":["read_api"],"expires_at":null,"active":true}"#.to_string()),
                        (200, row("running")),
                        (200, "[]".into()),
                        (200, "[]".into()),
                        (200, row("failed")),
                        (200, failed_job.into()),
                        (200, "[]".into()),
                    ]
                });
                let config = temp_config(
                    &format!("watch-live-{json}"),
                    &format!(
                        "[accounts.gl]\nbase_url = \"{base}\"\ntoken = {{ command = [\"echo\", \"glpat-LOOPBACK\"] }}\n\
                         [[watches]]\nid = \"w\"\naccount = \"gl\"\nproject = 1\nref = \"main\"\n\
                         poll = {{ live_secs = 1, idle_secs = 1 }}\n"
                    ),
                );
                let args = WatchArgs {
                    watches: Vec::new(),
                    json,
                    read_only: false,
                    ticks: Some(2),
                    fixture: None,
                };
                let path = ledger(&format!("live-{json}"));
                let _ = std::fs::remove_file(&path);
                let code = watch_until(&config, args, interrupt(false), path.clone()).await;
                assert_eq!(code.ok(), Some(exit::FAILED), "json: {json}");
                assert!(path.exists(), "the ledger was written");
                let _ = std::fs::remove_file(&path);
            }
        }

        /// A loopback server answering each connection with the next of the
        /// answers `make` gives for its address, after reading the request.
        fn serve(make: impl FnOnce(&str) -> Vec<(u16, String)>) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let answers = make(&base);
            std::thread::spawn(move || {
                for ((status, body), stream) in answers.into_iter().zip(listener.incoming()) {
                    let mut stream = stream.unwrap();
                    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = n.trim().parse().unwrap();
                        }
                    }
                    reader.read_exact(&mut vec![0; length]).unwrap();
                    write!(
                        stream,
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            });
            base
        }

        /// ⛔ On Linux, a machine with no CA roots cannot build the sign-in's
        /// transport, and `auth login` says so rather than panicking. Run in a
        /// child process, because the roots are read from the environment.
        #[cfg(target_os = "linux")]
        #[tokio::test]
        async fn a_login_with_no_ca_roots_is_an_error() {
            if std::env::var_os("BW_CLI_NO_ROOTS_CHILD").is_some() {
                let config = temp_config(
                    "no-roots",
                    "[accounts.gh]\nprovider = \"github\"\ntoken = { oauth = true }\n",
                );
                let action = AuthAction::Login {
                    account: "gh".into(),
                };
                let got = auth_command(&config, action, &Memory::default()).await;
                assert_eq!(got.err().map(|f| f.code), Some(exit::ERROR));
                return;
            }
            let dir = std::env::temp_dir().join(format!("bw-cli-no-roots-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let empty = dir.join("empty.pem");
            std::fs::write(&empty, "").unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::seams::a_login_with_no_ca_roots_is_an_error",
                ])
                .env("BW_CLI_NO_ROOTS_CHILD", "1")
                .env("SSL_CERT_FILE", &empty)
                .env("SSL_CERT_DIR", &dir)
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.success());
        }

        /// `auth login`, `status` and `logout` as `main` runs them, over a
        /// store in memory and a self-managed GitLab on loopback.
        #[tokio::test]
        async fn auth_signs_in_reports_and_signs_out_through_the_store_it_is_given() {
            let base = serve(|base| {
                vec![
                    (
                        200,
                        format!(
                            r#"{{"device_code":"d","user_code":"U-1","verification_uri":"{base}/oauth/device","expires_in":60,"interval":1}}"#
                        ),
                    ),
                    (
                        200,
                        r#"{"access_token":"gl-A","token_type":"Bearer","expires_in":7200,"scope":"read_api","created_at":1}"#
                            .into(),
                    ),
                    (200, r#"{"id":1,"username":"ada"}"#.into()),
                    // `status`: the own token's expiry, one request.
                    (
                        200,
                        r#"{"id":9,"name":"bw","scopes":["read_api"],"expires_at":null,"active":true}"#
                            .into(),
                    ),
                ]
            });
            let config = temp_config(
                "auth",
                &format!(
                    "[accounts.lab]\nbase_url = \"{base}\"\ntoken = {{ oauth = {{ client_id = \"app\" }} }}\n\
                     [accounts.mine]\nbase_url = \"{base}\"\ntoken = {{ own = true }}\n"
                ),
            );
            let store = Memory::default();
            bridgewatch_core::token::set_own_token(
                "mine",
                &base,
                &bridgewatch_core::token::Secret::new("glpat-OWN"),
                &store,
            )
            .unwrap();
            let lab = || "lab".to_string();
            for (action, code) in [
                (AuthAction::Login { account: lab() }, exit::OK),
                (AuthAction::Status { account: None }, exit::OK),
                (AuthAction::Logout { account: lab() }, exit::OK),
                (
                    AuthAction::Status {
                        account: Some(lab()),
                    },
                    exit::ERROR,
                ),
            ] {
                let got = auth_command(&config, action, &store).await;
                assert_eq!(got.ok(), Some(code));
            }
        }
    }
}
