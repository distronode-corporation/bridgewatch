# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this
project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Release workflow note: `.github/workflows/release.yml` extracts the section for a tag out
of this file and uses it verbatim as the GitHub Release body. The extraction is
index-based on the `## [x.y.z]` heading and stops at the next such heading or at the
link definitions (a line beginning `[x.y.z]: `), so keep the link definitions at the
bottom. A body line that merely starts with a Markdown link does not end a section.

## [Unreleased]

### Security

- On Linux, a message with an unknown header field could cut bridgewatch off from D-Bus, which it
  uses for notifications and saved tokens (RUSTSEC-2026-0724). `zbus` is now 5.19.3, which ignores
  such fields. It also has the repair of a deadlock in D-Bus services (RUSTSEC-2026-0752).

### Breaking

- **`bridgewatch-core`'s Rust API**, for anyone building on the library (it is not published to
  crates.io): `ClientError` gains `Incomplete`, `DetailSource` gains `Partial` and `Stale`, `Tick`
  gains `row_errors`, `PipelineView` gains `incomplete` and `unknown_statuses`,
  `DownstreamPipeline` gains `updated_at`, and `JobScope` gains `gated` and `starts_jobs`.
  `verdict::bridge::verdict` also takes the trigger jobs of the child, `NotifyLedger::is_failing` takes the watch's `notify::screen_key`, and
  `client::github::next_link` is no longer public. The app and the command line are unaffected, and
  the JSON the CLI prints only gains keys.

### Added

- **A pane for Claude Code (preview).** `/bridgewatch` opens a pane beside the conversation with
  the verdict of every watch, the failed jobs and where they failed, and links to the pipeline,
  the job and the commit. A pipeline that passed without a deploy never reads as deployed: the
  pane says "but nothing was deployed" when another one of the watch had a deploy, and "no deploy
  seen" when none had. It runs the CLI with your existing configuration and sign-in, retries,
  starts and cancels nothing, and puts nothing into the conversation. Notifications stay with the
  programs that announce. It is in `editors/claude-code/`, and its README says how to try it
  (#265).
- **`bridgewatch watch --json --read-only`**, for a program that only shows the watches beside
  others that announce them. It prints the snapshot on every poll and no notifications, writes
  neither the notification ledger nor the deploy times, and ends at the next poll once nobody reads
  it. A sign-in that runs out is still renewed and saved, as by every command.

### Changed

- **A pipeline that could not be read whole is never shown as passed or deployed.** When the jobs
  of a child pipeline cannot be read, or a pipeline that changed cannot be read again, its row is
  `unknown` with the error on the watch, and `check` exits 4. `wait` waits for an error that can
  pass, and ends with 4 when no retry can help. A failure that was read, and a job that is
  running, still show. Before, such a row could be green, and `deployed` could be
  announced. A trigger job whose child your token can never read (a project it has no access to)
  now keeps its pipeline at `unknown`: give the token access, or leave the trigger job out with
  `dive.exclude`. In the JSON such a row has `"incomplete": true`, and a verdict script is not
  asked about it.
- **A list that is longer than bridgewatch reads is an error of the watch**, never a verdict from
  a part of it: more than 100 pages of 100 jobs or bridges on GitLab, more than 10 pages of 100
  jobs in a GitHub run (which used to be a line in the log), or a GitLab page that does not name
  the page after it as the next one. An answer is read up to 16 MiB, and one
  list up to 10,000 entries and 32 MiB over all its pages. A job's log is not affected.
- **A watch whose pipelines cannot be listed is `unknown`, also when it was green before.** A
  newer pipeline may be on the list, and it may have failed. The rows stay, and a failure or a
  running pipeline that was seen still shows; everything else reads `unknown` until the list is
  read again. With several watches, one that is green no longer hides one that cannot be read.
- **"Fixed again" is about the pipeline that failed.** Only that pipeline, or a newer one that was
  read and passed, ends a failure. Before, an older green one did when the failed one was deleted,
  dropped off the list or could not be read, and so did a green one of another branch after the
  watch was pointed there. Version 2.4.0 and older remembered that a watch was failing and not
  which pipeline had failed. Such a record is dropped after the upgrade: a pipeline that still
  fails then is remembered anew, and "fixed again" can be missed once for one that is fixed by
  then.
- **A next page that cannot be made out is an error**, not the end of the list, and on GitHub it is
  found in every `Link` header of an answer. `wait` ends with 4 when an answer is longer than
  bridgewatch reads. Before, it asked again without end.
- **A status bridgewatch does not know is never shown as passed or deployed.** A job, a trigger
  job or a pipeline in such a status (GitHub's `neutral`, for one) makes the row `unknown`, unless
  something else in it failed or runs, and `wait` ends with 4. The watch, `check` and `wait` say
  which job it is and the word GitLab or GitHub sent. Give the job `"ignore"` under
  `[watches.jobs]` to leave it out, and the same word on its own pipeline with it. In the JSON the
  row has `unknown_statuses`.
- **You see red earlier: a job that failed in a child pipeline counts at once**, also while
  something else there still runs. Before, that row was `running` until nothing was left to run, or
  `deployed` beside a deploy. Now it is `failed`, or `deployed_with_failure`, and the notification
  comes then, once. The row is still live: it keeps being checked, and `wait` waits for its end.
  Only a row whose deploy marker is still on its way stays `running` until that one ends. A failed
  job that is run again does not count while the new attempt runs or after it passed, and
  when it passed you are told "fixed again", also when its pipeline had not ended in between or
  its deploy was still on its way.
- **A row is green when only jobs that you ignore or tolerate have failed.** A trigger job that
  waits for its child pipeline fails with it, and so does a GitHub run with its job. That kept the
  row `failed` even when `"ignore"` or `"warning"` took out every job that had failed there. Now it
  is green and nothing is announced. All that failed has to be taken out, at every level that is
  read, and nothing may be in a status that is not known. With `dive.depth = 1` the child's own
  trigger jobs are asked for in this case, which is one more request for that child, once.
- **A pipeline that says that it failed is never shown as passed or deployed without a reason.**
  That goes for the pipeline of a row and for a child pipeline, whatever its trigger job says. Only
  a failed job or trigger job on its own list that you leave out with `"ignore"` or `"warning"` is a
  reason. A job with `allow_failure` is none, because it never fails its pipeline. Without one the
  row is `failed` and says `pipeline failed`, or names the trigger job of the child. Before, such a
  row could be green when every job on the list had passed.
- **A child pipeline is heard whatever its trigger job says.** One that was canceled, or that waits
  for a person, under a trigger job that is green makes the row `canceled` or `parked_gate`. One
  that still runs keeps the row `running` also when its trigger job was canceled, or failed and may.
  A pipeline that waits for a person is `parked_gate` also when every job on its list has passed.
  Before, such rows could be green. Beside a deploy this changes one thing: a child that has not
  been read yet keeps the row `running` for as long as it or its trigger job runs, because there may
  be another deploy in it. Before, some of these rows were `deployed` already.
- **`wait` ends when there is nothing left to wait for.** With exit 4 when the pipeline it saw is
  deleted and no other one appears for as long as `--no-pipeline-grace`, and when a pipeline has
  ended and its jobs can no longer be read. Before, it could go on without end.
- **A job that is left `created` does not run.** GitLab leaves a job like that when it needs a
  manual job that nobody started. In a pipeline that has ended, or that waits for a person, it kept
  the row `running` and `wait` went on without end. Now the row is what the rest of the pipeline
  says. When that job is the deploy, the row is `parked_gate` if a manual job or trigger job is in the
  same pipeline and `canceled` if not, and `wait` ends with 3 for both. A child pipeline that waits
  for a person does so under a trigger job with `strategy: depend` too, which runs for as long as
  the child stands.
- **The child pipeline of a trigger job you `"ignore"` is not read any more.** Nothing in it counted
  before either. One that your token cannot read no longer puts an error on the watch.
- **A pipeline that still runs is `running`** when every job on its list has finished, as a GitHub
  run can be before its next job is listed. Before, it could be green for that moment, and `wait`
  could end with 0.
- **On GitHub, a push that starts more workflow runs than one page of the list holds is read to
  its end**, up to five pages, before `group = "commit"` shows it. Before, it was shown without
  the runs that were missing. That costs a request per further page, and only for such a push.
- **A verdict script can be up to 256 KiB long.** A longer one, which was accepted before, is now
  an error in the configuration, and the watches do not start until it is shorter.
- **The address of a job's log is checked before the log is read.** GitHub, and GitLab for an older
  log, answer with the address of a log store. On gitlab.com, github.com and `*.ghe.com` that has to
  be a public address. A server of your own may keep its logs anywhere in your network, but not at a
  loopback address of this computer or at a link-local one, unless the server is there too. Otherwise
  the log is not read, and the message says where it is kept. Proxies are used as before. The proxy
  looks the name up then, so bridgewatch checks only an address that is written as one. Some VPN and
  proxy apps and some company networks answer a name with an address of their own, which is not a
  public one: [docs/app.md](docs/app.md) says what to do then.
- The tools that package and publish the VS Code extension use minimatch 11.0.25.
- For anyone building on `bridgewatch-core`: `NotifyLedger::is_failing` takes the watch's
  `notify::screen_key` instead of its id, `verdict::bridge::verdict` takes the child's own bridges
  too, `DetailSource` gains `Partial` and `Stale`, `PipelineView` gains `incomplete` and
  `unknown_statuses`, and `HttpRequest` and `client::log::follow` say with a `Reach` where the
  address of a request may be.

### Fixed

- A child pipeline or a GitHub run that is run again and ends with the same status before the next
  poll is read again. Before, the jobs of the attempt before could stay, with `group = "commit"` and
  under a trigger job with `strategy: depend`, until something else changed.
- On macOS and Linux, a new `config.toml`, and the files bridgewatch keeps about notifications and
  past deploys, can be read only by you (mode 0600). A file that exists keeps its mode. On Windows
  a new file has the permissions of its folder, as before.
- Two saves of the same file at the same moment no longer remove each other's temporary file, which
  made one of them fail.
- The command line prints the names of jobs, triggers and branches on one line and without control
  characters, so a name cannot colour, move, hide or imitate the rest of the output. The title of a
  notification is one line too. `--json` gives the names as they are.
- An error text from GitLab, GitHub or a proxy in between that repeats the token it was sent is
  shown and logged without it.
- `watch --json` prints a line for every job and step that starts, finishes or is retried,
  so the VS Code view shows them at once. It waited for the pipeline's own state to change (#237).
- **VS Code** retries, plays, cancels and reads logs as the watch's own account when two
  accounts share a host. The JSON gains `account` on a watch and in `wait --json` (#237).
- **Canceling a GitLab pipeline** says that the pipelines it started can be canceled with
  it. The question said they were left as they are (#237).
- **Retrying a GitLab pipeline** says that its canceled jobs run again too (#237).
- `cancel` and `retry --failed` refuse a GitHub run's `/attempts/<n>` page, and `cancel` a
  job from an earlier attempt: GitHub would act on the attempt running now (#237).
- **VS Code** opens a link only on the host of its watch's account. The JSON of `watch` and
  `wait` gains `origins` for it, by account (#237).

## [2.4.0] - 2026-12-28

bridgewatch 2.4 lets you follow and steer a pipeline from VS Code: every job by stage, a
running job's log as it grows, how long a deploy has left, and Retry, Play and Cancel after a
confirm. The command line gains `cancel`, `retry --failed` and the whole log. A child pipeline
that outlives its trigger job no longer reads as passed, and two bridgewatch processes no longer
overwrite each other's records. **After upgrading, restart the app and every
`bridgewatch watch` or `bridgewatch wait` still running, and reload the VS Code window**: a
process of an older version still overwrites what a newer one saves. The one breaking change is
to `bridgewatch-core`'s Rust API, for anyone building on the library.

### Breaking

- **`bridgewatch-core`'s Rust API**, for anyone building on the library (it is not
  published to crates.io): `CiClient` gains `job_log` (which takes a `LogView`;
  `job_log_tail` is now a provided method over it), `cancel_job`, `cancel_pipeline` and
  `retry_pipeline`; `LogTail` gains the log's sections and styles, and `Job` gains `steps`.
  `wizard::parse_project_input` and `wizard::resolve_project` take the account's `base_url`
  (#195).
  The app and the command line are unaffected, and the JSON the CLI prints only gains keys
  (#208, #212, #213). `BridgeView` has a private field, so other crates read it but can no
  longer build one with a struct literal (#222).
- **`bridgewatch-core`'s Rust API**, the state files: `NotifyLedger::save` takes `&mut
  self`, `token_notifications` takes each account's `account_key`, and `notifications_for`
  takes the watch's `notify::screen_key`. A program that stops polling, or replaces its
  `Poller`, calls the new `Poller::save_pending` first (#176, #177).

### Added

- **VS Code: every job, by stage, with its own icon.** The Watches view lists every job of
  a pipeline, grouped by stage in run order, each with its own icon (passed, running,
  failed, allowed to fail, manual, skipped, canceled) and how long it ran; a watch with
  `show.jobs = "failures"` lists only the failures and gates, as the tray does. **Expand All**
  opens everything; only the newest pipeline opens by itself (#201, #204).
- **VS Code: how long a deploy has left.** A pipeline on its way to a deploy shows "about
  4m left" in the view and the status bar, from the watch's own history (#202).
- **VS Code: more notifications, and a pause.** `bridgewatch.notifications` picks
  `failures` (the default), `all` (deploys, recoveries and manual gates too) or `off`, and
  **Bridgewatch: Pause Notifications** silences them for an hour or until resumed. Token
  and sign-in warnings always show (#203).
- **VS Code: Retry, Play and Copy Failure.** On an account with `actions = true`, a failed
  job can be retried and a manual one started from its row, after a confirm, through
  `bridgewatch retry` and `play`; the extension still holds no token and calls no API
  itself. **Copy Failure** copies the same Markdown the tray copies (#205).
- **VS Code: Pipeline Actions from the status bar.** A click on the status bar offers the
  newest pipeline's page, the first failure's log and retry, Wait for This Commit, Show
  Watches and Restart; `bridgewatch.statusBarClick` set to `view` keeps the old click
  (#206).
- **VS Code: your commit.** The pipeline of the commit checked out in the workspace is
  marked in the view, and named in the status bar when its state differs from the newest
  pipeline's (#207).
- **VS Code: a running job's log is followed.** A log opens read-only, named after its job,
  and while the job runs it is read again every 5 seconds (`bridgewatch.followLogSeconds`)
  as long as its tab is visible, staying at the end if it was there (#209).
- **The whole log, with its sections and colours.** `bridgewatch log` takes `--lines N`
  (and `--all`, up to the log's last 4 MiB) instead of only the last 40 lines, and `--json`
  adds the log's sections (GitLab's collapsible sections, GitHub's groups) and how many
  earlier lines were left out; `--styles` adds each line's colours, bold, italic and
  underline. Each line is still cut after 500 characters, in the output and in a saved
  log alike. In VS Code a log tab reads the last 2000 lines (`bridgewatch.logLines`),
  folds its sections and lists them in the outline, shows its colours in the theme's
  terminal palette (`bridgewatch.logColours`), and has Refresh, Scroll to Bottom, Open in
  Browser and Save Log As on its title bar (#208, #211).
- **`bridgewatch config validate --json`, and config problems in VS Code.** The JSON lists
  every problem with its severity, key path, line and column. VS Code has **Open
  Configuration** and **Validate Configuration**, puts each problem on its line in the
  Problems panel, and checks again when the file is saved (#210).
- **Cancel, and retry a pipeline's failed jobs.** `bridgewatch cancel <job-or-pipeline-url>`
  and `bridgewatch retry <pipeline-url> --failed`, on an account with `actions = true` and
  after the same confirm as `retry` and `play` (`--yes` skips it). On GitHub a job's cancel
  cancels its workflow run, since GitHub cancels runs, not jobs, and the confirm says so.
  VS Code adds **Cancel Job**, **Cancel Pipeline** and **Retry Failed Jobs** to the rows
  they apply to, each after a modal confirm and through the CLI (#212).
- **GitHub steps.** A GitHub job's entry in `check --json` and `watch --json` carries its
  steps, and VS Code lists them under the job: a failed job opens on its steps, names the
  failing one in its tooltip, and a click on a step opens the job's log at its section
  (#213).
- **A display name for a watch.** `name = "Website"` on a `[[watches]]` entry is shown
  instead of its `id` in the popover, the CLI's text output, notifications and VS Code's view
  and status bar. The `id` stays what `--watch`, the state files and the JSON output use; the
  JSON gains a `name` only on a watch that has one. The default notification title starts
  with the name; a title of your own that says `{{watch.id}}` still says the id, and
  `{{watch.name}}` is there for it (#201).

### Changed

- Code scanning moves from GitHub's default setup to `.github/workflows/codeql.yml`, with
  the same languages (actions, JavaScript and TypeScript, Python and Rust) and the same
  `security-extended` queries. Default setup does not analyse a pull request from a fork,
  so the code scanning rule on `main` held every such pull request; the workflow analyses
  them like any other.

### Fixed

- **A child pipeline that outlives its trigger job no longer reads as passed.** Without
  `strategy: depend`, GitLab turns a trigger job green as soon as its child exists. A
  bridge walked into by `dive` then read `passed` while the child was still running, so a
  pipeline without a deploy marker showed the green outline check, and once the parent had
  finished its child was never looked at again, so a later failure was missed. The bridge
  now reads `running` until the child settles (or `awaiting_gate`, when only a manual job
  is left), at every level `dive.depth` reaches, and the pipeline is polled until then
  (#192).
- **A parent job that failed before the deploy is no longer excused by its namesake in a
  child.** When a child pipeline's job of the same name failed after the deploy marker,
  the parent's earlier failure was taken for that one, and the pipeline read `deployed` or
  `deployed_with_failure` instead of `failed`. Each job is now compared with the marker on
  its own (#193).
- **With `dive.depth` above 1, a failure in the lane that deployed is no longer called a
  sibling's.** When the marker was in a grandchild pipeline, the bridge it was under was
  listed in `sibling_failures`, so `sibling_failure = "ignore"` hid a failure in the
  deploying lane itself. Such a failure now takes the `post_deploy_failure` policy and is
  listed in `deploy_failures`, or in `post_deploy_failures` when it started after the
  marker, as one in the marker's own pipeline is (#196).
- **A pipeline waiting on a manual trigger job says so.** `gates` listed manual jobs only,
  so a pipeline parked on a manual trigger job, in the parent or in a child, named nothing
  and `notify.gate_opened` stayed silent. Manual trigger jobs are now listed too (#222).
- **A project URL on a GitLab served under a path**, such as
  `https://gitlab.example.com/gitlab/acme/app`, now names `acme/app` in `bridgewatch init`
  and in the setup wizard. It kept the server's own path (`gitlab/acme/app`), a project that
  does not exist (#195).
- **Two configurations no longer share one deploy estimate.** Deploy times were kept under
  the watch's `id` alone in the one `eta.json` a user has, so two configurations with a
  `main-push` on different projects mixed their samples, and a pipeline whose number had
  been seen in the other project was never measured. They are now kept per forge, server,
  project and watch. **After the upgrade a watch learns its estimate again**, from its next 3
  deploys: the old samples do not say which project they measured, so they stay in the file
  unused (#175).
- **One account's token warning no longer silences another's.** Token warnings were
  remembered under the account's name, so two configurations with a `gitlab` account on
  different servers, or with different tokens, suppressed or cleared each other's. They are
  now remembered per name, server and token source; no token, or anything made from one, is
  written. A warning already given is not repeated by the upgrade (#176).
- **Two processes saving at once no longer drop each other's records.** Saving `eta.json`
  and the notification ledgers is now one locked step across processes. A file system that
  cannot lock a file (some network mounts) is saved to without the lock, as before, and
  there two saves in the same few milliseconds can still lose a record. What the last poll
  could not save because another process was saving is tried again, for up to a second per
  file, before `check`, `wait` or `watch` exits and when the app quits or reloads its
  configuration; for that, SIGTERM now ends `watch` as Ctrl-C does, with the last verdict's
  exit code. **After upgrading, restart the app and every `watch` or `wait` still running**,
  the VS Code extension's included (reload its window): a process of an older version takes no
  lock, and while it runs it still overwrites what the newer ones save. For the ledger the
  loss was not a matter of timing: two `bridgewatch watch` processes (one of them the VS
  Code extension's, say) each wrote back their own copy, so what one had announced since
  the other started was forgotten and could be announced again after a restart. Nor does
  one trim what another still has on screen, also when the two show different branches
  under one watch `id` (#177).
- **The popover opens at the size of what it shows.** What changed while it was hidden was
  measured only once it was on screen, so it opened at the height it last had and then grew
  or shrank, and on Linux it was placed for that old height, which could leave its footer
  below the screen. It is now sized as its content changes, hidden or not, and placed for
  that size. The first open after a launch can still settle by a line or two (#119).
- **The setup wizard starts over once it is finished or skipped.** It reopened on the last
  run's Review step, with that run's answers. It now opens on step 1, filled in from the
  file as it is, and nothing typed in the last run is kept; one closed part way still keeps
  its place (#199).
- **The setup wizard's buttons stay on screen.** On a step taller than the window, the mouse
  wheel could scroll the whole page, the Back and Next row included, rather than the step
  (#199).
- **Settings describes the stored token as it is now.** The line under an account's token
  could say "Stored for" a server about an entry not tied to any yet, because it was read
  when the app started. It is read again whenever the window is focused (#199).
- **An old error no longer sits under the next question.** In Settings and the setup wizard,
  what the last action failed with goes when another one is asked for (#199).

### Deprecated

- **`bridgewatch.notifyOnFailure`** in VS Code: use `bridgewatch.notifications`. Until the
  next release, `false` still reads as `off` while `bridgewatch.notifications` is left at
  `failures` (#203).

### New Contributors

- @dantebo3010 made their first contribution in #215.

## [2.3.0] - 2026-12-18

bridgewatch 2.3 brings the verdict into VS Code. Bridgewatch for VS Code (preview) runs the
CLI you already use, with its configuration and sign-in, and shows the primary watch's
verdict in the status bar, the watches and their bridges in a side view, and a failure's
first failing line in a notification. It is on the Visual Studio Marketplace as
`distronode.bridgewatch`, released at the same version as the CLI. Underneath, date and time
handling moves off the unmaintained chrono onto jiff, the app moves to Tauri 2.13 (building
from source now needs Rust 1.92), the popover on Linux has one scrollbar again, and two
setup wizard bugs are fixed. Nothing in 2.3 changes a stored config or `check --json`; the
one breaking change is to `bridgewatch-core`'s Rust API, for anyone building on the library.

### Added

- **Bridgewatch for VS Code (preview).** A new extension in `editors/vscode/` that wraps the
  `bridgewatch` CLI with your existing configuration and sign-in: the primary watch's
  verdict in the status bar, a Watches view of watches, pipelines and their bridges (branch,
  age, commit and what started each), a notification naming the first failing line with
  **Open Log**, and **Bridgewatch: Wait for This Commit**, which waits on the workspace's
  checked-out commit in a notification you can cancel. It says what to do when the CLI is
  missing or an account needs signing in again. macOS and Linux; on Windows it says it is
  not supported yet. Install it from the Extensions view or with
  `code --install-extension distronode.bridgewatch`, and see [VS Code](docs/vscode.md).
  The release workflow publishes it to the Visual Studio Marketplace by trusted publishing,
  with short-lived OIDC credentials and no stored token (#174). It is not on Open VSX yet:
  that job stays off until its trusted publisher is set up, so in VSCodium and other
  editors built on VS Code, install the `.vsix` built from this repository.
- **Licensing information on every file.** Every source file carries an SPDX licence and
  copyright header, `REUSE.toml` covers the files that cannot take a comment, the licence
  texts are in `LICENSES/`, and CI runs `reuse lint` on every pull request (#126).
- **A desktop end-to-end run of the real app.** `tools/real-device/linux/e2e.sh` drives the
  real app on the Linux harness's private display, bus and keyring: the tray item and its
  menu, the tray glyph changing from failed to passed, the global shortcut, the popover,
  pause and resume, Settings and Quit. CI's coverage job runs it on an instrumented build
  (#164).
- **Governance, roadmap and published coverage.** `GOVERNANCE.md` says who decides what and
  how a release is made, `ROADMAP.md` what is planned and what is not, and
  [docs/coverage.md](docs/coverage.md) the measured coverage and how to reproduce it. A new
  CI job builds the Linux CLI and the frontend bundle twice and checks the bytes match
  (#105, #108, #118).

### Breaking

- **`bridgewatch-core`'s time types are jiff's.** For anyone building on the library (it is
  not published to crates.io), the public types that carried `chrono::DateTime<Utc>` now
  carry `jiff::Timestamp`: `Snapshot::last_poll`, `RequestLog::at`, the `with_clock` seams
  and `eta::elapsed_since`. The app, the command line and `check --json` are unaffected.

### Changed

- **Tauri 2.13, and Rust 1.92 to build from source.** The `@tauri-apps/api` and
  `@tauri-apps/cli` packages had moved to 2.13 while the Rust crates stayed on 2.12, and the
  Tauri CLI refuses to build when the two disagree on the minor version. The Rust side is on
  Tauri 2.13 now (tauri 2.13.1, tauri-build 2.8.1), which needs Rust 1.92, so building from
  source now needs Rust 1.92 or newer (was 1.90) (#166).
- **Off chrono, onto jiff.** `chrono` is unmaintained (RUSTSEC-2026-0543), so date and time
  handling in the core, the command line and the app now uses jiff's types (`Timestamp` for
  instants, `SignedDuration` for spans): the API's RFC 3339 times, the ages and durations,
  the parsing of token expiry headers and dates, the "Pause notifications" deadline and the
  snapshot's `last_poll`. jiff, which the advisory names,
  writes and reads a timestamp as RFC 3339 with serde, the same text chrono wrote, so
  `check --json` and the popover read as before, and a snapshot written by 2.2.0 still
  reads. Its durations measure the gap between two instants, so a hostile timestamp or
  window can no longer overflow the arithmetic. chrono is no longer built (#106).
- **Dependency updates.** notify 9.0.0, which the app uses to watch the config file, and
  which brings in xxhash-rust (BSL-1.0, accepted for that crate alone; its licence text is
  in the bundled third-party licences); jiff 1.1.1, rustls 0.23.48, keyring-core 1.1.0 and
  serde 1.0.230; in the frontend, @lucide/svelte 1.89.0, bits-ui 2.24.0, Svelte 5.60.2,
  Tailwind CSS 4.3.5, Vite 8.4.2 and other patch and minor updates; for the tests only,
  Vitest 5.1.2.

### Fixed

- **The popover on Linux has one scrollbar again.** It was sized at `100vh`, and on Linux
  WebKitGTK's `100vh` and the window's real height can differ once the popover is resized to
  fit its content, so the page itself scrolled as well as the job list: a second scrollbar,
  and the header scrolled out of view. The popover now fills its window by percentages and its
  page never scrolls; only the list does (#119).
- **A fast double click in the setup wizard sends one request.** Finish and the one-click
  setup took their busy flag only after their first wait, so a second click in that window
  sent a second save, or a second round of deploy-job reads. Both now take it before
  anything else (#128).
- **A wizard re-run keeps a config's own keyring item.** Detecting glab's or gh's token
  replaced any CLI-mode token source with the item it found, so a config whose token was
  its own keyring item was saved with glab's or gh's instead. The detected item is now
  adopted only when no source is set, or when the source is one an earlier detection gave.
  A config's own item is used only for its own instance: while the form names another
  instance it is dropped, so Test connection never sends it to another host, and it comes
  back on the file's instance (#130).
- **A repeated Settings notice is read out.** Settings cleared its notice and wrote the
  new text in the same task, and the WebKit web views on macOS and Linux can merge the two
  into no announcement at all, so the same notice twice in a row could go unread. The text now lands 100 ms
  after the clear (#113).

### Security

- **Crash reports always verify the server's certificate.** The opt-in crash reports
  were sent over the Sentry SDK's own HTTP client, which accepts any certificate when
  the environment variable `SSL_VERIFY` is `false`. They now go over a client
  bridgewatch builds, with certificate verification that nothing turns off, set up like
  the client every other request uses (no redirects followed, the same user agent and
  timeout). Its proxy settings change to match too: `HTTPS_PROXY` or `ALL_PROXY` is
  used for the report and `NO_PROXY` is honoured, while `HTTP_PROXY` alone, which the
  SDK's client also used for https, is no longer used for it (#112).
- serde_json 1.0.157, which fixes RUSTSEC-2026-0649 (a `RawValue` deserialized from a map skipped
  JSON validation), RUSTSEC-2026-0650 (parsing a `Value` from untrusted input could overflow the
  stack) and RUSTSEC-2026-0659 (a `bool` map key could produce a non-UTF-8 error message)
  (#157).
- url 2.5.9, for RUSTSEC-2026-0592: a stack overflow in `Url::origin` (#121).
- cookie 0.18.3, for RUSTSEC-2026-0594: private cookie nonces could repeat across a
  process fork. cookie is not a direct dependency; it arrives through Tauri. The same
  change moves off two yanked crates, async-executor 1.14.1 and yoke-derive 0.8.4 (#122).
- quinn-proto 0.11.19 and quinn-udp 0.5.16 in Cargo.lock, for RUSTSEC-2026-0523, -0524 and
  -0538, three QUIC denial-of-service advisories. Neither crate is built: they sit behind
  reqwest's optional HTTP/3 support, which nothing here turns on, but audits read the lock
  file (#118).

## [2.2.0] - 2026-11-19

bridgewatch 2.2 is an accessibility and polish pass over the popover, Settings and the
setup wizard. Focus is easier to see and goes where you expect, buttons and links read
clearly on Linux, and notices are announced to screen readers. Nothing in 2.2 changes a
stored config, the notification ledger or `check --json`.

### Changed

- **Focus rings you can see.** Every focus ring is drawn in the full ring colour at 2px,
  so it reaches the 3:1 that WCAG 1.4.11 asks for. Some were at 30 to 50% and fell to
  about 1.4:1.
- **Linux buttons and links pass contrast.** The Linux primary is Adwaita blue 4
  (`#1c71d8`), so white text on a filled button reaches 4.77:1, light and dark. In the
  Linux dark theme, link text uses the dark accent (`#78aeed`), at 5.2:1 or more on the
  window, card and popover backgrounds.
- **The popover strips' actions are buttons.** "Set up bridgewatch...", "Fix in
  Settings", "Open Settings..." and "Retry" are small outline buttons, like "Resume",
  instead of 11px underlined text.
- **Settings questions take focus and give it back.** A question with a field focuses
  the field, and one without (Remove watch, a confirmation) focuses Cancel. Closing it
  returns focus to the control that asked. The question is described by its message, and
  it no longer claims to be modal.
- **A first launch says so.** With nothing watched yet, the popover header reads "Not set
  up yet" instead of "unknown" with an age.
- **Notices are announced.** The popover and Settings notices are live regions that are
  always present, so a new notice, or the same one again, is read out. In Settings, a
  refusal or a failed reload reads in red, and a notice pointing at errors is cleared
  once an outside edit makes the file load. Reload says when the file it read does not
  load.
- **Watch header controls.** The disclosure keeps one name ("Show all rows of <watch>")
  and lets its expanded state speak, and it is a 24px target. Acknowledge is a plain
  action whose name says what a click does, and the header buttons have a visible hover.
- **One filled button in the setup wizard.** While the one-click list is offered, Next
  and "Sign in again" step down to outline buttons, so "Watch N projects" is the primary
  action. "Sign in again" is an outline button in Settings too.
- **Copy.** No em dashes in Settings notices, hints or the conflict banner. The new-watch
  question names the branch "main", and the project placeholder reads "group/project or
  owner/repo".

### Fixed

- **The one-click list lands in view.** After a sign-in, the wizard scrolled before the
  list had rendered, so the list ended up below the fold. It now scrolls once the list is
  on screen.
- **Quieter sign-in progress.** While waiting for a device sign-in, the "(checked N
  times)" count is no longer announced on every poll.

## [2.1.0] - 2026-11-15

bridgewatch 2.1 is the polish set. The popover can be driven from the keyboard, and an
optional global shortcut opens it from anywhere (X11 only on Linux). A failure you already
know about can be acknowledged, so the tray drops a level until the next new failure. Each
row shows its commit's title, and a wake from sleep polls at once. On GitHub, the setup
wizard writes a commit group, one row per push with the workflows every push must start,
and its deploy-marker suggestions look below the child pipelines. The release checks on
real devices are now in the repository, and rustix 1.1.6 clears RUSTSEC-2026-0486.
Nothing in 2.1 changes a stored config, the notification ledger or `check --json`.

### Added

- **The release checks on real devices are in the repository.** `tools/real-device/`
  holds the Linux and macOS check list run before a tag, and a Linux harness that runs the
  real app on a private Xvfb display, under a private D-Bus session, with a throwaway HOME
  and gnome-keyring and loopback GitLab stand-ins, so anyone can repeat the checks without
  touching their own desktop, keyring or config.
- **Acknowledge a failure in the popover, and the tray drops a level.** A failed primary
  watch has **acknowledge** on its header: the tray then draws it as
  `deployed_with_failure` (and an acknowledged `deployed_with_failure` as `deployed`),
  with "acknowledged" in the macOS tooltip, while the popover still says what the pipeline
  did. It is local state only, held in memory, and it ends on the next new failure: a
  newer pipeline, the same pipeline failing worse, or the failure going away. **undo**
  takes it back. `check --json` is unchanged; the app's snapshot gains `acknowledged`
  only while there is one.
- **Keyboard navigation in the popover, and an optional global shortcut.** ↓ and ↑ (or
  `j` and `k`) move between pipeline rows, landing on the commit link, where Enter opens
  the pipeline; Home and End go to the first and last row and `r` refreshes. A held `r`
  refreshes once, not once per key repeat, so it cannot raise a keychain or keyring
  prompt over and over; held arrows keep moving. The new `[ui].hotkey` (for example
  `CmdOrCtrl+Shift+B`, empty by default) shows or hides the popover from anywhere. Only
  the brief focus flicker of the shortcut's own show is ignored (60 ms at most): a click
  in another window right after it hides the popover as usual and keeps the focus there.
  On Linux the shortcut works under X11 only: a Wayland session gives apps no global
  shortcut, so there it fires only while an X11 window has the focus. The global shortcut
  is not yet tested on a real macOS or X11 desktop; report problems in an issue.
- **Commit titles on pipeline rows.** Each row in the popover shows its commit's first
  line on the sha's line. GitHub's runs carry it, so it costs nothing there; on GitLab
  it is one request per new commit (`/repository/commits/:sha`), at most three per watch
  per poll, asked once per commit. `[ui].commit_titles` (on by default) turns it off.
  Stored config, the notification ledger and `check --json` are unchanged: the CLI never
  asks for titles, and a row without one serialises as before.
- **The setup wizard writes a GitHub commit group.** On GitHub the watch step offers
  **One row per push**, which writes `group = "commit"` (and no `workflow`, since a group
  follows every workflow) and `expect`: the workflow files the newest three pushes on the
  branch ran, from one page of runs, with those every push ran ticked. A re-run sets a
  commit group on an existing watch when asked and never takes one away.

### Changed

- **A wake from sleep polls at once.** The wait between polls runs on the monotonic
  clock, which stops while the machine sleeps, so a laptop opened after an hour showed
  an hour-old view until the rest of the interval had run. The app, `bridgewatch watch`
  and `bridgewatch wait` now read the wall clock against the monotonic clock every 5
  seconds, and a jump of 10 seconds or more between two readings polls at once. No
  logind, D-Bus or other sleep notification is used.
- **The wizard's deploy-marker suggestions look below the children.** A deploy two
  levels down (a release pipeline that triggers the per-region deploys) was never
  offered; the walk now reads child pipelines three levels deep, breadth first, at most
  12 of them (each a request for its jobs and one for its bridges), labels a deeper job
  with the path to it (`trigger:release / trigger:eu`), and says when it stopped at the
  limit. A deeper child it cannot read costs only that branch.
- **Dependency updates.** secret-service 5.2.0, the Linux Secret Service client, with
  its upstream bug fixes; in the frontend, @lucide/svelte 1.70.0, bits-ui 2.20.6,
  Tailwind CSS 4.3.4, Vite 8.3.6 and other patch and minor updates; for the tests only,
  jsdom 31 and Vitest 5.1.

### Fixed

- **A GitHub Release carries its whole CHANGELOG section.** The release workflow's
  notes stopped at the first line that began with a link, so a section with one was cut
  short. It now stops only at the next version or at the link list at the end of the
  file.

### Security

- rustix 1.1.6 in Cargo.lock, for RUSTSEC-2026-0486: in 1.1.5 the xattr functions could
  mark unwritten bytes as initialised when given a zero-length buffer. rustix is not a
  direct dependency; it arrives through other crates, among them zbus, async-io, x11rb
  and tempfile.
- The unmaintained notices for zbus 5's zvariant, zbus_names and zvariant_derive
  (RUSTSEC-2026-0370, -0371 and -0372) stay accepted in `deny.toml` and
  `osv-scanner.toml`, which now name every path that brings zbus 5 in: Tauri's
  notification and opener plugins, notify-rust, secret-service and keyring's Secret
  Service store. The three crates live on inside zbus 6, so the notices clear only once
  none of these needs zbus 5; the next review is due by 2027-01-21.
- Every CI and release job starts with StepSecurity Harden-Runner in audit mode, which
  records each job's network calls, processes and file writes and blocks nothing.

## [2.0.0] - 2026-11-07

bridgewatch 2.0 signs in instead of asking for a token, keeps every stored token with the
server it was saved for, and says more with less noise. A new github.com or gitlab.com
account starts on **Sign in**, and one-click setup then offers your most recently active
projects with the top three ticked. `bridgewatch wait` blocks until a commit's pipeline has
a verdict and exits with its code, for scripts and coding agents. A failure notification
names the first failing line and opens the failed job when clicked; a failing pipeline is
announced once, a burst arrives as one, and a fix says "fixed again". `mine = true` shows
only your own pipelines, and token health warns before a token or sign-in expires. The
popover, Settings and the setup wizard have new layouts. Upgrading from 1.x: read
Breaking first, and [Upgrading from 1.x](https://github.com/distronode-corporation/bridgewatch/blob/main/docs/tokens.md#upgrading-from-1x).

### Breaking

- **Own tokens are bound to their server, and a changed `base_url` needs a new token.**
  A token saved for an account (`token = { own = true }`, from Settings or the wizard) is
  now stored with the server it was saved for and is sent to that server only. Before,
  changing an account's `base_url` (by hand, or with `bridgewatch init --account`) sent
  the stored token to the new host on the next poll. Now it is not sent: `check`, `watch`,
  `wait`, `log`, `retry` and `play` exit 70 and say which server the token belongs to, and
  in the app only that account's watches show the error.
- **1.x entries bind on first use.** A token stored by bridgewatch 1.x is tied to the
  server the account names the first time 2.0 uses it, before anything is sent. If that
  write fails, nothing is sent. The CLI binds too.
- **1.3 cannot read 2.0 entries, and refuses them without sending.** After a downgrade,
  paste the token again in 1.3's Settings; 2.0 binds it again later.
- **Sign-in is the default for new github.com and gitlab.com accounts** (see Changed).
  `bridgewatch init` with no token flag writes `token = { oauth = true }` for a new
  account there, where 1.x wrote `own = true`, and an account the file already has keeps
  its source instead of being rewritten to `own = true`.
- **`bridgewatch init` refuses to repoint an existing account to another host** unless
  `--account` names it (see Fixed). A script that relied on the derived account name
  being rewritten now gets an error.
- **`bridgewatch auth status` lists own-token accounts and exits 70 unless every account
  it lists is usable.** In 1.x it spoke only of sign-ins, so a file with an own token that
  is missing, or saved for another server, now makes it exit 70.
- **A failing pipeline is announced once.** "finished: failed" is no longer sent after
  its blocking-failure notice, and more jobs failing in the same pipeline say nothing
  more.
- **"Fixed again" replaces a push's other notifications** (`notify.recovered`, on by
  default): the first passing push after a failure sends one "fixed again" notification
  in place of its deploy and finish notifications. On a failing watch, a deploy is
  announced when its pipeline settles, not while post-deploy jobs still run. Set
  `notify.recovered = false` on a watch to keep 1.x's deploy and finish notifications
  for it.
- **More than three notifications in one poll arrive as one** in the app, titled
  "bridgewatch: N updates". `bridgewatch watch` still prints every one.
- **The default notification body and title change.** The body adds the first failing
  line as a second line, and the title ends in ", fixed again" for the new kind. A custom
  `notify.title` or `notify.body` is unchanged. `bridgewatch watch` prints the body's lines
  as one, joined by `; `, so a script matching its text output sees the longer line.
- **`bridgewatch watch` can print new notification kinds**, `recovered` and `token`, in
  its text lines and in `watch --json`.
- **Settings has five panes instead of seven tabs**, and the popover's **Debug**,
  **Settings…** and **Quit** moved to a footer (see Changed). Nothing in the file moves.
- **The `bridgewatch-core` API changes.** `token::set_own_token` takes the server's
  `base_url`, `token::TokenError` has a new `BoundElsewhere` variant and `ClientError` a
  new `Token` variant, and a stored own entry is a small document rather than the bare
  token, so a script that reads the keychain item sees the document.

### Added

- **`bridgewatch init --oauth` and `--oauth-client-id <id>`.** The second names an
  application of your own, as GitHub Enterprise Server and a self-managed GitLab need.
  When the file signs in, `init` ends by printing the next step,
  `bridgewatch auth login --account <name>`.
- **`bridgewatch wait`.** It waits until the pipeline for one commit has a final verdict,
  then exits with the same codes as `check`. `--sha` defaults to the current directory's
  `HEAD`. `--watch` can be left out when only one watch is configured, or only one is
  primary. `--timeout 10m` gives up and exits 124. `--json` prints the verdict as one
  object. A verdict is final only once nothing is in flight, because a post-deploy failure
  can still downgrade a deploy. A parked gate is final too, because only a person moves it.
  A commit that is not among the watch's rows is looked up directly by its sha. A skipped
  pipeline exits 4 at once, and an older pipeline is judged like any row. A commit with no
  pipeline yet is waited for, up to `--no-pipeline-grace` (10 minutes), then exits 4. A
  401, 403 or 404 exits 4 at once, the code `check` gives it, naming the account and the
  status. A 429, a 5xx or a dropped connection is retried on the usual backoff. Both
  durations are at most 365 days; a longer one is a usage error.
- **A "fixed again" notification** (`notify.recovered`, on by default). When a watch that
  was failing passes again, you get one notification that says so, in place of that
  push's deploy and finish notifications. While a watch is failing, its next deploy is
  announced when the pipeline settles, not while post-deploy jobs still run. While a newer
  pipeline is still running, a new push or a failed one being retried, an older green
  pipeline does not count as the fix; a failure that settles meanwhile still counts.
- **More than three notifications at once arrive as one.** It lists the first three
  titles, then "and N more"; the popover has the rest.
- **Pause notifications** in the tray menu, for one hour or until resumed. While notifications
  are paused, the popover says so and offers **Resume**. A pause lasts until the app quits.
- **Clicking a failure notification opens the failed job's page** (`notify.click`, which
  was computed but never delivered). macOS reports the click, and so does a Linux desktop
  whose notification server offers actions; Windows only while the toast is on screen,
  not from the Action Center. The link goes through the same host check as every other
  link the app opens.
- **The first failing line.** A failed job says why: GitLab's failure reason in words
  ("script failure"), or on GitHub the first failure annotation of the job's check run
  (`src/parser.rs:142: assertion failed`). It is the second line of a failure
  notification (`{{failure_line}}` in templates), and it is shown under the failed job in
  the popover. On GitHub it costs one request per failed run, for its first blocking
  failure under `[watches.jobs]`, and nothing for a passing run or on later polls. A fine-grained token needs Checks: read
  for it; without it the line is left out and nothing else changes.
- **Copy failure as Markdown** on a failed job in the popover: the job, where it ran, the
  first failing line in a code block, and the link.
- **My builds: `mine = true` on a watch** shows only the pipelines (GitLab) or workflow
  runs (GitHub) you started. GitLab is asked with `username=`, GitHub with `actor=`. You
  are the signed-in user, or for a token the token's owner, asked once with `GET /user`
  and remembered (a sign-in that names its user needs no request). The Settings toggle,
  "Only my pipelines", is in the watch's Source group.
- **Token health.** bridgewatch tells an expiring token from an expired, a revoked and an
  invalid one, and warns 72 hours and again 24 hours before an expiry, each warning once
  as a notification, and in a strip in the popover for as long as it is true. The expiry
  is GitLab's `expires_at` (`GET /personal_access_tokens/self`, asked once per token
  each time a poller starts), GitHub's `github-authentication-token-expiration` header
  (on every response, so no request of its own), or a sign-in's refresh-token expiry
  (the access token's for a sign-in that cannot renew). GitLab's 401 says whether a
  token was revoked or has expired; GitHub's does not, so a GitHub 401 reads as expired
  only past a known expiry. `bridgewatch auth status` shows each bound own token's
  expiry (one expiry lookup each) and says when a sign-in ends within 72 hours.
- **One-click setup in the wizard.** Once a sign-in or **Test connection** succeeds, the
  Account step lists your ten most recently active projects (GitLab `last_activity_at`) or
  repositories (GitHub `pushed_at`), newest first, with an optional "active 3h ago" label,
  and ticks the top three. **Watch N projects** gives each ticked one the best deploy
  marker the deploy step's ranking finds, then goes to Preferences and Review; Finish
  writes every watch in one atomic write, or none. The list is one request per account.
  Each watch is bound to the account that listed it: a list from another server is
  refused. Running it again adds no watch the file already has for that project and
  branch. The first watch added is primary unless the file already has one; the others
  are secondary. Choose **Next** instead to set up one project step by step.

### Changed

- **The default notification body** adds the first failing line on a second line when
  there is one. A custom `notify.body` is unchanged. `bridgewatch watch` prints the two
  lines as one, joined by `; `.
- **A failing pipeline is announced once.** The blocking-failure notice is now kept per
  pipeline, and "finished: failed" is not sent after it. The ledger an older version
  wrote is read as before, so an upgrade does not repeat a notice.
- **The default notification title** ends in ", fixed again" for the new kind. A custom
  `notify.title` is unchanged.

- **Sign-in is the default way to add an account.** On github.com and gitlab.com, where
  bridgewatch has its own application, **Sign in with GitHub** (or GitLab) is now what a
  new account starts on everywhere:
  - The setup wizard preselects it on a fresh start even when a gh or glab token was
    found. **Use gh's token** (or glab's) is still listed below it. The CLI's token is
    preselected only where sign-in needs a client id of your own, as on GitHub
    Enterprise Server or a self-managed GitLab.
  - Until now the preselection depended on which answer arrived first, so a found gh
    token could win over sign-in from one launch to the next. It is now decided from
    both answers, and never changes a choice you have already made.
  - Settings' **Add account** writes `token = { oauth = true }` for a new github.com or
    gitlab.com account, instead of bridgewatch's own entry.
  - `bridgewatch init` with no token flag writes `token = { oauth = true }` there for a
    new account, and `own = true` on any other host. An account the file already has
    keeps its token source on the same instance, as a re-run of the wizard does; until
    now a flagless `init` rewrote it to `own = true`. A kept source is not re-checked as
    though it had just been typed, an unknown key elsewhere in the file does not hide the
    account, and `--oauth` alone keeps an existing sign-in's client id.
  - In the wizard, the **Sign in** button sits directly under its option, before the
    alternatives. The section is called **Access**, and what a token must be allowed to do
    is said only while a token option is chosen.
- **The popover has a layout system.** Spacing sits on a 4px grid assigned by role, and
  the app uses four type sizes (15, 13, 12 and 11px) instead of seven. Small buttons are
  13px.
  - **The header is one line:** the state, a dot and how long ago the last poll was, with
    **Refresh** and **Pipelines** as icon buttons. **Debug**, **Settings…** and **Quit**
    moved to a footer.
  - **Each pipeline row has two lines.** The first is the ref and its age, and the second
    is the commit, what started it, the deploy job (now labelled "deploy job build") and
    the time estimate. The verdict is said once: the row's state shows only where the
    watch header doesn't already say it, and the deploy pill only where it adds
    something, so "deployed deployed" is gone.
  - **Bridge and job rows are in columns.** The name truncates, and the status and job
    count line up on the right. The trigger job, child pipeline and workflow run links
    are icons, each with the name a screen reader reads. The name keeps at least 12
    characters: a long status gives way first, and in a narrow popover "passed, with
    warnings" reads "warnings", with the full words in its tooltip and accessible name.
    A dead bridge says why in its status ("no child", "never started").
  - **Job tools are 12px words.** **log**, **retry** and **play** show on hover or
    keyboard focus, and always on a failed job.
  - **Watches are separated by space** instead of a tinted band and a rule.

- **The setup wizard's layout.** The access methods are cards, and the chosen method's
  controls (the sign-in button, the token field) sit inside its card instead of after
  the whole list. They stay one radio group: the arrow keys move the choice, and Tab
  goes from the chosen method into its field. The stepper labels only the current
  step, so no label is cut short ("Acco…", "Proj…") at the narrowest window; every step
  keeps its name for screen readers. Text is 13px throughout, with 15px step titles and
  12px hints, and the column is at most 560px wide. Fields that had a fixed width now
  shrink with the window.

- **Settings has a sidebar.** Five panes replace the seven tabs: **Accounts**,
  **Watches**, **General** (the icon and the app), **Verdict**, and **Advanced** (the log,
  and **Edit as text**). Settings opens on the pane you used last. The arrow keys, Home
  and End move between panes. The file's path, **Open file** and **Reload** are in a bar
  at the bottom, and **Setup wizard…** is at the foot of the sidebar.
  - **Every pane is grouped into cards** of rows, at most 600px wide: the name and its
    hint on the left, and the control on the right, or underneath when it needs the
    width. Numbers and menus are as wide as what they hold, not the whole window. Hints
    wrap at about 60 characters.
  - **An account starts with how it signs in**, then its server, then an **Advanced**
    group (API path, auth header, timeout, backoff), folded away. The chosen token
    source's details, including the "Stored for" line, sit in one panel, with its buttons
    in one row under it.
  - **A watch is split into groups** named after its settings: Source, Rows, Polling,
    Child pipelines, Deploy, Jobs and Notifications. Only Source starts open. The
    notification settings lose their "Notify:" prefix. **Add watch** is in the Watches
    pane's header.
- **Shared controls are 13px**, in every window. The setup wizard looks the same as
  before; its confirmation dialog, which did not get the wizard's 13px, now does.

### Fixed

- **A token problem stops only its own account in the app.** One account whose token is
  missing or bound to another server used to stop polling for every account, with the
  tray icon on unknown and "cannot start polling" in the strip. Now that account's watches
  carry the error and the others keep polling, as an account that is not signed in
  always did. The refused account is tried again on its own, in place, at 5 seconds and
  then at doubling intervals up to 5 minutes, and at once after a token is saved for it or
  on **Refresh now**: a locked keychain or a token command that timed out heals without a
  reload, and the other accounts keep their state throughout.
- **`bridgewatch auth status` lists own-token accounts too**: bound to which server, saved
  for another server, a 1.x value that binds on first use, or nothing stored. It exits 70
  unless every account it lists is usable.
- **A sign-in whose stored server, or whose account's `base_url`, is not an http(s) URL is
  never used.** Two such addresses used to count as the same server.
- **Settings says which server an own token is for.** The token field reads "Stored for
  X" and, when the account has since moved, "Stored for X; paste one for Y".
- **The setup wizard forgets a stored token when the instance changes**, as it does a
  sign-in. On a re-run it asks which server the stored token is bound to, so a config
  edited by hand to another host asks for a token too. The confirmation for moving an
  account to another host says an own token or a sign-in stays with the old host (it used
  to say the token would be sent).

- **`bridgewatch init` never moves a token source to another host.** The derived account
  name is the host's first label, so gitlab.com and gitlab.acme.com are both `gitlab`,
  and `init` for the second host rewrote the first account's `base_url` while keeping its
  token source. `init` now refuses to repoint an existing account to another host unless
  `--account` names it, and a source is kept only on the same instance.
- **`init` no longer suggests redirecting onto the config.** Its help, its last line and
  the README said to redirect the output, and a `>` onto the config empties it before
  `init` reads it. They now say to write a new file, check it and move it into place.
  The printed `auth login` step carries `--config` when it was given.
- **The wizard never uses the previous instance's CLI token.** After the instance changed,
  the old host's glab or gh token stayed preselected until the new detection answered, so
  **Test connection** in that gap could send it to the new host. A detected token is now
  tied to the instance it was found for.
- **Settings: signing in through a newly typed client id writes it.** A successful
  sign-in already switched an account to `oauth`. When the account signed in already but
  through another application, the new client id stayed unwritten until **Use this
  source** was pressed. That button is now hidden for the sign-in the file already uses.
  What is written is the client id the sign-in started with, even if the box was edited
  while the code was pending, and "Signed in as" is shown once, not twice.
- **The wizard counts a sign-in only for what it was made with.** A sign-in that finished
  after the client id or the instance changed still counted, and so did a stored one after
  either was edited on a re-run, so the file could name an application or an instance its
  tokens never came from, and the first poll asked to sign in again. The wizard now asks
  for a new sign-in instead.
- **A renamed account keeps its sign-in in the wizard.** A sign-in made after renaming the
  account, on a re-run or after an earlier sign-in, was stored under the old name, and one
  that finished after a rename while the code was pending was recorded under the new
  name, so the saved account had no sign-in either way. A sign-in is now stored under the
  name the form shows when it starts, and Finish moves it to the saved name when the
  account was renamed afterwards.
- **The wizard never keeps a hidden CLI token selected.** When the CLI's token had been
  picked and the instance changed to one where none is found, the option disappeared but
  stayed chosen, and **Next** could not go on. It now falls back to sign-in where the
  instance offers it, else to a pasted token.
- **`init` quotes the account name in the `auth login` step it prints**, so a name with
  a space can be pasted as it is.
- **The popover shrinks again when its content does.** It grew to fit new rows but never
  came back down, so after a watch was collapsed or its pipelines went, the window kept
  the old height with empty space below the last row. It is now sized to what the list
  holds, up to `ui.popover.max_height`, in both directions.
- **Settings: every tab label stays on one line.** At the narrowest window, **Edit as
  text** wrapped onto three lines.
- **A sign-in is sent only to the server that issued it.** `bridgewatch fixture record`
  read an account's stored sign-in and sent its access token to whatever `base_url` the
  file named at the time, even a server the sign-in was never issued by, and sent it as
  `PRIVATE-TOKEN`, which GitLab refuses for an OAuth token. It now records through the
  same client the poller uses: the token goes as `Authorization: Bearer`, and a sign-in
  issued by another server, or for another application, sends nothing and says to sign
  in again.
- **`auth status` and Settings no longer call an unusable sign-in "signed in".** A stored
  sign-in issued by another server than the account's `base_url`, or for another
  application than its client id, is never used to poll. `auth status` now prints
  `signed in for <server>, not <server>; run bridgewatch auth login --account <name>` for
  it and exits 70, and Settings says the sign-in is not used and offers to sign in again.
- **A token stored by bridgewatch 1.x stays with its old host when the account moves.**
  A 1.x token is tied to a server only when it is first used, so moving the account to
  another host before that tied it to the new host and sent it there, though the
  confirmation said it stayed behind. Now Settings, the setup wizard, `bridgewatch init
  --account` and a reload of a file edited in another editor tie it to the old host
  before the move. If the credential store is locked or cannot be read, the move is
  refused with its error and nothing is sent. A file edited while the app is not running
  is not seen as a move: the token is tied to the host the file names when it is first
  used, as before.
- **Linux: the popover fits its content and takes `ui.popover.width`.** GTK held a
  popover that is not resizable at the size it opened with, 440 by 720 (1000 with the
  token strip, past the 720 cap), so it never grew, shrank or narrowed. It is now as tall
  as its content up to `ui.popover.max_height`, in both directions, and as wide as
  `ui.popover.width`, and a reload applies a new width or cap at once. The popover still
  cannot be dragged to another size.
- **Linux: the tray says when notifications are paused.** The **Pause notifications**
  submenu kept that label, and **Resume** stayed greyed out, in the menu the panel reads,
  so a paused tray looked unpaused. The menu is now rebuilt when the pause starts or ends.
- **The setup wizard's review says "the token you pasted" only when one was.** Re-running
  it with the stored token kept said a pasted token was going into the keychain; it now
  says the stored token is kept.
- **macOS: the app stops raising Keychain dialogs of its own.** Settings read every own
  token to show whether one was stored, as soon as the app started and again after every
  save, and each read could put up a "bridgewatch wants to use your confidential
  information" dialog: eleven in two and a half minutes on one Mac. Reads made only to
  show a status (the stored-token line, the sign-in line, `bridgewatch auth status`) now
  never ask, and say "needs approval" instead; only accounts a watch polls are read, and a
  save that changes nothing about an account does not read it again. On Linux the same
  reads no longer unlock a locked keyring.
- **A cancelled Keychain prompt is not asked again on a timer.** After Cancel (or Deny)
  the account was retried 5, 10 and 20 seconds later, and every retry was a new dialog.
  It now waits, with a "the credential store's prompt was cancelled" strip and a
  **Retry** button in the popover; Retry, **Refresh now** or saving a token asks once
  more. A dismissed Linux unlock prompt is treated the same way. Other causes (a locked
  keychain, a Secret Service not up yet, a command that timed out) keep the timed retry.
- **macOS: clicking a failure notification opens the job.** No click on a notification
  reached the app on macOS: the notification library sends a notification without an
  action without waiting for an answer, so the click was dropped. A notification with a
  link now carries an **Open** button, and a click on it or on the banner opens the link.
  The app logs one line each time it opens a notification's link.
- **The popover says a refused account's reason once.** It was shown in the strip at the
  top and again under each of the account's watches; the strip now leaves out what a
  watch already shows.

## [1.3.0] - 2026-11-06

The CLI ships with every release: on npm as `bridgewatch`, and as three tarballs on the
release, signed and notarised on macOS. The `.dmg` is now notarised and stapled itself,
and the app is on Homebrew.

### Added

- **The CLI ships with every release.** `bridgewatch` is on npm: `npm install -g
  bridgewatch`, or `npx bridgewatch` to run it without installing, on macOS and on Linux
  with glibc 2.35 or newer, x64 and arm64. The package carries the native binary for each
  platform and a small launcher (Node.js 18 or newer) that refuses musl or an older glibc
  with a pointer to the GitHub downloads. The release also carries the CLI as three
  tarballs, `bridgewatch-cli_<version>_<target>.tar.gz` for `universal-apple-darwin`,
  `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, each holding the binary,
  `LICENSE`, `NOTICE` and `THIRD-PARTY-LICENSES-cli.txt`. The macOS binary is signed with
  the Developer ID and notarised. The npm package is built from those same tarballs and
  published with npm provenance, and the tarballs are covered by the release's provenance
  attestation, so a release now carries ten assets (was seven). `cargo install --locked
  --path crates/bridgewatch-cli` still builds it from source.
- **The app is on Homebrew.** `brew install --cask distronode-corporation/tap/bridgewatch`
  installs the release's `.dmg` on macOS.

### Changed

- **The `.dmg` is notarised and stapled itself**, not only the `.app` inside it, so
  Gatekeeper can check the download offline before it is opened.

### Fixed

- **`bridgewatch watch` stops on a Ctrl-C that arrives while it is polling.** One
  during the first poll used to kill the process before it had a verdict, and one
  during a later poll was dropped, so `watch` ran on. It now exits with the last
  verdict's code, or 4 (unknown) when there is none yet.
- **`{{ref}}` renders the ref name in notification templates.** It always rendered empty:
  `ref` is a Rust keyword, and the template context was built with `r#ref`, which MiniJinja
  keys as `r#ref`, so the documented `ref` variable was undefined. It now holds the same
  value as `{{pipeline.ref}}`, which was unaffected. A template that used `{{ref}}` and
  relied on it being empty will now show the ref.

## [1.2.0] - 2026-10-25

Crash reports that stay off until you say yes, the licence texts in every bundle, the
provenance attestation attached to the release, Tauri 2.12 (building from source now
needs Rust 1.90) and MiniJinja 3, and fixes for a pipeline that failed before its first
job reading green and for a quiet watch repeating a notification on every tick.

### Added

- **Opt-in crash reports.** The release builds can send a crash report to Distronode's
  Sentry organisation in the European Union (de.sentry.io) when the tray app panics, and only after the user says yes: the popover
  asks once, defaulting to **Don't send**, and **Settings → UI → Send crash reports**
  (`[ui].send_crash_reports`, unset until answered) changes the answer, taking effect at
  once. With no yes, no crash-report client is created. Home-folder names are replaced
  with `<user>` in every path in a report, and the user, IP and host name are dropped.
  The address is compiled in by the release workflow only (`BRIDGEWATCH_SENTRY_DSN`), so
  a build you compile yourself, or a fork's, never sends or asks. The release
  workflow also uploads the macOS `.dSYM`s and the Linux binaries to Sentry and records
  the release's commits, and the Linux binaries now keep their symbol table so a report
  names its functions. `sentry` 0.49.3 on rustls (no OpenSSL). Proved against a local
  stand-in server by `src-tauri/tests/crash_reports.rs`.
- **Licence files in every bundle.** The `.dmg`, `.deb`, `.rpm` and `.AppImage` now carry
  `LICENSE`, `NOTICE` and the licence texts of the third-party code built into them:
  `THIRD-PARTY-LICENSES-rust.txt`, generated by cargo-about from `Cargo.lock` under the
  same allow-list as `deny.toml`, and `THIRD-PARTY-LICENSES-npm.txt`, generated from the
  npm packages the frontend build actually keeps. On Linux they are in
  `/usr/share/doc/bridgewatch/` (`.deb`) or `/usr/share/licenses/bridgewatch/` (`.rpm`).
  Until now the packages shipped the binary, the icons and a `.desktop` file only.
- **The provenance attestation is attached to the release** as
  `bridgewatch_<version>.intoto.jsonl`, so `gh attestation verify --bundle` works
  offline.
- `.github/SUPPORT.md`, and a "Licence of contributions" section in `CONTRIBUTING.md`.
- `osv-scanner.toml`, mirroring the eight advisories `deny.toml` tolerates (same ids,
  same reasons), so OpenSSF Scorecard's Vulnerabilities check, which reads OSV and not
  `deny.toml`, honours them too.

### Changed

- **Tauri 2.12 on the Rust side too**, matching `@tauri-apps/api` and `@tauri-apps/cli`
  2.12: tauri 2.12.2 and tauri-build 2.7.1, with the plugins autostart 2.7.0,
  notification 2.5.1, opener 2.7.0 and positioner 2.4.0. Tauri 2.12 needs Rust 1.90, so
  building from source now needs Rust 1.90 or newer (was 1.88).
- **MiniJinja 3 renders the notification templates** (was 2.24). The shipped title and
  body render exactly as before. One thing a custom template can see differently: a list
  printed whole, such as `{{failures}}`, now uses Python-style quotes (`['a', 'b']`, was
  `["a", "b"]`); `{{failures | join(', ')}}` is unchanged and is the better spelling.
- The frontend build's source-map-js is 1.2.2 (GHSA-68fv-2mgg-jv7q, a denial of service
  through indexed source-map section offsets; build time only).
- The `.deb`'s Maintainer is `Distronode <opensource@distronode.com>`, and the `.deb` and
  `.rpm` name <https://www.distronode.com/open-source/bridgewatch> as their homepage.
- The example config and the test fixtures use a placeholder GitLab project id,
  `12345678`, and `scripts/record-fixture.sh` now requires the project argument instead
  of defaulting to one.
- The bug report form asks for the provider and host (GitHub.com, GitHub Enterprise
  Server, GitLab.com or self-managed GitLab) and the Linux architecture.
- `bridgewatch watch --json` prints each notification as a JSON line,
  `{"notify": {...}}`, between the snapshots. It used to print plain text there, which
  broke `| jq`.
- Usage mistakes exit 64: an unknown `--account` in `fixture record`, and a
  `fixture scrub` directory holding no recordings (which used to pass `--check`
  having read nothing).
- `init --token-command` takes everything after it, hyphenated arguments included, so
  `--token-command gh auth token --hostname ghe.example.com` works. Put it last.
- `scripts/record-fixture.sh` scrubs through `bridgewatch fixture scrub`, so the Rust
  allow-list is the only one (it now needs `cargo`), takes the project id from the
  recorded pipeline, and refuses a non-numeric pipeline id before any request.
- A host written with a default port or in upper case (`https://GitLab.com:443`) is one
  host everywhere: the CLI keyring item is `glab:gitlab.com:token`, and GitHub's next
  page is followed. Before, each place parsed the URL its own way.
- The notification ledger is written only when it changed, not on every tick, and the
  ledger and `eta.json` keep a symlink and the file's permissions when saved.
- `tauri.conf.json` no longer carries a version; Tauri reads `Cargo.toml`'s.

### Fixed

- **A pipeline that failed before it had a job read green.** A `.gitlab-ci.yml` that
  does not parse, or a GitHub run that ended `startup_failure` or `timed_out` with no
  jobs, showed the outline check and `check` exited 0. It is now a blocking failure,
  `pipeline failed`.
- **One quiet watch could repeat a notification on every tick.** Once the ledger held
  2000 keys, trimming dropped the smallest pipeline id, which next to GitHub's run ids
  was a quiet GitLab project's newest row: the key just recorded. Trimming now spares
  every pipeline still on screen.
- A GitHub secondary rate limit that arrived as a 403 with no `retry-after` read as
  "not authorised, check the token" and was retried within seconds. It is a rate limit,
  and waits a minute.
- **Forget** in Settings left the forgotten token in use until a restart; the account
  now stops polling. Saving or forgetting a token no longer freezes the tray while a
  Keychain prompt waits.
- A sign-in closed or double-clicked while starting went on polling the provider for up
  to 15 minutes.
- Opening the popover ran two polls back to back instead of one.
- An open job log was fetched again, and blanked, on every tick.
- A token command with a quoted argument (`sh -c "pass show …"`) was split on spaces
  when Settings saved it.
- Settings kept saying "valid" after another editor broke the file, said "Not signed
  in." when the keychain could not be read, and said nothing when **Open file**, the
  popover's **Pipelines** or **Overwrite** failed.
- An unreadable config file was reported as "no accounts defined" instead of the read
  error, and "hot reload is off" now says why.
- The wizard refused watch ids with a dot or a space that Settings and the core accept,
  and kept a pasted URL's `?tab=…` or `#…` in the project path.
- A notification template that fails to render warns once, not on every tick.
- `SECURITY.md` described bridgewatch as sending authenticated `GET` requests and
  nothing else, and as following no redirect. Since 1.0 it also signs in through the
  OAuth device flow, and since 1.1 it sends the opt-in retry and play `POST`s and follows
  one redirect, without credentials, to fetch a job's log. It now says so, and documents
  where sign-in tokens are kept, the `actions = true` gate and the log file.

### Security

- rustls-webpki 0.103.16 in Cargo.lock, for RUSTSEC-2026-0382 (CVE-2026-111943):
  0.103.15 could accept a certificate chain through one of the distrusted emSign
  intermediates, whose private keys are now public.
- webpki-root-certs 1.0.10 in Cargo.lock, for RUSTSEC-2026-0383 (the same emSign
  distrust): 1.0.9 still bundled the emSign ECC Root CA - G3. No target bridgewatch ships
  compiles it (it arrives through rustls-platform-verifier on wasm32 only), so this clears
  lock-based scanners and keeps a future target from picking up the old root.
- The frontend tests' undici is 8.12.2 (GHSA-xjj6-f33q-929c, a denial of service through
  excessive content-encodings; test time only, not in the app).

## [1.1.0] - 2026-09-27

### Added

- **Deploy ETA.** A running row now says how long this watch's deploys usually take and
  how far in this one is (`usually ~11m · 6m 30s in` in the popover, the same after the
  row in `bridgewatch check` and `bridgewatch watch`, and an `eta` object in their
  `--json`). It is learned with no extra API requests: each pipeline that deploys adds
  its push-to-marker-finished time, the median of the last 20 is shown once there are 3,
  and it is hidden when the row settles or has run past twice the usual time. Kept in
  `eta.json` beside the notification ledger and shared by the app and the CLI. On by
  default; `eta = false` on a watch, or the new **Deploy ETA** box in Settings, turns it
  off.
- **A log file.** The app now writes its log to a daily file as well as to stderr, in
  `~/Library/Logs/bridgewatch` on macOS and `$XDG_STATE_HOME/bridgewatch` (by default
  `~/.local/state/bridgewatch`) on Linux, keeping the last 7 days. A macOS app started
  from Finder or the Dock sends stderr nowhere, so until now it left no log at all. The
  tray menu's new **Open log folder** opens it. The level is unchanged: `RUST_LOG`
  still wins, then `[log].level`, then `warn`.
- **Linux arm64 and `.rpm` release assets.** Every release now ships a `.deb`, an `.rpm`
  and an `.AppImage` for both x86_64 and arm64 Linux, each built on Ubuntu 22.04 (the
  oldest GitHub runner per architecture), so the glibc floor stays 2.35 on both. The
  `.rpm` requires `/usr/bin/secret-tool`, which resolves to `libsecret` on Fedora and to
  `secret-tool` on openSUSE.
- **The end of a failed job's log, in the popover and on the command line.** A failed
  job (parent or child, GitLab or GitHub) gets a **log** button that shows its last 40
  lines under the row, as plain text with escape sequences, section markers and runner
  timestamps taken out, with a link to the full log. `bridgewatch log <job-url>` prints
  the same. Read on demand only, never polled, and at most 256 KiB of a log is read.
  GitHub serves a log from a signed storage URL: bridgewatch follows that one redirect
  itself, over https only, and sends no token there.
- **Retry and play, opt in.** With `actions = true` on an account, a failed or canceled
  job gets **retry** and a GitLab manual job gets **play**, each confirmed first, and
  `bridgewatch retry <job-url>` and `bridgewatch play <job-url>` do the same (`--yes` to
  skip the question, required without a terminal). Off by default: without it the
  client refuses every write before anything is sent. The token needs the `api` scope on
  GitLab or Actions: write on GitHub, and a GitLab sign-in made with `read_api` is asked
  to sign in again rather than sent. Every write is logged at `info`. The README's
  section [Retry and play](README.md#retry-and-play-opt-in) has the details.

### Changed

- **A tick's requests run side by side.** A watch's pipelines, each pipeline's jobs and
  bridges, the child pipelines behind them, and the watches themselves are fetched
  concurrently, at most 4 requests at a time per account, instead of one after another.
  Measured with `bridgewatch check` on one watch with a deep bridge fan-out, the
  requests after the pipeline list took 11 to 12 s one after another and 3.1 s now. Rows, notifications, the error a watch reports and the order of the
  Debug section's request list are exactly what the one-at-a-time poller produced.
- **Only the accounts a watch uses have their token resolved.** `bridgewatch check
  --watch <id>` no longer reads a credential (or raises a Keychain prompt) for an account
  that watch does not use, and a broken credential on such an account no longer fails
  it.
- **One universal macOS `.dmg`** (`bridgewatch_<version>_universal.dmg`) replaces the
  separate Apple Silicon and Intel downloads. It is signed and notarised as before, and
  the release checks that its binary carries both architectures.

### Fixed

Four of these were seen on real pushes to a GitLab parent/child project.

- **"Deployed" before anything shipped.** With several `deploy_markers`, the first one
  to succeed read as deployed while the others were still queued, so a push showed the
  filled check ~30 s in and ~20 minutes before the main deploy ran. A success now counts
  only once no other marker can still move: none is queued or running in a live
  pipeline, and no live trigger job that `dive` would walk into still has an unread
  child.
- **"Failed" at pipeline birth.** A trigger job that had not yet created its child
  pipeline read as a dead bridge, so every push went red on its first poll and raised a
  `blocking_failure` notification. It now reads by its own status (running, awaiting a
  gate, skipped or canceled), and only a trigger that settled without a child is dead.
- **"Deployed" announced more than once for one push.** The notification was keyed on
  the winning marker's name, which changed as later markers passed. It is now keyed on
  the pipeline, and a ledger written by 1.0.0 is still honoured, so upgrading does not
  repeat a deploy already announced.
- **A skipped pipeline hid the real verdict.** A push that matched no job's rules
  created a `skipped` pipeline that took the newest row and turned the icon `canceled`.
  Skipped pipelines are now passed over and do not count against `show.settled`. A
  canceled pipeline still shows.
- **The setup wizard offered check jobs as deploy markers.** A job whose name or stage
  leads with `verify`, `test`, `lint`, `check`, `validate` or `smoke` (for example
  `verify:origins_deploy_script`) is no longer offered.
- **A keyring lookup that never answers no longer stalls polling.** Reading another
  tool's credential (glab's or gh's empty-user item) now has the same 10 s limit as a
  token command, and running out of it is reported as the store not answering rather
  than as a missing credential.

## [1.0.0] - 2026-09-19

### Added

- **GitHub Actions.** An account takes `provider = "github"` (the default stays
  `gitlab`, so an existing file means what it always did), and `base_url`, `api_path`
  and `header` default to github.com's. GitHub Enterprise Server is `base_url` plus
  `api_path = "/api/v3"`. A GitHub watch names its repository as `owner/repo` and its
  `sources` are workflow events. It reads in one of two forms:
  - `group = "run"`, the default: one workflow run is one row, optionally narrowed to one
    workflow with `workflow = "ci.yml"` (a file name or a numeric id).
  - `group = "commit"`: every run one push started (same commit, event and branch,
    created within `fan_out_secs`, default 90, of the newest) is one row, with each run
    as a bridge. The verdict rules are the ones a GitLab parent pipeline gets, so a push
    that deployed while a sibling workflow failed reads `deployed_with_failure`, and
    `dive` selects workflows by name.
- **`expect`**, for a workflow that never started. On a commit group,
  `expect = ["ci.yml", "release.yml"]` names workflow files every push must start. Once
  the group has settled and its window has passed, a missing one is a dead bridge, read
  as a GitLab trigger job that created no child is; until then it is a pending job, so
  the row reads running rather than green. `config validate` warns about the shapes that
  would read a group dead for the wrong reason.
- **Setting up GitHub from the wizard, Settings and the CLI.** The wizard offers GitHub
  Actions beside GitLab, github.com or GitHub Enterprise, gh's keyring item when one
  exists (the empty-user item under `gh:<host>`, which follows `gh auth switch`),
  repositories by `owner/repo`, workflow events and an optional workflow. **Test
  connection** lists a classic token's scopes and warns when `repo` is missing. New
  GitHub watches poll at 30 s live and 120 s idle. `bridgewatch init` gains
  `--provider`, `--gh` and `--workflow`. Settings dims the keys that do not apply to an
  account's provider, and changing an account's provider drops the old provider's
  default `base_url`, `api_path` and `header` while keeping values you customised.
- **GitHub's rate limit is handled as one.** A 403 or 429 carrying
  `x-ratelimit-remaining: 0` or `retry-after` backs off until GitHub's reset time rather
  than being read as a bad token. Requests to GitHub are conditional (ETags, kept in
  memory), and an authenticated 304 does not count against the 5,000 an hour, so a
  settled GitHub watch costs nothing.
- `examples/github.toml`, a GitHub example beside the GitLab one, following this
  repository's own workflows in both forms.
- The job view links a bridge to the trigger job itself, beside the existing link to the
  child pipeline it created. They are different pages in GitLab and either can be the one
  that explains a verdict. A bridge with no URL shows no link.
- On macOS the tray tooltip names the current state, for example "bridgewatch: deployed".
  Linux has no tray tooltip, and its tray still reports the binary name as its title over
  D-Bus: the only lever Tauri 2 offers there draws text in the panel beside the icon.

### Changed

- API responses are fetched gzip-compressed. A 20-row pipelines list drops from 7550 bytes
  to 1480, and an installed build was measured at about 70 MB an hour while a pipeline is
  live, which matters on a metered connection.
- `[log].level = "info"`, the default, now says something. One line each time a
  configuration is loaded or reloaded, naming the file, its account and watch counts and
  the log level actually in force, and one line for every watch whose verdict changes.
  `debug` adds per-tick and per-request detail, never a token. The configuration line now
  survives a first run, where the setup wizard writes the file after startup.

### Fixed

- `bridgewatch init` and the setup wizard no longer add a second primary watch to a file
  that already has one. The new watch is written as `role = "secondary"`, with a note on
  stderr from the CLI and a note on the wizard's review step; `--primary`, or **Make
  this watch primary too** in the wizard, keeps it primary. A fresh config is written as
  before.
- `check --watch` and `watch --watch` now answer for the watches you name. Naming only
  secondary watches printed `icon: unknown` and exited 4 over a verdict that had been read
  perfectly well, so a failed schedule never exited 1. Without `--watch`, and in the tray,
  nothing changes: primary watches alone decide.
- Log output no longer carries ANSI colour escapes when stderr is not a terminal, so a
  piped `bridgewatch check` and the desktop app's lines in the systemd journal are plain
  text. `NO_COLOR` is honoured.
- The `bridgewatch` CLI now follows the logging rule the app and the README already
  described: `[log].level` applies to bridgewatch's own crates and leaves everything else
  at `warn`, and an empty `RUST_LOG` counts as unset instead of silencing the run. A
  non-empty `RUST_LOG` still wins whole.
- Configuration docs corrected where they contradicted the code, in the README, the
  example config and the hints the Settings window shows: `[icon].theme` describes the
  `<glyph>.png` and `<glyph>@1x.png` files that are actually read, and `deploy_markers`
  says that the order they are listed in decides which success is reported, not which
  job ran first.

### Removed

- The "First run" banner on the Settings accounts tab. Nothing has seeded an example
  config since the setup wizard replaced that, so the banner could never appear.

### Security

- On macOS a keyring token source with `user = ""` now asks for the item whose account
  is empty (`security find-generic-password -a ""`). It used to ask by service alone,
  and when a service holds more than one item macOS returns a named one: gh keeps two
  under `gh:<host>`, so the lookup could read a different account's token than the one
  configured once somebody ran `gh auth switch`. glab writes only one item, so its
  lookup reads what it always did.
- A GitHub account's links open on its web host (`github.com` for `api.github.com`, the
  server itself for Enterprise Server), matched by scheme, host and port like every
  other link; look-alike hosts, other ports and `gist.github.com` are still refused. A
  GitHub pagination `Link` that names another host is refused rather than followed, so
  the token never travels with it.
- quick-xml 0.38.4 -> 0.42.0 (through plist 1.10.1) for RUSTSEC-2026-0194 and
  RUSTSEC-2026-0195, found by the new `cargo deny` job before GitHub's database had them.
- CI now runs `cargo deny` (advisories, licences, sources), zizmor over the workflows,
  dependency review on pull requests and a weekly OpenSSF Scorecard.
- Release builds run in a tag-only `release` environment, which holds the macOS signing
  identity as its own environment secrets, so no branch workflow and no pull request can
  read it. `v*` tags are protected against being moved or deleted.
- A weekly job re-runs `cargo deny` and `npm audit --audit-level=high`. Advisories land
  against code that did not change, so a scan that only runs on a push never sees them.
  The npm audit covers the whole tree, dev dependencies included, because this is a Vite
  app and they are what gets bundled into the shipped frontend.
- Dependabot's patch and minor updates now enable GitHub auto-merge and land on their own
  once the eight checks the `main` ruleset requires have passed, dependency review among
  them. A major update waits for a person. The workflow triggers on `pull_request`, never
  `pull_request_target`, and never checks out the pull request's code.
- deny.toml now lists all seven unmaintained transitive crates by advisory id, each with
  the path it arrives by and what would retire it: proc-macro-error through Tauri's GTK 3
  stack, smartstring through rhai, and five unic crates through urlpattern and
  tauri-utils. `cargo deny` now judges unmaintained crates across the whole tree instead
  of only the workspace's direct dependencies, so those seven are tolerated by name and a
  new abandoned crate anywhere fails CI. No dependency changed.

## [0.1.0] - 2026-09-18

First release. GitLab only, macOS and Linux.

### GitHub support is coming

GitHub Actions is planned for 0.2 and is deliberately not in this release. bridgewatch's
value is walking a parent pipeline through its trigger jobs into the child pipelines.
GitHub has no parent/child pipelines: a push fans out into independent workflow runs,
related only by commit (`head_sha`) and event. Until bridgewatch has a commit-group
mapping that assembles those runs into one unit, a GitHub mode would be the same
per-workflow status dot other monitors already show.

### Added

- **Bridge-aware pipeline reading.** Walks a parent pipeline's trigger jobs (bridges)
  into their child pipelines and reads the child job lists, `dive.depth` levels deep,
  selected by `dive.bridges`, `dive.exclude` and `dive.only_when`. A bridge whose child
  was never created is reported as dead.
- **Source-aware watches.** Each watch filters by ref (exact, glob or `re:` regex) and by
  pipeline source, so pushes, schedules and preflight branches on one project are
  separate watches. Primary watches drive the tray icon and notifications; secondary
  watches only add rows. With several primary watches the worst state wins, and
  validation warns about it.
- **Deploy verdict from marker jobs.** `deploy_markers` names the jobs whose success
  means "deployed", found in the parent or any dived child. `sibling_failure` and
  `post_deploy_failure` (`downgrade`, `fail`, `ignore`) decide what a failure elsewhere
  does to a successful deploy. A marker that failed counts as a failure even when the job
  was allowed to fail.
- **Eight icon states**: `unknown`, `failed`, `deployed_with_failure`, `deployed`,
  `running`, `canceled`, `parked_gate`, `succeeded_no_deploy`. A pipeline whose job lists
  could not be read is `unknown`, never green. Monochrome template glyphs on macOS,
  coloured on Linux, remappable per state with `[icon].states`, or replaced from a theme
  directory of PNGs.
- **Per-job classes** through `[watches.jobs]` (literal or `re:` keys, first match wins):
  `gate`, `warning`, `blocking`, `ignore`. The table applies to bridges too. `gate` does
  not excuse a gated job that ran and failed.
- **Full job view in the popover.** Every pipeline row expands into the parent's jobs
  and one row per bridge with its child's jobs, grouped by stage in pipeline order, with
  a status dot, a live marker and a locally ticking duration per job. Expansion survives
  refreshes. `[ui].jobs` (`all` by default, or `failures`) and a per-watch
  `watches.show.jobs` choose what is listed. Jobs carry `started_at`, `finished_at` and
  `duration`.
- **Faster live polling.** `poll.live_secs` defaults to 5 s (idle stays 60 s). Opening
  the popover polls at once when the last poll is at least 2 s old, and the popover shows
  "updated Ns ago". GitLab offers no push channel to a desktop app, so this is polling;
  the per-tick request cost is documented in the README.
- **First-run setup wizard.** Opens when there is no config file at the default path:
  account and token (glab's keyring item detected when present, a pasted token, an
  environment variable or a command), a connection test that names the user and warns
  about project tokens and missing `read_api`, a project list or typed id/path/URL,
  branch and sources with optional schedule and preflight watches, suggested deploy
  markers, notifications and poll speed, and a review of the exact `config.toml`. Always
  skippable ("Skip, I'll edit config.toml" writes nothing). Re-openable from the tray
  menu and Settings, and on an existing file it edits rather than replaces.
- **`bridgewatch` CLI** (`crates/bridgewatch-cli`, built from source): `check` and
  `watch` (with `--watch`, `--json`, `--fixture`, and `--ticks` on `watch`), `init`
  (the wizard from flags: offline, prints and never writes), `config path`, `config
  validate`, `config schema`, `config dump`, `fixture record` and `fixture scrub`.
  `--config` is accepted before or after the subcommand.
- **Documented exit codes.** 0 deployed or green, 1 failed, 2 deployed with failure,
  3 running, parked or canceled, 4 unknown, 64 usage error, 70 other error, 78 bad
  configuration. Verdict codes and error codes never overlap.
- **`crates/bridgewatch-core`**, a Rust library with no Tauri dependency: config, token
  resolution, GitLab client, verdict engine, poller and notifications, tested against
  pipelines recorded from a real project and put through a personal-data allow-list.
- **Tauri 2 GUI.** Tray icon per state; popover with per-watch rows, the job view, an
  error strip and a Debug section (config path, last poll, request log); Settings with
  Accounts, Watches, Icon, Verdict, UI and Log tabs plus an "Edit as text" tab with
  diagnostics by line and column; tray menu with Show status, Open pipelines page,
  Refresh now, Reload config, Open config file, Settings, Setup wizard, Launch at login
  and Quit. No Dock icon on macOS. UI built on shadcn-svelte components (vendored) and
  Tailwind CSS 4, following the OS light or dark appearance, with a popover vibrancy
  material on macOS.
- **GUI and file parity.** Every config key has a Settings control and every control a
  key, enforced by a test against the generated JSON Schema.
- **Config editing that keeps your file.** Reads and writes go through `toml_edit`, so
  comments and key order survive a GUI save. The file is hot-reloaded; an invalid file
  leaves the last good configuration running and shows its errors. GUI saves are
  compare-and-swap, so an open Settings window cannot overwrite a change made on disk.
  Unknown keys and values that name nothing are warnings, not errors.
- **Credential sources**: an OS keyring item (including glab's, stored with an empty
  user name, with its `go-keyring` wrapper unwrapped), bridgewatch's own keyring entry
  (the default), an environment variable, or the first line of a command's output (no
  shell, stdin closed, 10 s timeout). A literal token in the config file is refused.
- **Security checks in the shell.** Writing a command token source, or sending a
  credential to a host it has not been sent to before, needs an explicit confirmation
  described by the Rust side. Every link opens through one Rust function that allows
  only the scheme, host and port of a configured account. The web views hold no plugin
  permission beyond events. HTTP redirects are refused so a token never follows one, and
  a plain `http://` base URL off loopback is warned about.
- **Launch at login** through the OS login item, reflected in the tray menu, Settings and
  the config file.
- **Logging**: `[log].level` applies to the app and is re-applied on reload; a non-empty
  `RUST_LOG` wins.
- **`[verdict].script`**: an optional sandboxed Rhai script (no file imports, no `eval`,
  capped operations and call depth) that replaces the built-in rules. A failing script
  yields `unknown`.
- **Resilience.** A failed token resolution or poller build retries with backoff (5 s
  up to 300 s) instead of stopping; a crashed poll loop is restarted and reported; a tray
  image that fails to draw falls back to a visible glyph and is re-asserted periodically.
- **`examples/distronode.toml`**, a complete worked configuration with three watches.
- **Release assets**: `.dmg` for Apple Silicon and Intel (signed with the Distronode
  Corporation Developer ID and notarised by Apple), `.deb` (depends on
  `libsecret-tools`) and `.AppImage` for x86_64 Linux, built on Ubuntu 22.04, each with a
  GitHub build provenance attestation.

### Known limitations

- Glob and regex refs, and watches with more than one source, are filtered client-side
  over the newest page of pipelines (30 to 100), because GitLab filters `ref` by exact
  name only.
- Desktop notifications cannot open a URL when clicked (the Tauri notification plugin
  passes only title, body, icon and sound), so `notify.click` has no effect yet.
- No poll on wake from sleep; opening the popover polls at once.
- The CLI is not included in the release assets.
- The wizard's deploy-marker suggestions look at the parent and direct children only.
- Reading a glab keyring item for a self-managed instance follows glab's
  `glab:<host>:token` naming, which has not been checked against a live install.
- Windows is not targeted.

[Unreleased]: https://github.com/distronode-corporation/bridgewatch/compare/v2.4.0...HEAD
[2.4.0]: https://github.com/distronode-corporation/bridgewatch/compare/v2.3.0...v2.4.0
[2.3.0]: https://github.com/distronode-corporation/bridgewatch/compare/v2.2.0...v2.3.0
[2.2.0]: https://github.com/distronode-corporation/bridgewatch/compare/v2.1.0...v2.2.0
[2.1.0]: https://github.com/distronode-corporation/bridgewatch/compare/v2.0.0...v2.1.0
[2.0.0]: https://github.com/distronode-corporation/bridgewatch/compare/v1.3.0...v2.0.0
[1.3.0]: https://github.com/distronode-corporation/bridgewatch/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/distronode-corporation/bridgewatch/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/distronode-corporation/bridgewatch/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/distronode-corporation/bridgewatch/compare/v0.1.0...v1.0.0
[0.1.0]: https://github.com/distronode-corporation/bridgewatch/releases/tag/v0.1.0
