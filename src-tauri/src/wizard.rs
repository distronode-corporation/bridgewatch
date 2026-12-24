// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The first-run setup wizard's commands: thin wrappers over
//! `bridgewatch_core::wizard`, which holds every decision.
//!
//! What lives HERE is only what the core cannot do: turning the wizard's
//! `Connection` into a client (resolving a token, or taking a pasted one), the
//! confirmation gate in front of that, and the write, which goes through the
//! same `admit` + compare-and-swap path as every other write to the file.
//!
//! ⛔ The client is built by `poll::client_for_account`, the same function the
//! poller and the CLI build theirs with, and never by naming a provider's type
//! here. This built a `GitLabClient` outright, so a github account would have
//! had `/api/v4/...` paths and a `PRIVATE-TOKEN` header sent to api.github.com
//! on the wizard's very first step, and the 401 would have read as a bad
//! token. It later wired the sign-in transport itself, a copy of the poller's
//! that an auth change there would have left behind.
//!
//! ⛔ Two rules carried over from `guard`:
//! - A `command` token source RUNS A PROGRAM, and a keyring or environment
//!   source sent to a host no account uses exports that credential. The live
//!   steps (1, 2 and 4) resolve a token on every call, so a connection that
//!   would do either is answered with a `ConfirmRequest` first. Once
//!   confirmed, that exact (base_url, token source) pair is remembered for the
//!   life of the process, because the wizard calls four commands with it.
//! - A pasted token (`secret`) is used for the request and, on save, stored
//!   in bridgewatch's own keyring entry. It is never logged, never echoed and
//!   never in the file (the core refuses a result that contains one).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use bridgewatch_core::client::{CiClient, RequestRing};
use bridgewatch_core::config::{Account, Config, ProjectRef, Provider, TokenSource};
use bridgewatch_core::poll::{self, PollerError};
use bridgewatch_core::token::{self, Secret, SystemTokenProvider, TokenProvider};
use bridgewatch_core::wizard::{
    self, CliTokenDetection, ExpectSuggestions, FailureKind, Identity, MarkerSuggestions,
    ProjectListing, RecentListing, ResolvedProject, StepIssue, SystemKeyringProbe, WizardAnswers,
    WizardError, WizardFailure, WizardStep,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

use crate::config::{DiagnosticView, Validation};
use crate::guard::{ConfirmRequest, Confirmations};
use crate::state::AppState;

/// The wizard window's label (declared in tauri.conf.json).
pub const WIZARD: &str = "wizard";

/// The account name used for a connection that does not name one. It never
/// reaches the file; it only keys the guard's comparison.
const UNNAMED: &str = "(setup wizard)";

/// How to reach the instance for the live steps. Mirrors `Connection` in
/// src/components/wizard/api.ts.
#[derive(Debug, Clone, Deserialize)]
pub struct Connection {
    /// Which provider the account talks to. Absent is `gitlab`, so a caller
    /// that predates the key means what it always did.
    #[serde(default)]
    pub provider: Provider,
    /// Instance root.
    pub base_url: String,
    /// Where the token comes from.
    pub token: TokenSource,
    /// A pasted token, for `{ own: true }` before it has been stored.
    #[serde(default)]
    pub secret: Option<String>,
    /// The id of a `ConfirmRequest` the user accepted.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The account name the answers use, so `{ own: true }` finds that
    /// account's stored token and the guard compares like with like.
    #[serde(default)]
    pub account: Option<String>,
}

/// Either the answer, or the question that has to be answered first.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Confirmable<T> {
    /// The command ran.
    Ready(T),
    /// Nothing ran; confirm and repeat the call with `confirm: confirm.id`.
    NeedsConfirm {
        /// What to ask.
        confirm: ConfirmRequest,
    },
}

/// `previewConfig`'s answer.
#[derive(Debug, Serialize)]
pub struct WizardPreview {
    /// The complete config.toml that a save would write.
    pub toml: String,
    /// Load warnings, located in `toml`.
    pub warnings: Vec<DiagnosticView>,
    /// True when an existing file is being edited.
    pub edited_existing: bool,
    /// The id of the primary watch already in the file, when the new watch was
    /// added as secondary because of it. The review step says so.
    pub secondary_because: Option<String>,
    /// One-click setup: the ids of the watches the save adds. Absent for the
    /// step-by-step wizard, so its answer is exactly what it was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// One-click setup: watches the file already had for a project asked for,
    /// left as they are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub already_watched: Vec<String>,
}

/// `save`'s answer: the shell's `Validation`, plus answers the core refused
/// and where the file went.
#[derive(Debug, Serialize)]
pub struct WizardSaveResult {
    /// The write's validation (`confirm` / `conflict` as for any write).
    #[serde(flatten)]
    pub validation: Validation,
    /// Per-step problems; the wizard jumps to the first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<StepIssue>,
    /// The file written, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Per-process wizard state, managed by Tauri.
#[derive(Default)]
pub struct WizardSession {
    confirmations: Confirmations,
    /// Connections the user has confirmed, as their gate key.
    approved: Mutex<HashSet<String>>,
}

impl WizardSession {
    /// Let a connection through, or say what must be confirmed first.
    ///
    /// A pasted secret needs no confirmation: the token source is not read.
    pub fn gate(&self, conn: &Connection, running: Option<&Config>) -> Result<(), ConfirmRequest> {
        if has_secret(conn) {
            return Ok(());
        }
        let changes = connection_changes(conn, running);
        if changes.is_empty() {
            return Ok(());
        }
        let key = gate_key(conn);
        let mut approved = self
            .approved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if approved.contains(&key) {
            return Ok(());
        }
        if self.confirmations.redeem(conn.confirm.as_deref(), &key) {
            approved.insert(key);
            return Ok(());
        }
        Err(self.confirmations.issue(&key, changes))
    }
}

fn has_secret(conn: &Connection) -> bool {
    conn.secret.as_deref().is_some_and(|s| !s.trim().is_empty())
}

/// What a confirmation is bound to: the host and the token source, exactly.
fn gate_key(conn: &Connection) -> String {
    serde_json::to_string(&(conn.base_url.trim(), &conn.token)).unwrap_or_default()
}

/// The guard's sentences for using this connection, measured against what
/// is running: the same rules a write of such an account would meet.
pub fn connection_changes(conn: &Connection, running: Option<&Config>) -> Vec<String> {
    let mut candidate = Config::default();
    candidate.accounts.insert(
        conn.account.clone().unwrap_or_else(|| UNNAMED.to_string()),
        account_for(conn),
    );
    crate::guard::sensitive_changes(running, &candidate)
}

/// ⛔ `Account::for_instance`, never `Account::default()` with a provider
/// assigned afterwards: the three provider-dependent defaults (`api_path`,
/// `header` and `base_url`) are taken when the struct is built, so the obvious
/// spelling yields a GitHub account carrying `/api/v4` and `PRIVATE-TOKEN`.
///
/// ⛔ A GitHub `api_path` follows the host, exactly as the file the wizard
/// writes will say: GitHub Enterprise Server serves its API under `/api/v3`,
/// and the provider default of "" would send the wizard's own requests to the
/// web UI's `/user` page instead. `for_instance` decides it, for the sign-in
/// too.
fn account_for(conn: &Connection) -> Account {
    Account {
        token: conn.token.clone(),
        ..Account::for_instance(conn.provider, &conn.base_url)
    }
}

fn failure(kind: FailureKind, message: impl Into<String>) -> WizardFailure {
    WizardFailure {
        kind,
        message: message.into(),
        issues: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn answer_issue(field: &str, message: String) -> WizardFailure {
    WizardFailure {
        kind: FailureKind::Answers,
        message: message.clone(),
        issues: vec![StepIssue {
            step: WizardStep::Account,
            field: field.into(),
            message,
        }],
        diagnostics: Vec::new(),
    }
}

/// The client for a connection, built exactly as the poller builds an
/// account's (`poll::client_for_account`): a pasted token wins, otherwise the
/// source is resolved, and a sign-in is built on its stored session.
///
/// Token and sign-in failures are reported against the account step's `token`
/// field, with the core's own message (which never contains a token).
///
/// ⚠️ Blocking: resolving a source can raise a Keychain prompt or run a
/// program, so `connect` calls this on a blocking thread.
pub fn client_for(
    conn: &Connection,
    store: Arc<dyn TokenProvider>,
) -> Result<Arc<dyn CiClient>, WizardFailure> {
    let pasted = conn
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Secret::new);
    let name = conn.account.as_deref().unwrap_or(UNNAMED);
    let account = account_for(conn);
    // ⛔ A 1.x value is bound, on first use, to the base_url it is resolved
    // against, and here that is the WEBVIEW's answer, not the file's. So the
    // wizard never makes that first use: only the poller does, against the
    // file. A bound entry is safe to resolve here, because `resolve` refuses
    // it for any other server.
    // ⛔ A read that may ask (`own_token_status_asking`): the wizard runs on a
    // person's click, and a quiet read would answer "needs approval" for a
    // 1.x value the store asks about, which would walk past this guard.
    if pasted.is_none()
        && matches!(conn.token, TokenSource::Own(true))
        && let Ok(token::OwnTokenStatus::Legacy) =
            token::own_token_status_asking(name, &account, store.as_ref())
    {
        return Err(answer_issue(
            "token",
            "the stored token was saved by bridgewatch 1.x and is not tied to a server yet: \
             paste it again here, or let the app use it once on the account's current server"
                .to_string(),
        ));
    }
    poll::client_for_account(name, &account, pasted, store, RequestRing::new(16)).map_err(|e| {
        match e {
            PollerError::Token(_, e) => {
                answer_issue("token", format!("could not read the token: {e}"))
            }
            PollerError::SignIn(_, e) => answer_issue("token", e.to_string()),
            other => failure(FailureKind::Network, other.to_string()),
        }
    })
}

/// Check the base URL before anything is sent to it.
pub fn check_base_url(base_url: &str) -> Result<(), WizardFailure> {
    match url::Url::parse(base_url.trim()) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => Ok(()),
        _ => Err(answer_issue(
            "base_url",
            "the instance address must start with https:// (or http://)".into(),
        )),
    }
}

/// Gate, resolve and build a client. `Ok(Err(request))` means "confirm first".
///
/// This and the commands that call it are generic over the runtime so a test
/// can run them with Tauri's mock one; the app only passes its own handle.
async fn connect<R: Runtime>(
    app: &AppHandle<R>,
    conn: &Connection,
) -> Result<Result<Arc<dyn CiClient>, ConfirmRequest>, WizardFailure> {
    check_base_url(&conn.base_url)?;
    let running = app.state::<Arc<AppState>>().config();
    if let Err(request) = app.state::<WizardSession>().gate(conn, running.as_ref()) {
        return Ok(Err(request));
    }
    // Off the async threads: a keyring read can raise a Keychain prompt, and
    // a command source runs a program. A sign-in was stored under
    // `conn.account` by `oauth_start`, and is read from there.
    let building = conn.clone();
    tauri::async_runtime::spawn_blocking(move || {
        client_for(&building, Arc::new(SystemTokenProvider))
    })
    .await
    .map_err(|e| failure(FailureKind::Network, e.to_string()))?
    .map(Ok)
}

/// Every command rejects with the core's `WizardFailure` JSON,
/// `{kind, message, issues, diagnostics}`, diagnostics in the core's
/// `Diagnostic` shape (the wizard UI maps them itself).
fn fail(e: WizardError) -> WizardFailure {
    e.to_failure()
}

/// Is the provider CLI's keyring item present for this instance? Existence
/// only; the token is never read.
///
/// ⛔ The probe cannot return a value: `KeyringProbe::exists` answers a bool,
/// the macOS branch runs `security find-generic-password` WITHOUT `-w` or `-g`
/// (which prints attributes and never the password) and the Linux branch
/// discards `secret-tool`'s stdout. So no credential enters this process, and
/// nothing that reaches the IPC payload, a log line or a test message could
/// carry one even by mistake.
#[tauri::command]
pub async fn wizard_detect_cli_token(base_url: String, provider: Provider) -> CliTokenDetection {
    tauri::async_runtime::spawn_blocking(move || {
        wizard::detect_cli_token(&SystemKeyringProbe, provider, &base_url)
    })
    .await
    .unwrap_or_else(|e| CliTokenDetection::Unavailable {
        reason: e.to_string(),
    })
}

/// Step 1: who is this token?
#[tauri::command]
pub async fn wizard_test_connection<R: Runtime>(
    connection: Connection,
    app: AppHandle<R>,
) -> Result<Confirmable<Identity>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    wizard::test_connection(client.as_ref(), connection.provider)
        .await
        .map(Confirmable::Ready)
        .map_err(fail)
}

/// Step 2: the projects this token can pick from.
#[tauri::command]
pub async fn wizard_list_projects<R: Runtime>(
    connection: Connection,
    search: Option<String>,
    app: AppHandle<R>,
) -> Result<Confirmable<ProjectListing>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    // The token's kind decides whether listing is possible at all (a project
    // token cannot usefully list), so ask who it is first.
    let identity = wizard::test_connection(client.as_ref(), connection.provider)
        .await
        .map_err(fail)?;
    let search = search.as_deref().map(str::trim).filter(|s| !s.is_empty());
    wizard::list_projects(
        client.as_ref(),
        connection.provider,
        &identity.token,
        search,
    )
    .await
    .map(Confirmable::Ready)
    .map_err(fail)
}

/// Step 1, once a sign-in or Test connection succeeded: the one-click list,
/// the account's ten most recently active projects with the top three ticked.
///
/// ⚠️ It asks who the token is first, as `wizard_list_projects` does, because
/// a project token cannot usefully list; that is `/user` and the token's own
/// description, never a second list request.
#[tauri::command]
pub async fn wizard_recent_projects<R: Runtime>(
    connection: Connection,
    app: AppHandle<R>,
) -> Result<Confirmable<RecentListing>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    recent_for(client.as_ref(), &connection)
        .await
        .map(Confirmable::Ready)
        .map_err(fail)
}

/// `wizard_recent_projects` once the client exists: who the token is, then
/// the list, for the connection's own instance.
async fn recent_for(
    client: &dyn CiClient,
    connection: &Connection,
) -> Result<RecentListing, WizardError> {
    let identity = wizard::test_connection(client, connection.provider).await?;
    wizard::recent_projects(
        client,
        connection.provider,
        &identity.token,
        &connection.base_url,
    )
    .await
}

/// Step 2: resolve a typed id, path or pasted project URL.
#[tauri::command]
pub async fn wizard_resolve_project<R: Runtime>(
    connection: Connection,
    id_or_path: String,
    app: AppHandle<R>,
) -> Result<Confirmable<ResolvedProject>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    wizard::resolve_project(
        client.as_ref(),
        connection.provider,
        &connection.base_url,
        &id_or_path,
    )
    .await
    .map(Confirmable::Ready)
    .map_err(fail)
}

/// Step 4: deploy-marker suggestions from the ref's latest pipeline.
#[tauri::command]
pub async fn wizard_suggest_deploy_markers<R: Runtime>(
    connection: Connection,
    project: ProjectRef,
    ref_name: String,
    workflow: Option<String>,
    app: AppHandle<R>,
) -> Result<Confirmable<MarkerSuggestions>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    wizard::suggest_deploy_markers(client.as_ref(), &project, &ref_name, workflow.as_deref())
        .await
        .map(Confirmable::Ready)
        .map_err(fail)
}

/// Step 3, GitHub with one row per push: the workflow files the newest pushes
/// ran, for `expect`. One request.
#[tauri::command]
pub async fn wizard_suggest_expected_workflows<R: Runtime>(
    connection: Connection,
    project: ProjectRef,
    ref_name: String,
    sources: Vec<String>,
    app: AppHandle<R>,
) -> Result<Confirmable<ExpectSuggestions>, WizardFailure> {
    let client = match connect(&app, &connection).await? {
        Ok(c) => c,
        Err(confirm) => return Ok(Confirmable::NeedsConfirm { confirm }),
    };
    wizard::suggest_expected_workflows(client.as_ref(), &project, &ref_name, &sources)
        .await
        .map(Confirmable::Ready)
        .map_err(fail)
}

/// The text a save would write, given what is on disk. Pure.
pub fn preview(answers: &WizardAnswers, existing: &str) -> Result<WizardPreview, WizardFailure> {
    let existing = (!existing.trim().is_empty()).then_some(existing);
    let built = wizard::build_config(answers, existing).map_err(fail)?;
    let warnings = built
        .warnings
        .iter()
        .map(|d| DiagnosticView::new(d, &built.toml))
        .collect();
    Ok(WizardPreview {
        toml: built.toml,
        warnings,
        edited_existing: built.edited_existing,
        secondary_because: built.secondary_because,
        added: built.added,
        already_watched: built.already_watched,
    })
}

/// Step 6: the config.toml the answers produce. Writes nothing.
#[tauri::command]
pub fn wizard_preview_config(
    answers: WizardAnswers,
    app: AppHandle,
) -> Result<WizardPreview, WizardFailure> {
    let state = app.state::<Arc<AppState>>();
    let existing = crate::commands::read_or_empty(&state.config_path)
        .map_err(|e| failure(FailureKind::ExistingConfig, e.to_string()))?;
    preview(&answers, &existing)
}

/// Step 6: write it.
///
/// Order: build (the core refuses bad answers and any token in the text),
/// admit (validation + the Lo13/M11 confirmation, the same gate as every
/// write), store a pasted token, compare-and-swap the file, reload. A
/// `confirm` answer wrote nothing; a `conflict` answer wrote nothing because
/// the file changed since it was read.
#[tauri::command]
pub async fn wizard_save(
    answers: WizardAnswers,
    secret: Option<String>,
    confirm: Option<String>,
    oauth_account: Option<String>,
    app: AppHandle,
) -> Result<WizardSaveResult, WizardFailure> {
    let state = app.state::<Arc<AppState>>().inner().clone();
    let path = state.config_path.clone();
    let base = crate::commands::read_or_empty(&path)
        .map_err(|e| failure(FailureKind::ExistingConfig, e.to_string()))?;

    let built = match preview(&answers, &base) {
        Ok(p) => p,
        Err(f) if f.kind == FailureKind::Answers => {
            return Ok(WizardSaveResult {
                validation: Validation {
                    ok: false,
                    ..Validation::default()
                },
                issues: f.issues,
                path: None,
            });
        }
        Err(f) => return Err(f),
    };

    let validation = match crate::commands::admit(
        &path,
        &base,
        &built.toml,
        state.config().as_ref(),
        &state.confirmations,
        confirm.as_deref(),
    ) {
        Ok(v) => v,
        Err(refused) => {
            return Ok(WizardSaveResult {
                validation: refused,
                issues: Vec::new(),
                path: None,
            });
        }
    };

    // A sign-in made on the account step under an earlier name (the wizard
    // reports which as `oauth_account`) is moved to the name being saved,
    // before the write, for the same reason as a pasted token: the reload the
    // write triggers has to find it. Never guessed: without the wizard's word
    // nothing is moved, because the entry could be another account's.
    if let TokenSource::Oauth(_) = &answers.token
        && let Some(signed_in_as) =
            oauth_account.filter(|a| !a.trim().is_empty() && *a != answers.account)
    {
        let to = answers.account.clone();
        tauri::async_runtime::spawn_blocking(move || {
            bridgewatch_core::oauth::store::rename(&signed_in_as, &to, &SystemTokenProvider)
        })
        .await
        .map_err(|e| failure(FailureKind::Network, e.to_string()))?
        .map_err(|e| answer_issue("token", format!("could not move the sign-in: {e}")))?;
    }

    // Stored BEFORE the write, so the reload the write triggers finds it.
    //
    // ⛔ And put back if the write then fails (an I/O error, or a file that
    // changed since it was read): the new entry is bound to the NEW base_url,
    // and a file still naming the old one would refuse it, locking the
    // account out of a token that used to work.
    let mut stored_over: Option<(String, Previous)> = None;
    if let (TokenSource::Own(true), Some(pasted)) = (&answers.token, secret.as_deref()) {
        let pasted = pasted.trim().to_string();
        if !pasted.is_empty() {
            let account = answers.account.clone();
            // ⛔ Bound to the base_url being ADMITTED: the account as the text
            // `admit` just checked, and the write below puts on disk, says it.
            // The token is sent to that server and no other.
            let base_url = admitted_base_url(&built.toml, &path, &answers.account)?;
            let previous = tauri::async_runtime::spawn_blocking(move || {
                let previous = previous_own(&account, &SystemTokenProvider);
                token::set_own_token(
                    &account,
                    &base_url,
                    &Secret::new(pasted),
                    &SystemTokenProvider,
                )
                .map(|()| previous)
            })
            .await
            .map_err(|e| failure(FailureKind::Network, e.to_string()))?
            .map_err(|e| answer_issue("token", format!("could not store the token: {e}")))?;
            stored_over = Some((answers.account.clone(), previous));
        }
    }

    // Saving from the wizard is a person acting on the credential store: the
    // reload the write triggers may ask about a prompt cancelled earlier.
    state.approvals.ask_again();

    // On a blocking thread: a write that moves an account reads and writes
    // the credential store first (`commands::store_admitted`).
    let validation = {
        let (app, state, base, text) =
            (app.clone(), state.clone(), base.clone(), built.toml.clone());
        tauri::async_runtime::spawn_blocking(move || {
            crate::commands::write_admitted(&app, &state, &base, &text, validation)
        })
        .await
        .map_err(|e| failure(FailureKind::Network, e.to_string()))?
    };
    let written = validation.ok;
    if !written && let Some((account, previous)) = stored_over {
        let restored = tauri::async_runtime::spawn_blocking(move || {
            restore_own(&account, previous, &SystemTokenProvider)
        })
        .await;
        if !matches!(restored, Ok(Ok(()))) {
            tracing::warn!("the file was not written, and the stored token could not be put back");
        }
    }
    let mut result = WizardSaveResult {
        validation,
        issues: Vec::new(),
        path: written.then(|| path.display().to_string()),
    };
    if written
        && let Some(wanted) = answers.launch_at_login
        && let Err(e) = crate::commands::set_login_item(&app, wanted)
    {
        result.validation.diagnostics.push(DiagnosticView {
            severity: "warning".into(),
            path: "ui.launch_at_login".into(),
            message: format!("saved, but the login item could not be changed: {e}"),
            line: None,
            col: None,
        });
    }
    if written {
        hide_wizard(&app);
    }
    Ok(result)
}

/// The `base_url` of `account` in the text being admitted, which is what a
/// pasted token is bound to: never the webview's answer, which the core may
/// have normalised on its way into the file.
fn admitted_base_url(
    toml: &str,
    path: &std::path::Path,
    account: &str,
) -> Result<String, WizardFailure> {
    bridgewatch_core::config::parse_lenient(toml, path)
        .ok()
        .and_then(|(c, _)| c.accounts.get(account).map(|a| a.base_url.clone()))
        .ok_or_else(|| {
            answer_issue(
                "token",
                "could not store the token: the account is not in the file being saved".to_string(),
            )
        })
}

/// What an account's own entry held before the wizard stored over it.
#[derive(Debug, PartialEq, Eq)]
enum Previous {
    /// This value, as the store returned it.
    Value(String),
    /// Nothing was stored.
    Nothing,
    /// It could not be read, so it cannot be put back either.
    Unknown,
}

fn previous_own(account: &str, store: &dyn TokenProvider) -> Previous {
    match store.keyring_get(
        &SystemTokenProvider::own_service(account),
        SystemTokenProvider::OWN_USER,
    ) {
        Ok(raw) => Previous::Value(raw),
        Err(token::TokenError::NoEntry { .. }) => Previous::Nothing,
        Err(_) => Previous::Unknown,
    }
}

/// Put an own entry back as [`previous_own`] found it. An entry that could
/// not be read is left as it is now: deleting it would lose more.
fn restore_own(
    account: &str,
    previous: Previous,
    store: &dyn TokenProvider,
) -> Result<(), token::TokenError> {
    let service = SystemTokenProvider::own_service(account);
    match previous {
        Previous::Value(raw) => store.keyring_set(&service, SystemTokenProvider::OWN_USER, &raw),
        Previous::Nothing => store.keyring_delete(&service, SystemTokenProvider::OWN_USER),
        Previous::Unknown => Ok(()),
    }
}

/// "I'll edit config.toml": leave the wizard, writing nothing, and open
/// Settings on the text editor. On a first launch the file does not exist;
/// the text tab reads it as empty and its Save creates it, as an explicit act.
#[tauri::command]
pub fn wizard_skip(app: AppHandle) {
    hide_wizard(&app);
    crate::windows::show_settings(&app, Some("text"));
}

/// Open the wizard window (tray menu, Settings).
#[tauri::command]
pub fn open_wizard(app: AppHandle) {
    show_wizard(&app);
}

/// Show and focus the wizard window.
pub fn show_wizard(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WIZARD) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn hide_wizard(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WIZARD) {
        let _ = window.hide();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bridgewatch_core::token::TokenError;
    use std::path::Path;

    fn conn(base: &str, token: TokenSource) -> Connection {
        Connection {
            provider: Provider::Gitlab,
            base_url: base.into(),
            token,
            secret: None,
            confirm: None,
            account: None,
        }
    }

    fn running(raw: &str) -> Config {
        bridgewatch_core::config::parse_str(raw, Path::new("x.toml"))
            .unwrap()
            .config
    }

    #[test]
    fn a_command_source_runs_only_after_confirmation_and_then_stays_approved() {
        // Lo13 for the wizard: step 1 resolves the token, and a command
        // source runs a program. No call may run it unconfirmed.
        let s = WizardSession::default();
        let mut c = conn(
            "https://gitlab.com",
            TokenSource::Command(vec!["pass".into(), "gitlab".into()]),
        );
        let request = s.gate(&c, None).expect_err("ran unconfirmed");
        assert!(request.changes[0].contains("`pass gitlab`"), "{request:?}");
        // A wrong id is refused (and spends the request).
        c.confirm = Some("nope".into());
        assert!(s.gate(&c, None).is_err());
        let request = s.gate(&c, None).unwrap_err();
        c.confirm = Some(request.id);
        assert!(s.gate(&c, None).is_ok());
        // The four live steps reuse the connection: no second question.
        c.confirm = None;
        assert!(s.gate(&c, None).is_ok());
        // A different program is a different question.
        c.token = TokenSource::Command(vec!["sh".into()]);
        assert!(s.gate(&c, None).is_err());
    }

    #[test]
    fn a_stored_credential_is_sent_to_a_new_host_only_after_confirmation() {
        // M11 for the wizard: a keyring entry shipped to a host no account uses.
        let s = WizardSession::default();
        let glab = TokenSource::Keyring {
            service: "glab:gitlab.com:token".into(),
            user: String::new(),
        };
        let cfg =
            running("[accounts.gl]\nbase_url = \"https://gitlab.com\"\ntoken = { own = true }\n");
        assert!(
            s.gate(&conn("https://gitlab.com", glab.clone()), Some(&cfg))
                .is_ok()
        );
        assert!(
            s.gate(&conn("https://evil.example", glab.clone()), Some(&cfg))
                .is_err()
        );
        // A pasted token reads no stored credential, so nothing to confirm.
        let mut pasted = conn("https://evil.example", glab);
        pasted.secret = Some("typed".into());
        assert!(s.gate(&pasted, Some(&cfg)).is_ok());
        // `own` is the account's own entry: exempt, as in `guard`.
        assert!(
            s.gate(&conn("https://new.example", TokenSource::Own(true)), None)
                .is_ok()
        );
    }

    /// ⛔ A pasted token is bound to the account as the text being written
    /// says it, not to anything the webview sent alongside.
    #[test]
    fn a_pasted_token_is_bound_to_the_base_url_being_written() {
        let answers = bridgewatch_core::wizard::WizardAnswers {
            account: "lab".into(),
            base_url: "https://GitLab.Example.com/".into(),
            token: TokenSource::Own(true),
            project: Some(bridgewatch_core::config::ProjectRef::Id(1)),
            ..Default::default()
        };
        let built = preview(&answers, "").expect("builds");
        let base = admitted_base_url(&built.toml, Path::new("x.toml"), "lab").unwrap();
        assert_eq!(
            bridgewatch_core::oauth::origin_of(&base).as_deref(),
            Some("https://gitlab.example.com")
        );
        let missing = admitted_base_url(&built.toml, Path::new("x.toml"), "other").unwrap_err();
        assert_eq!(missing.issues[0].field, "token");
    }

    /// A store holding one 1.x (bare) own value, under `bridgewatch:gl`,
    /// that the store asks about: a quiet read only says "needs approval",
    /// as the macOS Keychain does for an item another build wrote.
    #[derive(Default)]
    struct OneLegacy(Mutex<Vec<String>>);
    impl TokenProvider for OneLegacy {
        fn keyring_get(&self, service: &str, user: &str) -> Result<String, TokenError> {
            if service == "bridgewatch:gl" && user == "token" {
                return Ok("glpat-legacy".into());
            }
            Err(TokenError::NoEntry {
                service: service.into(),
                user: user.into(),
            })
        }
        fn keyring_get_quiet(&self, service: &str, user: &str) -> Result<String, TokenError> {
            if service == "bridgewatch:gl" && user == "token" {
                return Err(TokenError::NeedsApproval {
                    service: service.into(),
                    refused: false,
                });
            }
            self.keyring_get(service, user)
        }
        fn keyring_set(&self, service: &str, _: &str, _: &str) -> Result<(), TokenError> {
            self.0.lock().unwrap().push(service.into());
            Ok(())
        }
        fn keyring_delete(&self, _: &str, _: &str) -> Result<(), TokenError> {
            Ok(())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
        fn run(&self, _: &[String]) -> Result<String, TokenError> {
            unreachable!()
        }
    }

    /// ⛔ The wizard's connection carries the webview's base_url, so it never
    /// binds a 1.x value: that would tie the token to whatever host the form
    /// names. It asks for a paste instead, and writes nothing.
    #[test]
    fn the_wizard_never_binds_a_1x_value_to_the_forms_host() {
        let store = Arc::new(OneLegacy::default());
        let mut c = conn("https://evil.example", TokenSource::Own(true));
        c.account = Some("gl".into());
        let Err(f) = client_for(&c, store.clone()) else {
            panic!("a 1.x value was used for the form's host");
        };
        assert_eq!(f.issues[0].field, "token");
        assert!(f.message.contains("bridgewatch 1.x"), "{}", f.message);
        assert!(store.0.lock().unwrap().is_empty(), "nothing was bound");

        // A paste is what was asked for, and is used.
        c.secret = Some("glpat-typed".into());
        assert!(client_for(&c, store.clone()).is_ok());
        assert!(store.0.lock().unwrap().is_empty());
    }

    /// A credential store in memory, for the save-then-restore test.
    #[derive(Default)]
    struct Memory(Mutex<std::collections::BTreeMap<String, String>>);
    impl TokenProvider for Memory {
        fn keyring_get(&self, service: &str, user: &str) -> Result<String, TokenError> {
            self.0
                .lock()
                .unwrap()
                .get(service)
                .cloned()
                .ok_or_else(|| TokenError::NoEntry {
                    service: service.into(),
                    user: user.into(),
                })
        }
        fn keyring_set(&self, service: &str, _: &str, secret: &str) -> Result<(), TokenError> {
            self.0.lock().unwrap().insert(service.into(), secret.into());
            Ok(())
        }
        fn keyring_delete(&self, service: &str, _: &str) -> Result<(), TokenError> {
            self.0.lock().unwrap().remove(service);
            Ok(())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
        fn run(&self, _: &[String]) -> Result<String, TokenError> {
            unreachable!()
        }
    }

    /// ⛔ A save whose file write fails puts the account's entry back: the
    /// token bound to the new base_url would otherwise sit beside a file still
    /// naming the old one, and the account would refuse a token that worked.
    #[test]
    fn a_failed_save_puts_the_previous_own_entry_back() {
        let store = Memory::default();
        let account = |base: &str| Account {
            base_url: base.into(),
            token: TokenSource::Own(true),
            ..Account::default()
        };
        token::set_own_token("gl", "https://a.example", &Secret::new("glpat-A"), &store).unwrap();

        let previous = previous_own("gl", &store);
        token::set_own_token("gl", "https://b.example", &Secret::new("glpat-B"), &store).unwrap();
        restore_own("gl", previous, &store).unwrap();
        assert_eq!(
            token::resolve("gl", &account("https://a.example"), &store)
                .unwrap()
                .expose(),
            "glpat-A",
            "the old token works on the old server again"
        );

        // Nothing before: nothing after.
        let previous = previous_own("new", &store);
        assert_eq!(previous, Previous::Nothing);
        token::set_own_token("new", "https://b.example", &Secret::new("glpat-B"), &store).unwrap();
        restore_own("new", previous, &store).unwrap();
        assert!(!store.0.lock().unwrap().contains_key("bridgewatch:new"));
    }

    struct NoStore;
    impl TokenProvider for NoStore {
        fn keyring_get(&self, _: &str, _: &str) -> Result<String, TokenError> {
            Err(TokenError::NotConfigured("x".into()))
        }
        fn keyring_set(&self, _: &str, _: &str, _: &str) -> Result<(), TokenError> {
            unreachable!()
        }
        fn keyring_delete(&self, _: &str, _: &str) -> Result<(), TokenError> {
            unreachable!()
        }
        fn env(&self, name: &str) -> Option<String> {
            (name == "GL").then(|| "from-env".into())
        }
        fn run(&self, _: &[String]) -> Result<String, TokenError> {
            unreachable!("a command source ran")
        }
    }

    /// The pasted token, the resolved source and a missing one, through the
    /// same `client_for_account` the poller uses. A client cannot show its
    /// token, so "the pasted one won" is proven by the command source NOT
    /// running (`NoStore::run` panics).
    #[test]
    fn a_pasted_token_wins_and_a_missing_one_is_a_token_issue() {
        let store = || Arc::new(NoStore) as Arc<dyn TokenProvider>;
        let mut c = conn("https://gitlab.com", TokenSource::Own(true));
        c.secret = Some("  pasted  ".into());
        assert!(client_for(&c, store()).is_ok());
        // Even over a command source: the pasted token is what was asked for.
        c.token = TokenSource::Command(vec!["x".into()]);
        assert!(client_for(&c, store()).is_ok());

        let env = conn("https://gitlab.com", TokenSource::Env("GL".into()));
        assert!(client_for(&env, store()).is_ok());

        let Err(f) = client_for(&conn("https://gitlab.com", TokenSource::Own(true)), store())
        else {
            panic!("a client was built with no token");
        };
        assert_eq!(f.kind, FailureKind::Answers);
        assert_eq!(f.issues[0].field, "token");
        assert_eq!(f.issues[0].step, WizardStep::Account);
        // No `{}` of the message: printing a token failure, even this one,
        // reads to CodeQL as logging a secret.
        assert!(f.message.starts_with("could not read the token"));
    }

    #[test]
    fn only_an_http_or_https_instance_is_contacted() {
        assert!(check_base_url("https://gitlab.com").is_ok());
        assert!(check_base_url("http://gitlab.internal:8080").is_ok());
        for bad in ["gitlab.com", "file:///etc", "ftp://x", ""] {
            let f = check_base_url(bad).expect_err(bad);
            assert_eq!(f.issues[0].field, "base_url");
        }
    }

    fn answers() -> WizardAnswers {
        WizardAnswers {
            account: "gitlab".into(),
            base_url: "https://gitlab.com".into(),
            token: TokenSource::Own(true),
            project: Some(ProjectRef::Id(42)),
            watch_id: "app-main".into(),
            ref_name: "main".into(),
            deploy_markers: vec!["deploy".into()],
            ..WizardAnswers::default()
        }
    }

    #[test]
    fn the_preview_is_a_config_the_shell_would_admit() {
        let p = preview(&answers(), "").unwrap();
        assert!(!p.edited_existing);
        assert!(
            Validation::of(&p.toml, Path::new("x.toml")).ok,
            "{}",
            p.toml
        );
        // The same text passes the write gate with no question (own token,
        // no command): a first-run save is one click.
        let c = Confirmations::default();
        assert!(crate::commands::admit(Path::new("x.toml"), "", &p.toml, None, &c, None).is_ok());
    }

    /// The Tauri wizard hands `preview` the file on disk, so a second run over
    /// a config with a primary adds a secondary watch and the preview says
    /// which primary it deferred to; the `primary` answer overrides it.
    #[test]
    fn a_second_wizard_run_over_a_primary_adds_a_secondary_and_says_so() {
        let first = preview(&answers(), "").unwrap().toml;
        let mut second = answers();
        second.project = Some(ProjectRef::Id(7));
        second.watch_id = "other-main".into();

        let p = preview(&second, &first).unwrap();
        assert_eq!(p.secondary_because.as_deref(), Some("app-main"));
        assert!(
            p.warnings
                .iter()
                .all(|w| !w.message.contains("are primary"))
        );

        second.primary = true;
        let p = preview(&second, &first).unwrap();
        assert_eq!(p.secondary_because, None);
        assert!(
            p.warnings
                .iter()
                .any(|w| w.message.contains("2 watches are primary"))
        );
    }

    #[test]
    fn bad_answers_come_back_as_step_issues_not_a_write() {
        let mut a = answers();
        a.watch_id = String::new();
        let f = preview(&a, "").expect_err("built from bad answers");
        assert_eq!(f.kind, FailureKind::Answers);
        assert!(
            f.issues.iter().any(|i| i.field == "watch_id"),
            "{:?}",
            f.issues
        );
    }

    #[test]
    fn a_command_source_in_the_answers_is_parked_at_the_write_gate() {
        // The connection's confirmation does not carry over to the FILE: a
        // command source written there runs on every reload, so the save asks
        // again, through the same gate as every other write.
        let mut a = answers();
        a.token = TokenSource::Command(vec!["pass".into(), "gl".into()]);
        let p = preview(&a, "").unwrap();
        let c = Confirmations::default();
        let refused = crate::commands::admit(Path::new("x.toml"), "", &p.toml, None, &c, None)
            .expect_err("written unconfirmed");
        assert!(refused.confirm.is_some());
    }

    /// Records the URL, the path and the header NAMES of every request. ⛔ No
    /// value is ever kept: the token is the one thing a test fixture must not be
    /// able to print, and a name is what a 401 investigation actually needs.
    #[derive(Debug, Default)]
    struct SpyTransport {
        seen: Mutex<Vec<(String, String, Vec<String>)>>,
    }

    // Written out in the form `#[async_trait]` expands to, because this crate
    // does not depend on `async-trait` and adding it for one test double would
    // change Cargo.lock.
    impl bridgewatch_core::client::Transport for SpyTransport {
        fn execute<'life0, 'async_trait>(
            &'life0 self,
            request: bridgewatch_core::client::HttpRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            bridgewatch_core::client::HttpResponse,
                            bridgewatch_core::client::ClientError,
                        >,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            self.seen.lock().unwrap().push((
                request.url.clone(),
                request.path.clone(),
                request.headers.iter().map(|(n, _)| n.clone()).collect(),
            ));
            Box::pin(async move {
                Ok(bridgewatch_core::client::HttpResponse {
                    status: 200,
                    body: r#"{"id":1,"login":"octo","type":"User"}"#.to_string(),
                    next_page: None,
                    ratelimit_remaining: None,
                    ratelimit_reset: None,
                    retry_after: None,
                    etag: None,
                    link: None,
                    oauth_scopes: None,
                    token_expiration: None,
                    location: None,
                    truncated: false,
                })
            })
        }
    }

    /// ⛔ The composition `connect` performs, minus the `AppHandle` it cannot
    /// have here: a `Connection` becomes an `Account`, and the account becomes
    /// a client through the core's ONE factory. It built a `GitLabClient`
    /// outright, so this same connection would have sent `/api/v4/user` with a
    /// `PRIVATE-TOKEN` header to api.github.com, and the 401 would have read as
    /// a bad token rather than as the wrong client.
    #[tokio::test]
    async fn a_github_connection_builds_a_github_client() {
        let conn = Connection {
            provider: Provider::Github,
            base_url: "https://api.github.com".into(),
            token: TokenSource::Own(true),
            secret: None,
            confirm: None,
            account: None,
        };
        let account = account_for(&conn);
        assert_eq!(account.provider, Provider::Github);
        assert_eq!(
            account.api_path, "",
            "GitHub's paths start /repos, unprefixed"
        );
        assert_eq!(
            account.header,
            bridgewatch_core::config::AuthHeader::AuthorizationBearer,
            "GitHub reads a credential from Authorization and nowhere else"
        );

        let spy = Arc::new(SpyTransport::default());
        let client = bridgewatch_core::client::client_for(
            &account,
            &Secret::new("not-a-real-token"),
            spy.clone(),
            bridgewatch_core::client::RequestRing::new(4),
        )
        .unwrap();
        let identity = bridgewatch_core::wizard::test_connection(client.as_ref(), conn.provider)
            .await
            .unwrap();
        assert_eq!(identity.username, "octo");

        let seen = spy.seen.lock().unwrap().clone();
        assert!(!seen.is_empty(), "nothing was sent");
        for (url, path, headers) in &seen {
            assert!(
                url.starts_with("https://api.github.com/"),
                "the request left for another host: {url}"
            );
            assert!(!url.contains("/api/v4"), "a GitLab API path: {url}");
            assert!(!path.contains("/api/v4"), "a GitLab API path: {path}");
            assert!(headers.iter().any(|h| h == "Authorization"), "{headers:?}");
            assert!(
                !headers.iter().any(|h| h == "PRIVATE-TOKEN"),
                "GitLab's header reached GitHub: {headers:?}"
            );
        }
        assert_eq!(seen[0].1, "/user");

        // GitHub Enterprise Server: the API is a path on the web host, and the
        // wizard's own requests must use it, as the written file will.
        let ghes = account_for(&Connection {
            base_url: "https://ghe.acme.com".into(),
            ..conn.clone()
        });
        assert_eq!(ghes.base_url, "https://ghe.acme.com");
        assert_eq!(ghes.api_path, "/api/v3");

        // ...and a gitlab connection is unchanged.
        let gl = conn_gitlab();
        let account = account_for(&gl);
        assert_eq!(account.provider, Provider::Gitlab);
        assert_eq!(account.api_path, "/api/v4");
        assert_eq!(
            account.header,
            bridgewatch_core::config::AuthHeader::PrivateToken
        );
    }

    /// Answers GitLab's `/user`, its token description and one page of
    /// projects that claims a second, and records every path.
    #[derive(Debug, Default)]
    struct OnePage {
        paths: Mutex<Vec<String>>,
    }

    impl bridgewatch_core::client::Transport for OnePage {
        fn execute<'life0, 'async_trait>(
            &'life0 self,
            request: bridgewatch_core::client::HttpRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            bridgewatch_core::client::HttpResponse,
                            bridgewatch_core::client::ClientError,
                        >,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            self.paths.lock().unwrap().push(request.path.clone());
            let (body, next_page) = if request.path.starts_with("/projects?") {
                let rows: Vec<_> = (1..=12u64)
                    .map(|id| {
                        serde_json::json!({
                            "id": id,
                            "path_with_namespace": format!("g/p{id}"),
                            "default_branch": "main",
                            "last_activity_at": format!("2026-10-{id:02}T00:00:00Z"),
                        })
                    })
                    .collect();
                (
                    serde_json::Value::Array(rows).to_string(),
                    Some("2".to_string()),
                )
            } else if request.path.starts_with("/personal_access_tokens/self") {
                (
                    r#"{"id":1,"name":"t","scopes":["read_api"],"active":true}"#.to_string(),
                    None,
                )
            } else {
                (
                    r#"{"id":1,"username":"sean","name":"Sean","bot":false}"#.to_string(),
                    None,
                )
            };
            Box::pin(async move {
                Ok(bridgewatch_core::client::HttpResponse {
                    status: 200,
                    body,
                    next_page,
                    ratelimit_remaining: None,
                    ratelimit_reset: None,
                    retry_after: None,
                    etag: None,
                    link: None,
                    oauth_scopes: None,
                    token_expiration: None,
                    location: None,
                    truncated: false,
                })
            })
        }
    }

    /// The command's composition: who the token is, then ONE list request,
    /// whatever the account holds, and the list names the connection's own
    /// server as the account that made it.
    #[tokio::test]
    async fn the_one_click_list_costs_one_list_request_per_account() {
        let conn = Connection {
            base_url: "https://GitLab.com/".into(),
            ..conn_gitlab()
        };
        let spy = Arc::new(OnePage::default());
        let client = bridgewatch_core::client::client_for(
            &account_for(&conn),
            &Secret::new("not-a-real-token"),
            spy.clone(),
            bridgewatch_core::client::RequestRing::new(4),
        )
        .unwrap();
        let RecentListing::Projects {
            projects,
            listed_by,
        } = recent_for(client.as_ref(), &conn).await.unwrap()
        else {
            panic!("no list");
        };
        assert_eq!(projects.len(), wizard::RECENT_LIMIT);
        assert_eq!(projects[0].project.id, 12, "newest first");
        assert_eq!(
            projects.iter().filter(|p| p.ticked).count(),
            wizard::PRE_TICKED
        );
        assert_eq!(listed_by.origin, "https://gitlab.com");
        let paths = spy.paths.lock().unwrap().clone();
        assert_eq!(
            paths.iter().filter(|p| p.starts_with("/projects?")).count(),
            1,
            "{paths:?}"
        );
    }

    fn quick_answers(n: u64) -> WizardAnswers {
        let listed_by =
            wizard::ListedBy::for_instance(Provider::Gitlab, "https://gitlab.com").unwrap();
        WizardAnswers {
            project: None,
            watch_id: String::new(),
            deploy_markers: Vec::new(),
            watches: (1..=n)
                .map(|id| wizard::QuickWatch {
                    project: ProjectRef::Id(id),
                    path: format!("g/p{id}"),
                    ref_name: "main".into(),
                    deploy_markers: vec!["deploy".into()],
                    listed_by: listed_by.clone(),
                })
                .collect(),
            ..answers()
        }
    }

    /// The save's text for N watches is one config the write gate admits with
    /// no question, holding all N; a second run over it adds none, and the
    /// step-by-step preview's wire shape gains no key.
    #[test]
    fn a_one_click_preview_is_one_admissible_text_and_a_rerun_adds_nothing() {
        let p = preview(&quick_answers(3), "").unwrap();
        assert_eq!(p.added, ["p1-main", "p2-main", "p3-main"]);
        let c = Confirmations::default();
        assert!(crate::commands::admit(Path::new("x.toml"), "", &p.toml, None, &c, None).is_ok());
        let wire = serde_json::to_value(&p).unwrap();
        assert_eq!(
            wire["added"],
            serde_json::json!(["p1-main", "p2-main", "p3-main"])
        );

        let again = preview(&quick_answers(3), &p.toml).unwrap();
        assert_eq!(again.toml, p.toml);
        assert!(again.added.is_empty());
        assert_eq!(again.already_watched, ["p1-main", "p2-main", "p3-main"]);

        let single = serde_json::to_value(preview(&answers(), "").unwrap()).unwrap();
        assert!(single.get("added").is_none() && single.get("already_watched").is_none());
    }

    /// ⛔ A list made for another server comes back as an account-step issue,
    /// which `wizard_save` answers without writing.
    #[test]
    fn a_one_click_list_from_another_server_is_an_issue_not_a_write() {
        let mut a = quick_answers(2);
        a.base_url = "https://gitlab.example.com".into();
        let f = preview(&a, "").expect_err("bound to the wrong server");
        assert_eq!(f.kind, FailureKind::Answers);
        assert_eq!(f.issues.len(), 2);
        assert!(
            f.issues
                .iter()
                .all(|i| i.step == WizardStep::Account && i.field == "watches")
        );
    }

    fn conn_gitlab() -> Connection {
        conn("https://gitlab.com", TokenSource::Own(true))
    }

    #[test]
    fn the_wire_shapes_are_the_ones_api_ts_reads() {
        let ready: Confirmable<u32> = Confirmable::Ready(7);
        assert_eq!(serde_json::to_value(&ready).unwrap(), serde_json::json!(7));
        let ask: Confirmable<u32> = Confirmable::NeedsConfirm {
            confirm: ConfirmRequest {
                id: "i".into(),
                changes: vec!["c".into()],
            },
        };
        assert_eq!(
            serde_json::to_value(&ask).unwrap(),
            serde_json::json!({"confirm": {"id": "i", "changes": ["c"]}})
        );
        let saved = WizardSaveResult {
            validation: Validation {
                ok: true,
                ..Validation::default()
            },
            issues: Vec::new(),
            path: Some("/c.toml".into()),
        };
        assert_eq!(
            serde_json::to_value(&saved).unwrap(),
            serde_json::json!({"ok": true, "diagnostics": [], "path": "/c.toml"})
        );
        let c: Connection = serde_json::from_value(serde_json::json!({
            "base_url": "https://gitlab.com", "token": {"own": true}
        }))
        .unwrap();
        assert!(c.secret.is_none() && c.confirm.is_none() && c.account.is_none());
        assert_eq!(c.provider, Provider::Gitlab, "absent is gitlab");
        let c: Connection = serde_json::from_value(serde_json::json!({
            "provider": "github", "base_url": "https://api.github.com", "token": {"own": true}
        }))
        .unwrap();
        assert_eq!(c.provider, Provider::Github);
    }

    /// A stand-in for the OS credential store. It answers presence only, which
    /// is all `KeyringProbe` can express, and records what it was asked.
    #[derive(Default)]
    struct FakeProbe {
        present: Vec<(String, String)>,
        asked: Mutex<Vec<(String, String)>>,
    }

    impl wizard::KeyringProbe for FakeProbe {
        fn exists(&self, service: &str, user: &str) -> Result<bool, String> {
            self.asked
                .lock()
                .unwrap()
                .push((service.to_string(), user.to_string()));
            Ok(self.present.iter().any(|(s, u)| s == service && u == user))
        }
    }

    /// What `wizard_detect_cli_token` hands the webview, per provider: the
    /// source to write, never a value. The gh preset is the EMPTY-user item,
    /// gh's active-account slot, looked up at the WEB host.
    #[test]
    fn detection_reaches_the_webview_as_a_source_and_never_a_value() {
        let probe = FakeProbe {
            present: vec![
                ("glab:gitlab.com:token".into(), String::new()),
                ("gh:github.com".into(), String::new()),
            ],
            ..FakeProbe::default()
        };
        let gitlab = wizard::detect_cli_token(&probe, Provider::Gitlab, "https://gitlab.com");
        assert_eq!(
            serde_json::to_value(&gitlab).unwrap(),
            serde_json::json!({
                "status": "found",
                "source": {"keyring": {"service": "glab:gitlab.com:token", "user": ""}}
            })
        );
        let github = wizard::detect_cli_token(&probe, Provider::Github, "https://api.github.com");
        assert_eq!(
            serde_json::to_value(&github).unwrap(),
            serde_json::json!({
                "status": "found",
                "source": {"keyring": {"service": "gh:github.com", "user": ""}}
            })
        );
        assert_eq!(
            probe.asked.lock().unwrap().as_slice(),
            [
                ("glab:gitlab.com:token".to_string(), String::new()),
                ("gh:github.com".to_string(), String::new()),
            ]
        );
        let missing = wizard::detect_cli_token(&probe, Provider::Github, "https://ghe.acme.com");
        assert_eq!(
            serde_json::to_value(&missing).unwrap(),
            serde_json::json!({"status": "not_found", "service": "gh:ghe.acme.com"})
        );
    }

    /// A server on 127.0.0.1 that answers every request 401, for `n`
    /// connections: what an instance says to a token it does not accept.
    pub(crate) fn refusing_server(n: usize) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().take(n) {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\n\
                      content-length: 2\r\nconnection: close\r\n\r\n{}",
                );
            }
        });
        base
    }

    fn json<T: Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    /// Every step that talks to an instance, through Tauri's mock runtime:
    /// a bad address is an answer issue before anything is sent, a stored
    /// credential for a host nothing used yet is parked for confirmation, and
    /// a pasted token the instance refuses comes back as the core's failure.
    #[test]
    fn the_instance_steps_gate_then_ask_and_report_a_refusal() {
        let app = tauri::test::mock_app();
        app.manage(Arc::new(AppState::new(crate::config::Resolved {
            path: std::path::PathBuf::from("/nonexistent/config.toml"),
            seeded: false,
            first_run: true,
            loaded: None,
            validation: Validation::default(),
            text: None,
        })));
        app.manage(WizardSession::default());
        let handle = || app.handle().clone();
        fn run<F: std::future::Future>(f: F) -> F::Output {
            tauri::async_runtime::block_on(f)
        }
        let project = || ProjectRef::Id(1);

        let mut bad = conn("ftp://gitlab.com", TokenSource::Own(false));
        bad.secret = Some("pasted".into());
        let err = run(wizard_test_connection(bad, handle())).expect_err("refused");
        assert!(matches!(err.kind, FailureKind::Answers), "{}", err.message);

        let parked = || {
            conn(
                "https://gitlab.com",
                TokenSource::Keyring {
                    service: "glab:gitlab.com".into(),
                    user: String::new(),
                },
            )
        };
        let needs = |r: Result<serde_json::Value, WizardFailure>| {
            let v = r.expect("no failure");
            assert!(v.get("confirm").is_some(), "{v}");
        };
        needs(run(wizard_test_connection(parked(), handle())).map(|c| json(&c)));
        needs(run(wizard_list_projects(parked(), None, handle())).map(|c| json(&c)));
        needs(run(wizard_recent_projects(parked(), handle())).map(|c| json(&c)));
        needs(run(wizard_resolve_project(parked(), "g/p".into(), handle())).map(|c| json(&c)));
        needs(
            run(wizard_suggest_deploy_markers(
                parked(),
                project(),
                "main".into(),
                None,
                handle(),
            ))
            .map(|c| json(&c)),
        );
        needs(
            run(wizard_suggest_expected_workflows(
                parked(),
                project(),
                "main".into(),
                vec!["push".into()],
                handle(),
            ))
            .map(|c| json(&c)),
        );

        let base = refusing_server(16);
        let pasted = || {
            let mut c = conn(&base, TokenSource::Own(false));
            c.secret = Some("not-a-real-token".into());
            c
        };
        let refused = |r: Result<serde_json::Value, WizardFailure>| {
            let e = r.expect_err("the instance refused the token");
            assert!(matches!(e.kind, FailureKind::Unauthorized), "{}", e.message);
        };
        refused(run(wizard_test_connection(pasted(), handle())).map(|c| json(&c)));
        refused(
            run(wizard_list_projects(pasted(), Some(" x ".into()), handle())).map(|c| json(&c)),
        );
        refused(run(wizard_recent_projects(pasted(), handle())).map(|c| json(&c)));
        refused(run(wizard_resolve_project(pasted(), "1".into(), handle())).map(|c| json(&c)));
        refused(
            run(wizard_suggest_deploy_markers(
                pasted(),
                project(),
                "main".into(),
                None,
                handle(),
            ))
            .map(|c| json(&c)),
        );
        let github = || {
            let mut c = pasted();
            c.provider = Provider::Github;
            c
        };
        refused(
            run(wizard_suggest_expected_workflows(
                github(),
                ProjectRef::Path("o/r".into()),
                "main".into(),
                vec!["push".into()],
                handle(),
            ))
            .map(|c| json(&c)),
        );
        // A GitLab project runs no workflow files, so there is nothing to ask.
        let none = run(wizard_suggest_expected_workflows(
            pasted(),
            project(),
            "main".into(),
            Vec::new(),
            handle(),
        ))
        .map(|c| json(&c))
        .expect("nothing asked, nothing refused");
        assert_eq!(none["commits"], 0, "{none}");
    }
}
