// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! Plain text that is safe to hand to a terminal.
//!
//! Provider metadata is data, not a terminal byte stream. Human-readable
//! shells pass each untrusted value through [`sanitize`] before adding their
//! own line separators; structured output keeps the original value.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

/// ANSI escapes: CSI (`ESC [ ... final`), OSC (`ESC ] ... BEL` or `ESC ] ...
/// ESC \`), the character-set designations (`ESC ( B`), and any other
/// two-byte `ESC x`.
pub(crate) static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[ -/]+[0-~]|\x1b[@-_]?",
    )
    .expect("a valid pattern")
});

/// The Unicode bidirectional formatting characters: embeddings, overrides,
/// isolates, the two marks and Arabic Letter Mark.
pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Invisible formatting that can make two values which compare differently
/// look the same, or change how adjacent characters join.
fn is_unsafe_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200d}'
            | '\u{2060}'..='\u{2065}'
            | '\u{206a}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

fn is_safe(c: char) -> bool {
    c == '\t' || !(c.is_control() || is_bidi_control(c) || is_unsafe_zero_width(c))
}

/// Remove terminal escapes, controls and deceptive Unicode formatting.
///
/// A tab is the one control retained, matching the job-log display. Call this
/// on individual values rather than a completed document: newlines added by a
/// renderer are trusted structure, while newlines inside a value are not.
pub fn sanitize(text: &str) -> Cow<'_, str> {
    let without_escapes = ANSI.replace_all(text, "");
    if without_escapes.chars().all(is_safe) {
        return without_escapes;
    }
    Cow::Owned(without_escapes.chars().filter(|c| is_safe(*c)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sequences_controls_and_invisible_formatting_are_removed() {
        assert_eq!(sanitize("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(
            sanitize("\x1b]8;;https://evil.example\x07link\x1b]8;;\x07"),
            "link"
        );
        assert_eq!(sanitize("\x1b]52;c;Y2xpcGJvYXJk\x07"), "");
        assert_eq!(
            sanitize("a\r\nb\u{0085}c\u{202e}d\u{2069}e\u{200b}f\u{feff}g"),
            "abcdefg"
        );
    }

    #[test]
    fn ordinary_unicode_and_tabs_are_preserved() {
        assert_eq!(sanitize("Déploiement\t東京 🚀"), "Déploiement\t東京 🚀");
    }
}
