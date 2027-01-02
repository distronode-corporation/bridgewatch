// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! `bridgewatch wait`: block until one commit's pipeline on one watch has a
//! verdict, then exit with that verdict's code.
//!
//! For scripts and coding agents: "I pushed; tell me when it is green, and
//! whether it deployed". It is `check` in a loop, narrowed to one commit: the
//! same poller, the same rules, the same exit codes. It only reads from the
//! forge, so a read-only token is enough, and it keeps no notification ledger.
//! Like `check`, it adds the deploy times it learns to the shared `eta.json`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use bridgewatch_core::client::ClientError;
use bridgewatch_core::client::log::printable_line;
use bridgewatch_core::config::Config;
use bridgewatch_core::poll::{CommitLookup, Poller, Tick};
use bridgewatch_core::verdict::{IconState, PipelineView, Snapshot};
use clap::Args;

use super::render::{Origins, origins};
use super::{ConfigArgs, Failure, Outcome, build_poller, exit, load, start_logging};

#[derive(Debug, Args)]
pub struct WaitArgs {
    /// The watch the push lands on. May be left out when only one watch is
    /// configured, or only one is primary.
    #[arg(long = "watch", value_name = "ID")]
    pub watch: Option<String>,
    /// The commit, full or abbreviated (at least 7 hex digits). Defaults to
    /// `git rev-parse HEAD` in the current directory.
    #[arg(long, value_name = "SHA")]
    pub sha: Option<String>,
    /// Give up after this long and exit 124: 90s, 10m, 1h30m, or a number of
    /// seconds, at most 365 days. Without it, wait for as long as it takes.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    pub timeout: Option<Duration>,
    /// Give up, exiting 4, when the commit still has no pipeline after this
    /// long (at most 365 days). A fresh push often has none for its first
    /// seconds or minutes.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "10m")]
    pub no_pipeline_grace: Duration,
    /// Print the final verdict as one JSON object instead of a line of text.
    #[arg(long)]
    pub json: bool,
    /// Answer from a recorded fixture directory instead of the network, as
    /// `check --fixture` does.
    #[arg(long, value_name = "DIR")]
    pub fixture: Option<PathBuf>,
}

/// The longest `--timeout` or `--no-pipeline-grace`: 365 days.
///
/// ⛔ Not decoration. A deadline is `now + duration`, and an `Instant` plus a
/// duration near `u64::MAX` seconds overflows and PANICS (exit 101, Seer #58);
/// a year is far past any wait and far from that edge.
const MAX_DURATION: Duration = Duration::from_secs(365 * 24 * 3600);

/// Parse `90`, `90s`, `10m`, `1h30m`, `2h`. At least one second, at most
/// [`MAX_DURATION`]. clap names the flag in front of the message.
pub fn parse_duration(raw: &str) -> Result<Duration, String> {
    let d = parse_duration_uncapped(raw)?;
    if d > MAX_DURATION {
        return Err(format!(
            "{raw:?} is longer than the 365-day limit; write at most 8760h"
        ));
    }
    Ok(d)
}

fn parse_duration_uncapped(raw: &str) -> Result<Duration, String> {
    let text = raw.trim();
    let bad = || format!("{raw:?} is not a duration; write e.g. 90s, 10m or 1h30m");
    if text.is_empty() {
        return Err(bad());
    }
    if let Ok(secs) = text.parse::<u64>() {
        return (secs > 0)
            .then(|| Duration::from_secs(secs))
            .ok_or_else(bad);
    }
    let mut total: u64 = 0;
    let mut digits = String::new();
    let mut last_unit = u64::MAX;
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return Err(bad()),
        };
        // Units in descending order, each once: "10m1h" and "5s5s" are typos.
        if digits.is_empty() || unit >= last_unit {
            return Err(bad());
        }
        last_unit = unit;
        let n: u64 = digits.parse().map_err(|_| bad())?;
        total = n
            .checked_mul(unit)
            .and_then(|v| total.checked_add(v))
            .ok_or_else(bad)?;
        digits.clear();
    }
    if !digits.is_empty() || total == 0 {
        return Err(bad());
    }
    Ok(Duration::from_secs(total))
}

/// A commit as given: lowercase hex, at least 7 digits.
fn normalise_sha(raw: &str) -> Result<String, Failure> {
    let sha = raw.trim().to_ascii_lowercase();
    if sha.len() < 7 || sha.len() > 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Failure::new(
            exit::USAGE,
            anyhow::anyhow!("--sha {raw:?} is not a commit sha (7 to 64 hex digits)"),
        ));
    }
    Ok(sha)
}

/// The current directory's `HEAD`.
fn git_head() -> Result<String, Failure> {
    let no_head = |why: String| {
        Failure::new(
            exit::USAGE,
            anyhow::anyhow!("no --sha given, and {why}; pass --sha <commit>"),
        )
    };
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| no_head(format!("git could not be run ({e})")))?;
    if !out.status.success() {
        return Err(no_head(
            "the current directory is not a git repository with a commit".into(),
        ));
    }
    normalise_sha(&String::from_utf8_lossy(&out.stdout))
}

/// The watch to wait on: the one named, else the only one, else the only
/// primary one.
fn pick_watch(config: &Config, named: Option<&str>) -> Result<String, Failure> {
    let known: Vec<&str> = config.watches.iter().map(|w| w.id.as_str()).collect();
    if let Some(id) = named {
        return if known.contains(&id) {
            Ok(id.to_string())
        } else {
            Err(Failure::new(
                exit::USAGE,
                anyhow::anyhow!(
                    "no watch with id {id:?}; configured watches are [{}]",
                    known.join(", ")
                ),
            ))
        };
    }
    if let [only] = known.as_slice() {
        return Ok((*only).to_string());
    }
    let primaries: Vec<&str> = config
        .watches
        .iter()
        .filter(|w| w.role.is_primary())
        .map(|w| w.id.as_str())
        .collect();
    if let [only] = primaries.as_slice() {
        return Ok((*only).to_string());
    }
    Err(Failure::new(
        exit::USAGE,
        anyhow::anyhow!(
            "more than one watch could carry this push; name one with --watch (configured: [{}])",
            known.join(", ")
        ),
    ))
}

/// The newest pipeline for this commit on this watch. A re-run of the same
/// commit is a new pipeline, and the newest one is the answer.
fn find_row<'a>(snapshot: &'a Snapshot, watch: &str, sha: &str) -> Option<&'a PipelineView> {
    snapshot
        .watches
        .iter()
        .filter(|w| w.id == watch)
        .flat_map(|w| &w.rows)
        .filter(|r| r.sha.to_ascii_lowercase().starts_with(sha))
        .max_by_key(|r| r.id)
}

/// Whether a row's verdict is final.
///
/// ⚠️ Not while anything is in flight, even when the state already reads
/// `failed` or `deployed`: a post-deploy failure can still downgrade a deploy,
/// and a failed pipeline can still deploy. A parked gate is final, because
/// nothing moves until a person does, and waiting on that is what `--timeout`
/// would otherwise be spent on.
fn settled(row: &PipelineView) -> bool {
    !row.live && !matches!(row.state, IconState::Running | IconState::Unknown)
}

/// Whether a pipeline that has ended stays `unknown`: everything there is of it
/// was read, on this tick or before.
///
/// ⛔ A job in a status this build does not know, or a verdict script that cannot
/// say, is the same on the next poll, and a wait without a `--timeout` never
/// ended. What could not be read is asked for again.
fn stays_unknown(tick: &Tick, watch: &str, row: &PipelineView) -> bool {
    let unread = tick.row_errors.get(watch);
    !row.live
        && row.state == IconState::Unknown
        && may_look_up(tick, watch)
        && unread.is_none_or(|rows| !rows.contains_key(&row.id))
}

fn report(
    plan: &Plan,
    row: Option<&PipelineView>,
    code: i32,
    timed_out: bool,
    reason: Option<&str>,
) -> String {
    let mut report = serde_json::json!({
        "watch": plan.watch,
        // As in a snapshot, for `log --account` on the job it names.
        "account": plan.account,
        "sha": plan.sha,
        "state": row.map(|r| r.state.as_str()),
        "exit": code,
        "timed_out": timed_out,
        // Why there is no verdict: skipped, no pipeline, a refused request, a
        // status that is not known.
        "reason": reason,
        "pipeline": row,
        // As in a line of `watch --json`, for the links of `pipeline`.
        "origins": plan.origins,
    });
    // Only on a watch that has one, as in a snapshot.
    if let Some(name) = &plan.name {
        report["name"] = name.as_str().into();
    }
    report.to_string()
}

/// `1h30m`, `10m`, `90s`: a duration as `--timeout` takes one.
fn human(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 || out.is_empty() {
        out.push_str(&format!("{s}s"));
    }
    out
}

/// What one wait is for.
struct Plan {
    watch: String,
    /// The watch's `name`, said instead of its id in what a person reads.
    name: Option<String>,
    /// The watch's account, named in a refusal.
    account: String,
    /// Where each account's links may be opened, for the JSON.
    origins: Origins,
    sha: String,
    timeout: Option<Duration>,
    grace: Duration,
}

impl Plan {
    fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.watch)
    }

    fn sha7(&self) -> &str {
        &self.sha[..self.sha.len().min(7)]
    }
}

/// How a wait ended.
#[derive(Debug)]
enum Ended {
    /// The commit's pipeline settled.
    Verdict(Box<PipelineView>),
    /// Its pipeline was skipped: it ran nothing, so there is no verdict.
    Skipped,
    /// Still no pipeline after the grace.
    NoPipeline,
    /// A request was refused in a way no retry fixes: the token (401, 403, a
    /// sign-in that has to be redone) or the project (404).
    Refused(String),
    /// `--timeout` ran out; the last row seen, if any.
    TimedOut(Option<PipelineView>),
    /// Ctrl-C; the last row seen, if any.
    Interrupted(Option<PipelineView>),
}

impl Ended {
    /// The exit code. ⛔ A refusal is what `check` exits with for the same
    /// answer: the watch reads `unknown`, so 4. 70 is a token that does not
    /// RESOLVE, before anything is sent, and `wait` inherits that one from
    /// building the poller exactly as `check` does.
    fn code(&self) -> i32 {
        match self {
            Ended::Verdict(row) => super::code_for(row.state),
            Ended::Skipped | Ended::NoPipeline | Ended::Refused(_) => exit::UNKNOWN,
            Ended::TimedOut(_) => exit::TIMEOUT,
            Ended::Interrupted(Some(_)) => exit::PENDING,
            Ended::Interrupted(None) => exit::UNKNOWN,
        }
    }
}

/// An answer no retry will change: the token is refused or has to be signed
/// in again, the project is not there, a list or an answer is longer than is
/// read, or a request is one bridgewatch does not send (a next page on another
/// host). A 429, a 5xx or a dropped connection is not one, and keeps the
/// poller's backoff.
fn refusal(plan: &Plan, error: &ClientError, text: Option<&str>) -> Option<String> {
    let status = match error {
        ClientError::Auth { status, .. } => format!(" (HTTP {status})"),
        ClientError::NotFound { .. } => " (HTTP 404)".to_string(),
        ClientError::SignInAgain { .. }
        | ClientError::Token { .. }
        | ClientError::Unsupported { .. }
        | ClientError::Incomplete { .. } => String::new(),
        _ => return None,
    };
    let text = text.map_or_else(|| error.to_string(), str::to_string);
    Some(format!("account {}: {text}{status}", plan.account))
}

fn line(watch: &str, row: &PipelineView) -> String {
    let url = row
        .web_url
        .as_deref()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    format!(
        "{watch} {} #{}: {} (deploy: {}){url}",
        row.sha7, row.id, row.state, row.deploy
    )
}

pub async fn run(config_args: &ConfigArgs, args: WaitArgs) -> Outcome {
    let loaded = load(config_args)?;
    start_logging(&loaded);
    let mut config = loaded.config;
    let watch = pick_watch(&config, args.watch.as_deref())?;
    let sha = match &args.sha {
        Some(raw) => normalise_sha(raw)?,
        None => git_head()?,
    };
    // Only the one watch is polled, so only its account's token is read.
    config.watches.retain(|w| w.id == watch);
    let only = config.watches.first();
    let account = only.map(|w| w.account.clone()).unwrap_or_default();
    let name = only.and_then(|w| w.display_name()).map(str::to_string);

    let mut poller = build_poller(&config, args.fixture.as_ref())?;
    let plan = Plan {
        watch,
        name,
        account,
        origins: origins(&config),
        sha,
        timeout: args.timeout,
        grace: args.no_pipeline_grace,
    };

    // ⛔ One Ctrl-C listener for the whole run, installed before the first
    // tick, as `watch` does and for the same reasons (see there).
    let ended = start(&mut poller, &plan, tokio::signal::ctrl_c()).await;
    let (out, err, code) = finish(&plan, &ended, args.json);
    if let Some(out) = out {
        println!("{out}");
    }
    if let Some(err) = err {
        eprintln!("{}", printable_line(&err));
    }
    poller.save_pending();
    Ok(code)
}

/// The wait, unless `interrupt` has already fired: a Ctrl-C before the first
/// tick ends it with nothing seen.
async fn start<F: Future>(poller: &mut Poller, plan: &Plan, interrupt: F) -> Ended {
    tokio::pin!(interrupt);
    if std::future::poll_fn(|cx| std::task::Poll::Ready(interrupt.as_mut().poll(cx)))
        .await
        .is_ready()
    {
        return Ended::Interrupted(None);
    }
    wait_for(poller, plan, interrupt).await
}

/// What a finished wait prints on stdout and on stderr, and its exit code.
fn finish(plan: &Plan, ended: &Ended, json: bool) -> (Option<String>, Option<String>, i32) {
    let code = ended.code();
    let (row, reason) = match ended {
        Ended::Verdict(row) => {
            // An `unknown` that no retry changes says which status it is about.
            let why = row
                .unknown_status()
                .filter(|_| row.state == IconState::Unknown);
            let out = match json {
                true => report(plan, Some(row), code, false, why.as_deref()),
                false => printable_line(&line(plan.label(), row)),
            };
            return (Some(out), why, code);
        }
        Ended::Interrupted(_) => return (None, None, code),
        Ended::Skipped => (None, format!("pipeline for {} was skipped", plan.sha7())),
        Ended::NoPipeline => (
            None,
            format!(
                "no pipeline for {} after {}",
                plan.sha7(),
                human(plan.grace)
            ),
        ),
        Ended::Refused(why) => (None, why.clone()),
        Ended::TimedOut(last) => (
            last.as_ref(),
            format!(
                "timed out after {}s waiting for {} on {} (last seen: {})",
                plan.timeout.map(|t| t.as_secs()).unwrap_or_default(),
                plan.sha,
                plan.label(),
                last.as_ref()
                    .map(|r| r.state.as_str())
                    .unwrap_or("no pipeline")
            ),
        ),
    };
    let timed_out = matches!(ended, Ended::TimedOut(_));
    let out = json.then(|| report(plan, row, code, timed_out, Some(&reason)));
    (out, Some(reason), code)
}

/// Why nothing will say how this pipeline ended, when it has: one of its lists
/// can never be read.
///
/// ⛔ Its row stays `unknown` then, which is not settled, and the wait would go
/// on for ever over a child in a project the token cannot see. While anything
/// still runs it does go on: a failure to come is a verdict all the same.
fn unreadable(plan: &Plan, tick: &Tick, row: &PipelineView) -> Option<String> {
    let errors = tick.row_errors.get(&plan.watch)?.get(&row.id)?;
    match row.live {
        true => None,
        false => errors.iter().find_map(|e| refusal(plan, e, None)),
    }
}

/// Whether this tick may be followed by a direct lookup for `watch`: its list
/// request was sent this tick and worked.
///
/// ⛔ Not "the view has no error". A view's error is also any OTHER pipeline's
/// failed jobs, child or script, and one that keeps failing used to stop every
/// lookup, so a skipped or absent commit was never answered (Seer, #58). And
/// not "no list error" alone: a watch sitting out a backoff has none this tick,
/// and a lookup then would be exactly the request the backoff is holding back.
fn may_look_up(tick: &Tick, watch: &str) -> bool {
    tick.polled.contains(watch) && !tick.list_errors.contains_key(watch)
}

/// Wait until the commit has an answer: its pipeline settles, it turns out to
/// have none, a request is refused for good, time runs out, or `interrupt`.
///
/// ⛔ A commit missing from the watch's rows is looked up DIRECTLY, never
/// inferred from what the rows hold: the rows keep only the newest settled
/// pipelines and never a skipped one, and an old commit can still get a new
/// pipeline (a re-run, a manual one). The lookup only runs on a tick whose
/// list request for this watch worked, so it never jumps a backoff.
async fn wait_for<F>(poller: &mut Poller, plan: &Plan, mut interrupt: Pin<&mut F>) -> Ended
where
    F: Future,
{
    let started = tokio::time::Instant::now();
    // Never `None` for a timeout given: `parse_duration` caps it at a year.
    let deadline = plan.timeout.and_then(|t| started.checked_add(t));
    let expired = async {
        match deadline {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(expired);
    let mut last: Option<PipelineView> = None;
    // Since when the commit has had no pipeline: from the start, and again from
    // the first look that no longer finds the one there was.
    let mut absent_since = Some(started);
    let mut said = String::new();
    let mut wake = bridgewatch_core::poll::WakeWatch::new();

    loop {
        wake.reset();
        let tick = tokio::select! {
            tick = poller.tick() => tick,
            _ = &mut interrupt => return Ended::Interrupted(last),
            _ = &mut expired => return Ended::TimedOut(last),
        };
        let view = tick.snapshot.watches.iter().find(|w| w.id == plan.watch);
        if let Some(e) = tick.list_errors.get(&plan.watch)
            && let Some(why) = refusal(plan, e, view.and_then(|v| v.error.as_deref()))
        {
            return Ended::Refused(why);
        }

        let mut row = find_row(&tick.snapshot, &plan.watch, &plan.sha).cloned();
        let mut lookup_error: Option<String> = None;
        let mut none_yet = false;
        if row.is_none() && may_look_up(&tick, &plan.watch) {
            let looked = tokio::select! {
                looked = poller.look_up_commit(&plan.watch, &plan.sha) => looked,
                _ = &mut interrupt => return Ended::Interrupted(last),
                _ = &mut expired => return Ended::TimedOut(last),
            };
            match looked {
                Ok(CommitLookup::Found(found)) => row = Some(*found),
                Ok(CommitLookup::Skipped(_)) => return Ended::Skipped,
                Ok(CommitLookup::NotFound) => none_yet = true,
                Err(e) => match refusal(plan, &e, None) {
                    Some(why) => return Ended::Refused(why),
                    None => lookup_error = Some(e.to_string()),
                },
            }
        }

        if let Some(r) = &row {
            absent_since = None;
            // A watch whose every match was skipped still shows the newest one,
            // as `canceled`; for a wait it is the same answer as the lookup's.
            if r.status == "skipped" {
                return Ended::Skipped;
            }
            if settled(r) || stays_unknown(&tick, &plan.watch, r) {
                return Ended::Verdict(Box::new(r.clone()));
            }
            if let Some(why) = unreadable(plan, &tick, r) {
                return Ended::Refused(why);
            }
        } else if none_yet {
            // ⛔ One that was seen and then deleted never comes back, and only its
            // first absence was measured: such a wait had no end.
            let since = absent_since.get_or_insert_with(tokio::time::Instant::now);
            if since.elapsed() >= plan.grace {
                return Ended::NoPipeline;
            }
        }

        // Progress goes to stderr, once per change, so stdout carries only
        // the answer.
        let now = match (&row, view.and_then(|v| v.error.as_deref()), lookup_error) {
            (Some(r), _, _) => format!("waiting: {}", line(plan.label(), r)),
            (None, Some(e), _) => format!("waiting: {}: {e}", plan.label()),
            (None, None, Some(e)) => format!("waiting: {}: {e}", plan.label()),
            (None, None, None) => format!(
                "waiting: no pipeline for {} on {} yet",
                plan.sha,
                plan.label()
            ),
        };
        if now != said {
            eprintln!("{}", printable_line(&now));
            said = now;
        }
        if row.is_some() {
            last = row;
        }

        // A wake from sleep polls at once (`WakeWatch`).
        tokio::select! {
            _ = tokio::time::sleep(tick.next_interval) => {}
            _ = wake.woke() => {}
            _ = &mut interrupt => return Ended::Interrupted(last),
            _ = &mut expired => return Ended::TimedOut(last),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Ended, Origins, Plan, finish, human, normalise_sha, parse_duration, pick_watch, refusal,
        start, wait_for,
    };
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use bridgewatch_core::client::script::ScriptTransport;
    use bridgewatch_core::client::{ClientError, RequestRing, ReqwestTransport, client_for};
    use bridgewatch_core::config::parse_str;
    use bridgewatch_core::poll::Poller;
    use bridgewatch_core::token::Secret;

    // -----------------------------------------------------------------------
    // The wait loop, against a scripted GitLab on a paused clock
    // -----------------------------------------------------------------------

    /// The commit being waited on, and two later ones on the same ref.
    const A: &str = "aaaaaaa0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbb0bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "ccccccc0cccccccccccccccccccccccccccccccc";

    /// The list request a tick sends, and the direct lookup `wait` sends.
    /// ⚠️ Neither is a substring of the other: the lookup's `sha=` sits
    /// between `ref` and `order_by`.
    const TICK: &str = "pipelines?ref=main&order_by";
    const LOOKUP: &str = "pipelines?ref=main&sha=";

    /// One watch that shows only its newest settled pipeline, so an older
    /// commit is out of its rows as soon as anything newer settles.
    fn poller(script: &Arc<ScriptTransport>) -> Poller {
        poller_with(script, "")
    }

    /// The same watch, with more of its keys (`poll = { .. }`).
    fn poller_with(script: &Arc<ScriptTransport>, extra: &str) -> Poller {
        poller_full(script, "", extra)
    }

    /// The same, with more of the account's keys too.
    fn poller_full(script: &Arc<ScriptTransport>, account: &str, extra: &str) -> Poller {
        let raw = r#"
[accounts.gitlab]
token = { env = "BRIDGEWATCH_TEST_TOKEN_NEVER_SET" }
ACCOUNT

[[watches]]
id = "main-push"
account = "gitlab"
project = 1
ref = "main"
show = { settled = 1 }
"#;
        let raw = format!("{}{extra}\n", raw.replace("ACCOUNT", account));
        let config = parse_str(&raw, Path::new("wait.toml"))
            .expect("config")
            .config;
        let ring = RequestRing::default();
        let client = client_for(
            &config.accounts["gitlab"],
            &Secret::new("t"),
            script.clone(),
            ring.clone(),
        )
        .expect("client");
        Poller::with_clients(
            &config,
            BTreeMap::from([("gitlab".to_string(), client)]),
            ring,
        )
        .expect("poller")
    }

    fn plan() -> Plan {
        Plan {
            watch: "main-push".into(),
            name: None,
            account: "gitlab".into(),
            origins: Origins::from([(
                "gitlab".to_string(),
                ["https://gitlab.com".to_string()].into(),
            )]),
            sha: A.into(),
            // An hour, so a wait that never answers fails as `TimedOut`
            // rather than hanging the test run.
            timeout: Some(Duration::from_secs(3600)),
            grace: Duration::from_secs(600),
        }
    }

    /// A named watch is said by its name; the JSON keeps the id and adds the
    /// name, which a watch without one does not carry.
    #[test]
    fn a_named_watch_is_said_by_its_name_and_reported_by_its_id() {
        let named = Plan {
            name: Some("Website".into()),
            ..plan()
        };
        let timed_out = Ended::TimedOut(None);
        let (_, said, _) = finish(&named, &timed_out, false);
        assert!(said.unwrap().contains(" on Website (last seen"));
        let json = |plan: &Plan| -> serde_json::Value {
            let (out, _, _) = finish(plan, &timed_out, true);
            serde_json::from_str(&out.unwrap()).expect("JSON")
        };
        let report = json(&named);
        assert_eq!(
            (&report["watch"], &report["name"]),
            (&"main-push".into(), &"Website".into())
        );
        assert_eq!(report["account"], named.account.as_str());
        assert_eq!(
            report["origins"],
            serde_json::json!({ "gitlab": ["https://gitlab.com"] })
        );
        assert_eq!(json(&plan()).get("name"), None);
    }

    /// One GitLab pipeline row.
    fn pipeline(id: u64, sha: &str, status: &str) -> String {
        format!(
            r#"{{"id":{id},"iid":{id},"project_id":1,"sha":"{sha}","ref":"main",
                 "status":"{status}","source":"push",
                 "web_url":"https://gitlab.com/p/-/pipelines/{id}",
                 "created_at":"2026-11-07T00:00:00Z","updated_at":"2026-11-07T00:10:00Z"}}"#
        )
    }

    fn list(rows: &[String]) -> String {
        format!("[{}]", rows.join(","))
    }

    /// The same answer, many times: a wait polls until it has its answer.
    fn always(script: &ScriptTransport, contains: &str, status: u16, body: &str) {
        for _ in 0..200 {
            script.reply(contains, status, body);
        }
    }

    /// A pipeline with no jobs and no bridges: judged from its own status.
    fn empty_detail(script: &ScriptTransport, id: u64) {
        always(script, &format!("pipelines/{id}/jobs"), 200, "[]");
        always(script, &format!("pipelines/{id}/bridges"), 200, "[]");
    }

    /// ⛔ A wait that never ends fails its own test and does not hang the run,
    /// also when its plan has no timeout: two hours are longer than the timeout
    /// of every plan here, and pass at once on a paused clock.
    async fn wait(poller: &mut Poller, plan: &Plan) -> Ended {
        let never = std::future::pending::<()>();
        tokio::pin!(never);
        let ended = wait_for(poller, plan, never);
        tokio::time::timeout(Duration::from_secs(2 * 3600), ended)
            .await
            .expect("the wait ends by itself")
    }

    /// The verdict a wait ended in, if it ended in one.
    fn verdict_of(ended: &Ended) -> Option<&bridgewatch_core::verdict::PipelineView> {
        match ended {
            Ended::Verdict(row) => Some(row),
            _ => None,
        }
    }

    fn requests_to(script: &ScriptTransport, contains: &str) -> usize {
        script
            .requests()
            .iter()
            .filter(|r| r.url.contains(contains))
            .count()
    }

    /// ⛔ A skipped pipeline is never one of a watch's rows. Looked up
    /// directly, it is an answer at once: there will be no verdict.
    #[tokio::test(start_paused = true)]
    async fn a_skipped_pipeline_is_an_answer_not_a_wait() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, LOOKUP, 200, &list(&[pipeline(10, A, "skipped")]));
        always(&script, TICK, 200, &list(&[pipeline(20, B, "success")]));
        empty_detail(&script, 20);
        let mut poller = poller(&script);

        let ended = wait(&mut poller, &plan()).await;
        assert!(matches!(ended, Ended::Skipped), "{ended:?}");
        assert_eq!(ended.code(), crate::exit::UNKNOWN);
    }

    /// ⛔ A commit whose pipeline has dropped out of the rows is judged from
    /// that pipeline, with the code `check` gives its state. Never from its age.
    #[tokio::test(start_paused = true)]
    async fn a_commit_out_of_the_rows_is_judged_from_its_own_pipeline() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, LOOKUP, 200, &list(&[pipeline(10, A, "failed")]));
        always(
            &script,
            TICK,
            200,
            &list(&[
                pipeline(30, C, "success"),
                pipeline(20, B, "success"),
                pipeline(10, A, "failed"),
            ]),
        );
        for id in [10, 20, 30] {
            empty_detail(&script, id);
        }
        let mut poller = poller(&script);

        let ended = wait(&mut poller, &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.id, 10, "the commit's own pipeline, not the newest");
        assert_eq!(row.status, "failed");
        assert_eq!(ended.code(), crate::code_for(row.state));
        assert_eq!(ended.code(), crate::exit::FAILED);
    }

    /// An abbreviated sha is expanded through the provider before the lookup,
    /// because GitLab's `sha` (and GitHub's `head_sha`) match a full sha only.
    #[tokio::test(start_paused = true)]
    async fn an_abbreviated_sha_is_expanded_before_it_is_looked_up() {
        let script = Arc::new(ScriptTransport::new());
        always(
            &script,
            "repository/commits/aaaaaaa0",
            200,
            &format!(r#"{{"id":"{A}"}}"#),
        );
        always(
            &script,
            &format!("sha={A}"),
            200,
            &list(&[pipeline(10, A, "failed")]),
        );
        always(
            &script,
            TICK,
            200,
            &list(&[pipeline(20, B, "success"), pipeline(10, A, "failed")]),
        );
        for id in [10, 20] {
            empty_detail(&script, id);
        }
        let mut poller = poller(&script);

        let plan = Plan {
            sha: "aaaaaaa0".into(),
            ..plan()
        };
        let ended = wait(&mut poller, &plan).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.id, 10);
    }

    /// A fresh push has no pipeline for a while. Waited for, not given up on.
    #[tokio::test(start_paused = true)]
    async fn a_pipeline_not_created_yet_is_waited_for() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, LOOKUP, 200, "[]");
        script.reply(TICK, 200, "[]");
        script.reply(TICK, 200, "[]");
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let mut poller = poller(&script);

        let ended = wait(&mut poller, &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.id, 10);
        assert_eq!(ended.code(), crate::exit::OK);
        assert_eq!(
            requests_to(&script, LOOKUP),
            2,
            "looked up while it had none"
        );
    }

    /// ⛔ ...but not forever: still none after the grace is an answer, `unknown`.
    #[tokio::test(start_paused = true)]
    async fn a_pipeline_never_created_ends_after_the_grace() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, LOOKUP, 200, "[]");
        always(&script, TICK, 200, "[]");
        let mut poller = poller(&script);

        let started = tokio::time::Instant::now();
        let ended = wait(&mut poller, &plan()).await;
        assert!(matches!(ended, Ended::NoPipeline), "{ended:?}");
        assert_eq!(ended.code(), crate::exit::UNKNOWN);
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_secs(600),
            "not before the grace: {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(700),
            "but soon after it: {waited:?}"
        );
    }

    /// ⛔ A refused token or a missing project is an answer at once, with the
    /// code `check` exits with for the same tick, and one request sent.
    #[tokio::test(start_paused = true)]
    async fn a_401_or_404_ends_at_once_with_checks_code() {
        for (status, body) in [
            (401, r#"{"message":"401 Unauthorized"}"#),
            (404, r#"{"message":"404 Project Not Found"}"#),
        ] {
            let script = Arc::new(ScriptTransport::new());
            always(&script, TICK, status, body);
            let mut check = poller(&script);
            let check_code = crate::exit_code(&check.tick().await.snapshot);

            let script = Arc::new(ScriptTransport::new());
            always(&script, TICK, status, body);
            let mut poller = poller(&script);
            let ended = wait(&mut poller, &plan()).await;
            let http = format!("(HTTP {status})");
            assert!(
                matches!(&ended, Ended::Refused(why)
                    if why.starts_with("account gitlab: ") && why.ends_with(&http)),
                "{status}: {ended:?}"
            );
            assert_eq!(ended.code(), check_code, "{status}");
            assert_eq!(ended.code(), crate::exit::UNKNOWN, "{status}");
            assert_eq!(script.requests().len(), 1, "{status}: no retry");
        }
    }

    /// A 503 is weather: retried on the poller's backoff, then answered.
    ///
    /// ⚠️ On the real clock, with a one-second interval: the backoff gate
    /// reads the wall clock (it must survive a laptop's sleep), so a paused
    /// tokio clock would spin through deferred ticks until real time caught up.
    #[tokio::test]
    async fn a_503_is_retried() {
        let script = Arc::new(ScriptTransport::new());
        script.reply(TICK, 503, "");
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let mut poller = poller_with(&script, "poll = { live_secs = 1, idle_secs = 1 }");

        let ended = wait(&mut poller, &plan()).await;
        assert!(matches!(ended, Ended::Verdict(_)), "{ended:?}");
        assert_eq!(requests_to(&script, TICK), 2);
    }

    /// Pipeline 10 of [`A`], ended green, with a trigger job whose child
    /// pipeline 12 is in another project, and 10's one job in `status`.
    fn with_child_elsewhere(script: &ScriptTransport, status: &str) {
        always(script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        let job = format!(r#"[{{"id":1,"name":"build","status":"{status}"}}]"#);
        script.reply("pipelines/10/jobs", 200, &job);
        always(script, "pipelines/10/jobs", 200, "[]");
        always(
            script,
            "pipelines/10/bridges",
            200,
            r#"[{"id":11,"name":"trigger:other","status":"success",
                 "downstream_pipeline":{"id":12,"project_id":2,"status":"success"}}]"#,
        );
    }

    /// ⛔ A child the token can never read leaves its pipeline `unknown`, and
    /// asking again changes nothing: the wait ends once the pipeline has, and
    /// says which request was refused. While a job still runs it goes on.
    #[tokio::test]
    async fn a_child_that_can_never_be_read_ends_the_wait_once_the_pipeline_has() {
        for (status, polls) in [("success", 1), ("running", 2)] {
            let script = Arc::new(ScriptTransport::new());
            with_child_elsewhere(&script, status);
            always(&script, "projects/2/pipelines/12/jobs", 404, "{}");
            let mut poller = poller_full(
                &script,
                "rate_limit_backoff = { max_secs = 1 }",
                "poll = { live_secs = 1, idle_secs = 1 }",
            );
            let ended = wait(&mut poller, &plan()).await;
            let (_, why, code) = finish(&plan(), &ended, false);
            let why = why.expect("it says why");
            assert!(why.starts_with("account gitlab: "), "{status}: {why}");
            assert!(why.contains("/projects/2/pipelines/12/jobs"), "{why}");
            assert!(why.ends_with("(HTTP 404)"), "{why}");
            assert_eq!(code, crate::exit::UNKNOWN);
            assert_eq!(requests_to(&script, TICK), polls, "{status}");
        }
    }

    /// ⛔ A child could not be read, and on the next look the list could not: the row
    /// from before is still shown, `unknown`. That is no answer, and the wait goes on
    /// until both are read.
    #[tokio::test]
    async fn a_row_from_before_is_no_answer_while_the_list_cannot_be_read() {
        let script = Arc::new(ScriptTransport::new());
        script.reply(TICK, 200, &list(&[pipeline(10, A, "success")]));
        script.reply(TICK, 503, "");
        with_child_elsewhere(&script, "success");
        script.reply("projects/2/pipelines/12/jobs", 503, "");
        always(&script, "projects/2/pipelines/12/jobs", 200, "[]");
        always(&script, "projects/2/pipelines/12/bridges", 200, "[]");
        let mut poller = poller_full(
            &script,
            "rate_limit_backoff = { max_secs = 1 }",
            "poll = { live_secs = 1, idle_secs = 1 }",
        );
        let ended = wait(&mut poller, &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.state.as_str(), "succeeded_no_deploy");
        assert_eq!(requests_to(&script, TICK), 3);
    }

    /// A GitLab on loopback with pipeline 10 of [`A`], whose answer to every
    /// request with `long` in it is one byte longer than is read.
    fn answers_too_much(long: &'static str) -> String {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut asked = String::new();
                let mut request = std::io::BufReader::new(&stream);
                while request.read_line(&mut asked).is_ok_and(|n| n > 2) {}
                let first = asked.lines().next().unwrap_or_default();
                let body = if first.contains(long) {
                    " ".repeat(bridgewatch_core::client::http::MAX_BODY_BYTES + 1)
                } else if first.contains("/pipelines?") {
                    list(&[pipeline(10, A, "success")])
                } else {
                    "[]".to_string()
                };
                let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
                // The client hangs up once it has read enough.
                let _ = (&stream).write_all(format!("{head}{body}").as_bytes());
            }
        });
        base
    }

    /// ⛔ An answer that is longer than is read is as long the next time. The
    /// wait has no `--timeout`, and ends: with `unknown`, and the reason.
    #[tokio::test]
    async fn an_answer_that_is_too_long_ends_a_wait_that_has_no_timeout() {
        for long in ["/pipelines?", "/pipelines/10/jobs"] {
            let raw = format!(
                "[accounts.gitlab]\nbase_url = \"{}\"\n\
                 token = {{ env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }}\n\
                 rate_limit_backoff = {{ max_secs = 1 }}\n\
                 [[watches]]\nid = \"main-push\"\naccount = \"gitlab\"\nproject = 1\n\
                 ref = \"main\"\npoll = {{ live_secs = 1, idle_secs = 1 }}\n",
                answers_too_much(long)
            );
            let config = parse_str(&raw, Path::new("wait.toml"))
                .expect("config")
                .config;
            let ring = RequestRing::default();
            let transport = ReqwestTransport::new(Duration::from_secs(30)).expect("a transport");
            let client = client_for(
                &config.accounts["gitlab"],
                &Secret::new("t"),
                Arc::new(transport),
                ring.clone(),
            )
            .expect("client");
            let clients = BTreeMap::from([("gitlab".to_string(), client)]);
            let mut poller = Poller::with_clients(&config, clients, ring).expect("poller");

            let plan = Plan {
                timeout: None,
                ..plan()
            };
            let ended = tokio::time::timeout(Duration::from_secs(20), wait(&mut poller, &plan))
                .await
                .expect("the wait ends by itself");
            let (_, why, code) = finish(&plan, &ended, false);
            let why = why.expect("it says why");
            assert!(why.contains("is longer than 16 MiB"), "{long}: {why}");
            assert_eq!(code, crate::exit::UNKNOWN, "{long}");
        }
    }

    /// A list that is over a limit, or that says it goes on somewhere it is not
    /// followed to, says the same next time: `unknown` at once.
    #[tokio::test(start_paused = true)]
    async fn a_list_that_is_never_read_to_its_end_ends_a_wait_that_has_no_timeout() {
        let too_long = list(&vec![pipeline(10, A, "success"); 10_001]);
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        script.reply("pipelines/10/jobs", 200, &too_long);
        always(&script, "pipelines/10/bridges", 200, "[]");
        let plan = Plan {
            timeout: None,
            ..plan()
        };
        let ended = wait(&mut poller(&script), &plan).await;
        assert!(
            matches!(&ended, Ended::Refused(why) if why.contains("more than 10000 entries")),
            "{ended:?}"
        );
        assert_eq!(ended.code(), crate::exit::UNKNOWN);

        let elsewhere = ClientError::Unsupported {
            message: "a next page on another host".into(),
        };
        assert_eq!(
            refusal(&plan, &elsewhere, None).as_deref(),
            Some("account gitlab: a next page on another host")
        );
    }

    /// ⛔ Every job that is listed has passed and the pipeline still runs: the
    /// next job may not be listed yet, and it is the one that fails.
    #[tokio::test(start_paused = true)]
    async fn a_pipeline_between_two_jobs_is_waited_for() {
        let script = Arc::new(ScriptTransport::new());
        let build = r#"{"id":1,"name":"build","status":"success"}"#;
        script.reply(TICK, 200, &list(&[pipeline(10, A, "running")]));
        script.reply("pipelines/10/jobs", 200, &format!("[{build}]"));
        script.reply(TICK, 200, &list(&[pipeline(10, A, "failed")]));
        script.reply(
            "pipelines/10/jobs",
            200,
            &format!(r#"[{build},{{"id":2,"name":"test","status":"failed"}}]"#),
        );
        always(&script, "pipelines/10/bridges", 200, "[]");
        let ended = wait(&mut poller(&script), &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.failures, ["test"]);
        assert_eq!(ended.code(), crate::exit::FAILED);
    }

    /// ⛔ A pipeline has ended and one of its jobs is still `created`: it needs an optional
    /// manual job that nobody pressed, and GitLab leaves it like that for good. It does
    /// not run any more, and the wait for it had no end. When that job is the deploy,
    /// there was none.
    #[tokio::test(start_paused = true)]
    async fn a_job_that_is_left_created_does_not_keep_a_wait_going() {
        let job = |id: u64, name: &str, status: &str| {
            format!(r#"{{"id":{id},"name":"{name}","status":"{status}","allow_failure":true}}"#)
        };
        let marker = r#"deploy_markers = ["deploy"]"#;
        for (own, beside, settings, state, code) in [
            (
                "success",
                "success",
                "",
                "succeeded_no_deploy",
                crate::exit::OK,
            ),
            ("success", "manual", "", "parked_gate", crate::exit::PENDING),
            (
                "success",
                "success",
                marker,
                "canceled",
                crate::exit::PENDING,
            ),
            (
                "success",
                "manual",
                marker,
                "parked_gate",
                crate::exit::PENDING,
            ),
            // It stands at a manual job that is not optional.
            ("manual", "manual", "", "parked_gate", crate::exit::PENDING),
            (
                "manual",
                "manual",
                marker,
                "parked_gate",
                crate::exit::PENDING,
            ),
        ] {
            let script = Arc::new(ScriptTransport::new());
            always(&script, TICK, 200, &list(&[pipeline(10, A, own)]));
            let jobs = [job(1, "approve", beside), job(2, "deploy", "created")];
            always(&script, "pipelines/10/jobs", 200, &list(&jobs));
            always(&script, "pipelines/10/bridges", 200, "[]");
            let ended = wait(&mut poller_with(&script, settings), &plan()).await;
            let case = format!("{own}, approve {beside}, {settings:?}: {ended:?}");
            let row = verdict_of(&ended).expect(&case);
            assert_eq!((row.state.as_str(), row.live), (state, false), "{case}");
            assert_eq!(ended.code(), code, "{case}");
        }
    }

    /// The same in a child that waits for a person. Its trigger job waits for the child,
    /// so it runs on, and so does the pipeline.
    #[tokio::test(start_paused = true)]
    async fn a_child_that_waits_for_a_person_ends_a_wait_while_its_trigger_job_runs() {
        for settings in ["", r#"deploy_markers = ["deploy"]"#] {
            let script = Arc::new(ScriptTransport::new());
            always(&script, TICK, 200, &list(&[pipeline(10, A, "running")]));
            always(&script, "pipelines/10/jobs", 200, "[]");
            let child = r#"[{"id":11,"name":"trigger:child","status":"running",
                "downstream_pipeline":{"id":12,"project_id":1,"status":"manual"}}]"#;
            always(&script, "pipelines/10/bridges", 200, child);
            let jobs = r#"[{"id":1,"name":"approve","status":"manual"},
                {"id":2,"name":"deploy","status":"created"}]"#;
            always(&script, "pipelines/12/jobs", 200, jobs);
            let ended = wait(&mut poller_with(&script, settings), &plan()).await;
            let case = format!("{settings:?}: {ended:?}");
            let row = verdict_of(&ended).expect(&case);
            assert_eq!((row.state.as_str(), row.live), ("parked_gate", false));
            assert_eq!(ended.code(), crate::exit::PENDING, "{case}");
        }
    }

    /// A child that never ends keeps its row live, whatever its trigger job says: one
    /// that failed and may, or that was cancelled. So does one that cannot be read,
    /// beside a deploy that is out. The wait ends by its time limit.
    #[tokio::test(start_paused = true)]
    async fn a_child_that_never_ends_is_waited_for_until_the_time_limit() {
        for (trigger, own, answer) in [
            ("failed", "success", 200),
            ("canceled", "canceled", 200),
            ("success", "success", 503),
        ] {
            let script = Arc::new(ScriptTransport::new());
            always(&script, TICK, 200, &list(&[pipeline(10, A, own)]));
            let deploy = r#"[{"id":2,"name":"deploy","status":"success"}]"#;
            let jobs = if answer == 200 { "[]" } else { deploy };
            always(&script, "pipelines/10/jobs", 200, jobs);
            let child = format!(
                r#"[{{"id":11,"name":"trigger:child","status":"{trigger}","allow_failure":true,
                     "downstream_pipeline":{{"id":12,"project_id":1,"status":"running"}}}}]"#
            );
            always(&script, "pipelines/10/bridges", 200, &child);
            let build = r#"[{"id":1,"name":"build","status":"running"}]"#;
            always(&script, "pipelines/12/jobs", answer, build);
            let plan = Plan {
                timeout: Some(Duration::from_secs(60)),
                ..plan()
            };
            let mut poller = poller_with(&script, r#"deploy_markers = ["deploy"]"#);
            let ended = wait(&mut poller, &plan).await;
            let said = said_at_the_time_limit(&plan, &ended);
            assert_eq!(said, ("running".into(), true.into()), "{trigger}");
        }
    }

    /// The state and `live` of the pipeline a wait that ran out of time saw last.
    fn said_at_the_time_limit(
        plan: &Plan,
        ended: &Ended,
    ) -> (serde_json::Value, serde_json::Value) {
        let (out, _, code) = finish(plan, ended, true);
        assert_eq!(code, crate::exit::TIMEOUT, "{ended:?}");
        let mut out: serde_json::Value = serde_json::from_str(&out.expect("JSON")).expect("JSON");
        (out["state"].take(), out["pipeline"]["live"].take())
    }

    /// A verdict script has the last word. While it says `running`, also of a pipeline
    /// that has ended, there is no answer, and the wait ends by its time limit.
    #[tokio::test(start_paused = true)]
    async fn a_script_that_says_running_keeps_a_wait_going() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let plan = Plan {
            timeout: Some(Duration::from_secs(60)),
            ..plan()
        };
        let says = "[verdict]\nscript_source = '\"running\"'";
        let ended = wait(&mut poller_with(&script, says), &plan).await;
        let said = said_at_the_time_limit(&plan, &ended);
        assert_eq!(said, ("running".into(), false.into()));
    }

    /// ⛔ A job in a status this build does not know is not green, and asking
    /// again does not make it known: the wait ends, with the code of `unknown`.
    #[tokio::test(start_paused = true)]
    async fn a_status_this_build_does_not_know_ends_a_wait_that_has_no_timeout() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        let odd = r#"[{"id":1,"name":"build","status":"brand_new"}]"#;
        always(&script, "pipelines/10/jobs", 200, odd);
        always(&script, "pipelines/10/bridges", 200, "[]");
        let plan = Plan {
            timeout: None,
            ..plan()
        };
        let ended = wait(&mut poller(&script), &plan).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.state.as_str(), "unknown");
        assert_eq!(ended.code(), crate::exit::UNKNOWN);
        for json in [false, true] {
            let (out, err, _) = finish(&plan, &ended, json);
            let why = err.expect("it says why");
            assert!(why.contains("build (brand_new)"), "{why}");
            assert!(why.contains("\"ignore\" under [watches.jobs]"), "{why}");
            assert_eq!(
                out.expect("a verdict").contains("\"reason\":\"a status"),
                json
            );
        }
    }

    /// ⛔ The pipeline ran when its jobs were last read, has ended since, and its
    /// jobs can never be read again: `unknown` and the reason, not a wait for the
    /// end of a job that was running then. A failure that was seen is the verdict.
    #[tokio::test(start_paused = true)]
    async fn a_pipeline_that_ended_does_not_run_on_in_what_was_read_before() {
        let running = r#"{"id":1,"name":"build","status":"running"}"#;
        let red = format!(r#"[{running},{{"id":2,"name":"lint","status":"failed"}}]"#);
        for (jobs, code) in [
            (format!("[{running}]"), crate::exit::UNKNOWN),
            (red, crate::exit::FAILED),
        ] {
            let script = Arc::new(ScriptTransport::new());
            script.reply(TICK, 200, &list(&[pipeline(10, A, "running")]));
            always(&script, TICK, 200, &list(&[pipeline(10, A, "failed")]));
            script.reply("pipelines/10/jobs", 200, &jobs);
            let too_long = list(&vec![pipeline(10, A, "success"); 10_001]);
            script.reply("pipelines/10/jobs", 200, &too_long);
            always(&script, "pipelines/10/bridges", 200, "[]");
            let plan = Plan {
                timeout: None,
                ..plan()
            };
            let ended = wait(&mut poller(&script), &plan).await;
            assert_eq!(ended.code(), code, "{ended:?}");
            if code == crate::exit::UNKNOWN {
                let why = matches!(&ended, Ended::Refused(why) if why.contains("10000 entries"));
                assert!(why, "{ended:?}");
            }
            assert_eq!(requests_to(&script, TICK), 2);
        }
    }

    /// ⛔ The pipeline was there and has been deleted. The wait has no timeout,
    /// and ends once the commit has had none for as long as at the start.
    #[tokio::test(start_paused = true)]
    async fn a_pipeline_that_is_deleted_ends_the_wait_after_the_grace() {
        let script = Arc::new(ScriptTransport::new());
        let running = r#"[{"id":1,"name":"build","status":"running"}]"#;
        for _ in 0..30 {
            script.reply(TICK, 200, &list(&[pipeline(10, A, "running")]));
            script.reply("pipelines/10/jobs", 200, running);
            script.reply("pipelines/10/bridges", 200, "[]");
        }
        always(&script, TICK, 200, "[]");
        always(&script, LOOKUP, 200, "[]");
        let plan = Plan {
            timeout: None,
            grace: Duration::from_secs(120),
            ..plan()
        };
        let started = tokio::time::Instant::now();
        let mut poller = poller(&script);
        let ended = wait(&mut poller, &plan).await;
        assert!(matches!(ended, Ended::NoPipeline), "{ended:?}");
        assert_eq!(ended.code(), crate::exit::UNKNOWN);
        assert!(
            started.elapsed() > 2 * plan.grace,
            "it ran for longer than the grace"
        );
        assert!(
            requests_to(&script, LOOKUP) >= 2,
            "a fresh grace, not one look"
        );
    }

    /// A child that cannot be read for now is waited for: no verdict from the
    /// rest, and the verdict of the whole once it answers.
    #[tokio::test]
    async fn a_child_that_cannot_be_read_yet_is_waited_for() {
        let script = Arc::new(ScriptTransport::new());
        with_child_elsewhere(&script, "success");
        script.reply("projects/2/pipelines/12/jobs", 503, "");
        always(
            &script,
            "projects/2/pipelines/12/jobs",
            200,
            r#"[{"id":2,"name":"test","status":"failed"}]"#,
        );
        let mut poller = poller_full(
            &script,
            "rate_limit_backoff = { max_secs = 1 }",
            "poll = { live_secs = 1, idle_secs = 1 }",
        );
        let ended = wait(&mut poller, &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.failures, ["test"]);
        assert_eq!(ended.code(), crate::exit::FAILED);
        assert_eq!(requests_to(&script, TICK), 2);
    }

    /// ⛔ Another pipeline whose jobs keep failing to load puts an error on
    /// the watch's view on every tick. It must not stop the lookup: the
    /// skipped answer and the grace are both still reached (Seer, #58).
    ///
    /// ⚠️ On the real clock with one-second intervals, as `a_503_is_retried`
    /// is: a failed jobs request feeds the wall-clock backoff.
    #[tokio::test]
    async fn an_unrelated_error_does_not_stop_the_lookup() {
        for (lookup, expected) in [
            (list(&[pipeline(10, A, "skipped")]), "Skipped"),
            ("[]".to_string(), "NoPipeline"),
        ] {
            let script = Arc::new(ScriptTransport::new());
            always(&script, LOOKUP, 200, &lookup);
            always(&script, TICK, 200, &list(&[pipeline(20, B, "running")]));
            always(&script, "pipelines/20/jobs", 500, "");
            always(&script, "pipelines/20/bridges", 200, "[]");
            let mut poller = poller_full(
                &script,
                "rate_limit_backoff = { max_secs = 1 }",
                "poll = { live_secs = 1, idle_secs = 1 }",
            );
            let plan = Plan {
                timeout: Some(Duration::from_secs(15)),
                grace: Duration::from_secs(2),
                ..plan()
            };
            let ended = wait(&mut poller, &plan).await;
            assert!(
                format!("{ended:?}").starts_with(expected),
                "{expected}: {ended:?}"
            );
            assert!(
                requests_to(&script, "pipelines/20/jobs") > 0,
                "the error was there"
            );
        }
    }

    /// ⛔ A tick on which the watch sat out its backoff sent no list request,
    /// so it has no list error either; it must not be followed by a lookup,
    /// which would be the very request the backoff holds back.
    #[tokio::test]
    async fn a_tick_sitting_out_a_backoff_is_not_followed_by_a_lookup() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 503, "");
        let mut poller = poller(&script);

        let first = poller.tick().await;
        let sat_out = poller.tick().await;
        assert!(first.polled.contains("main-push"));
        assert!(!sat_out.polled.contains("main-push"), "backing off");
        assert!(!sat_out.list_errors.contains_key("main-push"));
        assert!(!super::may_look_up(&sat_out, "main-push"));
        assert_eq!(
            requests_to(&script, TICK),
            1,
            "the second tick sent nothing"
        );
    }

    /// A list error on the waited watch: polled, but no lookup. What follows
    /// is unchanged: a refusal ends the wait (`a_401_or_404_..`), anything
    /// else waits out the backoff (`a_503_is_retried`).
    #[tokio::test]
    async fn a_list_error_is_not_followed_by_a_lookup() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 503, "");
        let mut poller = poller(&script);

        let tick = poller.tick().await;
        assert!(tick.polled.contains("main-push"));
        assert!(tick.list_errors.contains_key("main-push"));
        assert!(!super::may_look_up(&tick, "main-push"));
    }

    #[test]
    fn a_grace_reads_as_it_was_written() {
        assert_eq!(human(Duration::from_secs(600)), "10m");
        assert_eq!(human(Duration::from_secs(5400)), "1h30m");
        assert_eq!(human(Duration::from_secs(90)), "1m30s");
        assert_eq!(human(Duration::from_secs(5)), "5s");
    }

    #[test]
    fn durations_parse_as_a_person_writes_them() {
        for (raw, secs) in [
            ("90", 90),
            ("90s", 90),
            ("10m", 600),
            ("1h30m", 5400),
            ("2h", 7200),
            ("1h0m5s", 3605),
        ] {
            assert_eq!(parse_duration(raw), Ok(Duration::from_secs(secs)), "{raw}");
        }
        for raw in [
            "",
            "0",
            "0s",
            "m",
            "10x",
            "5s5s",
            "10m1h",
            "1.5h",
            "-1",
            "1h 30m",
            "99999999999999999999h",
        ] {
            assert!(parse_duration(raw).is_err(), "{raw:?} should be refused");
        }
    }

    /// ⛔ A year at most: a deadline past that edge overflowed an `Instant`
    /// and panicked (Seer, #58).
    #[test]
    fn a_duration_is_at_most_a_year() {
        assert_eq!(
            parse_duration("8760h"),
            Ok(Duration::from_secs(365 * 86_400))
        );
        for raw in ["8784h", "31622400", "18446744073709551615"] {
            let error = parse_duration(raw).expect_err(raw);
            assert!(error.contains("365-day limit"), "{raw}: {error}");
        }
    }

    #[test]
    fn a_sha_is_seven_to_sixty_four_hex_digits() {
        assert_eq!(normalise_sha(" 4CFACED\n").unwrap(), "4cfaced");
        let longest = "a".repeat(64);
        assert_eq!(normalise_sha(&longest).unwrap(), longest);
        for raw in ["4cface", "main", "4cfaced9z", "", &"a".repeat(65)] {
            assert!(normalise_sha(raw).is_err(), "{raw:?}");
        }
    }

    // -----------------------------------------------------------------------
    // How a wait starts and how each ending is reported
    // -----------------------------------------------------------------------

    /// A Ctrl-C already pending when the wait starts ends it before anything
    /// is sent.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_before_the_first_tick_sends_nothing() {
        let script = Arc::new(ScriptTransport::new());
        let mut poller = poller(&script);
        let ended = start(&mut poller, &plan(), interrupt(true)).await;
        assert!(matches!(ended, Ended::Interrupted(None)), "{ended:?}");
        assert!(verdict_of(&ended).is_none());
        assert_eq!(ended.code(), crate::exit::UNKNOWN);
        assert!(script.requests().is_empty());
    }

    fn row(state: &str) -> bridgewatch_core::verdict::PipelineView {
        serde_json::from_value(serde_json::json!({
            "id": 10, "iid": null, "sha": A, "sha7": "aaaaaaa", "ref": "main",
            "source": "push", "status": "success", "web_url": null, "state": state,
            "deploy": "none", "deploy_marker": null, "deploy_failures": [], "failures": [],
            "warnings": [], "gates": [], "post_deploy_failures": [], "sibling_failures": [],
            "bridges": [], "parent_jobs": [], "updated_at": null, "created_at": null,
            "live": false
        }))
        .expect("a hand-written row deserialises")
    }

    /// Each ending prints what it says it does: a verdict on stdout, every
    /// other answer on stderr (and as JSON on stdout with `--json`), and an
    /// interrupt nothing at all.
    #[test]
    fn every_ending_is_reported_with_its_exit_code() {
        let p = plan();
        let verdict = Ended::Verdict(Box::new(row("deployed")));
        let (out, err, _) = finish(&p, &verdict, false);
        assert!(out.unwrap().starts_with("main-push aaaaaaa #10: deployed"));
        assert_eq!(err, None);
        let (out, _, _) = finish(&p, &verdict, true);
        assert!(out.unwrap().contains("\"state\":\"deployed\""));

        assert_eq!(
            finish(&p, &Ended::Interrupted(Some(row("running"))), false),
            (None, None, crate::exit::PENDING)
        );
        assert_eq!(
            finish(&p, &Ended::Interrupted(None), true).2,
            crate::exit::UNKNOWN
        );

        let said = |ended: Ended| finish(&p, &ended, false).1.unwrap();
        assert_eq!(said(Ended::Skipped), "pipeline for aaaaaaa was skipped");
        assert_eq!(said(Ended::NoPipeline), "no pipeline for aaaaaaa after 10m");
        assert_eq!(
            said(Ended::Refused("account gitlab: no".into())),
            "account gitlab: no"
        );
        assert!(said(Ended::TimedOut(None)).ends_with("(last seen: no pipeline)"));
        let (out, err, code) = finish(&p, &Ended::TimedOut(Some(row("running"))), true);
        assert!(err.unwrap().ends_with("(last seen: running)"));
        assert!(out.unwrap().contains("\"timed_out\":true"));
        assert_eq!(code, crate::exit::TIMEOUT);
    }

    /// A sign-in to redo and a token that does not resolve are refusals with
    /// no status to add; a server error is not a refusal at all.
    #[test]
    fn a_credential_refusal_carries_no_status_and_a_server_error_is_none() {
        let p = plan();
        let token = bridgewatch_core::client::ClientError::Token {
            account: "gitlab".into(),
            message: "no entry".into(),
        };
        assert!(
            refusal(&p, &token, Some("no entry"))
                .unwrap()
                .ends_with(": no entry")
        );
        let again = bridgewatch_core::client::ClientError::SignInAgain {
            account: "gitlab".into(),
            provider: bridgewatch_core::config::Provider::Gitlab,
            never_signed_in: true,
        };
        assert!(refusal(&p, &again, None).is_some());
        let server = bridgewatch_core::client::ClientError::Server { status: 502 };
        assert_eq!(refusal(&p, &server, None), None);
    }

    /// A direct lookup refused for good ends the wait; one that fails for
    /// now is said while waiting, and the wait goes on.
    #[tokio::test(start_paused = true)]
    async fn a_refused_lookup_ends_the_wait_and_a_failing_one_does_not() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, "[]");
        script.reply(LOOKUP, 401, "{}");
        let mut refused = poller(&script);
        let ended = wait(&mut refused, &plan()).await;
        assert!(
            matches!(&ended, Ended::Refused(why) if why.contains("(HTTP 401)")),
            "{ended:?}"
        );

        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, "[]");
        always(&script, LOOKUP, 503, "{}");
        let mut waiting = poller(&script);
        let short = Plan {
            timeout: Some(Duration::from_secs(600)),
            ..plan()
        };
        let ended = wait(&mut waiting, &short).await;
        assert!(matches!(ended, Ended::TimedOut(None)), "{ended:?}");
        assert!(
            requests_to(&script, LOOKUP) > 1,
            "the lookup was asked again"
        );
    }

    /// A watch whose only match was skipped shows it; for a wait that is a
    /// skipped answer.
    #[tokio::test(start_paused = true)]
    async fn the_watchs_own_skipped_row_is_a_skipped_answer() {
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, &list(&[pipeline(10, A, "skipped")]));
        empty_detail(&script, 10);
        let mut poller = poller(&script);
        let ended = wait(&mut poller, &plan()).await;
        assert!(matches!(ended, Ended::Skipped), "{ended:?}");
    }

    /// With one watch configured, it is the one waited on.
    #[test]
    fn the_only_watch_is_picked_without_being_named() {
        let raw = "[accounts.gl]\ntoken = { env = \"T\" }\n[[watches]]\nid = \"only\"\naccount = \"gl\"\nproject = 1\n";
        let config = parse_str(raw, Path::new("one.toml"))
            .expect("config")
            .config;
        assert_eq!(pick_watch(&config, None).ok().as_deref(), Some("only"));
    }

    /// The one interrupt type the `start` tests share, already fired or
    /// never, so one copy of the generic `start` takes both of its paths.
    async fn interrupt(now: bool) {
        if !now {
            std::future::pending::<()>().await;
        }
    }

    /// A wait that sees its commit running says so, remembers it, and ends
    /// when it settles.
    #[tokio::test(start_paused = true)]
    async fn a_running_commit_is_waited_on_until_it_settles() {
        let script = Arc::new(ScriptTransport::new());
        script.reply(TICK, 200, &list(&[pipeline(10, A, "running")]));
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let mut waiting = poller(&script);
        // Through `wait`, the copy of the loop every other test drives.
        let ended = wait(&mut waiting, &plan()).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.status, "success");
        // And `start` with the interrupt that never fires gets to the loop.
        let script = Arc::new(ScriptTransport::new());
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let mut started = poller(&script);
        let ended = start(&mut started, &plan(), interrupt(false)).await;
        assert!(verdict_of(&ended).is_some(), "{ended:?}");
    }

    /// A wait with no timeout never times out, and its `expired` arm is still
    /// polled. #148: no other test here waits with no timeout, so the arm ran
    /// only when a subprocess test's unbiased `select!` happened to poll it.
    /// Here the first tick finds the pipeline running, so the wait reaches the
    /// sleep between ticks, where no branch is ready on the first poll and
    /// every one is polled, `expired` included.
    #[tokio::test(start_paused = true)]
    async fn a_wait_with_no_timeout_polls_until_the_answer() {
        let script = Arc::new(ScriptTransport::new());
        script.reply(TICK, 200, &list(&[pipeline(10, A, "running")]));
        always(&script, TICK, 200, &list(&[pipeline(10, A, "success")]));
        empty_detail(&script, 10);
        let mut poller = poller(&script);
        let no_timeout = Plan {
            timeout: None,
            ..plan()
        };
        let ended = wait(&mut poller, &no_timeout).await;
        let row = verdict_of(&ended).expect("the wait ends in a verdict");
        assert_eq!(row.status, "success");
    }
}
