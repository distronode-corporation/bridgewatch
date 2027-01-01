// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The bridge verdict: what a `trigger:*` job plus its child pipeline mean.
//!
//! This is the whole reason bridgewatch exists. A monitor that stops at the
//! parent pipeline cannot tell you that the website deployed while the android
//! bridge failed, because at the parent both are just jobs.

use serde::{Deserialize, Serialize};

use crate::config::WatchRules;
use crate::model::{Bridge, Job};
use crate::status::{JobClass, Status};

use super::job::{classify, classify_parts};

/// What a bridge resolved to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum BridgeVerdict {
    /// The trigger job has settled and no child pipeline was ever created. A
    /// trigger job still on its way to creating one is `running`. Usually a
    /// child `.gitlab-ci.yml` that failed to parse, or a `needs:` on a job the
    /// child lane does not have. Nothing downstream ran, and the parent may
    /// still read green.
    Dead,
    /// The child is in flight.
    Running,
    /// Nothing is running and at least one manual job is waiting for a human.
    AwaitingGate {
        /// The manual jobs that are waiting.
        jobs: Vec<String>,
    },
    /// At least one blocking failure.
    Failed {
        /// The blocking failures. Empty when the bridge itself failed but the
        /// child's jobs were not walked, or hold no failure of their own.
        jobs: Vec<String>,
    },
    /// Succeeded, with tolerated failures worth showing.
    PassedWithWarnings {
        /// The allow-failure jobs that failed.
        jobs: Vec<String>,
    },
    /// Succeeded cleanly.
    Passed,
    /// Cancelled.
    Canceled,
    /// Skipped by its rules.
    Skipped,
    /// A status bridgewatch does not recognise, preserved verbatim.
    Unknown {
        /// The raw status.
        status: String,
    },
}

impl BridgeVerdict {
    /// The single word used in the view model, in `expected.json` and in Rhai.
    pub fn word(&self) -> &'static str {
        match self {
            BridgeVerdict::Dead => "dead",
            BridgeVerdict::Running => "running",
            BridgeVerdict::AwaitingGate { .. } => "awaiting_gate",
            BridgeVerdict::Failed { .. } => "failed",
            BridgeVerdict::PassedWithWarnings { .. } => "passed_with_warnings",
            BridgeVerdict::Passed => "passed",
            BridgeVerdict::Canceled => "canceled",
            BridgeVerdict::Skipped => "skipped",
            BridgeVerdict::Unknown { .. } => "unknown",
        }
    }

    /// The job names this verdict names, if any.
    pub fn jobs(&self) -> &[String] {
        match self {
            BridgeVerdict::AwaitingGate { jobs }
            | BridgeVerdict::Failed { jobs }
            | BridgeVerdict::PassedWithWarnings { jobs } => jobs,
            _ => &[],
        }
    }

    /// True for the two verdicts that mean something is wrong.
    pub fn is_failure(&self) -> bool {
        matches!(self, BridgeVerdict::Failed { .. } | BridgeVerdict::Dead)
    }

    /// True while work is expected. A bridge parked at a gate is **not** live:
    /// it will sit there until somebody presses a button, and holding the fast
    /// poll interval open for that is how a monitor burns a rate limit.
    pub fn is_live(&self) -> bool {
        matches!(self, BridgeVerdict::Running)
    }
}

/// The class the trigger job itself has, after `[watches.jobs]` and its own
/// `allow_failure`.
///
/// A bridge is a job. It carries `allow_failure`, it has a name the override
/// table can match, and until 2026-09-17 neither was read: `Bridge.allow_failure`
/// had no reader anywhere in the crate and `"trigger:android" = "ignore"` was a
/// line that did nothing.
pub fn own_class(bridge: &Bridge, rules: &WatchRules) -> JobClass {
    classify_parts(&bridge.name, &bridge.status, bridge.allow_failure, rules)
}

/// Whether something of ONE pipeline that `ignore` takes out of the verdict has
/// a status like this: then that is why the pipeline has it, and it says no more
/// about the rest than the user asked to hear.
///
/// ⛔ `jobs` and `bridges` are the pipeline's own lists. A pipeline has its status
/// from them and from nothing else: a job further down explains what its own
/// pipeline says, and a trigger job counts with its own status, not its child's.
pub(super) fn ignored_has(
    jobs: &[Job],
    bridges: &[Bridge],
    rules: &WatchRules,
    like: impl Fn(&Status) -> bool,
) -> bool {
    let ignored = |class: JobClass| class == JobClass::Ignored;
    jobs.iter()
        .any(|j| like(&j.status) && ignored(classify(j, rules)))
        || bridges
            .iter()
            .any(|b| like(&b.status) && ignored(own_class(b, rules)))
}

/// Whether a pipeline says that it failed and nothing on its own lists is why.
///
/// ⛔ A job or a trigger job with its own `allow_failure` never makes its pipeline
/// fail, so it is not why, whatever the rules say about it. One without it is, also
/// when `ignore` or `warning` takes it out: then the user has said what the failure
/// is worth. Of one without a reason nobody has, and it is a failure.
pub(super) fn failed_itself(status: &Status, jobs: &[Job], bridges: &[Bridge]) -> bool {
    status.is_failed()
        && !jobs
            .iter()
            .any(|j| j.status.is_failed() && !j.allow_failure)
        && !bridges
            .iter()
            .any(|b| b.status.is_failed() && !b.allow_failure)
}

/// The status this build does not know that a bridge has and that nothing
/// explains: its trigger job's own, else its child's.
///
/// The child's is explained by the SAME one on something in the child that
/// `ignore` takes out ([`ignored_has`]). The trigger job's is explained with it
/// when it is the child's too (on GitHub the two are one run). Where they differ,
/// the child's jobs say nothing about the trigger's.
pub(super) fn unexplained<'a>(
    bridge: &'a Bridge,
    child_jobs: Option<&[Job]>,
    child_bridges: &[Bridge],
    rules: &WatchRules,
) -> Option<&'a str> {
    let child = &bridge.downstream_pipeline.as_ref()?.status;
    let explained =
        child_jobs.is_some_and(|jobs| ignored_has(jobs, child_bridges, rules, |s| s == child));
    match (&bridge.status, child) {
        (own, _) if explained && own == child => None,
        (Status::Unknown(own), _) => Some(own),
        (_, Status::Unknown(word)) if !explained => Some(word),
        _ => None,
    }
}

/// Resolve a bridge.
///
/// `child_jobs` is `None` when the bridge was not walked into, either because
/// `dive.bridges` does not match it or because `dive.only_when` held. In that
/// case the verdict comes from the trigger job's own status, which is all the
/// information there is.
///
/// `child_bridges` are the child's *own* bridges and `nested` their verdicts,
/// without the ignored ones. Both exist only when `dive.depth` took the walk past
/// this level. A child whose grandchild bridge is dead cannot honestly read
/// `passed`.
pub fn verdict(
    bridge: &Bridge,
    child_jobs: Option<&[Job]>,
    child_bridges: &[Bridge],
    nested: &[(String, BridgeVerdict)],
    rules: &WatchRules,
) -> BridgeVerdict {
    reconcile(
        raw_verdict(bridge, child_jobs, child_bridges, nested, rules),
        own_class(bridge, rules),
        &bridge.name,
    )
}

/// Re-read a verdict through the trigger job's own class.
///
/// The child's jobs say what happened; the override table and `allow_failure`
/// say what it is worth. They are separate steps because the job names a
/// failure has to keep naming it even when the failure is tolerated — a
/// warning with no job names in it is not worth showing.
fn reconcile(raw: BridgeVerdict, own: JobClass, name: &str) -> BridgeVerdict {
    match own {
        // `ignore` is handled by the caller, which drops the bridge entirely;
        // reaching here with it would mean a bridge that is half-hidden.
        JobClass::Ignored => raw,
        JobClass::WarningFailure if raw.is_failure() => {
            let mut jobs = raw.jobs().to_vec();
            if jobs.is_empty() {
                jobs.push(name.to_string());
            }
            BridgeVerdict::PassedWithWarnings { jobs }
        }
        // No `BlockingFailure` arm: a trigger job is only ever a blocking failure
        // when it FAILED, and then the child's verdict is already `Failed`.
        // `gate` on a trigger job that was cancelled or skipped says "this lane
        // is expected to sit unrun", which is a park and not missing work.
        JobClass::Gate if matches!(raw, BridgeVerdict::Canceled | BridgeVerdict::Skipped) => {
            BridgeVerdict::AwaitingGate {
                jobs: vec![name.to_string()],
            }
        }
        _ => raw,
    }
}

/// The verdict from the child alone, before the trigger job's own class is
/// applied.
fn raw_verdict(
    bridge: &Bridge,
    child_jobs: Option<&[Job]>,
    child_bridges: &[Bridge],
    nested: &[(String, BridgeVerdict)],
    rules: &WatchRules,
) -> BridgeVerdict {
    let Some(downstream) = &bridge.downstream_pipeline else {
        return unborn(bridge);
    };

    let Some(jobs) = child_jobs else {
        return from_status_only(&bridge.status, downstream);
    };

    let classified: Vec<(JobClass, &Job)> = jobs
        .iter()
        .map(|j| (classify(j, rules), j))
        .filter(|(c, _)| *c != JobClass::Ignored)
        .collect();

    let mut blocking: Vec<String> = classified
        .iter()
        .filter(|(c, _)| c.is_blocking_failure())
        .map(|(_, j)| j.name.clone())
        .collect();
    // A grandchild that failed or was never created is this child's failure. It
    // is only ever non-empty when `dive.depth > 1`, which is the whole reason
    // walking deeper is worth a request. A dead one has no job to name, so it
    // is named by its own trigger job, exactly as the parent level does.
    for (nested_name, nested_verdict) in nested {
        if nested_verdict.is_failure() {
            let named = nested_verdict.jobs();
            if named.is_empty() {
                blocking.push(nested_name.clone());
            } else {
                blocking.extend(named.iter().cloned());
            }
        }
    }
    let warnings: Vec<String> = classified
        .iter()
        .filter(|(c, _)| c.is_warning_failure())
        .map(|(_, j)| j.name.clone())
        .collect();
    let mut gates: Vec<String> = classified
        .iter()
        .filter(|(c, _)| c.is_gate())
        .map(|(_, j)| j.name.clone())
        .collect();
    // A grandchild parked at a gate parks this child, named as a failure above
    // is. Without it a child waiting on nothing else would read `running`, and
    // be polled at the live interval, for as long as nobody pressed the button.
    for (nested_name, nested_verdict) in nested {
        if let BridgeVerdict::AwaitingGate { jobs } = nested_verdict {
            if jobs.is_empty() {
                gates.push(nested_name.clone());
            } else {
                gates.extend(jobs.iter().cloned());
            }
        }
    }
    let nested_live = nested.iter().any(|(_, v)| v.is_live());
    let any_live = classified.iter().any(|(c, _)| c.is_live()) || nested_live;
    // ⛔ Whatever the trigger job says. A green one that does not wait for its child
    // read as passed over a child that had failed for a reason nothing here shows:
    // a trigger job of its own, say, which `dive.depth = 1` does not read.
    let failed_itself = failed_itself(&downstream.status, jobs, child_bridges);

    // The table in the README, in order. Cancellation is checked first because a
    // cancelled child leaves half-run jobs that would otherwise read as gaps.
    if bridge.status.is_not_built() && blocking.is_empty() && !failed_itself {
        return match bridge.status {
            Status::Skipped => BridgeVerdict::Skipped,
            _ => BridgeVerdict::Canceled,
        };
    }
    // ⛔ Without `strategy: depend` the trigger job is `success` from the moment
    // the child exists, so a green trigger over a live child is a live lane and
    // not a passed one. The child PIPELINE's status decides that, never a job's:
    // GitLab can leave a job `created` for good in a pipeline that has settled.
    // The same under a trigger job in a status this build does not know.
    let trigger_unknown = matches!(bridge.status, Status::Unknown(_));
    if bridge.status.is_live()
        || ((bridge.status.is_success() || trigger_unknown) && downstream.status.is_live())
    {
        if any_live {
            return BridgeVerdict::Running;
        }
        if !blocking.is_empty() || failed_itself {
            return BridgeVerdict::Failed { jobs: blocking };
        }
        if !gates.is_empty() {
            return BridgeVerdict::AwaitingGate { jobs: gates };
        }
        return BridgeVerdict::Running;
    }
    // With no job to name when the trigger job or the child says it alone: the
    // child was cancelled out from under the trigger job, or the failure is in a
    // grandchild this dive did not reach.
    if !blocking.is_empty() || bridge.status.is_failed() || failed_itself {
        return BridgeVerdict::Failed { jobs: blocking };
    }
    if bridge.status.is_gate() {
        let mut jobs = gates;
        if jobs.is_empty() {
            jobs.push(bridge.name.clone());
        }
        return BridgeVerdict::AwaitingGate { jobs };
    }
    // What is left is a trigger job that is green, or in a status this build does
    // not know. The same again one level down: the child has settled green over a
    // grandchild that has not.
    if nested_live {
        return BridgeVerdict::Running;
    }
    // ⛔ Every job passed and the child, or its trigger job, ended in a status that
    // is not known. It may be one that says "failed", and it was gone once the jobs
    // were read.
    if let Some(status) = unexplained(bridge, child_jobs, child_bridges, rules) {
        return BridgeVerdict::Unknown {
            status: status.to_string(),
        };
    }
    if !warnings.is_empty() {
        return BridgeVerdict::PassedWithWarnings { jobs: warnings };
    }
    BridgeVerdict::Passed
}

/// The verdict for a trigger job that has no child pipeline.
///
/// ⛔ A SETTLED trigger job with no child is dead whatever its own status says,
/// and its own status is frequently `success`: that is a child `.gitlab-ci.yml`
/// that failed to parse. But GitLab creates the trigger job first and its child
/// a few seconds later, and until 2026-09 "no child" read `dead` whatever the
/// trigger's status was. So every push went red on its first poll, the deploy
/// outcome went `dead`, and `blocking_failure` fired for a pipeline that was
/// fine. The GitHub side already made this distinction: an expected workflow
/// that is missing while its group is live is pending, not dead.
fn unborn(bridge: &Bridge) -> BridgeVerdict {
    match &bridge.status {
        s if s.is_live() => BridgeVerdict::Running,
        // A manual trigger job creates its child only once somebody presses it.
        Status::Manual => BridgeVerdict::AwaitingGate {
            jobs: vec![bridge.name.clone()],
        },
        Status::Skipped => BridgeVerdict::Skipped,
        Status::Canceled => BridgeVerdict::Canceled,
        _ => BridgeVerdict::Dead,
    }
}

/// Derive a verdict from the trigger job's status alone, for a bridge that was
/// not dived into.
fn from_status_only(
    status: &Status,
    downstream: &crate::model::DownstreamPipeline,
) -> BridgeVerdict {
    // With `strategy: depend` the trigger job mirrors the child. Without it the
    // trigger goes `success` the instant the child is created, so the child's
    // own status is the better signal when the two disagree.
    // A settled child under a still-live trigger job is the more useful answer:
    // a `pending` trigger whose child is `manual` is parked, not working. A child
    // that failed is a failure whatever the trigger job says, and one that still
    // runs is asked before a status this build does not know.
    let disagrees = downstream.status.is_failed()
        || (status.is_live() && !downstream.status.is_live())
        || (status.is_success() && !downstream.status.is_success())
        || (matches!(status, Status::Unknown(_)) && downstream.status.is_live());
    let effective = if disagrees {
        &downstream.status
    } else {
        status
    };
    match effective {
        s if s.is_live() => BridgeVerdict::Running,
        Status::Success => BridgeVerdict::Passed,
        Status::Failed => BridgeVerdict::Failed { jobs: Vec::new() },
        Status::Canceled => BridgeVerdict::Canceled,
        Status::Skipped => BridgeVerdict::Skipped,
        Status::Manual => BridgeVerdict::AwaitingGate { jobs: Vec::new() },
        // `Status::Unknown`, whose text is the raw status: every other status is
        // matched above, the live ones by the guard.
        _ => BridgeVerdict::Unknown {
            status: effective.to_string(),
        },
    }
}
