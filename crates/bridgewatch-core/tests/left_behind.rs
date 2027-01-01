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

/// A child that waits for a person under a trigger job that runs. The deploy in it waits
/// too, so it does not hold back one that is out. One that RUNS does: it was started since
/// the child was listed.
#[test]
fn a_deploy_in_a_child_that_waits_holds_another_one_back_only_when_it_runs() {
    let after = |second: &str| {
        let detail = json!({
            "pipeline": {"id": 10, "status": "running"},
            "jobs": [{"id": 1, "name": "deploy:staging", "status": "success"}],
            "bridges": [{
                "id": 4, "name": "trigger:app", "status": "running",
                "downstream_pipeline": {"id": 20, "status": "manual"},
            }],
            "child_jobs": {"20": [
                {"id": 5, "name": "approve", "status": "manual"},
                {"id": 6, "name": "deploy:production", "status": second},
            ]},
            "child_bridges": {"20": []},
        });
        judge(
            detail,
            "deploy_markers = [\"deploy:staging\", \"deploy:production\"]",
        )
    };
    assert_eq!(after("created"), ("deployed".into(), false));
    assert_eq!(after("running"), ("running".into(), true));
}
