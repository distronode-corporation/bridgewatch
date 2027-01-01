// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Distronode Corporation

//! The poller's edges: a verdict script that does not build, a watch on an
//! account with no client, files that cannot be written, `look_up_commit`'s
//! refusals, a `mine` watch whose owner cannot be read, a child whose bridges
//! fail, and `run` stopping when asked. Every answer is scripted or recorded;
//! nothing leaves the process.

mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bridgewatch_core::client::http::HttpResponse;
use bridgewatch_core::client::{CiClient, ClientError, RequestRing, ScriptTransport};
use bridgewatch_core::config::Config;
use bridgewatch_core::poll::{CommitLookup, Poller};
use bridgewatch_core::token::Secret;

/// A path in the temp dir, unique to one call, removed when dropped.
struct TempPath(PathBuf);

impl TempPath {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("{name}-{}-{n}", std::process::id())))
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn config(raw: &str) -> Config {
    bridgewatch_core::config::parse_str(raw, std::path::Path::new("test.toml"))
        .expect("the configuration loads")
        .config
}

const ONE: &str = r#"
[accounts.lab]
token = { env = "TOK" }

[[watches]]
id = "web"
account = "lab"
project = 1
ref = "main"
"#;

fn clients(
    config: &Config,
    t: &Arc<ScriptTransport>,
    ring: &RequestRing,
) -> BTreeMap<String, Arc<dyn CiClient>> {
    config
        .accounts
        .iter()
        .map(|(name, account)| {
            let client = bridgewatch_core::client::client_for(
                account,
                &Secret::new("glpat-FIXTURE"),
                t.clone(),
                ring.clone(),
            )
            .expect("a client");
            (name.clone(), client)
        })
        .collect()
}

fn scripted(raw: &str, t: &Arc<ScriptTransport>) -> Poller {
    let config = config(raw);
    let ring = RequestRing::new(50);
    Poller::with_clients(&config, clients(&config, t, &ring), ring).expect("poller builds")
}

fn row(id: u64, status: &str) -> String {
    format!(
        r#"{{"id":{id},"iid":{id},"project_id":1,"sha":"{SHA}","ref":"main","status":"{status}",
            "source":"push","web_url":"https://gitlab.example/g/p/-/pipelines/{id}",
            "created_at":"2026-11-01T10:00:00Z","updated_at":"2026-11-01T10:05:00Z"}}"#
    )
}

fn bridge(name: &str, child: u64) -> String {
    format!(
        r#"{{"id":{job},"name":"{name}","stage":"trigger","status":"success","allow_failure":false,
            "downstream_pipeline":{{"id":{child},"project_id":1,"sha":"{SHA}","ref":"main",
            "status":"success","web_url":"https://gitlab.example/g/p/-/pipelines/{child}"}}}}"#,
        job = child + 1000,
    )
}

#[test]
fn a_verdict_script_that_does_not_compile_or_cannot_be_read_is_a_config_error() {
    let mut config = config(ONE);
    config.verdict.script_source = Some("let x = ;".into());
    let error = Poller::with_clients(&config, BTreeMap::new(), RequestRing::new(1))
        .err()
        .expect("a script that does not compile is refused");
    assert!(
        error
            .to_string()
            .contains("verdict script does not compile"),
        "{error}"
    );

    config.verdict.script_source = None;
    config.verdict.script = Some("/nonexistent/bridgewatch/verdict.rhai".into());
    let error = Poller::with_clients(&config, BTreeMap::new(), RequestRing::new(1))
        .err()
        .expect("a script that cannot be read is refused");
    assert!(
        error
            .to_string()
            .contains("cannot read verdict script /nonexistent/bridgewatch/verdict.rhai"),
        "{error}"
    );
}

#[tokio::test]
async fn a_watch_whose_account_has_no_client_is_an_error_on_that_watch() {
    let config = config(ONE);
    let mut poller =
        Poller::with_clients(&config, BTreeMap::new(), RequestRing::new(1)).expect("builds");
    let mut seen = poller.subscribe();
    let tick = poller.tick().await;
    assert_eq!(
        tick.snapshot.watches[0].error.as_deref(),
        Some("unknown account \"lab\"")
    );
    assert_eq!(watch_said(&tick, "web"), (Some("unknown"), true));
    assert_eq!(
        tick.snapshot.errors,
        ["web: unknown account \"lab\""],
        "listed as any other watch's error, which is what a name is put to"
    );
    assert!(seen.has_changed().expect("the sender lives"));
    assert_eq!(seen.borrow_and_update().watches.len(), 1);

    let error = poller.look_up_commit("web", SHA).await.unwrap_err();
    assert!(
        matches!(&error, ClientError::Unsupported { message } if message == "unknown account \"lab\""),
        "{error:?}"
    );
    let error = poller.look_up_commit("nope", SHA).await.unwrap_err();
    assert!(
        matches!(&error, ClientError::Unsupported { message } if message == "no watch \"nope\""),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_ledger_or_history_that_cannot_be_saved_is_a_warning_and_the_tick_goes_on() {
    // A regular file where the directory should be: neither save can succeed.
    let blocker = TempPath::new("bw-poll-edges-blocker");
    std::fs::write(&blocker.0, "not a directory").expect("blocker");
    let dir = support::fixtures_dir().join("4cfaced9-deployed");
    let (poller, _) = support::fixture_poller(&support::config_with(&[]), &dir);
    let mut poller = poller
        .with_ledger(blocker.0.join("ledger.json"))
        .with_eta_history(blocker.0.join("eta.json"));
    let tick = poller.tick().await;
    assert!(tick.snapshot.watches.iter().all(|w| w.error.is_none()));
    // Both were learned and kept in memory; neither reached the disk.
    assert!(poller.ledger().is_baselined("main-push"));
    assert_eq!(
        poller
            .eta_history()
            .samples("gitlab|https://gitlab.com|12345678|main-push"),
        [799]
    );
    assert!(std::fs::read_to_string(&blocker.0).unwrap() == "not a directory");
}

#[tokio::test]
async fn run_stops_when_on_tick_says_so_and_sleeps_between_ticks_otherwise() {
    let t = Arc::new(ScriptTransport::new());
    t.reply("/projects/1/pipelines?", 200, "[]");
    t.reply("/projects/1/pipelines?", 200, "[]");
    let mut poller = scripted(ONE, &t);
    let mut ticks = 0;
    tokio::time::pause();
    poller
        .run(|_| {
            ticks += 1;
            ticks < 2
        })
        .await;
    assert_eq!(ticks, 2);
    assert_eq!(t.remaining(), 0);
}

#[tokio::test]
async fn a_lookup_of_a_commit_with_a_child_that_cannot_be_read_is_that_error() {
    let raw = format!("{ONE}dive = {{ bridges = \"*\" }}\n");
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply(
        "/pipelines/7/bridges",
        200,
        &format!("[{}]", bridge("trigger:child", 8)),
    );
    t.reply("/pipelines/8/jobs", 500, "{}");
    let poller = scripted(&raw, &t);
    let error = poller.look_up_commit("web", SHA).await.unwrap_err();
    assert!(
        matches!(error, ClientError::Server { status: 500, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_found_commit_carries_no_title_unless_titles_are_on() {
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    let poller = scripted(ONE, &t);
    let CommitLookup::Found(view) = poller.look_up_commit("web", SHA).await.expect("found") else {
        panic!("the commit's pipeline is found");
    };
    assert_eq!(view.title, None);
}

const MINE: &str = r#"
[accounts.lab]
token = { env = "TOK" }

[[watches]]
id = "web"
account = "lab"
project = 1
ref = "main"
mine = true
"#;

#[tokio::test]
async fn a_mine_lookup_asks_who_the_token_is_and_a_refused_owner_is_the_error() {
    let t = Arc::new(ScriptTransport::new());
    t.reply("/user", 200, r#"{"id":1,"username":"ada"}"#);
    t.reply("/projects/1/pipelines?", 200, "[]");
    let poller = scripted(MINE, &t);
    assert!(matches!(
        poller.look_up_commit("web", SHA).await,
        Ok(CommitLookup::NotFound)
    ));
    let list = t
        .requests()
        .into_iter()
        .find(|r| r.url.contains("/pipelines?"))
        .expect("the list was asked for");
    assert!(list.url.contains("username=ada"), "{}", list.url);

    let t = Arc::new(ScriptTransport::new());
    t.reply("/user", 500, "{}");
    let error = scripted(MINE, &t)
        .look_up_commit("web", SHA)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ClientError::Server { status: 500, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_child_whose_bridges_fail_is_an_error_and_is_not_walked_deeper() {
    let raw = format!("{ONE}dive = {{ bridges = \"*\", depth = 3 }}\n");
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "running")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    // Two bridges to one child: it is reached, and asked about, once.
    t.reply(
        "/pipelines/7/bridges",
        200,
        &format!("[{},{}]", bridge("a", 8), bridge("b", 8)),
    );
    t.reply("/pipelines/8/jobs", 200, "[]");
    t.reply("/pipelines/8/bridges", 500, "{}");
    let mut poller = scripted(&raw, &t);
    let tick = poller.tick().await;
    let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
    assert!(error.contains("500"), "{error}");
    assert_eq!(
        t.requests()
            .iter()
            .filter(|r| r.url.contains("/pipelines/8/jobs"))
            .count(),
        1
    );
}

/// A watch with a deploy marker, asked every second whatever failed before.
const DEPLOYS: &str = r#"
[accounts.lab]
token = { env = "TOK" }
rate_limit_backoff = { max_secs = 1 }

[[watches]]
id = "web"
account = "lab"
project = 1
ref = "main"
deploy_markers = ["deploy"]
poll = { live_secs = 1, idle_secs = 1 }
"#;

/// The same list row, changed since [`row`]: its pipeline is read again.
fn moved(id: u64, status: &str) -> String {
    row(id, status).replace("10:05:00Z", "10:06:00Z")
}

/// One poll of a pipeline: its list row, its jobs and its bridges.
fn poll_of(t: &ScriptTransport, row: &str, jobs: &str, bridges: &str) {
    t.reply("/projects/1/pipelines?", 200, &format!("[{row}]"));
    t.reply("/pipelines/7/jobs", 200, &format!("[{jobs}]"));
    t.reply("/pipelines/7/bridges", 200, &format!("[{bridges}]"));
}

/// The state of the one row, whether the JSON says it is incomplete, and what
/// was announced.
fn said(tick: &bridgewatch_core::poll::Tick) -> (&'static str, bool, Vec<&'static str>) {
    let row = &tick.snapshot.watches[0].rows[0];
    let json = serde_json::to_value(row).expect("a row encodes");
    (
        row.state.as_str(),
        json["incomplete"] == true,
        tick.notifications.iter().map(|n| n.kind.as_str()).collect(),
    )
}

/// ⛔ Everything that was read is green and the deploy marker succeeded, but a
/// child's list has more pages than are read, its jobs or the bridges it has
/// itself, or more entries than a list may have. The missing part may hold the job that failed: no green verdict, an
/// error, and no word of a deploy until a later tick reads all of it.
#[tokio::test]
async fn a_child_list_too_long_to_read_is_unknown_and_announces_nothing() {
    for (depth, list, over) in [
        (1, "/pipelines/8/jobs", "more than 100 pages"),
        (2, "/pipelines/8/bridges", "more than 100 pages"),
        (1, "/pipelines/8/jobs", "more than 10000 entries"),
    ] {
        let raw = format!("{DEPLOYS}dive = {{ bridges = \"*\", depth = {depth} }}\n");
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(&raw, &t);
        poll_of(
            &t,
            &row(7, "running"),
            &child_job(70, "deploy", "running"),
            "",
        );
        assert_eq!(said(&poller.tick().await), ("running", false, vec![]));

        let passed = child_job(70, "deploy", "success");
        let child = bridge("trigger:child", 8);
        poll_of(&t, &moved(7, "success"), &passed, &child);
        if depth == 2 {
            t.reply("/pipelines/8/jobs", 200, "[]");
        }
        if over.ends_with("entries") {
            let green = child_job(80, "test", "success");
            t.reply(list, 200, &format!("[{}]", vec![green; 10_001].join(",")));
        } else {
            for next in 2..=101 {
                t.reply_with(
                    list,
                    HttpResponse {
                        next_page: Some(next.to_string()),
                        ..HttpResponse::plain(200, "[]")
                    },
                );
            }
        }
        let tick = poller.tick().await;
        assert_eq!(said(&tick), ("unknown", true, vec![]), "{list}");
        assert_eq!(tick.snapshot.icon_state.as_str(), "unknown");
        let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
        assert!(error.contains(over), "{error}");

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        poll_of(&t, &moved(7, "success"), &passed, &child);
        t.reply(list, 200, "[]");
        let tick = poller.tick().await;
        assert_eq!(said(&tick), ("deployed", false, vec!["deployed"]), "{list}");
        assert_eq!(tick.snapshot.watches[0].error, None);
        assert_eq!(t.remaining(), 0);
    }
}

/// Two projects with one watch each, asked every second whatever failed before.
const TWO: &str = r#"
[accounts.lab]
token = { env = "TOK" }
rate_limit_backoff = { max_secs = 1 }

[[watches]]
id = "web"
account = "lab"
project = 1
ref = "main"
deploy_markers = ["deploy"]
poll = { live_secs = 1, idle_secs = 1 }

[[watches]]
id = "api"
account = "lab"
project = 2
ref = "main"
deploy_markers = ["deploy"]
poll = { live_secs = 1, idle_secs = 1 }
"#;

/// The icon state of one watch, and whether it has an error.
fn watch_said(tick: &bridgewatch_core::poll::Tick, id: &str) -> (Option<&'static str>, bool) {
    let watch = tick.snapshot.watches.iter().find(|w| w.id == id);
    let watch = watch.expect("every watch is in every snapshot");
    (watch.icon_state.map(|s| s.as_str()), watch.error.is_some())
}

/// The list of `project`: one pipeline `id`, which passed.
fn listed(t: &ScriptTransport, project: u64, id: u64) {
    let row = row(id, "success");
    t.reply(
        &format!("/projects/{project}/pipelines?"),
        200,
        &format!("[{row}]"),
    );
}

/// [`listed`], and what is read of that pipeline: it deployed.
fn deployed(t: &ScriptTransport, project: u64, id: u64) {
    listed(t, project, id);
    t.reply(
        &format!("/pipelines/{id}/jobs"),
        200,
        &format!("[{}]", child_job(id * 10, "deploy", "success")),
    );
    t.reply(&format!("/pipelines/{id}/bridges"), 200, "[]");
}

/// ⛔ The list of a watch cannot be read, because it is over a limit or because
/// the request failed. A newer pipeline may be on it, and it may have failed:
/// the watch is `unknown`, whether it was green before or was never read, and
/// so is the icon, however green the other watch is. No word of a recovery when
/// it is read again.
#[tokio::test]
async fn a_watch_whose_list_cannot_be_read_is_unknown_and_no_green_one_hides_it() {
    let too_long = format!("[{}]", vec![row(1, "success"); 10_001].join(","));
    for (status, body) in [(200, too_long.as_str()), (503, "{}"), (429, "{}")] {
        for seen_before in [true, false] {
            let t = Arc::new(ScriptTransport::new());
            let mut poller = scripted(TWO, &t);
            deployed(&t, 2, 9);
            if seen_before {
                deployed(&t, 1, 7);
                let tick = poller.tick().await;
                assert_eq!(tick.snapshot.icon_state.as_str(), "deployed");
                listed(&t, 2, 9);
            }

            t.reply("/projects/1/pipelines?", status, body);
            let tick = poller.tick().await;
            let case = format!("{status}, seen before: {seen_before}");
            assert_eq!(watch_said(&tick, "web"), (Some("unknown"), true), "{case}");
            assert_eq!(
                watch_said(&tick, "api"),
                (Some("deployed"), false),
                "{case}"
            );
            assert_eq!(tick.snapshot.icon_state.as_str(), "unknown", "{case}");
            assert!(tick.notifications.is_empty(), "{:?}", tick.notifications);
            let web = &tick.snapshot.watches[0];
            assert_eq!(web.rows.len(), usize::from(seen_before), "{case}");
            for row in &web.rows {
                assert_eq!((row.state.as_str(), row.incomplete), ("unknown", true));
            }

            // Still waiting to ask again: the same answer, not the old green.
            listed(&t, 2, 9);
            let tick = poller.tick().await;
            assert_eq!(watch_said(&tick, "web"), (Some("unknown"), true), "{case}");
            assert_eq!(tick.snapshot.icon_state.as_str(), "unknown", "{case}");

            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            listed(&t, 2, 9);
            if seen_before {
                listed(&t, 1, 7);
            } else {
                deployed(&t, 1, 7);
            }
            let tick = poller.tick().await;
            assert_eq!(
                watch_said(&tick, "web"),
                (Some("deployed"), false),
                "{case}"
            );
            assert_eq!(tick.snapshot.icon_state.as_str(), "deployed", "{case}");
            assert!(tick.notifications.is_empty(), "{:?}", tick.notifications);
        }
    }
}

/// The same for watches that never set the icon, when they are all that was
/// asked for (`check --watch`).
#[tokio::test]
async fn a_selection_with_a_watch_that_was_never_read_is_unknown() {
    let raw = TWO.replace("ref = \"main\"", "ref = \"main\"\nrole = \"secondary\"");
    let t = Arc::new(ScriptTransport::new());
    deployed(&t, 2, 9);
    t.reply("/projects/1/pipelines?", 503, "{}");
    let tick = scripted(&raw, &t).tick().await;
    assert_eq!(watch_said(&tick, "web"), (None, true));
    let selected = bridgewatch_core::verdict::Snapshot::icon_from_selection(&tick.snapshot.watches);
    assert_eq!(selected.as_str(), "unknown");
}

/// A failure that was seen is one whatever the list that was not read holds,
/// and so is a pipeline that was running: neither leaves the screen over a
/// dropped connection. Everything else says that nothing failed.
#[tokio::test]
async fn what_a_watch_saw_fail_or_run_stands_when_its_list_cannot_be_read() {
    for (job, status, before, after) in [
        ("failed", "failed", "failed", "failed"),
        ("running", "running", "running", "running"),
        ("manual", "manual", "parked_gate", "unknown"),
        ("canceled", "canceled", "canceled", "unknown"),
        ("success", "success", "succeeded_no_deploy", "unknown"),
    ] {
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(ONE, &t);
        poll_of(&t, &row(7, status), &child_job(70, "build", job), "");
        assert_eq!(said(&poller.tick().await), (before, false, vec![]), "{job}");

        t.reply("/projects/1/pipelines?", 502, "{}");
        let tick = poller.tick().await;
        assert_eq!(said(&tick), (after, true, vec![]), "{job}");
        assert_eq!(watch_said(&tick, "web"), (Some(after), true), "{job}");
    }
}

/// ⛔ A pipeline that was green is read again because it moved, and that fails:
/// what is cached is about the pipeline as it was, so it is not green any more.
#[tokio::test]
async fn a_refresh_that_fails_does_not_leave_an_earlier_green_standing() {
    let t = Arc::new(ScriptTransport::new());
    let mut poller = scripted(ONE, &t);
    let build = child_job(70, "build", "success");
    poll_of(&t, &row(7, "success"), &build, "");
    assert_eq!(
        said(&poller.tick().await),
        ("succeeded_no_deploy", false, vec![])
    );

    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", moved(7, "failed")),
    );
    t.reply("/pipelines/7/jobs", 500, "{}");
    t.reply("/pipelines/7/bridges", 200, "[]");
    let tick = poller.tick().await;
    assert_eq!(said(&tick), ("unknown", true, vec![]));
    let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
    assert!(error.contains("500"), "{error}");
}

/// ⛔ The list says that a pipeline has ended, and its jobs cannot be read again:
/// the one that ran on the last good read does not run any more, and a row that
/// says so never ends. A failure that was seen stands, and so does a running job
/// while the list says that the pipeline still runs.
#[tokio::test]
async fn a_pipeline_that_has_ended_is_not_running_because_its_jobs_cannot_be_read() {
    let running = child_job(70, "build", "running");
    let red = format!("{running},{}", child_job(71, "lint", "failed"));
    for (jobs, listed, state, live) in [
        (&running, "success", "unknown", false),
        (&red, "failed", "failed", false),
        (&running, "running", "running", true),
    ] {
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(ONE, &t);
        poll_of(&t, &row(7, "running"), jobs, "");
        assert!(poller.tick().await.snapshot.watches[0].rows[0].live);

        let list = format!("[{}]", moved(7, listed));
        t.reply("/projects/1/pipelines?", 200, &list);
        t.reply("/pipelines/7/jobs", 403, "{}");
        t.reply("/pipelines/7/bridges", 200, "[]");
        let tick = poller.tick().await;
        let row = &tick.snapshot.watches[0].rows[0];
        let said = (row.state.as_str(), row.live, row.status.as_str());
        assert_eq!(said, (state, live, listed));
        assert!(row.incomplete);
    }
}

/// ⛔ The deploy is out, and a child that still runs cannot be read, at no time. It may
/// hold another deploy, so the row runs for as long as GitLab says that the child does,
/// and no longer: then it is not known, for as long as the child cannot be read. The
/// deploy is announced when it can, and not before.
#[tokio::test]
async fn a_child_that_is_never_answered_for_ends_in_unknown_and_not_in_running() {
    let mut both = Vec::new();
    for trigger in ["success", "canceled"] {
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(DEPLOYS, &t);
        t.reply("/projects/1/pipelines?", 200, "[]");
        poller.tick().await;
        both.push((trigger, t, poller));
    }
    let deploy = child_job(70, "deploy", "success");
    for (child, answer, state, live, announced) in [
        ("running", 404, "running", true, vec![]),
        ("running", 404, "running", true, vec![]),
        ("success", 404, "unknown", false, vec![]),
        ("success", 404, "unknown", false, vec![]),
        ("success", 200, "deployed", false, vec!["deployed"]),
    ] {
        for (trigger, t, poller) in &mut both {
            let case = format!("trigger {trigger}, child {child}: {answer}");
            let ci = undepending("trigger:child", 8, child);
            let ci = ci.replacen("success", trigger, 1);
            poll_of(t, &row(7, trigger), &deploy, &ci);
            t.reply("/pipelines/8/jobs", answer, "[]");
            let tick = poller.tick().await;
            let want = (state, answer != 200, announced.clone());
            assert_eq!(said(&tick), want, "{case}");
            assert_eq!(tick.snapshot.watches[0].rows[0].live, live, "{case}");
            assert_eq!(t.remaining(), 0, "{case}");
        }
        // A request that was refused is asked again after a moment.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
}

/// A failure that was read is one whatever the missing list holds, and so is a
/// job that is still running: one child that cannot be read hides neither.
#[tokio::test]
async fn what_was_read_of_a_pipeline_with_an_unreadable_child_still_counts() {
    for (job, state, announced) in [
        ("failed", "failed", vec!["blocking_failure"]),
        ("running", "running", vec![]),
        ("manual", "unknown", vec![]),
        ("canceled", "unknown", vec![]),
    ] {
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(ONE, &t);
        poll_of(&t, &row(7, "running"), "", "");
        poller.tick().await;

        let bridges = bridge("trigger:child", 8);
        poll_of(
            &t,
            &moved(7, "success"),
            &child_job(70, "build", job),
            &bridges,
        );
        t.reply("/pipelines/8/jobs", 404, "{}");
        let tick = poller.tick().await;
        assert_eq!(said(&tick), (state, true, announced), "{job}");
        assert!(tick.snapshot.watches[0].error.is_some());
    }
}

/// ⛔ A pipeline that says that it failed, with no job on its lists that did, is a
/// failure and announced as one, also when it is a child that was not read. When
/// its own lists were not read again, what is cached does not show what failed.
#[tokio::test]
async fn a_pipeline_that_says_it_failed_is_failed_when_its_own_lists_were_read() {
    for (unread, state, incomplete, announced) in [
        ("", "failed", false, vec!["blocking_failure"]),
        (
            "/pipelines/8/jobs",
            "failed",
            true,
            vec!["blocking_failure"],
        ),
        ("/pipelines/7/jobs", "unknown", true, vec![]),
    ] {
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(ONE, &t);
        let build = child_job(70, "build", "success");
        poll_of(&t, &row(7, "running"), &build, "");
        poller.tick().await;

        let list = format!("[{}]", moved(7, "failed"));
        t.reply("/projects/1/pipelines?", 200, &list);
        let child = bridge("trigger:child", 8);
        for (path, body) in [
            ("/pipelines/7/jobs", &build),
            ("/pipelines/7/bridges", &child),
            ("/pipelines/8/jobs", &build),
        ] {
            let status = if path == unread { 404 } else { 200 };
            t.reply(path, status, &format!("[{body}]"));
        }
        let tick = poller.tick().await;
        assert_eq!(said(&tick), (state, incomplete, announced), "{unread}");
        let failures = &tick.snapshot.watches[0].rows[0].failures;
        assert_eq!(failures.is_empty(), state == "unknown", "{unread}");
        assert!(failures.iter().all(|f| f == "pipeline failed"), "{unread}");
    }
}

/// ⛔ A verdict script cannot see that a list is missing, so it is not asked
/// about such a pipeline: `unknown`, whatever it would have said.
#[tokio::test]
async fn a_verdict_script_does_not_judge_a_pipeline_that_was_not_read_whole() {
    let mut config = config(ONE);
    config.verdict.script_source = Some("\"deployed\"".into());
    let t = Arc::new(ScriptTransport::new());
    let ring = RequestRing::new(50);
    let mut poller =
        Poller::with_clients(&config, clients(&config, &t, &ring), ring).expect("builds");
    poll_of(&t, &row(7, "success"), "", "");
    assert_eq!(said(&poller.tick().await).0, "deployed");

    poll_of(&t, &moved(7, "success"), "", &bridge("trigger:child", 8));
    t.reply("/pipelines/8/jobs", 500, "{}");
    let tick = poller.tick().await;
    assert_eq!(said(&tick), ("unknown", true, vec![]));
    let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
    assert!(error.contains("500"), "{error}");

    // Nothing cached and nothing read: nothing to ask it about either.
    let t = Arc::new(ScriptTransport::new());
    let ring = RequestRing::new(50);
    let mut poller =
        Poller::with_clients(&config, clients(&config, &t, &ring), ring).expect("builds");
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 500, "{}");
    assert_eq!(said(&poller.tick().await).0, "unknown");
}

/// ⛔ The deploy succeeded beside a job in a status this build does not know,
/// which may be one that failed: `unknown`, and no word of the deploy. A verdict
/// script is asked, because it sees the word and its author may know it.
#[tokio::test]
async fn a_status_this_build_does_not_know_announces_no_deploy() {
    let deploy = child_job(70, "deploy", "success");
    let odd = format!("{deploy},{}", child_job(71, "scan", "brand_new"));

    let t = Arc::new(ScriptTransport::new());
    let mut poller = scripted(DEPLOYS, &t);
    poll_of(
        &t,
        &row(7, "running"),
        &child_job(70, "deploy", "running"),
        "",
    );
    assert_eq!(said(&poller.tick().await), ("running", false, vec![]));
    poll_of(&t, &moved(7, "success"), &odd, "");
    let tick = poller.tick().await;
    assert_eq!(said(&tick), ("unknown", true, vec![]));
    let why = tick.snapshot.watches[0].error.as_deref();
    let why = why.expect("the watch says why");
    assert!(why.starts_with("pipeline 7: a status bridgewatch does not know: scan (brand_new)."));

    let mut config = config(DEPLOYS);
    config.verdict.script_source = Some("\"canceled\"".into());
    let t = Arc::new(ScriptTransport::new());
    let ring = RequestRing::new(50);
    let mut poller =
        Poller::with_clients(&config, clients(&config, &t, &ring), ring).expect("builds");
    poll_of(&t, &row(7, "success"), &odd, "");
    assert_eq!(said(&poller.tick().await), ("canceled", false, vec![]));
}

#[test]
fn a_poller_built_from_ready_clients_has_nothing_to_retry() {
    let t = Arc::new(ScriptTransport::new());
    assert!(scripted(ONE, &t).retry_refused().is_empty());
}

#[tokio::test]
async fn a_commit_title_that_cannot_be_read_is_left_off_and_not_asked_again() {
    let t = Arc::new(ScriptTransport::new());
    for _ in 0..2 {
        t.reply(
            "/projects/1/pipelines?",
            200,
            &format!("[{}]", row(7, "success")),
        );
    }
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    // Not JSON: a decode error, which no retry can fix.
    t.reply("/repository/commits/", 200, "not json");
    let mut poller = scripted(ONE, &t).with_commit_titles(true);
    let tick = poller.tick().await;
    assert_eq!(tick.snapshot.watches[0].rows[0].title, None);
    assert_eq!(tick.snapshot.watches[0].error, None);
    let tick = poller.tick().await;
    assert_eq!(tick.snapshot.watches[0].rows[0].title, None);
    let asked = t
        .requests()
        .iter()
        .filter(|r| r.url.contains("/repository/commits/"))
        .count();
    assert_eq!(asked, 1, "an unreadable title is not asked for again");
}

#[tokio::test]
async fn a_settled_childs_bridges_are_kept_from_the_last_tick_and_not_asked_again() {
    let raw = format!("{ONE}dive = {{ bridges = \"*\", depth = 2 }}\n");
    let t = Arc::new(ScriptTransport::new());
    for _ in 0..2 {
        t.reply(
            "/projects/1/pipelines?",
            200,
            &format!("[{}]", row(7, "running")),
        );
        t.reply("/pipelines/7/jobs", 200, "[]");
        t.reply(
            "/pipelines/7/bridges",
            200,
            &format!("[{}]", bridge("trigger:child", 8)),
        );
    }
    t.reply("/pipelines/8/jobs", 200, "[]");
    t.reply("/pipelines/8/bridges", 200, "[]");
    let mut poller = scripted(&raw, &t);
    for _ in 0..2 {
        let tick = poller.tick().await;
        assert_eq!(tick.snapshot.watches[0].error, None);
    }
    assert_eq!(t.remaining(), 0);
    let child = |part: &str| {
        t.requests()
            .iter()
            .filter(|r| r.url.contains(&format!("/pipelines/8/{part}")))
            .count()
    };
    assert_eq!((child("jobs"), child("bridges")), (1, 1));
}

/// A trigger job that settled green when it created its child, and the child's
/// own status: what GitLab answers without `strategy: depend`.
fn undepending(name: &str, child: u64, child_status: &str) -> String {
    bridge(name, child).replace(
        "\"ref\":\"main\",\n            \"status\":\"success\"",
        &format!(r#""ref":"main","status":"{child_status}""#),
    )
}

fn child_job(id: u64, name: &str, status: &str) -> String {
    format!(r#"{{"id":{id},"name":"{name}","status":"{status}","allow_failure":false}}"#)
}

/// ⛔ The parent has settled and its list row never moves again, but the child
/// it triggered has not: it is polled until it does, and its failure is seen.
#[tokio::test]
async fn a_child_that_outlives_its_green_trigger_is_polled_until_it_settles() {
    for (dive, reads_jobs) in [("*", true), ("", false)] {
        let raw = format!("{ONE}dive = {{ bridges = \"{dive}\" }}\n");
        let t = Arc::new(ScriptTransport::new());
        for _ in 0..3 {
            t.reply(
                "/projects/1/pipelines?",
                200,
                &format!("[{}]", row(7, "success")),
            );
        }
        for status in ["running", "failed"] {
            t.reply("/pipelines/7/jobs", 200, "[]");
            t.reply(
                "/pipelines/7/bridges",
                200,
                &format!("[{}]", undepending("trigger:child", 8, status)),
            );
            if reads_jobs {
                t.reply(
                    "/pipelines/8/jobs",
                    200,
                    &format!("[{}]", child_job(80, "build", status)),
                );
            }
        }
        let mut poller = scripted(&raw, &t);

        let tick = poller.tick().await;
        let seen = &tick.snapshot.watches[0].rows[0];
        assert_eq!(seen.bridges[0].verdict, "running", "dive {dive:?}");
        assert_eq!(seen.state.as_str(), "running", "dive {dive:?}");
        assert!(seen.live, "dive {dive:?}");

        let tick = poller.tick().await;
        let seen = &tick.snapshot.watches[0].rows[0];
        assert_eq!(seen.bridges[0].verdict, "failed", "dive {dive:?}");
        assert_eq!(seen.state.as_str(), "failed", "dive {dive:?}");
        assert!(!seen.live, "dive {dive:?}");
        let failed = if reads_jobs { "build" } else { "trigger:child" };
        assert_eq!(seen.failures, [failed], "dive {dive:?}");

        // Everything has settled, so the next tick is the list and nothing else.
        let before = t.requests().len();
        poller.tick().await;
        assert_eq!(t.requests().len(), before + 1, "dive {dive:?}");
        assert_eq!(t.remaining(), 0, "dive {dive:?}");
    }
}

/// The same one level down: the child settled green the moment it created the
/// grandchild, so only the child's own bridges say how the grandchild is.
#[tokio::test]
async fn a_grandchild_that_outlives_its_green_trigger_is_polled_until_it_settles() {
    let raw = format!("{ONE}dive = {{ bridges = \"*\", depth = 2 }}\n");
    let t = Arc::new(ScriptTransport::new());
    for _ in 0..3 {
        t.reply(
            "/projects/1/pipelines?",
            200,
            &format!("[{}]", row(7, "success")),
        );
    }
    t.reply("/pipelines/8/jobs", 200, "[]");
    for status in ["running", "failed"] {
        t.reply("/pipelines/7/jobs", 200, "[]");
        t.reply(
            "/pipelines/7/bridges",
            200,
            &format!("[{}]", bridge("trigger:child", 8)),
        );
        t.reply(
            "/pipelines/8/bridges",
            200,
            &format!("[{}]", undepending("trigger:grandchild", 9, status)),
        );
        t.reply(
            "/pipelines/9/jobs",
            200,
            &format!("[{}]", child_job(90, "build", status)),
        );
    }
    let mut poller = scripted(&raw, &t);

    let tick = poller.tick().await;
    let seen = &tick.snapshot.watches[0].rows[0];
    assert_eq!(seen.bridges[0].verdict, "running");
    assert_eq!(seen.bridges[0].bridges[0].verdict, "running");
    assert_eq!(seen.state.as_str(), "running");

    let tick = poller.tick().await;
    let seen = &tick.snapshot.watches[0].rows[0];
    assert_eq!(seen.bridges[0].verdict, "failed");
    assert_eq!(seen.state.as_str(), "failed");
    assert_eq!(seen.failures, ["build"]);

    let before = t.requests().len();
    poller.tick().await;
    assert_eq!(t.requests().len(), before + 1);
    assert_eq!(t.remaining(), 0);
}

/// The trigger job `trigger:child` of pipeline 7 and its child 8, which failed. The
/// trigger job did as well when it waits for its child.
fn failed_child(trigger: &str) -> String {
    let both = bridge("trigger:child", 8).replace("success", "failed");
    both.replacen("failed", trigger, 1)
}

/// ⛔ A child failed, and the user ignores every job in it that did. One of its own
/// trigger jobs can have failed as well, and with `dive.depth = 1` those are not
/// read. So they are asked for, in this case alone and once: green when none of them
/// failed or when that one is ignored too, and not known while there is no answer.
#[tokio::test]
async fn a_child_that_failed_for_ignored_jobs_alone_is_asked_for_its_trigger_jobs_once() {
    const LINT: &str = r#""lint" = "ignore""#;
    const BOTH: &str = r#""lint" = "ignore", "trigger:slow" = "ignore""#;
    let slow = |status: &str| {
        let slow = bridge("trigger:slow", 9);
        format!("[{}]", slow.replace("success", status))
    };
    let (passed, failed, odd) = (slow("success"), slow("failed"), slow("brand_new"));
    let lint = format!("[{}]", child_job(80, "lint", "failed"));
    let green = ("succeeded_no_deploy", false, vec!["finished"]);
    let red = ("failed", false, vec!["blocking_failure"]);
    let unknown = ("unknown", true, vec![]);
    let doubt = ("failed", true, vec!["blocking_failure"]);
    for trigger in ["failed", "success"] {
        // One that is not known may have failed, so it is no excuse for the trigger
        // job, and nothing is green beside it.
        let (not_known, named) = match trigger {
            "failed" => (&doubt, vec!["trigger:child"]),
            _ => (&unknown, vec![]),
        };
        for (ignored, answer, want, failures) in [
            (LINT, odd.as_str(), not_known, named),
            (LINT, "[]", &green, vec![]),
            (LINT, passed.as_str(), &green, vec![]),
            (LINT, failed.as_str(), &red, vec!["trigger:slow"]),
            (BOTH, failed.as_str(), &green, vec![]),
        ] {
            let case = format!("trigger {trigger}, {ignored}: {answer}");
            let t = Arc::new(ScriptTransport::new());
            let mut poller = scripted(&format!("{DEPLOYS}jobs = {{ {ignored} }}\n"), &t);
            t.reply("/projects/1/pipelines?", 200, "[]");
            poller.tick().await;

            poll_of(&t, &row(7, trigger), "", &failed_child(trigger));
            t.reply("/pipelines/8/jobs", 200, &lint);
            t.reply("/pipelines/8/bridges", 200, answer);
            let before = t.requests().len();
            let tick = poller.tick().await;
            assert_eq!(said(&tick), *want, "{case}");
            assert_eq!(
                tick.snapshot.watches[0].rows[0].failures, failures,
                "{case}"
            );
            // The list, what 7 holds, and what 8 holds.
            assert_eq!(t.requests().len() - before, 1 + 2 + 2, "{case}");

            // All of it has settled: only the list is asked for again.
            let list = format!("[{}]", row(7, trigger));
            t.reply("/projects/1/pipelines?", 200, &list);
            let before = t.requests().len();
            assert_eq!(
                said(&poller.tick().await),
                (want.0, want.1, vec![]),
                "{case}"
            );
            assert_eq!(t.requests().len() - before, 1, "{case}");
            assert_eq!(t.remaining(), 0, "{case}");
        }

        // No answer: not known, nothing is said, and it is asked for again.
        let t = Arc::new(ScriptTransport::new());
        let mut poller = scripted(&format!("{DEPLOYS}jobs = {{ {LINT} }}\n"), &t);
        t.reply("/projects/1/pipelines?", 200, "[]");
        poller.tick().await;
        poll_of(&t, &row(7, trigger), "", &failed_child(trigger));
        t.reply("/pipelines/8/jobs", 200, &lint);
        t.reply("/pipelines/8/bridges", 503, "{}");
        let tick = poller.tick().await;
        assert_eq!(said(&tick), ("unknown", true, vec![]), "trigger {trigger}");
        let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
        assert!(error.contains("503"), "{error}");

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        poll_of(&t, &row(7, trigger), "", &failed_child(trigger));
        t.reply("/pipelines/8/bridges", 200, "[]");
        assert_eq!(said(&poller.tick().await), green, "trigger {trigger}");
        assert_eq!(t.remaining(), 0, "trigger {trigger}");
    }
}

/// And for no other one: not for a child that failed for a job that counts, that
/// failed and no job says why, or that passed.
#[tokio::test]
async fn no_other_child_is_asked_for_its_trigger_jobs() {
    for (child, jobs) in [
        ("failed", vec![("unit", "failed")]),
        ("failed", vec![("lint", "failed"), ("unit", "failed")]),
        ("failed", vec![("lint", "success")]),
        ("failed", vec![]),
        ("success", vec![("lint", "failed")]),
    ] {
        let case = format!("child {child}: {jobs:?}");
        let jobs = jobs.iter().zip(80..);
        let jobs: Vec<String> = jobs.map(|((n, s), id)| child_job(id, n, s)).collect();
        let t = Arc::new(ScriptTransport::new());
        let trigger = undepending("trigger:child", 8, child);
        poll_of(&t, &row(7, "success"), "", &trigger);
        t.reply("/pipelines/8/jobs", 200, &format!("[{}]", jobs.join(",")));
        let raw = format!("{DEPLOYS}jobs = {{ \"lint\" = \"ignore\" }}\n");
        scripted(&raw, &t).tick().await;
        assert_eq!(t.requests().len(), 1 + 2 + 1, "{case}");
        assert_eq!(t.remaining(), 0, "{case}");
    }
}

/// ⛔ A child is run again between two polls and ends as it did before: the same id, the
/// same status, and another job that failed. With `strategy: depend` its trigger job and
/// the parent ran again with it, so the row is read again, and the child has to be too:
/// a job that is ignored was why it failed the first time and is not any more. Only the
/// time of the child's last change says so.
#[tokio::test]
async fn a_child_that_ends_the_same_way_again_is_read_again() {
    let t = Arc::new(ScriptTransport::new());
    let raw = format!("{DEPLOYS}jobs = {{ \"lint\" = \"ignore\" }}\n");
    let mut poller = scripted(&raw, &t);
    t.reply("/projects/1/pipelines?", 200, "[]");
    poller.tick().await;

    let changed = |at: &str| {
        let status = r#""ref":"main","#;
        failed_child("failed").replace(status, &format!(r#"{status}"updated_at":"{at}","#))
    };
    let jobs = |lint: &str, build: &str| {
        let lint = child_job(80, "lint", lint);
        format!("[{lint},{}]", child_job(81, "build", build))
    };
    poll_of(&t, &row(7, "failed"), "", &changed("2026-11-01T10:05:00Z"));
    t.reply("/pipelines/8/jobs", 200, &jobs("failed", "success"));
    t.reply("/pipelines/8/bridges", 200, "[]");
    let green = ("succeeded_no_deploy", false, vec!["finished"]);
    assert_eq!(said(&poller.tick().await), green);

    poll_of(
        &t,
        &moved(7, "failed"),
        "",
        &changed("2026-11-01T10:06:00Z"),
    );
    t.reply("/pipelines/8/jobs", 200, &jobs("success", "failed"));
    let tick = poller.tick().await;
    assert_eq!(said(&tick), ("failed", false, vec!["blocking_failure"]));
    assert_eq!(tick.snapshot.watches[0].rows[0].failures, ["build"]);
    assert_eq!(t.remaining(), 0);

    // The row is read again and the child has not changed: it is not asked for.
    poll_of(&t, &row(7, "failed"), "", &changed("2026-11-01T10:06:00Z"));
    assert_eq!(said(&poller.tick().await), ("failed", false, vec![]));
    assert_eq!(t.remaining(), 0);
}

/// ⛔ The child of a trigger job that is ignored is never asked for, at no level: nothing
/// in it counts, a deploy in it included, and one that the token cannot see made the
/// whole row unknown.
#[tokio::test]
async fn the_child_of_an_ignored_trigger_job_is_not_asked_for() {
    for (trigger, child) in [
        ("success", "success"),
        ("success", "running"),
        ("failed", "failed"),
        ("success", "failed"),
    ] {
        for deeper in [false, true] {
            let case = format!("trigger {trigger}, child {child}, deeper {deeper}");
            let t = Arc::new(ScriptTransport::new());
            let raw = format!(
                "{DEPLOYS}jobs = {{ \"trigger:other\" = \"ignore\" }}\ndive = {{ depth = 2 }}\n"
            );
            let other = undepending("trigger:other", 9, child);
            let other = other.replacen("\"success\"", &format!("\"{trigger}\""), 1);
            // The parent says what its own trigger job says.
            let own = if deeper { "success" } else { trigger };
            if deeper {
                poll_of(&t, &row(7, own), "", &bridge("trigger:child", 8));
                t.reply("/pipelines/8/jobs", 200, "[]");
                t.reply("/pipelines/8/bridges", 200, &format!("[{other}]"));
            } else {
                poll_of(&t, &row(7, own), "", &other);
            }
            t.reply("/pipelines/9/jobs", 403, "{}");
            let tick = scripted(&raw, &t).tick().await;
            let watch = &tick.snapshot.watches[0];
            assert_eq!(
                said(&tick),
                ("succeeded_no_deploy", false, vec![]),
                "{case}"
            );
            assert_eq!(watch.error, None, "{case}");
            assert_eq!(t.remaining(), 1, "{case}: only the refusal is left");
        }
    }
}

/// ⛔ A row that is green because the user ignores what failed is read again, and
/// that fails for one tick. It is not known then. A request that failed is no alarm,
/// and the next good tick is no fix.
#[tokio::test]
async fn a_tick_that_cannot_read_an_ignored_failure_again_raises_no_alarm() {
    let t = Arc::new(ScriptTransport::new());
    let raw = format!("{DEPLOYS}jobs = {{ \"lint\" = \"ignore\" }}\n");
    let mut poller = scripted(&raw, &t);
    t.reply("/projects/1/pipelines?", 200, "[]");
    poller.tick().await;

    let lint = format!("[{}]", child_job(80, "lint", "failed"));
    poll_of(&t, &row(7, "failed"), "", &failed_child("failed"));
    t.reply("/pipelines/8/jobs", 200, &lint);
    t.reply("/pipelines/8/bridges", 200, "[]");
    let tick = poller.tick().await;
    assert_eq!(
        said(&tick),
        ("succeeded_no_deploy", false, vec!["finished"])
    );

    let list = format!("[{}]", moved(7, "failed"));
    t.reply("/projects/1/pipelines?", 200, &list);
    t.reply("/pipelines/7/jobs", 503, "{}");
    t.reply("/pipelines/7/bridges", 200, "[]");
    assert_eq!(said(&poller.tick().await), ("unknown", true, vec![]));

    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    poll_of(&t, &moved(7, "failed"), "", &failed_child("failed"));
    let tick = poller.tick().await;
    assert_eq!(said(&tick), ("succeeded_no_deploy", false, vec![]));
    assert_eq!(t.remaining(), 0);
}

/// ⛔ A job that failed is run again while its pipeline goes on. GitLab lists the new
/// attempt and not the old one, so nothing has failed any more, in the row's own
/// pipeline and in a child under a trigger job that does not wait. The alarm was
/// raised while the pipeline still ran: when the attempt passes, "fixed again" is
/// said once, and when it fails too, nothing is said again. A restart at any point
/// changes neither.
#[tokio::test]
async fn a_failed_job_that_is_run_again_is_no_failure_and_its_pass_is_said_once() {
    for case in 0..2 * 2 * 5 {
        let (in_child, passes, restart_before) = (case % 2 == 0, case / 2 % 2 == 0, case / 4);
        let case = format!("in a child {in_child}, passes {passes}, restart {restart_before}");
        let (last, end, news) = match passes {
            true => ("success", "succeeded_no_deploy", vec!["recovered"]),
            false => ("failed", "failed", vec![]),
        };
        let t = Arc::new(ScriptTransport::new());
        let file = TempPath::new("bw-poll-edges-retry");
        let start = || scripted(DEPLOYS, &t).with_ledger(file.0.clone());
        let mut poller = start();
        t.reply("/projects/1/pipelines?", 200, "[]");
        poller.tick().await;

        // The attempt's job id and status, the other job, the pipeline they are in,
        // and then what the row says, whether it is live and what is announced.
        let steps = [
            (
                (81, "failed"),
                "running",
                "running",
                "failed",
                true,
                vec!["blocking_failure"],
            ),
            (
                (83, "pending"),
                "running",
                "running",
                "running",
                true,
                vec![],
            ),
            (
                (83, "running"),
                "success",
                "running",
                "running",
                true,
                vec![],
            ),
            ((83, last), "success", last, end, false, news),
            ((83, last), "success", last, end, false, vec![]),
        ];
        for (step, (attempt, other, whole, state, live, news)) in steps.into_iter().enumerate() {
            let case = format!("{case}, step {step}");
            if step == restart_before {
                poller = start();
            }
            let attempt = child_job(attempt.0, "lint", attempt.1);
            let jobs = format!("{attempt},{}", child_job(82, "build", other));
            let own = if in_child { "success" } else { whole };
            if step == 4 && restart_before != 4 {
                // It has settled: the list alone.
                let list = format!("[{}]", row(7, own));
                t.reply("/projects/1/pipelines?", 200, &list);
            } else if in_child {
                let trigger = undepending("trigger:child", 8, whole);
                poll_of(&t, &row(7, own), "", &trigger);
                t.reply("/pipelines/8/jobs", 200, &format!("[{jobs}]"));
            } else {
                poll_of(&t, &row(7, own), &jobs, "");
            }
            let tick = poller.tick().await;
            assert_eq!(said(&tick), (state, false, news), "{case}");
            let row = &tick.snapshot.watches[0].rows[0];
            assert_eq!(row.live, live, "{case}");
            assert_eq!(row.failures.is_empty(), state != "failed", "{case}");
            assert_eq!(t.remaining(), 0, "{case}");
        }
    }
}

#[tokio::test]
async fn a_deploy_older_than_a_full_history_is_not_learned_and_nothing_is_written() {
    let file = TempPath::new("bw-poll-edges-eta");
    let mut full = bridgewatch_core::eta::EtaHistory::default();
    for n in 0..bridgewatch_core::eta::MAX_SAMPLES as u64 {
        assert!(full.record(
            "gitlab|https://gitlab.com|12345678|main-push",
            u64::MAX - n,
            100
        ));
    }
    full.save_merged(&file.0).expect("history saves");
    let written = std::fs::metadata(&file.0).unwrap().modified().unwrap();

    let dir = support::fixtures_dir().join("4cfaced9-deployed");
    let (poller, _) = support::fixture_poller(&support::config_with(&[]), &dir);
    let mut poller = poller.with_eta_history(file.0.clone());
    poller.tick().await;
    assert_eq!(
        poller
            .eta_history()
            .samples("gitlab|https://gitlab.com|12345678|main-push"),
        vec![100; bridgewatch_core::eta::MAX_SAMPLES]
    );
    assert_eq!(
        std::fs::metadata(&file.0).unwrap().modified().unwrap(),
        written
    );
}

#[tokio::test]
async fn a_found_commit_keeps_its_title_when_titles_are_on() {
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    let poller = scripted(ONE, &t).with_commit_titles(true);
    assert!(matches!(
        poller.look_up_commit("web", SHA).await,
        Ok(CommitLookup::Found(_))
    ));
}

// ---------------------------------------------------------------------------
// Every path of `look_up_commit`, `poll_watch` and `fetch_detail` in this one
// binary: llvm-cov's summary credits an async fn with the coverage of the
// best single binary's copy of it, so the paths split across binaries would
// read as missed lines.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_short_sha_is_expanded_first_and_one_the_project_lacks_is_not_found() {
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/repository/commits/0123456",
        200,
        &format!(r#"{{"id":"{SHA}"}}"#),
    );
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    t.reply("/repository/commits/fedcba9", 404, "{}");
    let poller = scripted(ONE, &t);
    assert!(matches!(
        poller.look_up_commit("web", "0123456").await,
        Ok(CommitLookup::Found(_))
    ));
    assert!(matches!(
        poller.look_up_commit("web", "fedcba9").await,
        Ok(CommitLookup::NotFound)
    ));
}

#[tokio::test]
async fn a_lookup_whose_list_fails_is_that_error_and_one_that_only_skipped_is_skipped() {
    let t = Arc::new(ScriptTransport::new());
    t.reply("/projects/1/pipelines?", 500, "{}");
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "skipped")),
    );
    let poller = scripted(ONE, &t);
    assert!(matches!(
        poller.look_up_commit("web", SHA).await,
        Err(ClientError::Server { status: 500 })
    ));
    assert!(matches!(
        poller.look_up_commit("web", SHA).await,
        Ok(CommitLookup::Skipped(_))
    ));
}

/// A list that fails keeps the last frame when there is one and is a bare
/// error view when there is not; a `mine` watch whose owner cannot be read
/// sends no list at all.
#[tokio::test]
async fn a_list_that_fails_keeps_the_last_frame_or_is_a_bare_error() {
    let t = Arc::new(ScriptTransport::new());
    t.reply("/projects/1/pipelines?", 500, "{}");
    let first = scripted(ONE, &t).tick().await;
    assert!(first.snapshot.watches[0].rows.is_empty());
    assert_eq!(watch_said(&first, "web"), (Some("unknown"), true));

    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    t.reply("/projects/1/pipelines?", 503, "{}");
    let mut poller = scripted(ONE, &t);
    assert_eq!(poller.tick().await.snapshot.watches[0].rows.len(), 1);
    let failed = poller.tick().await;
    assert_eq!(
        failed.snapshot.watches[0].rows.len(),
        1,
        "the last frame is kept"
    );
    assert_eq!(watch_said(&failed, "web"), (Some("unknown"), true));

    let t = Arc::new(ScriptTransport::new());
    t.reply("/user", 200, r#"{"id":1,"username":"ada"}"#);
    t.reply("/projects/1/pipelines?", 200, "[]");
    let mut poller = scripted(MINE, &t);
    let tick = poller.tick().await;
    assert_eq!(tick.snapshot.watches[0].error, None);
    assert!(tick.polled.contains("web"));

    let t = Arc::new(ScriptTransport::new());
    t.reply("/user", 401, "{}");
    let mut poller = scripted(MINE, &t);
    let tick = poller.tick().await;
    assert!(tick.snapshot.watches[0].error.is_some());
    assert!(!tick.polled.contains("web"), "no list was sent");
}

/// A GitHub sign-in's 404 carries the hint about the app's installations.
#[tokio::test]
async fn a_signed_in_github_watch_that_is_not_found_says_to_install_the_app() {
    const GH: &str = r#"
[accounts.gh]
provider = "github"
token = { oauth = true }

[[watches]]
id = "web"
account = "gh"
project = "acme/web"
ref = "main"
"#;
    let t = Arc::new(ScriptTransport::new());
    t.reply("/actions/runs?", 404, r#"{"message":"Not Found"}"#);
    let mut poller = scripted(GH, &t);
    let tick = poller.tick().await;
    let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
    assert!(error.contains("GitHub App"), "{error}");
}

/// A row whose own jobs cannot be read is shown as unavailable, never as
/// "nothing failed"; and a script that fails is the watch's error.
#[tokio::test]
async fn a_row_that_cannot_be_read_is_unavailable_and_a_failing_script_is_an_error() {
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 500, "{}");
    let mut poller = scripted(ONE, &t);
    let tick = poller.tick().await;
    assert!(tick.snapshot.watches[0].error.is_some());
    assert_eq!(tick.snapshot.watches[0].rows[0].state.as_str(), "unknown");

    let mut config = config(ONE);
    config.verdict.script_source = Some("\"not a state\"".into());
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply("/pipelines/7/bridges", 200, "[]");
    let ring = RequestRing::new(50);
    let mut poller =
        Poller::with_clients(&config, clients(&config, &t, &ring), ring).expect("builds");
    let tick = poller.tick().await;
    let error = tick.snapshot.watches[0].error.clone().unwrap_or_default();
    assert!(error.contains("not a state"), "{error}");
}

/// A bridge the dive rules leave out is not walked, and one with no child
/// has nothing to walk.
#[tokio::test]
async fn an_excluded_bridge_and_a_dead_one_are_not_walked() {
    let raw = format!("{ONE}dive = {{ bridges = \"trigger:*\", exclude = [\"trigger:skip\"] }}\n");
    let dead = r#"{"id":1999,"name":"trigger:dead","stage":"trigger","status":"failed","allow_failure":false,"downstream_pipeline":null}"#;
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{}]", row(7, "success")),
    );
    t.reply("/pipelines/7/jobs", 200, "[]");
    t.reply(
        "/pipelines/7/bridges",
        200,
        &format!("[{},{dead}]", bridge("trigger:skip", 8)),
    );
    let mut poller = scripted(&raw, &t);
    poller.tick().await;
    assert!(
        !t.requests().iter().any(|r| r.url.contains("/pipelines/8/")),
        "{:?}",
        t.requests()
            .iter()
            .map(|r| r.url.clone())
            .collect::<Vec<_>>()
    );
}

/// Two pipelines for one commit: the newest that ran is the one judged.
#[tokio::test]
async fn a_commit_with_two_pipelines_is_judged_by_the_newest() {
    let t = Arc::new(ScriptTransport::new());
    t.reply(
        "/projects/1/pipelines?",
        200,
        &format!("[{},{}]", row(7, "failed"), row(9, "success")),
    );
    t.reply("/pipelines/9/jobs", 200, "[]");
    t.reply("/pipelines/9/bridges", 200, "[]");
    let CommitLookup::Found(view) = scripted(ONE, &t).look_up_commit("web", SHA).await.unwrap()
    else {
        panic!("found");
    };
    assert_eq!(view.id, 9);
}

/// An account that cannot sign in at all (a self-managed instance with no
/// client of its own) is refused through the factory with the sign-in's
/// words, and a per-account poller refuses only that account.
#[tokio::test]
async fn an_account_that_cannot_sign_in_is_refused_through_the_factory() {
    let raw = r#"
[accounts.lab]
base_url = "https://gitlab.example.com"
token = { oauth = true }

[[watches]]
id = "web"
account = "lab"
project = 1
"#;
    // The validator refuses this file, as it should; the factory is checked
    // on its own, behind it.
    let config: Config = toml::from_str(raw).expect("the table deserialises");
    let t = Arc::new(ScriptTransport::new());
    let store: Arc<dyn bridgewatch_core::token::TokenProvider> =
        Arc::new(bridgewatch_core::token::SystemTokenProvider);
    let built = bridgewatch_core::poll::client_for_account_on(
        "lab",
        &config.accounts["lab"],
        None,
        store,
        t.clone(),
        RequestRing::new(1),
    );
    assert!(
        matches!(&built, Err(bridgewatch_core::poll::PollerError::SignIn(name, _)) if name == "lab"),
        "{:?}",
        built.err()
    );
    let mut poller = Poller::from_config_per_account_on(
        &config,
        &bridgewatch_core::token::SystemTokenProvider,
        t.clone(),
    )
    .unwrap();
    assert_eq!(poller.refused_accounts(), ["lab"]);
    assert!(poller.tick().await.snapshot.watches[0].error.is_some());
    assert!(t.requests().is_empty());
}
