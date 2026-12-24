// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! What the shell knows between ticks, and how the two halves ask each other
//! for work.
//!
//! Everything mutable lives behind one `std::sync::Mutex`. The critical
//! sections are a struct copy at most, so a synchronous lock held across no
//! await point is both simpler and cheaper than an async one.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bridgewatch_core::client::CiClient;
use bridgewatch_core::config::{Config, PollConfig, RateLimitBackoff};
use bridgewatch_core::poll::{PollNow, PollPolicy};
use bridgewatch_core::verdict::Snapshot;
use serde::Serialize;
use tokio::sync::{Notify, watch};

use bridgewatch_core::token::{AskOnce, SystemTokenProvider};

use crate::config::Validation;

/// The mutable half.
pub struct Inner {
    /// The last snapshot published, which is what a newly opened window paints
    /// before the next tick arrives.
    pub snapshot: Snapshot,
    /// The last configuration that LOADED. A failed hot reload leaves this
    /// alone on purpose: a typo in the file must not stop the monitoring.
    pub config: Option<Config>,
    /// The result of the most recent load or reload, good or bad.
    pub validation: Validation,
    /// When the last tick completed, for the debug pane.
    pub last_poll: Option<Instant>,
    /// The out-of-band poll gate: the core's, marked when a request is passed
    /// on AND when a tick completes. Only its gate half is used; its interval
    /// and backoff belong to the per-watch policies inside the poller.
    pub poll_gate: PollPolicy,
    /// When the next one is due, so the debug pane can count down.
    pub next_poll_at: Option<Instant>,
    /// True when this run created the config file from the shipped example.
    pub seeded: bool,
    /// A tab the settings window should open on, parked here because the menu
    /// can ask for one before that window's JavaScript is listening.
    pub settings_tab: Option<String>,
    /// When the popover was last hidden. See `windows::BLUR_HIDE_GRACE`.
    pub popover_hidden_at: Option<Instant>,
    /// When the global shortcut last showed the popover, when the popover
    /// first gained the focus after that, and whether a real blur (not the
    /// shortcut's own flapping) has happened since. See `windows::ShortcutFocus`.
    pub popover_shortcut: crate::windows::ShortcutFocus,
    /// The file's text as the last reload read it, so a reload of identical
    /// text can be skipped. See `commands::reload_from_disk`.
    pub disk_text: Option<String>,
    /// The running poller's clients, by account name: what a job's log and a
    /// job action are sent through, so they share the account's in-flight
    /// bound, its request ring and its sign-in with the watches. Empty until a
    /// poller is built, and again while one cannot be.
    pub clients: BTreeMap<String, Arc<dyn CiClient>>,
    /// The accounts the running poller refuses, by name.
    pub refused: Vec<String>,
    /// "Pause notifications", from the tray menu. In memory: a pause ends
    /// when the app quits.
    pub quiet: crate::quiet::Quiet,
    /// The failures acknowledged in the popover, which the tray draws a level
    /// lower. In memory, like a pause: nothing about them is written anywhere.
    pub acks: bridgewatch_core::verdict::Acknowledgements,
    /// The poll loop, from `poller::start` until `poller::stop`.
    pub poll_task: Option<tauri::async_runtime::JoinHandle<()>>,
}

/// Shared application state, reachable from every command and from the poller.
pub struct AppState {
    /// The file being watched and edited.
    pub config_path: PathBuf,
    /// The mutable half.
    inner: Mutex<Inner>,
    /// Raised to ask the poller to tick immediately.
    pub poll_now: Arc<Notify>,
    /// Raised to ask the poller to rebuild itself from the current config.
    pub reload: Arc<Notify>,
    /// Raised to ask the poller to retry its refused accounts now, in place
    /// (`Poller::retry_refused`): after a token is saved, and on a Refresh.
    pub retry_refused: Arc<Notify>,
    /// True once the app is quitting, which ends the poll loop. See
    /// `poller::stop`.
    pub quitting: watch::Sender<bool>,
    /// The outstanding confirmation for a sensitive write, if any.
    pub confirmations: crate::guard::Confirmations,
    /// The credential store the poller reads through: the system's, asking
    /// about each entry at most once until a person says to ask again
    /// (Retry, Refresh, a token saved). See [`AskOnce`].
    pub approvals: AskOnce<SystemTokenProvider>,
}

/// The shell-level status the popover's debug pane and the settings banner
/// read. Distinct from [`Snapshot`], which is entirely the core's.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The effective config path, as resolved.
    pub config_path: String,
    /// True when this run wrote the example because nothing was there.
    pub seeded: bool,
    /// No file yet at the DEFAULT path: a first launch the setup wizard owns.
    /// Read live, so it clears the moment the wizard (or a text-tab Save)
    /// writes the file.
    pub first_run: bool,
    /// Whether the current file loads.
    pub config_ok: bool,
    /// Its diagnostics, errors and warnings together.
    pub diagnostics: Vec<crate::config::DiagnosticView>,
    /// Seconds since the last tick, or `None` before the first.
    pub since_last_poll_secs: Option<u64>,
    /// Seconds until the next tick, floored at zero.
    pub next_poll_secs: Option<u64>,
    /// Whether the OS reports bridgewatch as a login item.
    pub launch_at_login: bool,
    /// `macos`, `linux`, ... so the frontend can say the right thing about
    /// left-clicking a tray icon.
    pub platform: String,
    /// True when the popover has a native vibrancy material behind it (macOS).
    pub vibrancy: bool,
    /// Where crash reporting stands; `ask` is the popover's cue to put the
    /// question. See `crash`.
    pub crash_reports: CrashReports,
    /// The notification pause in force, or `None`. See `quiet`.
    pub notifications_paused: Option<crate::quiet::PauseView>,
    /// The accounts whose credential prompt was cancelled or denied, and that
    /// are not asked about again until a person says so: the popover's
    /// "needs approval" strip, with its Retry.
    pub needs_approval: Vec<String>,
}

/// Where crash reporting stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrashReports {
    /// This build has no crash-report address (one compiled locally, or a
    /// fork's), so there is nothing to ask about and nothing is ever sent.
    Unavailable,
    /// The loaded file has no `[ui].send_crash_reports` yet: never answered.
    Ask,
    /// Answered no, or no configuration has loaded yet.
    Off,
    /// Answered yes, and a client is running.
    On,
}

impl CrashReports {
    /// `answer` is the loaded file's `[ui].send_crash_reports`, or `None`
    /// when no file has loaded. A first launch is not asked here: the file the
    /// question would be written to does not exist until the wizard writes it.
    pub fn of(has_address: bool, answer: Option<Option<bool>>, sending: bool) -> Self {
        match (has_address, answer) {
            (false, _) => Self::Unavailable,
            (true, Some(None)) => Self::Ask,
            (true, _) if sending => Self::On,
            (true, _) => Self::Off,
        }
    }
}

impl AppState {
    /// Build the shared state around a resolved configuration.
    pub fn new(resolved: crate::config::Resolved) -> Self {
        Self {
            config_path: resolved.path,
            inner: Mutex::new(Inner {
                snapshot: Snapshot::empty(),
                config: resolved.loaded.map(|l| l.config),
                validation: resolved.validation,
                last_poll: None,
                poll_gate: PollPolicy::new(&PollConfig::default(), &RateLimitBackoff::default()),
                next_poll_at: None,
                seeded: resolved.seeded,
                settings_tab: None,
                popover_hidden_at: None,
                popover_shortcut: Default::default(),
                disk_text: resolved.text,
                clients: BTreeMap::new(),
                refused: Vec::new(),
                quiet: Default::default(),
                acks: Default::default(),
                poll_task: None,
            }),
            poll_now: Arc::new(Notify::new()),
            reload: Arc::new(Notify::new()),
            retry_refused: Arc::new(Notify::new()),
            quitting: watch::Sender::new(false),
            confirmations: Default::default(),
            approvals: AskOnce::new(SystemTokenProvider),
        }
    }

    /// Record the file's text as a reload read it. Returns whether the reload
    /// should go ahead: always when `force`d, otherwise only when the text
    /// differs from what the last reload saw.
    pub fn note_disk_text(&self, raw: &str, force: bool) -> bool {
        let mut inner = self.lock();
        if !force && inner.disk_text.as_deref() == Some(raw) {
            return false;
        }
        inner.disk_text = Some(raw.to_string());
        true
    }

    /// Lock the mutable half.
    ///
    /// ⛔ Poison is recovered from, not propagated. Every critical section here
    /// is a field assignment or a clone, so a panic elsewhere while the lock
    /// was held cannot leave `Inner` half-written; but a poisoned lock that
    /// every later caller `expect`s turns ONE panic in the poller into a panic
    /// in every command, the tray menu and the next poller, permanently.
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask for an out-of-band poll, honouring the core's rate gate.
    ///
    /// Returns whether the request was passed on. `PollNow::PopoverOpened` is
    /// the one that is dropped when it arrives too soon: opening and closing
    /// the popover is a thing people do idly, and it must not become a request
    /// storm. A manual refresh, a wake and a config change all bypass it,
    /// which is [`PollNow::bypasses_gate`]'s judgement, not this file's.
    ///
    /// ⛔ The gate is [`PollPolicy::allows_poll_now`], and a request that passes
    /// marks it at once (check and mark under one lock). One popover open
    /// raises two requests, `show_popover` and then the webview's focus
    /// handler; gated on the last COMPLETED tick alone, the second arrived
    /// before the first tick finished and queued a second tick behind it.
    pub fn request_poll(&self, reason: PollNow) -> bool {
        let allowed = {
            let mut inner = self.lock();
            let allowed = inner.poll_gate.allows_poll_now(reason);
            if allowed {
                inner.poll_gate.mark_polled();
            }
            allowed
        };
        if allowed {
            self.poll_now.notify_one();
        }
        // A person asked: a refused account is retried too, at once, rather
        // than at its next backed-off attempt, and a credential prompt that
        // was cancelled may be shown once more.
        if reason == PollNow::Manual {
            self.ask_again();
        }
        allowed
    }

    /// A person asked to try the credential store again (Retry, Refresh, a
    /// token saved or a sign-in): forget every refused prompt and retry the
    /// refused accounts now. The ONE way a refused prompt is shown again.
    pub fn ask_again(&self) {
        self.approvals.ask_again();
        self.retry_refused.notify_one();
    }

    /// The accounts of `config` whose credential prompt was refused and is
    /// not asked again yet.
    pub fn needs_approval(&self, config: Option<&Config>) -> Vec<String> {
        let refused = self.approvals.refused();
        if refused.is_empty() {
            return Vec::new();
        }
        config
            .map(|c| {
                c.accounts
                    .iter()
                    .filter(|(name, account)| {
                        bridgewatch_core::token::read_service(name, account)
                            .is_some_and(|s| refused.contains(&s))
                    })
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ask the poller to drop itself and rebuild from the current config.
    pub fn request_reload(&self) {
        self.reload.notify_one();
    }

    /// The current shell status. `crash` is the reporter's two facts: whether
    /// the build has an address, and whether it is sending.
    pub fn status(&self, launch_at_login: bool, crash: (bool, bool)) -> Status {
        let mut inner = self.lock();
        let answer = inner.config.as_ref().map(|c| c.ui.send_crash_reports);
        let notifications_paused = inner.quiet.view(jiff::Timestamp::now());
        let needs_approval = self.needs_approval(inner.config.as_ref());
        Status {
            config_path: self.config_path.display().to_string(),
            seeded: inner.seeded,
            first_run: self.config_path == bridgewatch_core::config::default_path()
                && !self.config_path.exists(),
            config_ok: inner.validation.ok,
            diagnostics: inner.validation.diagnostics.clone(),
            since_last_poll_secs: inner.last_poll.map(|t| t.elapsed().as_secs()),
            next_poll_secs: inner
                .next_poll_at
                .map(|t| t.saturating_duration_since(Instant::now()).as_secs()),
            launch_at_login,
            platform: std::env::consts::OS.to_string(),
            vibrancy: crate::windows::vibrancy(),
            crash_reports: CrashReports::of(crash.0, answer, crash.1),
            notifications_paused,
            needs_approval,
        }
    }

    /// Run `f` on the notification pause state, under the lock.
    pub fn with_quiet<T>(&self, f: impl FnOnce(&mut crate::quiet::Quiet) -> T) -> T {
        f(&mut self.lock().quiet)
    }

    /// Record a completed tick's timings. The snapshot itself is stored by
    /// `poller::publish`, its one writer.
    pub fn record_tick(&self, next_interval: Duration) {
        let mut inner = self.lock();
        let now = Instant::now();
        inner.last_poll = Some(now);
        inner.poll_gate.mark_polled();
        // `checked_add`: an interval derived from a server's `Retry-After` is
        // not something to trust with a panic.
        inner.next_poll_at = now.checked_add(next_interval);
    }

    /// The latest snapshot, for first paint, with the configuration's own
    /// complaints on top while the file does not load.
    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        crate::poller::with_config_errors(inner.snapshot.clone(), &inner.validation)
    }

    /// The last configuration that loaded.
    pub fn config(&self) -> Option<Config> {
        self.lock().config.clone()
    }

    /// Replace the running poller's clients (empty when there is none).
    pub fn set_clients(&self, clients: BTreeMap<String, Arc<dyn CiClient>>) {
        self.lock().clients = clients;
    }

    /// Record which accounts the running poller refuses (empty when none).
    pub fn set_refused(&self, refused: Vec<String>) {
        self.lock().refused = refused;
    }

    /// Whether the running poller refuses this account's credential.
    pub fn is_refused(&self, account: &str) -> bool {
        self.lock().refused.iter().any(|a| a == account)
    }

    /// The client an account is polled through, if the poller has one.
    pub fn client(&self, account: &str) -> Option<Arc<dyn CiClient>> {
        self.lock().clients.get(account).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(text: &str) -> AppState {
        AppState::new(crate::config::Resolved {
            path: PathBuf::from("/nonexistent/config.toml"),
            seeded: false,
            first_run: false,
            loaded: None,
            validation: Validation::default(),
            text: Some(text.to_string()),
        })
    }

    #[test]
    fn the_watcher_seeing_a_save_this_process_made_does_not_rebuild_again() {
        // M4: a GUI save reloads once itself, then the file watcher sees the
        // same bytes land and used to rebuild the poller a second time.
        let state = state_with("a");
        assert!(
            state.note_disk_text("b", false),
            "a real change is a reload"
        );
        assert!(
            !state.note_disk_text("b", false),
            "the watcher's echo was not skipped"
        );
        assert!(
            state.note_disk_text("b", true),
            "Reload config must always rebuild"
        );
        assert!(!state.note_disk_text("b", false));
    }

    #[test]
    fn an_idle_popover_open_is_gated_and_a_manual_refresh_is_not() {
        let state = state_with("");
        state.record_tick(Duration::from_secs(60));
        assert!(!state.request_poll(PollNow::PopoverOpened));
        assert!(state.request_poll(PollNow::Manual));
    }

    /// A Refresh retries refused accounts at once (a permit is left for the
    /// poll loop), a popover open does not, and the refused list is what the
    /// token-save command asks.
    #[tokio::test]
    async fn a_manual_refresh_retries_refused_accounts_and_an_open_does_not() {
        let state = state_with("");
        let retried = || async {
            tokio::time::timeout(Duration::from_millis(50), state.retry_refused.notified())
                .await
                .is_ok()
        };
        state.request_poll(PollNow::PopoverOpened);
        assert!(!retried().await, "a popover open retried");
        state.request_poll(PollNow::Manual);
        assert!(retried().await, "a Refresh did not retry");

        assert!(!state.is_refused("gl"));
        state.set_refused(vec!["gl".into()]);
        assert!(state.is_refused("gl"));
        assert!(!state.is_refused("other"));
    }

    #[test]
    fn one_popover_open_is_one_permit_even_before_any_tick_completes() {
        // #12: one open raises two requests (`show_popover`, then the webview's
        // focus handler). The gate keyed on the last COMPLETED tick, which the
        // first request had not produced yet, so both passed and the open
        // cost two back-to-back ticks.
        let state = state_with("");
        assert!(state.request_poll(PollNow::PopoverOpened));
        assert!(
            !state.request_poll(PollNow::PopoverOpened),
            "the second signal of the same open was passed on"
        );
    }

    #[test]
    fn crash_reports_are_asked_about_once_a_file_has_loaded_without_an_answer() {
        use CrashReports::*;
        // No address: nothing to ask, whatever the file says.
        assert_eq!(CrashReports::of(false, Some(None), false), Unavailable);
        assert_eq!(
            CrashReports::of(false, Some(Some(true)), false),
            Unavailable
        );
        // Unanswered in a loaded file is the question; no file is not.
        assert_eq!(CrashReports::of(true, Some(None), false), Ask);
        assert_eq!(CrashReports::of(true, None, false), Off);
        // Answered.
        assert_eq!(CrashReports::of(true, Some(Some(false)), false), Off);
        assert_eq!(CrashReports::of(true, Some(Some(true)), true), On);
        // `On` is what the reporter does, not what the file asks for.
        assert_eq!(CrashReports::of(true, Some(Some(true)), false), Off);
    }

    #[test]
    fn a_huge_retry_after_cannot_panic_the_tick_bookkeeping() {
        let state = state_with("");
        state.record_tick(Duration::MAX);
        assert!(state.status(false, (false, false)).next_poll_secs.is_none());
    }

    /// What the popover asks the state for, before and after a tick: the
    /// status with a next poll, the snapshot, the configuration, the clients
    /// and the refused list, and the notification pause.
    #[test]
    fn the_state_answers_what_the_popover_asks() {
        let state = state_with("");
        let status = state.status(true, (true, false));
        assert!(status.launch_at_login);
        assert_eq!(status.next_poll_secs, None);
        assert!(status.needs_approval.is_empty(), "nothing was refused");
        state.record_tick(Duration::from_secs(60));
        assert!(state.status(false, (false, false)).next_poll_secs.unwrap() <= 60);
        assert!(state.snapshot().watches.is_empty());
        assert!(state.config().is_none());
        assert!(state.client("gl").is_none());
        state.set_clients(BTreeMap::new());
        assert!(state.client("gl").is_none());
        state.with_quiet(|q| q.pause_until_resumed());
        assert!(
            state
                .status(false, (false, false))
                .notifications_paused
                .is_some()
        );
        state.request_reload();
    }
}
