// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Deciding what is worth interrupting somebody over, and rendering it.
//!
//! The core produces [`Notification`] values. Delivering them is the shell's
//! job: the CLI prints them, the Tauri app hands them to the OS.
//!
//! Two rules keep this quiet enough to leave switched on. **Secondary watches
//! never notify** — that is what the role is for. And **the first successful
//! tick baselines silently**: starting the app must not replay every failure of
//! the last week as a burst of notifications.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::config::{Account, ClickTarget, TokenSource, Watch};
use crate::state;
use crate::verdict::{IconState, JobView, PipelineView, WatchView};

/// The kinds of thing bridgewatch will tell you about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    /// A deploy marker succeeded.
    Deployed,
    /// A new blocking failure, or a bridge whose child was never created.
    BlockingFailure,
    /// A pipeline reached a settled state.
    Finished,
    /// A pipeline started.
    Started,
    /// A bridge parked at a manual gate.
    GateOpened,
    /// A watch whose newest settled pipeline had failed now has a newest
    /// settled pipeline that passed: "fixed again".
    Recovered,
    /// Several notifications of one tick, folded into one by [`batch`]. Never
    /// produced by [`notifications_for`], and never recorded in the ledger:
    /// each folded notification was recorded under its own key.
    Batch,
    /// An account's token or sign-in is about to stop working, or has: see
    /// [`token_notifications`]. Never produced by [`notifications_for`].
    Token,
}

impl NotifyKind {
    /// The name used in the dedupe key and in templates.
    pub fn as_str(&self) -> &'static str {
        match self {
            NotifyKind::Deployed => "deployed",
            NotifyKind::BlockingFailure => "blocking_failure",
            NotifyKind::Finished => "finished",
            NotifyKind::Started => "started",
            NotifyKind::GateOpened => "gate_opened",
            NotifyKind::Recovered => "recovered",
            NotifyKind::Batch => "batch",
            NotifyKind::Token => "token",
        }
    }
}

/// A notification the shell should deliver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// Which watch produced it.
    pub watch: String,
    /// What happened.
    pub kind: NotifyKind,
    /// The pipeline it is about.
    pub pipeline_id: u64,
    /// Rendered title.
    pub title: String,
    /// Rendered body.
    pub body: String,
    /// Where a click should go. `None` when `click = "none"`, or when nothing
    /// suitable had a URL.
    pub url: Option<String>,
    /// The dedupe key that was recorded for this notification.
    pub key: String,
}

/// Which notifications have already been sent, and which watches have been
/// baselined.
///
/// Persisted, because the alternative is that restarting the app re-notifies
/// everything. The only other thing bridgewatch keeps across launches is the
/// deploy-time history, [`crate::eta::EtaHistory`], in the same directory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NotifyLedger {
    /// Dedupe keys already delivered.
    #[serde(default)]
    pub seen: BTreeSet<String>,
    /// Watch ids whose first successful tick has happened.
    #[serde(default)]
    pub baselined: BTreeSet<String>,
    /// The watches whose newest settled pipeline failed, which is what a later
    /// green one is "fixed again" against: `<screen_key>|<pipeline id>`.
    /// Persisted, so a restart between the failure and the fix still says so; a
    /// ledger written before this field existed reads as "nothing failing",
    /// which can cost one "fixed again".
    ///
    /// ⛔ An older version wrote the watch's id alone. That names neither the
    /// pipeline that failed nor the branch it was on, so no green one can be told
    /// to be its fix, and it never counts. A failure that is still there is
    /// recorded anew by the tick that sees it, with its pipeline; the old record
    /// goes on that tick without a word. Such a version passes over the new form.
    #[serde(default)]
    pub failing: BTreeSet<String>,
    /// Token-health warnings already delivered (F3), apart from `seen` so the
    /// pipeline-keyed trimming never drops one: `<account key>|<state>|...`,
    /// with [`account_key`] in front.
    #[serde(default)]
    pub tokens: BTreeSet<String>,
    /// The pipeline ids each primary watch last had on screen, which trimming
    /// never touches, by [`screen_key`]: the file is one per user, and two
    /// configurations may show different rows of one project. Rebuilt by every
    /// tick, and in the file so that another process's save does not trim them
    /// either. A watch that is no longer configured keeps its last few there.
    #[serde(default)]
    on_screen: BTreeMap<String, BTreeSet<u64>>,
    /// Something was recorded since the ledger was loaded or last saved.
    #[serde(skip)]
    dirty: bool,
    /// What this process and the file last agreed on.
    #[serde(skip)]
    synced: Synced,
}

/// The parts of a [`NotifyLedger`] that lose entries as well as gain them, as
/// they were when it was last loaded or saved: what a save compares with to
/// tell what THIS process changed. The other two sets only grow.
///
/// ⛔ An entry this process changes is put here as the opposite of what it is
/// now, so that it differs even when it was changed back before the save.
/// Another process may have changed it in the file in between, and compared
/// with what was loaded, a warning taken back and given again looked like
/// nothing to save.
#[derive(Debug, Clone, Default)]
struct Synced {
    failing: BTreeSet<String>,
    tokens: BTreeSet<String>,
    on_screen: BTreeMap<String, BTreeSet<u64>>,
}

/// How many keys a ledger keeps before the oldest are dropped.
///
/// Keys are pipeline-scoped, so this is a few hundred pipelines' worth. The
/// ledger can briefly hold more when every key past the cap belongs to a
/// pipeline still on screen; see [`NotifyLedger::record`].
pub const LEDGER_MAX_KEYS: usize = 2000;

/// The pipeline id a dedupe key begins with, for trimming.
///
/// A key that does not start with a number sorts first and is dropped first,
/// which is the right fate for a line that no longer matches the format.
fn key_pipeline_id(key: &str) -> u64 {
    key.split('|')
        .next()
        .and_then(|id| id.parse::<u64>().ok())
        .unwrap_or(0)
}

impl NotifyLedger {
    /// The tray application's ledger: `<state or data dir>/bridgewatch/notify.json`.
    pub fn default_path() -> PathBuf {
        Self::path_named("notify.json")
    }

    /// The CLI's ledger, `notify-cli.json` beside the app's.
    ///
    /// ⛔ Separate on purpose. The app and a `bridgewatch watch` each deliver
    /// their own notifications, so what one has said must not count as said by
    /// the other on its next start. Every CLI process shares this one, the
    /// `watch` the VS Code extension starts included: see [`Self::save`].
    pub fn cli_path() -> PathBuf {
        Self::path_named("notify-cli.json")
    }

    /// `file` in bridgewatch's state directory. Also where
    /// [`crate::eta::EtaHistory`] keeps its samples.
    pub(crate) fn path_named(file: &str) -> PathBuf {
        dirs::state_dir()
            .or_else(dirs::data_local_dir)
            // Neither: relative to the working directory.
            .unwrap_or_default()
            .join("bridgewatch")
            .join(file)
    }

    /// Load a ledger. A missing or unreadable file yields an empty ledger: a
    /// corrupt dedupe file must not stop the app, it can only cost one repeated
    /// notification.
    pub fn load(path: &Path) -> Self {
        let mut ledger = Self::read(path).unwrap_or_default();
        ledger.sync();
        ledger
    }

    fn sync(&mut self) {
        self.synced = Synced {
            failing: self.failing.clone(),
            tokens: self.tokens.clone(),
            on_screen: self.on_screen.clone(),
        };
    }

    fn read(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Write the ledger if anything was recorded since it was loaded or last
    /// saved, and remember that it now matches the file.
    ///
    /// ⚠️ The poller calls this every tick, a few seconds apart while
    /// something is live, and a tick that learned nothing used to rewrite up
    /// to [`LEDGER_MAX_KEYS`] keys anyway.
    pub fn save_if_changed(&mut self, path: &Path) -> std::io::Result<()> {
        self.save_if_changed_within(path, state::LOCK_WAIT)
    }

    /// [`Self::save_if_changed`], waiting at most `wait` for the lock.
    pub(crate) fn save_if_changed_within(
        &mut self,
        path: &Path,
        wait: std::time::Duration,
    ) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.save_with(path, wait, &mut || ())?;
        self.dirty = false;
        Ok(())
    }

    /// Write what this process recorded into the file, keeping what other
    /// processes wrote to it since, and creating the directory if needed.
    ///
    /// ⛔ Under a lock, and into what the file holds NOW. Two `bridgewatch
    /// watch` processes share one ledger for as long as both run, and writing
    /// back only this process's copy deleted every key the other had recorded
    /// since this one started: its next start then announced those again. An
    /// error of kind `WouldBlock` means another process held the lock
    /// throughout and nothing was written.
    ///
    /// ⚠️ What the others wrote goes to the file only, never into this
    /// ledger: each process delivers to its own reader, and one must not fall
    /// silent because another spoke first.
    ///
    /// ⚠ Through [`crate::config::write_atomic`]. A plain write that was
    /// interrupted (a full disk, a kill mid-tick) left a truncated file, which
    /// `load` reads as EMPTY: the next start then had no baselines and
    /// re-announced everything on screen.
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        self.save_with(path, state::LOCK_WAIT, &mut || ())
    }

    /// [`Self::save`], waiting at most `wait` for the lock, with a step
    /// between its read and its write: where a test puts the other process.
    fn save_with(
        &mut self,
        path: &Path,
        wait: std::time::Duration,
        between: &mut dyn FnMut(),
    ) -> std::io::Result<()> {
        let _lock = state::lock(path, wait)?;
        let merged = Self::read(path).map(|on_disk| self.merged_into(on_disk));
        between();
        // Sets and maps keyed by strings: always serialisable.
        let body =
            serde_json::to_string(merged.as_ref().unwrap_or(self)).expect("the ledger serialises");
        crate::config::write_atomic(path, &body)?;
        self.sync();
        Ok(())
    }

    /// `on_disk` with this process's changes applied.
    ///
    /// `seen` and `baselined` are only ever added to, so they are the union. A
    /// key another process trimmed may be in it again, but is among the oldest
    /// here too, so the trim below drops it and nothing newer. The rest also
    /// loses entries, and a union would bring back what another process has
    /// cleared, or keep what this one has: only the difference since the last
    /// sync is applied.
    fn merged_into(&self, mut on_disk: Self) -> Self {
        fn apply(to: &mut BTreeSet<String>, now: &BTreeSet<String>, before: &BTreeSet<String>) {
            to.retain(|k| now.contains(k) || !before.contains(k));
            to.extend(now.difference(before).cloned());
        }
        on_disk.seen.extend(self.seen.iter().cloned());
        on_disk.baselined.extend(self.baselined.iter().cloned());
        apply(&mut on_disk.failing, &self.failing, &self.synced.failing);
        apply(&mut on_disk.tokens, &self.tokens, &self.synced.tokens);
        for (watch, ids) in &self.on_screen {
            if self.synced.on_screen.get(watch) != Some(ids) {
                on_disk.on_screen.insert(watch.clone(), ids.clone());
            }
        }
        on_disk.trim(None);
        on_disk
    }

    /// Has this key already been delivered?
    pub fn contains(&self, key: &str) -> bool {
        self.seen.contains(key)
    }

    /// Has any key starting with `prefix` been delivered?
    ///
    /// For keys whose format changed: `deployed` used to carry the marker's
    /// name after the kind, and a ledger written then must still count.
    pub fn contains_prefix(&self, prefix: &str) -> bool {
        self.seen
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .is_some_and(|k| k.starts_with(prefix))
    }

    /// Record a key, trimming the oldest pipeline's keys when the ledger is
    /// full.
    ///
    /// ⛔ "Oldest" is the smallest pipeline **id**, not the smallest key. The
    /// set orders keys as strings, and `"1000000000|…"` sorts before
    /// `"999999999|…"`, so taking the set's first element drops the NEWEST
    /// pipeline the moment ids cross a power of ten — and the pipeline that was
    /// just trimmed is the one still on screen, so it re-notifies on every tick
    /// until it falls off the list.
    ///
    /// ⛔ And never the key just recorded, nor any key of a pipeline a watch
    /// still has on screen. The ledger is shared by every watch and ids are not
    /// one sequence: a GitHub run id is around 1.8e10 and a quiet GitLab
    /// project's can be nine digits, so "smallest id" was the quiet watch's
    /// newest row, recorded and trimmed on every tick, announced every time.
    /// When only protected keys are left the ledger runs over the cap instead,
    /// by at most what is on screen.
    pub fn record(&mut self, key: String) {
        if !self.seen.insert(key.clone()) {
            return;
        }
        self.dirty = true;
        self.trim(Some(&key));
    }

    /// Drop the oldest pipelines' keys past the cap, by the rules
    /// [`Self::record`] gives, and never `keep`.
    fn trim(&mut self, keep: Option<&str>) {
        let over = self.seen.len().saturating_sub(LEDGER_MAX_KEYS);
        if over == 0 {
            return;
        }
        let mut victims: Vec<(u64, String)> = self
            .seen
            .iter()
            .filter(|k| Some(k.as_str()) != keep)
            .map(|k| (key_pipeline_id(k), k.clone()))
            .filter(|(id, _)| !self.is_on_screen(*id))
            .collect();
        victims.sort_unstable();
        for (_, key) in victims.into_iter().take(over) {
            self.seen.remove(&key);
        }
    }

    /// Does any watch have this pipeline on screen?
    fn is_on_screen(&self, pipeline_id: u64) -> bool {
        self.on_screen
            .values()
            .any(|ids| ids.contains(&pipeline_id))
    }

    /// Has this watch had its first successful tick?
    pub fn is_baselined(&self, watch: &str) -> bool {
        self.baselined.contains(watch)
    }

    /// Mark a watch as baselined.
    pub fn baseline(&mut self, watch: &str) {
        if self.baselined.insert(watch.to_string()) {
            self.dirty = true;
        }
    }

    /// Is the newest settled pipeline of what a watch shows under this
    /// [`screen_key`] a failed one?
    pub fn is_failing(&self, screen_key: &str) -> bool {
        self.failed_on(screen_key).is_some()
    }

    /// The pipeline that failed and is not fixed yet.
    fn failed_on(&self, screen_key: &str) -> Option<u64> {
        let own = format!("{screen_key}|");
        self.failing
            .iter()
            .filter_map(|k| k.strip_prefix(&own)?.parse().ok())
            .max()
    }

    /// Drop the record an older version wrote for this watch, which names no
    /// pipeline: see [`Self::failing`].
    fn forget_unnamed_failure(&mut self, watch: &str) {
        if self.failing.remove(watch) {
            self.synced.failing.insert(watch.to_string());
            self.dirty = true;
        }
    }

    /// Record which pipeline a watch is failing on, if any.
    fn set_failing(&mut self, screen_key: &str, on: Option<u64>) {
        let own = format!("{screen_key}|");
        let before = self.failing.clone();
        self.failing.retain(|k| !k.starts_with(&own));
        self.failing.extend(on.map(|id| format!("{own}{id}")));
        for key in before.symmetric_difference(&self.failing) {
            if before.contains(key) {
                self.synced.failing.insert(key.clone());
            } else {
                self.synced.failing.remove(key);
            }
            self.dirty = true;
        }
    }

    /// Record a token warning under the account's own key, taking over the one
    /// an older version keyed by the alias alone. Returns whether it is new.
    fn record_token(&mut self, own: &str, alias: &str, state: &str) -> bool {
        let said_before_upgrade = own != alias && self.forget_token(&format!("{alias}|{state}"));
        let key = format!("{own}|{state}");
        let new = self.tokens.insert(key.clone());
        if new {
            self.synced.tokens.remove(&key);
            self.dirty = true;
        }
        new && !said_before_upgrade
    }

    /// Drop a token warning's key. Returns whether it was there.
    fn forget_token(&mut self, key: &str) -> bool {
        let was = self.tokens.remove(key);
        if was {
            self.synced.tokens.insert(key.to_string());
            self.dirty = true;
        }
        was
    }

    /// Record which pipelines a watch has on screen. Only a change is worth a
    /// save: an idle tick shows what the last one did.
    fn show(&mut self, screen_key: &str, rows: BTreeSet<u64>) {
        if self.on_screen.get(screen_key) != Some(&rows) {
            self.on_screen.insert(screen_key.to_string(), rows);
            self.synced.on_screen.remove(screen_key);
            self.dirty = true;
        }
    }
}

/// The dedupe key for one event: `pipeline|kind|sorted job ids`.
///
/// Job **names** rather than ids, because a retried job gets a new id and a
/// retry of the same failure is not news. Sorted, so the order GitLab happened
/// to return them in cannot produce a duplicate.
pub fn dedupe_key(pipeline_id: u64, kind: NotifyKind, jobs: &[String]) -> String {
    let mut sorted: Vec<&str> = jobs.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    format!("{pipeline_id}|{}|{}", kind.as_str(), sorted.join(","))
}

/// The key one event is recorded under.
///
/// ⛔ `deployed` is keyed on the pipeline alone. It used to carry the winning
/// marker's name like every other kind, so when the reported marker changed
/// between ticks (config order settling once a second marker passed, or a
/// marker in another child that started earlier) the same push announced its
/// deploy again. A pipeline deploys once; which job said so is in the body.
///
/// ⛔ `blocking_failure` is keyed on the pipeline alone too. It carried the
/// first three failing names, so every further job that failed in the same
/// pipeline (a fan-out of shards going red one after another) said "still
/// failing" again for a pipeline that had already been reported red. A
/// pipeline is reported failing once; the popover lists the rest.
/// `finished` keeps its end state, because a different end state IS news.
fn event_key(pipeline_id: u64, kind: NotifyKind, jobs: &[String]) -> String {
    match kind {
        NotifyKind::Deployed | NotifyKind::BlockingFailure | NotifyKind::Recovered => {
            dedupe_key(pipeline_id, kind, &[])
        }
        _ => dedupe_key(pipeline_id, kind, jobs),
    }
}

/// Has this event been delivered already?
///
/// A `deployed` key is `"<pid>|deployed|"`, which is also the prefix of every
/// key a ledger written before the change holds (`"<pid>|deployed|<marker>"`),
/// so a prefix match honours both and upgrading does not re-announce every
/// deploy still on screen. `blocking_failure` is matched the same way, for
/// the same reason. The trailing `|` keeps pipeline 12 from matching
/// pipeline 123.
fn already_said(ledger: &NotifyLedger, kind: NotifyKind, key: &str) -> bool {
    match kind {
        NotifyKind::Deployed | NotifyKind::BlockingFailure => ledger.contains_prefix(key),
        _ => ledger.contains(key),
    }
}

/// Has this pipeline already been reported failing?
fn failure_said(ledger: &NotifyLedger, pipeline_id: u64) -> bool {
    ledger.contains_prefix(&dedupe_key(pipeline_id, NotifyKind::BlockingFailure, &[]))
}

/// Does this end state say "it failed"?
fn is_failing_state(state: IconState) -> bool {
    matches!(state, IconState::Failed | IconState::DeployedWithFailure)
}

/// Does this end state say "it passed"?
fn is_passing_state(state: IconState) -> bool {
    matches!(state, IconState::Deployed | IconState::SucceededNoDeploy)
}

/// Is there something about this pipeline that is not known? Then nothing about
/// it is good news: it is not the fix of a failure, and no deploy is announced.
fn is_unread(row: &PipelineView) -> bool {
    row.incomplete || row.state == IconState::Unknown
}

/// The newest pipeline (by id) that has settled to a pass or a fail, and
/// whether a pipeline newer than it is still running.
///
/// Running, parked and cancelled rows say nothing about whether the watch is
/// red: a cancelled push neither breaks nor fixes it.
///
/// ⛔ A newer one that has ended and could not be read is no answer at all, not a
/// row to pass over: how it ended is what counts, and it is not known. A failed
/// pipeline whose jobs could not be read on one tick left the green one before it
/// as the newest, and that read as the fix. One that still runs has not fixed
/// anything yet, however little of it was read, so a failure under it counts.
fn newest_settled(view: &WatchView) -> Option<(&PipelineView, bool)> {
    let settled = view
        .rows
        .iter()
        .filter(|r| !r.live && (is_failing_state(r.state) || is_passing_state(r.state)))
        .max_by_key(|r| r.id)?;
    let newer: Vec<&PipelineView> = view.rows.iter().filter(|r| r.id > settled.id).collect();
    let unread = newer.iter().any(|r| !r.live && is_unread(r));
    (!unread).then(|| (settled, newer.iter().any(|r| r.live)))
}

/// Build the notifications one watch's rows imply, recording each in the ledger.
///
/// Returns an empty list for a secondary watch, and for a watch that has not yet
/// been baselined — in which case every key that *would* have fired is recorded,
/// so the next tick only reports genuine changes.
///
/// `screen_key` is the watch's [`screen_key`]: what the ledger keeps the rows on
/// screen under.
pub fn notifications_for(
    watch: &Watch,
    screen_key: &str,
    view: &WatchView,
    ledger: &mut NotifyLedger,
) -> Vec<Notification> {
    if !watch.role.is_primary() {
        return Vec::new();
    }

    // ⛔ A tick whose list request failed has learned nothing, and baselining on
    // it is how a laptop that starts before its Wi-Fi does gets a burst of stale
    // `deployed` and `finished` notifications on the FIRST tick that works: the
    // empty tick claims the baseline, so the real one counts as change. An empty
    // row list with no error is a watch whose filter matched nothing, which is a
    // genuine baseline.
    if view.rows.is_empty() && view.error.is_some() {
        return Vec::new();
    }

    // Before anything is recorded, so a row of this tick cannot be trimmed to
    // make room for another of its own keys.
    ledger.show(screen_key, view.rows.iter().map(|r| r.id).collect());
    ledger.forget_unnamed_failure(&watch.id);

    let baselining = !ledger.is_baselined(&watch.id);
    let mut out = Vec::new();

    // "Fixed again" is a WATCH-level fact: the newest settled pipeline passed
    // where the one before it had failed. Tracked whether or not it is asked
    // for, so switching `recovered` on later starts from the truth; announced
    // only after the baseline, so a launch never says it.
    //
    // ⛔ A pipeline still RUNNING above the newest settled one may make the
    // watch failing, never clear it. A failing pipeline retried in place runs
    // again under its own id, and the green one before it used to read as the
    // fix: "fixed again" for a pipeline that fixed nothing, and the retry's real
    // fix never said (Seer, #58). But a failure that settles while a newer push
    // runs is still a failure, and that push passing is still a fix (Seer, #61).
    //
    // ⛔ And only a pipeline as new as the one that failed is its fix. When the
    // failed one is deleted, or has dropped off the page that is read, an older
    // green one is the newest there is. The key holds what the watch shows, so
    // one that is pointed at another branch does not hear that this one is fixed.
    let failed_on = ledger.failed_on(screen_key);
    let recovered_row = match newest_settled(view) {
        Some((row, _)) if is_failing_state(row.state) => {
            ledger.set_failing(screen_key, failed_on.max(Some(row.id)));
            None
        }
        Some((row, false)) if failed_on.is_some_and(|failed| row.id >= failed) => {
            ledger.set_failing(screen_key, None);
            (watch.notify.recovered && !baselining).then_some(row.id)
        }
        _ => None,
    };
    // A failure that shows while its pipeline still runs is one too. A retry in that
    // pipeline can undo it, and that is then its fix. Also one that shows beside a
    // deploy that is still on its way, where the state is `running`: it is told. And
    // one that only the state says: a job that failed after the deploy, below a trigger
    // job that may fail, is no blocking failure of the row, and the deploy is announced
    // as `deployed_with_failure`.
    //
    // ⛔ After the row above: a pipeline that still runs has not fixed anything.
    //
    // ⛔ And not when a newer pipeline has passed. The watch went green with that one,
    // and it was said: the older one failing on set the watch on fire again, and the
    // push after it was a second "fixed again" for the one failure.
    let passed = view
        .rows
        .iter()
        .filter(|r| !r.live && is_passing_state(r.state))
        .map(|r| r.id)
        .max();
    let burning = view
        .rows
        .iter()
        .filter(|r| r.live && Some(r.id) > passed)
        .filter(|r| {
            is_failing_state(r.state) || !is_passing_state(r.state) && !r.failures.is_empty()
        });
    if let Some(id) = burning.map(|r| r.id).max() {
        ledger.set_failing(screen_key, ledger.failed_on(screen_key).max(Some(id)));
    }

    for row in &view.rows {
        // `finished` is decided last. It overlaps every other kind by
        // construction — a pipeline that deployed is also a pipeline that
        // finished — and with the shipped config both fire on the same tick,
        // rendering the same title and the same body from the same template.
        let mut finished: Option<(NotifyKind, Vec<String>, String)> = None;
        let mut said_something = false;

        // ⛔ "Fixed again" REPLACES what this row would otherwise say on this
        // tick: a recovering pipeline is also one that deployed or finished,
        // and two banners for one push is the noise this exists to cut. The
        // default title still names the state ("deployed, fixed again").
        let recovering = recovered_row == Some(row.id);
        // ⛔ And the replacing only works if the deploy has not ALREADY been
        // said: `deployed` fires while post-deploy jobs still run, a tick or
        // more before the row settles and can recover, which was two banners
        // for one push (Seer, #58). On a failing watch a live row's deploy is
        // held, unrecorded, until the row settles: green, and "fixed again"
        // replaces it; red, and it fires then beside the failure. A gate is
        // not live, so a parked row never holds it.
        //
        // Nor does a failure of the row's own that it still shows: the two are said
        // beside each other.
        //
        // ⛔ A row that was not read whole holds it too: another marker may be
        // in the list that is missing, failed or still waiting. The deploy is
        // said on the tick that reads all of it.
        let own_failure =
            is_failing_state(row.state) && ledger.failed_on(screen_key) == Some(row.id);
        let hold_deploy = !baselining
            && (is_unread(row)
                || (watch.notify.recovered
                    && row.live
                    && !own_failure
                    && ledger.is_failing(screen_key)));
        let mut events = candidate_events(watch, row);
        if hold_deploy {
            events.retain(|(kind, _)| *kind != NotifyKind::Deployed);
        }
        if baselining && is_unread(row) && !row.live {
            events = settled_events();
        }
        if recovering {
            events.insert(0, (NotifyKind::Recovered, Vec::new()));
        }

        for (kind, jobs) in events {
            let key = event_key(row.id, kind, &jobs);
            if already_said(ledger, kind, &key) {
                continue;
            }
            if baselining {
                ledger.record(key);
                continue;
            }
            if recovering && kind != NotifyKind::Recovered && said_something {
                ledger.record(key);
                continue;
            }
            // ⛔ A pipeline already reported failing is not reported again as
            // "finished: failed" when it settles. That second banner is the
            // "still failing" repeat: same pipeline, same news, minutes later.
            if kind == NotifyKind::Finished
                && is_failing_state(row.state)
                && failure_said(ledger, row.id)
            {
                ledger.record(key);
                continue;
            }
            if kind == NotifyKind::Finished {
                finished = Some((kind, jobs, key));
                continue;
            }
            match render(watch, row, kind, &jobs, key.clone()) {
                Ok(n) => {
                    // ⛔ Recorded only once the render worked. An unknown filter
                    // fails at render time — template validation is syntax-only
                    // — and recording first meant the key was burnt and the
                    // notification was lost for good, including after the
                    // template was fixed.
                    ledger.record(key);
                    out.push(n);
                    said_something = true;
                }
                Err(e) => {
                    // ⛔ The failing flag was already cleared above, so an
                    // unrendered "fixed again" would be retried on a watch
                    // that no longer reads as failing, and never said
                    // (Seer, #58). Put it back: the next tick sees the edge
                    // again, and says it once the template renders.
                    if kind == NotifyKind::Recovered {
                        ledger.set_failing(screen_key, failed_on);
                    }
                    template_failed(watch, &key, &e);
                }
            }
        }

        if let Some((kind, jobs, key)) = finished {
            if said_something {
                // Something better was already said about this pipeline on this
                // tick. Record the key anyway, or it fires on its own next tick.
                ledger.record(key);
            } else {
                match render(watch, row, kind, &jobs, key.clone()) {
                    Ok(n) => {
                        ledger.record(key);
                        out.push(n);
                    }
                    Err(e) => template_failed(watch, &key, &e),
                }
            }
        }
    }

    if baselining {
        ledger.baseline(&watch.id);
    }
    out
}

/// Log a notification that could not be rendered: `warn` the first time this
/// process meets the event, `debug` after that.
///
/// ⚠️ The key is deliberately left unrecorded, so the event is retried on every
/// tick until the template is fixed, and warning on each retry made one broken
/// filter an unbounded stream of identical lines that buried the first. Held
/// per process rather than in the ledger: a restart is when somebody reads the
/// log afresh, and should see it once more.
fn template_failed(watch: &Watch, key: &str, error: &minijinja::Error) {
    static WARNED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    let first = WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((watch.id.clone(), key.to_string()));
    if first {
        tracing::warn!(watch = %watch.id, key, error = %error, "notification template failed");
    } else {
        tracing::debug!(watch = %watch.id, key, error = %error, "notification template failed");
    }
}

/// Everything a pipeline that has settled may turn out to say once it is read
/// whole.
///
/// ⛔ For the baseline alone. A pipeline that had ended before the launch is not
/// news, but one whose lists could not all be read on that first tick does not
/// say how it ended, and what is recorded for it would leave out the rest: the
/// next tick announced a deploy of yesterday as new.
fn settled_events() -> Vec<(NotifyKind, Vec<String>)> {
    let ends = [
        IconState::Failed,
        IconState::DeployedWithFailure,
        IconState::Deployed,
        IconState::Canceled,
        IconState::SucceededNoDeploy,
    ];
    [
        NotifyKind::Deployed,
        NotifyKind::BlockingFailure,
        NotifyKind::Recovered,
    ]
    .into_iter()
    .map(|kind| (kind, Vec::new()))
    .chain(ends.map(|end| (NotifyKind::Finished, vec![end.as_str().to_string()])))
    .collect()
}

/// Which events this row would raise, before deduplication.
fn candidate_events(watch: &Watch, row: &PipelineView) -> Vec<(NotifyKind, Vec<String>)> {
    let mut events = Vec::new();

    if watch.notify.deployed && row.deploy == "live" {
        let marker = row
            .deploy_marker
            .as_ref()
            .map(|m| vec![m.name.clone()])
            .unwrap_or_default();
        events.push((NotifyKind::Deployed, marker));
    }

    if watch.notify.blocking_failure && !row.failures.is_empty() {
        // Up to three names: a notification listing twenty jobs is a wall, and
        // the popover is one click away.
        let jobs: Vec<String> = row.failures.iter().take(3).cloned().collect();
        events.push((NotifyKind::BlockingFailure, jobs));
    }

    // ⛔ `parked_gate` is not finished, and saying so is the one thing this tool
    // is for. Every other monitor calls that state "running forever"; calling it
    // "finished" is the same mistake wearing a different word. `canceled` stays:
    // it is genuinely terminal, and with `gate_opened = false` in the shipped
    // config nothing else would ever mention a pipeline somebody cancelled.
    if watch.notify.finished
        && !row.live
        && !matches!(row.state, IconState::Unknown | IconState::ParkedGate)
    {
        events.push((NotifyKind::Finished, vec![row.state.as_str().to_string()]));
    }

    if watch.notify.started && row.live {
        events.push((NotifyKind::Started, Vec::new()));
    }

    // ⚠️ A gate somewhere in a pipeline is not news; a pipeline that is *waiting*
    // on one is. With the shipped `[watches.jobs]` the four coverage shards are
    // manual on every push to `main`, so a bare "are there any gates" test fires
    // this on every push — for a set of jobs the override table exists to say
    // are expected to sit unrun. `parked_gate` is the state README rule 8 names,
    // and it is the one that means somebody has to press something.
    if watch.notify.gate_opened && row.state == IconState::ParkedGate && !row.gates.is_empty() {
        let jobs: Vec<String> = row.gates.iter().take(3).cloned().collect();
        events.push((NotifyKind::GateOpened, jobs));
    }

    events
}

/// The default title before a watch could have a name. The settings window and
/// the shipped example write the default out, so many files hold this one
/// without anybody having chosen it: it reads as today's default, which says
/// the same for a watch without a name.
const ID_TITLE: &str =
    "{{watch.id}} {{sha7}}: {{state}}{% if kind == 'recovered' %}, fixed again{% endif %}";

/// Render one notification through the watch's templates.
fn render(
    watch: &Watch,
    row: &PipelineView,
    kind: NotifyKind,
    jobs: &[String],
    key: String,
) -> Result<Notification, minijinja::Error> {
    let env = minijinja::Environment::new();
    // Undefined rather than null when there is none, so `default(watch.id)`
    // falls back.
    let name = watch
        .display_name()
        .map_or(minijinja::Value::UNDEFINED, minijinja::Value::from);
    // ⚠️ MiniJinja 3 converts context values through `Into<Value>` only, where 2
    // ran every one of them through Serde. Strings, lists of strings and options
    // convert natively to the same values; the row itself has no native
    // conversion and goes through Serde explicitly (the `serde` feature), which
    // is what keeps `pipeline.ref` and the other renamed keys as they were.
    // `every_template_variable_renders_through_the_real_path` pins all of it.
    let context = minijinja::context! {
        watch => minijinja::context! { id => watch.id.clone(), name => name, role => format!("{:?}", watch.role).to_lowercase() },
        kind => kind.as_str(),
        jobs => jobs.to_vec(),
        state => row.state.as_str(),
        deploy => &row.deploy,
        sha7 => &row.sha7,
        sha => &row.sha,
        pipeline => minijinja::value::Serde(row),
        failures => &row.failures,
        warnings => &row.warnings,
        gates => &row.gates,
        source => &row.source,
        id => row.id,
        url => &row.web_url,
        // Null rather than undefined when there is none, so `{% if
        // failure_line %}` and `default(...)` both read it as absent.
        failure_line => first_failure_line(row),
        // `ref` is a Rust keyword, and `context!` keys a pair by
        // `stringify!($key)`, so `r#ref => ...` named the key "r#ref" and
        // `{{ref}}` was undefined. The key goes in by string instead.
        ..minijinja::Value::from_pairs([("ref", minijinja::Value::from(&row.ref_name))]),
    };

    let default = crate::config::schema::default_title();
    let title = match watch.notify.title.as_str() {
        ID_TITLE => &default,
        own => own,
    };
    // A title is one line, and the branch or job in it is whatever its author
    // typed.
    let title = crate::client::log::printable_line(&env.render_str(title, &context)?);
    let body = env.render_str(&watch.notify.body, &context)?;

    Ok(Notification {
        watch: watch.id.clone(),
        kind,
        pipeline_id: row.id,
        title,
        body,
        url: click_url(watch.notify.click, row),
        key,
    })
}

/// Resolve the configured click target to a URL.
pub fn click_url(target: ClickTarget, row: &PipelineView) -> Option<String> {
    match target {
        ClickTarget::None => None,
        ClickTarget::Pipeline => row.web_url.clone(),
        ClickTarget::MarkerJob => row
            .deploy_marker
            .as_ref()
            .and_then(|m| m.web_url.clone())
            .or_else(|| row.web_url.clone()),
        ClickTarget::FirstFailureOrPipeline => {
            first_failure_url(row).or_else(|| row.web_url.clone())
        }
    }
}

/// The first blocking failure's job, looking in the parent's jobs and then in
/// every dived child's. `None` when nothing failed, or when the first failure
/// is a bridge with no job behind it.
fn first_failure_job(row: &PipelineView) -> Option<&JobView> {
    let first = row.failures.first()?;
    row.parent_jobs
        .iter()
        .chain(row.bridges.iter().flat_map(|b| b.jobs.iter()))
        .find(|j| &j.name == first)
}

/// The first failing line of a row: the [`JobView::failure`] of its first
/// blocking failure. What `{{failure_line}}` renders, and what the default
/// body adds under the failing job names.
pub fn first_failure_line(row: &PipelineView) -> Option<String> {
    first_failure_job(row).and_then(|j| j.failure.clone())
}

/// The URL of the first blocking failure, looking in the parent's jobs and then
/// in every dived child's.
fn first_failure_url(row: &PipelineView) -> Option<String> {
    let first = row.failures.first()?;
    first_failure_job(row)
        .and_then(|j| j.web_url.clone())
        .or_else(|| {
            // A dead bridge has no job to point at; the trigger job is the next
            // best thing.
            row.bridges
                .iter()
                .find(|b| &b.name == first)
                .and_then(|b| b.web_url.clone())
        })
}

/// More notifications than this in one tick are delivered as one.
pub const BATCH_OVER: usize = 3;

/// Fold a tick's notifications into one when there are more than
/// [`BATCH_OVER`] of them.
///
/// A config reload, a laptop waking up, or a monorepo push fanning out over
/// several watches can produce a burst, and five banners in a second are read
/// as none. The folded one names how many there were and quotes the first
/// [`BATCH_OVER`] titles; the popover has the rest. Its `url` is kept only
/// when every folded notification pointed at the same place.
///
/// The CLI's `watch` does not call this: a line per event is what a script
/// reading it wants. Each folded notification is already in the ledger under
/// its own key, so nothing here is recorded.
pub fn batch(notifications: Vec<Notification>) -> Vec<Notification> {
    if notifications.len() <= BATCH_OVER {
        return notifications;
    }
    let count = notifications.len();
    let mut lines: Vec<String> = notifications
        .iter()
        .take(BATCH_OVER)
        .map(|n| n.title.clone())
        .collect();
    lines.push(format!("and {} more", count - BATCH_OVER));
    let first_url = notifications[0].url.clone();
    let url = notifications
        .iter()
        .all(|n| n.url == first_url)
        .then_some(first_url)
        .flatten();
    let mut watches: Vec<&str> = notifications.iter().map(|n| n.watch.as_str()).collect();
    watches.sort_unstable();
    watches.dedup();
    let watch = if watches.len() == 1 {
        watches[0].to_string()
    } else {
        String::new()
    };
    vec![Notification {
        watch,
        kind: NotifyKind::Batch,
        pipeline_id: notifications[0].pipeline_id,
        title: format!("bridgewatch: {count} updates"),
        body: lines.join("\n"),
        url,
        key: String::new(),
    }]
}

/// What an account's token warnings are kept under:
/// `<alias>|<server>|<token source>`.
///
/// The ledger is shared by every configuration, and two of them may each have
/// a `gitlab` account on another server or with another token. Who the token
/// belongs to is not asked: that costs a request, and a refused token cannot
/// answer it.
///
/// ⛔ The source is WHERE the token comes from (a variable's name, a credential
/// store entry's), never the token or anything derived from it. A `command` is
/// its program alone, because an argument can hold a token
/// (`["sh", "-c", "echo glpat-..."]`): two accounts with the same alias and
/// server that run one program with different arguments share a key.
pub fn account_key(alias: &str, account: &Account) -> String {
    let server = state::server(&account.base_url);
    let source: Vec<&str> = match &account.token {
        TokenSource::Keyring { service, user } => vec!["keyring", service, user],
        TokenSource::Env(name) => vec!["env", name],
        TokenSource::Command(argv) => {
            let program = argv.first().map(String::as_str).unwrap_or_default();
            vec!["command", program]
        }
        // Both are stored per alias, and bound to the server.
        TokenSource::Own(_) => vec!["own"],
        TokenSource::Oauth(_) => vec!["oauth"],
    };
    state::key(&[&[alias, &server], source.as_slice()].concat())
}

/// What the rows a watch has on screen are kept under: its
/// [`crate::eta::watch_key`] and every setting that picks the rows.
///
/// ⛔ The settings are part of it. Two configurations can give one id to two
/// branches of a project, and under one key each save would replace what the
/// other has on screen, and leave it to be trimmed and announced again. `mine`
/// means the account's own pipelines, so there the account is part of it too.
pub fn screen_key(account: &Account, watch: &Watch) -> String {
    let sources: Vec<&str> = watch.sources.iter().map(String::as_str).collect();
    let window = watch.commit_group_window().map(|secs| secs.to_string());
    let expect = watch.expected_workflows();
    let expect: Vec<&str> = expect.iter().map(String::as_str).collect();
    let owner = watch.mine.then(|| account_key(&watch.account, account));
    let picks = state::key(&[
        &watch.ref_pattern,
        &state::key(&sources),
        watch.workflow.as_deref().unwrap_or_default(),
        &window.unwrap_or_default(),
        &owner.unwrap_or_default(),
        &watch.show.max_rows.to_string(),
        &watch.show.settled.to_string(),
        // A commit row that lacks one stays unfinished for a while, and `settled`
        // counts the finished rows only.
        &state::key(&expect),
    ]);
    format!("{}|{picks}", crate::eta::watch_key(account, watch))
}

/// The token-health notifications of one tick: each warning ONCE.
///
/// `health` is every account with something to say at `now` (Unix seconds,
/// the clock [`crate::health::assess`] read); `healthy` the accounts whose
/// credential an answer accepted this tick, whether or not an expiry still
/// warns: their "revoked", "invalid" and dateless "expired" records are
/// forgotten, so a later refusal is said again. `keys` is each account's
/// [`account_key`] by alias; an account missing from it is keyed by its alias.
///
/// The keys (in [`NotifyLedger::tokens`]):
///
/// - `expiring`: `<account key>|expiring|<hours>|<expires_at>`, at 72 and 24 h.
///   A credential first seen inside 24 h records the 72 h key unsaid, so it is
///   one warning, not two at once.
/// - `expired`: `<account key>|expired|<expires_at or ->`, and both warnings'
///   keys unsaid.
/// - `revoked` and `invalid`: `<account key>|revoked`, `<account key>|invalid`.
///
/// A new expiry (a token replaced) is a new key, and warns again.
///
/// ⚠️ An older version wrote the alias alone in front. Such a key counts as
/// said for the first account of that alias to reach it, and becomes that
/// account's own, so upgrading does not repeat a warning. A healthy account
/// clears it with its own: whose it was is not known, and a warning said
/// twice is better than one never said.
pub fn token_notifications(
    health: &[crate::health::TokenHealth],
    healthy: &[String],
    keys: &BTreeMap<String, String>,
    ledger: &mut NotifyLedger,
    now: i64,
) -> Vec<Notification> {
    use crate::health::{ExpiryOf, HealthState, WARN_HOURS};
    let key_of = |account: &String| keys.get(account).unwrap_or(account).clone();
    for account in healthy {
        // `expired|-` too: an expiry nobody stated is no date to key on, so
        // a later one would be silenced by this one (cubic, #66).
        for state in [
            HealthState::Revoked.as_str().to_string(),
            HealthState::Invalid.as_str().to_string(),
            format!("{}|-", HealthState::Expired.as_str()),
        ] {
            ledger.forget_token(&format!("{}|{state}", key_of(account)));
            ledger.forget_token(&format!("{account}|{state}"));
        }
    }
    let mut out = Vec::new();
    for h in health {
        let at = h
            .expires_at
            .map(|a| a.to_string())
            .unwrap_or_else(|| "-".into());
        let warning = |hours: u32| format!("expiring|{hours}|{at}");
        let (said, unsaid): (String, Vec<String>) = match h.state {
            HealthState::Expiring => {
                let hours = h.warn_hours.unwrap_or(WARN_HOURS[0]);
                let wider = WARN_HOURS
                    .iter()
                    .filter(|w| **w > hours)
                    .map(|w| warning(*w))
                    .collect();
                (warning(hours), wider)
            }
            HealthState::Expired => (
                format!("expired|{at}"),
                WARN_HOURS.iter().map(|w| warning(*w)).collect(),
            ),
            HealthState::Revoked | HealthState::Invalid => {
                (h.state.as_str().to_string(), Vec::new())
            }
        };
        let own = key_of(&h.account);
        for state in unsaid {
            ledger.record_token(&own, &h.account, &state);
        }
        if !ledger.record_token(&own, &h.account, &said) {
            continue;
        }
        let key = format!("{own}|{said}");
        let what = match h.of {
            ExpiryOf::Token => "token",
            ExpiryOf::SignIn => "sign-in",
        };
        let title = match (h.state, h.expires_at) {
            (HealthState::Expiring, Some(at)) if at <= now => {
                format!("{}: the {what} expires now", h.account)
            }
            (HealthState::Expiring, Some(at)) => format!(
                "{}: the {what} expires in {}",
                h.account,
                crate::health::span(at.saturating_sub(now).max(0).unsigned_abs())
            ),
            (HealthState::Expiring | HealthState::Expired, _) => {
                format!("{}: the {what} has expired", h.account)
            }
            (HealthState::Revoked, _) => format!("{}: the {what} was revoked", h.account),
            (HealthState::Invalid, _) => format!("{}: the {what} is not accepted", h.account),
        };
        out.push(Notification {
            watch: String::new(),
            kind: NotifyKind::Token,
            pipeline_id: 0,
            title,
            body: h.message.clone(),
            url: None,
            key,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Each source names where the token is, and a command's arguments, which
    /// can be the token itself, are left out.
    #[test]
    fn an_account_key_names_the_server_and_the_source_and_holds_no_token() {
        let key = |token: &str| {
            let raw = format!("base_url = \"https://u:glpat-x@ci.example/git/\"\ntoken = {token}");
            account_key("lab", &toml::from_str(&raw).expect("deserialises"))
        };
        for (token, source) in [
            (r#"{ env = "TOK" }"#, "env|TOK"),
            (
                r#"{ keyring = { service = "s", user = "u" } }"#,
                "keyring|s|u",
            ),
            (
                r#"{ command = ["sh", "-c", "echo glpat-x"] }"#,
                "command|sh",
            ),
            (r#"{ own = true }"#, "own"),
            (r#"{ oauth = true }"#, "oauth"),
        ] {
            assert_eq!(key(token), format!("lab|https://ci.example/git|{source}"));
        }
    }

    /// Every setting that picks the rows is in the key, and nothing else is.
    #[test]
    fn a_screen_key_tells_apart_what_shows_different_rows() {
        let key = |account: &str, watch: &str| {
            let raw = format!(
                "[accounts.a]\n{account}\n[[watches]]\nid = \"w\"\naccount = \"a\"\n\
                 project = 7\n{watch}\n"
            );
            let config: crate::Config = toml::from_str(&raw).expect("deserialises");
            screen_key(&config.accounts["a"], &config.watches[0])
        };
        let env = r#"token = { env = "A" }"#;
        let own = "token = { own = true }";
        let picks = [
            "",
            "ref = \"next\"",
            "sources = [\"push\"]",
            "sources = [\"push\", \"web\"]",
            "workflow = \"ci.yml\"",
            "group = \"commit\"",
            "group = \"commit\"\nfan_out_secs = 5",
            "group = \"commit\"\nexpect = [\"ci.yml\"]",
            "mine = true",
            "show = { max_rows = 2 }",
            "show = { settled = 0 }",
        ];
        let keys: BTreeSet<String> = picks.iter().map(|w| key(env, w)).collect();
        assert_eq!(keys.len(), picks.len(), "{keys:?}");
        assert!(
            keys.iter()
                .all(|k| k.starts_with("gitlab|https://gitlab.com|7|w|"))
        );
        assert_ne!(key(env, "mine = true"), key(own, "mine = true"));
        assert_eq!(
            key(env, ""),
            key(own, "eta = false\nshow = { jobs = \"failures\" }")
        );
        // `expect` says nothing about a row that is one run.
        assert_eq!(key(env, ""), key(env, "expect = [\"ci.yml\"]"));
    }

    /// What this process last did to a record counts, also when it did two
    /// things since its last save and is back where it was: another process may
    /// have changed the file in between.
    #[test]
    fn a_record_changed_and_changed_back_before_a_save_is_still_saved() {
        let dir = std::env::temp_dir().join(format!("bw-ledger-back-{}", std::process::id()));
        let path = dir.join("notify-cli.json");
        let mut ours = NotifyLedger::default();
        ours.record_token("a", "a", "revoked");
        ours.set_failing("red", Some(1));
        ours.save(&path).expect("saves");
        let mut other = NotifyLedger::load(&path);
        other.forget_token("a|revoked");
        other.record_token("b", "b", "revoked");
        other.set_failing("red", None);
        other.set_failing("green", Some(2));
        other.save(&path).expect("saves");

        // Accepted and refused again; warned about and accepted again.
        ours.forget_token("a|revoked");
        assert!(ours.record_token("a", "a", "revoked"), "said again");
        ours.record_token("b", "b", "revoked");
        ours.forget_token("b|revoked");
        ours.set_failing("red", None);
        ours.set_failing("red", Some(1));
        ours.set_failing("green", Some(2));
        ours.set_failing("green", None);
        ours.save_if_changed(&path).expect("saves");

        let kept = NotifyLedger::load(&path);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(kept.tokens, ["a|revoked".to_string()].into());
        assert_eq!(kept.failing, ["red|1".to_string()].into());
    }

    /// Two `watch` processes save the ledger they share at once: the second
    /// arrives between the first's read and its write.
    #[test]
    fn a_save_that_lands_inside_another_save_loses_no_key() {
        let dir = std::env::temp_dir().join(format!("bw-ledger-race-{}", std::process::id()));
        let path = dir.join("notify-cli.json");
        let mut terminal = NotifyLedger::load(&path);
        terminal.record("1|deployed|".into());
        let mut editor = NotifyLedger::load(&path);
        editor.record("2|deployed|".into());

        let mut inside = Ok(());
        terminal
            .save_with(&path, Duration::ZERO, &mut || {
                inside = editor.save_with(&path, Duration::ZERO, &mut || ());
            })
            .expect("the first save writes");
        let after = editor.save(&path);

        let kept = NotifyLedger::load(&path).seen;
        std::fs::remove_dir_all(&dir).ok();
        assert!(after.is_ok());
        assert_eq!(
            kept.iter().map(String::as_str).collect::<Vec<_>>(),
            ["1|deployed|", "2|deployed|"]
        );
        assert_eq!(
            inside.expect_err("held back").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
