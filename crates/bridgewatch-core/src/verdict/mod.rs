// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The verdict engine: pure functions from recorded API responses to the view
//! model the GUI renders and the CLI prints.
//!
//! Nothing here does I/O, reads a clock or needs a token, which is what lets the
//! whole of it be tested against recorded fixtures of real pipelines.

pub mod ack;
pub mod bridge;
pub mod deploy;
pub mod icon;
pub mod job;
pub mod script;

use serde::{Deserialize, Serialize};

pub use ack::{Acknowledgements, TrayState};
pub use bridge::BridgeVerdict;
pub use deploy::{DeployOutcome, MarkerJob};
pub use icon::{IconState, PipelineFacts};
pub use script::{ScriptError, VerdictScript};

use crate::client::RequestLog;
use crate::config::{JobsMode, Provider, Role, Watch, WatchRules};
use crate::model::{Bridge, DownstreamPipeline, Job, PipelineDetail};
use crate::status::{JobClass, Status};

/// Whether a pipeline's `/jobs` and `/bridges` were actually read.
///
/// ⛔ The distinction is load-bearing and it is not visible in the data: a
/// [`PipelineDetail`] whose fetch failed and a pipeline with nothing wrong in it
/// both present an empty `jobs` list, and the rules read the second meaning. A
/// 429 or a 15 s timeout on the second request of a tick therefore used to turn
/// a red pipeline into the outline check with exit 0. The caller knows which it
/// has; the rules cannot work it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailSource {
    /// The detail was fetched, or served from a cache of a real fetch.
    Fetched,
    /// Part of it was not read this tick: a child pipeline's jobs or bridges
    /// are missing. The pipeline's own are there.
    ///
    /// ⛔ What is there can still show a failure, or that something is running.
    /// It can never show that all is well: the list that is missing may hold
    /// the job that failed. See [`IconState::holds_when_incomplete`].
    Partial,
    /// The refresh failed, so all of it is as an earlier tick left it, except the
    /// pipeline's own status, which is the one on this tick's list.
    ///
    /// ⛔ It counts for as much as [`Self::Partial`]. Its lists are older than the
    /// status, so they do not show why a pipeline has failed since.
    Stale,
    /// The fetch failed and nothing was cached, so only the list row is known.
    Unavailable,
}

/// One job, as the GUI draws it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobView {
    /// Job id.
    pub id: u64,
    /// Job name.
    pub name: String,
    /// The class after `[watches.jobs]` overrides. This is what the row colour
    /// comes from.
    pub class: JobClass,
    /// The raw GitLab status, kept because an override can hide a surprise.
    pub status: String,
    /// Whether GitLab tolerates a failure of this job.
    pub allow_failure: bool,
    /// The stage, when GitLab reported one.
    pub stage: Option<String>,
    /// Link to the job.
    pub web_url: Option<String>,
    /// When the job started, as GitLab reported it. Null for a job that never
    /// ran. The popover ticks a running job's elapsed time from this.
    pub started_at: Option<String>,
    /// When the job finished. Null while it runs and for a job that never ran.
    pub finished_at: Option<String>,
    /// Seconds the job ran; see [`job_duration`]. Null, never `0`, for a job
    /// that never started, so nothing renders a fake "0s".
    pub duration: Option<f64>,
    /// The first failing line of a failed job, one line, at most
    /// [`crate::model::FAILURE_LINE_MAX`] characters: GitHub's first failure
    /// annotation (`path:line: message`), or GitLab's reason code in words.
    /// Null for every job that did not fail, and for one nobody said why.
    /// See [`Job::failure_line`].
    #[serde(default)]
    pub failure: Option<String>,
    /// A GitHub job's steps; omitted when there are none, so a GitLab job and
    /// a GitHub job that reported none serialise as before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<crate::model::JobStep>,
}

impl JobView {
    fn from(job: &Job, class: JobClass) -> Self {
        Self {
            id: job.id,
            name: job.name.clone(),
            class,
            status: job.status.to_string(),
            allow_failure: job.allow_failure,
            stage: job.stage.clone(),
            web_url: job.web_url.clone(),
            started_at: job.started_at.clone(),
            finished_at: job.finished_at.clone(),
            duration: job_duration(job),
            failure: job.failure_line(),
            steps: job.steps.clone(),
        }
    }
}

/// A job's duration in seconds.
///
/// GitLab's own `duration` wins when it sent one. Otherwise it is derived from
/// `finished_at - started_at`, which is what GitLab computes too: recorded
/// fixtures made before `duration` joined the allow-list carry only the
/// timestamps, and a self-managed instance behind a trimming proxy may as well.
/// A job with no finish time derives nothing (the UI ticks it from
/// `started_at`), and unparseable or reversed timestamps derive nothing rather
/// than a negative number.
pub fn job_duration(job: &Job) -> Option<f64> {
    if let Some(d) = job.duration {
        return Some(d);
    }
    let parse = |s: &Option<String>| s.as_deref().and_then(|t| t.parse::<jiff::Timestamp>().ok());
    let (start, end) = (parse(&job.started_at)?, parse(&job.finished_at)?);
    let millis = end.duration_since(start).as_millis();
    (millis >= 0).then_some(millis as f64 / 1000.0)
}

/// One bridge, as the GUI draws it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeView {
    /// The trigger job's name.
    pub name: String,
    /// The trigger job's own status.
    pub status: String,
    /// The verdict word: `passed`, `failed`, `dead`, `awaiting_gate`, ...
    pub verdict: String,
    /// The job names the verdict names: the failures, the gates, the warnings.
    pub verdict_jobs: Vec<String>,
    /// The child pipeline's id, absent when the bridge is dead.
    pub child_id: Option<u64>,
    /// The child pipeline's link.
    pub child_url: Option<String>,
    /// The child's project, which differs for a multi-project trigger.
    pub child_project_id: Option<u64>,
    /// Whether the child's jobs were fetched. A bridge that was not dived into
    /// has an empty `jobs` list that means "not looked at", not "no jobs".
    pub dived: bool,
    /// The child's jobs, when dived.
    pub jobs: Vec<JobView>,
    /// The child's **own** trigger jobs, resolved the same way. Empty unless
    /// `dive.depth` took the walk past this level. On the last level it has those
    /// that failed or are not known, when the child failed and its failed jobs are
    /// all taken out.
    #[serde(default)]
    pub bridges: Vec<BridgeView>,
    /// Link to the trigger job.
    pub web_url: Option<String>,
    /// The trigger job's start and id, for the post-deploy comparison
    /// ([`MarkerJob::precedes`]). Not part of the view model.
    #[serde(skip)]
    order: (Option<String>, u64),
    /// Whether the lane still moves, as [`bridge::Lane::live`]. Not part of the
    /// view model.
    #[serde(skip)]
    live: bool,
    /// A status in it that is not known, for [`PipelineView::unknown_statuses`].
    /// Not part of the view model.
    #[serde(skip)]
    unknown_status: Option<String>,
    /// [`bridge::Lane::explained`]. Not part of the view model.
    #[serde(skip)]
    explained: bool,
    /// [`bridge::Lane::unread`]. Not part of the view model.
    #[serde(skip)]
    unread: bool,
    /// Whether the settings let bridgewatch read the child: it is within `dive.depth`,
    /// and a trigger job that has ended did so in the status `dive.only_when` asks for.
    /// Not part of the view model.
    #[serde(skip)]
    within_reach: bool,
}

impl BridgeView {
    /// Whether everything from here down has a status that this build knows.
    fn known(&self) -> bool {
        self.unknown_status.is_none()
            && self.jobs.iter().all(|j| j.class != JobClass::Unknown)
            && self.bridges.iter().all(Self::known)
    }
}

/// One pipeline, as the GUI draws it and as a Rhai verdict script receives it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineView {
    /// Pipeline id.
    pub id: u64,
    /// Project-scoped number shown in the GitLab UI.
    pub iid: Option<u64>,
    /// Full commit sha.
    pub sha: String,
    /// Short sha, for titles.
    pub sha7: String,
    /// The git ref.
    #[serde(rename = "ref")]
    pub ref_name: String,
    /// Pipeline source: `push`, `schedule`, ...
    pub source: Option<String>,
    /// The pipeline's own GitLab status.
    pub status: String,
    /// Link to the pipeline.
    pub web_url: Option<String>,
    /// The verdict: the icon state this pipeline alone would produce.
    pub state: IconState,
    /// The deploy outcome word: `absent`, `in_progress`, `live`, `failed`,
    /// `dead`, `canceled`.
    pub deploy: String,
    /// The marker job that succeeded, when one did.
    pub deploy_marker: Option<MarkerJob>,
    /// Blocking failures in the marker's own pipeline, whether they stopped the
    /// deploy or it succeeded around them. When it succeeded, also those in the
    /// rest of its lane: the pipelines between the parent and the marker's, and
    /// the failed bridges under them.
    pub deploy_failures: Vec<String>,
    /// Every blocking failure, plus the name of any bridge whose child was
    /// never created. This is the list a notification quotes.
    pub failures: Vec<String>,
    /// Tolerated failures worth showing.
    pub warnings: Vec<String>,
    /// Jobs and trigger jobs waiting on a human.
    pub gates: Vec<String>,
    /// Blocking failures that started after the deploy marker succeeded: jobs
    /// anywhere, and failed bridges in the marker's lane with no job to name.
    pub post_deploy_failures: Vec<String>,
    /// Failed or dead bridges of the parent, other than the one the deploy
    /// marker is under.
    pub sibling_failures: Vec<String>,
    /// The bridges, in the order GitLab returned them.
    pub bridges: Vec<BridgeView>,
    /// The parent pipeline's own jobs.
    pub parent_jobs: Vec<JobView>,
    /// When the pipeline was last touched, used by the cache.
    pub updated_at: Option<String>,
    /// When the pipeline was created.
    pub created_at: Option<String>,
    /// True while anything is genuinely in flight. A gate is not.
    pub live: bool,
    /// How long this watch's deploys usually take, and how far in this one
    /// is. Only on a row still on its way to a deploy, and only once the
    /// watch has enough history; see [`crate::eta`].
    ///
    /// Filled in by the poller, never by the rules: the rules read no clock
    /// and no history. Omitted when absent, so a settled row serialises
    /// exactly as it did before this field existed, and `check --json` gains
    /// the key only where there is something in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta: Option<crate::eta::Eta>,
    /// The commit's title (its first line), when commit titles are on
    /// ([`crate::poll::Poller::with_commit_titles`]). Omitted when absent, so a
    /// row serialises exactly as it did before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Part of the pipeline, or the list it is on, could not be read this tick,
    /// or is in a status this build does not know, so this row says what is known
    /// and not that nothing else is wrong. Omitted when false, so a row that was
    /// read whole serialises exactly as it did before this field existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    /// What is in a status this build does not know, each with that status as the
    /// provider sent it: `lint (neutral)`. Omitted when there is nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_statuses: Vec<String>,
}

impl PipelineView {
    /// For a person: which status is not known, and what can be done about it.
    pub fn unknown_status(&self) -> Option<String> {
        const SHOWN: usize = 3;
        let mut names = self.unknown_statuses.clone();
        let more = names.len().saturating_sub(SHOWN);
        names.truncate(SHOWN);
        if more > 0 {
            names.push(format!("and {more} more"));
        }
        (!names.is_empty()).then(|| {
            format!(
                "a status bridgewatch does not know: {}. \"ignore\" under [watches.jobs] leaves a job out",
                names.join(", ")
            )
        })
    }
}

/// One watch's contribution to the popover.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchView {
    /// The watch's configured id.
    pub id: String,
    /// The watch's configured `name`, to show instead of the id. Omitted when
    /// it has none, so that watch serialises as it did before this field
    /// existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Primary or secondary.
    pub role: Role,
    /// The icon state for this watch, computed on the highest pipeline id it
    /// matched. `None` for a secondary watch, which never touches the icon, and
    /// for a primary one that matched no pipeline. One whose pipelines could not
    /// be listed is `unknown`; see [`Self::mark_unread`].
    pub icon_state: Option<IconState>,
    /// The pipelines, newest first.
    pub rows: Vec<PipelineView>,
    /// What went wrong fetching this watch, if anything.
    pub error: Option<String>,
    /// Which jobs this watch's rows list: its `show.jobs`, else `ui.jobs`.
    /// Resolved here so the frontend never re-implements the precedence.
    /// Every job is in the rows either way; this only says which to draw.
    #[serde(default)]
    pub jobs: JobsMode,
    /// The provider of the watch's account, so the frontend can word a bridge
    /// honestly: on GitHub a bridge is a workflow run, not a GitLab trigger
    /// job with a child pipeline.
    ///
    /// Omitted for GitLab (and defaulted back on read) so a GitLab watch
    /// serialises exactly as it did before this field existed: `check --json`
    /// and every recorded snapshot are a committed-bytes contract.
    #[serde(default, skip_serializing_if = "Provider::is_gitlab")]
    pub provider: Provider,
    /// Whether the watch's account allows retry and play (`actions = true`),
    /// so the popover offers them only where they can be sent. The client
    /// refuses a write regardless; this is what the button reads.
    ///
    /// Omitted when false, for the reason `provider` is omitted for GitLab:
    /// every snapshot of an account that never opted in serialises exactly as
    /// it did before this field existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actions: bool,
    /// The name of the watch's account in the configuration, for a front end
    /// that runs `log`, `retry`, `play` or `cancel` on a row: when two accounts
    /// share a host only `--account` says whose token reads it, and whose
    /// `actions` allows it. A name, never a credential.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
}

impl WatchView {
    /// What to call this watch on a screen: its name, else its id. Never a key.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// The state this watch's rows imply, whatever its role.
    ///
    /// The same rule the poller applies to a primary watch (the newest
    /// pipeline **id**, not the one that finished most recently), answered for
    /// a secondary watch too, whose [`Self::icon_state`] is deliberately
    /// `None` because it must never reach the tray. `None` here means that
    /// nothing matched its filter. No rows and an error is a list that was never
    /// read, and that is `unknown`: as `None` it was left out of the worst state
    /// of several watches, and the ones that passed answered for it.
    pub fn row_state(&self) -> Option<IconState> {
        match self.rows.iter().max_by_key(|r| r.id) {
            Some(newest) => Some(newest.state),
            None => self.error.is_some().then_some(IconState::Unknown),
        }
    }

    /// Say of this view that its pipelines were not listed since it was made.
    ///
    /// ⛔ The rows stay, and what they saw fail or run stands: see
    /// [`IconState::holds_when_incomplete`]. Nothing else does. The list that
    /// was not read may hold a newer pipeline, and it may be the one that
    /// failed, so a view that was green is `unknown` from here on.
    pub fn mark_unread(&mut self) {
        for row in &mut self.rows {
            row.incomplete = true;
            if !row.state.holds_when_incomplete() {
                row.state = IconState::Unknown;
            }
        }
        if self.role.is_primary() {
            self.icon_state = Some(self.row_state().unwrap_or(IconState::Unknown));
        }
    }
}

/// Everything the GUI needs to draw one frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    /// The tray icon state: the most severe state among primary watches.
    pub icon_state: IconState,
    /// Every watch, in configuration order.
    pub watches: Vec<WatchView>,
    /// Errors that are not attributable to one watch.
    pub errors: Vec<String>,
    /// When this snapshot was built.
    pub last_poll: jiff::Timestamp,
    /// The recent request ring, for the debug pane.
    pub request_log: Vec<RequestLog>,
    /// Every account whose token or sign-in is about to stop working, or
    /// has (F3): the popover's token strip. Left out when there is none, so
    /// a healthy `check --json` reads as it always has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<crate::health::TokenHealth>,
    /// The watches whose current failure was acknowledged in the app
    /// ([`ack`]): the tray draws them a level lower. Filled in by the shell,
    /// never by the poller, and left out when empty, so `check --json` reads
    /// as it always has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acknowledged: Vec<String>,
}

impl Snapshot {
    /// An empty snapshot, before the first tick has completed.
    pub fn empty() -> Self {
        Self {
            icon_state: IconState::Unknown,
            watches: Vec::new(),
            errors: Vec::new(),
            last_poll: jiff::Timestamp::now(),
            request_log: Vec::new(),
            tokens: Vec::new(),
            acknowledged: Vec::new(),
        }
    }

    /// The tray state implied by the primary watches: worst news wins.
    ///
    /// ⛔ Secondary watches are rows only and never appear here. That is the
    /// whole point of the role: an hourly schedule that is red by design must
    /// not colour the tray. [`Self::icon_from_selection`] is the other
    /// question, and only the CLI asks it.
    pub fn icon_from_watches(watches: &[WatchView]) -> IconState {
        watches
            .iter()
            .filter(|w| w.role.is_primary())
            .filter_map(|w| w.icon_state)
            .min_by_key(|s| s.severity())
            .unwrap_or(IconState::Unknown)
    }

    /// The state implied by watches the user named EXPLICITLY, as
    /// `bridgewatch check --watch <id>` does: worst news wins, same severity
    /// order.
    ///
    /// ⛔ Naming a watch makes it the subject of the question, so a selection
    /// holding no primary watch is answered from all of them rather than from
    /// nothing. Folding primaries only (the tray rule) meant
    /// `check --watch hourly` reported `unknown` and exit 4 ("could not see")
    /// for a schedule whose verdict had been read perfectly well, and a
    /// failed schedule never reached exit 1. A selection that still holds a
    /// primary watch keeps the tray rule unchanged: a secondary watch cannot
    /// outvote a primary one just by being asked for alongside it.
    pub fn icon_from_selection(watches: &[WatchView]) -> IconState {
        if watches.iter().any(|w| w.role.is_primary()) {
            return Self::icon_from_watches(watches);
        }
        watches
            .iter()
            .filter_map(WatchView::row_state)
            .min_by_key(|s| s.severity())
            .unwrap_or(IconState::Unknown)
    }

    /// True while any watch has something in flight, which is what the poll
    /// policy keys the fast interval on.
    pub fn any_live(&self) -> bool {
        self.watches.iter().flat_map(|w| &w.rows).any(|r| r.live)
    }
}

/// What was read of a bridge's child: its jobs, `None` when it was not walked
/// into, and its own bridges, `None` when they were not asked for.
fn child_lists<'a>(
    bridge: &Bridge,
    detail: &'a PipelineDetail,
) -> (Option<&'a [Job]>, Option<&'a [Bridge]>) {
    let id = bridge.downstream_pipeline.as_ref().map(|d| d.id);
    let jobs = id.and_then(|id| detail.child_jobs.get(&id));
    let bridges = id.and_then(|id| detail.child_bridges.get(&id));
    (jobs.map(Vec::as_slice), bridges.map(Vec::as_slice))
}

/// Resolve one level of the bridge tree, deepest first.
///
/// Returns each bridge's verdict alongside its view, because the view keeps only
/// the verdict's word and the level above needs the structured answer to decide
/// whether a grandchild broke its parent.
///
/// `levels` is how many levels of child pipeline are read from here down.
fn resolve_bridges(
    bridges: &[Bridge],
    detail: &PipelineDetail,
    rules: &WatchRules,
    levels: u8,
    seen: &mut std::collections::HashSet<u64>,
) -> Vec<(BridgeVerdict, BridgeView)> {
    let mut out = Vec::with_capacity(bridges.len());
    for b in bridges {
        // A bridge is a job, so `ignore` removes it from every verdict and from
        // the rows, exactly as it does for one of the parent's own jobs.
        if bridge::own_class(b, rules) == JobClass::Ignored {
            continue;
        }
        let child_id = b.downstream_pipeline.as_ref().map(|d| d.id);
        let (child_jobs, child_bridges) = child_lists(b, detail);

        // A pipeline that has already been walked on this branch cannot be
        // walked again: ids are unique, so a repeat means a cycle, and a cycle
        // here would recurse until the stack ran out.
        let deeper = match child_id {
            Some(id) if seen.insert(id) => {
                let below = child_bridges.unwrap_or_default();
                resolve_bridges(below, detail, rules, levels.saturating_sub(1), seen)
            }
            _ => Vec::new(),
        };
        let nested: Vec<(String, BridgeVerdict)> = deeper
            .iter()
            .map(|(v, view)| (view.name.clone(), v.clone()))
            .collect();

        let known = deeper.iter().all(|(_, view)| view.known());
        let lane = bridge::lane(b, child_jobs, child_bridges, &nested, known, rules);
        let jobs = child_jobs
            .map(|js| {
                js.iter()
                    .map(|j| (job::classify(j, rules), j))
                    .filter(|(c, _)| *c != JobClass::Ignored)
                    .map(|(c, j)| JobView::from(j, c))
                    .collect()
            })
            .unwrap_or_default();

        let view = BridgeView {
            name: b.name.clone(),
            status: b.status.to_string(),
            verdict: lane.verdict.word().to_string(),
            verdict_jobs: lane.verdict.jobs().to_vec(),
            child_id,
            child_url: b
                .downstream_pipeline
                .as_ref()
                .and_then(|d| d.web_url.clone()),
            child_project_id: b.downstream_pipeline.as_ref().and_then(|d| d.project_id),
            dived: child_jobs.is_some(),
            jobs,
            bridges: deeper.into_iter().map(|(_, v)| v).collect(),
            web_url: b.web_url.clone(),
            order: (b.started_at.clone(), b.id),
            live: lane.live,
            unknown_status: lane.unknown.map(str::to_string),
            explained: lane.explained,
            unread: lane.unread,
            within_reach: levels > 0
                && (b.status.is_live() || rules.should_dive(&b.name, &b.status)),
        };
        out.push((lane.verdict, view));
    }
    out
}

/// Every pipeline the dive actually read jobs for, with its trigger job, walking the
/// bridge tree to whatever depth was fetched.
fn dived_pipelines<'a>(
    bridges: &'a [Bridge],
    detail: &'a PipelineDetail,
    rules: &WatchRules,
    seen: &mut std::collections::HashSet<u64>,
    out: &mut Vec<(&'a DownstreamPipeline, &'a Bridge)>,
) {
    for b in bridges {
        if bridge::own_class(b, rules) == JobClass::Ignored {
            continue;
        }
        let Some(down) = &b.downstream_pipeline else {
            continue;
        };
        if !seen.insert(down.id) {
            continue;
        }
        if detail.child_jobs.contains_key(&down.id) {
            out.push((down, b));
        }
        if let Some(nested) = detail.child_bridges.get(&down.id) {
            dived_pipelines(nested, detail, rules, seen, out);
        }
    }
}

/// Every bridge in the tree, flattened, parents before children.
fn flatten<'a>(views: &'a [BridgeView], out: &mut Vec<&'a BridgeView>) {
    for v in views {
        out.push(v);
        flatten(&v.bridges, out);
    }
}

/// The pipelines on the way down from the parent to pipeline `id`: the child,
/// then the grandchild, ending with `id` itself. Empty when no bridge leads to
/// it, which is what a marker in the parent's own jobs gives.
fn path_to(bridges: &[BridgeView], id: u64) -> Vec<u64> {
    for b in bridges {
        let Some(child) = b.child_id else { continue };
        if child == id {
            return vec![child];
        }
        let below = path_to(&b.bridges, id);
        if !below.is_empty() {
            return [vec![child], below].concat();
        }
    }
    Vec::new()
}

/// What broke in the lane that deployed, on either side of the marker.
#[derive(Default)]
struct LaneFailures {
    /// What did not start after the marker.
    before: Vec<String>,
    /// What did.
    after: Vec<String>,
}

impl LaneFailures {
    fn add(&mut self, name: &str, order_key: (Option<&str>, u64), marker: &MarkerJob) {
        let side = if marker.precedes(order_key) {
            &mut self.after
        } else {
            &mut self.before
        };
        side.push(name.to_string());
    }
}

/// What broke below one bridge: the blocking failures of its child, and of
/// everything under it that is part of the `path` to the marker or that failed.
///
/// A bridge off the path goes by its verdict, as a sibling at the top level
/// does, so one that is tolerated or still running adds nothing. A failed one
/// with no job to name is named by its trigger job, and compared with the marker
/// by when that started.
fn failures_below(bridge: &BridgeView, path: &[u64], marker: &MarkerJob, out: &mut LaneFailures) {
    for j in bridge.jobs.iter().filter(|j| j.class.is_blocking_failure()) {
        out.add(&j.name, (j.started_at.as_deref(), j.id), marker);
    }
    for b in &bridge.bridges {
        let failed = b.verdict == "failed" || b.verdict == "dead";
        if b.child_id.is_some_and(|id| path.contains(&id)) || !b.verdict_jobs.is_empty() && failed {
            failures_below(b, path, marker, out);
        } else if failed {
            out.add(&b.name, (b.order.0.as_deref(), b.order.1), marker);
        }
    }
}

/// Build the view for one pipeline.
///
/// `source` says whether the detail was genuinely read; see [`DetailSource`].
/// `script`, when present, replaces the icon rules for this watch. A script that
/// errors yields [`IconState::Unknown`] and the error is returned alongside, so
/// a broken script degrades to "I do not know" rather than to a wrong colour.
/// It is asked about a pipeline that was read whole and about no other: it
/// cannot see that a list is missing, and would judge the rest as if it were
/// everything.
pub fn evaluate_pipeline(
    detail: &PipelineDetail,
    source: DetailSource,
    watch: &Watch,
    rules: &WatchRules,
    script: Option<&VerdictScript>,
) -> (PipelineView, Option<String>) {
    let parent_classified: Vec<(JobClass, &Job)> = detail
        .jobs
        .iter()
        .map(|j| (job::classify(j, rules), j))
        .filter(|(c, _)| *c != JobClass::Ignored)
        .collect();

    let mut seen = std::collections::HashSet::new();
    let resolved = resolve_bridges(
        &detail.bridges,
        detail,
        rules,
        watch.dive.depth.max(1),
        &mut seen,
    );
    let bridges: Vec<BridgeView> = resolved.into_iter().map(|(_, v)| v).collect();

    let mut all_bridges: Vec<&BridgeView> = Vec::new();
    flatten(&bridges, &mut all_bridges);

    // Deploy markers are looked for in the parent and in every pipeline that was
    // walked into, at every level `dive.depth` reached. A child that was not
    // dived cannot contribute a marker, which is a real limitation of
    // `dive.bridges = ""` and is documented as one.
    let mut dived = Vec::new();
    let mut seen_scopes = std::collections::HashSet::new();
    dived_pipelines(&detail.bridges, detail, rules, &mut seen_scopes, &mut dived);

    let gated = |status: &Status, jobs: &[Job], bridges: &[Bridge]| {
        jobs.iter().any(|j| job::classify(j, rules).is_gate())
            || bridges
                .iter()
                .any(|b| bridge::own_class(b, rules).is_gate())
            || status.is_gate() && !bridge::explained(status, jobs, bridges, rules)
    };
    let parent = &detail.pipeline;
    let progress = bridge::progress(None, &parent.status, &detail.jobs, &detail.bridges, rules);
    let mut scopes = vec![deploy::JobScope {
        pipeline_id: parent.id,
        pipeline_live: progress.moves,
        starts_jobs: progress.starts_jobs,
        gated: gated(&parent.status, &detail.jobs, &detail.bridges),
        jobs: &detail.jobs,
    }];
    for (child, trigger) in &dived {
        // `dived_pipelines` lists only the children whose jobs are held.
        let jobs = &detail.child_jobs[&child.id];
        let bridges = detail.child_bridges.get(&child.id).map(Vec::as_slice);
        let bridges = bridges.unwrap_or_default();
        let trigger = Some(&trigger.status);
        let progress = bridge::progress(trigger, &child.status, jobs, bridges, rules);
        scopes.push(deploy::JobScope {
            pipeline_id: child.id,
            pipeline_live: progress.moves,
            starts_jobs: progress.starts_jobs,
            gated: gated(&child.status, jobs, bridges),
            jobs,
        });
    }

    let any_dead_bridge = all_bridges.iter().any(|b| b.verdict == "dead");
    // A live bridge whose child has not been read cannot have contributed a
    // marker yet: its child does not exist yet, or fetching it failed. When the
    // dive rules would walk into it, a marker may well be in there, and a
    // success elsewhere is not "deployed" until it has been looked at. That goes
    // for a trigger job that has ended while its child runs as well: without
    // `strategy: depend` it ends the moment the child exists. A bridge
    // the rules never walk into is left out, because nothing it holds could
    // ever be read, and waiting on it would hold every deploy back for a lane
    // the user said not to look at.
    let unread_live_carrier = all_bridges
        .iter()
        .find(|b| {
            b.verdict == "running" && !b.dived && b.within_reach && rules.may_carry_markers(&b.name)
        })
        .map(|b| b.name.as_str());
    let outcome = deploy::outcome(&scopes, rules, any_dead_bridge, unread_live_carrier);

    let mut post_deploy_failures = outcome
        .marker()
        .map(|m| deploy::post_deploy_failures(&scopes, rules, m))
        .unwrap_or_default();
    let mut marker_scope_failures = outcome
        .marker()
        .map(|m| deploy::marker_scope_failures(&scopes, rules, m))
        .unwrap_or_default();

    // The lane that deployed: every pipeline from the parent's child down to the
    // one holding the marker.
    let lane = outcome
        .marker()
        .map(|m| path_to(&bridges, m.pipeline_id))
        .unwrap_or_default();
    // ⛔ With `dive.depth` above 1 the marker can be in a grandchild. The bridge
    // it is under is then not the marker's own pipeline, and not a sibling
    // either: reading it as one let `sibling_failure = "ignore"`, which is about
    // the OTHER lanes, hide a failure in the lane that deployed. What broke under
    // it belongs with the marker's own pipeline instead.
    if let Some(marker) = outcome.marker()
        && let Some(carrier) = bridges
            .iter()
            .find(|b| b.child_id.is_some() && b.child_id == lane.first().copied())
    {
        let mut broke = LaneFailures::default();
        failures_below(carrier, &lane, marker, &mut broke);
        // The lane failed and nothing in it says why (a trigger job that failed
        // over a child that was cancelled, or a child that says that it failed and
        // has no job that did). It is still a failure to report, whatever else
        // failed after the marker in the parent or another lane.
        if carrier.verdict == "failed" && broke.before.is_empty() && broke.after.is_empty() {
            if carrier.verdict_jobs.is_empty() {
                broke.before.push(carrier.name.clone());
            } else {
                broke.before.extend(carrier.verdict_jobs.iter().cloned());
            }
        }
        // Both lists already hold some of these jobs: the marker's own pipeline,
        // and every job that started after the marker.
        for (all, lane) in [
            (&mut marker_scope_failures, broke.before),
            (&mut post_deploy_failures, broke.after),
        ] {
            all.extend(lane);
            all.sort();
            all.dedup();
        }
    }
    // Siblings are top-level bridges only: a failure further down has already
    // been carried up into its own parent bridge's verdict, and counting it
    // twice would make one break look like two.
    let sibling_failures: Vec<String> = bridges
        .iter()
        .filter(|b| b.verdict == "failed" || b.verdict == "dead")
        .filter(|b| b.child_id.is_none_or(|id| !lane.contains(&id)))
        .map(|b| b.name.clone())
        .collect();

    let parent_failures: Vec<String> = parent_classified
        .iter()
        .filter(|(c, _)| c.is_blocking_failure())
        .map(|(_, j)| j.name.clone())
        .collect();
    // The pipeline's own status, by the rule a child has ([`bridge::explained`]).
    // One thing more explains a word that is not known: a trigger job that has it
    // too, when it came up from the child and is explained there. That is a commit
    // on GitHub, which has the status of one of its runs.
    let own = &detail.pipeline.status;
    let came_up = |b: &BridgeView| b.explained && b.status == own.as_str();
    let explained = bridge::explained(own, &detail.jobs, &detail.bridges, rules)
        || matches!(own, Status::Unknown(_)) && bridges.iter().any(came_up);
    // ⛔ A pipeline that says that it failed and has nothing on its lists that is
    // why. One that failed before it had a single job is the plainest: a
    // `.gitlab-ci.yml` that does not parse, a GitHub run that ended
    // `startup_failure` (an invalid workflow file) or `timed_out` before a job
    // reported. Nothing below finds a failure there, and the row fell through
    // every rule to `succeeded_no_deploy`: the outline check, exit 0, no
    // `blocking_failure`. Only when its own lists were read: an empty or an old one
    // does not show what failed, and the row is `unknown` for that already.
    let failed_itself = matches!(source, DetailSource::Fetched | DetailSource::Partial)
        && own.is_failed()
        && !explained;
    // A parent job that failed AFTER the marker succeeded is a post-deploy
    // failure and takes that policy. Counting it here as well would let rule 1
    // fire first, so `post_deploy_failure = "downgrade"` could never apply to a
    // job in the parent even though README rule 6 says it does.
    // ⛔ Asked of each job, never of its name: a child's `lint` that failed after
    // the marker says nothing about the parent's `lint` that failed before it. A
    // failure of the pipeline itself has no job, so no time either, and no policy.
    let parent_blocking = failed_itself
        || match outcome.marker() {
            Some(marker) => parent_classified
                .iter()
                .any(|(c, j)| c.is_blocking_failure() && !marker.precedes(j.order_key())),
            None => !parent_failures.is_empty(),
        };

    let mut failures = parent_failures.clone();
    for b in &bridges {
        if b.verdict == "dead" {
            failures.push(b.name.clone());
        } else if b.verdict == "failed" {
            if b.verdict_jobs.is_empty() {
                failures.push(b.name.clone());
            } else {
                failures.extend(b.verdict_jobs.iter().cloned());
            }
        }
    }
    // A marker that failed inside a still-running child is a failure the bridge
    // verdict cannot report — the bridge reads `running` while any sibling job
    // is in flight — so the deploy outcome contributes its own names. Without
    // this the `blocking_failure` notification waits for the longest unrelated
    // job in that pipeline.
    if let DeployOutcome::Failed { jobs } = &outcome {
        for name in jobs {
            if !failures.contains(name) {
                failures.push(name.clone());
            }
        }
    }
    // There is no job to name, so the row says that it is the pipeline. Last,
    // because a click and the line of a log go by the first.
    if failed_itself {
        failures.push(format!("pipeline {}", detail.pipeline.status));
    }

    let warnings: Vec<String> = parent_classified
        .iter()
        .filter(|(c, _)| c.is_warning_failure())
        .map(|(_, j)| j.name.clone())
        .chain(
            all_bridges
                .iter()
                .filter(|b| b.verdict == "passed_with_warnings")
                .flat_map(|b| b.verdict_jobs.iter().cloned()),
        )
        .collect();

    // Every job waiting on a human, wherever it is. A gate inside a child whose
    // bridge already read `passed` still costs somebody a button press, and a
    // list that only covered `awaiting_gate` bridges would hide exactly those.
    let mut gates: Vec<String> = parent_classified
        .iter()
        .filter(|(c, _)| c.is_gate())
        .map(|(_, j)| j.name.clone())
        .chain(
            all_bridges
                .iter()
                .flat_map(|b| b.jobs.iter())
                .filter(|j| j.class.is_gate())
                .map(|j| j.name.clone()),
        )
        .collect();
    // ⛔ A manual trigger job is a gate itself and is in no job list. Without its
    // name here the row read `parked_gate` while `gate_opened` had nothing to
    // say. Only one with no child yet: once there is a child, what waits is in it.
    for b in &all_bridges {
        if b.verdict == "awaiting_gate" && b.child_id.is_none() && !gates.contains(&b.name) {
            gates.push(b.name.clone());
        }
    }

    let awaiting_gate =
        // A manual job in the PARENT parks the pipeline just as surely as a
        // manual child does. Reading only the bridges meant every project
        // without bridges — which is most of them — showed the outline check
        // where README rule 8 promises the hourglass.
        all_bridges.iter().any(|b| b.verdict == "awaiting_gate")
            || parent_classified.iter().any(|(c, _)| c.is_gate())
            // ⛔ And a pipeline whose own status is the gate, unless a job that is
            // ignored is why. GitHub's `conclusion: action_required` is
            // exactly that shape: a fork pull request waiting for a
            // maintainer's approval arrives SETTLED, with a non-success
            // conclusion and a job list of length zero, and it was 13% of all
            // runs in the sample the port was scoped from. Without this the row
            // falls through every rule to `succeeded_no_deploy` and an
            // unapproved run reads green. The list row is all there is, so it is
            // what answers.
            || (own.is_gate() && !explained);

    // A pipeline is live when a job or a bridge is actually in flight. Its own
    // `running` is not enough by itself: a parent sits `running` for as long as a
    // bridge waits on a manual child, and calling that "running" is exactly the
    // mistake this tool exists to stop making.
    //
    // ⛔ But when nothing waits on a person, it is: every job on the list has
    // finished and the pipeline has not, so there is more to come. A GitHub run
    // can be between two jobs there, the next of them not listed yet, and it
    // read green.
    //
    // ⛔ Nor is a job that is still `created` in a pipeline that has ended or stands at
    // a manual job: it waits for that one, and when it is optional, GitLab leaves it
    // like that for good. Counted as running, such a pipeline never ended, and a
    // `wait` for it neither.
    let left = |job: &Job| deploy::is_left(job, progress.starts_jobs);
    let anything_live = parent_classified
        .iter()
        .any(|(c, j)| c.is_live() && !left(j))
        || all_bridges.iter().any(|b| b.live)
        || (own.is_live() && !awaiting_gate && !explained);

    // ⛔ A status this build does not know may be one that says "failed". With
    // one of those anywhere, nothing says that nothing failed.
    let mut unknown_statuses: Vec<String> = parent_classified
        .iter()
        .filter(|(c, _)| *c == JobClass::Unknown)
        .map(|(_, j)| format!("{} ({})", j.name, j.status))
        .collect();
    for b in &all_bridges {
        let jobs = b.jobs.iter().filter(|j| j.class == JobClass::Unknown);
        unknown_statuses.extend(jobs.map(|j| format!("{} ({})", j.name, j.status)));
        let child = b.unknown_status.iter();
        unknown_statuses.extend(child.map(|status| format!("{} ({status})", b.name)));
    }
    if matches!(own, Status::Unknown(_)) && !explained {
        unknown_statuses.push(format!("the pipeline ({own})"));
    }

    let unread = all_bridges.iter().any(|b| b.unread);
    // A child that has passed does not park the row with an optional manual job that
    // nobody started. Unless the deploy waits for it: that one has not happened.
    let deploy_waits = scopes.iter().any(|s| s.waits_to_deploy(rules));

    let facts = PipelineFacts {
        deploy: &outcome,
        parent_blocking,
        bridge_failed_or_dead: all_bridges
            .iter()
            .any(|b| b.verdict == "failed" || b.verdict == "dead"),
        sibling_failure: !sibling_failures.is_empty(),
        post_deploy_failure: !post_deploy_failures.is_empty(),
        marker_scope_failure: !marker_scope_failures.is_empty(),
        detail_unavailable: source == DetailSource::Unavailable,
        anything_live,
        awaiting_gate: awaiting_gate || deploy_waits,
        // ⛔ And a child that was cancelled or skipped under a trigger job that did
        // not wait for it: that one is green, and so is the parent.
        parent_not_built: own.is_not_built()
            || all_bridges.iter().any(|b| {
                b.status == "success" && matches!(b.verdict.as_str(), "canceled" | "skipped")
            }),
        any_blocking_failure: !failures.is_empty(),
        sibling_policy: watch.sibling_failure,
        post_deploy_policy: watch.post_deploy_failure,
    };

    // A script is asked about such a status like about any other: it sees the raw
    // word, and what it answers is what the user wants it to mean.
    let whole = source == DetailSource::Fetched
        && !unread
        && (unknown_statuses.is_empty() || script.is_some());
    let state = match icon::state(&facts) {
        state if !whole && !state.holds_when_incomplete() => IconState::Unknown,
        state => state,
    };
    // `deploy_failures` is "what else broke in the pipeline carrying the
    // marker", whether that stopped the deploy or merely happened around it.
    let deploy_failures = match &outcome {
        DeployOutcome::Failed { jobs } => jobs.clone(),
        _ => marker_scope_failures,
    };

    drop(all_bridges);

    let mut view = PipelineView {
        id: detail.pipeline.id,
        iid: detail.pipeline.iid,
        sha: detail.pipeline.sha.clone(),
        sha7: detail.pipeline.sha7(),
        ref_name: detail.pipeline.ref_name.clone(),
        source: detail.pipeline.source.clone(),
        status: detail.pipeline.status.to_string(),
        web_url: detail.pipeline.web_url.clone(),
        state,
        deploy: outcome.word().to_string(),
        deploy_marker: outcome.marker().cloned(),
        deploy_failures,
        failures,
        warnings,
        gates,
        post_deploy_failures,
        sibling_failures,
        bridges,
        parent_jobs: parent_classified
            .iter()
            .map(|(c, j)| JobView::from(j, *c))
            .collect(),
        updated_at: detail.pipeline.updated_at.clone(),
        created_at: detail.pipeline.created_at.clone(),
        live: anything_live,
        eta: None,
        title: detail.pipeline.title.clone(),
        incomplete: !whole,
        unknown_statuses,
    };

    let mut script_error = None;
    if let Some(script) = script {
        let verdict = match source {
            DetailSource::Fetched => script.evaluate(&view),
            DetailSource::Partial | DetailSource::Stale | DetailSource::Unavailable => {
                Ok(IconState::Unknown)
            }
        };
        view.state = verdict.unwrap_or_else(|e| {
            script_error = Some(e.to_string());
            IconState::Unknown
        });
    }

    (view, script_error)
}
