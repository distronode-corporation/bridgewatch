// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The `bridgewatch` binary, run as a script would run it.
//!
//! These drive the built executable through `std::process::Command`, because
//! what a script depends on is the process boundary: the exit code, which
//! stream a line lands on, and which arguments clap accepts where. None of that
//! is visible from inside `main`.
//!
//! ⛔ Nothing here touches the network or a keyring. Every verdict is answered
//! from a recorded fixture (`check --fixture`), which resolves no token, and
//! every config file is written to a per-test temp directory. The one exception
//! is the Ctrl-C test, which points an account at a loopback listener of its own
//! that never answers, so a tick is in flight when the signal arrives.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

/// The binary under test, built by cargo for this test target.
fn bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bridgewatch"));
    // A developer's own settings must not leak into what is being asserted.
    cmd.env_remove("BRIDGEWATCH_CONFIG").env_remove("RUST_LOG");
    cmd
}

fn run(cmd: &mut Command) -> Output {
    cmd.output().expect("the binary runs")
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("exited, not signalled")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn example_config() -> PathBuf {
    repo_root().join("examples/distronode.toml")
}

fn fixture(name: &str) -> PathBuf {
    repo_root()
        .join("crates/bridgewatch-core/tests/fixtures")
        .join(name)
}

/// A temp directory unique to one call, removed when dropped.
///
/// A counter as well as the pid: tests in one binary share a pid and run on
/// parallel threads, and a pid-only name is how the notify suite's ledgers
/// once read each other.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bw-cli-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, body).expect("write");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One account, one primary watch on `main`. The fixtures in the core crate
/// carry the placeholder project id 12345678, which is what this names.
const MINIMAL: &str = r#"
[accounts.gitlab]
token = { env = "BRIDGEWATCH_TEST_TOKEN_NEVER_SET" }

[[watches]]
id = "main-push"
account = "gitlab"
project = 12345678
ref = "main"
sources = ["push"]
deploy_markers = ["deploy:origins", "deploy:marketing"]
"#;

/// The same shape with the one watch declared SECONDARY, which is what
/// `--watch` on a rows-only watch is about. Both sources are accepted so that
/// one file answers a scheduled fixture and a pushed one.
const SECONDARY_ONLY: &str = r#"
[accounts.gitlab]
token = { env = "BRIDGEWATCH_TEST_TOKEN_NEVER_SET" }

[[watches]]
id = "hourly"
account = "gitlab"
project = 12345678
ref = "main"
role = "secondary"
sources = ["push", "schedule"]
deploy_markers = ["deploy:origins", "deploy:marketing"]
"#;

// ---------------------------------------------------------------------------
// Exit codes
// ---------------------------------------------------------------------------

/// Each verdict has its own exit code, and the recorded fixtures cover every
/// one of them. The mapping is the documented table in `--help`.
#[test]
fn check_exits_with_the_verdict_code() {
    for (name, expected) in [
        ("4cfaced9-deployed", 0),
        ("synth-dead-bridge", 1),
        ("ca41ab28-deployed-with-failure", 2),
        ("synth-parent-gate", 3),
    ] {
        let out = run(bin()
            .arg("--config")
            .arg(example_config())
            .args(["check", "--fixture"])
            .arg(fixture(name)));
        assert_eq!(
            code(&out),
            expected,
            "{name}: stdout {} stderr {}",
            stdout(&out),
            stderr(&out)
        );
    }
}

/// A job's or a trigger's name is whatever its author typed. The table prints
/// it on one line and without what a terminal would act on, and `--json` gives
/// it as it is.
#[test]
fn a_name_with_an_escape_in_it_does_not_reach_the_terminal() {
    let dir = TempDir::new("escape");
    for entry in std::fs::read_dir(fixture("4cfaced9-deployed")).unwrap() {
        let entry = entry.unwrap();
        let text = std::fs::read_to_string(entry.path()).unwrap();
        let named = r"trigger:\u001b]0;x\u0007web\u202esite\n      failures: none\u2028x";
        dir.write(
            entry.file_name().to_str().unwrap(),
            &text.replace("trigger:website", named),
        );
    }
    let check = |json: &[&str]| {
        stdout(&run(bin()
            .arg("--config")
            .arg(example_config())
            .arg("check")
            .args(json)
            .arg("--fixture")
            .arg(&dir.0)))
    };
    let table = check(&[]);
    assert!(
        table.contains("\n      trigger:]0;xwebsite       failures: none x "),
        "{table:?}"
    );
    assert!(
        !table.contains(['\u{1b}', '\u{7}', '\u{202e}', '\u{2028}']),
        "{table:?}"
    );
    assert!(
        check(&["--json"]).contains(r"trigger:\u001b]0;x\u0007web"),
        "the JSON keeps the name"
    );
}

/// ⛔ `unknown` is its own code, distinct from every verdict AND every error.
/// A script has to be able to tell "could not see" from "saw green" and from
/// "the command line was wrong".
#[test]
fn a_watch_that_sees_nothing_exits_unknown() {
    let dir = TempDir::new("unknown");
    let config = dir.write(
        "config.toml",
        &MINIMAL.replace(r#"ref = "main""#, r#"ref = "no-such-branch""#),
    );
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["check", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(
        code(&out),
        4,
        "stdout {} stderr {}",
        stdout(&out),
        stderr(&out)
    );

    // The same answer as JSON, so the code is checkably the icon state's.
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["check", "--json", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(code(&out), 4);
    let snapshot: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON on stdout");
    assert_eq!(snapshot["icon_state"], "unknown", "{snapshot}");
}

/// ⛔ Naming a watch makes the watches NAMED the subject of the question.
/// Folding primary watches only (which is right for the tray, where a
/// secondary watch is rows and never a colour) meant `check --watch <a
/// secondary watch>` printed `icon: unknown` and exited 4, "could not see",
/// over a verdict it had read perfectly well. A failed schedule never reached
/// exit 1.
#[test]
fn a_secondary_only_selection_exits_with_the_verdict_it_read() {
    let dir = TempDir::new("secondary");
    let config = dir.write("config.toml", SECONDARY_ONLY);

    for (name, expected, icon) in [
        ("schedule-hourly-failed", 1, "failed"),
        ("04eff5c5-docs-only", 0, "succeeded_no_deploy"),
    ] {
        let out = run(bin()
            .arg("--config")
            .arg(&config)
            .args(["check", "--watch", "hourly", "--fixture"])
            .arg(fixture(name)));
        assert_eq!(
            code(&out),
            expected,
            "{name}: stdout {} stderr {}",
            stdout(&out),
            stderr(&out)
        );
        // The printed line, the JSON and the code all read the same field, and
        // this is what holds them to it.
        assert!(
            stdout(&out).starts_with(&format!("icon: {icon}\n")),
            "{name}: {}",
            stdout(&out)
        );

        let out = run(bin()
            .arg("--config")
            .arg(&config)
            .args(["check", "--watch", "hourly", "--json", "--fixture"])
            .arg(fixture(name)));
        assert_eq!(code(&out), expected, "{name} as JSON");
        let snapshot: serde_json::Value =
            serde_json::from_str(&stdout(&out)).expect("JSON on stdout");
        assert_eq!(snapshot["icon_state"], icon, "{name}: {snapshot}");
    }
}

/// A selection that still holds a primary watch keeps the tray's rule: a
/// secondary watch cannot outvote a primary one merely by being asked for
/// alongside it. The fixture is a green push and a red schedule in one list.
#[test]
fn a_selection_holding_a_primary_watch_still_follows_the_primaries() {
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args([
            "check",
            "--watch",
            "hourly",
            "--watch",
            "main-push",
            "--fixture",
        ])
        .arg(fixture("mixed-primary-green-secondary-red")));
    assert_eq!(code(&out), 0, "stdout {}", stdout(&out));
    assert!(
        stdout(&out).starts_with("icon: deployed\n"),
        "{}",
        stdout(&out)
    );
}

/// ⛔ With no `--watch` the rule is unchanged: primaries only. The same fixture
/// that exits 1 when the schedule is NAMED exits 4 when it is not, because
/// nothing asked about the schedule and no push has been looked at.
#[test]
fn no_watch_filter_leaves_the_primary_rule_alone() {
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["check", "--fixture"])
        .arg(fixture("schedule-hourly-failed")));
    assert_eq!(code(&out), 4, "stdout {}", stdout(&out));
    assert!(
        stdout(&out).starts_with("icon: unknown\n"),
        "{}",
        stdout(&out)
    );

    // Named, the same watch in the same file is 1.
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["check", "--watch", "hourly", "--fixture"])
        .arg(fixture("schedule-hourly-failed")));
    assert_eq!(code(&out), 1, "stdout {}", stdout(&out));
}

/// ⛔ And the code the fix must NOT swallow: a selection that read nothing is
/// still `unknown`. "Could not see" has to stay distinguishable from "saw
/// green", which is the whole reason 4 exists.
#[test]
fn a_selection_that_read_nothing_is_still_unknown() {
    let dir = TempDir::new("secondary-blind");
    let config = dir.write(
        "config.toml",
        &SECONDARY_ONLY.replace(r#"ref = "main""#, r#"ref = "no-such-branch""#),
    );
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["check", "--watch", "hourly", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(code(&out), 4, "stdout {}", stdout(&out));
}

/// `watch` takes the same selection rule as `check`, because a script that can
/// poll for a schedule needs the same answer the one-shot gives it.
#[test]
fn watch_applies_the_selection_rule_too() {
    let dir = TempDir::new("secondary-watch");
    let config = dir.write("config.toml", SECONDARY_ONLY);
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["watch", "--ticks", "1", "--watch", "hourly", "--fixture"])
        .arg(fixture("schedule-hourly-failed")));
    assert_eq!(code(&out), 1, "stderr {}", stderr(&out));
    assert!(stdout(&out).contains("failed"), "{}", stdout(&out));
}

/// `watch --ticks N` ends with the same code `check` would give.
#[test]
fn watch_with_a_tick_limit_exits_with_the_verdict_code() {
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["watch", "--ticks", "1", "--fixture"])
        .arg(fixture("ca41ab28-deployed-with-failure")));
    assert_eq!(code(&out), 2, "stderr {}", stderr(&out));
    assert!(!stdout(&out).trim().is_empty(), "one line per change");
}

/// ⛔ `watch --json` is one JSON object per line, notifications included. They
/// were printed as `notify [..]` text between the snapshots, so `watch --json
/// | jq -c .` died on the first one.
///
/// A notification needs a CHANGE after the first tick, which only baselines,
/// so the fixture starts with an empty pipeline list (a genuine baseline: no
/// error, nothing matched) and the real list is put back once the first line
/// is out. The transport reads its files on every request, and the watch
/// polls once a second, so the second tick sees a new deployed pipeline.
#[test]
fn watch_json_prints_notifications_as_json_too() {
    use std::io::BufRead;

    let dir = TempDir::new("watch-json");
    let fx = dir.0.join("fx");
    std::fs::create_dir_all(&fx).unwrap();
    for entry in std::fs::read_dir(fixture("4cfaced9-deployed")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), fx.join(entry.file_name())).unwrap();
    }
    let list = std::fs::read_to_string(fx.join("list.json")).unwrap();
    std::fs::write(fx.join("list.json"), "[]\n").unwrap();
    let config = dir.write(
        "config.toml",
        &format!("{MINIMAL}poll = {{ live_secs = 1, idle_secs = 1 }}\n"),
    );

    let mut child = bin()
        .arg("--config")
        .arg(&config)
        .args(["watch", "--json", "--ticks", "2", "--fixture"])
        .arg(&fx)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the binary runs");
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().expect("a first line").unwrap();
    std::fs::write(fx.join("list.json"), list).unwrap();
    let mut all = vec![first];
    all.extend(lines.map(Result::unwrap));
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "{all:#?}");

    let parsed: Vec<serde_json::Value> = all
        .iter()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}")))
        .collect();
    let notes: Vec<&serde_json::Value> = parsed.iter().filter_map(|v| v.get("notify")).collect();
    assert_eq!(notes.len(), 1, "{all:#?}");
    assert_eq!(notes[0]["kind"], "deployed", "{all:#?}");
    assert_eq!(notes[0]["watch"], "main-push", "{all:#?}");
    assert_eq!(notes[0]["pipeline_id"], 2856963900u64, "{all:#?}");
    // A snapshot names each account's own origins, for a reader that opens links.
    let snapshot = parsed.iter().find(|v| v.get("icon_state").is_some());
    assert_eq!(
        snapshot.expect("a snapshot")["origins"],
        serde_json::json!({ "gitlab": ["https://gitlab.com"] })
    );
    assert!(
        parsed.iter().any(|v| v.get("icon_state").is_some()),
        "the snapshots are still there: {all:#?}"
    );
}

/// ⛔ A usage error is 64, never 2: clap's own code for it is 2, which is
/// also `deployed_with_failure`.
#[test]
fn a_usage_error_is_not_a_verdict() {
    let out = run(bin().arg("no-such-subcommand"));
    assert_eq!(code(&out), 64, "{}", stderr(&out));

    let out = run(bin().args(["check", "--no-such-flag"]));
    assert_eq!(code(&out), 64);

    // A watch id that is not in the file is the command line's fault, not the
    // file's, and not a verdict.
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["check", "--watch", "nope", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(code(&out), 64);
    assert!(
        stderr(&out).contains("no watch with id"),
        "{}",
        stderr(&out)
    );
}

/// A configuration that cannot be used is 78, never 1 (`failed`).
#[test]
fn a_config_that_cannot_be_used_is_not_a_verdict() {
    let dir = TempDir::new("badconfig");
    let missing = dir.0.join("absent.toml");
    let out = run(bin()
        .arg("--config")
        .arg(&missing)
        .args(["check", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(code(&out), 78, "{}", stderr(&out));

    let invalid = dir.write(
        "invalid.toml",
        &MINIMAL.replace(r#"account = "gitlab""#, r#"account = "elsewhere""#),
    );
    let out = run(bin()
        .arg("--config")
        .arg(&invalid)
        .args(["check", "--fixture"])
        .arg(fixture("4cfaced9-deployed")));
    assert_eq!(code(&out), 78, "{}", stderr(&out));
}

/// `--help` and `--version` are successes, on stdout.
#[test]
fn help_and_version_exit_zero_and_help_documents_every_code() {
    let out = run(bin().arg("--help"));
    assert_eq!(code(&out), 0);
    let help = stdout(&out);
    assert!(help.contains("Exit codes:"), "{help}");
    for code in ["0 ", "1 ", "2 ", "3 ", "4 ", "64 ", "70 ", "78 "] {
        assert!(
            help.lines().any(|l| l.trim_start().starts_with(code)),
            "exit code {code}is not documented in --help:\n{help}"
        );
    }
    assert!(help.contains("unknown"), "{help}");
    // The one-line description names both providers, not GitLab alone.
    let first = help.lines().next().unwrap_or_default();
    assert!(first.contains("GitLab CI and GitHub Actions"), "{first}");

    let out = run(bin().arg("--version"));
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).starts_with("bridgewatch "), "{}", stdout(&out));
}

// ---------------------------------------------------------------------------
// config path
// ---------------------------------------------------------------------------

/// ⛔ H18. `--config` is global: before the subcommand (the order the README
/// shows), after it, and on subcommands that read no file at all.
#[test]
fn config_path_honours_config_in_either_position() {
    let target = "/tmp/somewhere/bridgewatch.toml";
    for args in [
        vec!["--config", target, "config", "path"],
        vec!["config", "path", "--config", target],
        vec!["config", "--config", target, "path"],
        vec!["-c", target, "config", "path"],
    ] {
        let out = run(bin().args(&args));
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert_eq!(stdout(&out).trim(), target, "{args:?}");
    }
}

/// The environment variable is read when there is no flag, and the flag wins
/// over it.
#[test]
fn config_path_reads_the_environment_and_the_flag_wins() {
    let out = run(bin()
        .env("BRIDGEWATCH_CONFIG", "/tmp/from-env.toml")
        .args(["config", "path"]));
    assert_eq!(code(&out), 0);
    assert_eq!(stdout(&out).trim(), "/tmp/from-env.toml");

    let out = run(bin().env("BRIDGEWATCH_CONFIG", "/tmp/from-env.toml").args([
        "config",
        "path",
        "--config",
        "/tmp/from-flag.toml",
    ]));
    assert_eq!(stdout(&out).trim(), "/tmp/from-flag.toml");
}

/// ⛔ H18. `BRIDGEWATCH_CONFIG=""` is "unset", as it is in the app. clap read
/// it as an empty path and refused it with a usage error.
#[test]
fn an_empty_config_variable_counts_as_unset() {
    let unset = run(bin().args(["config", "path"]));
    let empty = run(bin().env("BRIDGEWATCH_CONFIG", "").args(["config", "path"]));
    assert_eq!(code(&empty), 0, "{}", stderr(&empty));
    assert_eq!(stdout(&empty), stdout(&unset));
    assert!(stdout(&unset).trim().ends_with("config.toml"));
}

// ---------------------------------------------------------------------------
// config validate
// ---------------------------------------------------------------------------

/// The shipped example validates, and says what it found.
#[test]
fn config_validate_accepts_the_example() {
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["config", "validate"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains(": ok ("), "{}", stdout(&out));
}

/// The shipped GitHub example validates with no error and exactly the one
/// warning its own comment explains.
#[test]
fn config_validate_accepts_the_github_example() {
    let out = run(bin()
        .arg("--config")
        .arg(repo_root().join("examples/github.toml"))
        .args(["config", "validate"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains(": ok (1 account(s), 2 watch(es), 1 warning(s))"),
        "{}",
        stdout(&out)
    );
    let err = stderr(&out);
    let warnings: Vec<&str> = err.lines().filter(|l| l.starts_with("warning:")).collect();
    assert_eq!(warnings.len(), 1, "{err}");
    assert!(warnings[0].contains("watches.0.deploy_markers"), "{err}");
    assert!(!err.contains("error:"), "{err}");
}

/// ⛔ M16. A TOML syntax error is reported as `path:line:col`, on stderr, and
/// exits 78.
#[test]
fn config_validate_puts_a_syntax_error_at_its_line_and_column() {
    let dir = TempDir::new("syntax");
    let path = dir.write(
        "config.toml",
        "[accounts.gl]\ntoken = { env = \"T\" }\nbase_url = \n",
    );
    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["config", "validate"]));
    assert_eq!(code(&out), 78);
    let err = stderr(&out);
    assert!(
        err.contains(&format!("{}:3:", path.display())),
        "no line:col for the syntax error: {err}"
    );
}

/// ⛔ M16. An unknown key is a warning with its line, and does not fail the
/// file.
#[test]
fn config_validate_puts_an_unknown_key_at_its_line() {
    let dir = TempDir::new("unknownkey");
    let path = dir.write(
        "config.toml",
        &MINIMAL.replacen(
            "[accounts.gitlab]\n",
            "[accounts.gitlab]\ncolour = \"red\"\n",
            1,
        ),
    );
    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["config", "validate"]));
    assert_eq!(
        code(&out),
        0,
        "a warning is not a failure: {}",
        stderr(&out)
    );
    let err = stderr(&out);
    // Line 3: the constant opens with a newline, then the table header.
    assert!(
        err.contains(&format!("warning: {}:3:", path.display())) && err.contains("colour"),
        "no line:col for the unknown key: {err}"
    );
    assert!(stdout(&out).contains("1 warning(s)"), "{}", stdout(&out));
}

/// Every error in a file that does not validate is printed, each with its
/// position, and the file exits 78.
#[test]
fn config_validate_reports_every_error_with_a_position() {
    let dir = TempDir::new("invalid");
    let path = dir.write(
        "config.toml",
        &MINIMAL
            .replace(r#"account = "gitlab""#, r#"account = "elsewhere""#)
            .replace(r#"ref = "main""#, r#"ref = "re:[unclosed""#),
    );
    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["config", "validate"]));
    assert_eq!(code(&out), 78);
    let err = stderr(&out);
    let located: Vec<&str> = err
        .lines()
        .filter(|l| l.starts_with(&format!("error: {}:", path.display())))
        .collect();
    assert!(located.len() >= 2, "both errors, each located: {err}");
    assert!(err.contains("watches.0.account"), "{err}");
    assert!(err.contains("watches.0.ref"), "{err}");
}

/// `config validate --json` carries the same verdicts for an editor: every
/// problem with its severity, key and 1-based position, on stdout, with the
/// same exit codes. Nothing goes to stderr.
#[test]
fn config_validate_json_lists_every_problem_with_its_position() {
    let dir = TempDir::new("validatejson");
    let validate = |path: &std::path::Path| {
        let out = run(bin()
            .arg("--config")
            .arg(path)
            .args(["config", "validate", "--json"]));
        assert_eq!(stderr(&out), "", "the verdict is the JSON alone");
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON");
        assert_eq!(v["path"], path.display().to_string());
        (code(&out), v)
    };

    // A warning: ok, exit 0, the unknown key at line 3.
    let warned = dir.write(
        "warned.toml",
        &MINIMAL.replacen(
            "[accounts.gitlab]\n",
            "[accounts.gitlab]\ncolour = \"red\"\n",
            1,
        ),
    );
    let (exit, v) = validate(&warned);
    assert_eq!(exit, 0);
    assert_eq!(v["ok"], true);
    let problems = v["problems"].as_array().expect("problems");
    assert_eq!(problems.len(), 1, "{v}");
    assert_eq!(problems[0]["severity"], "warning");
    assert_eq!(problems[0]["line"], 3);
    assert!(problems[0]["column"].as_u64().expect("column") >= 1);
    assert!(
        problems[0]["path"]
            .as_str()
            .expect("key")
            .contains("colour"),
        "{v}"
    );

    // Two errors: not ok, exit 78, each located.
    let invalid = dir.write(
        "invalid.toml",
        &MINIMAL
            .replace(r#"account = "gitlab""#, r#"account = "elsewhere""#)
            .replace(r#"ref = "main""#, r#"ref = "re:[unclosed""#),
    );
    let (exit, v) = validate(&invalid);
    assert_eq!(exit, 78);
    assert_eq!(v["ok"], false);
    let errors: Vec<&serde_json::Value> = v["problems"]
        .as_array()
        .expect("problems")
        .iter()
        .filter(|p| p["severity"] == "error")
        .collect();
    assert!(errors.len() >= 2, "{v}");
    for key in ["watches.0.account", "watches.0.ref"] {
        let p = errors
            .iter()
            .find(|p| p["path"] == key)
            .unwrap_or_else(|| panic!("{key}: {v}"));
        assert!(p["line"].as_u64().expect("line") >= 1, "{v}");
    }

    // A syntax error: one problem, no key, at line 3.
    let broken = dir.write(
        "broken.toml",
        "[accounts.gl]\ntoken = { env = \"T\" }\nbase_url = \n",
    );
    let (exit, v) = validate(&broken);
    assert_eq!(exit, 78);
    assert_eq!(v["ok"], false);
    assert_eq!(v["problems"][0]["severity"], "error");
    assert_eq!(v["problems"][0]["path"], "");
    assert_eq!(v["problems"][0]["line"], 3);

    // No file at all: not ok, the reason, and no position.
    let missing = dir.0.join("missing.toml");
    let (exit, v) = validate(&missing);
    assert_eq!(exit, 78);
    assert_eq!(v["ok"], false);
    assert_eq!(v["problems"].as_array().map(Vec::len), Some(1));
    assert!(v["problems"][0]["line"].is_null(), "{v}");
    assert!(v["problems"][0]["column"].is_null(), "{v}");
}

// ---------------------------------------------------------------------------
// config schema
// ---------------------------------------------------------------------------

/// The schema is JSON Schema, needs no config file, and accepts `--config`
/// anyway (H18: it used to be rejected there).
#[test]
fn config_schema_prints_a_json_schema_without_a_config_file() {
    let dir = TempDir::new("schema");
    for args in [
        vec!["config".to_string(), "schema".to_string()],
        vec![
            "--config".to_string(),
            dir.0.join("absent.toml").display().to_string(),
            "config".to_string(),
            "schema".to_string(),
        ],
    ] {
        let out = run(bin().args(&args));
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        let schema: serde_json::Value =
            serde_json::from_str(&stdout(&out)).expect("the schema is JSON");
        assert!(
            schema["$schema"]
                .as_str()
                .is_some_and(|s| s.contains("json-schema")),
            "{schema}"
        );
        for key in ["accounts", "watches", "icon", "log"] {
            assert!(
                schema["properties"].get(key).is_some(),
                "the schema describes `{key}`"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// fixture scrub
// ---------------------------------------------------------------------------

/// ⛔ M26. `fixture scrub --check` is a gate that READS: 0 on a clean fixture,
/// 1 on a dirty one, and the dirty file is left byte for byte as it was.
#[test]
fn fixture_scrub_check_gates_without_writing() {
    let dir = TempDir::new("scrub");
    let clean = dir.0.join("clean");
    std::fs::create_dir_all(&clean).unwrap();
    for entry in std::fs::read_dir(fixture("4cfaced9-deployed")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), clean.join(entry.file_name())).unwrap();
    }
    let out = run(bin().args(["fixture", "scrub", "--check"]).arg(&clean));
    assert_eq!(
        code(&out),
        0,
        "a committed fixture is clean: {}",
        stdout(&out)
    );

    let dirty = dir.0.join("dirty");
    std::fs::create_dir_all(&dirty).unwrap();
    let raw = "[\n  {\n    \"id\": 1,\n    \"name\": \"x\",\n    \"user\": { \"name\": \"A Person\" }\n  }\n]\n";
    let jobs = dirty.join("jobs.json");
    std::fs::write(&jobs, raw).unwrap();
    let out = run(bin().args(["fixture", "scrub", "--check"]).arg(&dirty));
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    assert!(stdout(&out).contains("would scrub"), "{}", stdout(&out));
    assert_eq!(
        std::fs::read_to_string(&jobs).unwrap(),
        raw,
        "--check wrote"
    );

    // And a path that is not a directory is the command line's fault.
    let out = run(bin().args(["fixture", "scrub", "--check"]).arg(&jobs));
    assert_eq!(code(&out), 64);
}

/// ⛔ A directory with no recording in it is refused (64), with or without
/// `--check`. The scrub reads only a directory's own files, so `--check` on
/// the fixtures ROOT examined nothing and exited 0 while a fixture one level
/// down held a name, and an empty directory or a typo passed the same way.
#[test]
fn fixture_scrub_refuses_a_directory_with_no_recordings() {
    let dir = TempDir::new("scrub-empty");
    let root = dir.0.join("root");
    let dirty = root.join("dirty");
    std::fs::create_dir_all(&dirty).unwrap();
    let raw = "[\n  {\n    \"id\": 1,\n    \"user\": { \"email\": \"a@example.com\" }\n  }\n]\n";
    std::fs::write(dirty.join("jobs.json"), raw).unwrap();
    // Not a recording: the scrub would skip it, so it must not count either.
    std::fs::write(root.join("expected.json"), "{}\n").unwrap();

    for check in [true, false] {
        let mut cmd = bin();
        cmd.args(["fixture", "scrub"]);
        if check {
            cmd.arg("--check");
        }
        let out = run(cmd.arg(&root));
        assert_eq!(code(&out), 64, "check={check}: {}", stdout(&out));
        assert!(
            stderr(&out).contains("holds no recorded files"),
            "{}",
            stderr(&out)
        );
    }
    assert_eq!(
        std::fs::read_to_string(dirty.join("jobs.json")).unwrap(),
        raw,
        "nothing below the refused directory was touched"
    );

    // Refused before anything is written, even when an earlier argument is a
    // real fixture.
    let out = run(bin()
        .args(["fixture", "scrub"])
        .arg(&dirty)
        .arg(dir.0.join("root")));
    assert_eq!(code(&out), 64, "{}", stdout(&out));
    assert_eq!(
        std::fs::read_to_string(dirty.join("jobs.json")).unwrap(),
        raw,
        "the first directory was scrubbed before the second was refused"
    );

    // The fixture itself, named directly, is still a gate that fails.
    let out = run(bin().args(["fixture", "scrub", "--check"]).arg(&dirty));
    assert_eq!(code(&out), 1, "{}", stdout(&out));
}

/// ⛔ An `--account` the file does not contain is a usage error (64), as it is
/// for log, retry, play and auth; it was 70. So is an account with no watch to
/// take a project from. Both are refused before any token is read.
#[test]
fn fixture_record_on_an_unknown_account_is_a_usage_error() {
    let dir = TempDir::new("record-unknown");
    let path = dir.write(
        "config.toml",
        &format!(
            "{MINIMAL}\n[accounts.spare]\ntoken = {{ env = \"BW_TEST_TOKEN_THAT_IS_NEVER_SET\" }}\n"
        ),
    );
    let out = run(bin()
        .args(["--config"])
        .arg(&path)
        .args(["fixture", "record", "1", "--account", "nope"])
        .current_dir(&dir.0));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("no account named \"nope\""),
        "{}",
        stderr(&out)
    );

    let out = run(bin()
        .env_remove("BW_TEST_TOKEN_THAT_IS_NEVER_SET")
        .args(["--config"])
        .arg(&path)
        .args(["fixture", "record", "1", "--account", "spare"])
        .current_dir(&dir.0));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("pass --project"), "{}", stderr(&out));
    assert!(!dir.0.join("1").exists(), "a fixture directory was created");
}

/// ⛔ H18. `fixture record` takes no required `--out`; the README runs it as
/// `bridgewatch fixture record <id>`. Checked at the parser only (`--help`),
/// because recording needs the network.
#[test]
fn fixture_record_does_not_require_out() {
    let out = run(bin().args(["fixture", "record", "--help"]));
    assert_eq!(code(&out), 0);
    let help = stdout(&out);
    let usage = help
        .lines()
        .find(|l| l.starts_with("Usage:"))
        .expect("a usage line");
    assert!(
        !usage.contains("--out"),
        "--out is optional, so the usage line must not demand it: {usage}"
    );
}

// ---------------------------------------------------------------------------
// init
// ---------------------------------------------------------------------------

/// From flags to a config that loads, printed and never written.
#[test]
fn init_prints_a_config_that_validates_and_writes_nothing() {
    let dir = TempDir::new("init-new");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "https://gitlab.com/group/app",
        "--glab",
        "--deploy-marker",
        "deploy:production",
        "--schedule",
        "--preflight",
        "pf/*",
        "--live-secs",
        "5",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!path.exists(), "init prints; it never writes");
    let text = stdout(&out);
    assert!(
        text.contains("service = \"glab:gitlab.com:token\""),
        "{text}"
    );
    assert!(text.contains("id = \"app-main\""), "{text}");
    assert!(text.contains("id = \"app-main-schedule\""), "{text}");
    // A GitLab schedule watch still dives only when something failed.
    assert!(text.contains("only_when = \"failed\""), "{text}");
    assert!(stderr(&out).contains("nothing written"), "{}", stderr(&out));

    // What it printed is a config the validator accepts.
    let written = dir.write("printed.toml", &text);
    let check = run(bin()
        .args(["--config"])
        .arg(&written)
        .args(["config", "validate"]));
    assert_eq!(code(&check), 0, "{}", stderr(&check));
}

/// A URL pasted from a GitLab served under a path names the project below it.
#[test]
fn init_takes_a_project_url_below_the_base_url_s_path() {
    let dir = TempDir::new("init-prefix");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--base-url",
        "https://gitlab.example.com/gitlab",
        "--project",
        "https://gitlab.example.com/gitlab/acme/app",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("project = \"acme/app\""), "{text}");
}

/// With no token flag, github.com and gitlab.com sign in (the wizard's
/// preselection too), and the next step is printed: the exact `auth login`
/// command for the account written. The file it prints validates.
#[test]
fn init_signs_in_by_default_on_the_hosted_instances_and_says_what_is_next() {
    let dir = TempDir::new("init-oauth-default");
    let path = dir.0.join("config.toml");
    for (provider, project, account) in [
        ("github", "owner/repo", "github"),
        ("gitlab", "group/app", "gitlab"),
    ] {
        let out = run(bin().args(["--config"]).arg(&path).args([
            "init",
            "--provider",
            provider,
            "--project",
            project,
        ]));
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        assert!(!path.exists(), "init prints; it never writes");
        let text = stdout(&out);
        assert!(text.contains("token = { oauth = true }"), "{text}");
        assert!(!text.contains("own = true"), "{text}");
        let err = stderr(&out);
        assert!(
            err.contains(&format!(
                "then sign in: bridgewatch --config {} auth login --account {account}",
                path.display()
            )),
            "{err}"
        );
        assert!(err.contains(&path.display().to_string()), "{err}");

        let written = dir.write("printed.toml", &text);
        let check = run(bin()
            .args(["--config"])
            .arg(&written)
            .args(["config", "validate"]));
        assert_eq!(code(&check), 0, "{}", stderr(&check));
    }
}

/// Where this build has no built-in application (a self-managed GitLab,
/// GitHub Enterprise), no flag keeps bridgewatch's own entry, as before, and
/// there is no sign-in step to print.
#[test]
fn init_keeps_its_own_entry_by_default_where_sign_in_needs_a_client_id() {
    let dir = TempDir::new("init-own-default");
    let path = dir.0.join("config.toml");
    for (provider, base_url) in [
        ("gitlab", "https://gitlab.example.com"),
        ("github", "https://ghe.example.com"),
    ] {
        let out = run(bin().args(["--config"]).arg(&path).args([
            "init",
            "--provider",
            provider,
            "--base-url",
            base_url,
            "--project",
            "group/app",
        ]));
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        let text = stdout(&out);
        assert!(text.contains("token = { own = true }"), "{text}");
        assert!(!stderr(&out).contains("auth login"), "{}", stderr(&out));
    }
}

/// With no token flag, an account the file already has keeps its token
/// source (as a re-run of the wizard does) and no sign-in step is printed; a
/// new account in the same file takes the default; an explicit flag still
/// changes an existing account's source.
#[test]
fn init_keeps_an_existing_accounts_token_source_unless_a_flag_says_otherwise() {
    let dir = TempDir::new("init-keep-token");
    let path = dir.write(
        "config.toml",
        "[accounts.gitlab]\ntoken = { env = \"MY_GITLAB_TOKEN\" }\n\n\
         [[watches]]\nid = \"main\"\naccount = \"gitlab\"\nproject = \"group/app\"\n\
         deploy_markers = [\"deploy\"]\n",
    );
    let original = std::fs::read_to_string(&path).unwrap();

    // Existing account, no flag: its source is kept, nothing else to do.
    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["init", "--project", "group/other"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("token = { env = \"MY_GITLAB_TOKEN\" }"),
        "{text}"
    );
    assert!(!text.contains("oauth"), "{text}");
    assert!(!stderr(&out).contains("auth login"), "{}", stderr(&out));

    // A new account in the same file takes the default for its host.
    let out = run(bin().arg("--config").arg(&path).args([
        "init",
        "--provider",
        "github",
        "--project",
        "owner/repo",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("token = { env = \"MY_GITLAB_TOKEN\" }"),
        "{text}"
    );
    assert!(text.contains("[accounts.github]"), "{text}");
    let github = text.split("[accounts.github]").nth(1).unwrap();
    assert!(github.contains("token = { oauth = true }"), "{text}");
    assert!(
        stderr(&out).contains("auth login --account github"),
        "{}",
        stderr(&out)
    );

    // An explicit flag still changes the existing account's source.
    let out =
        run(bin()
            .arg("--config")
            .arg(&path)
            .args(["init", "--project", "group/other", "--oauth"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("token = { oauth = true }"), "{text}");
    assert!(!text.contains("MY_GITLAB_TOKEN"), "{text}");
    assert!(
        stderr(&out).contains("auth login --account gitlab"),
        "{}",
        stderr(&out)
    );

    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original,
        "disk untouched"
    );
}

/// The printed next step never suggests redirecting onto the config itself,
/// and names `--config` only when it was given.
#[test]
fn init_next_step_says_never_to_redirect_onto_the_config_and_carries_config() {
    let dir = TempDir::new("init-next-step");
    let path = dir.0.join("config.toml");
    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["init", "--project", "group/app"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("write this output to a new file"), "{err}");
    assert!(err.contains("never redirect it onto that file"), "{err}");
    assert!(
        err.contains(&format!(
            "bridgewatch --config {} auth login --account gitlab",
            path.display()
        )),
        "{err}"
    );

    // Without --config (the default path, here pointed at by the variable),
    // the command is the plain one.
    let out = run(bin()
        .env("BRIDGEWATCH_CONFIG", &path)
        .args(["init", "--project", "group/app"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("then sign in: bridgewatch auth login --account gitlab"),
        "{}",
        stderr(&out)
    );
}

/// The printed next step is a command the shell reads back as written: an
/// account name with a space is quoted, as the config path is.
#[test]
fn init_next_step_quotes_an_account_name_with_a_space() {
    let dir = TempDir::new("init-next-step-space");
    let path = dir.0.join("config.toml");
    let out = run(bin().arg("--config").arg(&path).args([
        "init",
        "--account",
        "my team",
        "--project",
        "group/app",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("auth login --account 'my team'"), "{err}");
}

/// ⛔ A token source never crosses hosts. Moving an account to another
/// instance with an explicit --account takes the new host's default, in both
/// directions; without --account, init refuses to repoint it at all and says
/// how to proceed.
#[test]
fn init_never_carries_a_token_source_to_another_host() {
    let dir = TempDir::new("init-cross-host");
    let lab = dir.write(
        "lab.toml",
        "[accounts.gitlab]\ntoken = { keyring = { service = \"glab:gitlab.com:token\", user = \"\" } }\n",
    );
    let ghe = dir.write(
        "ghe.toml",
        "[accounts.ghe]\nprovider = \"github\"\nbase_url = \"https://ghe.acme.com\"\n\
         api_path = \"/api/v3\"\ntoken = { oauth = { client_id = \"Iv1.ghe0000000000\" } }\n",
    );

    // gitlab.com -> self-managed, named explicitly: the new host's default.
    let out = run(bin().arg("--config").arg(&lab).args([
        "init",
        "--base-url",
        "https://gitlab.acme.com",
        "--account",
        "gitlab",
        "--project",
        "team/app",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(!text.contains("glab:gitlab.com:token"), "{text}");
    assert!(text.contains("token = { own = true }"), "{text}");
    // The account used glab's item on the old server, so it had no own token
    // there to keep (and its store is not read): init says what to do next.
    // The own-to-own move, which ties a 1.x token to the old server first,
    // is `init_repoint` in main.rs, against a store in memory.
    assert!(
        stderr(&out).contains(
            "note: this moves the account from https://gitlab.com to https://gitlab.acme.com. \
             It reads its own stored token from now on: save a token for the new server"
        ),
        "{}",
        stderr(&out)
    );

    // Enterprise -> github.com, named explicitly: the built-in sign-in, not
    // the Enterprise application.
    let out = run(bin().arg("--config").arg(&ghe).args([
        "init",
        "--provider",
        "github",
        "--account",
        "ghe",
        "--project",
        "owner/repo",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(!text.contains("Iv1.ghe0000000000"), "{text}");
    assert!(text.contains("token = { oauth = true }"), "{text}");

    // Without --account, the derived name matches and init refuses.
    let out = run(bin().arg("--config").arg(&lab).args([
        "init",
        "--base-url",
        "https://gitlab.acme.com",
        "--project",
        "team/app",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    let err = stderr(&out);
    for wanted in [
        "account \"gitlab\"",
        "https://gitlab.com",
        "https://gitlab.acme.com",
        "--account <new-name>",
    ] {
        assert!(err.contains(wanted), "{wanted} missing: {err}");
    }
    assert!(stdout(&out).is_empty());
}

/// An unknown key elsewhere in the file does not hide the account: its
/// source is still kept. And a kept source is not re-checked as though it had
/// just been typed: an env name `config validate` accepts stays.
#[test]
fn init_keeps_a_source_despite_an_unknown_key_and_does_not_recheck_it() {
    let dir = TempDir::new("init-lenient");
    let path = dir.write(
        "config.toml",
        "[ui]\nfuture_key = true\n\n[accounts.gitlab]\ntoken = { env = \"MY-TOKEN\" }\n",
    );
    let check = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["config", "validate"]));
    assert_eq!(code(&check), 0, "the file loads: {}", stderr(&check));

    let out = run(bin()
        .arg("--config")
        .arg(&path)
        .args(["init", "--project", "group/app"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("token = { env = \"MY-TOKEN\" }"), "{text}");
    assert!(!text.contains("oauth"), "{text}");
    assert!(!stderr(&out).contains("auth login"), "{}", stderr(&out));
}

/// `--oauth` alone on an account that already signs in keeps its client id:
/// on Enterprise dropping it would not load, and on github.com it would strand
/// the stored sign-in on another application.
#[test]
fn init_oauth_on_an_account_that_signs_in_keeps_its_client_id() {
    let dir = TempDir::new("init-oauth-keep");
    for (file, extra) in [
        (
            "[accounts.ghe]\nprovider = \"github\"\nbase_url = \"https://ghe.acme.com\"\n\
             api_path = \"/api/v3\"\ntoken = { oauth = { client_id = \"Iv1.mine00000000\" } }\n",
            &["--base-url", "https://ghe.acme.com", "--account", "ghe"][..],
        ),
        (
            "[accounts.github]\nprovider = \"github\"\n\
             token = { oauth = { client_id = \"Iv1.mine00000000\" } }\n",
            &[][..],
        ),
    ] {
        let path = dir.write("config.toml", file);
        let out = run(bin()
            .arg("--config")
            .arg(&path)
            .args([
                "init",
                "--provider",
                "github",
                "--project",
                "owner/repo",
                "--oauth",
            ])
            .args(extra));
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        let text = stdout(&out);
        assert!(
            text.contains(r#"token = { oauth = { client_id = "Iv1.mine00000000" } }"#),
            "{text}"
        );
    }
}

/// `--oauth` asks for sign-in outright, and `--oauth-client-id` names an
/// application of the user's own, which a self-managed instance needs; without
/// one there, the answer is refused with what to register.
#[test]
fn init_oauth_flags_write_the_sign_in_source() {
    let dir = TempDir::new("init-oauth-flags");
    let path = dir.0.join("config.toml");

    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "group/app",
        "--oauth",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("token = { oauth = true }"));

    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--provider",
        "github",
        "--base-url",
        "https://ghe.example.com",
        "--project",
        "platform/api",
        "--oauth-client-id",
        "Iv1.0123456789abcdef",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(r#"token = { oauth = { client_id = "Iv1.0123456789abcdef" } }"#),
        "{text}"
    );
    assert!(
        stderr(&out).contains("auth login --account ghe"),
        "{}",
        stderr(&out)
    );
    let written = dir.write("printed.toml", &text);
    let check = run(bin()
        .args(["--config"])
        .arg(&written)
        .args(["config", "validate"]));
    assert_eq!(code(&check), 0, "{}", stderr(&check));

    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--base-url",
        "https://gitlab.example.com",
        "--project",
        "group/app",
        "--oauth",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("that server's own application"),
        "{}",
        stderr(&out)
    );

    // Sign-in is one token source among the others, never two at once.
    for extra in [
        &["--oauth", "--glab"][..],
        &["--oauth-client-id", "x", "--token-env", "T"][..],
    ] {
        let out = run(bin()
            .args(["--config"])
            .arg(&path)
            .args(["init", "--project", "group/app"])
            .args(extra));
        assert_eq!(code(&out), 64, "{extra:?}: {}", stderr(&out));
    }
    assert!(!path.exists());
}

/// ⛔ `--token-command` takes arguments that start with '-'. The README's GHES
/// recipe, `gh auth token --hostname <host>`, was refused by clap as an
/// unexpected argument.
#[test]
fn init_token_command_takes_hyphenated_arguments() {
    let dir = TempDir::new("init-token-command");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "group/app",
        "--token-command",
        "gh",
        "auth",
        "token",
        "--hostname",
        "ghe.example.com",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(r#"command = ["gh", "auth", "token", "--hostname", "ghe.example.com"]"#),
        "{text}"
    );
}

/// Against an existing file it edits: every comment of the shipped example
/// survives, the file on disk is untouched, and the new watch is appended.
#[test]
fn init_edits_an_existing_config_rather_than_replacing_it() {
    let dir = TempDir::new("init-edit");
    let original = std::fs::read_to_string(example_config()).unwrap();
    let path = dir.write("config.toml", &original);
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "12345678",
        "--ref",
        "release",
        "--glab",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    for line in original.lines().filter(|l| l.trim_start().starts_with('#')) {
        assert!(text.contains(line), "comment lost: {line}");
    }
    assert!(text.contains("id = \"12345678-release\""), "{text}");
    assert!(text.starts_with(&original[..original.find("[[watches]]").unwrap()]));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original,
        "disk untouched"
    );
    assert!(stderr(&out).contains("edited"), "{}", stderr(&out));
}

/// The `role` line of the `7-main` watch in printed TOML.
fn role_of_7_main(text: &str) -> String {
    let block = text
        .split("id = \"7-main\"")
        .nth(1)
        .expect("the watch is there");
    let block = block.split("\n\n").next().unwrap_or("");
    block
        .lines()
        .find(|l| l.starts_with("role = "))
        .unwrap_or("(no role line)")
        .to_string()
}

/// ⛔ Found by a real run: `init` into a config that already had a primary
/// watch added a second primary, and the result warned "2 watches are
/// primary". The new watch is now secondary there, and one stderr line says
/// why and how to ask for the other answer.
#[test]
fn init_into_a_config_with_a_primary_adds_a_secondary_watch_and_says_so() {
    let dir = TempDir::new("init-second");
    let original = std::fs::read_to_string(example_config()).unwrap();
    let path = dir.write("config.toml", &original);
    let args = ["init", "--project", "7", "--glab"];

    let out = run(bin().args(["--config"]).arg(&path).args(args));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert_eq!(role_of_7_main(&text), "role = \"secondary\"", "{text}");
    let err = stderr(&out);
    assert!(!err.contains("are primary"), "{err}");
    let notes: Vec<&str> = err.lines().filter(|l| l.starts_with("note:")).collect();
    assert_eq!(
        notes,
        [
            "note: added \"7-main\" as role = \"secondary\" because \"main-push\" is already \
             primary; pass --primary to make it primary too"
        ]
    );

    let out = run(bin()
        .args(["--config"])
        .arg(&path)
        .args(args)
        .arg("--primary"));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(role_of_7_main(&stdout(&out)), "role = \"primary\"");
    let err = stderr(&out);
    assert!(err.contains("2 watches are primary"), "{err}");
    assert!(!err.contains("note:"), "{err}");
}

/// Unusable answers are a usage error naming the step, and a token pasted
/// where a variable name belongs is never echoed back.
#[test]
fn init_refuses_bad_answers_as_a_usage_error() {
    let dir = TempDir::new("init-bad");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "1",
        "--token-env",
        "glpat-SHOULDNOTECHO",
        "--source",
        "pushh",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("Account token"), "{err}");
    assert!(err.contains("Watch sources"), "{err}");
    assert!(!err.contains("SHOULDNOTECHO") && !stdout(&out).contains("SHOULDNOTECHO"));

    let out = run(bin()
        .args(["--config"])
        .arg(&path)
        .args(["init", "--project", "nope"]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));

    // Two token sources at once is clap's usage error.
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "1",
        "--glab",
        "--token-env",
        "T",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
}

/// A file that is not TOML is a config problem, and it is not replaced.
#[test]
fn init_refuses_to_edit_a_file_that_is_not_toml() {
    let dir = TempDir::new("init-broken");
    let path = dir.write("config.toml", "this is [not toml");
    let out = run(bin()
        .args(["--config"])
        .arg(&path)
        .args(["init", "--project", "1"]));
    assert_eq!(code(&out), 78, "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
}

/// `--provider github` prints a config the validator accepts with zero
/// diagnostics, and it carries none of GitLab's account keys: `base_url`,
/// `api_path` and `header` all default per provider on github.com.
#[test]
fn init_for_github_prints_a_config_that_validates_with_nothing_to_say() {
    let dir = TempDir::new("init-github");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--provider",
        "github",
        "--project",
        "acme-corp/monorepo",
        "--gh",
        "--workflow",
        "ci.yml",
        "--deploy-marker",
        "publish",
        "--schedule",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!path.exists(), "init prints; it never writes");
    let text = stdout(&out);
    for wanted in [
        "provider = \"github\"",
        "service = \"gh:github.com\"",
        "project = \"acme-corp/monorepo\"",
        "workflow = \"ci.yml\"",
        "id = \"monorepo-main\"",
        "id = \"monorepo-main-schedule\"",
    ] {
        assert!(text.contains(wanted), "{wanted} missing:\n{text}");
    }
    // `only_when` is a bridge filter and a run-mode watch has no bridges, so
    // the schedule watch must not carry it (validate would warn if it did).
    for absent in ["base_url", "api_path", "header", "glab", "only_when"] {
        assert!(!text.contains(absent), "{absent} was written:\n{text}");
    }

    let written = dir.write("printed.toml", &text);
    let check = run(bin()
        .args(["--config"])
        .arg(&written)
        .args(["config", "validate"]));
    assert_eq!(code(&check), 0, "{}", stderr(&check));
    let said = format!("{}{}", stdout(&check), stderr(&check));
    assert!(
        said.contains("ok (1 account(s), 2 watch(es), 0 warning(s))"),
        "the validator had something to say about the wizard's own output:\n{said}"
    );
}

/// GitHub Enterprise Server needs its host and `/api/v3` written; the gh
/// keyring item is named for that host.
#[test]
fn init_for_github_enterprise_writes_the_host_and_the_api_prefix() {
    let dir = TempDir::new("init-ghes");
    let path = dir.0.join("config.toml");
    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--provider",
        "github",
        "--base-url",
        "https://ghe.acme.com",
        "--project",
        "https://ghe.acme.com/platform/api/actions",
        "--gh",
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    for wanted in [
        "[accounts.ghe]",
        "base_url = \"https://ghe.acme.com\"",
        "api_path = \"/api/v3\"",
        "service = \"gh:ghe.acme.com\"",
        "project = \"platform/api\"",
    ] {
        assert!(text.contains(wanted), "{wanted} missing:\n{text}");
    }
    let written = dir.write("printed.toml", &text);
    let check = run(bin()
        .args(["--config"])
        .arg(&written)
        .args(["config", "validate"]));
    assert_eq!(code(&check), 0, "{}", stderr(&check));
}

/// The answers a github account cannot mean are usage errors, each named: a
/// numeric project, the other CLI's keyring item, a GitLab-only source and a
/// preflight watch. And a gitlab account refuses the gh item and a workflow.
#[test]
fn init_refuses_answers_that_do_not_fit_the_provider() {
    let dir = TempDir::new("init-mismatch");
    let path = dir.0.join("config.toml");
    let github = |extra: &[&str]| {
        let mut cmd = bin();
        cmd.args(["--config"])
            .arg(&path)
            .args(["init", "--provider", "github"])
            .args(extra);
        run(&mut cmd)
    };

    let out = github(&["--project", "12345678"]);
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("owner/repo"), "{}", stderr(&out));

    let out = github(&["--project", "acme/web", "--glab"]);
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("--gh"), "{}", stderr(&out));

    let out = github(&["--project", "acme/web", "--source", "merge_request_event"]);
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("Watch sources"), "{}", stderr(&out));

    let out = github(&["--project", "acme/web", "--preflight", "pf/*"]);
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("preflight"), "{}", stderr(&out));

    let out = run(bin()
        .args(["--config"])
        .arg(&path)
        .args(["init", "--project", "g/p", "--gh"]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("--glab"), "{}", stderr(&out));

    let out = run(bin().args(["--config"]).arg(&path).args([
        "init",
        "--project",
        "g/p",
        "--workflow",
        "ci.yml",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("workflow"), "{}", stderr(&out));

    assert!(!path.exists());
}

/// ⛔ D3. `fixture record` against a github account is refused BEFORE a token
/// is resolved or a request is built: the recorder and both PII allow-lists are
/// GitLab's, so a GitHub run would be written unscrubbed. The account names a
/// keyring item that does not exist, so reaching the resolver would fail
/// differently, which is what proves the refusal comes first.
#[test]
fn fixture_record_refuses_a_github_account_before_touching_a_token() {
    let dir = TempDir::new("record-github");
    let path = dir.write(
        "config.toml",
        "[accounts.gh]\nprovider = \"github\"\ntoken = { env = \"BW_TEST_TOKEN_THAT_IS_NEVER_SET\" }\n\n\
         [[watches]]\nid = \"w\"\naccount = \"gh\"\nproject = \"acme/web\"\nref = \"main\"\n",
    );
    let out = run(bin()
        .env_remove("BW_TEST_TOKEN_THAT_IS_NEVER_SET")
        .args(["--config"])
        .arg(&path)
        .args(["fixture", "record", "1"])
        .current_dir(&dir.0));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("github account"), "{err}");
    assert!(err.contains("PII allow-list"), "{err}");
    assert!(!err.contains("token"), "the resolver was reached: {err}");
    assert!(!dir.0.join("1").exists(), "a fixture directory was created");
}

// ---------------------------------------------------------------------------
// auth: only the paths that end before any request or keychain read. A whole
// sign-in, against a script and a store in memory, is in `src/auth.rs`.
// ---------------------------------------------------------------------------

#[test]
fn auth_status_with_no_signing_in_account_says_so_and_exits_zero() {
    let dir = TempDir::new("auth-none");
    let config = dir.write("config.toml", MINIMAL);
    let out = run(bin().arg("--config").arg(&config).args(["auth", "status"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stdout(&out).contains("No account signs in"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn auth_on_an_unknown_account_is_a_usage_error_and_on_a_token_account_a_config_one() {
    let dir = TempDir::new("auth-names");
    let config = dir.write("config.toml", MINIMAL);
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["auth", "login", "--account", "nope"]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("no account \"nope\""),
        "{}",
        stderr(&out)
    );

    let out =
        run(bin()
            .arg("--config")
            .arg(&config)
            .args(["auth", "status", "--account", "gitlab"]));
    assert_eq!(code(&out), 78, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("token = { oauth = true }"),
        "{}",
        stderr(&out)
    );
}

/// A self-managed GitLab that signs in without a client id of its own cannot
/// load, so `auth login` stops at the configuration, before any request.
#[test]
fn auth_login_without_a_client_id_stops_at_the_configuration() {
    let dir = TempDir::new("auth-client-id");
    let config = dir.write(
        "config.toml",
        "[accounts.lab]\nbase_url = \"https://gitlab.example.com\"\ntoken = { oauth = true }\n",
    );
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["auth", "login", "--account", "lab"]));
    assert_eq!(code(&out), 78, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("that server's own application"),
        "{}",
        stderr(&out)
    );
}

// ---------------------------------------------------------------------------
// log, retry and play
// ---------------------------------------------------------------------------

/// One GitLab account and one GitHub account, both reading a token from a
/// variable that is never set: every test below must stop BEFORE a token is
/// needed, and one that did not would fail on the token (70), not pass.
fn jobs_config(dir: &TempDir, actions: bool) -> PathBuf {
    dir.write(
        "config.toml",
        &format!(
            "[accounts.gl]\nactions = {actions}\ntoken = {{ env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }}\n\n\
             [accounts.gh]\nprovider = \"github\"\nactions = {actions}\n\
             token = {{ env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }}\n\n\
             [[watches]]\nid = \"w\"\naccount = \"gl\"\nproject = \"acme-corp/monorepo\"\n"
        ),
    )
}

const GITLAB_JOB: &str = "https://gitlab.com/acme-corp/monorepo/-/jobs/12345";
const GITHUB_JOB: &str = "https://github.com/acme-corp/monorepo/actions/runs/1/job/2";

#[test]
fn a_job_url_that_names_nothing_configured_is_a_usage_error() {
    let dir = TempDir::new("log-url");
    let config = jobs_config(&dir, false);
    for (args, expected) in [
        (
            vec!["log", "https://gitlab.com/acme-corp/monorepo/-/pipelines/1"],
            "not a job's page",
        ),
        (
            vec!["log", "https://evil.example/a/b/-/jobs/1"],
            "any configured account",
        ),
        (vec!["retry", "--yes", "not a url"], "not an http(s) URL"),
    ] {
        let out = run(bin().arg("--config").arg(&config).args(&args));
        assert_eq!(code(&out), 64, "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains(expected),
            "{args:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn retry_on_an_account_without_actions_is_a_config_error_before_any_token() {
    let dir = TempDir::new("retry-off");
    let config = jobs_config(&dir, false);
    for url in [GITLAB_JOB, GITHUB_JOB] {
        let out = run(bin()
            .arg("--config")
            .arg(&config)
            .args(["retry", "--yes", url]));
        assert_eq!(code(&out), 78, "{url}: {}", stderr(&out));
        assert!(stderr(&out).contains("actions = true"), "{}", stderr(&out));
    }
}

#[test]
fn a_write_with_no_terminal_and_no_yes_is_refused_before_any_token() {
    let dir = TempDir::new("retry-notty");
    let config = jobs_config(&dir, true);
    // `output()` gives the child no stdin, so there is nobody to ask.
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["retry", GITLAB_JOB]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
}

#[test]
fn play_on_github_is_a_usage_error() {
    let dir = TempDir::new("play-github");
    let config = jobs_config(&dir, true);
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["play", "--yes", GITHUB_JOB]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("no manual jobs"), "{}", stderr(&out));
}

#[test]
fn with_yes_a_write_goes_on_to_read_the_token_and_that_failure_is_an_error() {
    // The token variable is never set, so this proves the order: every
    // refusal above happens before this point, and this is the first thing
    // that needs a credential. Nothing is sent.
    let dir = TempDir::new("retry-token");
    let config = jobs_config(&dir, true);
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["retry", "--yes", GITLAB_JOB]));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("BRIDGEWATCH_TEST_TOKEN_NEVER_SET"),
        "{}",
        stderr(&out)
    );
}

/// ⛔ A Ctrl-C while a tick is in flight stops `watch` with a verdict code. The
/// listener used to be created per sleep, so during the first tick SIGINT's
/// default action still applied (the process died of the signal, no verdict)
/// and during a later one the signal reached no listener and was dropped.
/// The account points at a loopback listener that accepts and never answers, so
/// the first tick is still waiting on it when the signal is sent; with no
/// snapshot yet the verdict is unknown (4).
#[cfg(unix)]
#[test]
fn ctrl_c_during_a_tick_exits_watch_with_a_verdict() {
    use std::io::Read;
    use std::time::{Duration, Instant};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = accepted_tx.send(());
            // Hold the request open, unanswered, until the client goes away.
            let mut buf = [0u8; 1024];
            while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
        }
    });

    let dir = TempDir::new("ctrl-c-mid-tick");
    let config = dir.write(
        "config.toml",
        &format!(
            "[accounts.slow]\nbase_url = \"http://127.0.0.1:{port}\"\n\
             token = {{ env = \"BW_TEST_CTRL_C_TOKEN\" }}\ntimeout_secs = 60\n\n\
             [[watches]]\nid = \"w\"\naccount = \"slow\"\nproject = 12345678\nref = \"main\"\n"
        ),
    );
    let mut child = bin()
        .arg("--config")
        .arg(&config)
        .arg("watch")
        .env("BW_TEST_CTRL_C_TOKEN", "not-a-real-token")
        // The CLI's notification ledger lives under these: keep it in the temp dir.
        .env("HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("XDG_DATA_HOME", &dir.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn watch");

    accepted_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the first tick reached the loopback listener");
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(killed.success());

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("watch ignored a Ctrl-C that arrived during a tick");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        status.code(),
        Some(4),
        "watch must exit with a verdict code, not die of the signal: {status:?}"
    );
}

// ---------------------------------------------------------------------------
// Against a GitLab on loopback: log, retry, play, fixture record and a
// watch's notification, each as a person runs it
// ---------------------------------------------------------------------------

/// One canned answer: status, extra header lines, body.
type Answer = (u16, &'static str, String);

/// A loopback server: each request goes to the first route whose fragment
/// its request line contains; a route answers in order and repeats its last.
/// Returns the base URL and every request line seen.
fn routed(
    routes: Vec<(&'static str, Vec<Answer>)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead as _, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut routes = routes;
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            log.lock().unwrap().push(first.trim().to_string());
            let (status, headers, body) = match routes.iter_mut().find(|(f, _)| first.contains(f)) {
                Some((_, answers)) if answers.len() > 1 => answers.remove(0),
                Some((_, answers)) => answers[0].clone(),
                None => (404, "", r#"{"message":"404 Not found"}"#.to_string()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{headers}\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, seen)
}

fn ok(body: &str) -> Answer {
    (200, "", body.to_string())
}

/// One GitLab account on `base`, its token read from a variable the test sets.
fn loopback_config(dir: &TempDir, base: &str, extra: &str) -> PathBuf {
    dir.write(
        "config.toml",
        &format!(
            "[accounts.lab]\nbase_url = \"{base}\"\nactions = true\n\
             token = {{ env = \"BW_TEST_LOOPBACK_TOKEN\" }}\n\n\
             [[watches]]\nid = \"w\"\naccount = \"lab\"\nproject = \"acme/web\"\nref = \"main\"\n{extra}"
        ),
    )
}

fn against(config: &Path, dir: &TempDir) -> Command {
    let mut cmd = bin();
    cmd.arg("--config")
        .arg(config)
        .env("BW_TEST_LOOPBACK_TOKEN", "glpat-LOOPBACK")
        .env("HOME", &dir.0)
        .env("XDG_STATE_HOME", &dir.0)
        .env("XDG_DATA_HOME", &dir.0);
    cmd
}

/// Run `args` against a GitLab with one deployed pipeline while another process
/// holds the deploy times' lock, and let go of it once the verdict is printed and
/// `stop` has seen the process. Returns what was saved by the time it exited.
fn saved_once_the_file_is_free(
    args: &[&str],
    stop: impl Fn(&std::process::Child),
) -> (std::process::ExitStatus, String) {
    use std::io::BufRead as _;
    let pipeline = format!(
        r#"{{"id":9,"status":"success","ref":"main","sha":"{DEPLOYED_SHA}","source":"push","created_at":"2026-01-05T10:00:00Z","web_url":"http://x/9"}}"#
    );
    let job = r#"[{"id":1,"name":"ship","stage":"deploy","status":"success","allow_failure":false,"finished_at":"2026-01-05T10:10:00Z","web_url":"http://x/1"}]"#;
    let (base, _) = routed(vec![
        ("/pipelines/9/jobs", vec![ok(job)]),
        ("/pipelines/9/bridges", vec![ok("[]")]),
        ("/pipelines/9", vec![ok(&pipeline)]),
        ("/pipelines", vec![ok(&format!("[{pipeline}]"))]),
    ]);
    let dir = TempDir::new("eta-held");
    let config = loopback_config(&dir, &base, "deploy_markers = [\"ship\"]\n");
    let state = state_dir(&dir);
    std::fs::create_dir_all(&state).expect("state directory");
    let held = std::fs::File::create(state.join("eta.json.lock")).expect("lock file");
    held.lock().expect("locks");
    let mut child = against(&config, &dir)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawns");
    // The verdict is printed after the tick and before the last save.
    let mut said = String::new();
    std::io::BufReader::new(child.stdout.as_mut().expect("piped"))
        .read_line(&mut said)
        .expect("the verdict");
    assert!(!state.join("eta.json").exists(), "the tick saved: {said}");
    stop(&child);
    drop(held);
    let status = child.wait().expect("exits");
    let saved = std::fs::read_to_string(state.join("eta.json")).unwrap_or_default();
    (status, saved)
}

const DEPLOYED_SHA: &str = "4cfaced9f2ed6cdfbf5e64d9dcfde0a0d0b2a1c3";

/// `check` and `wait` poll once and exit, so a deploy time their one tick could
/// not save, because another process was saving, is saved before they do.
#[test]
fn a_one_shot_command_saves_its_deploy_time_once_the_file_is_free() {
    for args in [vec!["check"], vec!["wait", "--sha", DEPLOYED_SHA]] {
        let (status, saved) = saved_once_the_file_is_free(&args, |_| ());
        assert_eq!(status.code(), Some(0), "{args:?}");
        assert!(saved.contains(r#""secs":600"#), "{args:?}: {saved}");
    }
}

/// The VS Code extension stops its `watch` with SIGTERM, whose default action
/// ended the process with whatever its last tick could not save.
#[cfg(unix)]
#[test]
fn a_watch_that_is_terminated_saves_what_its_last_tick_could_not() {
    let (status, saved) = saved_once_the_file_is_free(&["watch"], |child| {
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("run kill");
        assert!(killed.success());
    });
    assert_eq!(status.code(), Some(0), "the last verdict: {status:?}");
    assert!(saved.contains(r#""secs":600"#), "{saved}");
}

/// ⛔ One watch cannot be listed, because the request fails or because the list
/// is longer than is read, and the other one deployed. The exit code is that of
/// `unknown`, for the two as they are and as the ones that were asked for.
#[test]
fn a_watch_that_cannot_be_listed_is_not_exit_0_because_another_one_is_green() {
    let pipeline = format!(
        r#"{{"id":9,"status":"success","ref":"main","sha":"{DEPLOYED_SHA}","source":"push","created_at":"2026-01-05T10:00:00Z","web_url":"http://x/9"}}"#
    );
    let too_long = format!("[{}]", vec![pipeline.as_str(); 10_001].join(","));
    for unread in [(503, "", "{}".to_string()), ok(&too_long)] {
        let (base, _) = routed(vec![
            ("acme%2Fweb/pipelines", vec![unread]),
            ("/pipelines/9/", vec![ok("[]")]),
            ("/pipelines", vec![ok(&format!("[{pipeline}]"))]),
        ]);
        let dir = TempDir::new("unlisted");
        let other = "\n[[watches]]\nid = \"api\"\naccount = \"lab\"\nproject = \"acme/api\"\nref = \"main\"\n";
        let config = loopback_config(&dir, &base, other);
        let alone = against(&config, &dir)
            .args(["check", "--watch", "api"])
            .output();
        assert_eq!(alone.expect("runs").status.code(), Some(0), "the green one");
        for args in [
            vec!["check"],
            vec!["check", "--watch", "w", "--watch", "api"],
            vec!["check", "--json"],
        ] {
            let out = against(&config, &dir).args(&args).output().expect("runs");
            assert_eq!(out.status.code(), Some(4), "{args:?}: {out:?}");
        }
    }
}

/// A status bridgewatch does not know is exit 4, and says which word it was, of
/// which job, and how to leave that job out. With that setting it is green.
#[test]
fn a_status_that_is_not_known_is_printed_as_it_was_sent_with_what_to_do() {
    let (base, _) = routed(vec![
        (
            "/pipelines/9/jobs",
            vec![ok(
                r#"[{"id":1,"name":"build","status":"success"},{"id":2,"name":"scan","status":"neutral"}]"#,
            )],
        ),
        ("/pipelines/9/", vec![ok("[]")]),
        (
            "/pipelines",
            vec![ok(&format!(
                r#"[{{"id":9,"status":"success","ref":"main","sha":"{DEPLOYED_SHA}","source":"push","created_at":"2026-01-05T10:00:00Z","web_url":"http://x/9"}}]"#
            ))],
        ),
    ]);
    let dir = TempDir::new("neutral");
    for (extra, code) in [("", 4), ("[watches.jobs]\nscan = \"ignore\"\n", 0)] {
        let config = loopback_config(&dir, &base, extra);
        let out = against(&config, &dir).arg("check").output().expect("runs");
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let said = String::from_utf8_lossy(&out.stdout);
        let word = said.contains("unknown status: scan (neutral)");
        let hint = said.contains("\"ignore\" under [watches.jobs]");
        assert_eq!((word, hint), (code == 4, code == 4), "{said}");
    }
}

#[test]
fn log_prints_the_tail_and_says_when_it_is_long_empty_or_unreadable() {
    let (base, _) = routed(vec![(
        "/jobs/7/trace",
        vec![
            (
                206,
                "content-range: bytes 100-117/118\r\n",
                "first\n\nsecond line\n".into(),
            ),
            ok(""),
            (500, "", "{}".into()),
            ok("only line\n"),
        ],
    )]);
    let dir = TempDir::new("loopback-log");
    let config = loopback_config(&dir, &base, "");
    let job = format!("{base}/acme/web/-/jobs/7");

    let out = run(against(&config, &dir).args(["log", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("second line"), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("only its end was read"),
        "{}",
        stderr(&out)
    );

    let out = run(against(&config, &dir).args(["log", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("the log is empty"),
        "{}",
        stderr(&out)
    );

    let out = run(against(&config, &dir).args(["log", &job]));
    assert_eq!(code(&out), 70, "{}", stderr(&out));

    let out = run(against(&config, &dir).args(["log", "--json", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("\"only line\""), "{}", stdout(&out));
}

#[test]
fn log_reads_more_lines_with_its_sections_and_styles_when_asked() {
    let mut body =
        String::from("section_start:1:step_script\r\x1b[0K\x1b[32;1mExecuting step\x1b[0;m\n");
    for i in 0..48 {
        body.push_str(&format!("line {i}\n"));
    }
    body.push_str("\x1b[31mERROR: boom\x1b[0m\nsection_end:2:step_script\r\x1b[0K\n");
    let (base, _) = routed(vec![("/jobs/7/trace", vec![ok(&body)])]);
    let dir = TempDir::new("loopback-log-view");
    let config = loopback_config(&dir, &base, "");
    let job = format!("{base}/acme/web/-/jobs/7");

    let out = run(against(&config, &dir).args(["log", "--json", "--lines", "45", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(json["lines"].as_array().unwrap().len(), 45);
    assert_eq!(json["omitted"], 5);
    assert_eq!(
        json["sections"],
        serde_json::json!([{"name": "Executing step", "start": 0, "end": 44}])
    );
    assert!(json.get("styles").is_none(), "{json}");

    let out = run(against(&config, &dir).args(["log", "--all", "--json", "--styles", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(json["lines"].as_array().unwrap().len(), 50);
    assert_eq!(
        json["styles"][49],
        serde_json::json!([{"start": 0, "end": 11, "fg": "red"}])
    );

    let out = run(against(&config, &dir).args(["log", "--lines", "3", &job]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out), "line 46\nline 47\nERROR: boom\n");
    assert!(
        stderr(&out).contains("47 earlier lines are left out; --all shows them"),
        "{}",
        stderr(&out)
    );

    for bad in [
        vec!["log", "--styles", job.as_str()],
        vec!["log", "--lines", "0", job.as_str()],
        vec!["log", "--lines", "3", "--all", job.as_str()],
    ] {
        let out = run(against(&config, &dir).args(&bad));
        assert_eq!(code(&out), 64, "{bad:?}: {}", stderr(&out));
    }
}

#[test]
fn retry_and_play_say_what_was_started_and_a_refusal_is_an_error() {
    let (base, seen) = routed(vec![
        (
            "/jobs/7/retry",
            vec![
                ok(r#"{"id":8,"status":"pending","web_url":"https://gitlab.example/j/8"}"#),
                (403, "", r#"{"message":"403 Forbidden"}"#.into()),
            ],
        ),
        ("/jobs/9/play", vec![ok(r#"{"id":9,"status":"pending"}"#)]),
    ]);
    let dir = TempDir::new("loopback-actions");
    let config = loopback_config(&dir, &base, "");
    let job = |id: u32| format!("{base}/acme/web/-/jobs/{id}");

    let out = run(against(&config, &dir).args(["retry", "--yes", &job(7)]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "retried job 7: https://gitlab.example/j/8"
    );

    let out = run(against(&config, &dir).args(["play", "--yes", &job(9)]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "started job 9 as job 9");

    let out = run(against(&config, &dir).args(["retry", "--yes", &job(7)]));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert!(
        seen.lock().unwrap().iter().all(|l| l.starts_with("POST ")),
        "{:?}",
        seen.lock().unwrap()
    );
}

#[test]
fn cancel_and_retry_failed_refuse_in_order_before_any_token() {
    let dir = TempDir::new("cancel-order");
    let gitlab_pipeline = "https://gitlab.com/acme-corp/monorepo/-/pipelines/5";
    let github_run = "https://github.com/acme-corp/monorepo/actions/runs/5";
    let writes = [
        vec!["cancel", GITLAB_JOB],
        vec!["cancel", GITHUB_JOB],
        vec!["cancel", gitlab_pipeline],
        vec!["cancel", github_run],
        vec!["retry", "--failed", gitlab_pipeline],
        vec!["retry", "--failed", github_run],
    ];
    // No actions: a config error, whatever the URL.
    let off = jobs_config(&dir, false);
    for args in &writes {
        let out = run(bin().arg("--config").arg(&off).args(args).arg("--yes"));
        assert_eq!(code(&out), 78, "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains("actions = true"), "{}", stderr(&out));
    }
    let on = jobs_config(&dir, true);
    for args in &writes {
        // Nobody to ask and no --yes: a usage error.
        let out = run(bin().arg("--config").arg(&on).args(args));
        assert_eq!(code(&out), 64, "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
        // With --yes the next thing is the token, which is never set.
        let out = run(bin().arg("--config").arg(&on).args(args).arg("--yes"));
        assert_eq!(code(&out), 70, "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("BRIDGEWATCH_TEST_TOKEN_NEVER_SET"),
            "{}",
            stderr(&out)
        );
    }
    // A job's page is not a pipeline's, and a page that is neither is refused.
    for (args, expected) in [
        (
            vec!["retry", "--failed", "--yes", GITLAB_JOB],
            "not a pipeline's page",
        ),
        (
            vec![
                "cancel",
                "--yes",
                "https://gitlab.com/acme-corp/monorepo/-/merge_requests/1",
            ],
            "not a job's page",
        ),
    ] {
        let out = run(bin().arg("--config").arg(&on).args(&args));
        assert_eq!(code(&out), 64, "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains(expected),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    // A pipeline's page on the host of two accounts asks which, rather than
    // saying it is not a job's page.
    let two = dir.write(
        "two.toml",
        "[accounts.gl]\nactions = true\ntoken = { env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }\n\n\
         [accounts.gl2]\nactions = true\ntoken = { env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }\n\n\
         [[watches]]\nid = \"w\"\naccount = \"gl\"\nproject = \"acme-corp/monorepo\"\n",
    );
    // So does a job's page whose project path happens to read like GitHub's
    // run path: the shape is read from where the page's own path puts it.
    for url in [gitlab_pipeline, "https://gitlab.com/actions/runs/-/jobs/7"] {
        let out = run(bin()
            .arg("--config")
            .arg(&two)
            .args(["cancel", "--yes", url]));
        assert_eq!(code(&out), 64, "{url}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("more than one account (gl, gl2); name one with --account"),
            "{url}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn cancel_and_retry_failed_say_what_was_done_on_gitlab() {
    let (base, seen) = routed(vec![
        (
            "/jobs/7/cancel",
            vec![ok(
                r#"{"id":7,"status":"canceled","web_url":"https://gitlab.example/j/7"}"#,
            )],
        ),
        ("/pipelines/5/cancel", vec![ok(r#"{"id":5}"#)]),
        (
            "/pipelines/5/retry",
            vec![
                ok(r#"{"id":5}"#),
                (403, "", r#"{"message":"403 Forbidden"}"#.into()),
            ],
        ),
    ]);
    let dir = TempDir::new("loopback-cancel");
    let config = loopback_config(&dir, &base, "");
    let pipeline = format!("{base}/acme/web/-/pipelines/5");

    let out =
        run(against(&config, &dir).args(["cancel", "--yes", &format!("{base}/acme/web/-/jobs/7")]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "canceled job 7: https://gitlab.example/j/7"
    );

    let out = run(against(&config, &dir).args(["cancel", "--yes", &pipeline]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "canceled pipeline 5");

    let out = run(against(&config, &dir).args(["retry", "--failed", "--yes", &pipeline]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "retrying the failed and canceled jobs of pipeline 5"
    );

    let out = run(against(&config, &dir).args(["retry", "--failed", "--yes", &pipeline]));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "POST /api/v4/projects/acme%2Fweb/jobs/7/cancel HTTP/1.1",
            "POST /api/v4/projects/acme%2Fweb/pipelines/5/cancel HTTP/1.1",
            "POST /api/v4/projects/acme%2Fweb/pipelines/5/retry HTTP/1.1",
            "POST /api/v4/projects/acme%2Fweb/pipelines/5/retry HTTP/1.1",
        ]
    );
}

#[test]
fn cancel_on_github_cancels_the_jobs_run_and_retry_failed_reruns_a_run() {
    let (base, seen) = routed(vec![
        ("/actions/jobs/2 ", vec![ok(r#"{"id":2,"run_id":1}"#)]),
        ("/actions/runs/1/cancel", vec![(202, "", "{}".into())]),
        (
            "/actions/runs/5/rerun-failed-jobs",
            vec![(201, "", String::new())],
        ),
    ]);
    let dir = TempDir::new("loopback-cancel-github");
    let config = dir.write(
        "config.toml",
        &format!(
            "[accounts.hub]\nprovider = \"github\"\nbase_url = \"{base}\"\napi_path = \"\"\nactions = true\n\
             token = {{ env = \"BW_TEST_LOOPBACK_TOKEN\" }}\n\n\
             [[watches]]\nid = \"w\"\naccount = \"hub\"\nproject = \"acme/web\"\nref = \"main\"\n"
        ),
    );

    let out = run(against(&config, &dir).args([
        "cancel",
        "--yes",
        &format!("{base}/acme/web/actions/runs/1/job/2"),
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "canceled the workflow run of job 2");

    let out = run(against(&config, &dir).args([
        "retry",
        "--failed",
        "--yes",
        &format!("{base}/acme/web/actions/runs/5/attempts/1"),
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        stderr(&out).contains(&format!(
            "use the run's own page: {base}/acme/web/actions/runs/5"
        )),
        "{}",
        stderr(&out)
    );

    let out = run(against(&config, &dir).args([
        "retry",
        "--failed",
        "--yes",
        &format!("{base}/acme/web/actions/runs/5"),
    ]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "retrying the failed jobs of workflow run 5"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "GET /repos/acme/web/actions/jobs/2 HTTP/1.1",
            "POST /repos/acme/web/actions/runs/1/cancel HTTP/1.1",
            "POST /repos/acme/web/actions/runs/5/rerun-failed-jobs HTTP/1.1",
        ]
    );
}

const LOOPBACK_PIPELINE: &str = r#"{"id":7,"iid":7,"project_id":1,"sha":"0123456789abcdef0123456789abcdef01234567","ref":"main","status":"failed","source":"push","web_url":"https://gitlab.example/p/7","created_at":"2026-11-01T10:00:00Z","updated_at":"2026-11-01T10:05:00Z"}"#;

#[test]
fn fixture_record_walks_a_pipeline_by_id_or_path_and_a_failure_is_an_error() {
    let bridges = r#"[
        {"id":70,"name":"trigger:child","stage":"t","status":"success","allow_failure":false,
         "downstream_pipeline":{"id":8,"project_id":1,"sha":"0123456789abcdef0123456789abcdef01234567","ref":"main","status":"success"}},
        {"id":71,"name":"trigger:dead","stage":"t","status":"failed","allow_failure":false,"downstream_pipeline":null}
    ]"#;
    let (base, _) = routed(vec![
        ("/pipelines/7/jobs", vec![ok("[]")]),
        ("/pipelines/7/bridges", vec![ok(bridges)]),
        ("/pipelines/8/jobs", vec![ok("[]")]),
        ("/projects/1/pipelines/7 ", vec![ok(LOOPBACK_PIPELINE)]),
        (
            "/projects/acme%2Fweb/pipelines/7 ",
            vec![(500, "", "{}".into())],
        ),
    ]);
    let dir = TempDir::new("loopback-record");
    let config = loopback_config(&dir, &base, "");
    let out_dir = dir.0.join("recorded");

    let out = run(against(&config, &dir)
        .args([
            "fixture",
            "record",
            "--account",
            "lab",
            "--project",
            "1",
            "7",
            "--out",
        ])
        .arg(&out_dir));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let printed = stdout(&out);
    assert!(
        printed.contains("bridge trigger:child -> child 8"),
        "{printed}"
    );
    assert!(
        printed.contains("bridge trigger:dead -> no child (dead bridge)"),
        "{printed}"
    );
    assert!(printed.contains("Now write"), "{printed}");

    let out = run(against(&config, &dir)
        .args([
            "fixture",
            "record",
            "--account",
            "lab",
            "--project",
            "acme/web",
            "7",
            "--out",
        ])
        .arg(dir.0.join("failed")));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("recording failed"),
        "{}",
        stderr(&out)
    );

    // No --project: the watch's, a path.
    let out = run(against(&config, &dir)
        .args(["fixture", "record", "--account", "lab", "7", "--out"])
        .arg(dir.0.join("default")));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
}

/// A pipeline that fails between two ticks is one notification, printed as
/// one line.
#[test]
fn watch_prints_a_notification_as_one_line() {
    let running = LOOPBACK_PIPELINE.replace("\"failed\"", "\"running\"");
    let failed_job =
        r#"[{"id":701,"name":"test","stage":"test","status":"failed","allow_failure":false}]"#;
    let (base, _) = routed(vec![
        ("/pipelines/7/jobs", vec![ok("[]"), ok(failed_job)]),
        ("/pipelines/7/bridges", vec![ok("[]")]),
        (
            "/pipelines?",
            vec![
                ok(&format!("[{running}]")),
                ok(&format!("[{LOOPBACK_PIPELINE}]")),
            ],
        ),
    ]);
    let dir = TempDir::new("loopback-watch");
    let config = loopback_config(&dir, &base, "poll = { live_secs = 1, idle_secs = 1 }\n");
    let out = run(against(&config, &dir).args(["watch", "--ticks", "2"]));
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let line = stdout(&out)
        .lines()
        .find(|l| l.starts_with("notify ["))
        .map(str::to_string);
    assert!(line.is_some(), "{}", stdout(&out));
}

/// A job that starts under a pipeline that keeps its state is a new line of
/// `watch --json`, whose reader draws the jobs; the text form says nothing new.
#[test]
fn watch_json_prints_a_line_when_only_a_job_moved() {
    let running = LOOPBACK_PIPELINE.replace("\"failed\"", "\"running\"");
    let job = |status: &str| {
        ok(&format!(
            r#"[{{"id":701,"name":"test","stage":"test","status":"{status}","allow_failure":false}}]"#
        ))
    };
    let lines = |args: &[&str]| {
        let (base, _) = routed(vec![
            ("/pipelines/7/jobs", vec![job("pending"), job("running")]),
            ("/pipelines/7/bridges", vec![ok("[]")]),
            ("/pipelines?", vec![ok(&format!("[{running}]"))]),
        ]);
        let dir = TempDir::new("loopback-watch-json");
        let config = loopback_config(&dir, &base, "poll = { live_secs = 1, idle_secs = 1 }\n");
        let out = run(against(&config, &dir)
            .args(["watch", "--ticks", "3"])
            .args(args));
        assert_eq!(code(&out), 3, "{}", stderr(&out));
        stdout(&out).lines().map(str::to_string).collect::<Vec<_>>()
    };
    let json = lines(&["--json"]);
    let status = |l: &String| {
        let v: serde_json::Value = serde_json::from_str(l).expect("JSON");
        v["watches"][0]["rows"][0]["parent_jobs"][0]["status"].clone()
    };
    assert_eq!(
        json.iter().map(status).collect::<Vec<_>>(),
        ["pending", "running"]
    );
    assert_eq!(lines(&[]).len(), 1);
}

/// What bridgewatch keeps between runs, with `HOME` at `dir`.
fn state_dir(dir: &TempDir) -> PathBuf {
    match cfg!(target_os = "macos") {
        true => dir.0.join("Library/Application Support/bridgewatch"),
        false => dir.0.join("bridgewatch"),
    }
}

/// A GitLab whose one pipeline deploys between two polls, and the watch of it.
fn deploying(dir: &TempDir) -> PathBuf {
    let row = |status: &str, updated: &str| {
        format!(
            r#"{{"id":9,"status":"{status}","ref":"main","sha":"{DEPLOYED_SHA}","source":"push","created_at":"2026-01-05T10:00:00Z","updated_at":"{updated}","web_url":"http://x/9"}}"#
        )
    };
    let job = |status: &str| {
        ok(&format!(
            r#"[{{"id":1,"name":"ship","stage":"deploy","status":"{status}","allow_failure":false,"finished_at":"2026-01-05T10:10:00Z","web_url":"http://x/1"}}]"#
        ))
    };
    let running = row("running", "2026-01-05T10:05:00Z");
    let done = row("success", "2026-01-05T10:10:00Z");
    let (base, _) = routed(vec![
        ("/pipelines/9/jobs", vec![job("running"), job("success")]),
        ("/pipelines/9/bridges", vec![ok("[]")]),
        ("/pipelines/9", vec![ok(&done)]),
        (
            "/pipelines",
            vec![ok(&format!("[{running}]")), ok(&format!("[{done}]"))],
        ),
    ]);
    loopback_config(
        dir,
        &base,
        "deploy_markers = [\"ship\"]\npoll = { live_secs = 1, idle_secs = 1 }\n",
    )
}

/// ⛔ `watch --json --read-only` is one of several readers, and the others announce. It
/// wrote the ledger they share, so what it had seen was not announced by the `watch` that
/// started after it, and it added to the shared deploy times.
#[test]
fn a_read_only_watch_announces_nothing_and_leaves_both_files_alone() {
    let ticks = ["watch", "--json", "--ticks", "2"];
    let notes = |out: &Output| {
        stdout(out)
            .lines()
            .filter(|l| l.starts_with(r#"{"notify""#))
            .count()
    };

    // What the plain form does, so that the absence below means something.
    let dir = TempDir::new("not-read-only");
    let config = deploying(&dir);
    let out = run(against(&config, &dir).args(ticks));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(notes(&out), 1, "{}", stdout(&out));
    for file in ["notify-cli.json", "eta.json"] {
        assert!(state_dir(&dir).join(file).exists(), "{file}");
    }

    let dir = TempDir::new("read-only");
    let config = deploying(&dir);
    let out = run(against(&config, &dir).args(ticks).arg("--read-only"));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(notes(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains(r#""state":"deployed""#));
    assert!(!state_dir(&dir).exists(), "nothing was written");
}

/// The estimate comes out of what the other programs recorded, and the file stays
/// byte for byte as it was.
#[test]
fn a_read_only_watch_uses_the_recorded_deploy_times_and_adds_none() {
    let dir = TempDir::new("read-only-eta");
    let config = deploying(&dir);
    let out = run(against(&config, &dir).args(["watch", "--ticks", "2"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    // The same samples, of older pipelines: this run has one of its own to add.
    let file = state_dir(&dir).join("eta.json");
    let mut recorded: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    for samples in recorded["watches"].as_object_mut().unwrap().values_mut() {
        *samples = (1..=5)
            .map(|id| serde_json::json!({ "pipeline_id": id, "secs": 600 }))
            .collect();
    }
    let recorded = recorded.to_string();
    std::fs::write(&file, &recorded).unwrap();
    let ledger = std::fs::read_to_string(state_dir(&dir).join("notify-cli.json")).unwrap();

    // The same address, or the samples would be another watch's.
    let out = run(against(&config, &dir).args(["watch", "--json", "--read-only", "--ticks", "1"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), recorded);
    assert_eq!(
        std::fs::read_to_string(state_dir(&dir).join("notify-cli.json")).unwrap(),
        ledger
    );
}

/// Every poll is a line, so that the next one finds out when nobody reads any more.
#[test]
fn a_read_only_watch_prints_every_poll() {
    let dir = TempDir::new("read-only-polls");
    let config = dir.write(
        "config.toml",
        &format!("{MINIMAL}poll = {{ live_secs = 1, idle_secs = 1 }}\n"),
    );
    for (flag, lines) in [(None, 1), (Some("--read-only"), 2)] {
        let out = run(bin()
            .arg("--config")
            .arg(&config)
            .args(["watch", "--json", "--ticks", "2"])
            .args(flag)
            .arg("--fixture")
            .arg(fixture("4cfaced9-deployed")));
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        assert_eq!(stdout(&out).lines().count(), lines, "{flag:?}");
    }
}

/// ⛔ An editor that crashes ends nothing it started. A watch of a quiet project printed
/// nothing, so it never met the closed pipe and polled for ever.
#[test]
fn a_read_only_watch_ends_once_its_reader_is_gone() {
    use std::io::BufRead as _;
    let dir = TempDir::new("read-only-reader");
    let config = dir.write(
        "config.toml",
        &format!("{MINIMAL}poll = {{ live_secs = 1, idle_secs = 1 }}\n"),
    );
    let mut child = bin()
        .arg("--config")
        .arg(&config)
        .args(["watch", "--json", "--read-only", "--fixture"])
        .arg(fixture("4cfaced9-deployed"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the binary runs");
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert!(first.contains("icon_state"), "{first}");
    drop(reader);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            panic!("the watch went on with nobody to read it");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(code(&out), 0, "the last verdict: {}", stderr(&out));
    assert!(!stderr(&out).contains("panicked"), "{}", stderr(&out));
}

/// An output that cannot be written for another reason is an error, not a quiet end.
#[cfg(target_os = "linux")]
#[test]
fn a_read_only_watch_says_when_its_output_cannot_be_written() {
    let dir = TempDir::new("read-only-full");
    let config = dir.write("config.toml", MINIMAL);
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = run(bin()
        .arg("--config")
        .arg(&config)
        .args(["watch", "--json", "--read-only", "--fixture"])
        .arg(fixture("4cfaced9-deployed"))
        .stdout(full));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
}

/// It is for programs, which read the JSON.
#[test]
fn a_read_only_watch_without_json_is_a_usage_error() {
    let out = run(bin().args(["watch", "--read-only"]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(stderr(&out).contains("--json"), "{}", stderr(&out));
}

// ---------------------------------------------------------------------------
// The binary's other refusals, each as a person meets it
// ---------------------------------------------------------------------------

#[test]
fn init_refuses_a_config_path_it_cannot_read_a_hostless_base_and_a_pasted_token() {
    let dir = TempDir::new("init-refusals");
    let out = run(bin().arg("--config").arg(&dir.0).args([
        "init",
        "--project",
        "1",
        "--token-env",
        "GL",
    ]));
    assert_eq!(
        code(&out),
        78,
        "a directory is not a config file: {}",
        stderr(&out)
    );

    let config = dir.0.join("config.toml");
    let out = run(bin().arg("--config").arg(&config).args([
        "init",
        "--project",
        "1",
        "--base-url",
        "http://",
        "--glab",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--base-url has no host"),
        "{}",
        stderr(&out)
    );

    let out = run(bin().arg("--config").arg(&config).args([
        "init",
        "--project",
        "1",
        "--token-keyring",
        "glpat-AAAAAAAAAAAAAAAAAAAA",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("glpat-AAAA"),
        "the token is never echoed"
    );
}

#[test]
fn config_dump_prints_every_default_filled_in() {
    let out = run(bin()
        .arg("--config")
        .arg(example_config())
        .args(["config", "dump"]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).contains("timeout_secs"), "{}", stdout(&out));
}

#[test]
fn a_fixture_that_is_not_there_and_a_fatal_error_after_an_unknown_key_are_config_errors() {
    let out = run(bin().arg("--config").arg(example_config()).args([
        "check",
        "--fixture",
        "/nonexistent/bridgewatch-fixture",
    ]));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("cannot load fixture"),
        "{}",
        stderr(&out)
    );

    let dir = TempDir::new("fatal-after-unknown");
    // More unknown keys than a config could hold: refused with no position.
    let keys: String = (0..40).map(|n| format!("bogus{n} = 1\n")).collect();
    let config = dir.write("config.toml", &keys);
    let out = run(bin().arg("--config").arg(&config).arg("check"));
    assert_eq!(code(&out), 78, "{}", stderr(&out));
    assert!(
        stderr(&out).contains(&format!("{}: more than 32", config.display())),
        "{}",
        stderr(&out)
    );
}

#[test]
fn fixture_record_defaults_its_account_and_refuses_what_it_cannot_use() {
    let dir = TempDir::new("record-defaults");
    // No watch: the first account, and its token cannot be resolved.
    let one = dir.write(
        "one.toml",
        "[accounts.gl]\ntoken = { env = \"BRIDGEWATCH_TEST_TOKEN_NEVER_SET\" }\n",
    );
    let out = run(bin()
        .arg("--config")
        .arg(&one)
        .args(["fixture", "record", "--project", "1", "7", "--out"])
        .arg(dir.0.join("out")));
    assert_eq!(code(&out), 70, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("cannot resolve the token for account \"gl\""),
        "{}",
        stderr(&out)
    );
}

#[test]
fn fixture_scrub_says_which_directory_it_cannot_read_or_write() {
    // ⚠ Mode bits deny only an unprivileged account: root reads and writes
    // through them, so each case first checks the denial holds here.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // A directory that cannot be listed.
        let shut = TempDir::new("scrub-shut");
        std::fs::set_permissions(&shut.0, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read_dir(&shut.0).is_err();
        let out = run(bin().args(["fixture", "scrub", "--check"]).arg(&shut.0));
        std::fs::set_permissions(&shut.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert_eq!(code(&out), 70, "{}", stderr(&out));
            assert!(stderr(&out).contains("cannot scrub"), "{}", stderr(&out));
        }

        // A file that needs a change and cannot be written.
        let dir = TempDir::new("scrub-readonly");
        let file = dir.write("jobs.json", "[1]");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let denied = std::fs::OpenOptions::new().write(true).open(&file).is_err();
        let out = run(bin().args(["fixture", "scrub"]).arg(&dir.0));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        if denied {
            assert_eq!(code(&out), 70, "{}", stderr(&out));
            assert!(stderr(&out).contains("cannot scrub"), "{}", stderr(&out));
        }
    }
}

#[test]
fn a_job_action_answered_with_nothing_still_says_it_was_done() {
    let (base, _) = routed(vec![("/jobs/7/retry", vec![ok("{}")])]);
    let dir = TempDir::new("loopback-bare-action");
    let config = loopback_config(&dir, &base, "");
    let out =
        run(against(&config, &dir).args(["retry", "--yes", &format!("{base}/acme/web/-/jobs/7")]));
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "retried job 7");
}

/// A person asked on a terminal: a no sends nothing, a yes sends the write.
/// Run under `script`, which gives the command a terminal; the answer is
/// typed only once the prompt is on screen, and the terminal stays open
/// until the command is done, so neither is read as the end of input.
#[cfg(unix)]
#[test]
fn a_write_asked_on_a_terminal_is_sent_only_on_a_yes() {
    use std::io::{Read as _, Write as _};
    let (base, seen) = routed(vec![("/jobs/7/retry", vec![ok("{}")])]);
    let dir = TempDir::new("loopback-asked");
    let config = loopback_config(&dir, &base, "");
    // Quoted for the shell, so a checkout path with a space in it still works.
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let command_for = |args: &str| {
        format!(
            "{} --config {} {args}",
            quote(env!("CARGO_BIN_EXE_bridgewatch")),
            quote(&config.display().to_string())
        )
    };
    let retry = command_for(&format!("retry {base}/acme/web/-/jobs/7"));
    let answer_to = |command: &str, reply: &[u8]| -> String {
        let mut script = Command::new("script");
        if cfg!(target_os = "macos") {
            script.args(["-q", "/dev/null", "sh", "-c", command]);
        } else {
            script.args(["-q", "-e", "-c", command, "/dev/null"]);
        }
        let mut child = script
            .env("BW_TEST_LOOPBACK_TOKEN", "glpat-LOOPBACK")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("script runs");
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut said = Vec::new();
        let mut byte = [0u8; 1];
        while !String::from_utf8_lossy(&said).contains("[y/N]") {
            assert_eq!(stdout.read(&mut byte).unwrap(), 1, "the prompt never came");
            said.push(byte[0]);
        }
        stdin.write_all(reply).unwrap();
        stdout.read_to_end(&mut said).unwrap();
        child.wait().unwrap();
        drop(stdin);
        String::from_utf8_lossy(&said).into_owned()
    };
    let said = answer_to(&retry, b"n\n");
    assert!(said.contains("nothing sent"), "{said}");
    // A pipeline's cancel asks the same way, and a no sends nothing either.
    let cancel = command_for(&format!("cancel {base}/acme/web/-/pipelines/9"));
    let said = answer_to(&cancel, b"n\n");
    assert!(
        said.contains(
            "Cancel pipeline 9 in acme/web (account \"lab\")? Pipelines it started can be canceled \
             with it. [y/N]"
        ),
        "{said}"
    );
    assert!(said.contains("nothing sent"), "{said}");
    let failed = command_for(&format!("retry --failed {base}/acme/web/-/pipelines/9"));
    let said = answer_to(&failed, b"n\n");
    assert!(
        said.contains(
            "Retry the failed and canceled jobs of pipeline 9 in acme/web (account \"lab\")? [y/N]"
        ),
        "{said}"
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "a declined write sends nothing"
    );
    let said = answer_to(&retry, b"y\n");
    assert!(said.contains("retried job 7"), "{said}");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// A file that already holds something shaped like a token (here, in a
/// comment) is not edited: init refuses rather than carry it along.
#[test]
fn init_refuses_to_edit_a_file_that_already_holds_a_token() {
    let dir = TempDir::new("init-token-in-file");
    let config = dir.write(
        "config.toml",
        "# glpat-AAAAAAAAAAAAAAAAAAAA\n[accounts.gl]\ntoken = { env = \"GL\" }\n",
    );
    let out = run(bin().arg("--config").arg(&config).args([
        "init",
        "--project",
        "1",
        "--token-env",
        "GL",
    ]));
    assert_eq!(code(&out), 64, "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("glpat-AAAA"),
        "the token is never echoed"
    );
}
