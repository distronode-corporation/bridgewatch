// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! `name` on a watch (#201, item 5): shown instead of the `id`, never used as
//! one, and absent from everything that did not set it.

mod support;

use bridgewatch_core::config::edit::{Edit, EditValue};

async fn first_watch(edits: &[Edit]) -> serde_json::Value {
    let dir = support::fixtures_dir().join("4cfaced9-deployed");
    let (mut poller, _) = support::fixture_poller(&support::config_with(edits), &dir);
    let tick = poller.tick().await;
    assert!(tick.polled.contains("main-push"), "{:?}", tick.polled);
    let watch = &tick.snapshot.watches[0];
    assert_eq!(watch.id, "main-push");
    let json = serde_json::to_value(watch).expect("serialises");
    assert_eq!(watch.label(), json["name"].as_str().unwrap_or("main-push"));
    json
}

fn named(name: &str) -> [Edit; 1] {
    [Edit::Set {
        path: "watches.0.name".into(),
        value: EditValue::String(name.into()),
    }]
}

#[tokio::test]
async fn the_snapshot_carries_a_name_only_for_a_watch_that_has_one() {
    let mut with = first_watch(&named(" Website ")).await;
    assert_eq!(with["name"], "Website");
    let without = first_watch(&[]).await;
    assert!(!without.as_object().unwrap().contains_key("name"));
    assert_eq!(first_watch(&named("")).await, without, "empty is unset");
    // And it is the only difference.
    with.as_object_mut().unwrap().remove("name");
    assert_eq!(with, without);
}

/// A watch added or written back by the settings window gains no `name` line.
#[test]
fn a_watch_without_a_name_is_written_without_the_key() {
    let mut watch = support::config_with(&[]).watches.remove(0);
    watch.id = "copy".into();
    let mut added = |name: Option<&str>| {
        watch.name = name.map(str::to_string);
        let raw = "[accounts.gitlab]\n";
        let mut editor = bridgewatch_core::config::edit::ConfigEditor::new(raw).expect("parses");
        editor
            .apply(&[Edit::AddWatch {
                watch: Box::new(watch.clone()),
            }])
            .expect("applies");
        editor.to_toml()
    };
    let has_key = |toml: &str| toml.lines().any(|l| l.trim_start().starts_with("name"));
    let (without, with) = (added(None), added(Some("Website")));
    assert!(!has_key(&without), "{without}");
    assert!(has_key(&with), "{with}");
}
