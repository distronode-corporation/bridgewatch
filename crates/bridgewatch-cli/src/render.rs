// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Human-readable rendering of a [`Snapshot`].

use std::collections::{BTreeMap, BTreeSet};

use bridgewatch_core::client::log::printable_line;
use bridgewatch_core::config::Config;
use bridgewatch_core::eta::Eta;
use bridgewatch_core::oauth::{link_origins, origin_of};
use bridgewatch_core::verdict::{PipelineView, Snapshot, WatchView};

/// Add one line to `out`.
///
/// ⛔ Everything this file prints goes through here line by line: the names in
/// it are whatever their authors typed, and once the lines are joined nothing
/// can tell a line break of the table from one inside a name.
fn push_line(out: &mut String, line: String) {
    out.push_str(&printable_line(&line));
    out.push('\n');
}

/// The full table `bridgewatch check` prints.
pub fn snapshot(s: &Snapshot) -> String {
    let mut out = String::new();
    push_line(&mut out, format!("icon: {}", s.icon_state));
    for watch in &s.watches {
        out.push_str(&watch_block(watch));
    }
    if !s.errors.is_empty() {
        out.push_str("\nerrors:\n");
        for e in &s.errors {
            push_line(&mut out, format!("  {}", error_line(s, e)));
        }
    }
    out
}

/// One of the snapshot's errors, naming a watch as the rest of the text does.
///
/// The snapshot says `<watch id>: <error>`, and keeps saying it: readers of
/// the JSON match that line against the watch's own error.
fn error_line(s: &Snapshot, error: &str) -> String {
    s.watches
        .iter()
        .find(|w| {
            w.error
                .as_ref()
                .is_some_and(|e| error == format!("{}: {e}", w.id))
        })
        .and_then(|w| Some(format!("{}: {}", w.label(), w.error.as_ref()?)))
        .unwrap_or_else(|| error.to_string())
}

fn watch_block(w: &WatchView) -> String {
    let mut out = String::new();
    let role = if w.role.is_primary() {
        "primary"
    } else {
        "secondary"
    };
    let icon = w.icon_state.map(|s| format!(" [{s}]")).unwrap_or_default();
    // The id stays beside a name: it is what `--watch` takes.
    let id = w
        .name
        .as_ref()
        .map(|_| format!("{}, ", w.id))
        .unwrap_or_default();
    out.push('\n');
    push_line(&mut out, format!("{} ({id}{role}){icon}", w.label()));
    if let Some(e) = &w.error {
        push_line(&mut out, format!("  error: {e}"));
    }
    if w.rows.is_empty() {
        out.push_str("  (no pipelines)\n");
    }
    for row in &w.rows {
        out.push_str(&row_block(row));
    }
    out
}

fn row_block(p: &PipelineView) -> String {
    let mut out = String::new();
    let source = p.source.as_deref().unwrap_or("?");
    let head = format!(
        "  #{} {} {} [{source}] {} -> {} (deploy: {})",
        p.id, p.sha7, p.ref_name, p.status, p.state, p.deploy
    );
    push_line(&mut out, head);
    if let Some(eta) = &p.eta {
        push_line(&mut out, format!("      eta: {}", eta_text(eta)));
    }
    if let Some(m) = &p.deploy_marker {
        let marker = format!("      marker: {} in pipeline {}", m.name, m.pipeline_id);
        push_line(&mut out, marker);
    }
    for b in &p.bridges {
        let child = b
            .child_id
            .map(|c| format!("child {c}"))
            .unwrap_or_else(|| "no child".to_string());
        let detail = if b.verdict_jobs.is_empty() {
            String::new()
        } else {
            format!(" ({})", b.verdict_jobs.join(", "))
        };
        let dived = if b.dived { "" } else { " [not dived]" };
        let bridge = format!(
            "      {:<24} {:<22} {child}{detail}{dived}",
            b.name, b.verdict
        );
        push_line(&mut out, bridge);
    }
    for (what, names) in [
        ("failures", &p.failures),
        ("warnings", &p.warnings),
        ("gates", &p.gates),
        ("after deploy", &p.post_deploy_failures),
        ("unknown status", &p.unknown_statuses),
    ] {
        if !names.is_empty() {
            push_line(&mut out, format!("      {what}: {}", names.join(", ")));
        }
    }
    out
}

/// One line per change, for `bridgewatch watch`.
pub fn one_line(s: &Snapshot) -> String {
    let parts: Vec<String> = s
        .watches
        .iter()
        .map(|w| {
            let head = w
                .rows
                .iter()
                .max_by_key(|r| r.id)
                .map(|r| match &r.eta {
                    Some(eta) => format!("{} {} ({})", r.sha7, r.state, eta_text(eta)),
                    None => format!("{} {}", r.sha7, r.state),
                })
                .unwrap_or_else(|| "-".to_string());
            format!("{}={head}", w.label())
        })
        .collect();
    printable_line(&format!(
        "{} {} | {}",
        s.last_poll.strftime("%H:%M:%S"),
        s.icon_state,
        parts.join("  ")
    ))
}

/// "usually ~11m, 6m 30s in": the popover's ETA line, in ASCII.
///
/// The same two halves as the popover's, which puts a middle dot between them;
/// a comma here, because nothing else this prints leaves ASCII.
pub fn eta_text(eta: &Eta) -> String {
    format!(
        "usually {}, {} in",
        approx_duration(eta.typical_secs),
        duration(eta.elapsed_secs)
    )
}

/// "42s", "6m 30s", "1h 02m": the popover's `formatDuration`.
fn duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m {:02}s", secs % 60);
    }
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

/// "~45s", "~11m", "~1h 05m": a typical duration, to the nearest minute once
/// it is one. The popover's `approxDuration`.
fn approx_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("~{secs}s");
    }
    // Rounded before the unit is chosen, so 59m 40s reads "~1h 00m" and never
    // "~60m".
    let minutes = (secs + 30) / 60;
    if minutes < 60 {
        return format!("~{minutes}m");
    }
    format!("~{}h {:02}m", minutes / 60, minutes % 60)
}

/// A value that changes only when something worth printing changed.
///
/// ⚠ The ETA is deliberately not in it: its elapsed half moves on every tick,
/// and `watch` prints a line per change, so including it would print a line
/// per tick for as long as a deploy runs.
pub fn fingerprint(s: &Snapshot) -> String {
    let mut parts = vec![s.icon_state.as_str().to_string()];
    for w in &s.watches {
        for r in &w.rows {
            parts.push(format!(
                "{}:{}:{}:{}:{}",
                w.id,
                r.id,
                r.state,
                r.deploy,
                r.failures.join(",")
            ));
        }
        if let Some(e) = &w.error {
            parts.push(format!("{}:err:{e}", w.id));
        }
    }
    parts.join("|")
}

/// The origins each account's links may be opened on, by the account's name.
pub type Origins = BTreeMap<String, BTreeSet<String>>;

/// One line of `watch --json`: the snapshot, and the [`Origins`] of the
/// configuration, which the links of a snapshot do not say. The links come from
/// the provider's API, and the reader opens them in a browser.
#[derive(serde::Serialize)]
pub struct WatchLine<'a> {
    #[serde(flatten)]
    pub snapshot: &'a Snapshot,
    pub origins: &'a Origins,
}

/// Every configured account's link origins.
///
/// ⛔ By account, and never as one list: a link belongs to the account that sent
/// it, and the page of another account's host is not that account's to name.
pub fn origins(config: &Config) -> Origins {
    let of = |account| {
        link_origins(account)
            .iter()
            .filter_map(|o| origin_of(o))
            .collect()
    };
    config
        .accounts
        .iter()
        .map(|(name, account)| (name.clone(), of(account)))
        .collect()
}

/// The keys of a snapshot that move although nothing happened: when it was
/// polled and with which requests, how far in a deploy or a running job is, and
/// the token strip, which counts days.
const MOVES_BY_ITSELF: [&str; 6] = [
    "last_poll",
    "request_log",
    "tokens",
    "eta",
    "duration",
    "updated_at",
];

/// [`fingerprint`] for `watch --json`: the whole snapshot but
/// [`MOVES_BY_ITSELF`].
///
/// ⛔ Not the text's one: its reader draws every job and step from the last
/// line it got, and a job that started, finished or was retried under a
/// pipeline that kept its state printed no line at all.
pub fn json_fingerprint(mut snapshot: serde_json::Value) -> String {
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(o) => {
                o.retain(|k, _| !MOVES_BY_ITSELF.contains(&k.as_str()));
                o.values_mut().for_each(strip);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut snapshot);
    snapshot.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_with_eta(eta: Option<Eta>) -> Snapshot {
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "icon_state": "running",
            "watches": [{
                "id": "main-push", "role": "primary", "icon_state": "running",
                "rows": [{
                    "id": 1, "iid": null, "sha": "0123456789abcdef", "sha7": "0123456",
                    "ref": "main", "source": "push", "status": "running", "web_url": null,
                    "state": "running", "deploy": "in_progress", "deploy_marker": null,
                    "deploy_failures": [], "failures": [], "warnings": [], "gates": [],
                    "post_deploy_failures": [], "sibling_failures": [], "bridges": [],
                    "parent_jobs": [], "updated_at": null,
                    "created_at": "2026-01-01T00:00:00Z", "live": true
                }],
                "error": null
            }],
            "errors": [],
            "last_poll": "2026-01-01T00:06:30Z",
            "request_log": []
        }))
        .expect("a hand-written snapshot deserialises");
        snapshot.watches[0].rows[0].eta = eta;
        snapshot
    }

    #[test]
    fn a_running_row_with_an_estimate_carries_it_on_the_one_line_output_and_in_the_table() {
        let snapshot = snapshot_with_eta(Some(Eta {
            typical_secs: 660,
            elapsed_secs: 390,
        }));
        assert_eq!(
            one_line(&snapshot),
            "00:06:30 running | main-push=0123456 running (usually ~11m, 6m 30s in)"
        );
        let table = super::snapshot(&snapshot);
        assert!(
            table.contains("      eta: usually ~11m, 6m 30s in\n"),
            "{table}"
        );
    }

    /// A name is what a person reads; the id stays what `--watch` takes and
    /// what tells one state from the next.
    #[test]
    fn a_named_watch_is_printed_by_its_name_and_fingerprinted_by_its_id() {
        let mut snapshot = snapshot_with_eta(None);
        snapshot.errors = vec!["main-push: 503".into(), "other: 503".into()];
        snapshot.watches[0].error = Some("503".into());
        let unnamed = fingerprint(&snapshot);
        snapshot.watches[0].name = Some("Website".into());
        assert_eq!(
            one_line(&snapshot),
            "00:06:30 running | Website=0123456 running"
        );
        let table = super::snapshot(&snapshot);
        assert!(
            table.contains("\nWebsite (main-push, primary) [running]\n"),
            "{table}"
        );
        assert!(
            table.ends_with("\nerrors:\n  Website: 503\n  other: 503\n"),
            "{table}"
        );
        assert_eq!(fingerprint(&snapshot), unnamed);
    }

    #[test]
    fn a_row_without_an_estimate_prints_exactly_what_it_printed_before_the_estimate_existed() {
        let snapshot = snapshot_with_eta(None);
        assert_eq!(
            one_line(&snapshot),
            "00:06:30 running | main-push=0123456 running"
        );
        assert!(!super::snapshot(&snapshot).contains("eta"));
    }

    #[test]
    fn the_estimate_is_not_part_of_the_fingerprint_so_watch_does_not_print_every_tick() {
        let early = snapshot_with_eta(Some(Eta {
            typical_secs: 660,
            elapsed_secs: 10,
        }));
        let later = snapshot_with_eta(Some(Eta {
            typical_secs: 660,
            elapsed_secs: 400,
        }));
        assert_eq!(fingerprint(&early), fingerprint(&later));
        assert_eq!(fingerprint(&early), fingerprint(&snapshot_with_eta(None)));
    }

    /// A github account's pages are on the web host, not the API host its
    /// `base_url` names, and no account has another one's host.
    #[test]
    fn the_origins_are_each_accounts_own() {
        let config = bridgewatch_core::config::parse_str(
            "[accounts.a]\nbase_url = \"https://GitLab.com:443/\"\n\
             [accounts.b]\nbase_url = \"http://git.lan:8080/gitlab\"\n\
             [accounts.c]\nprovider = \"github\"\n\
             [accounts.d]\nprovider = \"github\"\nbase_url = \"https://ghe.example\"\n",
            std::path::Path::new("x.toml"),
        )
        .expect("it parses")
        .config;
        assert_eq!(
            serde_json::to_value(origins(&config)).expect("JSON"),
            serde_json::json!({
                "a": ["https://gitlab.com"],
                "b": ["http://git.lan:8080"],
                "c": ["https://api.github.com", "https://github.com"],
                "d": ["https://ghe.example"],
            })
        );
    }

    /// `watch --json` prints a line for whatever its reader draws: a job, a
    /// step or a child's job that moved under a row whose state did not.
    #[test]
    fn the_json_fingerprint_follows_every_job_and_step_but_not_the_clock() {
        let job = |status: &str, step: &str, duration: f64| {
            serde_json::json!({
                "id": 7, "name": "build", "class": "live", "status": status,
                "duration": duration, "steps": [{ "number": 1, "status": step }]
            })
        };
        let snapshot = |status: &str, step: &str, live: bool, child: &str, secs: u64| {
            serde_json::json!({
                "icon_state": "running", "last_poll": secs, "request_log": [secs], "tokens": [secs],
                "watches": [{ "id": "w", "rows": [{
                    "id": 1, "state": "running", "live": live, "updated_at": secs,
                    "eta": { "typical_secs": 60, "elapsed_secs": secs },
                    "parent_jobs": [job(status, step, secs as f64)],
                    "bridges": [{ "name": "b", "jobs": [{ "id": 8, "status": child }] }]
                }] }]
            })
        };
        let of = |s: serde_json::Value| json_fingerprint(s);
        let first = of(snapshot("running", "in_progress", true, "pending", 1));
        assert_eq!(
            first,
            of(snapshot("running", "in_progress", true, "pending", 2))
        );
        for moved in [
            snapshot("success", "in_progress", true, "pending", 1),
            snapshot("running", "completed", true, "pending", 1),
            snapshot("running", "in_progress", false, "pending", 1),
            snapshot("running", "in_progress", true, "running", 1),
        ] {
            assert_ne!(first, of(moved.clone()), "{moved}");
        }
    }

    #[test]
    fn durations_read_the_way_the_popover_reads_them() {
        assert_eq!(duration(0), "0s");
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(65), "1m 05s");
        assert_eq!(duration(3_725), "1h 02m");
        assert_eq!(approx_duration(45), "~45s");
        assert_eq!(approx_duration(89), "~1m");
        assert_eq!(approx_duration(90), "~2m");
        assert_eq!(approx_duration(3_580), "~1h 00m");
        assert_eq!(approx_duration(3_900), "~1h 05m");
    }

    /// A watch's error, a snapshot's errors and the failures after a deploy
    /// are each printed, and an erroring watch is part of the fingerprint.
    #[test]
    fn errors_and_failures_after_a_deploy_are_printed_and_fingerprinted() {
        let mut snapshot = snapshot_with_eta(None);
        snapshot.errors = vec!["main-push: 503".into()];
        snapshot.watches[0].error = Some("503".into());
        snapshot.watches[0].rows[0].post_deploy_failures = vec!["smoke".into()];
        let table = super::snapshot(&snapshot);
        assert!(table.contains("\nerrors:\n  main-push: 503\n"), "{table}");
        assert!(table.contains("  error: 503\n"), "{table}");
        assert!(table.contains("      after deploy: smoke\n"), "{table}");
        assert!(fingerprint(&snapshot).ends_with("|main-push:err:503"));
    }

    /// Every line the table and the one-line form can print, through one
    /// test, so this binary's copy of each function takes every path.
    #[test]
    fn every_part_of_a_snapshot_is_rendered() {
        let row = |id: u64, extra: serde_json::Value| {
            let mut row = serde_json::json!({
                "id": id, "iid": null, "sha": "0123456789abcdef", "sha7": "0123456",
                "ref": "main", "source": null, "status": "failed", "web_url": null,
                "state": "failed", "deploy": "live", "deploy_marker": null,
                "deploy_failures": [], "failures": [], "warnings": [], "gates": [],
                "post_deploy_failures": [], "sibling_failures": [], "bridges": [],
                "parent_jobs": [], "updated_at": null, "created_at": null, "live": false
            });
            row.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            row
        };
        let bridge = |name: &str, child: Option<u64>, jobs: &[&str], dived: bool| {
            serde_json::json!({
                "name": name, "status": "failed", "verdict": "failed", "verdict_jobs": jobs,
                "child_id": child, "child_url": null, "child_project_id": null,
                "dived": dived, "jobs": [], "bridges": [], "web_url": null
            })
        };
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "icon_state": "failed",
            "watches": [
                {
                    "id": "main", "role": "primary", "icon_state": "failed", "error": "503",
                    "rows": [row(2, serde_json::json!({
                        "source": "push",
                        "deploy_marker": {"name": "deploy", "id": 9, "pipeline_id": 2,
                                          "web_url": null, "started_at": null},
                        "failures": ["test"], "warnings": ["lint"], "gates": ["approve"],
                        "post_deploy_failures": ["smoke"],
                        "bridges": [bridge("trigger:a", Some(3), &["x"], true),
                                    bridge("trigger:b", None, &[], false)]
                    })), row(1, serde_json::json!({}))]
                },
                {"id": "side", "role": "secondary", "icon_state": null, "error": null, "rows": []}
            ],
            "errors": ["main: 503"],
            "last_poll": "2026-01-01T00:06:30Z",
            "request_log": []
        }))
        .expect("a hand-written snapshot deserialises");
        snapshot.watches[0].rows[0].eta = Some(Eta {
            typical_secs: 4000,
            elapsed_secs: 3700,
        });
        let table = super::snapshot(&snapshot);
        for line in [
            "\nmain (primary) [failed]\n",
            "  error: 503\n",
            "  #2 0123456 main [push] failed -> failed (deploy: live)\n",
            "  #1 0123456 main [?] failed",
            "      eta: usually ~1h 07m, 1h 01m in\n",
            "      marker: deploy in pipeline 2\n",
            "child 3 (x)\n",
            "no child [not dived]\n",
            "      failures: test\n",
            "      warnings: lint\n",
            "      gates: approve\n",
            "      after deploy: smoke\n",
            "\nside (secondary)\n  (no pipelines)\n",
            "\nerrors:\n  main: 503\n",
        ] {
            assert!(table.contains(line), "{line:?} in {table}");
        }
        assert_eq!(
            one_line(&snapshot),
            "00:06:30 failed | main=0123456 failed (usually ~1h 07m, 1h 01m in)  side=-"
        );
        assert!(fingerprint(&snapshot).ends_with("|main:err:503"));
        snapshot.watches[0].rows[0].eta = Some(Eta {
            typical_secs: 30,
            elapsed_secs: 42,
        });
        assert!(one_line(&snapshot).contains("(usually ~30s, 42s in)"));
    }
}
