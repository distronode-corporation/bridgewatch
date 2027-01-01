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

use super::deploy::is_left;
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

/// Whether a pipeline's own status has a reason on its OWN lists, so that it says
/// no more than what is counted there or what the user took out.
///
/// - `success` needs none.
/// - `failed`: a job or trigger job that failed and has no `allow_failure` of its
///   own. It is a failure itself, unless `ignore` or `warning` takes it out. One
///   with `allow_failure` never makes its pipeline fail, so it is not why.
/// - Every other status: something that `ignore` takes out and that has the same
///   one, or for a pipeline that is live, one that is live.
///
/// ⛔ `jobs` and `bridges` are the pipeline's own lists, empty when they were not
/// read. A pipeline has its status from them and from nothing else: a job further
/// down explains what its own pipeline says, and a trigger job counts with its own
/// status, not its child's.
pub(super) fn explained(
    status: &Status,
    jobs: &[Job],
    bridges: &[Bridge],
    rules: &WatchRules,
) -> bool {
    let why = |own: &Status, allow_failure: bool, class: JobClass| match status {
        Status::Failed => own.is_failed() && !allow_failure,
        live if live.is_live() => own.is_live() && class == JobClass::Ignored,
        _ => own == status && class == JobClass::Ignored,
    };
    status.is_success()
        || jobs
            .iter()
            .any(|j| why(&j.status, j.allow_failure, classify(j, rules)))
        || bridges
            .iter()
            .any(|b| why(&b.status, b.allow_failure, own_class(b, rules)))
}

/// Whether a child failed and its jobs alone are an excuse: one of them is why, and
/// the user took out every one that failed.
///
/// ⛔ Its own trigger jobs are in another list, and one that failed there is as much
/// why. Without that list the excuse does not count, so it is asked for when this is
/// true, also where the dive ends.
pub(crate) fn excused(status: &Status, jobs: &[Job], rules: &WatchRules) -> bool {
    status.is_failed()
        && explained(status, jobs, &[], rules)
        && !jobs
            .iter()
            .any(|j| classify(j, rules).is_blocking_failure())
}

/// How a pipeline is doing by all that was read of it: the row's own or a child. The one
/// place that decides it, for the lane, for the row and for the deploy in it.
///
/// ⛔ A pipeline says how it is doing before its lists are read, so that word can be old. When
/// it said that it has ended or waits for a person, and a job or trigger job on its lists is
/// under way ([`Status::is_under_way`]), somebody has started that one since.
#[derive(Clone, Copy)]
pub(super) struct Progress {
    /// Whether it still moves: it says so, the trigger job over it does, or something in
    /// it is under way.
    pub moves: bool,
    /// Whether a job in it that is still `created` may start without a person.
    ///
    /// ⛔ Not when it waits for a person. The trigger job over it runs all the same when it
    /// has `strategy: depend`, for as long as nobody comes. What it waits for counts only
    /// when the user did not take it out ([`explained`]).
    pub starts_jobs: bool,
}

/// The [`Progress`] of the pipeline that says `own` and holds these lists, empty when they
/// were not read. `trigger` is the status of the trigger job over it, if there is one.
pub(super) fn progress(
    trigger: Option<&Status>,
    own: &Status,
    jobs: &[Job],
    bridges: &[Bridge],
    rules: &WatchRules,
) -> Progress {
    let jobs_on_it = jobs.iter().map(|j| (&j.status, classify(j, rules)));
    let bridges_on_it = bridges.iter().map(|b| (&b.status, own_class(b, rules)));
    let under_way: Vec<&Status> = jobs_on_it
        .chain(bridges_on_it)
        .filter(|(status, class)| status.is_under_way() && *class != JobClass::Ignored)
        .map(|(status, _)| status)
        .collect();
    // ⛔ A delayed job is no sign that somebody came: GitLab says `manual` of a pipeline that
    // has one beside a manual job, so that word is not old. A clean-up that is due in a week
    // would keep a deploy that is out from being said for that week. The price: a deploy that
    // is `created` behind the delayed job counts as one that waits for the person, until the
    // delayed one starts.
    let started = under_way.iter().any(|s| **s != Status::Scheduled);
    let awaited = trigger.is_some_and(Status::is_live);
    let waits = own.is_gate() && !explained(own, jobs, bridges, rules);
    Progress {
        moves: own.is_live() || awaited || !under_way.is_empty(),
        starts_jobs: own.is_live() || started || awaited && !waits,
    }
}

/// What became of one lane: a trigger job, its child pipeline, and what is in it.
pub(super) struct Lane<'a> {
    pub verdict: BridgeVerdict,
    /// Whether it still moves without a person. A lane that has failed can.
    pub live: bool,
    /// The status in it that this build does not know and that nothing explains:
    /// the trigger job's, else the child's.
    pub unknown: Option<&'a str>,
    /// The trigger job has its child's status, and that one is [`explained`].
    pub explained: bool,
    /// The child is [`excused`] by its jobs, and its trigger jobs were not read.
    pub unread: bool,
}

/// Resolve a bridge.
///
/// `child_jobs` is `None` when the bridge was not walked into, either because
/// `dive.bridges` does not match it or because `dive.only_when` held. In that
/// case the verdict comes from the trigger job's status and its child's, which is
/// all the information there is.
///
/// `child_bridges` are the child's *own* bridges and `nested` their verdicts,
/// without the ignored ones. There are some only when `dive.depth` took the walk
/// past this level, or when the child is [`excused`] by its jobs. A child whose
/// grandchild bridge is dead cannot honestly read `passed`.
pub fn verdict(
    bridge: &Bridge,
    child_jobs: Option<&[Job]>,
    child_bridges: &[Bridge],
    nested: &[(String, BridgeVerdict)],
    rules: &WatchRules,
) -> BridgeVerdict {
    lane(bridge, child_jobs, Some(child_bridges), nested, true, rules).verdict
}

/// The one place that decides what a lane is, whatever its trigger job, its child
/// and the jobs in it say. In this order:
///
/// 1. What failed is a failure: a job, a lane further down, the child or the
///    trigger job itself. Also when something still runs, and when the trigger job
///    is green, cancelled or not known. Not what the user took out.
/// 2. What still runs is running, or waits for a person when nothing else is left.
/// 3. What the trigger job says: cancelled, skipped, or waiting for a person.
/// 4. A status that is not known is unknown.
/// 5. What the child says: waiting for a person, cancelled or skipped.
/// 6. Only then it has passed, with or without warnings.
///
/// `child_bridges` is `None` when they were not read, and `known` is whether
/// everything below the child's own lists has a status that this build knows.
pub(super) fn lane<'a>(
    bridge: &'a Bridge,
    child_jobs: Option<&[Job]>,
    child_bridges: Option<&[Bridge]>,
    nested: &[(String, BridgeVerdict)],
    known: bool,
    rules: &WatchRules,
) -> Lane<'a> {
    let own = own_class(bridge, rules);
    let name = || vec![bridge.name.clone()];
    let Some(child) = &bridge.downstream_pipeline else {
        let verdict = unborn(bridge, own);
        return Lane {
            live: verdict.is_live(),
            verdict,
            unknown: None,
            explained: false,
            unread: false,
        };
    };

    let jobs = child_jobs.unwrap_or_default();
    let classified: Vec<(JobClass, &Job)> = jobs
        .iter()
        .map(|j| (classify(j, rules), j))
        .filter(|(c, _)| *c != JobClass::Ignored)
        .collect();
    let named = |of: fn(&JobClass) -> bool| -> Vec<String> {
        classified
            .iter()
            .filter(|(c, _)| of(c))
            .map(|(_, j)| j.name.clone())
            .collect()
    };
    let mut failures = named(JobClass::is_blocking_failure);
    let mut warnings = named(JobClass::is_warning_failure);
    let mut gates = named(JobClass::is_gate);
    // A grandchild that failed or was never created is this child's failure, and
    // one parked at a gate parks it. To see them is the whole reason walking deeper
    // is worth a request. One with no job to name, a dead one say, is named by its
    // own trigger job, exactly as the parent level does.
    for (trigger, verdict) in nested {
        let list = match verdict {
            v if v.is_failure() => &mut failures,
            BridgeVerdict::AwaitingGate { .. } => &mut gates,
            _ => continue,
        };
        match verdict.jobs() {
            [] => list.push(trigger.clone()),
            jobs => list.extend(jobs.iter().cloned()),
        }
    }

    let unread = child_bridges.is_none() && excused(&child.status, jobs, rules);
    let bridges = child_bridges.unwrap_or_default();
    let child_explained = explained(&child.status, jobs, bridges, rules);
    let same = bridge.status == child.status && child_explained;
    // ⛔ A trigger job that waits for its child fails because the child did. What
    // the user took out there is then why both did, but only when nothing in the
    // lane is left that is not known.
    let known = known && !classified.iter().any(|(c, _)| *c == JobClass::Unknown);
    let trigger_failed = bridge.status.is_failed() && !(same && known);
    let mut failed =
        !failures.is_empty() || trigger_failed || child.status.is_failed() && !child_explained;
    if failed && own.is_warning_failure() {
        // The trigger job failed and may: the failure is a warning, with its names.
        // Whatever else the child says still counts.
        failed = false;
        warnings = std::mem::take(&mut failures);
        if warnings.is_empty() {
            warnings = name();
        }
    }

    // ⛔ Never by the trigger job alone: without `strategy: depend` that is `success`
    // from the moment the child exists.
    let Progress { moves, starts_jobs } =
        progress(Some(&bridge.status), &child.status, jobs, bridges, rules);
    let nested_live = nested.iter().any(|(_, v)| v.is_live());
    let waits = !gates.is_empty() || child.status.is_gate() && !child_explained;
    let any_live = nested_live
        || classified
            .iter()
            .any(|(c, j)| c.is_live() && !is_left(j, starts_jobs));
    let live = nested_live || moves && (any_live || !waits);

    let unknown = match (&bridge.status, &child.status) {
        (Status::Unknown(word), _) if !same => Some(word.as_str()),
        (_, Status::Unknown(word)) if !child_explained => Some(word.as_str()),
        _ => None,
    };

    let verdict = if failed {
        // With no job to name when the trigger job or the child says it alone: the
        // child was cancelled out from under the trigger job, or the failure is in a
        // grandchild this dive did not reach.
        BridgeVerdict::Failed { jobs: failures }
    } else if live {
        BridgeVerdict::Running
    } else if moves {
        BridgeVerdict::AwaitingGate { jobs: gates }
    } else if bridge.status.is_not_built() {
        not_built(&bridge.status, own, &bridge.name)
    } else if bridge.status.is_gate() {
        BridgeVerdict::AwaitingGate {
            jobs: if gates.is_empty() { name() } else { gates },
        }
    } else if let Some(status) = unknown {
        BridgeVerdict::Unknown {
            status: status.to_string(),
        }
    } else if child.status.is_gate() && !child_explained {
        BridgeVerdict::AwaitingGate { jobs: gates }
    } else if child.status.is_not_built() && !child_explained && !bridge.status.is_failed() {
        // Not under a trigger job that failed and may: that is how it failed.
        not_built(&child.status, JobClass::NotBuilt, &bridge.name)
    } else if warnings.is_empty() {
        BridgeVerdict::Passed
    } else {
        BridgeVerdict::PassedWithWarnings { jobs: warnings }
    };
    Lane {
        verdict,
        live,
        unknown,
        explained: same,
        unread,
    }
}

/// The verdict for a trigger job or a child that was cancelled or skipped.
///
/// `gate` on such a trigger job says "this lane is expected to sit unrun", which is
/// a park and not missing work.
fn not_built(status: &Status, own: JobClass, name: &str) -> BridgeVerdict {
    match (own, status) {
        (JobClass::Gate, _) => BridgeVerdict::AwaitingGate {
            jobs: vec![name.to_string()],
        },
        (_, Status::Skipped) => BridgeVerdict::Skipped,
        _ => BridgeVerdict::Canceled,
    }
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
fn unborn(bridge: &Bridge, own: JobClass) -> BridgeVerdict {
    let jobs = vec![bridge.name.clone()];
    match &bridge.status {
        s if s.is_live() => BridgeVerdict::Running,
        // A manual trigger job creates its child only once somebody presses it.
        Status::Manual => BridgeVerdict::AwaitingGate { jobs },
        s if s.is_not_built() => not_built(s, own, &bridge.name),
        // It has no job to name, so it names itself.
        _ if own.is_warning_failure() => BridgeVerdict::PassedWithWarnings { jobs },
        _ => BridgeVerdict::Dead,
    }
}
