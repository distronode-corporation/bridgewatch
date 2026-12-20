// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! A log read for a document rather than the popover: its sections, its
//! styles, and how much of it is kept. Bodies are written in the shapes the
//! GitLab runner and GitHub Actions print; nothing here reaches a network.

use bridgewatch_core::client::log::{self as joblog, LOG_TAIL_LINES, MAX_LINE_CHARS};
use bridgewatch_core::client::{
    LOG_ALL_BYTES, LOG_TAIL_BYTES, LogSection, LogTail, LogView, StyleSpan,
};
use bridgewatch_core::config::Provider;

const GITLAB: &str = "section_start:1:prepare\r\x1b[0K\x1b[36;1mPreparing\x1b[0;m\n\
Using docker\n\
section_end:2:prepare\r\x1b[0K\n\
section_start:3:step_script[collapsed=true]\r\x1b[0K\x1b[32;1mExecuting \"step_script\" stage\x1b[0;m\n\
section_start:4:inner\r\x1b[0K\n\
$ npm test\n\
\x1b[31;1mFAIL\x1b[0m src/a.test.ts\n\
section_end:5:step_script\r\x1b[0K\n\
\x1b[31;1mERROR: Job failed: exit code 1\x1b[0m\n";

const GITHUB: &str = "2026-09-26T12:00:00.1234567Z ##[group]Run npm test\n\
2026-09-26T12:00:00.1234567Z npm test\n\
2026-09-26T12:00:01.1234567Z ##[endgroup]\n\
2026-09-26T12:00:02.1234567Z \x1b[31mError: boom\x1b[0m\n\
2026-09-26T12:00:03.1234567Z ##[group]Post job cleanup.\n\
2026-09-26T12:00:03.1234567Z cleanup\n";

fn section(name: &str, start: usize, end: usize) -> LogSection {
    LogSection {
        name: name.to_string(),
        start,
        end,
    }
}

fn span(start: usize, end: usize) -> StyleSpan {
    StyleSpan {
        start,
        end,
        fg: None,
        bg: None,
        bold: false,
        italic: false,
        underline: false,
    }
}

fn fg(colour: &str, s: StyleSpan) -> StyleSpan {
    StyleSpan {
        fg: Some(colour.to_string()),
        ..s
    }
}

fn bold(s: StyleSpan) -> StyleSpan {
    StyleSpan { bold: true, ..s }
}

fn styled(body: &str, provider: Provider) -> LogTail {
    LogTail::from_view(body, provider, false, &LogView::all().with_styles(true))
}

#[test]
fn gitlab_sections_nest_and_are_named_by_their_header_line() {
    let tail = styled(GITLAB, Provider::Gitlab);
    assert_eq!(
        tail.lines,
        vec![
            "Preparing",
            "Using docker",
            "Executing \"step_script\" stage",
            "$ npm test",
            "FAIL src/a.test.ts",
            "ERROR: Job failed: exit code 1",
        ]
    );
    assert_eq!(
        tail.sections,
        vec![
            section("Preparing", 0, 1),
            section("Executing \"step_script\" stage", 2, 4),
            // Its header line was empty, so the marker names it; the outer
            // section's end closes it too.
            section("inner", 3, 4),
        ]
    );
    assert_eq!(
        tail.styles,
        Some(vec![
            vec![bold(fg("cyan", span(0, 9)))],
            vec![],
            vec![bold(fg("green", span(0, 29)))],
            vec![],
            vec![bold(fg("red", span(0, 4)))],
            vec![bold(fg("red", span(0, 30)))],
        ])
    );
    assert_eq!(tail.omitted, None);
}

#[test]
fn github_groups_are_sections_and_one_left_open_ends_with_the_log() {
    let tail = styled(GITHUB, Provider::Github);
    assert_eq!(
        tail.lines,
        vec![
            "Run npm test",
            "npm test",
            "Error: boom",
            "Post job cleanup.",
            "cleanup"
        ]
    );
    assert_eq!(
        tail.sections,
        vec![
            section("Run npm test", 0, 1),
            section("Post job cleanup.", 3, 4)
        ]
    );
    assert_eq!(tail.styles.unwrap()[2], vec![fg("red", span(0, 11))]);
}

#[test]
fn the_lines_are_the_same_bytes_with_or_without_styles_and_sections() {
    for (body, provider) in [(GITLAB, Provider::Gitlab), (GITHUB, Provider::Github)] {
        let plain = LogTail::from_view(body, provider, false, &LogView::all());
        assert_eq!(plain.lines, styled(body, provider).lines);
        assert_eq!(
            plain.lines,
            joblog::clean(body, provider, false, usize::MAX)
        );
        assert_eq!(plain.styles, None);
    }
}

#[test]
fn the_tray_tail_prints_as_it_did_and_a_section_appears_only_when_there_is_one() {
    let plain = LogTail::from_body("one\ntwo\n", Provider::Gitlab, false, LOG_TAIL_LINES);
    assert_eq!(
        serde_json::to_string(&plain).unwrap(),
        r#"{"lines":["one","two"],"truncated":false}"#
    );
    let mut long = String::new();
    for i in 0..100 {
        long.push_str(&format!("line {i}\n"));
    }
    let tail = LogTail::from_body(&long, Provider::Gitlab, false, LOG_TAIL_LINES);
    assert_eq!(tail.omitted, None, "the tray's JSON gains no field");
    assert_eq!(
        serde_json::to_string(&LogTail::empty()).unwrap(),
        r#"{"lines":[],"truncated":false}"#
    );
    let with = LogTail::from_view(GITHUB, Provider::Github, false, &LogView::tail());
    let json = serde_json::to_value(&with).unwrap();
    assert_eq!(json["sections"][0]["name"], "Run npm test");
    assert!(json.get("styles").is_none() && json.get("omitted").is_none());
}

#[test]
fn a_line_limit_moves_the_sections_and_says_how_many_lines_were_left_out() {
    let tail = LogTail::from_view(GITLAB, Provider::Gitlab, false, &LogView::lines(3));
    assert_eq!(
        tail.lines,
        vec![
            "$ npm test",
            "FAIL src/a.test.ts",
            "ERROR: Job failed: exit code 1"
        ]
    );
    assert_eq!(
        tail.sections,
        vec![
            section("Executing \"step_script\" stage", 0, 1),
            section("inner", 0, 1)
        ]
    );
    assert_eq!(tail.omitted, Some(3));
    let all = LogTail::from_view(GITLAB, Provider::Gitlab, false, &LogView::all());
    assert_eq!(all.omitted, None, "nothing was left out");
}

#[test]
fn sections_with_no_line_or_no_start_are_dropped_and_trailing_blanks_cut_them() {
    let empty = "section_start:1:a\r\x1b[0K\nsection_end:2:a\r\x1b[0K\nafter\n";
    let tail = LogTail::from_view(empty, Provider::Gitlab, false, &LogView::all());
    assert_eq!(
        (tail.lines, tail.sections),
        (vec!["after".to_string()], vec![])
    );

    let orphan = "section_end:1:gone\r\x1b[0K\nline\n";
    let tail = LogTail::from_view(orphan, Provider::Gitlab, false, &LogView::all());
    assert_eq!(tail.sections, vec![]);

    let blanks = "section_start:1:a\r\x1b[0Kfoo\nbar\n\nsection_end:2:a\r\x1b[0K\n\
                  section_start:3:b\r\x1b[0K\n\n";
    let tail = LogTail::from_view(blanks, Provider::Gitlab, false, &LogView::all());
    assert_eq!(tail.lines, vec!["foo", "bar"]);
    assert_eq!(tail.sections, vec![section("foo", 0, 1)]);

    let stray = "2026-09-26T12:00:00.1Z ##[endgroup]\n2026-09-26T12:00:00.1Z x\n";
    let tail = LogTail::from_view(stray, Provider::Github, false, &LogView::all());
    assert_eq!((tail.lines, tail.sections), (vec!["x".to_string()], vec![]));
}

#[test]
fn every_sgr_form_read_and_runs_merged_only_where_the_style_is_the_same() {
    let body = "\x1b[1;3;4;38;5;208;48;2;1;2;3mX\x1b[22;23;24;39;49mY\x1b[91;101mZ\
                \x1b[38;5;250mW\x1b[38;5;9mV\x1b[38;5mU\x1b[38;2;300;0;0mT\x1b[21;2;44;0;7m\
                \x1b[44mS\x1b[0m\n";
    let tail = styled(body, Provider::Gitlab);
    assert_eq!(tail.lines, vec!["XYZWVUTS"]);
    let bright_bg = |s: StyleSpan| StyleSpan {
        bg: Some("bright_red".to_string()),
        ..s
    };
    assert_eq!(
        tail.styles.unwrap()[0],
        vec![
            StyleSpan {
                fg: Some("#ff8700".to_string()),
                bg: Some("#010203".to_string()),
                bold: true,
                italic: true,
                underline: true,
                ..span(0, 1)
            },
            bright_bg(fg("bright_red", span(2, 3))),
            bright_bg(fg("#bcbcbc", span(3, 4))),
            bright_bg(fg("bright_red", span(4, 5))),
            // `38;5` with no colour, and an RGB out of range, unset the colour.
            bright_bg(span(5, 7)),
            StyleSpan {
                bg: Some("blue".to_string()),
                ..span(7, 8)
            },
        ]
    );
}

#[test]
fn a_style_set_before_a_carriage_return_overwrite_styles_what_follows_it() {
    // A progress bar: red and bold set, the line overwritten twice, the reset
    // only in the last text.
    let log = styled(
        "\x1b[31;1mfetch 10%\rfetch 50%\rfetch done\x1b[0m ok\nplain\n",
        Provider::Gitlab,
    );
    assert_eq!(log.lines, ["fetch done ok", "plain"]);
    let styles = log.styles.expect("styles were asked for");
    assert_eq!(styles[0], [bold(fg("red", span(0, 10)))]);
    assert!(styles[1].is_empty());

    // A reset before the `\r` on a later line clears what an earlier one set.
    let log = styled("\x1b[31mred\n\x1b[0mold\rplain\nnext\n", Provider::Gitlab);
    assert_eq!(log.lines, ["red", "plain", "next"]);
    let styles = log.styles.expect("styles were asked for");
    assert_eq!(styles[0], [fg("red", span(0, 3))]);
    assert!(styles[1].is_empty() && styles[2].is_empty());
}

#[test]
fn a_section_a_continued_header_opens_starts_on_the_line_it_joins() {
    let body = "2026-09-26T12:00:00.123456Z 01O prefix\n\
                2026-09-26T12:00:00.123456Z 01O+ section_start:1:s\r\x1b[0KTitle\n\
                2026-09-26T12:00:00.123456Z 01O body\n\
                2026-09-26T12:00:00.123456Z 01O section_end:2:s\r\x1b[0K\n";
    let tail = LogTail::from_view(body, Provider::Gitlab, false, &LogView::all());
    assert_eq!(tail.lines, ["prefixTitle", "body"]);
    assert_eq!(tail.sections, [section("Title", 0, 1)]);

    // A continuation that is only the marker joins nothing: the section
    // starts at the next line, named by its marker.
    let bare = "2026-09-26T12:00:00.123456Z 01O prefix\n\
                2026-09-26T12:00:00.123456Z 01O+ section_start:1:s\r\x1b[0K\n\
                2026-09-26T12:00:00.123456Z 01O body\n\
                2026-09-26T12:00:00.123456Z 01O section_end:2:s\r\x1b[0K\n";
    let tail = LogTail::from_view(bare, Provider::Gitlab, false, &LogView::all());
    assert_eq!(tail.lines, ["prefix", "body"]);
    assert_eq!(tail.sections, [section("s", 1, 1)]);
}

#[test]
fn sections_over_the_same_lines_keep_the_one_opened_first_outside() {
    let body = "section_start:1:outer\r\x1b[0K\n\
                section_start:2:inner\r\x1b[0K\n\
                x\ny\n\
                section_end:3:outer\r\x1b[0K\n";
    let tail = LogTail::from_view(body, Provider::Gitlab, false, &LogView::all());
    assert_eq!(
        tail.sections,
        [section("outer", 0, 1), section("inner", 0, 1)]
    );
}

#[test]
fn many_ends_with_no_open_section_are_answered_without_searching_the_stack() {
    // Each end of a name never opened would otherwise scan every open start.
    let n = 16_000;
    let body = format!(
        "{}x\n{}",
        "section_start:1:open\r\x1b[0K\n".repeat(n),
        "section_end:1:gone\r\x1b[0K\n".repeat(n)
    );
    let started = std::time::Instant::now();
    let tail = LogTail::from_view(&body, Provider::Gitlab, false, &LogView::all());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(tail.lines, ["x"]);
    assert_eq!(tail.sections.len(), n);

    // A second end for a name already closed closes nothing more.
    let twice = "section_start:1:a\r\x1b[0K\nsection_start:2:b\r\x1b[0K\nx\n\
                 section_end:3:b\r\x1b[0K\nsection_end:4:b\r\x1b[0K\ny\n\
                 section_end:5:a\r\x1b[0K\n";
    let tail = LogTail::from_view(twice, Provider::Gitlab, false, &LogView::all());
    assert_eq!(tail.sections, [section("a", 0, 1), section("b", 0, 0)]);
}

#[test]
fn offsets_are_utf16_and_follow_a_cut_a_group_prefix_and_a_continued_line() {
    let wide = styled("\x1b[31m\u{1f600}a\x1b[0m b\n", Provider::Gitlab);
    assert_eq!(wide.styles.unwrap()[0], vec![fg("red", span(0, 3))]);

    let long = format!("\x1b[31m{}\x1b[0m\n", "x".repeat(MAX_LINE_CHARS * 2));
    let cut = styled(&long, Provider::Gitlab);
    assert_eq!(
        cut.styles.unwrap()[0],
        vec![fg("red", span(0, MAX_LINE_CHARS))]
    );

    let group = "##[group]\x1b[1mBold group\x1b[0m\n\x1b[31m##[gr\x1b[0moup]x\n";
    let tail = styled(group, Provider::Github);
    assert_eq!(tail.lines, vec!["Bold group", "x"]);
    assert_eq!(tail.styles.unwrap(), vec![vec![bold(span(0, 10))], vec![]]);

    let continued = "2026-09-26T12:00:00.123456Z 01O \x1b[31mred\n\
                     2026-09-26T12:00:00.123456Z 01O+ more\x1b[0m plain\n";
    let tail = styled(continued, Provider::Gitlab);
    assert_eq!(tail.lines, vec!["redmore plain"]);
    assert_eq!(tail.styles.unwrap()[0], vec![fg("red", span(0, 7))]);
}

#[test]
fn a_view_reads_more_bytes_for_more_lines_within_the_bounds() {
    assert_eq!(
        LogView::tail(),
        LogView {
            max_lines: LOG_TAIL_LINES,
            max_bytes: LOG_TAIL_BYTES,
            styles: false,
            report_omitted: false
        }
    );
    assert_eq!(LogView::lines(0).max_lines, 1);
    assert_eq!(LogView::lines(10).max_bytes, LOG_TAIL_BYTES);
    assert_eq!(LogView::lines(1000).max_bytes, 1000 * 2048);
    assert_eq!(LogView::lines(1_000_000).max_bytes, LOG_ALL_BYTES);
    assert_eq!(LogView::all().max_bytes, LOG_ALL_BYTES);
    assert!(LogView::all().with_styles(true).styles);
}
