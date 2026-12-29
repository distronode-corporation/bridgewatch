// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Loading, validating and editing `config.toml`.
//!
//! The file is the source of truth. The GUI exposes the same keys and writes
//! them back through [`edit`], which goes via `toml_edit` so comments, key order
//! and `[[watches]]` order survive a round trip.

pub mod edit;
pub mod schema;

use std::ops::Range;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobMatcher};
use regex::Regex;

pub use schema::*;

/// Environment variable checked before the platform config directory.
pub const CONFIG_ENV: &str = "BRIDGEWATCH_CONFIG";

/// Anything that can go wrong loading a configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The file is not valid TOML, or does not match the schema.
    #[error("{path}: {message}")]
    Parse {
        /// The path that failed.
        path: PathBuf,
        /// Human-readable description, including the offending line when TOML
        /// gave us one.
        message: String,
        /// Byte range of the problem in the source, when known.
        span: Option<Range<usize>>,
        /// The text that was parsed, which `span` indexes. Carried so a caller
        /// turns the span into a line without reading the file a second time,
        /// which could by then hold something else.
        raw: String,
    },
    /// No config path could be determined and none was supplied.
    #[error("no configuration file found: pass --config, set {CONFIG_ENV}, or create {0}")]
    NotFound(PathBuf),
    /// The file parsed but does not describe a workable setup.
    #[error("{} problem(s) in {path}", diagnostics.iter().filter(|d| d.severity == Severity::Error).count())]
    Invalid {
        /// The path that failed.
        path: PathBuf,
        /// Every problem found, not just the first.
        diagnostics: Vec<Diagnostic>,
        /// The text that was checked, which the diagnostics' spans index. See
        /// `Parse::raw`.
        raw: String,
    },
    /// A pattern in the file is not a valid regex or glob.
    #[error("{0}")]
    Pattern(String),
}

/// How badly a [`Diagnostic`] should be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The configuration cannot be used as written.
    Error,
    /// Usable, but worth knowing about.
    Warning,
}

/// One problem found in a configuration file.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// Dotted path to the offending key, e.g. `watches.1.account`.
    pub path: String,
    /// What is wrong, and where practical what to do about it.
    pub message: String,
    /// Byte range in the source file, when it could be located.
    pub span: Option<Range<usize>>,
}

impl Diagnostic {
    fn error(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            path: path.into(),
            message: message.into(),
            span: None,
        }
    }

    fn warning(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            path: path.into(),
            message: message.into(),
            span: None,
        }
    }

    /// The 1-based line and column of this diagnostic in `raw`.
    pub fn line_col(&self, raw: &str) -> Option<(usize, usize)> {
        Some(line_col(raw, self.span.as_ref()?.start))
    }
}

/// The 1-based line and column of a byte offset in `raw`.
///
/// Public because a [`ConfigError::Parse`] carries a raw span and no
/// `Diagnostic` to hang it on: a TOML syntax error is the one problem a user
/// most needs a line number for, and `bridgewatch config validate` printed the
/// message without one.
pub fn line_col(raw: &str, offset: usize) -> (usize, usize) {
    let start = offset.min(raw.len());
    // Never split a character: a span that lands mid-UTF-8 would panic on the
    // slice, and a config file with an accented comment is ordinary.
    let start = (0..=start)
        .rev()
        .find(|i| raw.is_char_boundary(*i))
        .unwrap_or(0);
    let before = &raw[..start];
    let line = before.matches('\n').count() + 1;
    let col = before
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count())
        .unwrap_or(0)
        + 1;
    (line, col)
}

/// A configuration file that has been read, parsed and checked.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The typed configuration.
    pub config: Config,
    /// Where it came from.
    pub path: PathBuf,
    /// The exact bytes on disk, kept so [`edit`] can round-trip them and so
    /// diagnostics can be reported with line numbers.
    pub raw: String,
    /// Warnings. Errors are returned as [`ConfigError::Invalid`] instead.
    pub warnings: Vec<Diagnostic>,
}

/// The default config path: `<config dir>/bridgewatch/config.toml`.
pub fn default_path() -> PathBuf {
    // No config dir at all: relative to the working directory.
    dirs::config_dir()
        .unwrap_or_default()
        .join("bridgewatch")
        .join("config.toml")
}

/// Resolve which file to read: `--config`, then `$BRIDGEWATCH_CONFIG`, then the
/// platform config directory.
///
/// The returned path is not guaranteed to exist; [`load`] reports that.
pub fn resolve_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return expand_tilde(p);
    }
    if let Ok(v) = std::env::var(CONFIG_ENV)
        && !v.is_empty()
    {
        return expand_tilde(Path::new(&v));
    }
    default_path()
}

/// Expand a leading `~` against the home directory.
pub fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    p.to_path_buf()
}

/// Read and validate a configuration file.
pub fn load(path: &Path) -> Result<Loaded, ConfigError> {
    if !path.exists() {
        return Err(ConfigError::NotFound(path.to_path_buf()));
    }
    let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_str(&raw, path)
}

/// Write a file by writing a sibling and renaming it over the target, creating
/// the directory first if needed.
///
/// The one atomic write: the shell's `config.toml`, the notification ledger
/// and the ETA history all go through it. A crash or a full disk mid-write used
/// to leave a truncated file, which for `config.toml` takes the monitoring down
/// and for a ledger reads as EMPTY (everything on screen announced again). A
/// rename is atomic on every file system this app runs on, and the shell's file
/// watcher already copes with it (it watches the directory for exactly that
/// reason).
///
/// ⚠ A symlinked file (a dotfiles repository, typically) is resolved first and
/// the REAL file is replaced; renaming over the link itself would swap it for a
/// regular file and quietly detach the user's repository. The existing file's
/// permissions are carried over, so a `0600` file stays `0600`. A new file and
/// its temporary sibling are `0600` from creation, before either holds content.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic_with(path, text, |temp, text| std::fs::write(temp, text))
}

/// [`write_atomic`], with the step that writes the sibling handed in.
///
/// Exists so tests can inspect the already-reserved private sibling or fail the
/// write part way (some bytes written, then an error, as a full disk does) and
/// prove the target is untouched and no sibling is left behind. Everything
/// else is [`write_atomic`]'s own path.
pub fn write_atomic_with(
    path: &Path,
    text: &str,
    write: impl FnOnce(&Path, &str) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "bridgewatch".into());
    let temp = reserve_private_sibling(dir, &name)?;

    let result = (|| {
        write(&temp, text)?;
        if let Ok(meta) = std::fs::metadata(&target)
            && meta.is_file()
        {
            std::fs::set_permissions(&temp, meta.permissions())?;
        }
        std::fs::rename(&temp, &target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn reserve_private_sibling(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    const ATTEMPTS: usize = 16;
    for _ in 0..ATTEMPTS {
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|error| std::io::Error::other(format!("random temporary name: {error}")))?;
        let temp = dir.join(format!(".{name}.{}.tmp", hex::encode(nonce)));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => {
                if let Err(error) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
                    drop(file);
                    let _ = std::fs::remove_file(&temp);
                    return Err(error);
                }
                return Ok(temp);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not reserve a unique temporary file",
    ))
}

#[cfg(not(unix))]
fn reserve_private_sibling(_dir: &Path, _name: &str) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "private atomic writes require Unix file permissions",
    ))
}

/// Validate a configuration that is already in memory. Used by the tests, by
/// `config validate` on stdin, and by the GUI's live preview of an edit.
pub fn parse_str(raw: &str, path: &Path) -> Result<Loaded, ConfigError> {
    let (mut config, mut diagnostics) = parse_lenient(raw, path)?;

    // ⚠ `toml` hands a table's entries to serde in sorted order, not document
    // order. `[watches.jobs]` is first-match-wins, so accepting that would
    // silently apply the wrong override: in the shipped example it would put
    // `kics-iac-sast` ahead of `re:^verify:web_coverage_full`. The order is
    // recovered from the document, which is the only place it survives.
    restore_job_override_order(&mut config, raw);

    diagnostics.extend(validate(&config));
    attach_spans(&mut diagnostics, raw);

    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            diagnostics,
            raw: raw.to_string(),
        });
    }

    Ok(Loaded {
        config,
        path: path.to_path_buf(),
        raw: raw.to_string(),
        warnings: diagnostics,
    })
}

/// How many unknown keys one file may carry before we stop being helpful and
/// hand back the parse error. A file with more than this is not a config that
/// drifted, it is a file that is not a bridgewatch config.
const MAX_UNKNOWN_KEYS: usize = 32;

/// Parse, treating an unknown key as a warning rather than as a fatal error.
///
/// ⛔ Every struct in [`schema`] carries `deny_unknown_fields`, so a single
/// unrecognised key used to fail the whole load: a config written by a newer
/// bridgewatch — or edited by hand with a key that moved — took the app down
/// to "invalid configuration" rather than ignoring the one line it could not
/// use. Unknown keys are now stripped one at a time and reported, which keeps
/// serde as the authority on what "unknown" means (a hand-written list would go
/// stale the first time a key was added) and keeps the exact "expected one of"
/// message it produces.
///
/// ⚠ The returned diagnostics carry a dotted PATH and no span: the offending
/// key is stripped from a working copy whose byte offsets no longer match the
/// file, so [`attach_spans`] resolves them against the original text instead.
/// Everything else — a syntax error, an unknown enum variant, a value of the
/// wrong type — is still fatal, because bridgewatch cannot guess what was meant.
pub fn parse_lenient(raw: &str, path: &Path) -> Result<(Config, Vec<Diagnostic>), ConfigError> {
    let mut text = raw.to_string();
    let mut diagnostics = Vec::new();

    for _ in 0..=MAX_UNKNOWN_KEYS {
        let error = match toml::from_str::<Config>(&text) {
            Ok(config) => return Ok((config, diagnostics)),
            Err(e) => e,
        };
        let fatal = || ConfigError::Parse {
            path: path.to_path_buf(),
            message: error.message().to_string(),
            // The span is only meaningful against the text that produced it, so
            // report it only while nothing has been stripped.
            span: diagnostics.is_empty().then(|| error.span()).flatten(),
            raw: raw.to_string(),
        };
        if !error.message().starts_with("unknown field") {
            return Err(fatal());
        }
        // toml puts a span on every error; one without is as fatal as a key
        // that cannot be found at its span.
        let Some((stripped, key_path)) = error
            .span()
            .and_then(|span| strip_key_at(&text, span.start))
        else {
            return Err(fatal());
        };
        diagnostics.push(Diagnostic::warning(
            key_path,
            format!(
                "{} — ignored. An unrecognised key is a warning rather than an error so a \
                 file written for a newer bridgewatch still loads here; check the spelling \
                 if you meant one of the keys above",
                error.message()
            ),
        ));
        text = stripped;
    }
    Err(ConfigError::Parse {
        path: path.to_path_buf(),
        message: format!(
            "more than {MAX_UNKNOWN_KEYS} unrecognised keys; this does not look like a bridgewatch config"
        ),
        span: None,
        raw: raw.to_string(),
    })
}

/// Remove the key whose name covers `offset`, returning the new text and the
/// dotted path of what was removed.
fn strip_key_at(text: &str, offset: usize) -> Option<(String, String)> {
    let doc = text.parse::<toml_edit::Document<String>>().ok()?;
    let mut prefix = Vec::new();
    let segments = key_path_at(doc.as_table(), offset, &mut prefix)?;

    // Re-quoted per segment, because a key may itself contain a dot and the
    // editor's path grammar is the one place that is already settled.
    let quoted: Vec<String> = segments
        .iter()
        .map(|s| edit::quote_path_segment(s))
        .collect();
    let mut editor = edit::ConfigEditor::new(text).ok()?;
    editor.unset(&quoted.join(".")).ok()?;
    Some((editor.to_toml(), segments.join(".")))
}

/// The dotted path of the key whose NAME covers `offset`.
///
/// Every container is walked rather than only the one whose span covers the
/// offset: an implicit table (`[accounts.gl]` with no `[accounts]` header) has
/// no span of its own, so descending by span alone stops at exactly the shape
/// this has to see through.
fn key_path_at(
    table: &toml_edit::Table,
    offset: usize,
    prefix: &mut Vec<String>,
) -> Option<Vec<String>> {
    for (name, item) in table.iter() {
        if covers(table.key(name).and_then(|k| k.span()), offset) {
            let mut found = prefix.clone();
            found.push(name.to_string());
            return Some(found);
        }
        prefix.push(name.to_string());
        let found = key_path_in_item(item, offset, prefix);
        prefix.pop();
        if found.is_some() {
            return found;
        }
    }
    None
}

fn key_path_in_item(
    item: &toml_edit::Item,
    offset: usize,
    prefix: &mut Vec<String>,
) -> Option<Vec<String>> {
    match item {
        toml_edit::Item::Table(t) => key_path_at(t, offset, prefix),
        toml_edit::Item::ArrayOfTables(a) => {
            for (index, t) in a.iter().enumerate() {
                prefix.push(index.to_string());
                let found = key_path_at(t, offset, prefix);
                prefix.pop();
                if found.is_some() {
                    return found;
                }
            }
            None
        }
        toml_edit::Item::Value(toml_edit::Value::InlineTable(t)) => {
            key_path_in_inline(t, offset, prefix)
        }
        _ => None,
    }
}

fn key_path_in_inline(
    table: &toml_edit::InlineTable,
    offset: usize,
    prefix: &mut Vec<String>,
) -> Option<Vec<String>> {
    for (name, value) in table.iter() {
        if covers(table.key(name).and_then(|k| k.span()), offset) {
            let mut found = prefix.clone();
            found.push(name.to_string());
            return Some(found);
        }
        if let toml_edit::Value::InlineTable(inner) = value {
            prefix.push(name.to_string());
            let found = key_path_in_inline(inner, offset, prefix);
            prefix.pop();
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn covers(span: Option<Range<usize>>, offset: usize) -> bool {
    span.is_some_and(|s| s.contains(&offset))
}

/// Re-order each watch's `[watches.jobs]` entries to match the file.
///
/// See the call site: serde receives them sorted, and the rule is first match
/// wins, so the file's order is the user's intent and has to be recovered.
fn restore_job_override_order(config: &mut Config, raw: &str) {
    // `raw` is the text the config was just parsed from, so it is valid TOML
    // and its `[[watches]]` are exactly `config.watches`, one for one.
    let doc = raw
        .parse::<toml_edit::Document<String>>()
        .expect("the text the config was parsed from is TOML");
    let Some(watches) = doc.get("watches").and_then(|w| w.as_array_of_tables()) else {
        return;
    };
    for (watch, table) in config.watches.iter_mut().zip(watches.iter()) {
        let order: Vec<String> = match table.get("jobs") {
            Some(toml_edit::Item::Table(t)) => t.iter().map(|(k, _)| k.to_string()).collect(),
            Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(t))) => {
                t.iter().map(|(k, _)| k.to_string()).collect()
            }
            _ => continue,
        };
        watch
            .jobs
            .0
            .sort_by_key(|(key, _)| order.iter().position(|k| k == key).unwrap_or(usize::MAX));
    }
}

/// Check a parsed configuration and return **every** problem, not just the
/// first, so one pass of fixes clears the file.
pub fn validate(config: &Config) -> Vec<Diagnostic> {
    let mut out = Vec::new();

    if config.accounts.is_empty() {
        out.push(Diagnostic::error(
            "accounts",
            "no accounts defined; add an [accounts.<name>] table",
        ));
    }
    if config.watches.is_empty() {
        out.push(Diagnostic::warning(
            "watches",
            "no watches defined; bridgewatch will show an empty popover",
        ));
    }

    for (name, account) in &config.accounts {
        let base = format!("accounts.{name}");
        // ⛔ An ERROR rather than a warning, and it is about the header
        // SPELLING rather than about the token: GitHub reads a credential only
        // from `Authorization`, so a `PRIVATE-TOKEN` account sends a request
        // with no credential GitHub can see and is answered 401. That is a
        // perfectly formed request with the wrong header name, which is the
        // failure that reads most like a bad or unscoped token, so it is
        // refused here where the file can name the key.
        if account.provider == Provider::Github && account.header == AuthHeader::PrivateToken {
            out.push(Diagnostic::error(
                format!("{base}.header"),
                "PRIVATE-TOKEN is GitLab's header and GitHub ignores it, which presents as \
                 a 401 that looks like a bad token; write header = \"Authorization: Bearer\"",
            ));
        }
        if account.base_url.trim().is_empty() {
            out.push(Diagnostic::error(
                format!("{base}.base_url"),
                "base_url is empty",
            ));
        } else if !account.base_url.starts_with("http://")
            && !account.base_url.starts_with("https://")
        {
            out.push(Diagnostic::error(
                format!("{base}.base_url"),
                format!(
                    "base_url must start with http:// or https:// (found {:?})",
                    account.base_url
                ),
            ));
        }
        // ⛔ H1's other half. The credential is a request HEADER, so a plain
        // HTTP base URL puts the token on the wire in clear for every proxy on
        // the path to read, and the file accepted it with nothing said.
        // Loopback is exempt deliberately: a token sent to 127.0.0.1 never
        // leaves the machine, and a local instance is a normal way to develop.
        if account.base_url.starts_with("http://") && !is_loopback_url(&account.base_url) {
            out.push(Diagnostic::warning(
                format!("{base}.base_url"),
                "base_url is plain http://, so the token travels unencrypted in a request \
                 header and any proxy on the path can read it; use https:// unless this \
                 instance is on loopback",
            ));
        }
        if account.base_url.ends_with('/') {
            out.push(Diagnostic::warning(
                format!("{base}.base_url"),
                "base_url ends with a slash; it is joined to api_path verbatim",
            ));
        }
        // ⚠️ An EMPTY api_path is right for github.com, whose paths are
        // `/repos/...` on an `api.` host with no prefix at all; only GitHub
        // Enterprise Server inserts one (`/api/v3`). Empty is still wrong for
        // GitLab, where the prefix is what selects the API.
        let api_path_ok = account.api_path.starts_with('/')
            || (account.provider == Provider::Github && account.api_path.is_empty());
        if !api_path_ok {
            out.push(Diagnostic::error(
                format!("{base}.api_path"),
                "api_path must start with a slash",
            ));
        }
        if account.timeout_secs == 0 {
            out.push(Diagnostic::error(
                format!("{base}.timeout_secs"),
                "timeout_secs must be > 0",
            ));
        }
        match &account.token {
            TokenSource::Command(argv) => {
                if argv.is_empty() {
                    out.push(Diagnostic::error(
                        format!("{base}.token"),
                        "command token source is an empty list",
                    ));
                } else {
                    out.push(Diagnostic::warning(
                        format!("{base}.token"),
                        format!(
                            "runs a program to get the token: {:?}. bridgewatch will execute this on every token refresh",
                            argv.join(" ")
                        ),
                    ));
                }
            }
            TokenSource::Env(var) if var.trim().is_empty() => {
                out.push(Diagnostic::error(
                    format!("{base}.token"),
                    "env token source names an empty variable",
                ));
            }
            TokenSource::Keyring { service, .. } if service.trim().is_empty() => {
                out.push(Diagnostic::error(
                    format!("{base}.token"),
                    "keyring token source has an empty service",
                ));
            }
            TokenSource::Own(false) => {
                out.push(Diagnostic::error(
                    format!("{base}.token"),
                    "token = { own = false } selects no source; use own = true or another form",
                ));
            }
            // ⛔ An ERROR, not a warning, when there is no client id: signing
            // in is the only thing this source does, and without an
            // application to sign in through it can never produce a token. A
            // self-managed server never borrows the built-in id (see
            // `oauth::client_id_for`).
            TokenSource::Oauth(source) => {
                if let Err(e) = crate::oauth::client_id_for(
                    account,
                    source,
                    &crate::oauth::BuiltinClients::shipped(),
                ) {
                    out.push(Diagnostic::error(format!("{base}.token"), e.to_string()));
                }
            }
            _ => {}
        }
    }

    // ⚠ Everything from here to the watches loop is a value the file accepts
    // because its TYPE is right — a String, a usize, a map key — while its
    // CONTENT names something bridgewatch has never heard of. Each one used to
    // load in silence and then behave as though the key had not been written:
    // a misspelt glyph showed the question-mark icon, a misspelt source matched
    // no pipeline at all. They are warnings rather than errors on purpose, so a
    // file written for a newer build still runs on an older one.
    if !["auto", "template", "color"].contains(&config.icon.mode.as_str()) {
        out.push(Diagnostic::warning(
            "icon.mode",
            format!(
                "{:?} is not an icon mode bridgewatch knows (auto, template, color); \
                 the built-in default is used instead",
                config.icon.mode
            ),
        ));
    }
    let builtin_theme = config.icon.theme.trim().is_empty() || config.icon.theme == "builtin";
    for (state, glyph) in &config.icon.states {
        // A glyph name the builtin set lacks falls back to the question mark,
        // so a typo for `failed` drew "unknown" over a red pipeline. Only said
        // for the builtin theme: a theme directory may ship any name it likes,
        // and checking its files belongs to whoever draws them.
        if builtin_theme && !BUILTIN_GLYPHS.contains(&glyph.as_str()) {
            out.push(Diagnostic::warning(
                format!("icon.states.{state}"),
                format!(
                    "{glyph:?} is not a builtin glyph, so this state draws the \
                     question-mark icon instead. The builtin glyphs are {}",
                    BUILTIN_GLYPHS.join(", ")
                ),
            ));
        }
        if crate::verdict::IconState::parse(state).is_none() {
            out.push(Diagnostic::warning(
                format!("icon.states.{state}"),
                format!(
                    "{state:?} is not an icon state, so this glyph is never used. The states \
                     are unknown, failed, deployed_with_failure, deployed, running, canceled, \
                     parked_gate and succeeded_no_deploy"
                ),
            ));
        }
    }
    if !LOG_LEVELS.contains(&config.log.level.as_str()) {
        out.push(Diagnostic::warning(
            "log.level",
            format!(
                "{:?} is not a log level ({})",
                config.log.level,
                LOG_LEVELS.join(", ")
            ),
        ));
    }
    if config.ui.popover.width == 0 || config.ui.popover.max_height == 0 {
        out.push(Diagnostic::warning(
            "ui.popover",
            "a width or max_height of 0 leaves the popover with nothing to draw in",
        ));
    }

    let mut seen_ids: Vec<&str> = Vec::new();
    let mut primaries = 0usize;
    for (i, watch) in config.watches.iter().enumerate() {
        let base = format!("watches.{i}");
        // ⚠ `None` when the watch names an account that does not exist, which
        // is already an error below. The provider-specific checks are then
        // skipped rather than guessed at, saying "this key is GitHub-only"
        // about a watch whose account is a typo would be the second-best
        // diagnostic drowning the first, while the `sources` vocabulary falls
        // back to GitLab's, which is the only one it had before today.
        let provider = config.accounts.get(&watch.account).map(|a| a.provider);
        if watch.id.trim().is_empty() {
            out.push(Diagnostic::error(format!("{base}.id"), "id is empty"));
        } else if seen_ids.contains(&watch.id.as_str()) {
            out.push(Diagnostic::error(
                format!("{base}.id"),
                format!("duplicate watch id {:?}", watch.id),
            ));
        } else {
            seen_ids.push(&watch.id);
        }

        if !config.accounts.contains_key(&watch.account) {
            let known: Vec<&str> = config.accounts.keys().map(String::as_str).collect();
            out.push(Diagnostic::error(
                format!("{base}.account"),
                format!(
                    "unknown account {:?}; defined accounts are [{}]",
                    watch.account,
                    known.join(", ")
                ),
            ));
        }

        match RefMatcher::parse(&watch.ref_pattern) {
            Err(e) => out.push(Diagnostic::error(format!("{base}.ref"), e.to_string())),
            // ⚠ Lo2. `re:` is an ordinary unanchored regex, which is the useful
            // default and the surprising one: `re:main` matches `not-main` and
            // `mainline` too. Said once, here, rather than changed — anchoring
            // it would make every pattern in every existing file mean something
            // new.
            Ok(RefMatcher::Regex(_)) if !has_anchor(&watch.ref_pattern) => {
                out.push(Diagnostic::warning(
                    format!("{base}.ref"),
                    format!(
                        "{:?} is matched unanchored, so it also matches any ref that merely \
                         CONTAINS it; write it as re:^…$ to match the whole ref",
                        watch.ref_pattern
                    ),
                ));
            }
            // ⚠ Lo2's other half, handled the same way: in a ref glob `*` also
            // matches `/`. Only said when a `*` has a `/` after it, which is the
            // shape whose author evidently meant one path segment; a trailing
            // `pf/*` reaching `pf/a/b` is what nearly everyone wants.
            Ok(RefMatcher::Glob(_)) if glob_star_precedes_slash(&watch.ref_pattern) => {
                out.push(Diagnostic::warning(
                    format!("{base}.ref"),
                    format!(
                        "in {:?} each `*` also matches `/`, so it spans path segments \
                         (`*/main` matches `a/b/main`, not only `a/main`); if one segment \
                         is meant, write a regex such as re:^[^/]+/main$",
                        watch.ref_pattern
                    ),
                ));
            }
            Ok(_) => {}
        }

        // ⚠ The vocabulary is the ACCOUNT's, not bridgewatch's: `push` is the
        // only value the two providers share, and a GitLab source on a GitHub
        // watch (or the reverse) matches nothing at all. GitHub is the worse
        // case of the two and is why this is checked per provider: an
        // unrecognised `event` value is answered `200 {"total_count": 0}`, so
        // the watch shows an empty popover and the API agrees with it.
        for (j, source) in watch.sources.iter().enumerate() {
            let known = match provider.unwrap_or_default() {
                Provider::Gitlab => KNOWN_PIPELINE_SOURCES.contains(&source.as_str()),
                Provider::Github => KNOWN_GITHUB_EVENTS.contains(&source.as_str()),
            };
            if !known {
                let vocabulary = match provider.unwrap_or_default() {
                    Provider::Gitlab => "a GitLab pipeline source",
                    Provider::Github => "a GitHub workflow event",
                };
                out.push(Diagnostic::warning(
                    format!("{base}.sources.{j}"),
                    format!(
                        "{source:?} is not {vocabulary} bridgewatch knows; no pipeline \
                         will match it, and the watch will show nothing"
                    ),
                ));
            }
        }

        if provider == Some(Provider::Github) {
            // ⛔ An ERROR: there is no `/repos/<id>` endpoint, so this watch
            // can never resolve. It is nearly always a GitLab project id left
            // behind by moving a watch from one account to the other, which is
            // exactly the mistake worth catching in the file.
            if let ProjectRef::Id(id) = &watch.project {
                out.push(Diagnostic::error(
                    format!("{base}.project"),
                    format!(
                        "GitHub addresses a repository as owner/repo and has no endpoint \
                         for the numeric id {id}; write project = \"owner/repo\""
                    ),
                ));
            }
            // A warning rather than an error: it can only 404, but a file that
            // still loads shows the failure against the watch it belongs to.
            if let ProjectRef::Path(p) = &watch.project
                && p.split('/').filter(|s| !s.is_empty()).count() != 2
            {
                out.push(Diagnostic::warning(
                    format!("{base}.project"),
                    format!(
                        "{p:?} is not a GitHub owner/repo pair, so every request for this \
                         watch will be answered 404"
                    ),
                ));
            }
            if watch.dive.depth > 1 {
                out.push(Diagnostic::warning(
                    format!("{base}.dive.depth"),
                    "GitHub has no nested runs, so there are no levels to walk and this \
                     key is ignored",
                ));
            }
            // ⚠ Said only for a value somebody must have typed. `bridges`
            // defaults to `"*"` and an explicit `"*"` cannot be told from the
            // default once the file is parsed, so warning on it would put a
            // line under every GitHub watch ever written, including the ones
            // that never mentioned dive at all. Under `group = "commit"` each
            // run is a bridge and `dive` selects workflow names, so there is
            // nothing to say.
            if watch.group.is_run()
                && (!watch.dive.exclude.is_empty()
                    || (watch.dive.bridges != DiveConfig::default().bridges
                        && !watch.dive.bridges.is_empty()))
            {
                out.push(Diagnostic::warning(
                    format!("{base}.dive"),
                    "dive selects trigger jobs to walk into, and this watch has none to \
                     select: one workflow run is one row, and a run's jobs are all in one \
                     list, a called workflow's included. Set group = \"commit\" to fold a \
                     commit's several runs into one row, where dive selects workflow names",
                ));
            }
            // Separate from the warning above because `only_when` has no
            // default to be confused with: any value on a run watch was
            // written by someone, and it can never select anything.
            if watch.group.is_run() && watch.dive.only_when.is_some() {
                out.push(Diagnostic::warning(
                    format!("{base}.dive.only_when"),
                    "only_when restricts diving to trigger jobs in a given state, and this \
                     watch has none: one workflow run is one row, and its jobs are always \
                     listed. Remove it, or set group = \"commit\" to fold a commit's several \
                     runs into one row, where only_when selects workflows by their state",
                ));
            }
            if watch.group.is_run() && watch.fan_out_secs.is_some() {
                out.push(Diagnostic::warning(
                    format!("{base}.fan_out_secs"),
                    "fan_out_secs is the commit group's window and this watch shows one row \
                     per run, so it is ignored; set group = \"commit\" for it to apply",
                ));
            }
            if watch.group.is_run() && !watch.expect.is_empty() {
                out.push(Diagnostic::warning(
                    format!("{base}.expect"),
                    "expect names the workflows every commit group must hold, and this \
                     watch shows one row per run, so it is ignored; set group = \"commit\" \
                     for it to apply",
                ));
            }
            if !watch.group.is_run() {
                expect_warnings(watch, &base, &mut out);
            }
            // A warning rather than an error: the watch works, it just cannot
            // group anything, because the list it groups holds one workflow's
            // runs and one commit starts at most one run of a workflow.
            if !watch.group.is_run()
                && watch
                    .workflow
                    .as_deref()
                    .is_some_and(|w| !w.trim().is_empty())
            {
                out.push(Diagnostic::warning(
                    format!("{base}.workflow"),
                    "group = \"commit\" folds the runs of every workflow on one commit into \
                     one row, and workflow limits the watch to a single workflow, so every \
                     row will hold one run; remove workflow to see the whole commit",
                ));
            }
        }

        // Both are inert on GitLab, where a pipeline already is the whole
        // commit. Warnings for the same reason `workflow` is one: moving a
        // watch between accounts must not make the file unloadable. `group`
        // is said only when it asks for something, since an explicit
        // `group = "run"` is indistinguishable from the default once parsed.
        if provider == Some(Provider::Gitlab) {
            if !watch.group.is_run() {
                out.push(Diagnostic::warning(
                    format!("{base}.group"),
                    "group folds a commit's GitHub Actions runs into one row and is ignored \
                     on a GitLab account, where one pipeline already is the commit",
                ));
            }
            if watch.fan_out_secs.is_some() {
                out.push(Diagnostic::warning(
                    format!("{base}.fan_out_secs"),
                    "fan_out_secs is the window of a GitHub commit group and is ignored on \
                     a GitLab account",
                ));
            }
            if !watch.expect.is_empty() {
                out.push(Diagnostic::warning(
                    format!("{base}.expect"),
                    "expect names the GitHub workflows a commit group must hold and is \
                     ignored on a GitLab account, where a trigger job that created no child \
                     already reads dead on its own",
                ));
            }
        }

        // ⚠ A warning on a GitLab watch rather than an error, the same way
        // every other cross-provider key is treated: moving a watch between
        // accounts should not make the file unloadable, and the key is inert
        // here rather than dangerous.
        if provider == Some(Provider::Gitlab)
            && watch
                .workflow
                .as_deref()
                .is_some_and(|w| !w.trim().is_empty())
        {
            out.push(Diagnostic::warning(
                format!("{base}.workflow"),
                "workflow selects one GitHub Actions workflow and is ignored on a GitLab \
                 account, where a project has no such subdivision",
            ));
        }

        // ⚠ A warning, not an error, and the wording is measured rather than
        // assumed: `select_rows` keeps a PRIMARY watch's newest match whatever
        // the trim says, precisely so a zero row count cannot leave the tray
        // `unknown` over a green estate. A secondary watch really does show
        // nothing, which is the part worth saying out loud.
        if watch.show.max_rows == 0 {
            out.push(Diagnostic::warning(
                format!("{base}.show.max_rows"),
                "max_rows is 0, so this watch contributes no rows to the popover; a primary \
                 watch still keeps its newest pipeline so the icon has something to read",
            ));
        }

        for (j, marker) in watch.deploy_markers.iter().enumerate() {
            if let Err(e) = Pattern::parse(marker) {
                out.push(Diagnostic::error(
                    format!("{base}.deploy_markers.{j}"),
                    e.to_string(),
                ));
            }
        }

        for (pattern, _) in watch.jobs.entries() {
            if let Err(e) = Pattern::parse(pattern) {
                out.push(Diagnostic::error(
                    format!("{base}.jobs.{pattern}"),
                    e.to_string(),
                ));
            }
        }

        if !watch.dive.bridges.is_empty()
            && let Err(e) = Glob::new(&watch.dive.bridges)
        {
            out.push(Diagnostic::error(
                format!("{base}.dive.bridges"),
                format!("invalid glob: {e}"),
            ));
        }
        for (j, ex) in watch.dive.exclude.iter().enumerate() {
            if let Err(e) = Glob::new(ex) {
                out.push(Diagnostic::error(
                    format!("{base}.dive.exclude.{j}"),
                    format!("invalid glob: {e}"),
                ));
            }
        }
        if let Some(only) = &watch.dive.only_when {
            let s = Status::from(only.clone());
            if matches!(s, Status::Unknown(_)) {
                out.push(Diagnostic::warning(
                    format!("{base}.dive.only_when"),
                    format!("{only:?} is not a status bridgewatch knows; no bridge will match it"),
                ));
            }
        }

        if watch.poll.live_secs == 0 || watch.poll.idle_secs == 0 {
            out.push(Diagnostic::error(
                format!("{base}.poll"),
                "poll intervals must be > 0",
            ));
        }
        if watch.poll.live_secs > watch.poll.idle_secs {
            out.push(Diagnostic::warning(
                format!("{base}.poll"),
                "live_secs is larger than idle_secs, so a busy pipeline is polled less often than an idle one",
            ));
        }

        if watch.role.is_primary() {
            primaries += 1;
            if watch.deploy_markers.is_empty() {
                out.push(Diagnostic::warning(
                    format!("{base}.deploy_markers"),
                    "primary watch with no deploy markers: it can never report 'deployed', only 'succeeded_no_deploy'",
                ));
            }
        }

        for (j, tpl) in [("title", &watch.notify.title), ("body", &watch.notify.body)] {
            if let Err(e) = minijinja::Environment::new().template_from_str(tpl) {
                out.push(Diagnostic::error(
                    format!("{base}.notify.{j}"),
                    format!("invalid template: {e}"),
                ));
            }
        }
    }

    if primaries > 1 {
        out.push(Diagnostic::warning(
            "watches",
            format!(
                "{primaries} watches are primary; the tray icon is the WORST of their states, \
                 so one red hourly schedule will hold the icon red. Mark all but one \
                 role = \"secondary\" if that is not what you want"
            ),
        ));
    }
    if primaries == 0 && !config.watches.is_empty() {
        out.push(Diagnostic::warning(
            "watches",
            "every watch is secondary, so the tray icon will always read 'unknown'",
        ));
    }

    out
}

/// Every glyph name the builtin icon set ships: the eight state names, which is
/// what a state with no `[icon].states` entry draws, then the eight symbol
/// names a remap may point at.
///
/// ⚠ The PNGs themselves live in the app crate (`src-tauri/icons/tray/`), which
/// the core cannot see. This list is the canonical one: validation reads it,
/// and a test in `src-tauri/src/icons.rs` fails if the shell's `builtin_set!`
/// differs from it.
pub const BUILTIN_GLYPHS: &[&str] = &[
    "unknown",
    "failed",
    "deployed_with_failure",
    "deployed",
    "running",
    "canceled",
    "parked_gate",
    "succeeded_no_deploy",
    "question",
    "octagon",
    "triangle",
    "check",
    "check-outline",
    "arrows",
    "slash",
    "hourglass",
];

/// The warnings `expect` earns on a GitHub commit-group watch.
///
/// Every one of them is a shape that makes a group read `dead` for a reason
/// that is not a missing workflow, which is the failure `expect` exists to
/// report and therefore the one it must not cry wolf about.
fn expect_warnings(watch: &Watch, base: &str, out: &mut Vec<Diagnostic>) {
    let mut seen: Vec<&str> = Vec::new();
    for (j, entry) in watch.expect.iter().enumerate() {
        let path = format!("{base}.expect.{j}");
        let file = workflow_file(entry);
        if file.is_empty() {
            out.push(Diagnostic::warning(
                path,
                "an empty entry names no workflow and is ignored",
            ));
            continue;
        }
        if seen.contains(&file) {
            out.push(Diagnostic::warning(
                path,
                format!("{entry:?} names {file}, which an earlier entry already expects"),
            ));
            continue;
        }
        seen.push(file);
        // ⚠ The entry is a FILE name, and the bridges on screen are named for
        // the workflow's `name:`, which is what people will copy. A display
        // name matches no run's path, so every group would read dead.
        if !(file.ends_with(".yml") || file.ends_with(".yaml")) {
            out.push(Diagnostic::warning(
                path,
                format!(
                    "{entry:?} is not a workflow file name; expect matches the file a \
                     workflow is defined in (ci.yml), not its display name, so as written \
                     it matches no run and every commit group will read dead"
                ),
            ));
            continue;
        }
        if let Some(only) = watch
            .workflow
            .as_deref()
            .map(workflow_file)
            .filter(|w| !w.is_empty() && !w.chars().all(|c| c.is_ascii_digit()))
            && only != file
        {
            out.push(Diagnostic::warning(
                path,
                format!(
                    "{entry:?} can never appear: workflow limits this watch to {only}'s \
                     runs, so every commit group will read dead"
                ),
            ));
        }
    }
    // A watch with no `sources` shows every event's groups, and the
    // workflows a push runs are rarely the ones a schedule or a pull request
    // runs, so an expectation written for one would read the others dead.
    if !watch.expect.is_empty() && watch.sources.is_empty() {
        out.push(Diagnostic::warning(
            format!("{base}.expect"),
            "expect applies to every commit group this watch shows, and with no sources \
             that is every event's: a schedule or pull_request group missing a push-only \
             workflow would read dead; list the events it holds for in sources",
        ));
    }
}

/// The `source` values GitLab documents for a pipeline, as of 17.x.
///
/// Used for a warning only: GitLab adds sources (`duo_workflow` and
/// `pipeline_execution_policy_schedule` are both recent), so an unrecognised
/// one must not stop a file loading — it just cannot match anything today.
pub const KNOWN_PIPELINE_SOURCES: &[&str] = &[
    "push",
    "web",
    "trigger",
    "schedule",
    "api",
    "external",
    "pipeline",
    "chat",
    "webide",
    "merge_request_event",
    "external_pull_request_event",
    "parent_pipeline",
    "ondemand_dast_scan",
    "ondemand_dast_validation",
    "security_orchestration_policy",
    "container_registry_push",
    "duo_workflow",
    "pipeline_execution_policy_schedule",
    "unknown",
];

/// The `event` values a GitHub workflow run reports, as of the 2022-11-28 API.
///
/// The webhook events that can start a workflow, plus two that are not webhook
/// events at all: `schedule` (cron) and ⚠️ **`dynamic`**, which is what GitHub
/// reports for a run with no workflow file behind it, such as default-setup
/// CodeQL or a Copilot agent. `dynamic` was measured on live runs and appears
/// in no list of triggering events, which is the reason this is a warning and
/// not an error.
///
/// ⛔ Getting a value wrong here is expensive on GitHub in a way it is not on
/// GitLab: an unrecognised `event` filter is answered **`200` with
/// `total_count: 0`**, not a 422, so the watch shows nothing and the API looks
/// like it agrees.
pub const KNOWN_GITHUB_EVENTS: &[&str] = &[
    "branch_protection_rule",
    "check_run",
    "check_suite",
    "create",
    "delete",
    "deployment",
    "deployment_status",
    "discussion",
    "discussion_comment",
    "dynamic",
    "fork",
    "gollum",
    "issue_comment",
    "issues",
    "label",
    "merge_group",
    "milestone",
    "page_build",
    "project",
    "project_card",
    "project_column",
    "public",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "pull_request_target",
    "push",
    "registry_package",
    "release",
    "repository_dispatch",
    "schedule",
    "status",
    "watch",
    "workflow_call",
    "workflow_dispatch",
    "workflow_run",
];

/// The values `[log].level` accepts. Anything else is a warning from
/// [`validate`], and [`log_directive`] falls back to `warn`.
pub const LOG_LEVELS: &[&str] = &["error", "warn", "info", "debug", "trace", "off"];

/// The `tracing` filter directive for a `RUST_LOG` value and a `[log].level`.
///
/// A non-empty `RUST_LOG` wins, whole and unmodified. An empty or all-whitespace
/// one counts as unset, because an exported-but-blank variable is a leftover in a
/// shell profile rather than a request to silence the program. With neither, the
/// level is `warn`.
///
/// ⚠ `[log].level` scopes to `crates`, bridgewatch's own: asking for `debug`
/// should show what bridgewatch is doing, not every frame the window system and
/// the HTTP stack log at that level. A level QUIETER than `warn` (`error`, `off`)
/// applies to everything, since "less, please" means less of all of it.
///
/// Lives here because the CLI and the app both need the same answer and neither
/// can see the other: `bridgewatch-cli`'s `init_tracing` and the shell's
/// `logging::directive` are the two callers, and they differ only in which crate
/// names they pass.
pub fn log_directive(rust_log: Option<&str>, level: Option<&str>, crates: &[&str]) -> String {
    if let Some(env) = rust_log.map(str::trim).filter(|v| !v.is_empty()) {
        return env.to_string();
    }
    let level = level
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| LOG_LEVELS.contains(&l.as_str()))
        .unwrap_or_else(|| "warn".to_string());
    match level.as_str() {
        "warn" | "error" | "off" => level,
        _ => std::iter::once("warn".to_string())
            .chain(crates.iter().map(|name| format!("{name}={level}")))
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// Should the log writer emit ANSI colour?
///
/// ⛔ `tracing_subscriber`'s fmt layer colours by DEFAULT, and it does not look
/// at where it is writing. So `bridgewatch check 2>&1 >/dev/null | head` came
/// out full of `ESC[2m`, and the desktop app wrote the same escapes into the
/// systemd user journal, where they are noise in every `journalctl` line
/// forever.
///
/// ⚠ `no_color` is "present and not empty", which is the `NO_COLOR` convention
/// and deliberately NOT how [`log_directive`] reads `RUST_LOG`. A blank
/// `RUST_LOG` is treated as unset because an exported-but-empty variable is a
/// leftover in a shell profile; a blank `NO_COLOR` is defined by the convention
/// itself to mean nothing at all, so the two disagree on purpose.
///
/// Takes both facts as arguments rather than reading the environment so that
/// the decision is testable without a terminal or a `set_var`. Lives here for
/// the same reason [`log_directive`] does: `bridgewatch-cli`'s `init_tracing`
/// and the shell's `logging::init` both need it and neither can see the other.
pub fn use_ansi(stderr_is_terminal: bool, no_color: Option<&str>) -> bool {
    if no_color.is_some_and(|v| !v.is_empty()) {
        return false;
    }
    stderr_is_terminal
}

/// The one `info` line a shell logs when it has read a configuration.
///
/// `head` says WHICH read this was ("using /path/config.toml", "reloaded
/// /path/config.toml"), and the rest is what somebody debugging "why is my tray
/// wrong" needs before anything else: how much the file describes, and how loud
/// the program will now be.
///
/// ⚠ The directive is part of the line on purpose. `[log].level` is read from
/// the very file being reported, but a non-empty `RUST_LOG` beats it (see
/// [`log_directive`]), and a leftover `export RUST_LOG=` in a shell profile is
/// otherwise invisible: the level asked for and the level in force disagree and
/// nothing says so.
///
/// Lives here for the same reason [`log_directive`] does: the CLI and the app
/// both say it, neither can see the other, and two copies would drift.
pub fn describe_load(head: &str, config: Option<&Config>, directive: &str) -> String {
    match config {
        Some(c) => format!(
            "{head}: {} watch(es), {} account(s), logging {directive}",
            c.watches.len(),
            c.account_count()
        ),
        None => format!("{head}: the file does not load, nothing is watched"),
    }
}

/// Does a `re:` pattern pin either end of the name?
///
/// Deliberately crude: it answers "did the author think about anchoring", not
/// "is this regex anchored", and it is only used to decide whether to say so.
fn has_anchor(pattern: &str) -> bool {
    let body = pattern.strip_prefix("re:").unwrap_or(pattern);
    body.starts_with('^') || body.ends_with('$')
}

/// Does a glob have a `*` with a `/` somewhere after it?
///
/// globset is built with its default `literal_separator = false`, so that `*`
/// crosses the separator; see the call site for why only this shape is said.
fn glob_star_precedes_slash(pattern: &str) -> bool {
    pattern
        .find('*')
        .is_some_and(|star| pattern[star..].contains('/'))
}

/// Is this base URL pointing at this machine?
///
/// ⚠ The host is parsed as an address, never prefix-matched: `127.0.0.1.evil.com`
/// and `localhost.evil.com` are somebody else's machine. A bracketed IPv6 host
/// is split on its `]`, because splitting `[::1]:8080` on `:` leaves `[`.
fn is_loopback_url(base_url: &str) -> bool {
    let rest = base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Userinfo, if anybody wrote one, is not the host.
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    }
    .to_ascii_lowercase();
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Locate each diagnostic's dotted path in the raw TOML and record its span.
fn attach_spans(diagnostics: &mut [Diagnostic], raw: &str) {
    // `raw` was just parsed by `toml`, on the same parser `toml_edit` uses.
    let doc = raw
        .parse::<toml_edit::Document<String>>()
        .expect("the text the config was parsed from is TOML");
    for d in diagnostics.iter_mut() {
        d.span = span_for(&doc, &d.path);
    }
}

/// Walk a dotted path through the document and return the tightest span that
/// still exists, so a diagnostic points at the narrowest thing we could find
/// rather than at nothing.
fn span_for(doc: &toml_edit::Document<String>, path: &str) -> Option<Range<usize>> {
    /// Where the walk currently is. A `Table` is not an `Item`, and an inline
    /// table's members are `Value`s, so all three shapes need representing.
    #[derive(Clone, Copy)]
    enum Node<'a> {
        Item(&'a toml_edit::Item),
        Table(&'a toml_edit::Table),
        Value(&'a toml_edit::Value),
    }

    impl<'a> Node<'a> {
        fn span(self) -> Option<Range<usize>> {
            match self {
                Node::Item(i) => i.span(),
                Node::Table(t) => t.span(),
                Node::Value(v) => v.span(),
            }
        }

        fn child(self, segment: &str) -> Option<Node<'a>> {
            match self {
                Node::Table(t) => t.get(segment).map(Node::Item),
                Node::Item(toml_edit::Item::Table(t)) => t.get(segment).map(Node::Item),
                Node::Item(toml_edit::Item::ArrayOfTables(a)) => segment
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| a.get(i))
                    .map(Node::Table),
                Node::Item(toml_edit::Item::Value(toml_edit::Value::InlineTable(t)))
                | Node::Value(toml_edit::Value::InlineTable(t)) => t.get(segment).map(Node::Value),
                Node::Item(toml_edit::Item::Value(toml_edit::Value::Array(a)))
                | Node::Value(toml_edit::Value::Array(a)) => segment
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| a.get(i))
                    .map(Node::Value),
                // A scalar has no children, and `Item::None` is never handed out.
                _ => None,
            }
        }
    }

    let root = Node::Item(doc.as_item());
    let mut best = root.span();
    let mut cursor = root;

    for segment in path.split('.') {
        let Some(next) = cursor.child(segment) else {
            break;
        };
        // Every parsed node has a span; the `or` only keeps the last one found.
        best = next.span().or(best);
        cursor = next;
    }
    best
}

// ---------------------------------------------------------------------------
// Pattern matching
// ---------------------------------------------------------------------------

use crate::status::Status;

/// A literal-or-regex matcher, the shape used for deploy markers and for the
/// keys of `[watches.jobs]`.
#[derive(Debug, Clone)]
pub enum Pattern {
    /// Matches a name exactly.
    Literal(String),
    /// Written `re:<regex>`; matched unanchored, as a regex is expected to be.
    Regex(Regex),
}

impl Pattern {
    /// Parse a pattern. A `re:` prefix selects regex; anything else is literal.
    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        match s.strip_prefix("re:") {
            Some(rx) => Regex::new(rx)
                .map(Pattern::Regex)
                .map_err(|e| ConfigError::Pattern(format!("invalid regex {rx:?}: {e}"))),
            None => Ok(Pattern::Literal(s.to_string())),
        }
    }

    /// Does this pattern match a job name?
    pub fn matches(&self, name: &str) -> bool {
        match self {
            Pattern::Literal(l) => l == name,
            Pattern::Regex(r) => r.is_match(name),
        }
    }
}

/// How a watch's `ref` key is matched against a pipeline's ref.
#[derive(Debug, Clone)]
pub enum RefMatcher {
    /// A plain name. This is the only form that can be pushed to the API as
    /// `?ref=`, which is why it is kept distinct.
    Exact(String),
    /// A glob such as `pf/*`, matched client-side.
    Glob(Box<GlobMatcher>),
    /// `re:<regex>`, matched client-side.
    Regex(Regex),
}

impl RefMatcher {
    /// Parse a ref pattern: `re:` prefix is a regex, glob metacharacters make
    /// it a glob, anything else is an exact name.
    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        if let Some(rx) = s.strip_prefix("re:") {
            return Regex::new(rx)
                .map(RefMatcher::Regex)
                .map_err(|e| ConfigError::Pattern(format!("invalid ref regex {rx:?}: {e}")));
        }
        if s.contains(['*', '?', '[', '{']) {
            return Glob::new(s)
                .map(|g| RefMatcher::Glob(Box::new(g.compile_matcher())))
                .map_err(|e| ConfigError::Pattern(format!("invalid ref glob {s:?}: {e}")));
        }
        Ok(RefMatcher::Exact(s.to_string()))
    }

    /// Does a pipeline's ref match?
    pub fn matches(&self, r: &str) -> bool {
        match self {
            RefMatcher::Exact(e) => e == r,
            RefMatcher::Glob(g) => g.is_match(r),
            RefMatcher::Regex(rx) => rx.is_match(r),
        }
    }

    /// The exact ref, when the pattern is one. `Some` means the list request
    /// may carry `?ref=`, which is both cheaper and more accurate than paging
    /// recent pipelines and filtering.
    pub fn exact(&self) -> Option<&str> {
        match self {
            RefMatcher::Exact(e) => Some(e),
            _ => None,
        }
    }
}

/// A watch with its patterns compiled once, ready for the verdict engine.
///
/// Compiling on every tick would be wasteful and would turn a bad regex into a
/// runtime surprise rather than a load-time diagnostic.
#[derive(Debug, Clone)]
pub struct WatchRules {
    /// How to match the ref.
    pub ref_matcher: RefMatcher,
    /// Deploy markers, in configuration order.
    pub deploy_markers: Vec<Pattern>,
    /// Job class overrides, in file order; first match wins.
    pub job_overrides: Vec<(Pattern, JobOverride)>,
    /// Which bridges to dive into. `None` when `dive.bridges` is empty, which
    /// means "dive into nothing".
    pub dive: Option<Box<GlobMatcher>>,
    /// Bridges to skip even when `dive` matches.
    pub dive_exclude: Vec<GlobMatcher>,
    /// Only dive when the bridge is in this status.
    pub dive_only_when: Option<Status>,
}

impl WatchRules {
    /// Compile a watch's patterns. Returns the first failure; [`validate`]
    /// reports all of them, and is what a user-facing path should call first.
    pub fn compile(watch: &Watch) -> Result<Self, ConfigError> {
        let dive = if watch.dive.bridges.is_empty() {
            None
        } else {
            Some(Box::new(
                Glob::new(&watch.dive.bridges)
                    .map_err(|e| ConfigError::Pattern(format!("invalid dive glob: {e}")))?
                    .compile_matcher(),
            ))
        };
        let mut dive_exclude = Vec::new();
        for ex in &watch.dive.exclude {
            dive_exclude.push(
                Glob::new(ex)
                    .map_err(|e| ConfigError::Pattern(format!("invalid dive exclude glob: {e}")))?
                    .compile_matcher(),
            );
        }
        Ok(Self {
            ref_matcher: RefMatcher::parse(&watch.ref_pattern)?,
            deploy_markers: watch
                .deploy_markers
                .iter()
                .map(|m| Pattern::parse(m))
                .collect::<Result<_, _>>()?,
            job_overrides: watch
                .jobs
                .entries()
                .iter()
                .map(|(p, o)| Pattern::parse(p).map(|p| (p, *o)))
                .collect::<Result<_, _>>()?,
            dive,
            dive_exclude,
            dive_only_when: watch.dive.only_when.clone().map(Status::from),
        })
    }

    /// The override that applies to a job name, if any. First match wins.
    pub fn job_override(&self, name: &str) -> Option<JobOverride> {
        self.job_overrides
            .iter()
            .find(|(p, _)| p.matches(name))
            .map(|(_, o)| *o)
    }

    /// Is this job name a deploy marker?
    pub fn is_deploy_marker(&self, name: &str) -> bool {
        self.deploy_markers.iter().any(|p| p.matches(name))
    }

    /// Should this bridge be walked into, given its name and current status?
    pub fn should_dive(&self, bridge_name: &str, bridge_status: &Status) -> bool {
        if !self.dives_by_name(bridge_name) {
            return false;
        }
        match &self.dive_only_when {
            Some(want) => want == bridge_status,
            None => true,
        }
    }

    /// Do `dive.bridges` and `dive.exclude` select this bridge name?
    fn dives_by_name(&self, bridge_name: &str) -> bool {
        let Some(dive) = &self.dive else {
            return false;
        };
        dive.is_match(bridge_name) && !self.dive_exclude.iter().any(|g| g.is_match(bridge_name))
    }

    /// Could a deploy marker in this bridge's child ever be read?
    ///
    /// Only when the dive rules walk into it once it has settled green: a
    /// marker is collected from dived children alone. `only_when = "failed"`
    /// (the shipped example's secondary watch) walks into a child only after it
    /// broke, when a success in it no longer matters, so such a bridge carries
    /// nothing worth waiting for.
    pub fn may_carry_markers(&self, bridge_name: &str) -> bool {
        self.dives_by_name(bridge_name)
            && self
                .dive_only_when
                .as_ref()
                .is_none_or(|want| want.is_success())
    }

    /// Does a pipeline's source pass the watch's `sources` filter?
    pub fn source_matches(sources: &[String], source: Option<&str>) -> bool {
        if sources.is_empty() {
            return true;
        }
        match source {
            Some(s) => sources.iter().any(|w| w == s),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::span_for;

    /// A path that goes on past a scalar stops at the scalar's span.
    #[test]
    fn a_path_past_a_scalar_points_at_the_scalar() {
        let raw = "[ui]\ntheme = \"dark\"\n";
        let doc = raw.parse::<toml_edit::Document<String>>().unwrap();
        let span = span_for(&doc, "ui.theme.colour").expect("a span");
        assert_eq!(&raw[span], "\"dark\"");
    }

    /// The walk goes through tables, an array of tables by index, inline
    /// tables and arrays, and stops at a segment that names nothing.
    #[test]
    fn a_path_walks_every_kind_of_node_and_stops_at_what_is_not_there() {
        let raw = "[accounts.gl]\nshow = { b = [1, { c = 2 }], d = { e = 3 } }\narr = [7]\n[[watches]]\nid = \"x\"\n";
        let doc = raw.parse::<toml_edit::Document<String>>().unwrap();
        let at = |path: &str| span_for(&doc, path).map(|s| raw[s].to_string());
        assert_eq!(at("watches.0.id").as_deref(), Some("\"x\""));
        assert_eq!(at("accounts.gl.show.b.1.c").as_deref(), Some("2"));
        assert_eq!(at("accounts.gl.show.d.e").as_deref(), Some("3"));
        assert_eq!(at("accounts.gl.arr.0").as_deref(), Some("7"));
        assert_eq!(at("watches.first.id"), at("watches"));
        assert_eq!(at("accounts.gl.show.b.first"), at("accounts.gl.show.b"));
    }
}
