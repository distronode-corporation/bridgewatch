// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! What a lane is: a trigger job, its child pipeline and the jobs in it, over every
//! status there is. A lane is green only when everything in it that has not passed is
//! taken out by the user's own rules. What failed comes before what still runs, and a
//! status that is not known is never green.
//!
//! ⛔ The answers are written out, and none comes from the code under test.

use bridgewatch_core::config::{Watch, WatchRules, parse_str};
use bridgewatch_core::model::PipelineDetail;
use bridgewatch_core::verdict::{DetailSource, PipelineView, evaluate_pipeline};
use serde_json::{Value, json};

/// One GitLab watch with a `deploy` marker and these `[watches.jobs]`.
fn watch(jobs: &str) -> (Watch, WatchRules) {
    watch_that_dives(jobs, "")
}

/// The same with these settings under `dive`.
fn watch_that_dives(jobs: &str, dive: &str) -> (Watch, WatchRules) {
    let raw = format!(
        r#"
        [accounts.gl]
        token = {{ env = "T" }}
        [[watches]]
        id = "x"
        account = "gl"
        project = 1
        deploy_markers = ["deploy"]
        jobs = {{ {jobs} }}
        dive = {{ {dive} }}
        "#
    );
    let loaded = parse_str(&raw, std::path::Path::new("t.toml")).expect("parses");
    let watch = loaded.config.watches[0].clone();
    let rules = WatchRules::compile(&watch).expect("compiles");
    (watch, rules)
}

fn view(detail: Value, source: DetailSource, (watch, rules): &(Watch, WatchRules)) -> PipelineView {
    let detail: PipelineDetail = serde_json::from_value(detail).expect("a pipeline detail");
    evaluate_pipeline(&detail, source, watch, rules, None).0
}

fn job(id: u64, name: &str, status: &str) -> Value {
    json!({ "id": id, "name": name, "status": status, "started_at": "2026-12-01T10:00:00Z" })
}

fn trigger(id: u64, name: &str, status: &str, child: (u64, &str)) -> Value {
    json!({
        "id": id, "name": name, "status": status,
        "downstream_pipeline": { "id": child.0, "status": child.1 }
    })
}

/// Every status there is, a word GitLab may add one day among them, under the names
/// the table has for them.
const STATUSES: [(&str, &[&str]); 7] = [
    (
        "live",
        &[
            "created",
            "waiting_for_resource",
            "preparing",
            "pending",
            "running",
            "canceling",
            "scheduled",
            "waiting_for_callback",
        ],
    ),
    ("success", &["success"]),
    ("failed", &["failed"]),
    ("canceled", &["canceled"]),
    ("skipped", &["skipped"]),
    ("manual", &["manual"]),
    ("neutral", &["neutral"]),
];

/// What a letter of the table says, for a row without a deploy and for one with a
/// deploy in the parent.
struct Said {
    alone: &'static str,
    /// The deploy started after everything in the lane.
    deploy_last: &'static str,
    /// The deploy started before it.
    deploy_first: &'static str,
    /// Whether the row still moves.
    live: bool,
}

/// A deploy stays `deployed` beside a lane that runs, waits or was cancelled, and never
/// beside one that failed or is not known. Beside one that runs and is `yet_to_read`
/// the row still runs: that one may hold a deploy of its own.
///
/// A small letter: the trigger job may fail, so what failed in its child is a warning.
/// A job that started after the deploy is a post-deploy failure all the same.
fn said(letter: char, yet_to_read: bool) -> Said {
    const AMBER: &str = "deployed_with_failure";
    let (alone, deploy_last, deploy_first, live) = match letter {
        'R' | 'Q' if yet_to_read => ("running", "running", "running", true),
        'G' => ("succeeded_no_deploy", "deployed", "deployed", false),
        'g' => ("succeeded_no_deploy", "deployed", AMBER, false),
        'W' => ("parked_gate", "deployed", "deployed", false),
        'w' => ("parked_gate", "deployed", AMBER, false),
        'C' => ("canceled", "deployed", "deployed", false),
        'R' => ("running", "deployed", "deployed", true),
        'r' => ("running", "deployed", AMBER, true),
        // Something runs, and something else has a status that is not known.
        'Q' => ("running", "unknown", "unknown", true),
        'q' => ("running", "unknown", AMBER, true),
        '?' => ("unknown", "unknown", "unknown", false),
        'u' => ("unknown", "unknown", AMBER, false),
        'F' => ("failed", AMBER, AMBER, false),
        // Failed, and it still moves.
        'f' => ("failed", AMBER, AMBER, true),
        other => panic!("no such letter: {other}"),
    };
    Said {
        alone,
        deploy_last,
        deploy_first,
        live,
    }
}

/// What the child holds: its jobs with their status, `None` when they were not read,
/// and the rule for one of them.
type Jobs = (
    &'static str,
    Option<&'static [(&'static str, &'static str)]>,
    &'static str,
);

const NOT_READ: Jobs = ("its jobs not read yet", None, "");
/// The same, and `dive.exclude` names the trigger job, so they never are.
const NEVER_READ: Jobs = ("its jobs never read", None, "");
const NONE: Jobs = ("no job", Some(&[]), "");
const PASSED: Jobs = ("all passed", Some(&[("build", "success")]), "");
const MAY_FAIL: Jobs = (
    "one failed that may",
    Some(&[("build", "success"), ("may fail", "failed")]),
    "",
);
const STOPPED: Jobs = (
    "one cancelled",
    Some(&[("build", "success"), ("extra", "canceled")]),
    "",
);
const IGNORED: Jobs = (
    "the failed one ignored",
    Some(&[("build", "success"), ("lint", "failed")]),
    r#""lint" = "ignore""#,
);
const WARNING: Jobs = (
    "the failed one a warning",
    Some(&[("build", "success"), ("lint", "failed")]),
    r#""lint" = "warning""#,
);
const FAILED: Jobs = (
    "one failed",
    Some(&[("build", "success"), ("lint", "failed")]),
    "",
);
const FAILED_RUNNING: Jobs = (
    "one failed, one runs",
    Some(&[("lint", "failed"), ("build", "running")]),
    "",
);
const ONE_OF_TWO: Jobs = (
    "one of two failed ones ignored",
    Some(&[("lint", "failed"), ("unit", "failed")]),
    r#""lint" = "ignore""#,
);
const LEFT_CREATED: Jobs = (
    "one left at created",
    Some(&[("build", "success"), ("extra", "created")]),
    "",
);
/// In a child that had ended, or waited for a person, when it was asked: somebody has
/// started this one before the jobs were read, so the child runs.
const ONE_RUNS: Jobs = (
    "one runs",
    Some(&[("build", "success"), ("extra", "running")]),
    "",
);
const WAITS: Jobs = (
    "one waits for a person",
    Some(&[("build", "success"), ("approve", "manual")]),
    "",
);
const WAITS_IGNORED: Jobs = (
    "the waiting one ignored",
    Some(&[("build", "success"), ("odd", "manual")]),
    r#""odd" = "ignore""#,
);
const NEUTRAL_IGNORED: Jobs = (
    "the unknown one ignored",
    Some(&[("build", "success"), ("odd", "neutral")]),
    r#""odd" = "ignore""#,
);
const STOPPED_IGNORED: Jobs = (
    "the cancelled one ignored",
    Some(&[("build", "success"), ("odd", "canceled")]),
    r#""odd" = "ignore""#,
);
const NEUTRAL: Jobs = (
    "one not known",
    Some(&[("build", "success"), ("scan", "neutral")]),
    "",
);
const IGNORED_NEUTRAL: Jobs = (
    "the failed one ignored, one not known",
    Some(&[("lint", "failed"), ("scan", "neutral")]),
    r#""lint" = "ignore""#,
);

/// The user's rule for the trigger job itself.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rule {
    None,
    /// `"ci" = "warning"`.
    Warning,
    /// `allow_failure: true` in the pipeline's own file.
    AllowFailure,
    /// `"ci" = "ignore"`.
    Ignore,
}

/// The table. A block is the answers for some lists of jobs under some rules. Its
/// lines are the child's status and its columns the trigger job's, both in the order
/// of [`STATUSES`]: live, success, failed, canceled, skipped, manual, neutral.
type Block = (&'static [Rule], &'static [Jobs], [&'static str; 7]);

const MAY: &[Rule] = &[Rule::Warning, Rule::AllowFailure];
const NO_RULE: &[Rule] = &[Rule::None];

#[rustfmt::skip] // one status of the child, one line
const TABLE: [Block; 23] = [
    (NO_RULE, &[NOT_READ, NEVER_READ, NONE, PASSED, MAY_FAIL, STOPPED, LEFT_CREATED], [
        "RRfRRRQ", // live
        "RGFCGW?", // success
        "fFFFFFF", // failed
        "RCFCGW?", // canceled
        "RCFCGW?", // skipped
        "WWFCGW?", // manual
        "Q?F????", // neutral
    ]),
    (NO_RULE, &[IGNORED, WARNING], [
        "RRfRRRQ", // live
        "RGFCGW?", // success
        "RGGCGW?", // failed
        "RCFCGW?", // canceled
        "RCFCGW?", // skipped
        "WWFCGW?", // manual
        "Q?F????", // neutral
    ]),
    (NO_RULE, &[FAILED_RUNNING], [
        "fffffff", // live
        "fffffff", // success
        "fffffff", // failed
        "fffffff", // canceled
        "fffffff", // skipped
        "fffffff", // manual
        "fffffff", // neutral
    ]),
    (NO_RULE, &[FAILED, ONE_OF_TWO], [
        "fffffff", // live
        "fFFFFFF", // success
        "fFFFFFF", // failed
        "fFFFFFF", // canceled
        "fFFFFFF", // skipped
        "fFFFFFF", // manual
        "fFFFFFF", // neutral
    ]),
    (NO_RULE, &[ONE_RUNS], [
        "RRfRRRQ", // live
        "RRfRRRQ", // success
        "fffffff", // failed
        "RRfRRRQ", // canceled
        "RRfRRRQ", // skipped
        "RRfRRRQ", // manual
        "QQfQQQQ", // neutral
    ]),
    (NO_RULE, &[WAITS], [
        "WWFCWW?", // live
        "WGFCGW?", // success
        "fFFFFFF", // failed
        "WCFCGW?", // canceled
        "WCFCGW?", // skipped
        "WWFCGW?", // manual
        "??F????", // neutral
    ]),
    (NO_RULE, &[WAITS_IGNORED], [
        "RRfRRRQ", // live
        "RGFCGW?", // success
        "fFFFFFF", // failed
        "RCFCGW?", // canceled
        "RCFCGW?", // skipped
        "RGFCGW?", // manual
        "Q?F????", // neutral
    ]),
    (NO_RULE, &[NEUTRAL_IGNORED], [
        "RRfRRRQ", // live
        "RGFCGW?", // success
        "fFFFFFF", // failed
        "RCFCGW?", // canceled
        "RCFCGW?", // skipped
        "WWFCGW?", // manual
        "RGFCGWG", // neutral
    ]),
    (NO_RULE, &[STOPPED_IGNORED], [
        "RRfRRRQ", // live
        "RGFCGW?", // success
        "fFFFFFF", // failed
        "RGFCGW?", // canceled
        "RCFCGW?", // skipped
        "WWFCGW?", // manual
        "Q?F????", // neutral
    ]),
    (NO_RULE, &[NEUTRAL], [
        "QQfQQQQ", // live
        "Q?F????", // success
        "fFFFFFF", // failed
        "Q?F????", // canceled
        "Q?F????", // skipped
        "??F????", // manual
        "Q?F????", // neutral
    ]),
    (NO_RULE, &[IGNORED_NEUTRAL], [
        "QQfQQQQ", // live
        "Q?F????", // success
        "Q?F????", // failed
        "Q?F????", // canceled
        "Q?F????", // skipped
        "??F????", // manual
        "Q?F????", // neutral
    ]),
    (MAY, &[NOT_READ, NEVER_READ, NONE, PASSED, MAY_FAIL, STOPPED, LEFT_CREATED], [
        "RRRRRRQ", // live
        "RGGCGW?", // success
        "fFGFFFF", // failed
        "RCGCGW?", // canceled
        "RCGCGW?", // skipped
        "WWWCGW?", // manual
        "Q??????", // neutral
    ]),
    (MAY, &[IGNORED, WARNING], [
        "RRRRRRQ", // live
        "RGGCGW?", // success
        "RGGCGW?", // failed
        "RCGCGW?", // canceled
        "RCGCGW?", // skipped
        "WWWCGW?", // manual
        "Q??????", // neutral
    ]),
    (MAY, &[FAILED_RUNNING], [
        "ffrffff", // live
        "ffrffff", // success
        "ffrffff", // failed
        "ffrffff", // canceled
        "ffrffff", // skipped
        "ffrffff", // manual
        "ffqffff", // neutral
    ]),
    (MAY, &[FAILED, ONE_OF_TWO], [
        "ffrffff", // live
        "fFgFFFF", // success
        "fFgFFFF", // failed
        "fFgFFFF", // canceled
        "fFgFFFF", // skipped
        "fFwFFFF", // manual
        "fFuFFFF", // neutral
    ]),
    (MAY, &[ONE_RUNS], [
        "RRRRRRQ", // live
        "RRRRRRQ", // success
        "ffRffff", // failed
        "RRRRRRQ", // canceled
        "RRRRRRQ", // skipped
        "RRRRRRQ", // manual
        "QQQQQQQ", // neutral
    ]),
    (MAY, &[WAITS], [
        "WWWCWW?", // live
        "WGGCGW?", // success
        "fFGFFFF", // failed
        "WCGCGW?", // canceled
        "WCGCGW?", // skipped
        "WWWCGW?", // manual
        "???????", // neutral
    ]),
    (MAY, &[WAITS_IGNORED], [
        "RRRRRRQ", // live
        "RGGCGW?", // success
        "fFGFFFF", // failed
        "RCGCGW?", // canceled
        "RCGCGW?", // skipped
        "RGGCGW?", // manual
        "Q??????", // neutral
    ]),
    (MAY, &[NEUTRAL_IGNORED], [
        "RRRRRRQ", // live
        "RGGCGW?", // success
        "fFGFFFF", // failed
        "RCGCGW?", // canceled
        "RCGCGW?", // skipped
        "WWWCGW?", // manual
        "RGGCGWG", // neutral
    ]),
    (MAY, &[STOPPED_IGNORED], [
        "RRRRRRQ", // live
        "RGGCGW?", // success
        "fFGFFFF", // failed
        "RGGCGW?", // canceled
        "RCGCGW?", // skipped
        "WWWCGW?", // manual
        "Q??????", // neutral
    ]),
    (MAY, &[NEUTRAL], [
        "QQQQQQQ", // live
        "Q??????", // success
        "fF?FFFF", // failed
        "Q??????", // canceled
        "Q??????", // skipped
        "???????", // manual
        "Q??????", // neutral
    ]),
    (MAY, &[IGNORED_NEUTRAL], [
        "QQQQQQQ", // live
        "Q??????", // success
        "Q??????", // failed
        "Q??????", // canceled
        "Q??????", // skipped
        "???????", // manual
        "Q??????", // neutral
    ]),
    (&[Rule::Ignore], &[
        NOT_READ, NEVER_READ, NONE, PASSED, IGNORED, WARNING, FAILED, MAY_FAIL,
        FAILED_RUNNING, LEFT_CREATED, ONE_RUNS, WAITS, WAITS_IGNORED, NEUTRAL_IGNORED,
        STOPPED, STOPPED_IGNORED, NEUTRAL, IGNORED_NEUTRAL, ONE_OF_TWO,
    ], [
        "GGGCGGG", // live
        "GGGCGGG", // success
        "GGGCGGG", // failed
        "GGGCGGG", // canceled
        "GGGCGGG", // skipped
        "GGGCGGG", // manual
        "GGGCGGG", // neutral
    ]),
];

#[test]
fn every_lane_by_its_trigger_job_its_child_and_its_jobs() {
    let mut cells = 0;
    let mut wrong = Vec::new();
    for (rules, lists, answers) in TABLE {
        for (rule, (what, jobs, job_rule)) in
            rules.iter().flat_map(|r| lists.iter().map(move |l| (r, l)))
        {
            let own_rule = match rule {
                Rule::Warning => r#""ci" = "warning""#,
                Rule::Ignore => r#""ci" = "ignore""#,
                Rule::None | Rule::AllowFailure => "",
            };
            let between = if own_rule.is_empty() || job_rule.is_empty() {
                ""
            } else {
                ", "
            };
            let never = *what == NEVER_READ.0;
            let dive = if never { r#"exclude = ["ci"]"# } else { "" };
            let watch = watch_that_dives(&format!("{own_rule}{between}{job_rule}"), dive);
            for ((_, children), line) in STATUSES.iter().zip(answers) {
                for ((column, triggers), letter) in STATUSES.iter().zip(line.chars()) {
                    let said = said(letter, jobs.is_none() && !never);
                    for (child, trigger) in children
                        .iter()
                        .flat_map(|c| triggers.iter().map(move |t| (c, t)))
                    {
                        for (deploy, state) in [
                            (None, said.alone),
                            (Some("10:30"), said.deploy_last),
                            (Some("09:30"), said.deploy_first),
                        ] {
                            let cell = format!(
                                "{rule:?}, {what}: trigger {trigger}, child {child}, deploy {deploy:?}"
                            );
                            let view = view(
                                lane(*rule, *jobs, trigger, child, column, deploy),
                                DetailSource::Fetched,
                                &watch,
                            );
                            // Whether the row is live, and whether it names a failure.
                            let want = (state, said.live, "fF".contains(letter));
                            let failed = !view.failures.is_empty();
                            let got = (view.state.as_str(), view.live, failed);
                            if got != want {
                                wrong.push(format!("{cell}: {got:?}, and not {want:?}"));
                            }
                            cells += 1;
                        }
                    }
                }
            }
        }
    }
    let some = &wrong[..wrong.len().min(40)];
    assert!(wrong.is_empty(), "{} of {cells}: {some:#?}", wrong.len());
    // 14 by 14 statuses, without a deploy and with one after or before the lane, for
    // every list under every rule.
    assert_eq!(cells, 14 * 14 * 3 * 19 * 4);
}

/// A push with a job that passed, or that and a deploy, beside the trigger job `ci`.
/// The push has the status GitLab gives it from `ci`. `deploy` is when the deploy
/// started, and everything in the child started at 10:00.
fn lane(
    rule: Rule,
    jobs: Option<&[(&str, &str)]>,
    status: &str,
    child: &str,
    column: &str,
    deploy: Option<&str>,
) -> Value {
    let own = match column {
        "live" => "running",
        "skipped" => "success",
        "failed" if rule == Rule::AllowFailure => "success",
        column => column,
    };
    let mut here = vec![job(10, "build", "success")];
    if let Some(time) = deploy {
        let mut deploy = job(11, "deploy", "success");
        deploy["started_at"] = format!("2026-12-01T{time}:00Z").into();
        here.push(deploy);
    }
    let mut ci = trigger(100, "ci", status, (2, child));
    ci["allow_failure"] = (rule == Rule::AllowFailure).into();
    let mut detail = json!({
        "pipeline": { "id": 1, "ref": "main", "status": own, "sha": "abc" },
        "jobs": here, "bridges": [ci], "child_jobs": {}
    });
    if let Some(jobs) = jobs {
        let jobs = jobs.iter().zip(20_u64..).map(|((name, status), id)| {
            let mut job = job(id, name, status);
            job["allow_failure"] = (*name == "may fail").into();
            job
        });
        detail["child_jobs"] = json!({ "2": jobs.collect::<Vec<_>>() });
        // Its trigger jobs were read too, and there are none.
        detail["child_bridges"] = json!({ "2": [] });
    }
    detail
}

/// What a lane failed with, for the table below. The child `ci` holds "build", which
/// passed, and what the row names: a job with its status, or its own trigger job
/// "slow" with the jobs of the pipeline that one started.
#[derive(Default)]
struct Failed {
    jobs: &'static [(&'static str, &'static str)],
    slow: Option<&'static [(&'static str, &'static str)]>,
}

/// A push whose trigger job and child both say that they failed. `deploy` is the
/// marker: nowhere, in the child, or in a pipeline that the child started.
fn failed_lane(failed: &Failed, deploy: &str) -> Value {
    let list = |from: u64, jobs: &[(&str, &str)]| -> Vec<Value> {
        let jobs = jobs.iter().zip(from..);
        jobs.map(|((name, status), id)| {
            let mut job = job(id, name, status);
            job["allow_failure"] = (*name == "may fail").into();
            job
        })
        .collect()
    };
    let mut child = list(20, failed.jobs);
    let mut below = Vec::new();
    let mut jobs = json!({});
    if let Some(slow) = failed.slow {
        below.push(trigger(200, "slow", "failed", (3, "failed")));
        jobs["3"] = list(30, slow).into();
    }
    match deploy {
        "child" => child.push(job(29, "deploy", "success")),
        "below" => {
            below.push(trigger(201, "ship", "success", (4, "success")));
            jobs["4"] = json!([job(40, "deploy", "success")]);
        }
        _ => {}
    }
    jobs["2"] = child.into();
    json!({
        "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
        "jobs": [job(10, "build", "success")],
        "bridges": [trigger(100, "ci", "failed", (2, "failed"))],
        "child_jobs": jobs,
        "child_bridges": { "2": below, "3": [], "4": [] }
    })
}

/// ⛔ A trigger job that waits for its child fails because the child did. It is green
/// only when the user took out every job and trigger job that failed in there, at
/// every level that was read, and one of them is why the child failed. Then nothing is
/// named as a failure either, so no alarm is raised. A deploy in that lane makes no
/// difference to this, wherever it is.
#[test]
fn a_trigger_job_that_failed_with_its_child_is_green_only_when_all_that_failed_is_taken_out() {
    const OUT: &str = r#""lint" = "ignore""#;
    const BOTH: &str = r#""lint" = "ignore", "slow" = "ignore""#;
    const LINT: &[(&str, &str)] = &[("build", "success"), ("lint", "failed")];
    let jobs = |jobs| Failed { jobs, slow: None };
    let slow = |jobs, slow| Failed {
        jobs,
        slow: Some(slow),
    };
    let green: &[&str] = &[];
    for (what, failed, rules, names) in [
        ("ignored", jobs(LINT), OUT, green),
        ("a warning", jobs(LINT), r#""lint" = "warning""#, green),
        ("not taken out", jobs(LINT), "", &["lint"]),
        (
            "two, one of them taken out",
            jobs(&[("lint", "failed"), ("unit", "failed")]),
            OUT,
            &["unit"],
        ),
        // No failed job is why.
        ("no job at all", jobs(&[]), OUT, &["ci"]),
        ("all passed", jobs(&[("lint", "success")]), OUT, &["ci"]),
        (
            "one that may",
            jobs(&[("may fail", "failed")]),
            OUT,
            &["ci"],
        ),
        (
            "one that may, ignored",
            jobs(&[("may fail", "failed")]),
            r#""may fail" = "ignore""#,
            &["ci"],
        ),
        // Its own trigger jobs.
        ("a trigger job too", slow(LINT, &[]), OUT, &["slow"]),
        ("a trigger job alone", slow(&[], &[]), OUT, &["slow"]),
        ("both ignored", slow(LINT, &[]), BOTH, green),
        ("both, one deeper", slow(LINT, LINT), OUT, green),
        (
            "one deeper, not all",
            slow(LINT, &[("lint", "failed"), ("unit", "failed")]),
            OUT,
            &["unit"],
        ),
        // A status that is not known may be one that says "failed".
        (
            "one not known",
            jobs(&[("lint", "failed"), ("scan", "neutral")]),
            OUT,
            &["ci"],
        ),
        (
            "one not known, one deeper",
            slow(LINT, &[("lint", "failed"), ("scan", "neutral")]),
            OUT,
            &["ci", "slow"],
        ),
    ] {
        let watch = watch(rules);
        for deploy in ["nowhere", "child", "below"] {
            let view = view(failed_lane(&failed, deploy), DetailSource::Fetched, &watch);
            let state = match (names.is_empty(), deploy) {
                (true, "nowhere") => "succeeded_no_deploy",
                (true, _) => "deployed",
                (false, "nowhere") => "failed",
                (false, _) => "deployed_with_failure",
            };
            let row = format!("{what}, deploy {deploy}");
            assert_eq!(view.state.as_str(), state, "{row}: {view:#?}");
            let named = |all: &[String]| all.iter().all(|n| names.contains(&n.as_str()));
            assert!(named(&view.failures), "{row}: {:?}", view.failures);
            assert_eq!(view.failures.is_empty(), names.is_empty(), "{row}");
            assert!(named(&view.deploy_failures), "{row}");
            assert!(
                view.sibling_failures.is_empty() || deploy == "nowhere",
                "{row}"
            );
        }
    }
}

/// ⛔ What was not read excuses nothing. Without the child's jobs the lane has failed.
/// Without its trigger jobs, or on a tick that did not read all of the row, it is not
/// known: never green, and no alarm for a request that failed.
#[test]
fn a_list_that_was_not_read_excuses_no_failure() {
    let watch = watch(r#""lint" = "ignore""#);
    let failed = Failed {
        jobs: &[("lint", "failed")],
        slow: None,
    };
    for (trigger, deploy) in [
        ("failed", "nowhere"),
        ("success", "nowhere"),
        ("failed", "child"),
        ("success", "child"),
    ] {
        let row = format!("trigger {trigger}, deploy {deploy}");
        let mut whole = failed_lane(&failed, deploy);
        whole["bridges"][0]["status"] = trigger.into();
        whole["pipeline"]["status"] = trigger.into();
        let read = |detail: &Value, source| {
            let view = view(detail.clone(), source, &watch);
            assert!(!view.live, "{row}");
            (view.state.as_str(), view.failures.len(), view.incomplete)
        };
        let green = if deploy == "child" {
            "deployed"
        } else {
            "succeeded_no_deploy"
        };
        assert_eq!(
            read(&whole, DetailSource::Fetched),
            (green, 0, false),
            "{row}"
        );
        for source in [DetailSource::Partial, DetailSource::Stale] {
            assert_eq!(read(&whole, source), ("unknown", 0, true), "{row}");
        }

        let mut no_triggers = whole.clone();
        no_triggers["child_bridges"] = json!({});
        let unread = read(&no_triggers, DetailSource::Fetched);
        assert_eq!(unread, ("unknown", 0, true), "{row}");

        let mut no_jobs = whole;
        no_jobs["child_jobs"] = json!({});
        let unread = read(&no_jobs, DetailSource::Fetched);
        assert_eq!(unread, ("failed", 1, false), "{row}");
    }
}

/// ⛔ A deploy waits for a child that runs and that bridgewatch will still read, because
/// there may be another deploy in it. It does not wait for one that the settings never
/// let it read: that would hold the deploy back until the child ends.
#[test]
fn only_a_child_that_will_be_read_holds_a_deploy_back() {
    for (dive, trigger, state) in [
        ("", "success", "running"),
        ("", "canceled", "running"),
        (r#"only_when = "success""#, "success", "running"),
        // The trigger job has ended, and not in the status the settings ask for.
        (r#"only_when = "success""#, "canceled", "deployed"),
        (r#"only_when = "failed""#, "success", "deployed"),
        (r#"exclude = ["ci"]"#, "success", "deployed"),
        (r#"bridges = """#, "success", "deployed"),
    ] {
        let detail = lane(Rule::None, None, trigger, "running", trigger, Some("09:30"));
        let watch = watch_that_dives("", dive);
        let view = view(detail, DetailSource::Fetched, &watch);
        let row = format!("{dive:?}, trigger {trigger}");
        assert_eq!((view.state.as_str(), view.live), (state, true), "{row}");
    }

    // One level deeper: the child's own trigger job failed and may, and what it started
    // still runs. Its jobs are out of reach with `dive.depth = 1`, where only the child's
    // failed trigger jobs are asked for.
    for (depth, state) in [(1, "deployed"), (2, "running")] {
        let mut slow = trigger(200, "slow", "failed", (3, "running"));
        slow["allow_failure"] = true.into();
        let detail = json!({
            "pipeline": { "id": 1, "ref": "main", "status": "failed", "sha": "abc" },
            "jobs": [job(10, "build", "success"), job(11, "deploy", "success")],
            "bridges": [trigger(100, "ci", "failed", (2, "failed"))],
            "child_jobs": { "2": [job(20, "lint", "failed")] },
            "child_bridges": { "2": [slow] }
        });
        let watch = watch_that_dives(r#""lint" = "ignore""#, &format!("depth = {depth}"));
        let view = view(detail, DetailSource::Fetched, &watch);
        assert_eq!((view.state.as_str(), view.live), (state, true), "{depth}");
    }
}

/// The row's own pipeline by the same rule: one that waits for a person is not green
/// when every job on its list has passed, only when the one that waits is ignored.
#[test]
fn a_pipeline_that_waits_for_a_person_is_parked_whatever_its_list_shows() {
    let watch = watch(r#""odd" = "ignore""#);
    for (jobs, state) in [
        (vec![], "parked_gate"),
        (vec![job(10, "build", "success")], "parked_gate"),
        (
            vec![job(10, "build", "success"), job(11, "odd", "success")],
            "parked_gate",
        ),
        (
            vec![job(10, "build", "success"), job(11, "odd", "manual")],
            "succeeded_no_deploy",
        ),
    ] {
        let detail = json!({
            "pipeline": { "id": 1, "ref": "main", "status": "manual", "sha": "abc" },
            "jobs": jobs, "bridges": [], "child_jobs": {}
        });
        let view = view(detail, DetailSource::Fetched, &watch);
        assert_eq!(view.state.as_str(), state, "{jobs:?}");
        assert!(!view.live, "{jobs:?}");
    }
}
