// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The end of a job's log, fetched on demand and cleaned for display; and what
//! the job actions (retry, play) answer with.
//!
//! # Fetching
//!
//! Neither provider serves a log where the rest of the API lives:
//!
//! - GitHub's `GET /repos/{o}/{r}/actions/jobs/{id}/logs` answers `302` with a
//!   `Location` on a storage host (a signed blob URL that lives about a
//!   minute). Measured 2026-09-26 on a public run: the blob ignores a suffix
//!   `Range` and answers `200` with the whole log, so the tail is cut here.
//! - GitLab's `GET /projects/{id}/jobs/{id}/trace` streams the log itself
//!   while the job is recent. An archived log on gitlab.com is kept in object
//!   storage behind a CDN, and the web UI's raw log was measured answering a
//!   `302` to it; the API endpoint could not be measured without a token, so
//!   the same one follow is allowed for it. The first request carries
//!   `Range: bytes=-N`, which that CDN was measured honouring (`206`,
//!   `content-range: bytes 94613-95636/95637`).
//!
//! ⛔ **The transport refuses redirects, and that stays true.** A redirect
//! followed by the HTTP client would carry the credential header to whatever
//! host it names. So a log gets exactly ONE follow, made here by hand
//! ([`follow`]): the `Location` must be `https`, and the second request is
//! built with no credential header at all and marked
//! [`HttpRequest::anonymous`], which is what stops
//! [`crate::oauth::OAuthTransport`] from adding the sign-in to it. The signed
//! URL is its own authorisation; the account's token has no business there.
//! Where its address may be depends on the account's server ([`Reach::of_log`]),
//! and the transport holds it to that.
//!
//! ⛔ And the signed URL's query string IS a credential for that blob, for as
//! long as it lives, so it never reaches the request ring or a log line: the
//! second leg is recorded as `host/path` ([`display_path`]).
//!
//! # Cleaning
//!
//! What comes back is a terminal's byte stream, and what is shown is plain
//! text, in a popover (rendered as text, never as markup) or a terminal. See
//! [`clean`] for each step. GitHub's per-line timestamps, and the GitLab
//! runner's (`<time> 01O `), are **trimmed**: the popover is 440 pixels wide
//! and a 28-character timestamp on every line leaves no room for the line.
//!
//! Before the markers and escapes go, two things are read out of them for a
//! reader that can show more than text ([`LogView`]): the job's sections
//! ([`LogSection`], from GitLab's `section_start`/`section_end` and GitHub's
//! `##[group]`/`##[endgroup]`), and, when asked, each line's colours and
//! weights ([`StyleSpan`], from the SGR escapes only). Neither changes a byte
//! of `lines`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::ClientError;
use super::http::HttpRequest;
use super::reach::Reach;
use crate::config::Provider;

/// How many lines of a log are kept.
pub const LOG_TAIL_LINES: usize = 40;

/// How much of a log is read, at most, from its end.
///
/// 256 KiB holds the last 40 lines of any log a person would read, however
/// long its lines, and bounds what one click can cost: a 50 MB log is read
/// through, but never held.
pub const LOG_TAIL_BYTES: usize = 256 * 1024;

/// How much of a log is read, at most, for `--all` and for a long `--lines`.
///
/// A few MiB from the end holds every line of all but the noisiest jobs, and
/// keeps a click from holding a 50 MB log in memory.
pub const LOG_ALL_BYTES: usize = 4 * 1024 * 1024;

/// How many bytes are read per line asked for, before [`LOG_TAIL_BYTES`] and
/// [`LOG_ALL_BYTES`] bound it.
const BYTES_PER_LINE: usize = 2048;

/// How much of a log to read and what to read out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogView {
    /// The last this many lines are kept.
    pub max_lines: usize,
    /// At most this many bytes are read, from the end.
    pub max_bytes: usize,
    /// Read each line's colours and weights into [`LogTail::styles`].
    pub styles: bool,
    /// Say how many lines above the kept ones were left out
    /// ([`LogTail::omitted`]). Off for the tray's tail, whose JSON stays as
    /// it was.
    pub report_omitted: bool,
}

impl LogView {
    /// The tray popover's tail: [`LOG_TAIL_LINES`] lines from at most
    /// [`LOG_TAIL_BYTES`]. What `bridgewatch log` reads without flags.
    pub fn tail() -> Self {
        Self {
            max_lines: LOG_TAIL_LINES,
            max_bytes: LOG_TAIL_BYTES,
            styles: false,
            report_omitted: false,
        }
    }

    /// The last `n` lines (at least one), reading [`BYTES_PER_LINE`] for each
    /// but never less than the tail reads or more than [`LOG_ALL_BYTES`].
    pub fn lines(n: usize) -> Self {
        let n = n.max(1);
        Self {
            max_lines: n,
            max_bytes: n
                .saturating_mul(BYTES_PER_LINE)
                .clamp(LOG_TAIL_BYTES, LOG_ALL_BYTES),
            styles: false,
            report_omitted: true,
        }
    }

    /// Every line of the last [`LOG_ALL_BYTES`].
    pub fn all() -> Self {
        Self {
            max_lines: usize::MAX,
            max_bytes: LOG_ALL_BYTES,
            styles: false,
            report_omitted: true,
        }
    }

    /// The same, with [`LogTail::styles`] read.
    pub fn with_styles(self, styles: bool) -> Self {
        Self { styles, ..self }
    }
}

/// The longest line kept, in characters. A minified bundle printed to stdout
/// is one line of megabytes; the popover needs its start, not all of it.
pub const MAX_LINE_CHARS: usize = 500;

/// The end of a job's log, ready to show as text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogTail {
    /// At most [`LOG_TAIL_LINES`] lines, oldest first, cleaned by [`clean`].
    pub lines: Vec<String>,
    /// True when the log was longer than what was read: only its last
    /// `max_bytes` came back, so the lines above these were never seen.
    pub truncated: bool,
    /// The job's sections over `lines`, outer before inner. Omitted when
    /// there are none, so a log without sections prints as it always did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<LogSection>,
    /// How many lines above these were read but left out by the line limit.
    /// Only for a [`LogView`] that reports it, and only when not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted: Option<usize>,
    /// Per line of `lines`, its styled runs. Only for a [`LogView`] that asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub styles: Option<Vec<Vec<StyleSpan>>>,
}

/// A named run of lines: one GitLab section or one GitHub group (on GitHub,
/// each step's `Run ...` group is the step).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSection {
    /// The section's header line as printed, or its marker's name when the
    /// header line is empty.
    pub name: String,
    /// Its first line in [`LogTail::lines`].
    pub start: usize,
    /// Its last line, included.
    pub end: usize,
}

/// A run of one line's characters in one style. Offsets are UTF-16 code
/// units of the cleaned line, `end` excluded; a run with no colour and no
/// weight is not listed. A colour is a named ANSI colour (`red`,
/// `bright_red`, ...) or `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleSpan {
    /// The run's first code unit.
    pub start: usize,
    /// The code unit after its last.
    pub end: usize,
    /// Its text colour, when one was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    /// Its background colour, when one was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    /// Bold (SGR 1).
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    /// Italic (SGR 3).
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    /// Underlined (SGR 4).
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl LogTail {
    /// Clean a fetched body into a tail. See [`clean`].
    pub fn from_body(body: &str, provider: Provider, truncated: bool, max_lines: usize) -> Self {
        Self::from_view(
            body,
            provider,
            truncated,
            &LogView {
                max_lines,
                ..LogView::tail()
            },
        )
    }

    /// Clean a fetched body as `view` asks. See [`clean`].
    pub fn from_view(body: &str, provider: Provider, truncated: bool, view: &LogView) -> Self {
        let cleaned = clean_full(body, provider, truncated, view.max_lines, view.styles);
        Self {
            lines: cleaned.lines,
            truncated,
            sections: cleaned.sections,
            omitted: (view.report_omitted && cleaned.omitted > 0).then_some(cleaned.omitted),
            styles: cleaned.styles,
        }
    }

    /// An empty log.
    pub fn empty() -> Self {
        Self {
            lines: Vec::new(),
            truncated: false,
            sections: Vec::new(),
            omitted: None,
            styles: None,
        }
    }
}

/// What a job action (retry, play) answered with.
///
/// GitLab answers with the job it created (a retry is a NEW job), so its id and
/// page are here. GitHub answers `201` with no body and re-runs the job under
/// its own id, so both are `None` there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobActionOutcome {
    /// The job the action produced, when the provider said.
    pub job_id: Option<u64>,
    /// Its page, when the provider said.
    pub web_url: Option<String>,
}

impl JobActionOutcome {
    /// Read what GitLab answered a retry or play with, leniently: the action
    /// has already happened, and a body this build cannot read must not turn
    /// a success into an error.
    pub fn from_body(body: &str) -> Self {
        #[derive(Deserialize)]
        struct Created {
            id: Option<u64>,
            web_url: Option<String>,
        }
        serde_json::from_str::<Created>(body)
            .map(|c| Self {
                job_id: c.id,
                web_url: c
                    .web_url
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://")),
            })
            .unwrap_or_default()
    }
}

/// Clean a log body for display. In order:
///
/// 1. a byte-order mark comes off the front, and when the body is a tail
///    (`truncated`) its first line, which starts mid-line, is dropped;
/// 2. per line, a trailing `\r` (CRLF) comes off, then the runner's timestamp
///    prefix: GitHub's `2026-09-26T12:00:00.1234567Z `, and the GitLab
///    runner's `2026-09-26T12:00:00.123456Z 01O ` (whose `+` form continues
///    the previous line, and is joined to it);
/// 3. GitLab's collapsible-section markers
///    (`section_start:<time>:<name>[options]\r` and `section_end:...`);
/// 4. a line overwritten with `\r` (a progress bar) keeps only what followed
///    the last `\r`, which is what a terminal would be showing;
/// 5. every ANSI escape sequence (CSI, OSC and the two-byte forms), then every
///    remaining control character except a tab, and the Unicode bidirectional
///    overrides, which could make a line display as something it does not say;
/// 6. GitHub's `##[group]` prefix (the group's title stays) and its
///    `##[endgroup]` lines;
/// 7. a line longer than [`MAX_LINE_CHARS`] is cut and ends in `…`;
///
/// and finally trailing blank lines go and the last `max_lines` are kept.
pub fn clean(body: &str, provider: Provider, truncated: bool, max_lines: usize) -> Vec<String> {
    clean_full(body, provider, truncated, max_lines, false).lines
}

/// What [`clean`] makes of a body, with what it read out of the markers and
/// escapes it removed.
struct Cleaned {
    lines: Vec<String>,
    sections: Vec<LogSection>,
    styles: Option<Vec<Vec<StyleSpan>>>,
    omitted: usize,
}

/// A line being built: its text and its styled runs, in characters.
struct Built {
    text: String,
    runs: Vec<(usize, usize, Style)>,
}

/// [`clean`], also reading out the sections and, when `styles`, the styled
/// runs. The lines are the same either way.
fn clean_full(
    body: &str,
    provider: Provider,
    truncated: bool,
    max_lines: usize,
    styles: bool,
) -> Cleaned {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    let body = match (truncated, body.find('\n')) {
        (true, Some(first_newline)) => &body[first_newline + 1..],
        _ => body,
    };
    let mut out: Vec<Built> = Vec::new();
    let mut sections = Sections::default();
    // SGR state carries from line to line, as in a terminal.
    let mut style = Style::default();
    for raw in body.split('\n') {
        let raw = raw.trim_end_matches('\r');
        let (raw, continues) = strip_timestamp(raw, provider);
        let mut marks: Vec<(bool, &str)> = Vec::new();
        for found in SECTION.captures_iter(raw) {
            let start = found.get(1).is_some_and(|k| k.as_str() == "start");
            marks.push((start, found.get(2).map_or("", |n| n.as_str())));
        }
        let marker = !marks.is_empty();
        let line = SECTION.replace_all(raw, "");
        let line = match line.rfind('\r') {
            Some(i) => {
                // The text before the last `\r` is overwritten, but a terminal
                // still took its escapes: what it set styles what follows.
                strip_escapes(&line[..i], &mut style);
                &line[i + 1..]
            }
            None => &line[..],
        };
        let mut built = strip_escapes(line, &mut style);
        let mut group = None;
        if provider == Provider::Github {
            if built.text.starts_with("##[endgroup]") {
                sections.close_last(out.len());
                continue;
            }
            if built.text.starts_with("##[group]") {
                built = drop_front(built, "##[group]".chars().count());
                group = Some(built.text.trim().to_string());
            }
        }
        // Trailing space is kept until the end: a GitLab continuation (`+`)
        // may be joined on after it.
        let built = cap(built);
        for (start, name) in &marks {
            if !start {
                sections.close(name, out.len());
            }
        }
        // A GitLab continuation is joined onto the line before, so a section
        // its header opens starts there; a marker alone opens at the next line.
        let first = match continues && !built.text.trim().is_empty() {
            true => out.len().saturating_sub(1),
            false => out.len(),
        };
        for (start, name) in &marks {
            if *start {
                let title = built.text.trim();
                sections.open(name, if title.is_empty() { name } else { title }, first);
            }
        }
        if let Some(title) = group {
            sections.open("", &title, out.len());
        }
        // A line that held nothing but a section marker (every `section_end`)
        // is not a blank line the job printed.
        if marker && built.text.trim().is_empty() {
            continue;
        }
        match (continues, out.last_mut()) {
            (true, Some(previous)) => {
                let shift = previous.text.chars().count();
                previous.text.push_str(&built.text);
                previous.runs.extend(
                    built
                        .runs
                        .into_iter()
                        .map(|(a, b, s)| (a + shift, b + shift, s)),
                );
                let joined = std::mem::replace(
                    previous,
                    Built {
                        text: String::new(),
                        runs: Vec::new(),
                    },
                );
                *previous = cap(joined);
            }
            _ => out.push(built),
        }
    }
    for line in &mut out {
        line.text.truncate(line.text.trim_end().len());
    }
    while out.last().is_some_and(|l| l.text.is_empty()) {
        out.pop();
    }
    let sections = sections.finish(out.len());
    let start = out.len().saturating_sub(max_lines);
    let kept = out.split_off(start);
    let sections = sections
        .into_iter()
        .filter(|s| s.end >= start)
        .map(|s| LogSection {
            start: s.start.max(start) - start,
            end: s.end - start,
            ..s
        })
        .collect();
    let spans = styles.then(|| kept.iter().map(utf16_spans).collect());
    Cleaned {
        lines: kept.into_iter().map(|l| l.text).collect(),
        sections,
        styles: spans,
        omitted: start,
    }
}

/// Sections as the lines go by: open ones on a stack, closed ones listed,
/// each with the order it was opened in.
#[derive(Default)]
struct Sections {
    open: Vec<(String, String, usize, usize)>,
    /// How many sections are open under each marker, so an end with none
    /// open is answered without searching the stack.
    named: HashMap<String, usize>,
    opened: usize,
    done: Vec<(usize, LogSection)>,
}

impl Sections {
    /// A section whose first line is the one at `first`.
    fn open(&mut self, marker: &str, name: &str, first: usize) {
        *self.named.entry(marker.to_string()).or_default() += 1;
        self.open
            .push((marker.to_string(), name.to_string(), first, self.opened));
        self.opened += 1;
    }

    /// GitLab's `section_end` for `marker`: it, and any opened inside it and
    /// not yet closed, end at the line before `next`. An end with no open
    /// section (its start was before what was read) closes nothing.
    fn close(&mut self, marker: &str, next: usize) {
        if self.named.get(marker).copied().unwrap_or(0) == 0 {
            return;
        }
        // One is open under `marker`, so it is found.
        let at = self
            .open
            .iter()
            .rposition(|(m, _, _, _)| m == marker)
            .unwrap_or(self.open.len());
        while self.open.len() > at {
            self.close_last(next);
        }
    }

    /// GitHub's `##[endgroup]`: the innermost open section ends at the line
    /// before `next`. A section with no line is dropped.
    fn close_last(&mut self, next: usize) {
        let Some((marker, name, start, order)) = self.open.pop() else {
            return;
        };
        // It was counted when it opened.
        self.named.entry(marker).and_modify(|n| *n -= 1);
        if next > start {
            self.done.push((
                order,
                LogSection {
                    name,
                    start,
                    end: next - 1,
                },
            ));
        }
    }

    /// Every section, those still open ending at the last line, within the
    /// `len` lines left once trailing blanks went; outer before inner.
    fn finish(mut self, len: usize) -> Vec<LogSection> {
        while !self.open.is_empty() {
            self.close_last(len);
        }
        let mut done: Vec<(usize, LogSection)> = self
            .done
            .into_iter()
            .filter(|(_, s)| s.start < len)
            .map(|(order, s)| {
                (
                    order,
                    LogSection {
                        end: s.end.min(len - 1),
                        ..s
                    },
                )
            })
            .collect();
        // Two sections over the same lines keep the one opened first outside.
        done.sort_by(|(x, a), (y, b)| a.start.cmp(&b.start).then(b.end.cmp(&a.end)).then(x.cmp(y)));
        done.into_iter().map(|(_, s)| s).collect()
    }
}

/// GitLab's section markers, with the `\r` that ends each. The name is
/// `[A-Za-z0-9_.-]`, optionally followed by `[collapsed=true]`-style options.
static SECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"section_(start|end):[0-9]+:([A-Za-z0-9_.\-]*)(?:\[[^\]\r\n]*\])?\r?")
        .expect("a valid pattern")
});

/// ANSI escapes: CSI (`ESC [ ... final`), OSC (`ESC ] ... BEL` or `ESC ] ...
/// ESC \`), the character-set designations (`ESC ( B`), and any other
/// two-byte `ESC x`.
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[ -/]+[0-~]|\x1b[@-_]?",
    )
    .expect("a valid pattern")
});

/// GitHub's per-line timestamp.
static GITHUB_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?Z ")
        .expect("a valid pattern")
});

/// The GitLab runner's per-line timestamp, stream and type (`01O`, `00E`),
/// and the `+` that marks a line continuing the previous one.
static GITLAB_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?Z [0-9a-fA-F]{2}[OE](\+)? ?",
    )
    .expect("a valid pattern")
});

/// A line without its runner timestamp, and whether it continues the one
/// before it. Each provider's form is stripped only on that provider's logs:
/// a GitLab job whose own output starts with a timestamp keeps it.
fn strip_timestamp(line: &str, provider: Provider) -> (&str, bool) {
    let pattern = match provider {
        Provider::Github => &*GITHUB_TIME,
        Provider::Gitlab => &*GITLAB_TIME,
    };
    match pattern.captures(line) {
        Some(found) => {
            let end = found.get(0).map(|m| m.end()).unwrap_or(0);
            (&line[end..], found.get(1).is_some())
        }
        None => (line, false),
    }
}

/// The Unicode bidirectional formatting characters: embeddings, overrides,
/// isolates and the three marks.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// `text` as ONE line for a terminal or a notification: a line break of any
/// kind and a tab are a space, and the characters that move the cursor, change
/// colours or turn the reading direction are left out. Names of jobs, triggers
/// and branches are whatever their authors typed, and one that holds a line
/// break would otherwise print a line of its own.
///
/// ⚠️ For each line as it is built, never for a finished table: its own line
/// breaks would go too.
pub fn printable_line(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\t' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if c.is_control() || is_bidi_control(c) => None,
            c => Some(c),
        })
        .collect()
}

/// A line, cut to [`MAX_LINE_CHARS`] characters, its runs with it.
fn cap(line: Built) -> Built {
    match line.text.char_indices().nth(MAX_LINE_CHARS) {
        Some((cut, _)) => Built {
            text: format!("{}…", &line.text[..cut]),
            runs: clip(line.runs, MAX_LINE_CHARS),
        },
        None => line,
    }
}

/// Runs cut to the first `len` characters.
fn clip(runs: Vec<(usize, usize, Style)>, len: usize) -> Vec<(usize, usize, Style)> {
    runs.into_iter()
        .filter(|(a, _, _)| *a < len)
        .map(|(a, b, s)| (a, b.min(len), s))
        .collect()
}

/// A line without its first `n` characters, its runs moved with it.
fn drop_front(line: Built, n: usize) -> Built {
    let cut = line
        .text
        .char_indices()
        .nth(n)
        .map_or(line.text.len(), |(i, _)| i);
    Built {
        text: line.text[cut..].to_string(),
        runs: line
            .runs
            .into_iter()
            .filter(|(_, b, _)| *b > n)
            .map(|(a, b, s)| (a.saturating_sub(n), b - n, s))
            .collect(),
    }
}

/// A line's text with every escape and control character gone (steps 5 of
/// [`clean`]), and the runs the SGR escapes styled, `style` carried in and
/// left as the line leaves it.
fn strip_escapes(line: &str, style: &mut Style) -> Built {
    let mut built = Built {
        text: String::new(),
        runs: Vec::new(),
    };
    let mut chars = 0usize;
    let mut push = |text: &str, style: &Style, built: &mut Built| {
        let start = chars;
        for c in text.chars() {
            if c == '\t' || !(c.is_control() || is_bidi_control(c) || c == '\u{feff}') {
                built.text.push(c);
                chars += 1;
            }
        }
        if chars == start || style.is_plain() {
            return;
        }
        match built.runs.last_mut() {
            Some((_, end, last)) if *end == start && last == style => *end = chars,
            _ => built.runs.push((start, chars, style.clone())),
        }
    };
    let mut at = 0;
    for found in ANSI.find_iter(line) {
        push(&line[at..found.start()], style, &mut built);
        if let Some(params) = found
            .as_str()
            .strip_prefix("\x1b[")
            .and_then(|p| p.strip_suffix('m'))
            .filter(|p| {
                p.chars()
                    .all(|c| c.is_ascii_digit() || c == ';' || c == ':')
            })
        {
            style.apply(params);
        }
        at = found.end();
    }
    push(&line[at..], style, &mut built);
    built
}

/// A line's runs as [`StyleSpan`]s in UTF-16 code units, cut to the line as
/// trimmed.
fn utf16_spans(line: &Built) -> Vec<StyleSpan> {
    let mut units = Vec::with_capacity(line.text.len() + 1);
    let mut at = 0usize;
    for c in line.text.chars() {
        units.push(at);
        at += c.len_utf16();
    }
    units.push(at);
    let len = line.text.chars().count();
    // Runs joined from a continued line can meet in the same style.
    let mut runs: Vec<(usize, usize, Style)> = Vec::new();
    for (a, b, s) in clip(line.runs.clone(), len) {
        match runs.last_mut() {
            Some((_, end, last)) if *end == a && *last == s => *end = b,
            _ => runs.push((a, b, s)),
        }
    }
    runs.into_iter()
        .map(|(a, b, s)| StyleSpan {
            start: units[a],
            end: units[b],
            fg: s.fg,
            bg: s.bg,
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
        })
        .collect()
}

/// The SGR attributes a log is read for: colours, bold, italic, underline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Style {
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    italic: bool,
    underline: bool,
}

/// The eight ANSI colours, in SGR order.
const COLOURS: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

impl Style {
    fn is_plain(&self) -> bool {
        *self == Style::default()
    }

    /// Apply one SGR escape's parameters (`1;31`, `38;5;208`, `38;2;r;g;b`,
    /// or none, which resets). Anything else (dim, blink, inverse) is ignored.
    fn apply(&mut self, params: &str) {
        let codes: Vec<Option<u32>> = params.split([';', ':']).map(|p| p.parse().ok()).collect();
        let mut i = 0;
        while i < codes.len() {
            match codes[i].unwrap_or(0) {
                0 => *self = Style::default(),
                1 => self.bold = true,
                3 => self.italic = true,
                4 => self.underline = true,
                21 | 22 => self.bold = false,
                23 => self.italic = false,
                24 => self.underline = false,
                c @ 30..=37 => self.fg = Some(named(c - 30)),
                39 => self.fg = None,
                c @ 40..=47 => self.bg = Some(named(c - 40)),
                49 => self.bg = None,
                c @ 90..=97 => self.fg = Some(named(c - 90 + 8)),
                c @ 100..=107 => self.bg = Some(named(c - 100 + 8)),
                c @ (38 | 48) => {
                    let (colour, used) = extended(&codes[i + 1..]);
                    if c == 38 {
                        self.fg = colour;
                    } else {
                        self.bg = colour;
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Colour `n` of the 16 named ones: the eight, then their bright forms.
fn named(n: u32) -> String {
    let name = COLOURS[(n % 8) as usize];
    if n >= 8 {
        format!("bright_{name}")
    } else {
        name.to_string()
    }
}

/// The colour after a `38` or `48`, and how many parameters it took: `5;n`
/// (the 256-colour palette) or `2;r;g;b`. A form this cannot read takes every
/// parameter left, so none of them is read as an attribute.
fn extended(rest: &[Option<u32>]) -> (Option<String>, usize) {
    let byte = |v: Option<u32>| v.and_then(|v| u8::try_from(v).ok());
    match rest {
        [Some(5), n, ..] => (byte(*n).map(palette), 2),
        [Some(2), r, g, b, ..] => match (byte(*r), byte(*g), byte(*b)) {
            (Some(r), Some(g), Some(b)) => (Some(format!("#{r:02x}{g:02x}{b:02x}")), 4),
            _ => (None, 4),
        },
        _ => (None, rest.len()),
    }
}

/// Colour `n` of the 256-colour palette: the 16 named ones, the 6x6x6 cube,
/// then the 24 greys.
fn palette(n: u8) -> String {
    match n {
        0..=15 => named(u32::from(n)),
        16..=231 => {
            const LEVEL: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let i = usize::from(n - 16);
            format!(
                "#{:02x}{:02x}{:02x}",
                LEVEL[i / 36],
                LEVEL[(i / 6) % 6],
                LEVEL[i % 6]
            )
        }
        _ => {
            let v = 8 + 10 * (n - 232);
            format!("#{v:02x}{v:02x}{v:02x}")
        }
    }
}

/// The one explicit follow a log gets: the request for the `Location` a
/// provider's log endpoint redirected to.
///
/// ⛔ Refused unless the location is an absolute `https` URL with a host and
/// no user information. The request carries NO credential header and is
/// marked [`HttpRequest::anonymous`]; see the module documentation. `range`
/// asks for the tail with `Range: bytes=-N` (GitLab's CDN honours it,
/// GitHub's blob store ignores it), and the transport keeps only the tail
/// either way. `reach` is where the address may be.
pub fn follow(
    location: Option<&str>,
    tail_bytes: usize,
    range: bool,
    from: &str,
    reach: Reach,
) -> Result<HttpRequest, ClientError> {
    let refuse = |why: &str| ClientError::Unsupported {
        message: format!(
            "{from} redirected the log to {why}; bridgewatch follows a log's redirect only to \
             an https URL"
        ),
    };
    let location = location
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| ClientError::Unsupported {
            message: format!("{from} answered with a redirect that names no location"),
        })?;
    if location
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(refuse("a location that is not a URL"));
    }
    let Some((scheme, rest)) = location.split_once("://") else {
        return Err(refuse("a location that is not an absolute URL"));
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(refuse(&format!("a {scheme}:// URL")));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(refuse("a URL with no host, or with a user name in it"));
    }
    let mut headers = Vec::new();
    if range {
        headers.push(("Range".to_string(), format!("bytes=-{tail_bytes}")));
        // A range of a compressed body is a slice of the compressed bytes;
        // asking for the plain one keeps the range meaning what it says.
        headers.push(("Accept-Encoding".to_string(), "identity".to_string()));
    }
    Ok(HttpRequest {
        method: "GET",
        url: location.to_string(),
        path: display_path(location),
        headers,
        body: None,
        anonymous: true,
        reach,
        tail_bytes: Some(tail_bytes),
    })
}

/// What the ring and the log show for a signed URL: `host/path`, and never
/// the query, which is the signature.
pub fn display_path(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let cut = rest.find(['?', '#']).unwrap_or(rest.len());
    format!("(redirect) {}", &rest[..cut])
}

/// Whether a status is a redirect a log may follow once.
pub fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Classify the answer of a log's second leg, the anonymous one.
///
/// ⚠️ Not the provider's classifier: a 403 here is a signed URL that expired
/// or was refused by a storage host, which says nothing about the account's
/// token, and must not read as "check the token's scope".
pub fn blob_error(status: u16, path: &str) -> Option<ClientError> {
    match status {
        200..=299 => None,
        300..=399 => Some(ClientError::Redirect {
            status,
            path: path.to_string(),
        }),
        404 => Some(ClientError::NotFound {
            path: path.to_string(),
        }),
        500..=599 => Some(ClientError::Server { status }),
        other => Some(ClientError::Unexpected {
            status: other,
            path: path.to_string(),
        }),
    }
}

/// The `message` of a provider's JSON error body, reduced to one short line
/// of plain text: the one piece of a write's refusal worth showing.
///
/// GitLab sends `{"message": "403 Forbidden - Job is not retryable"}` (and
/// sometimes an object or an array under `message`), GitHub
/// `{"message": "...", "documentation_url": ...}`. Anything else, or nothing,
/// is `None`.
pub fn sanitize_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = value.get("message")?;
    let text = match message {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("; "),
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(k, v)| match v {
                serde_json::Value::String(s) => format!("{k} {s}"),
                serde_json::Value::Array(a) => format!(
                    "{k} {}",
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                _ => k.clone(),
            })
            .collect::<Vec<_>>()
            .join("; "),
        _ => return None,
    };
    let clean: String = text
        .chars()
        .map(|c| {
            if c.is_control() || is_bidi_control(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    let mut short: String = clean.chars().take(200).collect();
    if clean.chars().count() > 200 {
        short.push('…');
    }
    Some(short)
}
