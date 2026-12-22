// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The state files are one per user, whatever configuration is loaded and
//! however many processes run: two configurations must not read each other's
//! keys as their own, and two processes must not drop each other's.

mod support;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bridgewatch_core::config::edit::{Edit, EditValue};
use bridgewatch_core::notify::NotifyLedger;
use bridgewatch_core::poll::Poller;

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
/// measurements, not one.
#[tokio::test]
async fn two_configurations_with_one_watch_id_keep_their_deploy_times_apart() {
    let dir = TempDir::new();
    let eta = dir.file("eta.json");
    for server in ["https://gitlab.com", "https://gitlab.example.com"] {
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
            ("https://gitlab.com|12345678|main-push", 1),
            ("https://gitlab.example.com|12345678|main-push", 1),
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
    let ours = &after["watches"]["https://gitlab.com|12345678|main-push"];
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
