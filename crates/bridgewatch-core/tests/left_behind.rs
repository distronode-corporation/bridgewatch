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

/// The state of a row whose own list, or whose child's list, has a `created` job.
fn state(own: &str, in_child: bool, beside: Beside, marker: bool) -> String {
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
    let detail: Value = match in_child {
        false => json!({
            "pipeline": parent(own), "jobs": jobs, "bridges": triggers, "child_jobs": {},
        }),
        // Without `strategy: depend` the trigger job and the parent are green already.
        true => json!({
            "pipeline": parent("success"), "jobs": [],
            "bridges": [{
                "id": 4, "name": "trigger:app", "status": "success",
                "downstream_pipeline": {"id": 20, "status": own},
            }],
            "child_jobs": {"20": jobs}, "child_bridges": {"20": triggers},
        }),
    };
    let detail: PipelineDetail = serde_json::from_value(detail).expect("a pipeline");
    let marker = match marker {
        true => "deploy_markers = [\"deploy\"]",
        false => "",
    };
    let raw = format!(
        "[accounts.gl]\ntoken = {{ env = \"T\" }}\n\
         [[watches]]\nid = \"x\"\naccount = \"gl\"\nproject = 1\n{marker}\n"
    );
    let config = parse_str(&raw, std::path::Path::new("t.toml")).expect("parses");
    let watch = &config.config.watches[0];
    let rules = WatchRules::compile(watch).expect("compiles");
    let (row, _) = evaluate_pipeline(&detail, DetailSource::Fetched, watch, &rules, None);
    row.state.to_string()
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
            false,
            "success",
            [NONE, GATE, GATE],
            ["canceled", GATE, GATE],
        ),
        // It says itself that it waits for a person, also when no job on the list does.
        (false, "manual", [GATE; 3], [GATE; 3]),
        (false, "failed", ["failed"; 3], ["failed"; 3]),
        (false, "canceled", ["canceled"; 3], ["canceled"; 3]),
        // It may still start here.
        (false, "running", ["running"; 3], ["running"; 3]),
        // A child that has passed does not park the row with an optional manual job, only
        // with a manual trigger job. It does when the deploy waits for that job: there
        // was none.
        (
            true,
            "success",
            [NONE, NONE, GATE],
            ["canceled", GATE, GATE],
        ),
        (true, "manual", [GATE; 3], [GATE; 3]),
        (true, "failed", ["failed"; 3], ["failed"; 3]),
        (true, "canceled", ["canceled"; 3], ["canceled"; 3]),
        (true, "running", ["running"; 3], ["running"; 3]),
    ];
    let mut wrong = Vec::new();
    for (in_child, own, ordinary, deploy) in table {
        for (marker, states) in [(false, ordinary), (true, deploy)] {
            let waits = [Beside::Nothing, Beside::Job, Beside::Trigger];
            for (beside, expected) in waits.into_iter().zip(states) {
                let got = state(own, in_child, beside, marker);
                if got != expected {
                    wrong.push(format!(
                        "in a child {in_child}, {own}, the deploy {marker}, beside it \
                         {beside:?}: {got}, not {expected}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
