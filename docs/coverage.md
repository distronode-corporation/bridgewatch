# Test coverage

How much of the code the automated tests run, measured with the project's own tooling. CI
holds each part to a floor (see "Tests" in [CONTRIBUTING.md](../CONTRIBUTING.md)); this page
records the last full measurement, with the command and the date, so the numbers can be
checked and repeated.

## Last measurement: 2026-11-22

Measured on `main` at `b8e0fd4` (Rust 1.100.0, cargo-llvm-cov 0.9.2, Node 24, vitest 5.1.0).

### Rust, line coverage per crate

Lines under each crate's `src/`, counted as `scripts/check-coverage.py` counts them.

| Crate | Lines | Covered | Coverage | Floor |
| --- | ---: | ---: | ---: | ---: |
| bridgewatch-core | 10903 | 9805 | 89.92% | 89% |
| bridgewatch-cli | 3047 | 2746 | 90.12% | 90% |
| bridgewatch-app | not measured | | | 61% |
| **core and cli together** | **13950** | **12551** | **89.97%** | |

bridgewatch-app (`src-tauri/`) was not measured in this run: it links WebKitGTK, and the
machine had no WebKitGTK development files. Its floor of 61% is the 61.31% CI's `coverage`
job measured when the floor was set (`coverage-floors.toml`). CI's `coverage` job measures it
on every pull request.

Command for the two crates measured here:

```
cargo llvm-cov --locked -p bridgewatch-core -p bridgewatch-cli \
  --json --summary-only --output-path coverage.json
```

The figures above are read from that report's per-crate totals. `scripts/check-coverage.py`
checks every crate in `coverage-floors.toml`, so on this partial report it reports
bridgewatch-app missing and exits 1. It needs a whole-workspace report, which is what CI's
`coverage` job makes, with WebKitGTK installed:

```
cargo llvm-cov --locked --workspace --json --summary-only --output-path coverage.json
python3 scripts/check-coverage.py coverage.json
```

### Frontend, every file under `src/`

Re-measured on 2026-11-27 with frontend coverage part 2 (#142): the wizard, sign-in,
Settings and popover windows under test, and two more compiler-generated shapes left out of
the report (see "Tests" in [CONTRIBUTING.md](../CONTRIBUTING.md)). Node 24.20.0, vitest 5.1.1.

| Measure | Covered | Total | Coverage | Floor |
| --- | ---: | ---: | ---: | ---: |
| Lines | 3501 | 3503 | 99.94% | 99% |
| Statements | 5391 | 5396 | 99.90% | 99% |
| Branches | 2555 | 2558 | 99.88% | 99% |
| Functions | 1541 | 1542 | 99.93% | 99% |

Command: `npm ci && npx vitest run --coverage` (63 test files, 875 tests).

### Total

Rust (core and cli) and the frontend together: 16052 of 17453 lines, 91.97%. This leaves out
bridgewatch-app, so it is not the whole workspace.

## CI, the whole workspace: 2026-12-22, pull request #227 (notifications, the login item, what the tray opens)

The desktop end-to-end run now also checks notifications and a click on one, what the tray
opens, the login item and the setup wizard's window. On pull request #227 at `253d212`
([run 51130396734](https://github.com/distronode-corporation/bridgewatch/actions/runs/51130396734)),
`scripts/check-coverage.py` printed:

| Crate | Files | Lines | Covered | Coverage |
| --- | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 11597 | 11597 | 100.00% |
| bridgewatch-cli | 4 | 4315 | 4315 | 100.00% |
| bridgewatch-app | 18 | 6003 | 4975 | 82.87% |

bridgewatch-app's line floor went from 81 to 82. The files with fewer uncovered lines than in
the table of pull request #164 below, which still names what is left in the others:

| File | Uncovered | What the run now reaches |
| --- | ---: | --- |
| `commands.rs` | 305 | The OS login item, on and off, and its mirror in the config file. |
| `tray.rs` | 41 | The pipelines page, the config file, the log folder, the wizard and "Launch at login". |
| `poller.rs` | 116 | A notification and a click on it. |

`wizard.rs` (222), `main.rs` (50), `hotkey.rs` (11) and `links.rs` (3) each lost one to six.

## CI, the whole workspace: 2026-12-12, pull request #164 (the desktop end-to-end run)

The `coverage` job now also builds the app with its frontend embedded, instrumented like the
tests, and runs `tools/real-device/linux/e2e.sh` against it: the real app on a private Xvfb
display, D-Bus session and throwaway keyring, driven through its tray menu, windows and global
shortcut (see [tools/real-device/README.md](../tools/real-device/README.md)). The report counts
the tests and that run together. On pull request #164 at `fa0674f`
([run 49023226629](https://github.com/distronode-corporation/bridgewatch/actions/runs/49023226629)),
`scripts/check-coverage.py` printed:

| Crate | Files | Lines | Covered | Coverage |
| --- | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 11100 | 11100 | 100.00% |
| bridgewatch-cli | 4 | 4145 | 4145 | 100.00% |
| bridgewatch-app | 18 | 6001 | 4879 | 81.30% |

bridgewatch-app rose from 70.87% (4253 of 6001) and its line floor from 70 to 81. Branch
coverage is unchanged: the `branches` job runs the tests only.

### bridgewatch-app: what neither the tests nor the desktop run reach, per file

A line count is the job's uncovered lines in that file; they add up to the 1122 the summary
misses. Throughout, a `#[tauri::command]` line is the IPC glue the macro writes, which runs
only when a webview invokes the command, and the desktop run does not drive the webview.
[#143](https://github.com/distronode-corporation/bridgewatch/issues/143) tracks what is left.

| File | Uncovered | What is left |
| --- | ---: | --- |
| `commands.rs` | 334 | The commands the webview invokes (the desktop run reloads, and shows and hides windows, but clicks nothing inside a page), and the OS login item. |
| `wizard.rs` | 228 | The setup wizard's steps, which need the webview driven, and the lists and suggestions past a token the instance accepts. |
| `oauth.rs` | 220 | The browser sign-in flows: the loopback redirect, opening the browser, the device-code polling. |
| `poller.rs` | 125 | Notifications and their clicks, a poller that cannot be built, wake handling, and the error paths of a tick. |
| `tray.rs` | 86 | The menu items the run does not click (pipelines page, config file, log folder, wizard, launch at login), a left click on the icon, and the login-item checkbox. |
| `main.rs` | 53 | The command-line options and usage text, single-instance, and the setup hook's error paths. |
| `windows.rs` | 30 | The popover's left-click toggle and blur handling, the wizard window, and the fallbacks when a window call fails. |
| `hotkey.rs` | 12 | A reload that leaves the shortcut unchanged, the main thread being out of reach, a value that does not parse, a plugin or registration the OS refuses, and the Wayland warning. |
| `state.rs` | 11 | `needs_approval` once a credential prompt was refused, which takes a person saying no to the OS prompt. |
| `config.rs` | 9 | The file watcher's own error callbacks and a watcher that cannot be created (`notify` failures from the OS), and the last arm of `Validation::of`. |
| `jobs.rs`, `links.rs` | 4 each | A job's log and a retry against an instance that accepts the token, and opening an allowed link in the default browser. |
| `logging.rs` | 3 | A file appender that cannot be built, no home directory, and a level reload the subscriber refuses. |
| `crash.rs`, `guard.rs`, `reorder.rs` | 1 each | One line each that the summary counts and the missing-lines list does not name. The summary counts each function by one compiled copy, and `crash.rs` is compiled into three test binaries, so the two counts can differ. |

## CI, the whole workspace: 2026-11-27, pull request #141 (the Tauri shell)

The `coverage` and `branches` jobs on pull request #141 at `42251b3`, merged with `main` at
`6f259ed` ([run 46004876940](https://github.com/distronode-corporation/bridgewatch/actions/runs/46004876940)),
printed, from `scripts/check-coverage.py`:

| Crate | Files | Lines | Covered | Coverage | Branches | Covered | Coverage |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 11101 | 11101 | 100.00% | 1742 | 1656 | 95.06% |
| bridgewatch-cli | 4 | 4129 | 4129 | 100.00% | 316 | 297 | 93.98% |
| bridgewatch-app | 18 | 6001 | 4253 | 70.87% | 569 | 281 | 49.38% |

bridgewatch-app rose from 61.07% of lines (3345 of 5477) and 42.38% of branches (231 of 545),
and its floors from 61 and 42 to 70 and 49. The totals grew because the new tests live in the
same files as the code (a binary crate has no separate test target to put them in) and the
summary counts test lines and branches too.

The per-file list of what was left at that point is superseded by the one for #164 above.

## CI, the whole workspace: 2026-11-27, pull request #138

The `coverage` and `branches` jobs on pull request #138 at `7687dbf`
([run 45988083481](https://github.com/distronode-corporation/bridgewatch/actions/runs/45988083481))
printed, from `scripts/check-coverage.py`:

| Crate | Files | Lines | Covered | Coverage | Branches | Covered | Coverage |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 11100 | 11099 | 99.99% | 1740 | 1654 | 95.05% |
| bridgewatch-cli | 4 | 4129 | 4129 | 100.00% | 316 | 297 | 93.98% |
| bridgewatch-app | 18 | 5477 | 3345 | 61.07% | 545 | 231 | 42.38% |

The one core line left there is covered by the next commit, which sets core's line floor to
100. Branches are measured by the `branches` job on a pinned nightly (stable Rust cannot
measure them) and held to each crate's `branch_floor`.

### Why a line the missing-lines list shows as run can count as missed

The `coverage` job prints two things: `--show-missing-lines`, and the per-file summary that
`check-coverage.py` holds the floors to. They count differently. The summary credits each
function with the line coverage of its single best compiled copy, not the union of every
copy, and copies share counters only when their mangled names match. Separate copies of one
function come from:

- the crate's unit-test build and the rlib its integration tests link;
- each test binary's copy of an `async fn`, and each instantiation of a generic;
- the CLI's test binary and the real binary its subprocess tests run.

A closure that never runs is a function of its own, with nothing covered. So a function whose
paths are split between unit tests and integration tests, or between two test binaries,
shows no missing line in the list and still counts lines as missed in the summary. The rule
the tests follow: each function's paths meet in one place, so that one copy covers it all.
The coverage job uploads its whole export (`coverage-json`, every function's every copy with
its counts), which is how such a line is found.

## CI, the whole workspace: 2026-11-27, pull request #136

The `coverage` job on pull request #136 at `90ebebd`
([run 45974911891](https://github.com/distronode-corporation/bridgewatch/actions/runs/45974911891)),
with #137 merged into it, printed, from `scripts/check-coverage.py`:

| Crate | Files | Lines | Covered | Coverage | Floor |
| --- | ---: | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 11003 | 10448 | 94.95% | 93% |
| bridgewatch-cli | 4 | 3047 | 2746 | 90.12% | 90% |
| bridgewatch-app | 18 | 5477 | 3345 | 61.07% | 61% |
| **all three crates** | **62** | **19527** | **16539** | **84.69%** | |

## CI, the whole workspace: 2026-11-27, pull request #132

The `coverage` job on pull request #132 at `64689ca`
([run 45955220679](https://github.com/distronode-corporation/bridgewatch/actions/runs/45955220679))
printed, from `scripts/check-coverage.py`:

| Crate | Files | Lines | Covered | Coverage | Floor |
| --- | ---: | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 10874 | 10033 | 92.26% | 92% |
| bridgewatch-cli | 4 | 3047 | 2745 | 90.08% | 90% |
| bridgewatch-app | 18 | 5477 | 3345 | 61.07% | 61% |
| **all three crates** | **62** | **19398** | **16123** | **83.12%** | |

The core figure rose with that pull request's tests. The cli figure is one line below the run
below with no cli change, so one cli line is reached on some runs and not others.

## CI, the whole workspace: 2026-11-22 (before #132)

CI's `coverage` job measures all three crates, bridgewatch-app included, because its runner
has WebKitGTK. Its run on `main` at `69597c0`
([run 44983580934](https://github.com/distronode-corporation/bridgewatch/actions/runs/44983580934))
printed, from `scripts/check-coverage.py`:

| Crate | Files | Lines | Covered | Coverage | Floor |
| --- | ---: | ---: | ---: | ---: | ---: |
| bridgewatch-core | 40 | 10903 | 9811 | 89.98% | 89% |
| bridgewatch-cli | 4 | 3047 | 2746 | 90.12% | 90% |
| bridgewatch-app | 18 | 5477 | 3345 | 61.07% | 61% |
| **all three crates** | **62** | **19427** | **15902** | **81.85%** | |

With the frontend lines from the measurement above (3333 of 3468), the whole project is 19235
of 22895 lines, 84.01%. The job's log is kept for GitHub's log retention period; this table is
the record that lasts.
