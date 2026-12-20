# Bridgewatch for VS Code

Your CI verdict in the status bar. Bridgewatch tells you whether a push to GitLab CI or GitHub
Actions actually deployed, with every downstream pipeline as a bridge, instead of the raw
pipeline status. This extension shows what the `bridgewatch` command-line tool sees, inside
VS Code.

It wraps the CLI: it runs `bridgewatch watch --json`, `wait --json` and `log --json` and shows
their answers. It uses the CLI's own configuration file and sign-in, so a watch you set up
for the tray app or the CLI shows here unchanged, and the extension holds no token of its own.

![The Watches view: main-push deployed with a failure in its Android bridge, opened to the failing stage with the failing job, how long it ran and its first failing line, the skipped and manual jobs beside it, and the verdict in the status bar](https://raw.githubusercontent.com/distronode-corporation/bridgewatch/main/docs/images/vscode-watches.png)

## Features

- **The verdict in the status bar.** The primary watch's verdict with its icon: deployed,
  passed with nothing to deploy, deployed with something failed, failed, running, waiting at
  a manual gate, canceled. Click it for Pipeline Actions: the newest pipeline's page, the
  first failure's log and retry, Cancel Pipeline or Retry Failed Jobs, Wait for This
  Commit, Show Watches and Restart.
- **The Watches view.** Watches, then their pipelines, then every job by stage and each
  bridge and child pipeline, with the age, commit, branch and what started it (push,
  schedule, merge request). Each job has its own icon (passed, running, failed, allowed to
  fail, manual, skipped, canceled) and how long it ran; a failed one shows its first
  failing line. A GitHub job lists its steps, and clicking one opens the job's log at the
  step. Click a job to read its log, in its colours, with its sections folded and
  in the outline, and Refresh, Scroll to Bottom, Open in Browser and Save Log As on the
  tab; a running job's log is followed while its tab is visible. A watch's `show.jobs = "failures"`
  (or `[ui] jobs` for every watch) lists only the failures and gates, as in the tray. **Expand All** opens
  everything.
- **Notifications.** When a primary watch fails, a notification names the first failing
  line, with **Open Log** and **Open in Browser**. Set `bridgewatch.notifications` to `all`
  for deploys, recoveries and manual gates too, or `off`; **Bridgewatch: Pause
  Notifications** silences them for an hour or until resumed.
- **Retry, Play, Cancel and Copy Failure.** On an account with `actions = true`, retry a
  failed job, start a manual one or cancel a running one from its row, and cancel a
  running pipeline or retry the failed jobs of one that failed or was canceled from its row
  or its child pipeline's, each after a confirm, through `bridgewatch retry`, `play` and `cancel`. Copy
  a failure as the same Markdown the tray copies.
- **Your commit.** The pipeline of the commit you have checked out is marked in the view,
  and named in the status bar when its state differs from the newest pipeline's.
- **Bridgewatch: Wait for This Commit.** Takes the commit checked out in your workspace and
  waits for its pipeline to reach a verdict, in a notification you can cancel.

## Install

Search for Bridgewatch in the Extensions view, or run
`code --install-extension distronode.bridgewatch`. Then install the CLI as below.

## Requirements

- macOS or Linux. On Windows the extension says it is not supported yet and does nothing
  else.
- The `bridgewatch` CLI, on your `PATH` or set in `bridgewatch.cliPath`. The extension is
  released with the CLI of the same version and reads the JSON that version writes, so keep
  the two in step.
  See [Install](https://github.com/distronode-corporation/bridgewatch#install); the
  quickest is `npm install -g bridgewatch`.
- A configured watch and a signed-in account, which the
  [quick start](https://github.com/distronode-corporation/bridgewatch#quick-start) and
  [Setup and sign-in](https://github.com/distronode-corporation/bridgewatch/blob/main/docs/setup.md)
  walk through. Check it with `bridgewatch check`.

When the CLI is missing, the configuration cannot be read, or an account needs signing in
again, the status bar says so and a message offers the fix: the install guide, the setup
guide, or `bridgewatch auth login` in a terminal.

## Settings

| Setting | Default | What it does |
|---|---|---|
| `bridgewatch.cliPath` | empty | The `bridgewatch` CLI to run, as an absolute path. Empty finds it on your `PATH`, then in the usual install directories. |
| `bridgewatch.configPath` | empty | A `config.toml` to use instead of the CLI's own lookup, passed as `--config`. |
| `bridgewatch.statusBarClick` | `actions` | What a click on the status bar does: `actions` (Pipeline Actions) or `view` (the Watches view). |
| `bridgewatch.notifications` | `failures` | Which notifications to show: `failures`, `all` (deploys, recoveries and manual gates too) or `off`. Token and sign-in warnings always show. |
| `bridgewatch.logLines` | `2000` | How many of a log's last lines a log tab reads; `0` reads every line of its last 4 MiB. |
| `bridgewatch.logColours` | `true` | Show a log's colours, bold, italic and underline. The 16 named colours follow the theme's terminal colours. |
| `bridgewatch.followLogSeconds` | `5` | How often, in seconds (2 to 300), an open log of a running job is read again while its tab is visible; `0` reads a log once. |
| `bridgewatch.notifyOnFailure` | `true` | Deprecated: `false` reads as `notifications: off` while that is left at `failures`. |

`cliPath` and `configPath` are machine settings: they can be set in your user or remote
settings, never in a repository's workspace settings, so a repository cannot choose the
program the extension runs.

## Commands

- **Bridgewatch: Show Watches**
- **Bridgewatch: Pipeline Actions**
- **Bridgewatch: Wait for This Commit** (off in a workspace you have not trusted)
- **Bridgewatch: Restart the Watch**
- **Bridgewatch: Expand All**
- **Bridgewatch: Open Configuration** and **Validate Configuration**: the config file, and
  its problems in the Problems panel at their line and column (checked again on save); a
  problem with no place in the file, such as no file at all, is shown in a message
- **Bridgewatch: Pause Notifications** and **Resume Notifications**
- On a log tab: **Refresh Log**, **Scroll to Bottom**, **Open Job in Browser** and
  **Save Log As...**
- **Bridgewatch: Show Output**: the CLI's own log lines, with tokens in the known GitLab and
  GitHub formats (and `Bearer`, `PRIVATE-TOKEN` and `token=` values) removed.

## Privacy

The extension sends nothing anywhere itself and collects no telemetry. The `bridgewatch`
CLI it runs talks to the GitLab and GitHub servers in your configuration, as it does on its
own.

## More

- [Bridgewatch on GitHub](https://github.com/distronode-corporation/bridgewatch)
- [The CLI's commands and exit codes](https://github.com/distronode-corporation/bridgewatch/blob/main/docs/cli.md)
- [Icon states and verdict rules](https://github.com/distronode-corporation/bridgewatch/blob/main/docs/verdicts.md)
- [Issues](https://github.com/distronode-corporation/bridgewatch/issues)

Apache-2.0. Bridgewatch is made by Distronode Corporation.
