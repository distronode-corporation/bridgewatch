// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The state files are one per user, whatever configuration is loaded and
//! however many processes run: two configurations must not read each other's
//! keys as their own, and two processes must not drop each other's.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bridgewatch_core::client::ScriptTransport;
use bridgewatch_core::config::edit::{Edit, EditValue};
use bridgewatch_core::notify::{NotifyKind, NotifyLedger};
use bridgewatch_core::poll::Poller;
use bridgewatch_core::token::{TokenError, TokenProvider};

/// A directory of its own for each test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bw-shared-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn json(path: &PathBuf) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("the file reads")).expect("JSON")
}

// --- Deploy times ----------------------------------------------------------

/// The example configuration against `base_url`, over a deployed pipeline.
fn deployed_on(base_url: &str) -> Poller {
    let edits = [Edit::Set {
        path: "accounts.gitlab.base_url".into(),
        value: EditValue::String(base_url.into()),
    }];
    let dir = support::fixtures_dir().join("4cfaced9-deployed");
    support::fixture_poller(&support::config_with(&edits), &dir).0
}

/// #175: the same watch id and the same pipeline id on two servers are two
/// measurements, not one, also when the two share a host and differ by path.
#[tokio::test]
async fn two_configurations_with_one_watch_id_keep_their_deploy_times_apart() {
    let dir = TempDir::new();
    let eta = dir.file("eta.json");
    for server in [
        "https://gitlab.com",
        "https://gitlab.example.com",
        "https://gitlab.example.com/ci",
    ] {
        let mut poller = deployed_on(server).with_eta_history(eta.clone());
        poller.tick().await;
    }
    let watches = json(&eta)["watches"].as_object().expect("a map").clone();
    let kept: Vec<(&str, usize)> = watches
        .iter()
        .map(|(key, samples)| (key.as_str(), samples.as_array().expect("samples").len()))
        .collect();
    assert_eq!(
        kept,
        [
            ("gitlab|https://gitlab.com|12345678|main-push", 1),
            ("gitlab|https://gitlab.example.com/ci|12345678|main-push", 1),
            ("gitlab|https://gitlab.example.com|12345678|main-push", 1),
        ]
    );
}

/// A file an older version wrote: its samples do not say which project they
/// measured, so they are not used, and they are not thrown away either.
#[tokio::test]
async fn an_older_versions_samples_are_kept_in_the_file_and_not_mixed_in() {
    let dir = TempDir::new();
    let eta = dir.file("eta.json");
    let old = serde_json::json!([
        { "pipeline_id": 1, "secs": 5 },
        { "pipeline_id": 2, "secs": 5 },
        { "pipeline_id": 3, "secs": 5 }
    ]);
    let file = serde_json::json!({ "watches": { "main-push": old } });
    std::fs::write(&eta, file.to_string()).expect("write");

    let mut poller = deployed_on("https://gitlab.com").with_eta_history(eta.clone());
    poller.tick().await;
    let after = json(&eta);
    assert_eq!(after["watches"]["main-push"], old);
    let ours = &after["watches"]["gitlab|https://gitlab.com|12345678|main-push"];
    assert_eq!(ours.as_array().map(Vec::len), Some(1), "{after}");
}

/// A process stopped in the middle of its save holds the lock: the poller goes
/// on without saving, and saves once it can, with nothing new to learn.
#[tokio::test]
async fn a_save_that_could_not_get_the_lock_is_made_on_a_later_tick() {
    let dir = TempDir::new();
    let (eta, ledger) = (dir.file("eta.json"), dir.file("notify.json"));
    let hold = |name: &str| {
        let file = std::fs::File::create(dir.file(name)).expect("lock file");
        file.lock().expect("locks");
        file
    };
    let held = [hold("eta.json.lock"), hold("notify.json.lock")];
    let mut poller = deployed_on("https://gitlab.com")
        .with_eta_history(eta.clone())
        .with_ledger(ledger.clone());
    let tick = poller.tick().await;
    assert_eq!(
        tick.snapshot.watches[0].rows[0].deploy, "live",
        "it polled all the same"
    );
    assert!(!eta.exists() && !ledger.exists());

    drop(held);
    poller.tick().await;
    assert!(eta.exists() && ledger.exists());
}

/// A one-shot command has no later tick: what its tick could not save is saved
/// before it exits.
#[tokio::test]
async fn what_the_last_tick_could_not_save_is_saved_without_another() {
    let dir = TempDir::new();
    let eta = dir.file("eta.json");
    let held = std::fs::File::create(dir.file("eta.json.lock")).expect("lock file");
    held.lock().expect("locks");
    let mut poller = deployed_on("https://gitlab.com").with_eta_history(eta.clone());
    poller.tick().await;
    assert!(!eta.exists());

    drop(held);
    poller.save_pending();
    assert_eq!(json(&eta)["watches"].as_object().map(|w| w.len()), Some(1));
    // With nothing left to save it leaves the file alone.
    std::fs::remove_file(&eta).expect("removes");
    poller.save_pending();
    assert!(!eta.exists());
}

// --- Token warnings ----------------------------------------------------------

/// A credential store that has a token for every keyring entry and nothing else.
#[derive(Clone)]
struct Store;

impl TokenProvider for Store {
    fn keyring_get(&self, _: &str, _: &str) -> Result<String, TokenError> {
        Ok("glpat-FIXTURE-not-a-real-token".into())
    }
    fn keyring_set(&self, _: &str, _: &str, _: &str) -> Result<(), TokenError> {
        unreachable!("nothing is saved")
    }
    fn keyring_delete(&self, _: &str, _: &str) -> Result<(), TokenError> {
        unreachable!("nothing is deleted")
    }
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn run(&self, _: &[String]) -> Result<String, TokenError> {
        unreachable!("no command is configured")
    }
}

/// One launch of a configuration whose account is called `lab`: a poller, one
/// tick whose list answers `status`, and how many token warnings it gave.
async fn launch(account: &str, status: u16, ledger: &Path) -> usize {
    let raw = format!(
        "[accounts.lab]\n{account}\n[[watches]]\nid = \"w\"\naccount = \"lab\"\nproject = 1\n"
    );
    let config = toml::from_str(&raw).expect("the table deserialises");
    let t = Arc::new(ScriptTransport::new());
    let body = match status {
        200 => "[]",
        _ => {
            r#"{"error":"invalid_token","error_description":"Token was revoked. You have to re-authorize from the user."}"#
        }
    };
    t.reply("/projects/1/pipelines", status, body);
    let mut poller = Poller::from_config_per_account_on(&config, &Store, t)
        .expect("the poller builds")
        .with_ledger(ledger.to_path_buf());
    let tick = poller.tick().await;
    assert!(poller.refused_accounts().is_empty());
    tick.notifications
        .iter()
        .filter(|n| n.kind == NotifyKind::Token)
        .count()
}

const ALICE: &str = r#"token = { keyring = { service = "ci", user = "alice" } }"#;
const BOB: &str = r#"token = { keyring = { service = "ci", user = "bob" } }"#;
const ELSEWHERE: &str = "base_url = \"https://gitlab.example.com\"\n\
                         token = { keyring = { service = \"ci\", user = \"alice\" } }";

/// #176: one account's warning does not silence another account's that has the
/// same alias, on another server or with another credential.
#[tokio::test]
async fn a_warning_for_one_account_does_not_silence_its_namesake() {
    let dir = TempDir::new();
    let ledger = dir.file("notify-cli.json");
    let mut said = Vec::new();
    for account in [ALICE, BOB, ELSEWHERE, ALICE, BOB, ELSEWHERE] {
        said.push(launch(account, 401, &ledger).await);
    }
    assert_eq!(said, [1, 1, 1, 0, 0, 0]);
    let file = std::fs::read_to_string(&ledger).expect("ledger");
    assert!(!file.contains("glpat"), "{file}");
}

/// #176, the other half: a healthy account clears its own record only.
#[tokio::test]
async fn a_healthy_account_does_not_clear_its_namesakes_warning() {
    let dir = TempDir::new();
    let ledger = dir.file("notify-cli.json");
    assert_eq!(launch(ALICE, 401, &ledger).await, 1);
    for healthy in [BOB, ELSEWHERE] {
        assert_eq!(launch(healthy, 200, &ledger).await, 0);
    }
    assert_eq!(launch(ALICE, 401, &ledger).await, 0, "already said");
    assert_eq!(launch(ALICE, 200, &ledger).await, 0);
    assert_eq!(launch(ALICE, 401, &ledger).await, 1, "refused again");
}

/// Upgrading repeats no warning an older version delivered, and a refusal that
/// is over before the first refusal after the upgrade does not silence it.
#[tokio::test]
async fn an_older_versions_warning_counts_once_and_is_cleared_by_a_healthy_account() {
    let dir = TempDir::new();
    let ledger = dir.file("notify-cli.json");
    let old = r#"{"seen":["1|deployed|"],"baselined":["w"],"failing":[],"tokens":["lab|revoked"]}"#;

    std::fs::write(&ledger, old).expect("write");
    assert_eq!(launch(ALICE, 401, &ledger).await, 0, "said before");
    assert_eq!(launch(ALICE, 401, &ledger).await, 0, "and still said");
    assert_eq!(
        launch(BOB, 401, &ledger).await,
        1,
        "the record was Alice's now"
    );
    let file = json(&ledger);
    assert_eq!(file["seen"], serde_json::json!(["1|deployed|"]));
    let tokens = file["tokens"].as_array().expect("tokens");
    assert!(!tokens.contains(&"lab|revoked".into()), "{file}");

    std::fs::write(&ledger, old).expect("write");
    assert_eq!(launch(ALICE, 200, &ledger).await, 0);
    assert_eq!(launch(ALICE, 401, &ledger).await, 1, "a new refusal");
}

// --- Two processes, one ledger -------------------------------------------------

/// #177: the ledger was written back whole, so the last of two `watch`
/// processes to save dropped everything the other had recorded since it
/// started, however far apart the two saves were.
#[test]
fn two_processes_on_one_ledger_keep_each_others_keys() {
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let mut terminal = NotifyLedger::load(&path);
    let mut editor = NotifyLedger::load(&path);
    terminal.baseline("a");
    terminal.record("1|deployed|".into());
    terminal.save(&path).expect("saves");
    editor.baseline("b");
    editor.record("2|deployed|".into());
    editor.save(&path).expect("saves");

    let kept = NotifyLedger::load(&path);
    assert!(kept.contains("1|deployed|") && kept.contains("2|deployed|"));
    assert!(kept.is_baselined("a") && kept.is_baselined("b"));
    assert!(
        !editor.contains("1|deployed|"),
        "the editor's own reader has not been told"
    );
}

/// A record another process cleared stays cleared, and one this process
/// cleared does not come back.
#[test]
fn a_save_applies_only_what_its_process_changed() {
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let mut first = NotifyLedger::load(&path);
    first
        .tokens
        .extend(["a|revoked".into(), "b|revoked".into()]);
    first.failing.insert("w".into());
    first.save(&path).expect("saves");

    let mut second = NotifyLedger::load(&path);
    first.tokens.remove("a|revoked");
    first.failing.remove("w");
    first.save(&path).expect("saves");
    second.tokens.remove("b|revoked");
    second.tokens.insert("c|revoked".into());
    second.save(&path).expect("saves");

    let kept = NotifyLedger::load(&path);
    assert_eq!(kept.tokens, ["c|revoked".to_string()].into());
    assert!(kept.failing.is_empty());
}

/// The union of two full ledgers is trimmed to the cap like one ledger is.
#[test]
fn a_merged_ledger_stays_under_the_cap() {
    use bridgewatch_core::notify::LEDGER_MAX_KEYS;
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let max = LEDGER_MAX_KEYS as u64;
    for ids in [1..=max, max + 1..=2 * max] {
        let mut ledger = NotifyLedger::default();
        for id in ids {
            ledger.record(format!("{id}|deployed|"));
        }
        ledger.save(&path).expect("saves");
    }
    let kept = NotifyLedger::load(&path);
    assert_eq!(kept.seen.len(), LEDGER_MAX_KEYS);
    assert!(kept.contains(&format!("{}|deployed|", max + 1)));
    assert!(!kept.contains(&format!("{max}|deployed|")));
}

/// A watch showing one failed pipeline.
fn failed_on_screen(watch: &str, pipeline: u64) -> bridgewatch_core::verdict::WatchView {
    serde_json::from_value(serde_json::json!({
        "id": watch, "role": "primary", "icon_state": null, "error": null,
        "rows": [{
            "id": pipeline, "iid": 1, "sha": "4cfaced9d33af808", "sha7": "4cfaced",
            "ref": "main", "source": "push", "status": "failed", "web_url": null,
            "state": "failed", "deploy": "absent", "deploy_marker": null,
            "deploy_failures": [], "failures": ["lint"], "warnings": [], "gates": [],
            "post_deploy_failures": [], "sibling_failures": [], "bridges": [],
            "parent_jobs": [], "updated_at": null, "created_at": null, "live": false,
        }],
    }))
    .expect("the view decodes")
}

/// A quiet watch's pipeline can have the smallest id in the file. While its
/// process has it on screen, another process's full ledger must not trim it, or
/// the next start announces it again.
#[test]
fn a_save_keeps_what_another_process_has_on_screen() {
    use bridgewatch_core::notify::LEDGER_MAX_KEYS;
    use support::notifications_for;
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let mut busy = NotifyLedger::load(&path);

    let config = support::config_with(&[]);
    let watch = &config.watches[0];
    let mut view = failed_on_screen(&watch.id, 5);
    let mut quiet = NotifyLedger::load(&path);
    quiet.baseline(&watch.id);
    assert_eq!(notifications_for(watch, &view, &mut quiet).len(), 1);
    quiet.save(&path).expect("saves");

    for id in 0..LEDGER_MAX_KEYS as u64 {
        busy.record(format!("{}|deployed|", 1000 + id));
    }
    busy.save(&path).expect("saves");

    let mut restarted = NotifyLedger::load(&path);
    assert!(notifications_for(watch, &view, &mut restarted).is_empty());

    // Off screen it is trimmed as any other.
    view.rows.clear();
    notifications_for(watch, &view, &mut restarted);
    restarted.record("9000|deployed|".into());
    restarted.save(&path).expect("saves");
    busy.record("9001|deployed|".into());
    busy.save(&path).expect("saves");
    let kept = NotifyLedger::load(&path);
    assert_eq!(kept.seen.len(), LEDGER_MAX_KEYS);
    assert!(!kept.seen.iter().any(|k| k.starts_with("5|")));
}

/// One tick of a configuration whose account is called `lab` and whose watch
/// `w`, on project 1 of `base_url`, has one failed pipeline of `branch` on
/// screen.
async fn show_failed(base_url: &str, branch: &str, pipeline: u64, ledger: &Path) {
    let raw = format!(
        "[accounts.lab]\nbase_url = \"{base_url}\"\ntoken = {{ keyring = {{ service = \"ci\", user = \"alice\" }} }}\n\
         [[watches]]\nid = \"w\"\naccount = \"lab\"\nproject = 1\nref = \"{branch}\"\n"
    );
    let row = format!(
        r#"{{"id":{pipeline},"iid":1,"status":"failed","ref":"{branch}","sha":"4cfaced9d33af808","source":"push","web_url":"http://x"}}"#
    );
    let config = toml::from_str(&raw).expect("the table deserialises");
    let t = Arc::new(ScriptTransport::new());
    t.reply(&format!("/pipelines/{pipeline}/jobs"), 200, r#"[{"id":1,"name":"lint","stage":"test","status":"failed","allow_failure":false,"web_url":"http://x/1"}]"#);
    t.reply(&format!("/pipelines/{pipeline}/bridges"), 200, "[]");
    t.reply(&format!("/pipelines/{pipeline}"), 200, &row);
    t.reply("/projects/1/pipelines", 200, &format!("[{row}]"));
    let mut poller = Poller::from_config_per_account_on(&config, &Store, t)
        .expect("the poller builds")
        .with_ledger(ledger.to_path_buf());
    let tick = poller.tick().await;
    assert_eq!(
        tick.snapshot.watches[0].rows.len(),
        1,
        "{:?}",
        tick.snapshot
    );
}

/// Two configurations may give one name to accounts on two servers, and one
/// watch id to two branches of a project: what each has on screen is protected,
/// not only what the last of them to save has.
#[tokio::test]
async fn namesakes_each_keep_what_they_have_on_screen() {
    use bridgewatch_core::notify::LEDGER_MAX_KEYS;
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    show_failed("https://gitlab.com", "main", 5, &path).await;
    show_failed("https://gitlab.example.com", "main", 6, &path).await;
    show_failed("https://gitlab.com", "next", 7, &path).await;

    let mut busy = NotifyLedger::load(&path);
    for id in 0..LEDGER_MAX_KEYS as u64 {
        busy.record(format!("{}|deployed|", 1000 + id));
    }
    busy.save(&path).expect("saves");
    let kept = NotifyLedger::load(&path);
    for on_screen in ["5|", "6|", "7|"] {
        assert!(kept.contains_prefix(on_screen), "{on_screen} was trimmed");
    }
}

/// An older version's ledger has every record of the rows on screen and not
/// that they are on screen. That alone is worth a save, and once saved an idle
/// tick leaves the file alone.
#[test]
fn what_is_on_screen_is_saved_when_nothing_else_is_new() {
    use support::notifications_for;
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let config = support::config_with(&[]);
    let watch = &config.watches[0];
    let view = failed_on_screen(&watch.id, 5);
    let old = serde_json::json!({
        "seen": ["5|blocking_failure|", "5|finished|failed"],
        "baselined": [watch.id], "failing": [watch.id], "tokens": [],
    });
    std::fs::write(&path, old.to_string()).expect("write");

    let mut ledger = NotifyLedger::load(&path);
    assert!(notifications_for(watch, &view, &mut ledger).is_empty());
    ledger.save_if_changed(&path).expect("saves");
    let mut file = json(&path);
    let on_screen = file["on_screen"].take();
    let shown: Vec<_> = on_screen.as_object().expect("a map").values().collect();
    assert_eq!(shown, [&serde_json::json!([5])]);
    assert_eq!(file["seen"], old["seen"], "nothing else was new");

    std::fs::remove_file(&path).expect("removes");
    notifications_for(watch, &view, &mut ledger);
    ledger.save_if_changed(&path).expect("nothing to save");
    assert!(!path.exists(), "an idle tick wrote the file");
}

/// Saving the union cannot bring back what another process trimmed at the
/// expense of something newer: what was trimmed is the oldest of the union too.
#[test]
fn a_process_with_old_keys_does_not_push_newer_ones_out() {
    use bridgewatch_core::notify::LEDGER_MAX_KEYS;
    let dir = TempDir::new();
    let path = dir.file("notify-cli.json");
    let max = LEDGER_MAX_KEYS as u64;
    let mut full = NotifyLedger::default();
    for id in 1..=max {
        full.record(format!("{id}|deployed|"));
    }
    full.save(&path).expect("saves");
    let mut stale = NotifyLedger::load(&path);
    for id in max + 1..=max + 10 {
        full.record(format!("{id}|deployed|"));
    }
    full.save(&path).expect("saves");
    stale.record(format!("{}|deployed|", max + 11));
    stale.save(&path).expect("saves");

    let kept = NotifyLedger::load(&path).seen;
    assert_eq!(kept.len(), LEDGER_MAX_KEYS);
    for id in 1..=max + 11 {
        assert_eq!(kept.contains(&format!("{id}|deployed|")), id > 11, "{id}");
    }
}
