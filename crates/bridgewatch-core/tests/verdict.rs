// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Table-driven verdicts over recorded fixtures of real pipelines.
//!
//! Each `tests/fixtures/<name>/expected.json` names the icon state, the bridge
//! verdict words, the failing job names and the deploy outcome. A case may carry
//! `overrides`, a list of config edits applied to `examples/distronode.toml`
//! before the run, which is how one recording asserts two configurations.

mod support;

use std::collections::BTreeMap;

use bridgewatch_core::config::edit::Edit;
use bridgewatch_core::verdict::{Snapshot, VerdictScript};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Expected {
    /// Provenance: the real pipeline this was recorded from, or what it was
    /// synthesised from and why.
    source: String,
    #[serde(default)]
    note: String,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Case {
    name: String,
    /// Edits applied to the example configuration before this case runs.
    #[serde(default)]
    overrides: Vec<Edit>,
    /// What the snapshot says went wrong, or is not known.
    #[serde(default)]
    errors: Vec<String>,
    /// The tray icon state the whole snapshot should produce.
    icon_state: String,
    /// Per-watch expectations, keyed by watch id. A watch not named here is not
    /// asserted on, but a watch named here must exist.
    watches: BTreeMap<String, ExpectedWatch>,
}

#[derive(Debug, Deserialize)]
struct ExpectedWatch {
    /// `null` for a secondary watch, which must never contribute an icon.
    #[serde(default)]
    icon_state: Option<String>,
    rows: Vec<ExpectedRow>,
}

#[derive(Debug, Deserialize)]
struct ExpectedRow {
    id: u64,
    state: String,
    deploy: String,
    #[serde(default)]
    deploy_marker: Option<String>,
    #[serde(default)]
    failures: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
    #[serde(default)]
    gates: Vec<String>,
    /// Asserted only where it is given: the older fixtures do not name it.
    #[serde(default)]
    deploy_failures: Option<Vec<String>>,
    #[serde(default)]
    post_deploy_failures: Vec<String>,
    #[serde(default)]
    sibling_failures: Vec<String>,
    /// Bridge name to verdict word.
    #[serde(default)]
    bridges: BTreeMap<String, String>,
}

async fn snapshot_for(dir: &std::path::Path, overrides: &[Edit]) -> Snapshot {
    let config = support::config_with(overrides);
    let (mut poller, _) = support::fixture_poller(&config, dir);
    poller.tick().await.snapshot
}

#[tokio::test]
async fn every_fixture_matches_its_expectation() {
    let dirs = support::fixture_dirs();
    assert!(
        dirs.len() >= 24,
        "expected at least 24 fixtures, found {}",
        dirs.len()
    );

    let mut checked = 0usize;
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        let raw = std::fs::read_to_string(dir.join("expected.json")).expect("expected.json");
        let expected: Expected =
            serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{name}/expected.json: {e}"));
        assert!(
            !expected.source.is_empty(),
            "{name}: expected.json must record its source"
        );

        for case in &expected.cases {
            let label = format!("{name}[{}]", case.name);
            let snapshot = snapshot_for(&dir, &case.overrides).await;

            assert_eq!(snapshot.errors, case.errors, "{label} ({})", expected.note);
            assert_eq!(
                snapshot.icon_state.as_str(),
                case.icon_state,
                "{label}: tray icon state"
            );

            for (watch_id, want) in &case.watches {
                let got = snapshot
                    .watches
                    .iter()
                    .find(|w| &w.id == watch_id)
                    .unwrap_or_else(|| panic!("{label}: no watch {watch_id:?}"));

                assert_eq!(
                    got.icon_state.map(|s| s.as_str().to_string()),
                    want.icon_state,
                    "{label}/{watch_id}: watch icon state"
                );
                assert_eq!(
                    got.rows.len(),
                    want.rows.len(),
                    "{label}/{watch_id}: row count; got {:?}",
                    got.rows.iter().map(|r| r.id).collect::<Vec<_>>()
                );

                for (row, want_row) in got.rows.iter().zip(&want.rows) {
                    let at = format!("{label}/{watch_id}/#{}", want_row.id);
                    assert_eq!(row.id, want_row.id, "{at}: pipeline id / order");
                    assert_eq!(row.state.as_str(), want_row.state, "{at}: state");
                    assert_eq!(row.deploy, want_row.deploy, "{at}: deploy outcome");
                    assert_eq!(
                        row.deploy_marker.as_ref().map(|m| m.name.clone()),
                        want_row.deploy_marker,
                        "{at}: deploy marker"
                    );
                    assert_eq!(
                        sorted(&row.failures),
                        sorted(&want_row.failures),
                        "{at}: failures"
                    );
                    assert_eq!(
                        sorted(&row.warnings),
                        sorted(&want_row.warnings),
                        "{at}: warnings"
                    );
                    assert_eq!(sorted(&row.gates), sorted(&want_row.gates), "{at}: gates");
                    if let Some(lane) = &want_row.deploy_failures {
                        assert_eq!(
                            sorted(&row.deploy_failures),
                            sorted(lane),
                            "{at}: deploy failures"
                        );
                    }
                    assert_eq!(
                        sorted(&row.post_deploy_failures),
                        sorted(&want_row.post_deploy_failures),
                        "{at}: post-deploy failures"
                    );
                    assert_eq!(
                        sorted(&row.sibling_failures),
                        sorted(&want_row.sibling_failures),
                        "{at}: sibling failures"
                    );

                    let got_bridges: BTreeMap<String, String> = row
                        .bridges
                        .iter()
                        .map(|b| (b.name.clone(), b.verdict.clone()))
                        .collect();
                    assert_eq!(got_bridges, want_row.bridges, "{at}: bridge verdicts");
                }
            }
            checked += 1;
        }
    }
    assert!(checked >= 37, "expected at least 37 cases, ran {checked}");
}

fn sorted(v: &[String]) -> Vec<String> {
    let mut out = v.to_vec();
    out.sort();
    out
}

/// A secondary watch contributes rows and never an icon, even when it is the
/// only red thing on the screen. This is the whole reason the role exists: the
/// hourly reconcile schedule is red by design and must not paint the tray.
#[tokio::test]
async fn a_red_secondary_never_reaches_the_icon() {
    let dir = support::fixtures_dir().join("mixed-primary-green-secondary-red");
    let snapshot = snapshot_for(&dir, &[]).await;

    let hourly = snapshot.watches.iter().find(|w| w.id == "hourly").unwrap();
    assert_eq!(hourly.rows.len(), 1);
    assert_eq!(
        hourly.rows[0].state.as_str(),
        "failed",
        "the schedule really did fail"
    );
    assert!(
        hourly.icon_state.is_none(),
        "a secondary watch must not produce an icon state"
    );
    assert_eq!(
        snapshot.icon_state.as_str(),
        "deployed",
        "the tray follows the primary alone"
    );
}

/// The icon follows the highest pipeline id, not the most recently finished
/// pipeline. An older run that is still parked at a gate must not outrank a
/// newer green push.
#[tokio::test]
async fn the_icon_follows_the_highest_pipeline_id() {
    let dir = support::fixtures_dir().join("9da437fd-parked-gate-stacked");
    let snapshot = snapshot_for(&dir, &[]).await;
    let watch = snapshot
        .watches
        .iter()
        .find(|w| w.id == "main-push")
        .unwrap();

    assert_eq!(watch.rows[0].id, 2859138213, "newest first");
    assert_eq!(watch.rows[1].id, 2858536145);
    assert_eq!(watch.rows[1].state.as_str(), "parked_gate");
    assert_eq!(
        watch.icon_state.map(|s| s.as_str().to_string()),
        Some("succeeded_no_deploy".into()),
        "the icon is the newest pipeline's, not the parked one's"
    );
}

/// A `[verdict].script` replaces rules 1 to 7 for every watch.
#[tokio::test]
async fn a_verdict_script_replaces_the_icon_rules() {
    let dir = support::fixtures_dir().join("ca41ab28-deployed-with-failure");
    let mut config = support::config_with(&[]);
    config.verdict.script_source = Some(
        // Deliberately the opposite of what the built-in rules say, so a pass
        // cannot be a coincidence.
        r#"if pipeline.failures.is_empty() { "deployed" } else { "canceled" }"#.into(),
    );
    let (mut poller, _) = support::fixture_poller(&config, &dir);
    let snapshot = poller.tick().await.snapshot;

    assert_eq!(snapshot.icon_state.as_str(), "canceled");
    let row = &snapshot.watches[0].rows[0];
    assert_eq!(row.state.as_str(), "canceled");
    assert_eq!(
        row.deploy, "live",
        "the script changes the state, not the facts"
    );
}

/// A script that returns nonsense yields `unknown` and an error, rather than a
/// confidently wrong colour.
#[tokio::test]
async fn a_broken_verdict_script_degrades_to_unknown() {
    let dir = support::fixtures_dir().join("ca41ab28-deployed-with-failure");
    let mut config = support::config_with(&[]);
    config.verdict.script_source = Some(r#""not_a_state""#.into());
    let (mut poller, _) = support::fixture_poller(&config, &dir);
    let snapshot = poller.tick().await.snapshot;

    assert_eq!(snapshot.icon_state.as_str(), "unknown");
    assert!(
        snapshot.errors.iter().any(|e| e.contains("not_a_state")),
        "the error names what the script returned: {:?}",
        snapshot.errors
    );
}

/// The sandbox stops a runaway script instead of the tray.
#[test]
fn a_runaway_script_is_stopped_by_the_operation_cap() {
    let script = VerdictScript::from_source("let i = 0; while true { i += 1; } \"deployed\"")
        .expect("compiles");
    let view = serde_json::from_str(
        r#"{"id":1,"iid":null,"sha":"abc","sha7":"abc","ref":"main","source":"push",
            "status":"success","web_url":null,"state":"deployed","deploy":"live",
            "deploy_marker":null,"deploy_failures":[],"failures":[],"warnings":[],
            "gates":[],"post_deploy_failures":[],"sibling_failures":[],"bridges":[],
            "parent_jobs":[],"updated_at":null,"created_at":null,"live":false}"#,
    )
    .expect("view decodes");

    let err = script.evaluate(&view).expect_err("the cap fires");
    assert!(
        err.to_string().to_lowercase().contains("operation"),
        "expected an operations-limit error, got: {err}"
    );
}

/// `eval` is not reachable from a verdict script.
#[test]
fn a_verdict_script_cannot_call_eval() {
    let result = VerdictScript::from_source(r#"eval("1+1"); "deployed""#);
    assert!(
        result.is_err(),
        "eval must not compile inside a verdict script"
    );
}

// ---------------------------------------------------------------------------
// The publication guard
// ---------------------------------------------------------------------------

/// ⛔ **Fixtures are committed to a public repository and are recorded from a
/// private one.** A raw GitLab payload carries the committer's real name and
/// email address, the full commit message and title, the pushing user's profile
/// (job title, location, employer, social handles) and the runner that executed
/// the job — including a self-hosted project runner's IP address, system id,
/// tags and free-text description. None of it is read by the verdict engine.
///
/// This asserts the allow-list in `client::fixture` against every committed
/// fixture, so:
///
/// - a recording made before the allow-list existed fails until it is scrubbed;
/// - a field GitLab adds next month is *dropped* by default rather than
///   published, and if it is genuinely wanted the failure names it.
#[test]
fn fixtures_contain_no_personal_data() {
    use bridgewatch_core::client::fixture::{JOB_KEYS, PIPELINE_KEYS, RecordKind, kind_for_file};

    // Deliberately broad: it fires on anything that looks like an address, not
    // on a list of keys somebody remembered to write down.
    let email = regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[a-z]{2,}").unwrap();

    // Present in a real payload, and each one a separate disclosure. The
    // allow-list already removes them; naming them makes the failure legible.
    const NEVER: &[&str] = &[
        "commit",
        "user",
        "runner",
        "runner_manager",
        "avatar_url",
        "author_email",
        "committer_email",
        "public_email",
        "email",
        "author_name",
        "committer_name",
        "tag_list",
        "artifacts",
        "artifacts_file",
        "project",
    ];

    /// The only address a fixture may contain. `.invalid` is reserved by
    /// RFC 2606, so it can never be routed anywhere.
    const ALLOWED_EMAIL: &str = "redacted@example.invalid";

    struct Sweep<'a> {
        email: &'a regex::Regex,
        never: &'a [&'a str],
        problems: Vec<String>,
        objects: usize,
    }

    impl Sweep<'_> {
        fn walk(
            &mut self,
            value: &serde_json::Value,
            pointer: &str,
            kind: Option<RecordKind>,
            file: &str,
        ) {
            match value {
                serde_json::Value::String(text) => {
                    for found in self.email.find_iter(text) {
                        if found.as_str() != ALLOWED_EMAIL {
                            self.problems.push(format!(
                                "{file}{pointer}: contains an email address {:?}",
                                found.as_str()
                            ));
                        }
                    }
                }
                serde_json::Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        self.walk(item, &format!("{pointer}/{i}"), kind, file);
                    }
                }
                serde_json::Value::Object(map) => {
                    self.objects += 1;
                    for (key, child) in map {
                        let here = format!("{pointer}/{key}");
                        if let Some(kind) = kind
                            && !self.check_key(key, &here, kind, file)
                        {
                            continue;
                        }
                        // The two nested objects that survive are both pipelines.
                        let child_kind = match (kind, key.as_str()) {
                            (Some(_), "pipeline" | "downstream_pipeline") => {
                                Some(RecordKind::Pipeline)
                            }
                            (k, _) => k,
                        };
                        self.walk(child, &here, child_kind, file);
                    }
                }
                _ => {}
            }
        }

        /// `true` when the key is allowed and its value should be walked.
        fn check_key(&mut self, key: &str, at: &str, kind: RecordKind, file: &str) -> bool {
            if self.never.contains(&key) {
                self.problems.push(format!(
                    "{file}{at}: {key:?} carries personal data or private-repo content and must \
                     not be recorded. Run: bridgewatch fixture scrub <dir>"
                ));
                return false;
            }
            let (allowed, name) = match kind {
                RecordKind::Pipeline => (PIPELINE_KEYS, "PIPELINE_KEYS"),
                RecordKind::Job => (JOB_KEYS, "JOB_KEYS"),
            };
            if !allowed.contains(&key) {
                self.problems.push(format!(
                    "{file}{at}: {key:?} is not in the {kind:?} allow-list. If the engine now \
                     needs it, add it to {name} in client::fixture; otherwise run: \
                     bridgewatch fixture scrub <dir>"
                ));
                return false;
            }
            true
        }
    }

    let mut sweep = Sweep {
        email: &email,
        never: NEVER,
        problems: Vec::new(),
        objects: 0,
    };
    let mut files = 0usize;

    for dir in std::fs::read_dir(support::fixtures_dir()).expect("fixtures directory") {
        let dir = dir.expect("readable").path();
        if !dir.is_dir() {
            continue;
        }
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .expect("readable")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        entries.sort();

        for path in entries {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let label = format!("{}/{name}", dir.file_name().unwrap().to_string_lossy());
            let raw = std::fs::read_to_string(&path).expect("readable");
            let value: serde_json::Value =
                serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{label}: {e}"));
            files += 1;
            // `fixture.json` and `expected.json` are bridgewatch's own, not
            // recorded responses, so the allow-list does not apply to them —
            // but the email sweep does, everywhere.
            sweep.walk(&value, "", kind_for_file(&name), &label);
        }
    }

    assert!(
        files >= 90,
        "expected to sweep at least 90 fixture files, swept {files}"
    );
    assert!(
        sweep.objects >= 500,
        "expected to inspect many objects, inspected {}",
        sweep.objects
    );
    assert!(
        sweep.problems.is_empty(),
        "{} fixture problem(s) across {files} files:\n  {}",
        sweep.problems.len(),
        sweep.problems.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// What a failed request does to a verdict
// ---------------------------------------------------------------------------

/// A pipeline whose `/jobs` did not arrive is **unknown**, not green.
///
/// ⛔ This is the one that turns a red pipeline into the outline check. An empty
/// `jobs` list is indistinguishable from a pipeline with nothing wrong in it, so
/// a 429 or a 15 s timeout on the second request of a tick used to produce
/// `succeeded_no_deploy`, exit 0, and a `finished` notification saying so — with
/// the error visible only in the watch's `error` string. The same fixture,
/// answered in full, is `deployed_with_failure`.
#[tokio::test]
async fn a_pipeline_whose_detail_did_not_arrive_is_unknown() {
    let dir = support::fixtures_dir().join("ca41ab28-deployed-with-failure");
    let config = support::config_with(&[]);

    let whole = snapshot_for(&dir, &[]).await;
    assert_eq!(
        whole.icon_state.as_str(),
        "deployed_with_failure",
        "the fixture answered in full"
    );

    let transport = std::sync::Arc::new(support::ScriptedTransport::load(&dir));
    transport.fail_always(
        "/jobs",
        bridgewatch_core::client::ClientError::RateLimited {
            retry_after: Some(30),
            reset: None,
        },
    );
    let mut poller = support::poller_with_transport(&config, transport);
    let snapshot = poller.tick().await.snapshot;

    assert_eq!(
        snapshot.icon_state.as_str(),
        "unknown",
        "nothing was read, so nothing is known"
    );
    assert!(
        !snapshot.errors.is_empty(),
        "and the reason is reported, not swallowed: {:?}",
        snapshot.errors
    );
    let watch = snapshot
        .watches
        .iter()
        .find(|w| w.id == "main-push")
        .expect("the primary watch");
    assert!(watch.error.is_some(), "the watch carries the error");
    let row = &watch.rows[0];
    assert_eq!(row.state.as_str(), "unknown");
    assert!(
        !row.live,
        "the list row said `success`, and that much did arrive"
    );
}

/// The same failure on a pipeline the list says is still running keeps `live`.
///
/// `live` drives the poll interval and the popover's spinner, and it comes from
/// the list row, which is the one request that did arrive. Dropping it as well
/// would slow the poller down precisely when it should be watching.
#[tokio::test]
async fn an_unknown_row_keeps_the_live_flag_the_list_gave_it() {
    let dir = support::fixtures_dir().join("synth-marker-failed-live-sibling");
    let config = support::config_with(&[]);
    let transport = std::sync::Arc::new(support::ScriptedTransport::load(&dir));
    transport.fail_always(
        "/jobs",
        bridgewatch_core::client::ClientError::Transport("connection reset".into()),
    );
    let mut poller = support::poller_with_transport(&config, transport);
    let snapshot = poller.tick().await.snapshot;

    let row = &snapshot
        .watches
        .iter()
        .find(|w| w.id == "main-push")
        .expect("the primary watch")
        .rows[0];
    assert_eq!(row.state.as_str(), "unknown");
    assert!(row.live, "the list row said `running`");
    assert!(snapshot.any_live(), "so the fast interval still applies");
}

// ---------------------------------------------------------------------------
// A bridge is a job
// ---------------------------------------------------------------------------

/// `allow_failure` on a trigger job is honoured, exactly as it is on any other
/// job.
///
/// `Bridge.allow_failure` had no reader anywhere in the crate until 2026-09-17:
/// a `trigger:*` job GitLab was told to tolerate still red-ed the tray.
#[test]
fn a_tolerated_trigger_job_is_a_warning_not_a_failure() {
    use bridgewatch_core::config::WatchRules;
    use bridgewatch_core::model::{Bridge, DownstreamPipeline, Job};
    use bridgewatch_core::status::{JobClass, Status};
    use bridgewatch_core::verdict::bridge;

    let loaded = bridgewatch_core::config::parse_str(
        r#"
        [accounts.gl]
        token = { env = "T" }
        [[watches]]
        id = "x"
        account = "gl"
        project = 1
        "#,
        std::path::Path::new("t.toml"),
    )
    .unwrap();
    let rules = WatchRules::compile(&loaded.config.watches[0]).unwrap();

    let child = vec![Job {
        id: 2,
        name: "verify:android".into(),
        status: Status::Failed,
        stage: None,
        allow_failure: false,
        started_at: None,
        finished_at: None,
        duration: None,
        web_url: None,
        failure_reason: None,
        annotation: None,
        steps: Vec::new(),
    }];
    let mut trigger = Bridge {
        id: 1,
        name: "trigger:android".into(),
        status: Status::Failed,
        stage: None,
        allow_failure: false,
        started_at: None,
        web_url: None,
        downstream_pipeline: Some(DownstreamPipeline {
            id: 9,
            project_id: Some(1),
            sha: None,
            ref_name: None,
            status: Status::Failed,
            updated_at: None,
            web_url: None,
        }),
    };

    assert_eq!(
        bridge::own_class(&trigger, &rules),
        JobClass::BlockingFailure
    );
    assert_eq!(
        bridge::verdict(&trigger, Some(&child), &[], &[], &rules).word(),
        "failed"
    );

    trigger.allow_failure = true;
    assert_eq!(
        bridge::own_class(&trigger, &rules),
        JobClass::WarningFailure
    );
    let tolerated = bridge::verdict(&trigger, Some(&child), &[], &[], &rules);
    assert_eq!(tolerated.word(), "passed_with_warnings");
    assert_eq!(
        tolerated.jobs(),
        ["verify:android"],
        "the job that failed still has to be named, or the warning says nothing"
    );

    // A tolerated trigger job whose child was never created has no job to name,
    // so it names itself.
    trigger.downstream_pipeline = None;
    let dead = bridge::verdict(&trigger, None, &[], &[], &rules);
    assert_eq!(dead.word(), "passed_with_warnings");
    assert_eq!(dead.jobs(), ["trigger:android"]);
}

// ---------------------------------------------------------------------------
// Diving past the first level
// ---------------------------------------------------------------------------

/// `dive.depth = 2` reaches a grandchild, and the tree it builds says where the
/// marker was found.
///
/// The fixture's deploy marker is in the grandchild, so depth 1 is honestly
/// `absent` and depth 2 is `deployed`; `expected.json` pins both. This asserts
/// the shape the popover draws from, which the table test does not reach: a
/// bridge's own `bridges`, and the marker's `pipeline_id`.
#[tokio::test]
async fn a_depth_two_dive_carries_the_child_s_own_bridges() {
    use bridgewatch_core::config::edit::{Edit, EditValue};

    let dir = support::fixtures_dir().join("synth-dive-depth-two");
    let snapshot = snapshot_for(
        &dir,
        &[Edit::Set {
            path: "watches.0.dive.depth".into(),
            value: EditValue::Integer(2),
        }],
    )
    .await;

    let row = &snapshot
        .watches
        .iter()
        .find(|w| w.id == "main-push")
        .expect("the primary watch")
        .rows[0];

    let website = &row.bridges[0];
    assert_eq!(website.name, "trigger:website");
    assert!(website.dived, "its jobs were fetched");
    assert_eq!(
        website.bridges.len(),
        1,
        "and so were its own trigger jobs, which is what depth 2 buys"
    );
    let deploy = &website.bridges[0];
    assert_eq!(deploy.name, "trigger:deploy");
    assert_eq!(deploy.verdict, "passed");
    assert_eq!(deploy.child_id, Some(2900000003));
    assert!(deploy.dived);
    assert_eq!(
        deploy.child_project_id,
        Some(91000001),
        "a multi-project trigger's child lives somewhere else, and the view says where"
    );

    let marker = row.deploy_marker.as_ref().expect("the grandchild deployed");
    assert_eq!(marker.name, "deploy:origins");
    assert_eq!(
        marker.pipeline_id, 2900000003,
        "found in the grandchild, not in the parent"
    );
}

/// A verdict script cannot read a file, even one that exists and is valid Rhai.
///
/// ⛔ Rhai's default engine has no `open` or `read` function, which is what made
/// "no filesystem" look true — but its default module resolver is
/// `FileModuleResolver`, so `import "/path/to/x"` loads that file off disk and
/// RUNS it, inside a process holding a GitLab token, from a path the config file
/// names. The resolver is replaced with the dummy one. This plants a real module
/// on disk, so it fails if the resolver is ever restored.
#[test]
fn a_verdict_script_cannot_import_a_file() {
    let module = std::env::temp_dir().join(format!("bw-import-{}.rhai", std::process::id()));
    std::fs::write(&module, "fn state() { \"deployed\" }").expect("writable");
    let stem = module.with_extension("");

    let source = format!(r#"import "{}" as m; m::state()"#, stem.display());
    let outcome = VerdictScript::from_source(&source).and_then(|script| {
        let view = serde_json::from_str(
            r#"{"id":1,"iid":null,"sha":"abc","sha7":"abc","ref":"main","source":"push",
                "status":"success","web_url":null,"state":"deployed","deploy":"absent",
                "deploy_marker":null,"deploy_failures":[],"failures":[],"warnings":[],
                "gates":[],"post_deploy_failures":[],"sibling_failures":[],"bridges":[],
                "parent_jobs":[],"updated_at":null,"created_at":null,"live":false}"#,
        )
        .expect("view decodes");
        script.evaluate(&view)
    });
    let _ = std::fs::remove_file(&module);

    let err = outcome.expect_err("the import must not resolve");
    let text = err.to_string().to_lowercase();
    assert!(
        text.contains("module") || text.contains("import"),
        "expected a module-resolution refusal, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// Two answers to "which marker deployed?"
// ---------------------------------------------------------------------------

fn rules_for(toml: &str) -> bridgewatch_core::config::WatchRules {
    let loaded = bridgewatch_core::config::parse_str(
        &format!(
            r#"
            [accounts.gl]
            token = {{ env = "T" }}
            [[watches]]
            id = "x"
            account = "gl"
            project = 1
            {toml}
            "#
        ),
        std::path::Path::new("t.toml"),
    )
    .expect("parses");
    bridgewatch_core::config::WatchRules::compile(&loaded.config.watches[0]).unwrap()
}

fn job(
    id: u64,
    name: &str,
    status: &str,
    started_at: Option<&str>,
) -> bridgewatch_core::model::Job {
    bridgewatch_core::model::Job {
        id,
        name: name.into(),
        status: bridgewatch_core::status::Status::from(status.to_string()),
        stage: None,
        allow_failure: false,
        started_at: started_at.map(str::to_string),
        finished_at: None,
        duration: None,
        web_url: None,
        failure_reason: None,
        annotation: None,
        steps: Vec::new(),
    }
}

/// The same marker name in two children resolves to the first one that ran, and
/// the failures around it are read in **that** child.
///
/// A fleet deploy really does look like this: one marker job per region, same
/// name, different child pipeline. Which one is "the" deploy decides where
/// `post_deploy_failures` and the marker-scope failures are looked for, so
/// picking arbitrarily would make the two lists describe different pipelines on
/// different ticks.
#[test]
fn a_marker_in_two_children_resolves_to_the_one_that_ran_first() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins"]"#);
    let eu = vec![
        job(
            20,
            "deploy:origins",
            "success",
            Some("2026-09-17T07:00:00Z"),
        ),
        job(21, "verify:eu", "failed", Some("2026-09-17T06:00:00Z")),
    ];
    let apac = vec![
        job(
            30,
            "deploy:origins",
            "success",
            Some("2026-09-17T08:00:00Z"),
        ),
        job(31, "verify:apac", "failed", Some("2026-09-17T09:00:00Z")),
    ];
    let scopes = [
        JobScope {
            pipeline_id: 2,
            pipeline_live: false,
            starts_jobs: false,
            gated: false,
            jobs: &eu,
        },
        JobScope {
            pipeline_id: 3,
            pipeline_live: false,
            starts_jobs: false,
            gated: false,
            jobs: &apac,
        },
    ];

    let outcome = deploy::outcome(&scopes, &rules, false, None);
    let marker = outcome.marker().expect("something deployed");
    assert_eq!(marker.id, 20, "07:00 ran before 08:00");
    assert_eq!(marker.pipeline_id, 2);

    assert_eq!(
        deploy::marker_scope_failures(&scopes, &rules, marker),
        ["verify:eu"],
        "the marker's OWN pipeline, and only it"
    );
    assert_eq!(
        deploy::post_deploy_failures(&scopes, &rules, marker),
        ["verify:apac"],
        "and anything anywhere that started after it"
    );
}

/// GitLab's job list excludes superseded attempts by default, and nothing here
/// asks for them.
///
/// ⚠️ The model has no `retried` field, so if a payload ever did carry both
/// attempts of a retried job, the failed one would count as a failure and a
/// pipeline somebody fixed by pressing "retry" would stay red. That is not a
/// defect today — it is a dependency on a default — and this is the test that
/// says so out loud and fails if the assumption is ever made explicit in the
/// wrong direction.
#[tokio::test]
async fn nothing_asks_gitlab_for_retried_job_attempts() {
    let dir = support::fixtures_dir().join("ca41ab28-deployed-with-failure");
    let config = support::config_with(&[]);
    let (mut poller, transport) = support::fixture_poller(&config, &dir);
    poller.tick().await;

    let asked: Vec<String> = transport
        .seen()
        .into_iter()
        .filter(|p| p.contains("/jobs?"))
        .collect();
    assert!(!asked.is_empty());
    assert!(
        asked.iter().all(|p| !p.contains("include_retried")),
        "asking for them would change what every verdict means: {asked:#?}"
    );

    // What it would mean, spelled out: two attempts of one job, and the engine
    // has no way to tell which is current.
    let rules = rules_for("");
    let both = [
        job(
            41,
            "verify:web_types",
            "failed",
            Some("2026-09-17T06:00:00Z"),
        ),
        job(
            42,
            "verify:web_types",
            "success",
            Some("2026-09-17T06:30:00Z"),
        ),
    ];
    let classes: Vec<&str> = both
        .iter()
        .map(|j| bridgewatch_core::verdict::job::classify(j, &rules).as_str())
        .collect();
    assert_eq!(
        classes,
        ["blocking_failure", "passed"],
        "the superseded attempt still reads as a failure, which is why the \
         request must not ask for it"
    );
}

/// A job that never ran sorts BEFORE the marker, so it is a marker-scope failure
/// rather than a post-deploy one.
///
/// ⛔ `(None, id) < (Some(_), id)` for every job that ran, which is the second
/// half of the pre-marker defect: a failed job with a null `started_at` — a
/// `.pre` job, anything skipped by an earlier failure and then reported as
/// failed — fell off the post-deploy list by construction and had no policy at
/// all, so it read as a clean deploy.
#[test]
fn a_failure_that_never_started_is_in_the_marker_s_scope_not_after_it() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins"]"#);
    let jobs = vec![
        job(
            10,
            "deploy:origins",
            "success",
            Some("2026-09-17T07:00:00Z"),
        ),
        job(11, "build:mirror", "failed", None),
    ];
    let scopes = [JobScope {
        pipeline_id: 2,
        pipeline_live: false,
        starts_jobs: false,
        gated: false,
        jobs: &jobs,
    }];

    let outcome = deploy::outcome(&scopes, &rules, false, None);
    let marker = outcome.marker().expect("it deployed");
    assert!(
        deploy::post_deploy_failures(&scopes, &rules, marker).is_empty(),
        "nothing started after it"
    );
    assert_eq!(
        deploy::marker_scope_failures(&scopes, &rules, marker),
        ["build:mirror"],
        "but something in its own pipeline is broken, and it has to be reported \
         somewhere or the deploy reads as clean"
    );
}

/// ⛔ The tray rule and the SELECTION rule are two different questions, and the
/// CLI used to ask the wrong one. `icon_from_watches` folds primary watches
/// only, which is what keeps an hourly schedule that is red by design out of
/// the tray; `icon_from_selection` answers "how are the watches I named", where
/// a selection holding no primary watch has to be answered from all of them or
/// a verdict that was read perfectly well comes back as `unknown`.
#[tokio::test]
async fn a_selection_with_no_primary_watch_is_answered_from_all_of_it() {
    let config = support::config_with(&[]);
    let dir = support::fixtures_dir().join("mixed-primary-green-secondary-red");
    let (mut poller, _) = support::fixture_poller(&config, &dir);
    let watches = poller.tick().await.snapshot.watches;

    let by_id = |id: &str| {
        watches
            .iter()
            .filter(|w| w.id == id)
            .cloned()
            .collect::<Vec<_>>()
    };

    // The tray: a green push wins, because the red schedule is rows only.
    assert_eq!(
        Snapshot::icon_from_watches(&watches).as_str(),
        "deployed",
        "the whole reason the secondary role exists"
    );
    // Naming the schedule makes it the subject, and it is red.
    assert_eq!(
        Snapshot::icon_from_selection(&by_id("hourly")).as_str(),
        "failed"
    );
    // Naming it ALONGSIDE a primary does not let it outvote the primary.
    assert_eq!(Snapshot::icon_from_selection(&watches).as_str(), "deployed");
    // A watch that matched nothing has no verdict, and "could not see" must
    // stay distinguishable from "saw green".
    assert_eq!(
        Snapshot::icon_from_selection(&by_id("preflights")).as_str(),
        "unknown"
    );
    assert_eq!(Snapshot::icon_from_selection(&[]).as_str(), "unknown");
}

// ---------------------------------------------------------------------------
// "Deployed" only once no configured marker can still move
// ---------------------------------------------------------------------------

/// ⛔ A passed marker is not "deployed" while another configured marker is
/// still queued. Recorded on a real push: `deploy:marketing` finished about
/// 30 s in, `deploy:origins` sat `created` behind the website chain, and the
/// tray drew the filled check (and fired `deployed`) twenty minutes before the
/// fleet had the new code, because the first configured pattern with a
/// success won without asking whether any other marker was still coming.
#[test]
fn a_passed_marker_does_not_read_live_while_another_configured_marker_is_still_queued() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins", "deploy:marketing"]"#);
    let jobs = vec![
        job(
            10,
            "deploy:marketing",
            "success",
            Some("2026-09-17T07:00:00Z"),
        ),
        job(11, "deploy:origins", "created", None),
    ];
    let scopes = [JobScope {
        pipeline_id: 2,
        pipeline_live: true,
        starts_jobs: true,
        gated: false,
        jobs: &jobs,
    }];

    let outcome = deploy::outcome(&scopes, &rules, false, None);
    assert_eq!(
        outcome,
        deploy::DeployOutcome::InProgress {
            marker: "deploy:origins".into()
        },
        "the marker still to run is the one being waited on"
    );
}

/// ⛔ The hold is about a marker that can still MOVE, and a job left `created`
/// inside a pipeline that has settled cannot. GitLab does leave them: a job
/// whose `needs:` names an optional manual job nobody pressed sits `created`
/// for good. Holding on it would keep a finished pipeline from ever reading
/// "deployed".
#[test]
fn a_marker_left_created_in_a_settled_pipeline_does_not_hold_back_a_passed_one() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins", "deploy:marketing"]"#);
    let marketing = vec![job(
        10,
        "deploy:marketing",
        "success",
        Some("2026-09-17T07:00:00Z"),
    )];
    let origins = vec![job(20, "deploy:origins", "created", None)];
    let scopes = |origins_live: bool| {
        [
            JobScope {
                pipeline_id: 2,
                pipeline_live: false,
                starts_jobs: false,
                gated: false,
                jobs: &marketing,
            },
            JobScope {
                pipeline_id: 3,
                pipeline_live: origins_live,
                starts_jobs: origins_live,
                gated: false,
                jobs: &origins,
            },
        ]
    };

    let settled = deploy::outcome(&scopes(false), &rules, false, None);
    assert_eq!(
        settled.marker().map(|m| m.id),
        Some(10),
        "its pipeline finished, so the created job will never run: {settled:?}"
    );

    assert_eq!(
        deploy::outcome(&scopes(true), &rules, false, None),
        deploy::DeployOutcome::InProgress {
            marker: "deploy:origins".into()
        },
        "while its pipeline is live, it is still coming"
    );
}

/// The same hold for a marker whose status this build cannot read, inside a
/// pipeline that is still live: it may yet succeed or fail, so the one that
/// already passed cannot be the answer yet.
#[test]
fn a_passed_marker_does_not_read_live_beside_an_unreadable_marker_in_a_live_pipeline() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins", "deploy:marketing"]"#);
    let jobs = vec![
        job(
            10,
            "deploy:marketing",
            "success",
            Some("2026-09-17T07:00:00Z"),
        ),
        job(11, "deploy:origins", "some_future_status", None),
    ];
    let live = [JobScope {
        pipeline_id: 2,
        pipeline_live: true,
        starts_jobs: true,
        gated: false,
        jobs: &jobs,
    }];
    assert_eq!(
        deploy::outcome(&live, &rules, false, None).word(),
        "in_progress"
    );

    // Settled, the unreadable one cannot move any more, and the success stands.
    let settled = [JobScope {
        pipeline_id: 2,
        pipeline_live: false,
        starts_jobs: false,
        gated: false,
        jobs: &jobs,
    }];
    assert_eq!(
        deploy::outcome(&settled, &rules, false, None)
            .marker()
            .map(|m| m.name.as_str()),
        Some("deploy:marketing")
    );
}

/// A live bridge whose child has not been read yet can hold a marker nobody
/// has seen, and the outcome waits for it. The caller names the bridge.
#[test]
fn a_passed_marker_does_not_read_live_while_a_bridge_that_could_carry_one_is_unread() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins", "deploy:marketing"]"#);
    let jobs = vec![job(
        10,
        "deploy:marketing",
        "success",
        Some("2026-09-17T07:00:00Z"),
    )];
    let scopes = [JobScope {
        pipeline_id: 2,
        pipeline_live: false,
        starts_jobs: false,
        gated: false,
        jobs: &jobs,
    }];

    assert_eq!(
        deploy::outcome(&scopes, &rules, false, Some("trigger:website")),
        deploy::DeployOutcome::InProgress {
            marker: "trigger:website".into()
        }
    );
    assert!(
        deploy::outcome(&scopes, &rules, false, None).is_live(),
        "and without one, a lone success is the deploy"
    );
}

/// Once nothing can move, WHICH marker is reported keeps the old rule: config
/// order first, then the earliest start. A gate or a skipped marker cannot
/// move without a human, so it does not hold the answer back.
#[test]
fn once_every_marker_is_settled_config_order_still_picks_the_reported_one() {
    use bridgewatch_core::verdict::deploy::{self, JobScope};

    let rules = rules_for(r#"deploy_markers = ["deploy:origins", "deploy:marketing"]"#);
    let jobs = vec![
        job(
            10,
            "deploy:marketing",
            "success",
            Some("2026-09-17T07:00:00Z"),
        ),
        job(
            11,
            "deploy:origins",
            "success",
            Some("2026-09-17T08:00:00Z"),
        ),
        job(12, "deploy:origins", "manual", None),
        job(13, "deploy:marketing", "skipped", None),
    ];
    let scopes = [JobScope {
        pipeline_id: 2,
        pipeline_live: true,
        starts_jobs: true,
        gated: false,
        jobs: &jobs,
    }];
    let outcome = deploy::outcome(&scopes, &rules, false, None);
    assert_eq!(
        outcome.marker().map(|m| m.id),
        Some(11),
        "deploy:origins is listed first, so it wins although it ran later"
    );
}

/// A pipeline detail built from JSON, for driving `evaluate_pipeline` directly
/// with a shape no recording holds.
fn detail_from(value: serde_json::Value) -> bridgewatch_core::model::PipelineDetail {
    serde_json::from_value(value).expect("a pipeline detail")
}

fn bridge_json(id: u64, name: &str, status: &str, child: Option<(u64, &str)>) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "status": status,
        "downstream_pipeline": child.map(|(cid, cstatus)| serde_json::json!({
            "id": cid, "status": cstatus
        })),
    })
}

fn job_json(id: u64, name: &str, status: &str, started_at: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "id": id, "name": name, "status": status, "started_at": started_at
    })
}

/// End to end through the icon rules: a marketing child that already shipped
/// and a website trigger that has not created its child yet. The website child
/// is where `deploy:origins` will be, and nothing has read it.
#[test]
fn a_shipped_marker_beside_an_unborn_marker_lane_reads_running_not_deployed() {
    use bridgewatch_core::verdict::{DetailSource, evaluate_pipeline};

    let config = support::config_with(&[]);
    let watch = &config.watches[0];
    let rules = bridgewatch_core::config::WatchRules::compile(watch).unwrap();
    let detail = detail_from(serde_json::json!({
        "pipeline": { "id": 1, "ref": "main", "status": "running", "sha": "abc" },
        "jobs": [],
        "bridges": [
            bridge_json(100, "trigger:marketing", "success", Some((2, "success"))),
            bridge_json(101, "trigger:website", "created", None),
        ],
        "child_jobs": {
            "2": [job_json(20, "deploy:marketing", "success", Some("2026-09-17T07:00:00Z"))]
        }
    }));

    let (view, _) = evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None);
    assert_eq!(view.deploy, "in_progress");
    assert_eq!(view.state.as_str(), "running");
    assert!(view.failures.is_empty(), "{:?}", view.failures);
}

/// The view of a detail under one GitLab watch with a `deploy` marker and the
/// given extra keys.
fn view_with(detail: serde_json::Value, extra: &str) -> bridgewatch_core::verdict::PipelineView {
    use bridgewatch_core::verdict::{DetailSource, evaluate_pipeline};

    let loaded = bridgewatch_core::config::parse_str(
        &format!(
            r#"
            [accounts.gl]
            token = {{ env = "T" }}
            [[watches]]
            id = "x"
            account = "gl"
            project = 1
            deploy_markers = ["deploy"]
            {extra}
            "#
        ),
        std::path::Path::new("t.toml"),
    )
    .expect("parses");
    let watch = &loaded.config.watches[0];
    let rules = bridgewatch_core::config::WatchRules::compile(watch).expect("compiles");
    let detail = detail_from(detail);
    evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None).0
}

/// ⛔ Every job on the list has finished and the pipeline has not. On GitHub the
/// next job may not be listed yet: that is `running` and never green, and what
/// has deployed or failed by then stands, on a row that is still live. Unless a
/// person is waited for, or a job that `ignore` takes out of the verdict.
#[test]
fn a_pipeline_that_goes_on_after_every_job_on_its_list_is_running() {
    let ignore = r#"jobs = { "slow" = "ignore" }"#;
    for (jobs, bridges, extra, state, live) in [
        (vec![("build", "success")], vec![], "", "running", true),
        (vec![("deploy", "success")], vec![], "", "deployed", true),
        (vec![("build", "failed")], vec![], "", "failed", true),
        (
            vec![("build", "success"), ("approve", "manual")],
            vec![],
            "",
            "parked_gate",
            false,
        ),
        (
            vec![("build", "success"), ("slow", "running")],
            vec![],
            ignore,
            "succeeded_no_deploy",
            false,
        ),
        (
            vec![("build", "success"), ("slow", "failed")],
            vec![],
            ignore,
            "running",
            true,
        ),
        (
            vec![("build", "success")],
            vec![bridge_json(100, "slow", "running", Some((2, "running")))],
            ignore,
            "succeeded_no_deploy",
            false,
        ),
    ] {
        let jobs: Vec<_> = jobs
            .iter()
            .zip(10..)
            .map(|((name, status), id)| job_json(id, name, status, None))
            .collect();
        let detail = |status: &str| {
            serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": status, "sha": "abc" },
                "jobs": jobs, "bridges": bridges, "child_jobs": {}
            })
        };
        let view = view_with(detail("running"), extra);
        assert_eq!((view.state.as_str(), view.live), (state, live), "{jobs:?}");
        let settled = view_with(detail("success"), extra);
        assert_ne!(settled.state.as_str(), "running", "{jobs:?}");
    }
}

/// ⛔ A status this build does not know may be one that says that something
/// failed. Wherever it is, nothing around it is green; a failure still is one,
/// and `ignore` takes it out as it does any other.
#[test]
fn a_status_this_build_does_not_know_is_never_green() {
    let green = || job_json(10, "build", "success", None);
    let deploy = || job_json(11, "deploy", "success", None);
    let odd = || job_json(12, "odd", "brand_new", None);
    let trigger = |status: &str| bridge_json(100, "odd", "success", Some((2, status)));
    let ignore = r#"jobs = { "odd" = "ignore" }"#;
    let none = || serde_json::json!({});
    for (own, jobs, bridges, children, extra, state) in [
        (
            "success",
            vec![green(), odd()],
            vec![],
            none(),
            "",
            "unknown",
        ),
        (
            "success",
            vec![deploy(), odd()],
            vec![],
            none(),
            "",
            "unknown",
        ),
        ("brand_new", vec![green()], vec![], none(), "", "unknown"),
        (
            "success",
            vec![green()],
            vec![trigger("brand_new")],
            none(),
            "",
            "unknown",
        ),
        (
            "success",
            vec![green()],
            vec![trigger("success")],
            serde_json::json!({ "2": [odd()] }),
            "",
            "unknown",
        ),
        // The child still runs, and that says nothing about its trigger job.
        (
            "success",
            vec![deploy()],
            vec![bridge_json(100, "odd", "brand_new", Some((2, "running")))],
            serde_json::json!({ "2": [green()] }),
            "",
            "unknown",
        ),
        (
            "success",
            vec![job_json(13, "lint", "failed", None), odd()],
            vec![],
            none(),
            "",
            "failed",
        ),
        (
            "brand_new",
            vec![green(), odd()],
            vec![],
            none(),
            ignore,
            "succeeded_no_deploy",
        ),
        (
            "brand_new",
            vec![green()],
            vec![bridge_json(100, "odd", "brand_new", Some((2, "brand_new")))],
            none(),
            ignore,
            "succeeded_no_deploy",
        ),
    ] {
        let detail = serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": own, "sha": "abc" },
            "jobs": jobs, "bridges": bridges, "child_jobs": children
        });
        let view = view_with(detail.clone(), extra);
        assert_eq!(view.state.as_str(), state, "{detail}");
        assert_eq!(view.incomplete, extra.is_empty(), "{detail}");
    }
}

/// ⛔ What `ignore` takes out explains the same word on the pipeline it is in, and
/// nothing else: never another word, never another pipeline's, and never a
/// failure or work still to come. Every place that asks for it is here, for the
/// two shapes a row has, with the answers written out.
#[test]
fn what_ignore_takes_out_explains_its_own_pipelines_word_and_nothing_else() {
    const GREEN: &str = "succeeded_no_deploy";
    const ODD: &str = r#"jobs = { "odd" = "ignore" }"#;
    const ODD_AND_CI: &str = r#"jobs = { "odd" = "ignore", "ci" = "ignore" }"#;
    const ODD_AND_LINT: &str = r#"jobs = { "odd" = "ignore", "lint" = "ignore" }"#;
    let ci = "ci (neutral)";
    let own = "the pipeline (neutral)";

    // GitLab: a pipeline with a job that passed, and the trigger job "ci" over a
    // child with another. "odd" is the ignored job: where it is, and its status.
    #[rustfmt::skip] // one row, one line
    let gitlab = [
        // The pipeline's own word.
        ("neutral", "success", "success", None, ODD, "unknown", false, vec![own]),
        ("neutral", "success", "success", Some(("here", "neutral")), ODD, GREEN, false, vec![]),
        ("neutral", "success", "success", Some(("here", "neutral")), "", "unknown", false, vec!["odd (neutral)", own]),
        ("neutral", "success", "success", Some(("here", "rejected")), ODD, "unknown", false, vec![own]),
        ("neutral", "success", "success", Some(("child", "neutral")), ODD, "unknown", false, vec![own]),
        ("neutral", "success", "neutral", Some(("child", "neutral")), ODD, "unknown", false, vec![own]),
        ("neutral", "neutral", "success", Some(("child", "neutral")), ODD, "unknown", false, vec![ci, own]),
        ("neutral", "neutral", "neutral", Some(("child", "rejected")), ODD, "unknown", false, vec![ci, own]),
        // It came up through the trigger job, which has it from the child.
        ("neutral", "neutral", "neutral", Some(("child", "neutral")), ODD, GREEN, false, vec![]),
        // The child's, and the trigger job's.
        ("success", "success", "neutral", None, ODD, "unknown", false, vec![ci]),
        ("success", "success", "neutral", Some(("child", "neutral")), ODD, GREEN, false, vec![]),
        ("success", "success", "neutral", Some(("here", "neutral")), ODD, "unknown", false, vec![ci]),
        ("success", "success", "rejected", Some(("child", "neutral")), ODD, "unknown", false, vec!["ci (rejected)"]),
        ("success", "neutral", "neutral", Some(("child", "neutral")), ODD, GREEN, false, vec![]),
        ("success", "neutral", "success", Some(("child", "neutral")), ODD, "unknown", false, vec![ci]),
        ("success", "neutral", "rejected", Some(("child", "neutral")), ODD, "unknown", false, vec![ci]),
        ("success", "neutral", "rejected", Some(("child", "rejected")), ODD, "unknown", false, vec![ci]),
        // A child that failed or still runs says so, whatever explains what.
        ("success", "neutral", "failed", Some(("child", "neutral")), ODD, "failed", false, vec![ci]),
        ("success", "neutral", "running", Some(("child", "neutral")), ODD, "running", true, vec![ci]),
        ("success", "success", "failed", Some(("child", "neutral")), ODD, "failed", false, vec![]),
        ("success", "success", "failed", Some(("child", "failed")), ODD, GREEN, false, vec![]),
        ("success", "success", "running", Some(("child", "neutral")), ODD, "running", true, vec![]),
        ("success", "success", "running", Some(("child", "running")), ODD, "running", true, vec![]),
        ("success", "running", "success", Some(("child", "neutral")), ODD, "running", true, vec![]),
        ("failed", "failed", "failed", Some(("child", "neutral")), ODD, "failed", false, vec![]),
        // Work still to come on the pipeline itself.
        ("running", "success", "success", None, ODD, "running", true, vec![]),
        ("running", "success", "success", Some(("here", "running")), ODD, GREEN, false, vec![]),
        ("running", "success", "success", Some(("here", "neutral")), ODD, "running", true, vec![]),
        ("running", "success", "success", Some(("child", "running")), ODD, "running", true, vec![]),
        // The trigger job is ignored too: it counts with its own status alone.
        ("neutral", "neutral", "neutral", None, ODD_AND_CI, GREEN, false, vec![]),
        ("neutral", "success", "neutral", Some(("child", "neutral")), ODD_AND_CI, "unknown", false, vec![own]),
        ("running", "running", "running", None, ODD_AND_CI, GREEN, false, vec![]),
        ("running", "success", "running", Some(("child", "running")), ODD_AND_CI, "running", true, vec![]),
        ("success", "success", "failed", None, ODD_AND_CI, GREEN, false, vec![]),
    ];
    for (own, trigger, child, odd, extra, state, live, names) in gitlab {
        let mut here = vec![job_json(10, "build", "success", None)];
        let mut below = vec![job_json(20, "test", "success", None)];
        match odd {
            Some(("here", status)) => here.push(job_json(11, "odd", status, None)),
            Some((_, status)) => below.push(job_json(21, "odd", status, None)),
            None => {}
        }
        let detail = serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": own, "sha": "abc" },
            "jobs": here,
            "bridges": [bridge_json(100, "ci", trigger, Some((2, child)))],
            "child_jobs": { "2": below }, "child_bridges": { "2": [] }
        });
        let view = view_with(detail, extra);
        let row = format!("GitLab: {own}, {trigger}, {child}, {odd:?}, {extra}");
        assert_eq!((view.state.as_str(), view.live), (state, live), "{row}");
        assert_eq!(view.unknown_statuses, names, "{row}");
        assert_eq!(view.incomplete, !names.is_empty(), "{row}");
    }

    // GitHub: a commit, without a job of its own, whose status is that of one of
    // its runs, "ci" and "lint". A run is the trigger job and the child in one.
    // Each has a job that passed, and "odd" where its status is given.
    #[rustfmt::skip] // one row, one line
    let github = [
        ("neutral", ("neutral", Some("neutral")), ("success", None), "", "unknown", false, vec!["odd (neutral)", ci, own]),
        ("neutral", ("neutral", Some("neutral")), ("success", None), ODD, GREEN, false, vec![]),
        ("neutral", ("neutral", None), ("success", None), ODD, "unknown", false, vec![ci, own]),
        ("neutral", ("neutral", Some("rejected")), ("success", None), ODD, "unknown", false, vec![ci, own]),
        ("neutral", ("success", Some("neutral")), ("neutral", None), ODD, "unknown", false, vec!["lint (neutral)", own]),
        ("neutral", ("neutral", Some("neutral")), ("neutral", None), ODD, "unknown", false, vec!["lint (neutral)"]),
        ("neutral", ("neutral", Some("neutral")), ("rejected", None), ODD, "unknown", false, vec!["lint (rejected)"]),
        ("neutral", ("success", None), ("neutral", None), ODD_AND_LINT, GREEN, false, vec![]),
        ("failed", ("neutral", Some("neutral")), ("failed", None), ODD, "failed", false, vec![]),
        ("running", ("neutral", Some("neutral")), ("running", None), ODD, "running", true, vec![]),
        ("running", ("running", Some("running")), ("success", None), ODD, "running", true, vec![]),
        ("running", ("success", None), ("running", None), ODD_AND_LINT, GREEN, false, vec![]),
    ];
    for (own, ci, lint, extra, state, live, names) in github {
        let jobs = |id: u64, odd: Option<&str>| {
            let mut jobs = vec![job_json(id, "test", "success", None)];
            jobs.extend(odd.map(|status| job_json(id + 1, "odd", status, None)));
            jobs
        };
        let detail = serde_json::json!({
            "pipeline": { "id": 3, "ref": "main", "status": own, "sha": "abc" },
            "jobs": [],
            "bridges": [
                bridge_json(2, "ci", ci.0, Some((2, ci.0))),
                bridge_json(3, "lint", lint.0, Some((3, lint.0))),
            ],
            "child_jobs": { "2": jobs(20, ci.1), "3": jobs(30, lint.1) }
        });
        let view = view_with(detail, extra);
        let row = format!("GitHub: {own}, {ci:?}, {lint:?}, {extra}");
        assert_eq!((view.state.as_str(), view.live), (state, live), "{row}");
        assert_eq!(view.unknown_statuses, names, "{row}");
        assert_eq!(view.incomplete, !names.is_empty(), "{row}");
    }
}

/// The same one level further down, which `dive.depth` above 1 reads: the child's
/// own trigger jobs are on its lists as its jobs are.
#[test]
fn what_is_ignored_in_a_child_may_be_one_of_its_own_trigger_jobs() {
    let ignore = r#"jobs = { "slow" = "ignore" }"#;
    for (child, nested, extra, state) in [
        ("neutral", "neutral", ignore, "succeeded_no_deploy"),
        ("neutral", "success", ignore, "unknown"),
        ("neutral", "neutral", "", "unknown"),
        ("failed", "failed", ignore, "succeeded_no_deploy"),
        ("failed", "success", ignore, "failed"),
        ("failed", "failed", "", "failed"),
    ] {
        let detail = serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
            "jobs": [],
            "bridges": [bridge_json(100, "ci", "success", Some((2, child)))],
            "child_jobs": { "2": [job_json(20, "test", "success", None)] },
            "child_bridges": { "2": [bridge_json(200, "slow", nested, Some((3, nested)))] }
        });
        let view = view_with(detail, extra);
        assert_eq!(view.state.as_str(), state, "{child}, {nested}, {extra}");
    }
}

/// A child that was not walked into has no list that explains anything. What it
/// says itself still counts before a trigger job in a status that is not known.
#[test]
fn a_child_that_was_not_read_is_asked_before_an_unknown_trigger_job() {
    let ci = vec!["ci (neutral)"];
    for (trigger, child, state, live, names) in [
        ("neutral", "failed", "failed", false, &ci),
        ("neutral", "running", "running", true, &ci),
        ("neutral", "success", "unknown", false, &ci),
        ("neutral", "neutral", "unknown", false, &ci),
        ("success", "neutral", "unknown", false, &ci),
        ("success", "failed", "failed", false, &vec![]),
        ("canceled", "failed", "failed", false, &vec![]),
    ] {
        let detail = serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
            "jobs": [],
            "bridges": [bridge_json(100, "ci", trigger, Some((2, child)))],
            "child_jobs": {}
        });
        let view = view_with(detail, r#"jobs = { "odd" = "ignore" }"#);
        let row = format!("{trigger}, {child}");
        assert_eq!((view.state.as_str(), view.live), (state, live), "{row}");
        assert_eq!(&view.unknown_statuses, names, "{row}");
    }
}

/// What failed on a pipeline's own lists for the test below: the job "lint"
/// or the trigger job "slow", whose child is not read, each with its own
/// `allow_failure`. Something that passed is always there.
fn lists_with(failed: &[(&str, bool)]) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let mut jobs = vec![job_json(10, "build", "success", None)];
    let mut bridges = Vec::new();
    for (name, tolerated) in failed {
        let (list, mut entry) = match *name {
            "slow" => (
                &mut bridges,
                bridge_json(200, "slow", "failed", Some((9, "failed"))),
            ),
            name => (&mut jobs, job_json(11, name, "failed", None)),
        };
        entry["allow_failure"] = (*tolerated).into();
        list.push(entry);
    }
    (jobs, bridges)
}

/// The state and the failures of a row that is red when it names one.
fn assert_failures(view: &bridgewatch_core::verdict::PipelineView, names: &[&str], row: &str) {
    let green = names.is_empty();
    let state = if green {
        "succeeded_no_deploy"
    } else {
        "failed"
    };
    assert_eq!(view.failures, names, "{row}");
    assert_eq!(view.state.as_str(), state, "{row}");
    assert!(!view.live && !view.incomplete, "{row}");
}

/// ⛔ A pipeline that says that it failed is green only when a failed job or
/// trigger job on its own lists is why, and `ignore` or `warning` takes that out.
/// One with its own `allow_failure` is never why, and one that is not on a list
/// that was read explains nothing. The same for the pipeline of the row and for a
/// child under a trigger job that does not wait for it, with what each row names
/// written out: nothing where it is green. A child whose jobs are all taken out and
/// whose trigger jobs were not read is not known.
#[test]
fn a_pipeline_that_says_it_failed_is_green_only_with_a_reason_that_is_taken_out() {
    const IGNORE_LINT: &str = r#"jobs = { "lint" = "ignore" }"#;
    const WARN_LINT: &str = r#"jobs = { "lint" = "warning" }"#;
    const BLOCK_LINT: &str = r#"jobs = { "lint" = "blocking" }"#;
    const IGNORE_SLOW: &str = r#"jobs = { "slow" = "ignore" }"#;
    const WARN_SLOW: &str = r#"jobs = { "slow" = "warning" }"#;
    type Failed = &'static [(&'static str, bool)];
    type Runs = &'static [(&'static str, &'static str)];
    type Names = &'static [&'static str];
    let itself: Names = &["pipeline failed"];
    let (ci, lint, slow): (Names, Names, Names) = (&["ci"], &["lint"], &["slow"]);
    let green: Names = &[];
    let unread: Names = &["?"];

    // What failed, the rule, then what fails: the row's own pipeline, and a child
    // whose trigger jobs are not read and are.
    #[rustfmt::skip] // one row, one line
    let rows: [(Failed, &str, Names, Names, Names); 15] = [
        (&[], "", itself, ci, ci),
        (&[("lint", false)], "", lint, lint, lint),
        (&[("lint", false)], IGNORE_LINT, green, unread, green),
        (&[("lint", false)], WARN_LINT, green, unread, green),
        (&[("lint", false)], IGNORE_SLOW, lint, lint, lint),
        (&[("lint", true)], "", itself, ci, ci),
        (&[("lint", true)], IGNORE_LINT, itself, ci, ci),
        (&[("lint", true)], WARN_LINT, itself, ci, ci),
        (&[("lint", true)], BLOCK_LINT, &["lint", "pipeline failed"], lint, lint),
        (&[("slow", false)], "", slow, ci, slow),
        (&[("slow", false)], IGNORE_SLOW, green, ci, green),
        (&[("slow", false)], WARN_SLOW, green, ci, green),
        (&[("slow", true)], "", itself, ci, ci),
        (&[("slow", true)], IGNORE_SLOW, itself, ci, ci),
        (&[("lint", true), ("slow", false)], IGNORE_SLOW, green, ci, green),
    ];
    for (failed, extra, own, child, deeper) in rows {
        let (jobs, bridges) = lists_with(failed);
        let row = format!("{failed:?}, {extra}");
        let view = view_with(
            serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
                "jobs": jobs, "bridges": bridges, "child_jobs": {}
            }),
            extra,
        );
        assert_failures(&view, own, &format!("its own: {row}"));

        for (what, names) in [("a child", child), ("a child, deeper", deeper)] {
            let mut detail = serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
                "jobs": [],
                "bridges": [bridge_json(100, "ci", "success", Some((2, "failed")))],
                "child_jobs": { "2": jobs }
            });
            if what == "a child, deeper" {
                detail["child_bridges"] = serde_json::json!({ "2": bridges });
            }
            let view = view_with(detail, extra);
            if names == unread {
                assert_eq!(view.state.as_str(), "unknown", "{what}: {row}");
                assert!(view.failures.is_empty() && view.incomplete, "{what}: {row}");
            } else {
                assert_failures(&view, names, &format!("{what}: {row}"));
            }
        }
    }

    // A commit on GitHub, which has no job of its own and failed because a run
    // did: its runs with what they say, and the job that failed in the first.
    const IGNORE_RUN: &str = r#"jobs = { "ci" = "ignore" }"#;
    #[rustfmt::skip] // one row, one line
    let commits: [(Runs, Option<&str>, &str, Names); 8] = [
        (&[], None, "", itself),
        (&[("ci", "success")], None, "", itself),
        (&[("ci", "failed"), ("docs", "success")], None, "", ci),
        (&[("ci", "failed"), ("docs", "success")], Some("lint"), "", lint),
        (&[("ci", "failed"), ("docs", "success")], Some("lint"), IGNORE_LINT, green),
        (&[("ci", "failed"), ("docs", "success")], Some("lint"), IGNORE_RUN, green),
        (&[("ci", "failed"), ("docs", "failed")], Some("lint"), IGNORE_LINT, &["docs"]),
        (&[("ci", "failed"), ("docs", "failed")], None, IGNORE_RUN, &["docs"]),
    ];
    for (runs, job, extra, names) in commits {
        let (mut held, mut below) = (serde_json::json!({}), serde_json::json!({}));
        let mut bridges = Vec::new();
        for (n, (name, status)) in (2_u64..).zip(runs) {
            bridges.push(bridge_json(n, name, status, Some((n, *status))));
            let mut jobs = vec![job_json(n * 10, "test", "success", None)];
            jobs.extend(
                job.filter(|_| n == 2)
                    .map(|j| job_json(21, j, "failed", None)),
            );
            held[n.to_string()] = jobs.into();
            // A run has none, and that is known without a request.
            below[n.to_string()] = serde_json::json!([]);
        }
        let view = view_with(
            serde_json::json!({
                "pipeline": { "id": 3, "ref": "main", "status": "failed", "sha": "abc" },
                "jobs": [], "bridges": bridges, "child_jobs": held, "child_bridges": below
            }),
            extra,
        );
        assert_failures(&view, names, &format!("GitHub: {runs:?}, {job:?}, {extra}"));
    }
}

/// ⛔ A deploy that is out does not make such a pipeline green either. On the
/// row's own pipeline it is `failed`, as any failure there that is not known to
/// have started after the marker. In the child that deployed it takes the policy
/// for failures around the deploy. A reason that is taken out leaves it `deployed`.
#[test]
fn a_deploy_in_a_pipeline_that_says_it_failed_is_not_a_clean_one() {
    let deploy = || job_json(20, "deploy", "success", Some("2026-09-17T10:05:00Z"));
    for (policy, state) in POLICIES {
        let extra = format!("post_deploy_failure = \"{policy}\"");
        let view = view_with(
            serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
                "jobs": [deploy()], "bridges": [], "child_jobs": {}
            }),
            &extra,
        );
        assert_eq!(view.deploy, "live", "{policy}");
        assert_eq!(view.state.as_str(), "failed", "{policy}");
        assert_eq!(view.failures, ["pipeline failed"], "{policy}");

        let view = view_with(
            serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
                "jobs": [],
                "bridges": [bridge_json(100, "ci", "success", Some((2, "failed")))],
                "child_jobs": { "2": [deploy()] }
            }),
            &extra,
        );
        assert_eq!(view.deploy, "live", "{policy}");
        assert_eq!(view.state.as_str(), state, "{policy}");
        assert_eq!(view.failures, ["ci"], "{policy}");
    }

    // The child that deployed: its trigger job, itself, and "lint" on its list,
    // which failed with or without its own `allow_failure`. Then what is named.
    const IGNORE: &str = r#"jobs = { "lint" = "ignore" }"#;
    const WARN: &str = r#"jobs = { "lint" = "warning" }"#;
    let clean: &[&str] = &[];
    for (trigger, child, lint, rule, names) in [
        // Nobody took it out: no reason on the list, or the trigger job alone.
        ("success", "failed", None, "", &["ci"][..]),
        ("failed", "failed", None, "", &["ci"]),
        ("failed", "failed", None, IGNORE, &["ci"]),
        ("failed", "canceled", None, "", &["ci"]),
        ("failed", "success", None, "", &["ci"]),
        ("success", "failed", Some(true), IGNORE, &["ci"]),
        ("failed", "failed", Some(true), IGNORE, &["ci"]),
        ("failed", "failed", Some(true), WARN, &["ci"]),
        ("failed", "failed", Some(false), "", &["lint"]),
        // Lint is why, and the user has said what that is worth.
        ("success", "failed", Some(false), IGNORE, clean),
        ("success", "failed", Some(false), WARN, clean),
        ("failed", "failed", Some(false), IGNORE, clean),
        ("failed", "failed", Some(false), WARN, clean),
    ] {
        let mut jobs = vec![deploy()];
        if let Some(tolerated) = lint {
            let mut lint = job_json(21, "lint", "failed", None);
            lint["allow_failure"] = tolerated.into();
            jobs.push(lint);
        }
        let ci = bridge_json(2, "ci", trigger, Some((2, child)));
        let mut shapes = vec![("GitLab", vec![ci.clone()])];
        // On GitHub the two are one run, beside the other runs of the push.
        if trigger == child && lint != Some(true) {
            let docs = bridge_json(3, "docs", "success", Some((3, "success")));
            shapes.push(("GitHub", vec![ci, docs]));
        }
        for (shape, bridges) in shapes {
            let view = view_with(
                serde_json::json!({
                    "pipeline": { "id": 1, "ref": "main", "status": trigger, "sha": "abc" },
                    "jobs": [], "bridges": bridges,
                    "child_jobs": { "2": jobs, "3": [job_json(30, "test", "success", None)] },
                    "child_bridges": { "2": [], "3": [] }
                }),
                rule,
            );
            let row = format!("{shape}: {trigger}, {child}, {lint:?}, {rule}");
            let state = if names.is_empty() {
                "deployed"
            } else {
                "deployed_with_failure"
            };
            assert_eq!(view.deploy, "live", "{row}");
            assert_eq!(view.deploy_failures, names, "{row}");
            assert_eq!(view.failures, names, "{row}");
            assert_eq!(view.state.as_str(), state, "{row}");
        }
    }
}

/// What a person reads of it: the word as it was sent, what to do, and no more
/// than three names of a fan-out.
#[test]
fn an_unknown_status_is_said_in_the_providers_own_word() {
    let said = |count: u64| {
        let jobs: Vec<_> = (0..count)
            .map(|n| job_json(10 + n, &format!("scan {n}"), "neutral", None))
            .collect();
        let detail = serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
            "jobs": jobs, "bridges": [], "child_jobs": {}
        });
        view_with(detail, "").unknown_status()
    };
    assert_eq!(said(0), None);
    let hint = r#". "ignore" under [watches.jobs] leaves a job out"#;
    let start = "a status bridgewatch does not know: ";
    assert_eq!(said(1), Some(format!("{start}scan 0 (neutral){hint}")));
    let many = "scan 0 (neutral), scan 1 (neutral), scan 2 (neutral), and 2 more";
    assert_eq!(said(5), Some(format!("{start}{many}{hint}")));
}

const POLICIES: [(&str, &str); 3] = [
    ("ignore", "deployed"),
    ("downgrade", "deployed_with_failure"),
    ("fail", "failed"),
];

/// ⛔ Job names repeat between a parent and its children. The parent's `lint`
/// failed before the deploy, which is `failed` whatever the policies say; a
/// child's `lint` that failed after it must not excuse it.
#[test]
fn a_parent_failure_before_the_deploy_is_not_excused_by_its_namesake_after_it() {
    let pushed = |parent_lint: &str| {
        serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
            "jobs": [job_json(10, "lint", "failed", Some(parent_lint))],
            "bridges": [bridge_json(100, "trigger:app", "failed", Some((2, "failed")))],
            "child_jobs": { "2": [
                job_json(20, "deploy", "success", Some("2026-09-17T10:05:00Z")),
                job_json(21, "lint", "failed", Some("2026-09-17T10:10:00Z")),
            ] }
        })
    };
    for (policy, after) in POLICIES {
        let extra = format!("post_deploy_failure = \"{policy}\"");
        let view = view_with(pushed("2026-09-17T10:00:00Z"), &extra);
        assert_eq!(view.state.as_str(), "failed", "{policy}");
        assert_eq!(view.post_deploy_failures, ["lint"], "{policy}");

        // Both after the marker: the policy decides, as for any other name.
        let view = view_with(pushed("2026-09-17T10:07:00Z"), &extra);
        assert_eq!(view.state.as_str(), after, "{policy}");
    }
}

/// A trigger without `strategy: depend` is green over a child that failed
/// before it had a job, and nothing in the job lists says so.
#[test]
fn a_child_that_failed_with_no_jobs_fails_a_green_parent() {
    let pushed = |child_bridges: serde_json::Value| {
        serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
            "jobs": [job_json(10, "lint", "success", None)],
            "bridges": [bridge_json(100, "trigger:app", "success", Some((2, "failed")))],
            "child_jobs": { "2": [] },
            "child_bridges": child_bridges,
        })
    };
    let view = view_with(pushed(serde_json::json!({})), "");
    assert_eq!(view.state.as_str(), "failed");
    assert_eq!(view.failures, ["trigger:app"]);

    // The failure is a grandchild's, and the rules ignore that one.
    let ignored = serde_json::json!({
        "2": [bridge_json(200, "trigger:ios", "failed", Some((3, "failed")))]
    });
    let view = view_with(pushed(ignored), r#"jobs = { "trigger:ios" = "ignore" }"#);
    assert_eq!(view.bridges[0].verdict, "passed");
}

/// Parent -> `trigger:app` -> child 2 -> `trigger:deploy` -> grandchild 3, which
/// deployed at 10:05. `child_jobs` and `child_bridges` are what child 2 holds
/// besides; `extra_jobs` is any further pipeline's jobs.
fn deployed_in_a_grandchild(
    child_jobs: Vec<serde_json::Value>,
    mut child_bridges: Vec<serde_json::Value>,
    extra_jobs: serde_json::Value,
) -> serde_json::Value {
    child_bridges.insert(
        0,
        bridge_json(200, "trigger:deploy", "success", Some((3, "success"))),
    );
    let mut jobs = serde_json::json!({
        "2": child_jobs,
        "3": [job_json(30, "deploy", "success", Some("2026-09-17T10:05:00Z"))],
    });
    for (id, held) in extra_jobs.as_object().expect("an object") {
        jobs[id] = held.clone();
    }
    serde_json::json!({
        "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
        "jobs": [],
        "bridges": [bridge_json(100, "trigger:app", "failed", Some((2, "failed")))],
        "child_jobs": jobs,
        "child_bridges": { "2": child_bridges }
    })
}

/// ⛔ With `dive.depth` above 1 the top-level bridge that carries the marker is
/// not the marker's own pipeline, and it is not a sibling either. Whatever broke
/// under it broke in the lane that deployed, so `sibling_failure = "ignore"`,
/// which is about the other lanes, must not hide it.
#[test]
fn a_failure_in_the_lane_of_a_grandchilds_marker_is_not_a_sibling_failure() {
    let at = |time: &str| Some(format!("2026-09-17T{time}:00Z"));
    let build = |time: &str| job_json(20, "build:mirror", "failed", at(time).as_deref());
    let mut marker_lane_failed = deployed_in_a_grandchild(vec![], vec![], serde_json::json!({}));
    marker_lane_failed["child_bridges"]["2"][0] =
        bridge_json(200, "trigger:deploy", "failed", Some((3, "failed")));
    // A second bridge in the lane that failed with no job to name, started when
    // GitLab says it was.
    let mirror = |started: &str, child: Option<(u64, &str)>| {
        let mut bridge = bridge_json(201, "trigger:mirror", "failed", child);
        bridge["started_at"] = at(started).into();
        deployed_in_a_grandchild(vec![], vec![bridge], serde_json::json!({}))
    };
    // (what broke, the detail, deploy_failures, post_deploy_failures)
    let cases = [
        (
            "a job between the parent and the marker",
            deployed_in_a_grandchild(vec![build("10:01")], vec![], serde_json::json!({})),
            vec!["build:mirror"],
            vec![],
        ),
        (
            "the same after the marker",
            deployed_in_a_grandchild(vec![build("10:09")], vec![], serde_json::json!({})),
            vec![],
            vec!["build:mirror"],
        ),
        (
            "a job in a second grandchild",
            deployed_in_a_grandchild(
                vec![],
                vec![bridge_json(
                    201,
                    "trigger:mirror",
                    "failed",
                    Some((4, "failed")),
                )],
                serde_json::json!({ "4": [build("10:01")] }),
            ),
            vec!["build:mirror"],
            vec![],
        ),
        (
            "a second grandchild that was never created",
            deployed_in_a_grandchild(
                vec![],
                vec![bridge_json(201, "trigger:mirror", "failed", None)],
                serde_json::json!({}),
            ),
            vec!["trigger:mirror"],
            vec![],
        ),
        (
            "a second grandchild whose jobs were not read",
            deployed_in_a_grandchild(
                vec![],
                vec![bridge_json(
                    201,
                    "trigger:mirror",
                    "failed",
                    Some((4, "failed")),
                )],
                serde_json::json!({}),
            ),
            vec!["trigger:mirror"],
            vec![],
        ),
        (
            "the lane itself, with no job to name",
            deployed_in_a_grandchild(vec![], vec![], serde_json::json!({})),
            vec!["trigger:app"],
            vec![],
        ),
        (
            "the marker's own pipeline, with no job to name",
            marker_lane_failed,
            vec!["trigger:deploy"],
            vec![],
        ),
        (
            "a bridge that failed before the marker, never created",
            mirror("10:01", None),
            vec!["trigger:mirror"],
            vec![],
        ),
        (
            "a bridge that failed after the marker, never created",
            mirror("10:09", None),
            vec![],
            vec!["trigger:mirror"],
        ),
        (
            "a bridge that failed after the marker, its jobs not read",
            mirror("10:09", Some((4, "failed"))),
            vec![],
            vec!["trigger:mirror"],
        ),
    ];
    for (what, detail, lane, after) in cases {
        for (policy, state) in POLICIES {
            let view = view_with(
                detail.clone(),
                &format!("sibling_failure = \"ignore\"\npost_deploy_failure = \"{policy}\""),
            );
            assert_eq!(view.deploy, "live", "{what}");
            assert!(view.sibling_failures.is_empty(), "{what}: {view:#?}");
            assert_eq!(view.deploy_failures, lane, "{what}");
            assert_eq!(view.post_deploy_failures, after, "{what}");
            assert_eq!(view.state.as_str(), state, "{what}, {policy}");
        }
    }
}

/// The parent's own `smoke` failing after the marker says nothing about why the
/// lane failed, so it must not stand in for the lane's failure.
#[test]
fn a_later_parent_failure_does_not_hide_the_deploying_lanes() {
    let read = |child_jobs: Vec<serde_json::Value>| {
        let mut detail = deployed_in_a_grandchild(child_jobs, vec![], serde_json::json!({}));
        detail["jobs"] = serde_json::json!([job_json(
            10,
            "smoke",
            "failed",
            Some("2026-09-17T10:20:00Z")
        )]);
        view_with(detail, "")
    };
    let unexplained = read(vec![]);
    assert_eq!(unexplained.deploy_failures, ["trigger:app"]);
    assert_eq!(unexplained.post_deploy_failures, ["smoke"]);
    assert!(unexplained.sibling_failures.is_empty());

    // A job in the lane that says why is enough, on whichever side it failed.
    let explained = read(vec![job_json(
        20,
        "build:mirror",
        "failed",
        Some("2026-09-17T10:09:00Z"),
    )]);
    assert!(explained.deploy_failures.is_empty(), "{explained:#?}");
    assert_eq!(explained.post_deploy_failures, ["build:mirror", "smoke"]);
}

/// The marker in a child whose own bridge broke: the same lane, one level up.
#[test]
fn a_failed_bridge_below_the_markers_pipeline_is_the_deploying_lanes_failure() {
    let view = view_with(
        serde_json::json!({
            "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
            "jobs": [],
            "bridges": [bridge_json(100, "trigger:app", "failed", Some((2, "failed")))],
            "child_jobs": {
                "2": [job_json(20, "deploy", "success", Some("2026-09-17T10:05:00Z"))],
                "3": [job_json(30, "build:mirror", "failed", Some("2026-09-17T10:01:00Z"))],
            },
            "child_bridges": {
                "2": [bridge_json(200, "trigger:mirror", "failed", Some((3, "failed")))]
            }
        }),
        "",
    );
    assert!(view.sibling_failures.is_empty());
    assert_eq!(view.deploy_failures, ["build:mirror"]);
    assert_eq!(view.state.as_str(), "deployed_with_failure");
}

/// The other half: a lane that does not hold the marker is still a sibling, and
/// a failure tolerated below the deploying lane is still tolerated.
#[test]
fn other_lanes_stay_siblings_and_a_tolerated_grandchild_stays_a_warning() {
    let mut detail = deployed_in_a_grandchild(
        vec![],
        vec![bridge_json(
            201,
            "trigger:mirror",
            "failed",
            Some((4, "failed")),
        )],
        serde_json::json!({
            "4": [job_json(40, "build:mirror", "failed", Some("2026-09-17T10:01:00Z"))],
            "5": [job_json(50, "gradle", "failed", Some("2026-09-17T10:01:00Z"))],
        }),
    );
    detail["child_bridges"]["2"][1]["allow_failure"] = true.into();
    detail["bridges"] = serde_json::json!([
        bridge_json(100, "trigger:app", "success", Some((2, "success"))),
        bridge_json(101, "trigger:android", "failed", Some((5, "failed"))),
    ]);
    let view = view_with(detail.clone(), "sibling_failure = \"ignore\"");
    assert_eq!(view.sibling_failures, ["trigger:android"]);
    assert!(
        view.deploy_failures.is_empty(),
        "{:?}",
        view.deploy_failures
    );
    assert_eq!(view.warnings, ["build:mirror"]);
    assert_eq!(view.state.as_str(), "deployed");
    let view = view_with(detail, "");
    assert_eq!(view.state.as_str(), "deployed_with_failure");
}

// ---------------------------------------------------------------------------
// Gates: in a finished child, and on a trigger job
// ---------------------------------------------------------------------------

/// What is left at a gate in a child that has finished green does not hold its
/// bridge back, whether it is an optional manual job or an optional manual
/// trigger. The recorded `4cfaced9-deployed` is the job half: four manual shards
/// under a bridge that reads `passed`. Neither is lost: both are in `gates`, and
/// the parked trigger is a bridge of its own, which parks the pipeline.
#[test]
fn a_green_child_reads_passed_over_an_optional_gate_and_the_gate_is_still_listed() {
    let finished = |child_jobs: serde_json::Value, nested: serde_json::Value| {
        view_with(
            serde_json::json!({
                "pipeline": { "id": 1, "ref": "main", "status": "success", "sha": "abc" },
                "jobs": [],
                "bridges": [bridge_json(100, "trigger:app", "success", Some((2, "success")))],
                "child_jobs": { "2": child_jobs },
                "child_bridges": { "2": nested }
            }),
            "",
        )
    };
    let job = finished(
        serde_json::json!([job_json(20, "approve", "manual", None)]),
        serde_json::json!([]),
    );
    assert_eq!(job.bridges[0].verdict, "passed");
    assert_eq!(job.gates, ["approve"]);

    let trigger = finished(
        serde_json::json!([]),
        serde_json::json!([bridge_json(200, "trigger:store", "manual", None)]),
    );
    assert_eq!(trigger.bridges[0].verdict, "passed");
    assert_eq!(trigger.bridges[0].bridges[0].verdict, "awaiting_gate");
    assert_eq!(trigger.gates, ["trigger:store"]);
    assert_eq!(trigger.state.as_str(), "parked_gate");
}

/// A manual trigger job is waiting on a person as a manual job is, so it is in
/// `gates` too, at whatever level, and once.
#[test]
fn a_parked_trigger_job_is_listed_in_gates_once() {
    let parked =
        |bridges: serde_json::Value, jobs: serde_json::Value, nested: serde_json::Value| {
            let view = view_with(
                serde_json::json!({
                    "pipeline": { "id": 1, "ref": "main", "status": "running", "sha": "abc" },
                    "jobs": [],
                    "bridges": bridges,
                    "child_jobs": jobs,
                    "child_bridges": nested
                }),
                "",
            );
            assert_eq!(view.state.as_str(), "parked_gate", "{view:#?}");
            view.gates
        };
    let none = || serde_json::json!({});
    assert_eq!(
        parked(
            serde_json::json!([bridge_json(100, "trigger:app", "manual", None)]),
            none(),
            none(),
        ),
        ["trigger:app"],
        "the parent's own"
    );
    assert_eq!(
        parked(
            serde_json::json!([bridge_json(
                100,
                "trigger:app",
                "pending",
                Some((2, "manual"))
            )]),
            none(),
            none(),
        ),
        Vec::<String>::new(),
        "a parked child nobody read: its trigger job is not what waits"
    );
    assert_eq!(
        parked(
            serde_json::json!([bridge_json(
                100,
                "trigger:app",
                "pending",
                Some((2, "manual"))
            )]),
            serde_json::json!({ "2": [] }),
            serde_json::json!({ "2": [bridge_json(200, "trigger:store", "manual", None)] }),
        ),
        ["trigger:store"],
        "a child's, which its parent bridge names as well"
    );
    assert_eq!(
        parked(
            serde_json::json!([bridge_json(
                100,
                "trigger:app",
                "pending",
                Some((2, "manual"))
            )]),
            serde_json::json!({ "2": [job_json(20, "approve", "manual", None)] }),
            none(),
        ),
        ["approve"],
        "a manual job is not listed again by the bridge it parks"
    );
}

// ---------------------------------------------------------------------------
// A pipeline that failed before it had a job
// ---------------------------------------------------------------------------

/// ⛔ A GitHub run whose workflow file does not parse is `completed` with
/// `conclusion: startup_failure` and **zero jobs**; one that hit the run limit
/// before a job reported can be `timed_out` with none either. Both fold onto
/// `failed`. The rules read jobs and bridges, both lists were empty, and the
/// run fell through every rule to `succeeded_no_deploy`: a broken workflow
/// drew the outline check and `check` exited 0. The GitLab half of this is the
/// `synth-pipeline-failed-no-jobs` fixture.
///
/// ⚠️ **Hand-built**, as `tests/github.rs` is: GitHub has no recorder yet
/// (CONTRIBUTING § Fixtures), so the run carries only the keys the engine reads,
/// with invented values.
#[test]
fn a_github_run_that_failed_before_any_job_is_failed_not_green() {
    use bridgewatch_core::status::Status;
    use bridgewatch_core::verdict::{DetailSource, evaluate_pipeline};

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/github.toml");
    let raw = std::fs::read_to_string(&path).expect("examples/github.toml exists");
    let loaded =
        bridgewatch_core::config::parse_str(&raw, &path).expect("the GitHub example loads");
    let watch = &loaded.config.watches[0];
    let rules = bridgewatch_core::config::WatchRules::compile(watch).unwrap();

    for conclusion in ["startup_failure", "timed_out"] {
        let mut detail = detail_from(serde_json::json!({
            "pipeline": { "id": 4001, "ref": "main", "status": "completed", "sha": "0f1e2d3c" },
            "jobs": [],
            "bridges": [],
            "child_jobs": {}
        }));
        detail.pipeline.status = Status::from_github("completed", Some(conclusion));

        let (view, _) = evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None);
        assert_eq!(view.state.as_str(), "failed", "{conclusion}");
        assert_eq!(view.failures, ["pipeline failed"], "{conclusion}");
        assert!(!view.live, "{conclusion}");

        // Unread is not the same thing: with no detail the answer stays
        // `unknown`, because an empty list then means "not looked at".
        let (unread, _) =
            evaluate_pipeline(&detail, DetailSource::Unavailable, watch, &rules, None);
        assert_eq!(unread.state.as_str(), "unknown", "{conclusion}");
    }

    // The gate shape is untouched: `action_required` with no jobs is parked.
    let mut parked = detail_from(serde_json::json!({
        "pipeline": { "id": 4002, "ref": "main", "status": "completed", "sha": "0f1e2d3c" },
        "jobs": [],
        "bridges": [],
            "child_jobs": {}
    }));
    parked.pipeline.status = Status::from_github("completed", Some("action_required"));
    let (view, _) = evaluate_pipeline(&parked, DetailSource::Fetched, watch, &rules, None);
    assert_eq!(view.state.as_str(), "parked_gate");
    assert!(view.failures.is_empty());
}

/// The guard reads the RAW job list, not the classified one. A pipeline whose
/// failed jobs are all hidden by `ignore` has been read, and the user said what
/// those jobs are worth; the pipeline's own `failed` must not overrule that.
#[test]
fn a_failed_pipeline_whose_jobs_are_all_ignored_is_not_red_by_its_own_status() {
    use bridgewatch_core::verdict::{DetailSource, evaluate_pipeline};

    let config = support::config_with(&[Edit::Set {
        path: "watches.0.jobs.lint".into(),
        value: bridgewatch_core::config::edit::EditValue::String("ignore".into()),
    }]);
    let watch = &config.watches[0];
    let rules = bridgewatch_core::config::WatchRules::compile(watch).unwrap();
    let detail = detail_from(serde_json::json!({
        "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
        "jobs": [job_json(10, "lint", "failed", Some("2026-09-17T07:00:00Z"))],
        "bridges": [],
            "child_jobs": {}
    }));

    let (view, _) = evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None);
    assert!(view.failures.is_empty(), "{:?}", view.failures);
    assert_ne!(view.state.as_str(), "failed");
}

// ---------------------------------------------------------------------------
// A trigger job that has not created its child yet is not dead
// ---------------------------------------------------------------------------

/// ⛔ GitLab creates the trigger job first and its child a few seconds later.
/// In that window `downstream_pipeline` is null, and reading "no child" as
/// `dead` whatever the trigger's own status said turned every push red for
/// its first poll and fired `blocking_failure` for a pipeline that was fine.
#[test]
fn a_trigger_job_that_has_not_created_its_child_yet_reads_by_its_own_status() {
    use bridgewatch_core::verdict::bridge;

    let rules = rules_for("");
    let cases = [
        ("created", "running"),
        ("pending", "running"),
        ("running", "running"),
        ("waiting_for_resource", "running"),
        ("manual", "awaiting_gate"),
        ("skipped", "skipped"),
        ("canceled", "canceled"),
        // Settled with no child is the parse failure the verdict exists for,
        // and its own status is frequently `success`.
        ("success", "dead"),
        ("failed", "dead"),
        ("some_future_status", "dead"),
    ];
    for (status, want) in cases {
        let b: bridgewatch_core::model::Bridge =
            serde_json::from_value(bridge_json(1, "trigger:website", status, None)).unwrap();
        let got = bridge::verdict(&b, None, &[], &[], &rules);
        assert_eq!(got.word(), want, "trigger status {status}");
    }
}

// ---------------------------------------------------------------------------
// A skipped pipeline carries no news
// ---------------------------------------------------------------------------

/// ⛔ A push that touches only files no job's rules match makes GitLab create
/// a `skipped` pipeline. It is settled, so it took the one `show.settled` slot,
/// the real pipeline before it was dropped, and the icon (newest id) went grey
/// and fired `finished: canceled` for a push that changed nothing.
#[tokio::test]
async fn a_skipped_pipeline_does_not_take_the_icon_from_the_real_one_before_it() {
    let dir = support::fixtures_dir().join("synth-skipped-newest");
    let snapshot = snapshot_for(&dir, &[]).await;
    let watch = snapshot
        .watches
        .iter()
        .find(|w| w.id == "main-push")
        .unwrap();

    let ids: Vec<u64> = watch.rows.iter().map(|r| r.id).collect();
    assert_eq!(ids, [2859138213], "the skipped row is not listed");
    assert_eq!(
        watch.icon_state.map(|s| s.as_str().to_string()),
        Some("succeeded_no_deploy".into()),
        "the icon is the real pipeline's"
    );
    assert_eq!(
        watch.row_state().map(|s| s.as_str()),
        Some("succeeded_no_deploy")
    );
}

/// The snapshot's time on the wire is the RFC 3339 text chrono wrote before the
/// move to jiff (#106): a snapshot written by 2.2.0 still reads, to the
/// nanosecond, and what is written now reads back the same.
#[test]
fn a_snapshot_written_by_the_chrono_release_still_reads() {
    // As chrono 0.4 wrote `last_poll`: nanoseconds, then whole seconds.
    for (written, seconds, nanos) in [
        ("2026-12-11T20:17:24.123456789Z", 1_797_020_244, 123_456_789),
        ("2026-12-11T20:17:24.120Z", 1_797_020_244, 120_000_000),
        ("2026-01-01T00:06:30Z", 1_767_225_990, 0),
    ] {
        let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "icon_state": "unknown",
            "watches": [],
            "errors": [],
            "last_poll": written,
            "request_log": [{
                "method": "GET",
                "path": "/api/v4/projects",
                "status": 200,
                "ms": 1,
                "ratelimit_remaining": null,
                "ratelimit_reset": null,
                "retry_after": null,
                "error": null,
                "at": written,
            }],
        }))
        .expect("the old snapshot reads");
        assert_eq!(snapshot.last_poll.as_second(), seconds, "{written}");
        assert_eq!(snapshot.last_poll.subsec_nanosecond(), nanos, "{written}");
        assert_eq!(snapshot.request_log[0].at, snapshot.last_poll);

        let again: Snapshot =
            serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap();
        assert_eq!(again.last_poll, snapshot.last_poll, "{written}");
    }

    // A whole second is written exactly as chrono wrote it.
    let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
        "icon_state": "unknown", "watches": [], "errors": [],
        "last_poll": "2026-01-01T00:06:30Z", "request_log": [],
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap()["last_poll"],
        "2026-01-01T00:06:30Z"
    );
}
