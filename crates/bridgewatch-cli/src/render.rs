// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Human-readable rendering of a [`Snapshot`].

use bridgewatch_core::eta::Eta;
use bridgewatch_core::terminal;
use bridgewatch_core::verdict::{PipelineView, Snapshot, WatchView};

/// The full table `bridgewatch check` prints.
pub fn snapshot(s: &Snapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!("icon: {}\n", s.icon_state));
    for watch in &s.watches {
        out.push_str(&watch_block(watch));
    }
    if !s.errors.is_empty() {
        out.push_str("\nerrors:\n");
        for e in &s.errors {
            out.push_str(&format!("  {}\n", error_line(s, e)));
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
        .and_then(|w| {
            Some(format!(
                "{}: {}",
                terminal::sanitize(w.label()),
                terminal::sanitize(w.error.as_ref()?)
            ))
        })
        .unwrap_or_else(|| terminal::sanitize(error).into_owned())
}

fn list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| terminal::sanitize(value).into_owned())
        .collect::<Vec<_>>()
        .join(", ")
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
        .map(|_| format!("{}, ", terminal::sanitize(&w.id)))
        .unwrap_or_default();
    out.push_str(&format!(
        "\n{} ({id}{role}){icon}\n",
        terminal::sanitize(w.label())
    ));
    if let Some(e) = &w.error {
        out.push_str(&format!("  error: {}\n", terminal::sanitize(e)));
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
    let source = terminal::sanitize(p.source.as_deref().unwrap_or("?"));
    out.push_str(&format!(
        "  #{} {} {} [{source}] {} -> {} (deploy: {})\n",
        p.id,
        terminal::sanitize(&p.sha7),
        terminal::sanitize(&p.ref_name),
        terminal::sanitize(&p.status),
        p.state,
        terminal::sanitize(&p.deploy)
    ));
    if let Some(eta) = &p.eta {
        out.push_str(&format!("      eta: {}\n", eta_text(eta)));
    }
    if let Some(m) = &p.deploy_marker {
        out.push_str(&format!(
            "      marker: {} in pipeline {}\n",
            terminal::sanitize(&m.name),
            m.pipeline_id
        ));
    }
    for b in &p.bridges {
        let child = b
            .child_id
            .map(|c| format!("child {c}"))
            .unwrap_or_else(|| "no child".to_string());
        let detail = if b.verdict_jobs.is_empty() {
            String::new()
        } else {
            format!(" ({})", list(&b.verdict_jobs))
        };
        let dived = if b.dived { "" } else { " [not dived]" };
        out.push_str(&format!(
            "      {:<24} {:<22} {child}{detail}{dived}\n",
            terminal::sanitize(&b.name),
            terminal::sanitize(&b.verdict)
        ));
    }
    if !p.failures.is_empty() {
        out.push_str(&format!("      failures: {}\n", list(&p.failures)));
    }
    if !p.warnings.is_empty() {
        out.push_str(&format!("      warnings: {}\n", list(&p.warnings)));
    }
    if !p.gates.is_empty() {
        out.push_str(&format!("      gates: {}\n", list(&p.gates)));
    }
    if !p.post_deploy_failures.is_empty() {
        out.push_str(&format!(
            "      after deploy: {}\n",
            list(&p.post_deploy_failures)
        ));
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
                    Some(eta) => format!(
                        "{} {} ({})",
                        terminal::sanitize(&r.sha7),
                        r.state,
                        eta_text(eta)
                    ),
                    None => format!("{} {}", terminal::sanitize(&r.sha7), r.state),
                })
                .unwrap_or_else(|| "-".to_string());
            format!("{}={head}", terminal::sanitize(w.label()))
        })
        .collect();
    format!(
        "{} {} | {}",
        s.last_poll.strftime("%H:%M:%S"),
        s.icon_state,
        parts.join("  ")
    )
}

/// One terminal-safe notification line for `bridgewatch watch`.
pub fn notification(kind: &str, title: &str, body: &str) -> String {
    // The default body's second line (the first failing line) joins the first
    // with a `; `, preserving watch's one-line-per-event contract.
    let body = body
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            let line = terminal::sanitize(line);
            if line.is_empty() {
                None
            } else {
                Some(line.into_owned())
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "notify [{}] {} — {}",
        terminal::sanitize(kind),
        terminal::sanitize(title),
        terminal::sanitize(&body)
    )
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
    fn provider_metadata_is_terminal_safe_while_unicode_and_json_stay_raw() {
        let attack = "\x1b[31m\x1b[0m\x1b]8;;https://evil.example\x07\x1b]8;;\x07\
                      \x1b]52;c;Y2xpcGJvYXJk\x07\r\x08\u{0085}\u{202e}\u{2069}\u{200b}\u{feff}\
                      \x1b]52;c;unterminated";
        let poison = |plain: &str| format!("{plain}{attack}");
        let mut snapshot = snapshot_with_eta(None);
        let raw_name = poison("Équipe 東京");
        snapshot.watches[0].name = Some(raw_name.clone());
        let watch_error = poison("watch-error");
        snapshot.watches[0].error = Some(watch_error.clone());
        snapshot.errors = vec![
            format!("main-push: {watch_error}"),
            poison("snapshot-error"),
        ];

        let row = &mut snapshot.watches[0].rows[0];
        row.sha7 = poison("sha");
        row.ref_name = poison("branche-é");
        row.source = Some(poison("workflow"));
        row.status = poison("status");
        row.deploy = poison("deploy");
        row.deploy_marker = Some(
            serde_json::from_value(serde_json::json!({
                "name": poison("marker"), "id": 9, "pipeline_id": 1,
                "web_url": null, "started_at": null
            }))
            .expect("a marker deserialises"),
        );
        row.failures = vec![poison("failure"), "following-failure".into()];
        row.warnings = vec![poison("warning")];
        row.gates = vec![poison("gate")];
        row.post_deploy_failures = vec![poison("after-deploy")];
        row.bridges = serde_json::from_value(serde_json::json!([{
            "name": poison("bridge"), "status": "failed", "verdict": poison("verdict"),
            "verdict_jobs": [poison("job"), "following-job"],
            "child_id": null, "child_url": null,
            "child_project_id": null, "dived": true, "jobs": [], "bridges": [],
            "web_url": null
        }]))
        .expect("a bridge deserialises");

        let table = super::snapshot(&snapshot);
        let line = one_line(&snapshot);
        for expected in [
            "Équipe 東京",
            "watch-error",
            "snapshot-error",
            "sha",
            "branche-é",
            "workflow",
            "status",
            "deploy",
            "marker",
            "bridge",
            "verdict",
            "job",
            "following-job",
            "failure",
            "following-failure",
            "warning",
            "gate",
            "after-deploy",
        ] {
            assert!(table.contains(expected), "{expected:?} in {table}");
        }
        for rendered in [&table, &line] {
            assert!(!rendered.contains('\x1b'), "{rendered:?}");
            assert!(!rendered.contains("evil.example"), "{rendered:?}");
            assert!(!rendered.contains("Y2xpcGJvYXJk"), "{rendered:?}");
            assert!(!rendered.chars().any(|c| matches!(
                c,
                '\x08'
                    | '\r'
                    | '\u{0085}'
                    | '\u{202e}'
                    | '\u{2069}'
                    | '\u{200b}'
                    | '\u{feff}'
            )));
        }

        let json = serde_json::to_value(&snapshot).expect("a snapshot serialises");
        assert_eq!(json["watches"][0]["name"].as_str(), Some(raw_name.as_str()));
    }

    #[test]
    fn notification_text_is_neutralized_and_remains_one_line() {
        let attack = "\x1b]52;c;Y2xpcGJvYXJk\x07\r\u{202e}\u{200b}";
        let rendered = notification(
            "blocking_failure",
            &format!("Déploiement{attack}"),
            &format!("failed\x1b]52;c;unterminated\njob 東京{attack}"),
        );
        assert_eq!(
            rendered,
            "notify [blocking_failure] Déploiement — failed; job 東京"
        );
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
