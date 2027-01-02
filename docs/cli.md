# CLI

The CLI runs the same core as the GUI, so anything the icon knows it can print: in a
shell prompt, a status bar or a script. Install it with npm or from the release
tarballs (see [Install](install.md#install)), or build it with Rust 1.92 or newer, from a clone of
this repository:

```
cargo install --locked --path crates/bridgewatch-cli
```

The CLI does not depend on Tauri, so it needs none of the GUI build packages.

```
bridgewatch check                        # resolve every watch once, print a summary
bridgewatch check --watch main-push      # only this watch (repeatable)
bridgewatch check --json                 # the whole snapshot as JSON
bridgewatch check --fixture <dir>        # answer from a recorded fixture, no network, no token

bridgewatch watch                        # poll until Ctrl-C, one line per change
bridgewatch watch --json                 # one JSON object per line: a snapshot per change of a
                                         # pipeline, a job or a step,
                                         # {"notify": {...}} per notification
bridgewatch watch --json --read-only     # a snapshot per poll; announces nothing and keeps no
                                         # record of what it saw
bridgewatch watch --ticks 3              # stop after three ticks

bridgewatch wait                         # block until HEAD's pipeline has a verdict, exit with it
bridgewatch wait --sha 4cfaced --watch main-push --timeout 20m --json
bridgewatch wait --no-pipeline-grace 15m # give up (exit 4) if no pipeline appears by then
bridgewatch wait --fixture <dir>         # answer from a recorded fixture, as check does

bridgewatch auth login --account <name>  # sign in (the OAuth device flow)
bridgewatch auth status [--account <name>]
                                         # who each account is signed in as; own tokens' servers
bridgewatch auth logout --account <name> # forget the sign-in

bridgewatch init --project group/project --glab --deploy-marker deploy:production
                                         # print the config the wizard would write
bridgewatch init --provider github --project octo-org/octo-repo --gh --workflow ci.yml
                                         # the same for a GitHub repository
bridgewatch config path                  # the config file in effect
bridgewatch config validate [--json]     # every problem, with line and column
bridgewatch config schema                # JSON Schema for editor completion
bridgewatch config dump                  # the config with every default filled in

bridgewatch fixture record <pipeline-id> [--out <dir>] [--account <name>] [--project <id|path>] [--list]
bridgewatch fixture scrub <dir>... [--check]

bridgewatch log <job-url> [--account <name>] [--json] [--lines <n> | --all] [--styles]
                                         # the last 40 lines of a job's log (or n, or all)
bridgewatch retry <job-url> [--account <name>] [--yes | -y]
bridgewatch play <job-url> [--account <name>] [--yes | -y]
                                         # retry a job, or start a manual one (GitLab)
bridgewatch cancel <job-url | pipeline-url> [--account <name>] [--yes | -y]
bridgewatch retry --failed <pipeline-url> [--account <name>] [--yes | -y]
                                         # cancel a job or a pipeline; retry a pipeline's failed jobs
                                         # (on GitLab its canceled jobs too)
```

**`config validate --json`** prints `{"path", "ok", "problems"}` on stdout and nothing on
stderr, with the same exit codes as the text form (0, or 78 when the file cannot be used).
Each problem has `severity` (`error` or `warning`), `path` (the key, such as
`watches.0.ref`, or `""` for a syntax error or a missing file), `message`, and 1-based
`line` and `column`, which are `null` when the problem has no place in the file. The VS
Code extension reads it to fill the Problems panel.

A GitHub job in `check --json` and `watch --json` also carries its `steps`, described in
[GitHub Actions](github-actions.md#steps); no other field changes, and a job without steps
has no `steps` key.

A watch in the JSON names its `account`, for `--account` when two accounts share a host.
`watch --json` prints a line when anything in the snapshot but its times changed, so its
reader sees every job and step move. Each of its snapshots also has `origins`, and so has the
answer of `wait --json`: by the name of each configured account, the scheme, host and port of
its pages (for GitHub the website and the API). A reader that opens a watch's links can keep to
the ones of that watch's `account`.

`--config <path>` (or `-c`) is accepted before or after any subcommand. `watch` does not
write the GUI's notification ledger; it keeps its own, `notify-cli.json`. Several `watch`
processes at once (one in a terminal, one started by the VS Code extension) share that one:
each tells its own reader everything, and a save keeps what the others recorded. Ctrl-C or
SIGTERM stops `watch` with the last verdict's exit code. See
[What the ledger remembers](notifications.md#what-the-ledger-remembers).

**`watch --json --read-only`** is for a program that only shows the watches, beside others that
announce them: the [pane for Claude Code](../editors/claude-code/README.md) runs it. It prints no
`{"notify": ...}` line and writes neither `notify-cli.json` nor the deploy times in
[`eta.json`](app.md#deploy-eta), so a `watch` that starts later still announces what this one saw.
The estimates it prints come from the times the others recorded. It prints the snapshot on every
poll, changed or not, and ends at the first poll that finds nobody reading, with the last verdict's
exit code: so it does not outlive a program that crashed. One thing is still saved, as by every
command: a [sign-in](../SECURITY.md#sign-in-tokens-oauth) that runs out is renewed, and the new one
is stored, because the old one may not work any more. Without `--json` it is a usage error
(exit 64), as the flag itself is for an older CLI.

**`wait`** is for scripts and coding agents: push, then `bridgewatch wait`, and the exit
code says whether it went green and whether it deployed, with the codes `check` uses
(see [Exit codes](#exit-codes)). It waits for one commit, `--sha` (7 or more hex digits)
or else `git rev-parse HEAD` in the current directory, on one watch, `--watch <id>`, which
may be left out when only one watch is configured or only one is primary. It polls with
the same core, rules and intervals as `check` and `watch` and stops at the newest pipeline
for that commit once nothing in it is in flight: a row that already reads `failed` while
other jobs run is not final yet, because a deploy can still follow. A pipeline parked at
a manual gate is final (exit 3), since nothing moves until somebody presses it. A commit
that is not among the watch's rows (they keep only the newest settled pipelines, and
never a skipped one) is looked up directly by its sha. If its pipeline was skipped, `wait`
exits 4 with "pipeline for <sha7> was skipped". If its pipeline is older than the rows, it
is judged like any row and exits with that verdict's code. A commit with no pipeline yet is
waited for, since a fresh push often has none for a minute or two. If there is still none
after `--no-pipeline-grace` (10 minutes by default), it exits 4 with "no pipeline for <sha7>
after 10m", and so it does when a pipeline that was there is deleted and none takes its
place for that long. A pipeline that has ended with a job in a status bridgewatch does not
know also ends the wait with exit 4, and the message says which job and which status. A
request that no retry will fix ends the wait at once with exit 4, the code
`check` gives the same answer: a 401 or 403 (a token that is refused or lacks the scope),
a 404 (no such project, or one the token cannot see), or a sign-in that has to be redone.
The message names the account and the status. A 429, a 5xx or a dropped connection is
retried on the usual backoff. `--timeout <dur>` (`90s`, `10m`, `1h30m`, or seconds) gives
up with exit 124, the code `timeout(1)` uses. Both durations are at most 365 days; a longer
one is a usage error (exit 64). stdout carries only the answer: one line, or
with `--json` one object, `{"watch", "account", "sha", "state", "exit", "timed_out", "reason",
"pipeline", "origins"}`, where `reason` says why there is no verdict or why it is `unknown` (or is `null`) and `pipeline` is
the row as `check --json` prints it (or `null`). A watch with a `name` in the config adds
`"name"`, and the text form says that name instead of the id. Progress goes to stderr, once
per change. It only reads from GitLab or GitHub, so a token with read scope is enough, it
reads only that watch's account's token, and it keeps no notification ledger. On this
computer it does write: like `check`, it adds the deploy times it learns to the shared
[`eta.json`](app.md#deploy-eta).

```
git push && bridgewatch wait --timeout 30m && echo "shipped"
```

**`init`** is the wizard without the UI or the network. It takes `--provider` (`gitlab`,
the default, or `github`), `--project` (required; an id, a path or a project URL on
GitLab, `owner/repo` or a repository URL on GitHub), `--base-url`, `--account`, `--ref`,
`--watch-id`, `--workflow` (GitHub only), `--source` (repeatable; a workflow event on
GitHub), `--deploy-marker` (repeatable), `--schedule`, `--preflight <glob>` (GitLab
only), `--primary`, `--live-secs`, and one token source (`--oauth`, `--oauth-client-id
<id>`, `--glab`, `--gh`, `--token-env <var>`, `--token-keyring <service>` or
`--token-command <program> <arg>...`). With none, an account the file already has keeps
its source, and a new one gets `oauth = true` on github.com and gitlab.com and `own =
true` elsewhere. `--token-command` takes everything after it, arguments starting with `-`
included (`--token-command gh auth token --hostname ghe.example.com`), so it goes last. It reads no token, fetches nothing and writes nothing: it prints the file
to stdout, and if a config file already exists it prints that file edited, with its
comments and other watches kept. When that file already has a primary watch, the new
watch is added as secondary with a note on stderr; `--primary` keeps it primary. A new
GitHub watch polls at 30 s live and 120 s idle unless `--live-secs` says otherwise.
Once it reads right, write it to a new file, check it, and move that over the config.
Never redirect it onto the config itself, which the shell empties before `init` reads it.

**`log`, `retry` and `play`** take a job's page URL, as the popover links to it:
`https://<host>/<group>/<project>/-/jobs/<id>` on GitLab (a `base_url` with a path prefix
included) or `https://github.com/<owner>/<repo>/actions/runs/<run>/job/<id>` on GitHub.
The URL is matched to a configured account by its host, the same rule links are opened
by; when two accounts share a host, `--account` names one. `retry` and `play` are writes:
they need `actions = true` on the account (exit 78 otherwise, before any token is read),
ask `Retry job ... ? [y/N]` on the terminal, and without a terminal refuse unless `--yes`
is given (exit 64). Answering no exits 1 and sends nothing. `play` on a GitHub account is
a usage error.

**`cancel`** and **`retry --failed`** are writes with the same rules. `cancel` takes a
job's page URL or a pipeline's: `https://<host>/<group>/<project>/-/pipelines/<id>` on
GitLab, `https://github.com/<owner>/<repo>/actions/runs/<run>` on GitHub. On a pipeline's
page it cancels that pipeline (a GitHub workflow run). GitLab can cancel the pipelines it
started with it, when their trigger jobs depend on them, and the question says so. On a
job's page, GitLab cancels that one job; GitHub cancels workflow runs, not jobs, so
`cancel` on a GitHub job's page cancels the job's whole run, and its question says so.
`retry --failed` takes a pipeline's page URL and runs its failed jobs again: GitLab's
pipeline retry (its failed and canceled jobs), GitHub's re-run of failed jobs (and the jobs
that need them) as a new attempt. Child pipelines a pipeline already started are not
retried with it: act on each from its own URL. GitHub acts on a run as it is now, never on
one attempt, so a run's `/attempts/<n>` page is refused with the run's own URL (64), and a
cancel from the page of a job of an earlier attempt sends nothing. `retry` without `--failed` on a pipeline's page, or with it on a job's, is
a usage error (64).

`log` keeps the last 40 lines of the log's last 256 KiB. `--lines <n>` keeps the last
`n` instead, reading 2 KiB of the log's end per line asked for (at least 256 KiB, at most
4 MiB), and `--all` keeps every line of the last 4 MiB. These bound what is kept, not what
is downloaded: GitLab is asked for only the log's end (`Range`), but GitHub's log store
ignores that, so a GitHub log is downloaded whole and only its end is kept. The one
redirect rule for the log's host is the same either way. Each line is cut after 500
characters, so a line longer than that ends early in every view, `--all` and a saved VS
Code log included. With `--json` it prints:

```
{"lines": [...], "truncated": false,
 "sections": [{"name": "Executing \"step_script\" stage", "start": 12, "end": 40}],
 "omitted": 1890,
 "styles": [[{"start": 0, "end": 5, "fg": "red", "bold": true}], [], ...]}
```

- `truncated`: the log is longer than what was read, so lines above these were never seen.
- `sections`: GitLab's collapsible sections and GitHub's `##[group]` groups (each step's
  `Run ...` group is the step), as line ranges over `lines` with `end` included, outer
  before inner, read before their markers are cleaned away. A section is named by its
  header line, or by its marker when that line is empty. Left out when there are none.
- `omitted`: how many lines above these were read but left out by `--lines`; only with
  `--lines` or `--all`, and left out when 0.
- `styles`: only with `--styles` (which needs `--json`): for each line, its runs of colour
  and weight from the log's SGR escapes, in UTF-16 code units with `end` excluded. A colour
  is a named ANSI colour (`red`, `bright_red`, ...) or `#rrggbb`; `bold`, `italic` and
  `underline` are there only when set. Cursor movement and other escapes are still dropped,
  and `lines` is the same text with or without the flag.

Without the new flags, `log --json` prints exactly the two fields it always did unless the
log has sections.

**`fixture record`** walks one parent pipeline and its children into a fixture directory
for the core's tests; `fixture scrub` re-applies the allow-list that keeps personal data
out of fixtures. It reads each named directory's own files, not subdirectories, and a
directory with no recorded files in it is refused with exit 64. Recording is GitLab-only: a github account is refused with exit 64. See
[CONTRIBUTING.md](../CONTRIBUTING.md).

## Exit codes

Verdict codes and error codes never overlap, so a script can tell a red pipeline from a
typo in its own command line. For `check` and `watch` the code is the tray icon's state,
that is the worst state among the primary watches.

`--watch <id>` makes the watches you name the subject, so when none of them is primary
the code is the worst state among **all** of them: `check --watch hourly` on a failed
schedule exits 1, not 4. Name a primary watch alongside and the tray rule applies again,
because a secondary watch must not be able to outvote a primary one.

```
  0   check/watch/wait: deployed or succeeded_no_deploy; any other command: success
  1   check/watch/wait: failed; fixture scrub --check: a fixture would change; retry/play/cancel: answered no
  2   check/watch/wait: deployed_with_failure
  3   check/watch: running, parked_gate or canceled; wait: parked_gate or canceled, or interrupted
  4   check/watch: unknown (nothing matched, or a request failed; errors on stderr); wait: skipped, unknown for good, no pipeline after --no-pipeline-grace, or a request that no retry will change (401, 403, 404, or a list or an answer that is too long or does not say where it goes on)
  64  usage error: bad arguments, a --watch, --account or job URL that names nothing configured, a fixture scrub directory with no recordings, or retry/play/cancel with no terminal and no --yes
  70  any other error (token, fixture, recording, I/O, or a log or job request that failed)
  78  the configuration is missing, unreadable or invalid, or retry/play/cancel on an account without actions = true
  124 wait: --timeout ran out before the commit's pipeline had a verdict
```

For `wait` the code is the state of the one pipeline it waited for, never the tray's.
