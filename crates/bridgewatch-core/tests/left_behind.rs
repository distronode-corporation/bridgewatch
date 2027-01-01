// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! A job that is still `created` although its pipeline has ended, or stands at a manual
//! job. It needs a manual job that nobody started, and GitLab leaves it like that for
//! good. It does not run, and when it is the deploy, there was none.

use bridgewatch_core::config::{WatchRules, parse_str};
use bridgewatch_core::model::PipelineDetail;
use bridgewatch_core::verdict::{DetailSource, evaluate_pipeline};
use serde_json::{Value, json};

/// What waits for a person in the pipeline that has the `created` job.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Beside {
    Nothing,
    Job,
    Trigger,
}

/// Where the `created` job is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// On the row's own list.
    Row,
    /// In a child whose trigger job has no `strategy: depend`: that one and the parent are
    /// green already.
    Child,
    /// In a child whose trigger job waits for it, and runs for as long as the child stands.
    AwaitedChild,
}

/// The state of a row with a `created` job in `place`, whose pipeline says `own`, and
/// whether it is live.
fn state(own: &str, place: Place, beside: Beside, marker: bool) -> (String, bool) {
    let first = match own {
        "failed" | "canceled" | "running" => own,
        _ => "success",
    };
    let job = |id: u64, name: &str, status: &str| json!({"id": id, "name": name, "status": status});
    let mut approve = job(3, "approve", "manual");
    approve["allow_failure"] = json!(own != "manual");
    let mut jobs = vec![job(1, "build", first), job(2, "deploy", "created")];
    let mut triggers = Vec::new();
    match beside {
        Beside::Nothing => {}
        Beside::Job => jobs.push(approve),
        Beside::Trigger => triggers.push(approve),
    }
    let parent = |status: &str| json!({"id": 10, "status": status});
    let under = |trigger: &str| {
        json!({
            "pipeline": parent(trigger), "jobs": [],
            "bridges": [{
                "id": 4, "name": "trigger:app", "status": trigger,
                "downstream_pipeline": {"id": 20, "status": own},
            }],
            "child_jobs": {"20": jobs}, "child_bridges": {"20": triggers},
        })
    };
    let detail = match place {
        Place::Row => json!({
            "pipeline": parent(own), "jobs": jobs, "bridges": triggers, "child_jobs": {},
        }),
        Place::Child => under("success"),
        Place::AwaitedChild => under("running"),
    };
    let marker = match marker {
        true => "deploy_markers = [\"deploy\"]",
        false => "",
    };
    judge(detail, marker)
}

/// The state of this pipeline under these settings of its watch, and whether it is live.
fn judge(detail: Value, settings: &str) -> (String, bool) {
    let detail: PipelineDetail = serde_json::from_value(detail).expect("a pipeline");
    let raw = format!(
        "[accounts.gl]\ntoken = {{ env = \"T\" }}\n\
         [[watches]]\nid = \"x\"\naccount = \"gl\"\nproject = 1\n{settings}\n"
    );
    let config = parse_str(&raw, std::path::Path::new("t.toml")).expect("parses");
    let watch = &config.config.watches[0];
    let rules = WatchRules::compile(watch).expect("compiles");
    let (row, _) = evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None);
    (row.state.to_string(), row.live)
}

/// ⛔ Every line is a pipeline, with the state of its row: first when the job that is left
/// is an ordinary one, then when it is the deploy. Each time with nothing that waits for a
/// person beside it, with a manual job, and with a manual trigger job.
#[test]
fn a_job_that_is_left_created_is_not_on_its_way() {
    const NONE: &str = "succeeded_no_deploy";
    const GATE: &str = "parked_gate";
    let table = [
        (
            Place::Row,
            "success",
            [NONE, GATE, GATE],
            ["canceled", GATE, GATE],
        ),
        // It says itself that it waits for a person, also when no job on the list does.
        (Place::Row, "manual", [GATE; 3], [GATE; 3]),
        (Place::Row, "failed", ["failed"; 3], ["failed"; 3]),
        (Place::Row, "canceled", ["canceled"; 3], ["canceled"; 3]),
        // It may still start here.
        (Place::Row, "running", ["running"; 3], ["running"; 3]),
        // A child that has passed does not park the row with an optional manual job, only
        // with a manual trigger job. It does when the deploy waits for that job: there
        // was none.
        (
            Place::Child,
            "success",
            [NONE, NONE, GATE],
            ["canceled", GATE, GATE],
        ),
        (Place::Child, "manual", [GATE; 3], [GATE; 3]),
        (Place::Child, "failed", ["failed"; 3], ["failed"; 3]),
        (Place::Child, "canceled", ["canceled"; 3], ["canceled"; 3]),
        (Place::Child, "running", ["running"; 3], ["running"; 3]),
        // The trigger job runs on over it, and so does the parent: for nothing.
        (Place::AwaitedChild, "manual", [GATE; 3], [GATE; 3]),
    ];
    let mut wrong = Vec::new();
    for (place, own, ordinary, deploy) in table {
        for (marker, states) in [(false, ordinary), (true, deploy)] {
            let waits = [Beside::Nothing, Beside::Job, Beside::Trigger];
            for (beside, expected) in waits.into_iter().zip(states) {
                let got = state(own, place, beside, marker);
                let expected = (expected.to_string(), expected == "running");
                if got != expected {
                    wrong.push(format!(
                        "{place:?}, {own}, the deploy {marker}, beside it {beside:?}: \
                         {got:?}, not {expected:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Where the second deploy is: on the row's own list, in a child, or in the child of one.
/// With the status of the trigger job over it, when there is one.
#[derive(Debug, Clone, Copy)]
enum Second {
    Row,
    Child(&'static str),
    Grandchild(&'static str),
}

/// The row of a pipeline that has deployed `staging`. The pipeline that `second` names
/// said `own`, and after that its lists were read: `approve`, a job or a trigger job, an
/// unrelated delayed job, and `production` behind them.
fn staging_is_out(
    second: Second,
    own: &str,
    (approve, a_job): (&str, bool),
    delayed: Option<&str>,
    production: &str,
) -> (String, bool) {
    let job = |id: u64, name: &str, status: &str| json!({"id": id, "name": name, "status": status});
    let over = |id: u64, trigger: &str, child: u64, status: &str| {
        let mut over = job(id, "trigger:app", trigger);
        over["downstream_pipeline"] = json!({"id": child, "status": status});
        over
    };
    let staging = job(1, "deploy:staging", "success");
    let mut jobs = vec![job(6, "deploy:production", production)];
    let mut triggers = Vec::new();
    match a_job {
        true => jobs.push(job(5, "approve", approve)),
        false => triggers.push(job(5, "approve", approve)),
    }
    jobs.extend(delayed.map(|status| job(7, "clean up", status)));
    let detail = match second {
        Second::Row => {
            jobs.push(staging);
            json!({
                "pipeline": {"id": 10, "status": own}, "jobs": jobs, "bridges": triggers,
                "child_jobs": {},
            })
        }
        Second::Child(trigger) => json!({
            "pipeline": {"id": 10, "status": trigger}, "jobs": [staging],
            "bridges": [over(4, trigger, 20, own)],
            "child_jobs": {"20": jobs}, "child_bridges": {"20": triggers},
        }),
        Second::Grandchild(trigger) => json!({
            "pipeline": {"id": 10, "status": trigger}, "jobs": [staging],
            "bridges": [over(4, trigger, 20, trigger)],
            "child_jobs": {"20": [], "30": jobs},
            "child_bridges": {"20": [over(8, trigger, 30, own)], "30": triggers},
        }),
    };
    judge(
        detail,
        "deploy_markers = [\"deploy:staging\", \"deploy:production\"]\ndive = { depth = 3 }",
    )
}

/// ⛔ A pipeline is asked how it is doing first, and its jobs are read after that. When it
/// said that it waits for a person, or that it has ended, and `approve` is on its way, then
/// somebody has started it in between, and `production` follows by itself. So `staging` is
/// not the end of it. That goes for the row's own list, for a child under a trigger job that
/// waits for it or does not, and one level further down.
#[test]
fn a_deploy_behind_an_approval_that_was_just_started_holds_another_one_back() {
    let places = [
        Second::Row,
        Second::Child("running"),
        Second::Child("success"),
        Second::Grandchild("running"),
        Second::Grandchild("success"),
    ];
    let waits = ("deployed".to_string(), false);
    let runs = ("running".to_string(), true);
    let mut wrong = Vec::new();
    for (place, own) in places.iter().flat_map(|p| [(p, "manual"), (p, "success")]) {
        for a_job in [true, false] {
            let mut check = |approve: &str, production: &str, expected: &(String, bool)| {
                let got = staging_is_out(*place, own, (approve, a_job), None, production);
                if got != *expected {
                    wrong.push(format!(
                        "{place:?} says {own}, approve (a job {a_job}) {approve}, \
                         production {production}: {got:?}, not {expected:?}"
                    ));
                }
            };
            for approve in ["pending", "waiting_for_resource", "running"] {
                check(approve, "created", &runs);
            }
            // It was started itself, and what it waited for has passed.
            check("success", "running", &runs);
            // Nobody has. Under a trigger job that runs, only a child that says that it
            // waits for a person does so: one that has passed may be about to go on.
            if own == "manual"
                || !matches!(
                    place,
                    Second::Child("running") | Second::Grandchild("running")
                )
            {
                check("manual", "created", &waits);
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// A delayed job is no sign that somebody came: GitLab says `manual` of a pipeline with one
/// beside a manual job. The row is live until its time has come, and `staging` is out. But
/// when it is `production` that is delayed, that one is on its way.
#[test]
fn a_delayed_job_starts_no_deploy_that_waits_for_a_person() {
    for place in [
        Second::Row,
        Second::Child("running"),
        Second::Child("success"),
    ] {
        let after = |production| {
            let waits = ("manual", true);
            staging_is_out(place, "manual", waits, Some("scheduled"), production)
        };
        assert_eq!(after("created"), ("deployed".into(), true), "{place:?}");
        assert_eq!(after("scheduled"), ("running".into(), true), "{place:?}");
    }
}
