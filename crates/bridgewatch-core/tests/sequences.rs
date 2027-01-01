// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! What happens BETWEEN polls. Every other test shows the poller one picture, or a few
//! that somebody thought of. Here a project goes its own way: jobs start, pass, fail and
//! are run again, pushes arrive, pipelines are cancelled and deleted, requests fail and
//! bridgewatch is restarted, and any number of these things happen before the next poll.
//! Three rules have to hold after every one of those polls:
//!
//! 1. What is on screen does not depend on what was seen before: see
//!    [`what_is_shown_is_what_a_first_look_would_show`].
//! 2. "Fixed again" belongs to one failure that was told: see
//!    [`fixed_again_is_said_once_for_a_failure_that_was_told_and_for_no_other`].
//! 3. What happens between two requests of ONE poll makes nothing `deployed` too early, and
//!    the next poll puts the rest right: see
//!    [`what_happens_while_a_poll_reads_is_right_one_poll_later`].
//!
//! The sequences are made up from [`SEED`], so they are the same on every machine. A test
//! that fails prints the seed, the number of the sequence and what happened in it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bridgewatch_core::client::http::{HttpRequest, HttpResponse, Transport};
use bridgewatch_core::client::{CiClient, ClientError, RequestRing};
use bridgewatch_core::config::Config;
use bridgewatch_core::notify::{Notification, NotifyKind};
use bridgewatch_core::poll::{Poller, Tick};
use bridgewatch_core::token::Secret;
use bridgewatch_core::verdict::{IconState, PipelineView, WatchView};
use serde_json::{Value, json};

/// What every sequence is made from. Another number is another set of sequences.
const SEED: u64 = 0x2026_1231;
/// How many sequences each of the three tests walks for each [`Kind`].
const SEQUENCES: u64 = 80;
/// How many polls one of them has.
const POLLS: u64 = 24;

/// SplitMix64: a few lines, and the same numbers everywhere.
#[derive(Debug)]
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> Option<T> {
        (!all.is_empty()).then(|| all[self.below(all.len())].clone())
    }
}

/// Whose answers the world gives.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// A parent pipeline with jobs of its own and trigger jobs, one of them nested.
    GitLab,
    /// On GitHub a push with three workflow runs, each one a row.
    Runs,
    /// The same with `group = "commit"`: the push is the row.
    Commits,
}

/// A job. Its status is GitLab's word.
#[derive(Debug, Clone)]
struct Job {
    id: u64,
    name: &'static str,
    status: &'static str,
    may_fail: bool,
    started: Option<u64>,
    /// The job it waits for.
    needs: Option<&'static str>,
}

/// A trigger job and its child, once it has one.
#[derive(Debug, Clone)]
struct Lane {
    id: u64,
    name: &'static str,
    /// `strategy: depend`: it has the status of its child.
    waits: bool,
    /// `allow_failure`.
    may_fail: bool,
    status: &'static str,
    started: Option<u64>,
    child: Option<Pipe>,
    /// What the child will be.
    plan: Pipe,
}

/// A pipeline or a workflow run. For [`Kind::Runs`] and [`Kind::Commits`]
/// also the push, whose lanes are its runs.
#[derive(Debug, Clone)]
struct Pipe {
    id: u64,
    status: &'static str,
    created: u64,
    /// Moves with the status and with nothing else, as little as GitLab promises.
    updated: u64,
    jobs: Vec<Job>,
    lanes: Vec<Lane>,
}

fn live(status: &str) -> bool {
    matches!(status, "created" | "pending" | "running" | "scheduled")
}

/// What GitLab cancels, a job as well as a pipeline: all that has not ended, and since
/// GitLab 18.2 that is what waits for a person too. `CANCELABLE_STATUSES` in its
/// `app/models/concerns/ci/has_status.rb` says so. Up to 18.1 `manual` was not among them:
/// [`a_pipeline_that_still_waits_after_it_was_canceled_is_not_noticed`] is what comes of that.
///
/// Since 18.6 a pipeline is asked for its own status (`cancelable?` in `ci/pipeline.rb`), so
/// one that has passed is refused, also when a job in it waits for an approval nobody gave.
fn cancelable_since_18_2(status: &str) -> bool {
    live(status) || status == "manual"
}

impl Pipe {
    fn new(jobs: Vec<Job>, lanes: Vec<Lane>) -> Self {
        Self {
            id: 0,
            status: "created",
            created: 0,
            updated: 0,
            jobs,
            lanes,
        }
    }

    /// Bring everything in line after something changed, from the bottom up.
    fn settle(&mut self, now: u64) {
        let of: HashMap<&str, &str> = self.jobs.iter().map(|j| (j.name, j.status)).collect();
        for job in &mut self.jobs {
            let Some(needs) = job.needs else { continue };
            job.status = match (job.status, of[needs]) {
                ("created", "success") => "pending",
                ("created", "failed" | "canceled" | "skipped") => "skipped",
                ("skipped", "pending" | "running") => "created",
                (own, _) => own,
            };
        }
        let mut all: Vec<(&str, bool)> = Vec::new();
        for job in &self.jobs {
            // A job that waits for a manual one or a delayed one stays `created` and does
            // not keep its pipeline from ending, or from saying that it waits.
            let waits = |status: &str| matches!(status, "manual" | "scheduled");
            let stranded =
                job.status == "created" && job.needs.is_some_and(|needs| waits(of[needs]));
            if !stranded && !waits(job.status) {
                all.push((job.status, job.may_fail));
            }
        }
        for lane in &mut self.lanes {
            if let Some(child) = &mut lane.child {
                child.settle(now);
                if lane.waits {
                    lane.status = match child.status {
                        "created" => "pending",
                        "manual" | "scheduled" => "running",
                        "skipped" => "failed",
                        other => other,
                    };
                }
            }
            all.push((lane.status, lane.may_fail));
        }
        let waits = |job: &Job| job.status == "manual" && !job.may_fail;
        let some = |wanted: &str| all.iter().any(|(s, _)| *s == wanted);
        let status = if all.iter().any(|(s, _)| live(s)) {
            match all.iter().all(|(s, _)| matches!(*s, "created" | "pending")) {
                true => "pending",
                false => "running",
            }
        } else if self.jobs.iter().any(waits) {
            "manual"
        } else if self.jobs.iter().any(|job| job.status == "scheduled") {
            "scheduled"
        } else if all.iter().any(|(s, may)| *s == "failed" && !may) {
            "failed"
        } else if some("canceled") {
            "canceled"
        } else {
            "success"
        };
        if status != self.status {
            self.status = status;
            self.updated = now;
        }
    }

    /// Every pipeline in here, itself first, by the lanes that lead to it.
    fn paths(&self) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new()];
        for (n, lane) in self.lanes.iter().enumerate() {
            for below in lane.child.iter().flat_map(Pipe::paths) {
                out.push([vec![n], below].concat());
            }
        }
        out
    }

    fn at(&mut self, path: &[usize]) -> &mut Pipe {
        path.iter().fold(self, |pipe, n| {
            pipe.lanes[*n].child.as_mut().expect("the path was taken")
        })
    }

    /// The pipelines its trigger jobs made, when there is a level left to read.
    fn children(&self, levels: u8) -> impl Iterator<Item = &Pipe> {
        let lanes = self.lanes.iter().filter(move |_| levels > 0);
        lanes.filter_map(|l| l.child.as_ref())
    }

    /// Whether anything in here still moves, as far down as is read.
    fn moves(&self, levels: u8) -> bool {
        live(self.status) || self.children(levels).any(|c| c.moves(levels - 1))
    }

    /// What its children say, as far down as is read.
    fn below(&self, levels: u8) -> Vec<(u64, &'static str, u64)> {
        let of = |c: &Pipe| [vec![(c.id, c.status, c.updated)], c.below(levels - 1)].concat();
        self.children(levels).flat_map(of).collect()
    }
}

/// The project, and what goes wrong with the next poll.
#[derive(Debug)]
struct World {
    kind: Kind,
    now: u64,
    ids: u64,
    /// What a push starts.
    plan: Pipe,
    /// The pipelines there are, oldest first.
    pipes: Vec<Pipe>,
    /// A request whose URL has this in it is answered with this status.
    refuses: Option<(String, u16)>,
    /// After this many more answers something happens, and the poll goes on reading: what
    /// the dice say, and without them a person starts `approve`.
    meanwhile: Option<(usize, Option<Dice>)>,
    /// How many requests were sent.
    asked: usize,
    /// What happened, for the message of a test that fails.
    story: Vec<String>,
}

fn job(name: &'static str) -> Job {
    Job {
        id: 0,
        name,
        status: "pending",
        may_fail: false,
        started: None,
        needs: None,
    }
}

fn lane(name: &'static str, waits: bool, plan: Pipe) -> Lane {
    Lane {
        id: 0,
        name,
        waits,
        may_fail: false,
        status: "created",
        started: None,
        child: None,
        plan,
    }
}

impl World {
    fn new(kind: Kind, dice: &mut Dice) -> Self {
        let after = |name, needs| Job {
            status: "created",
            needs: Some(needs),
            ..job(name)
        };
        let plan = match kind {
            Kind::GitLab => {
                let scan = lane(
                    "trigger:scan",
                    dice.percent(60),
                    Pipe::new(vec![job("scan")], vec![]),
                );
                let app = Pipe::new(vec![job("unit"), job("lint")], vec![scan]);
                let docs = Pipe::new(vec![job("spell"), job("lint")], vec![]);
                let mut jobs = vec![job("build"), after("deploy", "build")];
                jobs.push(Job {
                    may_fail: true,
                    ..job("flaky")
                });
                if dice.percent(30) {
                    jobs.push(Job {
                        status: "manual",
                        may_fail: true,
                        ..job("approve")
                    });
                    jobs.push(after("publish", "approve"));
                }
                let mut app = lane("trigger:app", dice.percent(60), app);
                app.may_fail = dice.percent(40);
                let docs = lane("trigger:docs", dice.percent(60), docs);
                Pipe::new(jobs, vec![app, docs])
            }
            Kind::Runs | Kind::Commits => {
                let run = |name, jobs| lane(name, true, Pipe::new(jobs, vec![]));
                let runs = [
                    run("CI", vec![job("build"), job("lint")]),
                    run("Deploy", vec![job("deploy"), job("lint")]),
                    run("Docs", vec![job("spell")]),
                ];
                Pipe::new(vec![], runs.to_vec())
            }
        };
        Self {
            kind,
            now: 0,
            ids: 100,
            plan,
            pipes: Vec::new(),
            refuses: None,
            meanwhile: None,
            asked: 0,
            story: Vec::new(),
        }
    }

    /// A project on GitLab that deploys twice, the second time when a person has started
    /// `approve`: in the pipeline itself and in the child of `trigger:app`. That job is
    /// optional, or the pipeline waits for it and says `manual`. Every trigger job `waits`
    /// for its child, or none does.
    fn with_approvals(waits: bool, dice: &mut Dice) -> Self {
        let mut deploys = |lanes: Vec<Lane>| {
            let after = |name, needs| Job {
                status: "created",
                needs: Some(needs),
                ..job(name)
            };
            let approve = Job {
                status: "manual",
                may_fail: dice.percent(50),
                ..job("approve")
            };
            let jobs = vec![job("build"), after("deploy", "build"), approve];
            Pipe::new([jobs, vec![after("publish", "approve")]].concat(), lanes)
        };
        let scan = lane("trigger:scan", waits, Pipe::new(vec![job("scan")], vec![]));
        let app = lane("trigger:app", waits, deploys(vec![scan]));
        let plan = deploys(vec![app]);
        Self {
            plan,
            ..Self::new(Kind::GitLab, dice)
        }
    }

    /// A poll has read one more answer.
    fn answered(&mut self) {
        match self.meanwhile.take() {
            Some((0, mut dice)) => {
                self.story.push("while the next poll reads:".into());
                let waiting = self.jobs(|job| job.status == "manual");
                let approve = match &mut dice {
                    Some(dice) => dice.of(&waiting).filter(|_| dice.percent(60)),
                    None => waiting.first().cloned(),
                };
                match (approve, dice) {
                    (Some((n, path, j)), _) => {
                        self.now += 5;
                        let what = self.rerun(n, &path, j, "pending");
                        self.pipes[n].settle(self.now);
                        self.story.push(what);
                    }
                    (None, Some(mut dice)) => self.step(&mut dice),
                    (None, None) => panic!("nothing waits for a person"),
                }
            }
            Some((more, dice)) => self.meanwhile = Some((more - 1, dice)),
            None => {}
        }
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    /// Give a pipeline its numbers. A workflow run exists with its push, a child only
    /// when its trigger job has run.
    fn start(&mut self, plan: &Pipe) -> Pipe {
        let mut pipe = plan.clone();
        pipe.id = self.id();
        (pipe.created, pipe.updated) = (self.now, self.now);
        for job in &mut pipe.jobs {
            job.id = self.id();
        }
        for lane in &mut pipe.lanes {
            lane.id = self.id();
            if self.kind != Kind::GitLab {
                lane.child = Some(self.start(&lane.plan));
            }
        }
        pipe
    }

    fn push(&mut self) -> String {
        let plan = self.plan.clone();
        let pipe = self.start(&plan);
        let id = pipe.id;
        self.pipes.push(pipe);
        if self.pipes.len() > 5 {
            self.pipes.remove(0);
        }
        format!("push {id}")
    }

    /// Every job of every pipeline that `which` picks: the pipeline, the lanes that lead
    /// down from it, and the job.
    fn jobs(&self, which: impl Fn(&Job) -> bool) -> Vec<(usize, Vec<usize>, usize)> {
        let mut out = Vec::new();
        for (n, pipe) in self.pipes.iter().enumerate() {
            for path in pipe.paths() {
                let jobs = pipe.clone().at(&path).jobs.clone();
                let picked = jobs.iter().enumerate().filter(|(_, job)| which(job));
                out.extend(picked.map(|(j, _)| (n, path.clone(), j)));
            }
        }
        out
    }

    /// A lane whose trigger job has not run yet.
    fn unborn(&self) -> Vec<(usize, Vec<usize>, usize)> {
        let mut out = Vec::new();
        for (n, pipe) in self.pipes.iter().enumerate() {
            for path in pipe.paths() {
                let lanes = pipe.clone().at(&path).lanes.clone();
                let waiting = lanes.iter().enumerate();
                let waiting = waiting.filter(|(_, l)| l.child.is_none() && live(l.status));
                out.extend(waiting.map(|(l, _)| (n, path.clone(), l)));
            }
        }
        out
    }

    fn end_of(dice: &mut Dice) -> &'static str {
        match dice.percent(60) {
            true => "success",
            false => "failed",
        }
    }

    /// Run a job again. It gets a new id, as on both providers.
    fn rerun(&mut self, n: usize, path: &[usize], j: usize, status: &'static str) -> String {
        let (id, now) = (self.id(), self.now);
        let job = &mut self.pipes[n].at(path).jobs[j];
        (job.id, job.status, job.started) = (id, status, (!live(status)).then_some(now));
        format!("{} again: {status}", job.name)
    }

    /// One thing happens.
    fn step(&mut self, dice: &mut Dice) {
        self.now += 1 + dice.below(40) as u64;
        let now = self.now;
        let done = |job: &Job| matches!(job.status, "success" | "failed" | "canceled");
        let what = match dice.below(20) {
            0 => self.push(),
            // A job or a whole pipeline runs again and is seen doing so.
            1 | 2 => match dice.of(&self.jobs(|job| job.status == "failed")) {
                Some((n, path, j)) => self.rerun(n, &path, j, "pending"),
                None => self.push(),
            },
            // All of a pipeline runs again and has ended before anybody looks.
            3 | 4 => match dice.of(&self.jobs(done)) {
                Some((n, path, _)) => {
                    let count = self.pipes[n].at(&path).jobs.len();
                    // It was running in between, and that moves the time.
                    self.pipes[n].at(&path).jobs[0].status = "running";
                    self.pipes[n].settle(now);
                    self.now += 5;
                    let mut said = Vec::new();
                    for j in 0..count {
                        let status = self.pipes[n].at(&path).jobs[j].status;
                        if !matches!(status, "manual" | "created" | "skipped") {
                            said.push(self.rerun(n, &path, j, Self::end_of(dice)));
                        }
                    }
                    said.join(", ")
                }
                None => self.push(),
            },
            5 => match dice.of(&self.jobs(|job| job.status == "manual")) {
                Some((n, path, j)) => self.rerun(n, &path, j, "pending"),
                None => return,
            },
            6 if self.pipes.len() > 1 => {
                let n = dice.below(self.pipes.len());
                match dice.percent(50) && self.kind == Kind::GitLab {
                    true => format!("{} is deleted", self.pipes.remove(n).id),
                    false => {
                        // One that has ended is refused, and such a child is passed over
                        // (`app/services/ci/cancel_pipeline_service.rb`).
                        let ended = |pipe: &Pipe| !cancelable_since_18_2(pipe.status);
                        if self.kind == Kind::GitLab && ended(&self.pipes[n]) {
                            return;
                        }
                        for path in self.pipes[n].paths() {
                            let pipe = self.pipes[n].at(&path);
                            if ended(pipe) {
                                continue;
                            }
                            let jobs = pipe.jobs.iter_mut().map(|j| &mut j.status);
                            let lanes = pipe.lanes.iter_mut().filter(|l| l.child.is_none());
                            let open = jobs.chain(lanes.map(|l| &mut l.status));
                            let open = open.filter(|s| cancelable_since_18_2(s));
                            open.for_each(|s| *s = "canceled");
                        }
                        format!("{} is canceled", self.pipes[n].id)
                    }
                }
            }
            roll => {
                let moving = self.jobs(|job| matches!(job.status, "pending" | "running"));
                match (dice.of(&moving), dice.of(&self.unborn())) {
                    (at, Some((n, path, l))) if at.is_none() || roll % 4 == 0 => {
                        let lane = self.pipes[n].at(&path).lanes[l].clone();
                        let child = self.start(&lane.plan);
                        let what = format!("{} starts {}", lane.name, child.id);
                        let lane = &mut self.pipes[n].at(&path).lanes[l];
                        (lane.child, lane.started) = (Some(child), Some(now));
                        if !lane.waits {
                            lane.status = "success";
                        }
                        what
                    }
                    (Some((n, path, j)), _) => {
                        let job = &mut self.pipes[n].at(&path).jobs[j];
                        match job.status {
                            "pending" => (job.status, job.started) = ("running", Some(now)),
                            _ => job.status = Self::end_of(dice),
                        }
                        format!("{} {}", job.name, job.status)
                    }
                    (None, _) => self.push(),
                }
            }
        };
        let now = self.now;
        self.pipes.iter_mut().for_each(|pipe| pipe.settle(now));
        self.story.push(what);
    }

    /// Every trigger job that has not run yet makes its child.
    fn trigger(&mut self) {
        for (n, path, l) in self.unborn() {
            let plan = self.pipes[n].at(&path).lanes[l].plan.clone();
            let child = self.start(&plan);
            let lane = &mut self.pipes[n].at(&path).lanes[l];
            (lane.child, lane.started, lane.status) = (Some(child), Some(self.now), "success");
        }
    }

    /// Everything that still moves passes, and then a push passes as a whole.
    fn all_pass(&mut self) {
        self.push();
        for _ in 0..4 {
            self.now += 60;
            self.trigger();
            for (n, path, j) in self.jobs(|job| matches!(job.status, "pending" | "running")) {
                let job = &mut self.pipes[n].at(&path).jobs[j];
                (job.status, job.started) = ("success", Some(self.now));
            }
            let now = self.now;
            self.pipes.iter_mut().for_each(|pipe| pipe.settle(now));
        }
        self.story.push("everything passes".into());
    }

    fn time(&self, at: u64) -> String {
        let base: jiff::Timestamp = "2026-12-01T00:00:00Z".parse().expect("a time");
        (base + jiff::SignedDuration::from_secs(at as i64)).to_string()
    }

    fn gitlab(&self, pipe: &Pipe) -> Value {
        json!({
            "id": pipe.id, "iid": pipe.id, "project_id": 1, "sha": format!("{:040x}", pipe.id),
            "ref": "main", "source": "push", "status": pipe.status,
            "created_at": self.time(pipe.created), "updated_at": self.time(pipe.updated),
        })
    }

    /// GitHub's two words for one of GitLab's.
    fn github(status: &str) -> (&'static str, Option<&'static str>) {
        match status {
            "created" | "pending" => ("queued", None),
            "running" => ("in_progress", None),
            "success" => ("completed", Some("success")),
            "failed" => ("completed", Some("failure")),
            _ => ("completed", Some("cancelled")),
        }
    }

    /// The pipeline with this id, a child or a run as well as a parent.
    fn find(&self, id: u64) -> Option<Pipe> {
        self.pipes.iter().find_map(|pipe| {
            let mut paths = pipe.paths().into_iter();
            paths.find_map(|path| Some(pipe.clone().at(&path).clone()).filter(|p| p.id == id))
        })
    }

    fn answer(&self, path: &str) -> Option<Value> {
        let listed = |path: &str| path.split('?').next().map(str::to_string);
        let parts: Vec<String> = listed(path)?.split('/').map(str::to_string).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let time = |at: Option<u64>| at.map(|at| self.time(at));
        match parts.as_slice() {
            [.., "projects", "1", "pipelines"] => {
                Some(self.pipes.iter().rev().map(|p| self.gitlab(p)).collect())
            }
            [.., "pipelines", id, "jobs"] => {
                let jobs = self.find(id.parse().ok()?)?.jobs.into_iter();
                Some(
                    jobs.map(|j| {
                        json!({
                            "id": j.id, "name": j.name, "status": j.status, "stage": "test",
                            "allow_failure": j.may_fail, "started_at": time(j.started),
                        })
                    })
                    .collect(),
                )
            }
            [.., "pipelines", id, "bridges"] => {
                let lanes = self.find(id.parse().ok()?)?.lanes.into_iter();
                Some(
                    lanes
                        .map(|l| {
                            json!({
                                "id": l.id, "name": l.name, "status": l.status, "stage": "trigger",
                                "allow_failure": l.may_fail, "started_at": time(l.started),
                                "downstream_pipeline": l.child.as_ref().map(|c| self.gitlab(c)),
                            })
                        })
                        .collect(),
                )
            }
            [.., "actions", "runs"] => {
                let mut runs = Vec::new();
                for push in &self.pipes {
                    for run in &push.lanes {
                        let child = run.child.as_ref().expect("a run exists with its push");
                        let (status, conclusion) = Self::github(child.status);
                        runs.push(json!({
                            "id": child.id, "name": run.name, "run_number": child.id,
                            "head_sha": format!("{:040x}", push.id), "head_branch": "main",
                            "event": "push", "status": status, "conclusion": conclusion,
                            "created_at": self.time(push.created),
                            "updated_at": self.time(child.updated),
                            "run_started_at": self.time(push.created),
                        }));
                    }
                }
                runs.reverse();
                Some(json!({ "total_count": runs.len(), "workflow_runs": runs }))
            }
            [.., "actions", "runs", id, "jobs"] => {
                let jobs = self.find(id.parse().ok()?)?.jobs;
                let jobs: Vec<Value> = jobs
                    .iter()
                    .map(|j| {
                        let (status, conclusion) = Self::github(j.status);
                        json!({
                            "id": j.id, "name": j.name, "status": status,
                            "conclusion": conclusion, "started_at": time(j.started),
                        })
                    })
                    .collect();
                Some(json!({ "total_count": jobs.len(), "jobs": jobs }))
            }
            [.., "annotations"] => Some(json!([])),
            _ => None,
        }
    }
}

/// The world, as a server.
#[derive(Debug, Clone)]
struct Server(Arc<Mutex<World>>);

impl Server {
    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0
            .lock()
            .expect("nothing panics while it holds the world")
    }
}

#[async_trait::async_trait]
impl Transport for Server {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ClientError> {
        let mut world = self.world();
        world.asked += 1;
        if let Some((part, status)) = &world.refuses
            && request.url.contains(part)
        {
            return Ok(HttpResponse::plain(*status, "{}"));
        }
        let answer = world.answer(&request.path);
        world.answered();
        Ok(match answer {
            Some(body) => HttpResponse::plain(200, &body.to_string()),
            None => HttpResponse::plain(404, "{}"),
        })
    }
}

/// The settings of one sequence.
fn settings(kind: Kind, dice: &mut Dice) -> Config {
    let mut watch = String::new();
    if kind == Kind::Commits {
        watch += "group = \"commit\"\n";
    }
    if dice.percent(60) {
        watch += "deploy_markers = [\"deploy\"]\n";
    }
    if dice.percent(50) {
        watch += "dive = { depth = 2 }\n";
    }
    let jobs = [
        "",
        "\"lint\" = \"ignore\"",
        "\"lint\" = \"warning\"",
        "\"lint\" = \"ignore\", \"scan\" = \"ignore\"",
        "\"trigger:docs\" = \"ignore\", \"Docs\" = \"ignore\"",
    ];
    watch += &format!("jobs = {{ {} }}\n", jobs[dice.below(jobs.len())]);
    load(kind, &watch)
}

/// The settings for a world of this kind, with these lines for its watch.
fn load(kind: Kind, watch: &str) -> Config {
    let (account, project) = match kind {
        Kind::GitLab => ("", "1"),
        _ => ("provider = \"github\"\n", "\"acme-corp/monorepo\""),
    };
    let raw = format!(
        r#"
        [accounts.a]
        token = {{ env = "T" }}
        rate_limit_backoff = {{ max_secs = 1 }}
        {account}
        [[watches]]
        id = "w"
        account = "a"
        project = {project}
        ref = "main"
        sources = ["push"]
        poll = {{ live_secs = 1, idle_secs = 1 }}
        {watch}
        "#
    );
    bridgewatch_core::config::parse_str(&raw, std::path::Path::new("t.toml"))
        .expect("the settings load")
        .config
}

fn poller(config: &Config, server: &Server) -> Poller {
    let ring = RequestRing::new(1);
    let client = bridgewatch_core::client::client_for(
        &config.accounts["a"],
        &Secret::new("T"),
        Arc::new(server.clone()),
        ring.clone(),
    )
    .expect("a client");
    let clients: BTreeMap<String, Arc<dyn CiClient>> = BTreeMap::from([("a".into(), client)]);
    Poller::with_clients(config, clients, ring).expect("a poller")
}

/// What one sequence came to: nothing, or what was wrong after which poll.
type Outcome = Result<(), String>;

/// A file for the notifications that were sent, gone with the sequence.
struct LedgerFile(PathBuf);

impl Drop for LedgerFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

/// Walk every sequence of every kind side by side, so that the second a poller waits
/// after a refused request is waited once. Each kind has a thread of its own.
fn walk<F>(sequence: impl Fn(Kind, u64) -> F + Sync)
where
    F: Future<Output = Outcome>,
{
    let of_kind = |kind: Kind| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let all = (0..SEQUENCES).map(|n| sequence(kind, n));
        let outcomes = runtime.block_on(futures_util::future::join_all(all));
        let wrong: Vec<(usize, String)> = outcomes
            .into_iter()
            .enumerate()
            .filter_map(|(n, outcome)| Some((n, outcome.err()?)))
            .collect();
        let (n, shortest) = wrong.iter().min_by_key(|(_, text)| text.len())?;
        let of = wrong.len();
        Some(format!(
            "{kind:?}: {of} of {SEQUENCES} sequences. Number {n}:\n{shortest}\n"
        ))
    };
    let of_kind = &of_kind;
    let report: Vec<String> = std::thread::scope(|threads| {
        let kinds = [Kind::GitLab, Kind::Runs, Kind::Commits];
        let kinds = kinds.map(|kind| threads.spawn(move || of_kind(kind)));
        let ended = kinds.into_iter().map(|k| k.join().expect("it ends"));
        ended.flatten().collect()
    });
    assert!(report.is_empty(), "seed {SEED:#x}\n{}", report.join("\n"));
}

/// The first number of a sequence. The three tests walk different ones.
fn dice(test: u64, kind: Kind, n: u64) -> Dice {
    let mut first = Dice(SEED ^ (test << 40) ^ ((kind as u64) << 32) ^ n);
    Dice(first.next())
}

fn watch(tick: &Tick) -> &WatchView {
    &tick.snapshot.watches[0]
}

/// ⛔ A poller that has been running for hours shows the rows that one shows that was
/// started this second, all of them and everything about them. What it keeps is there to
/// save requests, never to answer for something that has changed since.
///
/// Three things differ on purpose, and nothing else may:
///
/// - After a request that was refused, the running one still shows what it last read. It
///   is compared again after the next poll that reads everything.
/// - A job that runs again in a child pipeline, when everything had ended and a trigger
///   job on the way to it does not wait for its child. GitLab leaves the parent as it was
///   then, so nothing says that there is something to read (docs/verdicts.md, "Known
///   limits"). Such a row is compared again when that parent has changed, which can be
///   a child itself. [`a_child_that_runs_again_under_a_settled_parent_is_not_noticed`]
///   has two of them written out.
/// - Nothing on GitHub: a run that is started again always says so.
#[test]
fn what_is_shown_is_what_a_first_look_would_show() {
    walk(|kind, n| async move {
        let mut dice = dice(1, kind, n);
        let config = settings(kind, &mut dice);
        let server = Server(Arc::new(Mutex::new(World::new(kind, &mut dice))));
        let mut running = poller(&config, &server);
        let mut ended = HashMap::new();
        for _ in 0..POLLS {
            for _ in 0..dice.below(7) {
                server.world().step(&mut dice);
            }
            let refused = dice.percent(8).then(|| {
                let part = dice.of(&["pipelines?", "runs?", "/jobs", "/bridges"]);
                let status = dice.of(&[403, 404, 500]);
                (part.unwrap_or_default().to_string(), status.unwrap_or(500))
            });
            if let Some((part, status)) = refused {
                let mut world = server.world();
                world.story.push(format!("{status} for {part}"));
                world.refuses = Some((part, status));
            }
            let mut shown = running.tick().await;
            server.world().refuses = None;
            if watch(&shown).error.is_some() {
                // It sits out the next second.
                tokio::time::sleep(std::time::Duration::from_millis(1_050)).await;
                shown = running.tick().await;
            }
            let first = poller(&config, &server).tick().await;
            server.world().story.push("poll".into());

            let mut quiet = Vec::new();
            for pipe in &server.world().pipes {
                let depth = config.watches[0].dive.depth;
                if unheard(pipe, depth, &mut ended) && kind == Kind::GitLab {
                    quiet.push(pipe.id);
                }
            }
            let rows = |tick: &Tick| -> Vec<Value> {
                let rows = watch(tick).rows.iter();
                let rows = rows.filter(|row| !quiet.contains(&row.id));
                rows.map(|row| serde_json::to_value(row).expect("a row"))
                    .collect()
            };
            let (shown, first) = (rows(&shown), rows(&first));
            if shown != first {
                let said = |rows: &[Value]| -> String {
                    let of = |row: &Value| {
                        format!(
                            "{} {} {} {}",
                            row["id"], row["state"], row["live"], row["failures"]
                        )
                    };
                    rows.iter().map(of).collect::<Vec<_>>().join("; ")
                };
                let story = server.world().story.join("\n  ");
                let mut others = Vec::new();
                differ("", &json!(shown), &json!(first), &mut others);
                return Err(format!(
                    "  {story}\nshown:       {}\nfirst look:  {}\n{}\n{}",
                    said(&shown),
                    said(&first),
                    others.join("\n"),
                    toml_of(&config)
                ));
            }
        }
        Ok(())
    });
}

/// What a pipeline and its children said when they were last read, for each one in which
/// nothing moved any more.
type Ended = HashMap<u64, ((&'static str, u64), Vec<(u64, &'static str, u64)>)>;

/// Whether something below this pipeline has changed that it says nothing of itself.
/// `levels` is how many levels below it `dive.depth` reads: what still moves further down
/// is not known, and does not keep the row from being settled.
fn unheard(pipe: &Pipe, levels: u8, ended: &mut Ended) -> bool {
    let own = (pipe.status, pipe.updated);
    let now = pipe.below(levels);
    match ended.get(&pipe.id) {
        // It is not read again, and nothing below it either.
        Some((before, below)) if *before == own && *below != now => return true,
        _ if pipe.moves(levels) => ended.remove(&pipe.id),
        _ => ended.insert(pipe.id, (own, now)),
    };
    let children = pipe.children(levels);
    children.fold(false, |any, child| unheard(child, levels - 1, ended) | any)
}

/// What comes of `lint` in the child of a pipeline that has deployed, when the child runs
/// again after the first poll: the row of the poller that runs on, and the row of a first
/// look, each with its state, whether it is live, the status of `lint`, and whether that
/// is the new run of it.
///
/// No trigger job here has `strategy: depend`. So the pipeline has passed although `lint`
/// failed in its child, and the child has ended although its own child still scans.
async fn runs_again(depth: u8, again: impl Fn(&mut World)) -> (Value, Value) {
    let scan = Pipe::new(vec![job("scan")], vec![]);
    let scan = lane("trigger:scan", false, scan);
    let app = Pipe::new(vec![job("unit"), job("lint")], vec![scan]);
    let app = lane("trigger:app", false, app);
    let mut world = World {
        kind: Kind::GitLab,
        now: 0,
        ids: 100,
        plan: Pipe::new(vec![job("build"), job("deploy")], vec![app]),
        pipes: Vec::new(),
        refuses: None,
        meanwhile: None,
        asked: 0,
        story: Vec::new(),
    };
    world.push();
    world.trigger();
    world.trigger();
    world.now += 60;
    let jobs: [(&[usize], usize, &'static str); 5] = [
        (&[], 0, "success"),
        (&[], 1, "success"),
        (&[0], 0, "success"),
        (&[0], 1, "failed"),
        (&[0, 0], 0, "running"),
    ];
    for (path, j, status) in jobs {
        world.rerun(0, path, j, status);
    }
    world.pipes[0].settle(world.now);
    let before = world.pipes[0].at(&[0]).jobs[1].id;

    let lines = format!("deploy_markers = [\"deploy\"]\ndive = {{ depth = {depth} }}\n");
    let config = load(Kind::GitLab, &lines);
    let server = Server(Arc::new(Mutex::new(world)));
    let said = |tick: &Tick| {
        let row = serde_json::to_value(&watch(tick).rows[0]).expect("a row");
        let lint = &row["bridges"][0]["jobs"][1];
        assert_eq!(lint["name"], "lint");
        json!([
            row["state"],
            row["live"],
            lint["status"],
            lint["id"] != before
        ])
    };
    let mut running = poller(&config, &server);
    let at_first = said(&running.tick().await);
    let live = depth > 1;
    assert_eq!(
        at_first,
        json!(["deployed_with_failure", live, "failed", false])
    );
    again(&mut server.world());
    let shown = said(&running.tick().await);
    (shown, said(&poller(&config, &server).tick().await))
}

/// Somebody runs `lint` again, and it waits for a runner when the next poll comes.
fn lint_waits(world: &mut World) {
    world.now += 60;
    world.rerun(0, &[0], 1, "pending");
    world.pipes[0].settle(world.now);
}

/// The whole child runs again between two polls and ends as before.
fn all_ends_the_same(world: &mut World) {
    world.now += 60;
    world.rerun(0, &[0], 0, "running");
    world.pipes[0].settle(world.now);
    world.now += 5;
    world.rerun(0, &[0], 0, "success");
    world.rerun(0, &[0], 1, "failed");
    world.pipes[0].settle(world.now);
}

/// ⚠️ Not what it should be, but what it is: docs/verdicts.md names it under "Known
/// limits". The pipeline and its child have ended, and nothing that `dive.depth = 1` reads
/// says that a job in the child runs again. Two of 1,000 sequences came to it while a
/// pipeline one level further down still ran, which is not read either.
#[tokio::test]
async fn a_child_that_runs_again_under_a_settled_parent_is_not_noticed() {
    let (shown, first) = runs_again(1, lint_waits).await;
    assert_eq!(
        shown,
        json!(["deployed_with_failure", false, "failed", false])
    );
    assert_eq!(first, json!(["deployed", true, "pending", true]));

    let (shown, first) = runs_again(1, all_ends_the_same).await;
    assert_eq!(
        shown,
        json!(["deployed_with_failure", false, "failed", false])
    );
    assert_eq!(
        first,
        json!(["deployed_with_failure", false, "failed", true])
    );
}

/// ⚠️ Another one of the "Known limits". A pipeline waits for a person and is canceled, and
/// GitLab up to 18.1 leaves the job that waits as it is. So the pipeline says `manual`, with
/// the same time as before, and only the job behind that one is canceled. Nothing says that
/// there is something to read until the next thing happens in the pipeline.
#[tokio::test]
async fn a_pipeline_that_still_waits_after_it_was_canceled_is_not_noticed() {
    let approve = Job {
        status: "manual",
        ..job("approve")
    };
    let after = Job {
        status: "created",
        needs: Some("approve"),
        ..job("publish")
    };
    let mut world = World::new(Kind::GitLab, &mut Dice(1));
    world.plan = Pipe::new(vec![job("deploy"), approve, after], vec![]);
    world.push();
    world.now = 60;
    world.rerun(0, &[], 0, "success");
    world.pipes[0].settle(60);
    let config = load(Kind::GitLab, "deploy_markers = [\"deploy\", \"publish\"]\n");
    let server = Server(Arc::new(Mutex::new(world)));
    let row = |tick: &Tick| {
        let row = serde_json::to_value(&watch(tick).rows[0]).expect("a row");
        json!([row["state"], row["live"], row["parent_jobs"][2]["status"]])
    };
    let mut running = poller(&config, &server);
    let seen = row(&running.tick().await);
    assert_eq!(seen, json!(["deployed", false, "created"]));

    {
        let mut world = server.world();
        world.now = 120;
        world.pipes[0].jobs[2].status = "canceled";
        world.pipes[0].settle(120);
        let said = (world.pipes[0].status, world.pipes[0].updated);
        assert_eq!(said, ("manual", 60));
    }
    let seen = row(&running.tick().await);
    let first = row(&poller(&config, &server).tick().await);
    assert_eq!(seen, json!(["deployed", false, "created"]));
    assert_eq!(first, json!(["deployed", false, "canceled"]));

    {
        let mut world = server.world();
        world.now = 180;
        world.rerun(0, &[], 1, "pending");
        world.pipes[0].settle(180);
    }
    let seen = row(&running.tick().await);
    let first = row(&poller(&config, &server).tick().await);
    assert_eq!((&seen[2], &seen), (&json!("canceled"), &first));
}

/// The first of the two with `dive.depth = 2`. The pipeline that still runs is read now,
/// so the row is live, is asked for again, and says what a first look says.
#[tokio::test]
async fn lint_that_runs_again_is_noticed_while_a_pipeline_that_is_read_still_runs() {
    let (shown, first) = runs_again(2, lint_waits).await;
    assert_eq!(shown, json!(["deployed", true, "pending", true]));
    assert_eq!(first, shown);
}

/// The same for the second of them.
#[tokio::test]
async fn a_child_that_ends_the_same_is_noticed_while_a_pipeline_that_is_read_still_runs() {
    let (shown, first) = runs_again(2, all_ends_the_same).await;
    assert_eq!(
        shown,
        json!(["deployed_with_failure", true, "failed", true])
    );
    assert_eq!(first, shown);
}

/// The deploy in this row that is on its way, or whose job before it is, by what the row
/// itself shows of its jobs and of those of its children. A `created` one behind a job that
/// waits for a person is not.
fn on_its_way(row: &Value) -> Option<String> {
    let moves = |status: &Value| matches!(status.as_str(), Some("pending" | "running"));
    let jobs = row["jobs"].as_array().or(row["parent_jobs"].as_array());
    let jobs = jobs.into_iter().flatten();
    let status = |name: &str| {
        jobs.clone()
            .find(|j| j["name"] == name)
            .map(|j| &j["status"])
    };
    for (deploy, before) in [("deploy", "build"), ("publish", "approve")] {
        let Some(own) = status(deploy) else { continue };
        if moves(own) || own == "created" && status(before).is_some_and(moves) {
            return Some(format!("{deploy} is {own}"));
        }
    }
    let below = row["bridges"].as_array().into_iter().flatten();
    below.filter_map(on_its_way).next()
}

/// ⛔ A poll is several requests, and the project goes on between two of them. A pipeline is
/// asked how it is doing before its jobs are read, so it can say that it has ended, or that
/// it waits for a person, and a job in it runs. Three things hold all the same:
///
/// - Nothing is deployed while another deploy is on its way ([`on_its_way`]).
/// - The next poll shows what a first look shows. Where no trigger job waits for its child,
///   that is not asked: see [`what_is_shown_is_what_a_first_look_would_show`].
/// - When everything has ended, nothing is live: what ran is asked for until it has ended.
///   On GitLab a poll is one request then, the list. Jobs that wait for a person nobody
///   sends, and those behind them, are not asked for.
///
/// ⚠️ A pipeline with a trigger job that waits for such a child has not ended: GitLab says
/// that it runs. It is asked for, and a job of its own that is still `created` is live.
#[test]
fn what_happens_while_a_poll_reads_is_right_one_poll_later() {
    walk(|kind, n| async move {
        let mut dice = dice(3, kind, n);
        let waits = dice.percent(50);
        let mut lines = format!("dive = {{ depth = {} }}\n", 1 + dice.below(2));
        lines += "deploy_markers = [\"deploy\", \"publish\"]\n";
        if kind == Kind::Commits {
            lines += "group = \"commit\"\n";
        }
        let config = load(kind, &lines);
        let world = match kind {
            Kind::GitLab => World::with_approvals(waits, &mut dice),
            _ => World::new(kind, &mut dice),
        };
        let server = Server(Arc::new(Mutex::new(world)));
        let mut running = poller(&config, &server);
        // Every round is three polls.
        let rounds = POLLS / 2;
        for round in 0..=rounds {
            // A push that has just passed is read for the first time by the next poll, all but
            // what waits for a person.
            if round == rounds || dice.percent(30) {
                server.world().all_pass();
            }
            if round < rounds {
                for _ in 0..dice.below(4) {
                    server.world().step(&mut dice);
                }
                let meanwhile = (dice.below(6), Some(Dice(dice.next())));
                server.world().meanwhile = Some(meanwhile);
            }
            let rows = |tick: &Tick| -> Vec<Value> {
                let rows = watch(tick).rows.iter();
                rows.map(|row| serde_json::to_value(row).expect("a row"))
                    .collect()
            };
            let during = running.tick().await;
            server.world().meanwhile = None;
            server.world().story.push("poll, and one more".into());
            if watch(&during).error.is_some() {
                // A pipeline was deleted in between. The next second is sat out.
                tokio::time::sleep(std::time::Duration::from_millis(1_050)).await;
            }
            let after = rows(&running.tick().await);
            let first = rows(&poller(&config, &server).tick().await);

            let wrong = |what: String| {
                let story = server.world().story.join("\n  ");
                Err(format!("  {story}\n{what}\n{}", toml_of(&config)))
            };
            for row in rows(&during).iter().chain(&after) {
                let out = matches!(row["state"].as_str(), Some(s) if s.starts_with("deployed"));
                if let Some(deploy) = on_its_way(row).filter(|_| out) {
                    return wrong(format!("{} {}, and {deploy}", row["id"], row["state"]));
                }
            }
            if (waits || kind != Kind::GitLab) && after != first {
                let mut others = Vec::new();
                differ("", &json!(after), &json!(first), &mut others);
                return wrong(others.join("\n"));
            }
            if round < rounds {
                continue;
            }
            let pipes = server.world().pipes.clone();
            let run_on: Vec<u64> = pipes
                .iter()
                .filter(|p| live(p.status))
                .map(|p| p.id)
                .collect();
            let ended = |row: &&Value| !run_on.iter().any(|id| row["id"] == *id);
            if let Some(row) = after.iter().filter(ended).find(|row| row["live"] == true) {
                return wrong(format!("{} {} is live", row["id"], row["state"]));
            }
            if run_on.is_empty() && kind == Kind::GitLab {
                server.world().asked = 0;
                running.tick().await;
                let asked = server.world().asked;
                if asked != 1 {
                    return wrong(format!("{asked} requests for nothing that moves"));
                }
            }
        }
        Ok(())
    });
}

/// ⛔ One of them written out, under a pipeline that has passed: its trigger job does not
/// wait, so nothing says of the pipeline that there is more to read. The child says that it
/// has passed, its optional `approve` is started, and then its jobs are read. The row runs,
/// and it is asked for again although the child says the same word with the same time as
/// before: that is what a GitLab that sends no time for a child looks like.
#[tokio::test]
async fn a_job_that_was_started_while_its_child_was_read_is_asked_for_until_it_has_ended() {
    let after = Job {
        status: "created",
        needs: Some("approve"),
        ..job("publish")
    };
    let approve = Job {
        status: "manual",
        may_fail: true,
        ..job("approve")
    };
    let child = Pipe::new(vec![job("unit"), approve, after], vec![]);
    let mut world = World::new(Kind::GitLab, &mut Dice(1));
    let app = lane("trigger:app", false, child);
    world.plan = Pipe::new(vec![job("deploy")], vec![app]);
    world.push();
    world.trigger();
    world.now = 60;
    world.rerun(0, &[], 0, "success");
    world.rerun(0, &[0], 0, "success");
    world.pipes[0].settle(60);
    let said = (
        world.pipes[0].at(&[0]).status,
        world.pipes[0].at(&[0]).updated,
    );
    assert_eq!(said, ("success", 60));
    let config = load(Kind::GitLab, "deploy_markers = [\"deploy\", \"publish\"]\n");
    let server = Server(Arc::new(Mutex::new(world)));
    let row = |tick: &Tick| {
        let row = serde_json::to_value(&watch(tick).rows[0]).expect("a row");
        let jobs = &row["bridges"][0]["jobs"];
        json!([
            row["state"],
            row["live"],
            jobs[1]["status"],
            jobs[2]["status"]
        ])
    };

    let mut running = poller(&config, &server);
    // After the list, and the jobs and trigger jobs of the pipeline.
    server.world().meanwhile = Some((2, None));
    let seen = row(&running.tick().await);
    assert_eq!(seen, json!(["running", true, "pending", "created"]));

    // Both have ended before the next poll, and the child looks as it did before.
    {
        let mut world = server.world();
        world.now = 120;
        world.rerun(0, &[0], 1, "success");
        world.rerun(0, &[0], 2, "success");
        world.pipes[0].settle(120);
        world.pipes[0].at(&[0]).updated = 60;
    }
    let seen = row(&running.tick().await);
    assert_eq!(seen, json!(["deployed", false, "success", "success"]));
    server.world().asked = 0;
    running.tick().await;
    assert_eq!(
        server.world().asked,
        1,
        "the list, and nothing that has ended"
    );
}

/// A pipeline of `jobs`, the second of which nobody starts, so GitLab says `manual` of it
/// whenever nothing in it runs. After each of `steps`, a poll: what the pipeline says, its
/// row and whether that is live, and the notifications. The first poll is no news.
async fn beside_a_manual_job(jobs: Vec<Job>, steps: &[(&'static str, &'static str)]) -> Vec<Value> {
    let mut world = World::new(Kind::GitLab, &mut Dice(1));
    world.plan = Pipe::new(jobs, vec![]);
    world.push();
    let lines = "deploy_markers = [\"deploy\", \"publish\"]\n";
    let config = load(Kind::GitLab, lines);
    let server = Server(Arc::new(Mutex::new(world)));
    let file = format!("bw-delayed-{}-{}", std::process::id(), steps.len());
    let file = LedgerFile(std::env::temp_dir().join(file));
    let mut running = poller(&config, &server).with_ledger(file.0.clone());
    let mut seen = Vec::new();
    for (name, status) in steps {
        let says = {
            let mut world = server.world();
            world.now += 60;
            let j = world.pipes[0].jobs.iter().position(|j| j.name == *name);
            world.rerun(0, &[], j.expect("a job"), status);
            let now = world.now;
            world.pipes[0].settle(now);
            world.pipes[0].status
        };
        let tick = running.tick().await;
        let row = &watch(&tick).rows[0];
        let news: Vec<&str> = tick.notifications.iter().map(|n| n.kind.as_str()).collect();
        seen.push(json!([says, row.state, row.live, news]));
    }
    seen
}

/// A delayed deploy beside a manual job that nobody starts. It is on its way, its time comes
/// without a person: the row runs until it is out, and only then `deployed` is said.
#[tokio::test]
async fn a_delayed_deploy_is_waited_for_and_then_said() {
    let with = |name, status| Job {
        status,
        ..job(name)
    };
    let jobs = vec![
        job("deploy"),
        with("approve", "manual"),
        with("publish", "scheduled"),
    ];
    let steps = [
        ("deploy", "running"),
        ("deploy", "success"),
        ("publish", "running"),
        ("publish", "success"),
    ];
    assert_eq!(
        json!(beside_a_manual_job(jobs, &steps).await),
        json!([
            ["running", "running", true, []],
            ["manual", "running", true, []],
            ["running", "running", true, []],
            ["manual", "deployed", false, ["deployed"]],
        ])
    );
}

/// ⚠️ A deploy that is `created` behind a delayed job, beside a manual one that nobody
/// starts. Nothing says which of the two it waits for, and GitLab says `manual`, so it counts
/// as waiting for the person: the first deploy is said at once. The row stays live, runs
/// again with the delayed job, and the end of the second deploy is said as the end of the
/// pipeline, whose title says `deployed` too. docs/verdicts.md names it under "Known limits".
#[tokio::test]
async fn a_deploy_behind_a_delayed_job_is_said_as_the_end_of_its_pipeline() {
    let with = |name, status| Job {
        status,
        ..job(name)
    };
    let publish = Job {
        needs: Some("canary"),
        ..with("publish", "created")
    };
    let jobs = vec![
        job("deploy"),
        with("approve", "manual"),
        with("canary", "scheduled"),
        publish,
    ];
    let steps = [
        ("deploy", "running"),
        ("deploy", "success"),
        ("canary", "running"),
        ("canary", "success"),
        ("publish", "success"),
    ];
    assert_eq!(
        json!(beside_a_manual_job(jobs, &steps).await),
        json!([
            ["running", "running", true, []],
            ["manual", "deployed", true, ["deployed"]],
            ["running", "running", true, []],
            ["running", "running", true, []],
            ["manual", "deployed", false, ["finished"]],
        ])
    );
}

/// Every place where two answers are not the same.
fn differ(at: &str, shown: &Value, first: &Value, out: &mut Vec<String>) {
    match (shown, first) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                differ(&format!("{at}/{key}"), &shown[key], &first[key], out);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (n, (a, b)) in a.iter().zip(b).enumerate() {
                differ(&format!("{at}/{n}"), a, b, out);
            }
        }
        _ if shown != first => out.push(format!("  {at}: {shown}, first look: {first}")),
        _ => {}
    }
}

/// The settings a message shows.
fn toml_of(config: &Config) -> String {
    let watch = &config.watches[0];
    format!(
        "markers {:?}, depth {}, jobs {:?}",
        watch.deploy_markers, watch.dive.depth, watch.jobs
    )
}

fn passed(row: &PipelineView) -> bool {
    !row.live
        && matches!(
            row.state,
            IconState::Deployed | IconState::SucceededNoDeploy
        )
}

/// Whether a row shows a failure that makes the watch fail. A pipeline that was
/// cancelled does not.
fn fails(row: &PipelineView) -> bool {
    match row.state {
        IconState::Failed | IconState::DeployedWithFailure => true,
        _ => row.live && !passed(row) && !row.failures.is_empty(),
    }
}

/// What somebody knows who reads the notifications and never looks at the screen.
#[derive(Default)]
struct Reader {
    /// The pipelines that were said to have failed.
    told: BTreeSet<u64>,
    /// The newest of them that counts now: no newer one has passed.
    open: Option<u64>,
    /// The pipelines "fixed again" was said about.
    fixed: BTreeSet<u64>,
}

impl Reader {
    /// Read what one poll has sent.
    fn read(&mut self, sent: &[Notification], rows: &[PipelineView]) -> Result<(), &'static str> {
        for news in sent {
            let row = rows.iter().find(|row| row.id == news.pipeline_id);
            match news.kind {
                NotifyKind::Recovered => {
                    if self.open.take().is_none() {
                        return Err("fixed again, and no failure was told");
                    }
                    self.fixed.insert(news.pipeline_id);
                }
                NotifyKind::BlockingFailure => {
                    self.told.insert(news.pipeline_id);
                }
                // The title says `deployed_with_failure`, or how it ended.
                NotifyKind::Deployed | NotifyKind::Finished if row.is_some_and(fails) => {
                    self.told.insert(news.pipeline_id);
                }
                _ => {}
            }
        }
        let good = rows.iter().filter(|row| passed(row)).map(|row| row.id);
        let good = good.max();
        let bad = rows.iter().filter(|row| fails(row)).map(|row| row.id);
        let bad = bad.filter(|id| self.told.contains(id) && Some(*id) > good);
        self.open = self.open.max(bad.max());
        let moves = rows.iter().any(|row| row.live && Some(row.id) > good);
        match good {
            Some(good) if !moves && self.open.is_some_and(|open| open <= good) => {
                self.open = None;
                match self.fixed.contains(&good) {
                    true => Ok(()),
                    false => Err("a failure was told, it has passed, and nothing says so"),
                }
            }
            _ => Ok(()),
        }
    }
}

/// ⛔ "Fixed again" is said for a failure that was told, and once: never when nothing was
/// told since the last time, and always when what was told has passed or a newer pipeline
/// has. Also when bridgewatch was started again in between.
///
/// Four things are so on purpose, or are known:
///
/// - What had failed when bridgewatch first looked is not told, it is old. That it is
///   fixed is news, as for a failure that was told.
/// - A failure of a pipeline that is older than one that has passed already is told, but
///   the watch is not failing for it, so nothing has to be fixed. It counts again when
///   the newer one is deleted, or no longer says that it passed.
/// - ⚠️ A pipeline is said to have failed once. One that was fixed and fails once more,
///   because a job was run again, makes the watch fail without a word, and "fixed again"
///   can then follow.
/// - ⚠️ A pipeline is said to be fixed once. One that "fixed again" was said about, that
///   fails when a job is run again and then passes, is not said to be fixed again.
#[test]
fn fixed_again_is_said_once_for_a_failure_that_was_told_and_for_no_other() {
    walk(|kind, n| async move {
        let mut dice = dice(2, kind, n);
        let config = settings(kind, &mut dice);
        let server = Server(Arc::new(Mutex::new(World::new(kind, &mut dice))));
        let file = format!("bw-sequence-{}-{kind:?}-{n}", std::process::id());
        let file = LedgerFile(std::env::temp_dir().join(file));
        let start = || poller(&config, &server).with_ledger(file.0.clone());
        let mut running = start();
        let mut reader = Reader::default();
        for poll in 0..=POLLS {
            if poll == POLLS {
                server.world().all_pass();
            } else {
                for _ in 0..dice.below(7) {
                    server.world().step(&mut dice);
                }
            }
            if poll > 0 && dice.percent(10) {
                server.world().story.push("restart".into());
                running = start();
            }
            let tick = running.tick().await;
            let rows = &watch(&tick).rows;
            let news: Vec<(u64, &str)> = tick
                .notifications
                .iter()
                .map(|n| (n.pipeline_id, n.kind.as_str()))
                .collect();
            server.world().story.push(format!("poll: {news:?}"));
            if poll == 0 {
                let old = rows.iter().filter(|row| fails(row));
                reader.told = old.map(|row| row.id).collect();
            }
            if let Err(what) = reader.read(&tick.notifications, rows) {
                let story = server.world().story.join("\n  ");
                let row =
                    |r: &PipelineView| format!("{} {} {} {:?}", r.id, r.state, r.live, r.failures);
                let rows = rows.iter().map(row).collect::<Vec<_>>().join("; ");
                return Err(format!(
                    "  {story}\n{what}\nrows: {rows}\n{}",
                    toml_of(&config)
                ));
            }
        }
        Ok(())
    });
}
