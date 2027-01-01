# VS Code

Bridgewatch for VS Code puts the verdict in VS Code's status bar and the watches in a side
view. It wraps the `bridgewatch` CLI rather than reimplementing it: it runs
`bridgewatch watch --json` for as long as VS Code is open, and `wait --json` and
`log <job-url> --json` when you ask, and it shows their answers. It reads the CLI's
configuration file and uses the CLI's sign-in, so the watches you set up for the tray app or
the CLI show here unchanged. The extension stores no token.

The extension's source is in [`editors/vscode/`](../editors/vscode/). It runs on macOS and
Linux; on Windows it shows "Bridgewatch for VS Code is not supported on Windows yet" and
does nothing else.

## Install

1. Install the CLI and set up a watch: [Install](../README.md#install) and the
   [quick start](../README.md#quick-start). `bridgewatch check` should print a verdict.
2. Install the extension. From 2.3.0 it is
   [**Bridgewatch**](https://marketplace.visualstudio.com/items?itemName=distronode.bridgewatch)
   (publisher `distronode`) on the Visual Studio Marketplace: search for Bridgewatch in the
   Extensions view, or run

   ```
   code --install-extension distronode.bridgewatch
   ```

   Keep it at the same version as the CLI. It is on
   [Open VSX](https://open-vsx.org/extension/distronode/bridgewatch) too, for VSCodium and
   other editors built on VS Code. To build it from this repository instead, run `npm ci` and
   `npm run package` in `editors/vscode/` (the second needs `npm ci --ignore-scripts` in
   `.github/publish/` first), then **Extensions: Install from VSIX...** with the
   `bridgewatch-<version>.vsix` it writes.

The extension finds `bridgewatch` on your `PATH`, then in `/opt/homebrew/bin`,
`/usr/local/bin`, `~/.cargo/bin`, `~/.local/bin` and `~/.npm-global/bin` (VS Code started
from the Dock or a desktop launcher often has a shorter `PATH` than your shell). Set
`bridgewatch.cliPath` to an absolute path to choose one.

## The status bar and the Watches view

![The Watches view: main-push deployed with a failure in its Android bridge, opened to the failing stage with the failing job, how long it ran and its first failing line, the skipped and manual jobs beside it, and the verdict in the status bar](images/vscode-watches.png)

The status bar shows the verdict of the primary watches with the icon for its
[state](verdicts.md): with one primary watch, that watch's; with several, the overall verdict
the CLI computes across them, and the tooltip lists each.

Click it for **Bridgewatch: Pipeline Actions** (also in the Command Palette), a list built
from the latest snapshot for the primary watch (or, in a config with no primary watch, for
one of the others), asking first which watch when there are several:

- when the newest pipeline failed, or deployed with something failed beside it, **Open
  Log** of its first failure (first in the list, with the failing line underneath) and, on
  an account with `actions = true`, **Retry** it, through the same confirm as the view's
  [Retry](#retry-play-and-cancel);
- on an account with `actions = true`, **Cancel Pipeline** while the newest pipeline runs,
  or **Retry Failed Jobs** once it has failed or was canceled, through the same confirm;
- **Open Pipeline** in the browser, with its commit, branch, source and age underneath;
- **Wait for This Commit** (not in a workspace you have not trusted), **Show Watches**
  and **Restart the Watch**.

What does not apply is left out. Set `bridgewatch.statusBarClick` to `view` to have the
click open the Watches view instead, as it did in 2.3.

While a primary watch is running toward a deploy and the CLI has an estimate for it (the
`eta` it adds once the watch has deployed at least three times), the status bar says how
long is left, `running, about 4m left`, or how far past the usual time it is, `running, 2m
over`, and the tooltip adds how long its deploys usually take. The pipeline's row in the
view says the same. Between snapshots the time ticks from your clock every 15 seconds, and
it goes away when the pipeline settles. Whether there is an estimate is the CLI's call, as
in the tray app.

A watch is shown by the `name` its config gives it, or by its `id` when it has none (see
[Configuration](configuration.md#reference)), in the view, the status bar, the pickers and
the messages. A named watch's `id` is in its tooltip.

The view lists each watch, its pipelines newest first, and under each pipeline the jobs of
the parent pipeline and then every bridge with its child pipeline's jobs. Which jobs follows
the watch's `jobs` setting (`show.jobs`, else `ui.jobs`, see
[Configuration](configuration.md#reference)), as in the tray app: with `all`, the default,
every job except an ignored one, grouped by stage in pipeline order (on GitHub, which has
no stages, as one list); with `failures`, only the verdict's jobs (blocking failures,
failures allowed to fail, and manual gates), and only the bridges that have something to
show. Each job has its own icon and words, as GitLab Workflow draws them:

| Job | Icon | Words |
|---|---|---|
| passed | check | passed |
| running or pending | spinner | the status, `running` or `pending` |
| failed | error | its first failing line, or `failed` |
| failed, allowed to fail | warning | its first failing line, or `failed, allowed to fail` |
| manual | pause | manual |
| skipped | step over | skipped |
| canceled | slash | canceled |
| a status this version does not know | question mark | the status |

A stage takes the icon of its most pressing job: a failure that blocks, then a running job,
then a manual one, then a failure allowed to fail, then anything else. Within a stage the
failures that block come first, and the other jobs keep the pipeline's order. A pipeline shows
its age and what started it (push, schedule, merge request), then its branch, which is left
out when every pipeline of the watch is on the same one (the watch's tooltip names it
instead); hover for the full commit and the failures. A job shows how long it ran first, so
a narrow side bar cuts off the end of its failing line rather than the time. Primary
watches open expanded, secondary ones closed, and within a watch only the newest pipeline
opens by itself, with any bridge and stage that holds a failure; **Expand All** on the
view's title bar opens everything, and **Collapse All** closes it again. Clicking a job
opens its log in a read-only editor tab named after the job (a job that has not started
says it has no log yet), and clicking a bridge with nothing under it opens its pipeline in
the browser.

A log tab holds the last 2000 lines (`bridgewatch.logLines`; `0` reads every line of the
log's last 4 MiB), and its header says when earlier lines were left out or the log was
longer than what was read. GitLab's collapsible sections and GitHub's groups (each step's
`Run ...` group is the step) fold, and are the tab's outline, so the breadcrumbs and **Go
to Symbol in Editor** move between them. The tab's title bar has **Refresh Log** (read it
again into the same tab), **Scroll to Bottom**, **Open Job in Browser**, and, in its `...`
menu, **Save Log As...**, which writes the text shown to a file you pick. The tab's URI
carries only a number the extension gave it, never the job's URL or a config, so a link to
a `bridgewatch-log:` document can show only a log you opened. A CLI from before
`--lines` is read the old way, the last 40 lines.

The log's colours, bold, italic and underline show in the tab (`bridgewatch log
--styles`), unless `bridgewatch.logColours` is off. The 16 named ANSI colours are the
colour theme's terminal colours (`terminal.ansiRed` and so on), so they follow a theme
change; a 256-colour or 24-bit colour is shown as the log gives it. The text itself is the
same either way: the colours are decorations on it, not part of it.

The log of a job still running is followed: read again every 5 seconds
(`bridgewatch.followLogSeconds`) while its tab is visible, until the job finishes, then
once more. The header says it is following; a tab scrolled to the end stays at the end as
lines arrive, and one scrolled up stays where it is. A tab in the background is not read
until it is shown again, and a closed one is not read at all. A read that fails is retried
after 5, 10, 20, 40, then every 60 seconds, and the header says why; it is never a
notification. The read after the job finished is retried the same way, up to 5 tries; if
none works, the header says so and **Refresh Log** reads it again. Each read is the same `bridgewatch log <job-url> --json`, one at a time per
log, with the config of the run that reported the job and the watch's account.

![A running pipeline opened with Expand All: each stage and job with its icon and time, the running test:unit job's log followed in an editor tab, and the time left to the usual deploy in the status bar](images/vscode-running.png)

**Open Log** and **Open in Browser** are also in the context menu of the rows they apply
to. A page is opened only on the host of its watch's account, also from a notification, a
log or the answer of **Wait for This Commit**; a link anywhere else is refused with a message.

### GitHub steps

A GitHub job lists its steps under it, each with its own icon and how long it ran, in
GitHub's words (`queued`, `running`, `skipped`, `failed`, `timed out` and so on; a passed
step shows only its time). A job that failed with a failed step opens on its steps, and its
tooltip names the step: `failed at step 4: Run cargo test`. Clicking a step opens its
job's log, in the same tab as the job's, scrolled to the step's section (GitHub's `Run
...` group for a `run:` step); when the log read has no such section, because the step
printed nothing or the line limit left it out, the tab opens as it would for the job.
GitLab has no steps, so its jobs have nothing under them. The steps come from the CLI's
JSON; see [Steps](github-actions.md#steps).

![A failed GitHub job opened on its steps, the failed step marked, and its log opened at that step's section, in its colours](images/vscode-steps.png)

## Your commit

The extension follows the commit checked out in each of the workspace's git repositories,
through VS Code's built-in git extension. A pipeline row for that commit starts with `your
commit` (with the folder's name when the workspace has several folders), in its
description and its tooltip. When a primary watch has a pipeline for it, the status bar
tooltip leads with it ("your commit 4cfaced: running (main-push)"), and when its state
differs from the newest pipeline's, the status bar text names it too:
`main-push: deployed · 4cfaced: running`. Checking out another commit moves the mark at
once, without a new snapshot.

The watches stay the config's: nothing is added for a branch you check out, and a commit
that no watch lists changes nothing and makes no request. It is off in a workspace you
have not trusted, as Wait for This Commit is.

## Retry, play and cancel

On an account with `actions = true` ([Retry and play](retry-and-play.md)), a job row offers
**Retry Job** on a failed or canceled job, **Play Job** on a GitLab manual job and **Cancel
Job** on a running one, as an icon on the row and in its context menu. A pipeline row, and
a child pipeline's bridge row, offers **Cancel Pipeline** while it runs and **Retry Failed
Jobs** once it has failed or was canceled; **Pipeline Actions** in the status bar offers
both for the newest pipeline. A watch whose account does not have `actions` shows none of
them, and GitHub has no manual jobs, so no Play there.

GitHub cancels workflow runs, not jobs, so **Cancel Job** on a GitHub job cancels its whole
run, and its question says so. Canceling a GitLab pipeline can cancel the pipelines it
started with it, also ones the view does not show, and the question says so ("Cancel
pipeline #512 on main-push? Pipelines it started can be canceled with it, also ones not
shown here."). **Retry Failed Jobs** on GitLab runs the failed and the canceled jobs again;
child pipelines it already started are left as they are (the question says so when it has
any), and each child is acted on from its own row. These run `bridgewatch cancel <url>
--yes` and `bridgewatch retry <pipeline-url> --failed --yes`, with `--account` naming the
watch's account, so two accounts on one host are never mixed up.

Each asks first, in a dialog naming the job or pipeline, where it is and the watch ("Retry
job test:unit in pipeline #42 on main-push?"), because the extension then runs
`bridgewatch retry <job-url> --yes` (or `play`), and `--yes` skips the CLI's own question.
Cancel sends nothing. The run uses the config of the watch run that reported the job, like
Open Log. While it runs, the row's icon spins and another click on it does nothing; then a
message says what the CLI answered, and the next snapshot shows the new state (the
watch is not restarted). If the account does not allow actions after all, the message says
so, with **Setup Guide**; any other refusal (a token that cannot run jobs, a sign-in that
expired) is reported as for any other run.

The extension never sends a write itself: the CLI holds the sign-in, and its
`actions = true` check refuses the write before any token is read, whatever asks for it.

**Copy Failure as Markdown**, in a failed job's context menu, puts the same Markdown on the
clipboard as the tray's copy button: the job, the project and pipeline it ran in, its first
failing line in a code block, and its link. It needs nothing from the account.

## Notifications

![A failure notification naming the failing job and its first failing line, with Open Log and Open in Browser](images/vscode-failure.png)

When the CLI reports a blocking failure (secondary watches never notify), a notification names the job and
its first failing line, with **Open Log** and **Open in Browser**. The CLI decides what
notifies and when, as it does for the tray app ([Notifications and noise](notifications.md)),
so the same rules about noise apply.

`bridgewatch.notifications` chooses how much of that reaches VS Code:

| Value | What shows |
|---|---|
| `failures` (default) | Failures only, as above. |
| `all` | Every notification the CLI emits under the config's `notify` and `[watches.notify]` rules: failures as errors; deploys, recoveries, started and finished pipelines and batches as information; a pipeline parked at a manual gate as a warning. Each offers **Open in Browser** when it has a link, and a gate also **Show Watches**. |
| `off` | None. The status bar and the view still show everything. |

The 2.3 setting `bridgewatch.notifyOnFailure` is deprecated: until the next release,
`false` there still reads as `off` while `bridgewatch.notifications` is left at `failures`.

**Bridgewatch: Pause Notifications** silences every notification for an hour or until
**Bridgewatch: Resume Notifications**, like the tray's pause. While paused, the status bar
tooltip says until when. Nothing is saved up for later: what arrives while paused is only
written to the output channel.

When an account's token or sign-in is about to expire, has expired or was revoked, a
warning says so, with **How to Sign In**, whatever `bridgewatch.notifications` says and
even while paused.

## Wait for This Commit

![The cancellable progress notification of Wait for This Commit, with the CLI's latest progress line](images/vscode-wait.png)

**Bridgewatch: Wait for This Commit** (in the Command Palette and on the Watches view's
title bar) reads the commit checked out in the workspace's git repository and runs
`bridgewatch wait --sha <commit> --json`. The notification shows the CLI's progress and has
**Cancel**. When the pipeline reaches a verdict, a message says what it was, with
**Open Log** for a failure. With more than one watch and no single primary, it asks which
watch to wait on. In a multi-root workspace it uses the folder of the active editor, or asks.

It is off in a workspace you have not trusted, because it reads that workspace's git
repository.

## When something is missing

![The status bar reading "bridgewatch: CLI not found" and a message offering the install guide and the settings](images/vscode-missing-cli.png)

| Status bar | What happened | What the message offers |
|---|---|---|
| `bridgewatch: CLI not found` | No `bridgewatch` on the `PATH` or at `bridgewatch.cliPath`. | **Install Guide**, **Open Settings** |
| `bridgewatch: sign in` | An account is not signed in, or its sign-in expired or was revoked. | **Sign In in a Terminal** (runs `bridgewatch auth login --account <name>`; offered when the CLI's message names the account), **How to Sign In** |
| `bridgewatch: check config` | The CLI could not read its configuration (exit 78). | **Open Configuration**, **Setup Guide**, **Show Output**, **Restart** |
| `bridgewatch` with a disconnected icon | The watch stopped for another reason. The extension restarts it, waiting 1, 2, 4 and so on up to 60 seconds between tries. | No message: the status bar tooltip says what happened, and **Bridgewatch: Show Output** has the details |

![The status bar reading "bridgewatch: sign in" and a message naming the account, with Sign In in a Terminal](images/vscode-sign-in.png)

A message is shown once per distinct problem, not on every retry. The extension's log is in
the **Bridgewatch** output channel (**Bridgewatch: Show Output**); it holds the CLI's own log
lines, with tokens in the known formats removed: GitLab (`glpat-` and its other
prefixes), GitHub (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`), and the value
after `Bearer`, `PRIVATE-TOKEN` or `token=`. Other text is logged as the CLI wrote it.

## The configuration file

**Bridgewatch: Open Configuration** opens the file the extension's runs read
(`bridgewatch.configPath`, else `$BRIDGEWATCH_CONFIG`, else the CLI's default path). When
there is no file there it creates none and offers the setup guide instead.

**Bridgewatch: Validate Configuration** runs `bridgewatch config validate --json` and puts
each problem in the Problems panel at its line and column, as an error or a warning, with
the key it is about. A file with no problems clears the panel. Saving the file checks it
again, without a message. A problem with no place in the file, such as no file at all, is
shown in a message instead. A CLI from before `--json` says it does not know the flag, and
the message says so.

![Validate Configuration on a config with an unknown account and a base_url ending in a slash: the error and the warning in the Problems panel, each at its line and column, and squiggles in the file](images/vscode-config-problems.png)

There is no "show the effective configuration" command. `bridgewatch config dump` prints
the file with its defaults filled in, and the file can hold text a person typed that is a
secret (the arguments of a `token = { command = [...] }`, or a user and password in a
`base_url`), so the extension does not open its output in an editor.

## Settings

| Setting | Default | What it does |
|---|---|---|
| `bridgewatch.cliPath` | empty | The CLI to run, as an absolute path (`~` is expanded). Empty searches as above. |
| `bridgewatch.configPath` | empty | A `config.toml` to pass to the CLI as `--config`. Empty uses the CLI's own lookup: `$BRIDGEWATCH_CONFIG`, then the platform config directory (`bridgewatch config path`). |
| `bridgewatch.statusBarClick` | `actions` | What a click on the status bar does: `actions` opens Pipeline Actions, `view` the Watches view. |
| `bridgewatch.notifications` | `failures` | Which notifications to show: `failures`, `all` or `off` (see [Notifications](#notifications)). |
| `bridgewatch.logLines` | `2000` | How many of a log's last lines a log tab reads; `0` reads every line of its last 4 MiB. |
| `bridgewatch.logColours` | `true` | Show a log's colours, bold, italic and underline. The 16 named colours follow the theme's terminal colours. |
| `bridgewatch.followLogSeconds` | `5` | How often, in seconds (2 to 300), an open log of a running job is read again while its tab is visible; `0` reads a log once. |
| `bridgewatch.notifyOnFailure` | `true` | Deprecated: `false` reads as `notifications: off` while that is left at `failures`. |

`cliPath` and `configPath` are machine-scoped: VS Code reads them from user or remote
settings and ignores them in a workspace's `.vscode/settings.json`, so opening a repository
cannot change the program the extension runs. Changing either restarts the watch.

## How it runs the CLI

- Every run is a direct process spawn with an argument list, never through a shell, so no
  setting or commit is ever interpreted as shell text. The one exception is **Sign In in a
  Terminal**, which types `bridgewatch auth login` into a terminal you can see, so that you
  can answer it; every value in that command is single-quoted. It passes `--config` with
  the absolute path of the file the extension's own runs read (`bridgewatch.configPath`,
  else `$BRIDGEWATCH_CONFIG`, else the platform default), so the terminal's directory,
  shell and environment cannot change which file it signs in for.
- `watch --json` prints a snapshot per change and a line per notification. The extension
  reads them line by line, keeps a half-received line until it is complete, and skips (and
  logs once) a line that is not valid JSON or is over 8 MiB, without stopping the watch.
- If the watch exits, the extension restarts it with backoff, except after a configuration
  or usage error, which needs you to change something first.
- While a watch is being replaced (a restart, or a changed setting), its snapshots are
  ignored, but a notification it prints is still handled like any other (logged, and
  shown under the rules in Notifications), judged against that run's own last snapshot:
  the CLI has already recorded it as delivered and would not raise it again.
- An action on something a run reported uses that run's config, even if the setting has
  changed since: Open Log (from the view or a notification), the watches Wait for This
  Commit offers, and a sign-in prompt's terminal.
- When VS Code closes the window or disables the extension, every process it started is
  sent `SIGTERM`, then `SIGKILL` after three seconds.
- The extension never writes a token or the configuration file to its log.

## Remote development

The extension runs where the workspace is (`extensionKind` `workspace`): in a Remote SSH or
container window it runs the `bridgewatch` CLI on the remote machine, with that
machine's configuration and sign-in.
