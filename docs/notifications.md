# Notifications and noise

Notifications are for news, so bridgewatch says each thing once:

- **The first tick after a launch is silent.** It learns what is on screen; only changes
  after it notify.
- **A pipeline is reported failing once.** More jobs failing in the same pipeline, and
  that pipeline settling red, say nothing more; the popover lists every failure. A new
  push that fails is news again. The same pipeline is not, when one of its jobs is run again
  and fails after the pipeline was "fixed again": the icon turns red without a notification.
- **"Fixed again"** (`notify.recovered`, on by default): when a watch whose newest
  settled pipeline failed gets a newer one that passes, that push says "deployed, fixed
  again" (or "succeeded_no_deploy, fixed again") instead of its usual deploy or finish
  notification. So does a pipeline that showed a failure while it still ran, or while its
  deploy was still on its way, when the failed job is run again and passes. On a failing
  watch, a deploy is announced when its pipeline finishes: as "fixed again" if it passed, or
  as "deployed" with a "blocking failure" if it didn't. A deploy beside a failure that its own pipeline shows is announced at once.
  Cancelled and parked pipelines neither break nor fix a watch. A green pipeline that is
  older than the failed one never counts as the fix: not while a newer one is still running
  (a new push, or the failed one being retried), and not after the failed one was deleted.
  A failure that settles while a newer pipeline runs still counts, and one of a pipeline
  that is older than the one that passed last does not: it is reported, but the watch is not
  failing for it. When a newer one has ended and cannot be read, nothing counts until it is.
- **A burst becomes one.** More than 3 notifications from one poll (a laptop waking up, a
  push fanning out across watches) are shown as one, "bridgewatch: 5 updates", quoting
  the first three. The CLI's `watch` still prints every one.
- **Pause notifications** in the tray menu silences them for 1 hour or until you resume,
  and the popover says so, with a Resume button; the tray submenu then reads
  **Notifications paused** and offers **Resume** too. A pause lasts until the app quits.
  What arrives while paused is not saved up for later.
- **Secondary watches never notify**, and each kind can be turned off per watch
  (`[watches.notify]`).

## Failure alerts

A failure notification says which jobs failed and, on a second line, the **first failing
line**, and clicking it opens the failed job's page (`notify.click`, default
`first_failure_or_pipeline`).

- **GitLab:** the job's failure reason, in words ("script failure", "stuck or timeout
  failure"), from the jobs list bridgewatch already fetches. It costs nothing.
- **GitHub:** the first `failure` annotation of the job's check run, as `file:line:
  message` (a compiler error, a failing assertion), else GitHub's own "Process completed
  with exit code N". Only a failed run is asked, only for its first blocking failure
  (after `[watches.jobs]`), and only once per job: one request per failed run, none for a
  passing one, none on later polls. A rate limit or a server error is asked again on the
  next poll.
  A fine-grained token needs the **Checks: read** permission for it; without it the line
  is left out and everything else works.

The same line is shown under the failed job in the popover, and a failed job's
**copy** button puts the failure on the clipboard as Markdown (job, where it ran, the
first failing line and the link), ready for an issue or a chat.

Which desktops report a click on a notification (`tauri-plugin-notification` 2.8):

| OS | Click opens the job |
| --- | --- |
| macOS | Yes. A notification with a link carries an **Open** button; a click on it or on the banner opens the job. |
| Linux, BSDs | Yes, on a notification server that offers actions (GNOME Shell and KDE Plasma do); one that does not reports nothing. |
| Windows | Only while the toast is on screen; not from the Action Center. |

## What the ledger remembers

What has been said is kept in the state directory, so a restart does not say it again:
`notify.json` for the app and `notify-cli.json` for the CLI's `watch`. A save holds a lock
on `<name>.lock` beside the file and keeps what other processes wrote to it. On a file
system that cannot lock files (some network mounts) it saves without the lock, and two
saves in the same few milliseconds can lose a record, which can be said again after a
restart. `bridgewatch watch --json --read-only` announces nothing, so it records nothing here.

A failure that is not fixed yet is remembered with its pipeline and with what the watch
shows (its project, branch and the other settings that pick its pipelines). Only that
pipeline or a newer one can fix it. A watch that you point at another branch starts a new
failure history there: a green pipeline of the new branch does not fix the failure of the old
one. It does not start silently, though. Pipelines of the new branch that ended before are new
to the watch, and can be announced once.

The ledger keeps about 2000 records and drops those of the oldest pipelines first, but none
of a pipeline that a primary watch of any process last had on screen.

A token or sign-in warning is remembered under the account's name, its server and where
its token comes from (the environment variable's name, the credential store entry's
service and user, the program a `command` runs), never the token. So two configurations
that each have an account called `gitlab`, on different servers or with different token
sources, are warned about separately. A `command`'s arguments are left out, because they
can hold a token: two accounts with the same name and server that run the same program
with different arguments count as one.

After an upgrade from 2.3.0 or older, whose ledgers name the account alone, a warning
already given is not repeated, and the rest of the ledger is used as it is. One record is not
carried over: up to 2.4.0 a ledger says that a watch is failing, but not which pipeline failed.
No later pipeline can be told to be its fix, so the record is dropped. A pipeline that still
fails on the first poll after the upgrade is remembered with its number, and its fix is
announced. One that is fixed by then is not, so "fixed again" can be missed once. Where two
configurations did share an account name, the first of them to have that warning takes the
old record, so its own warning can be missed once in the notifications; the popover still
shows it. An older version that reads the newer ledger ignores the newer records and may
repeat a token warning once. An older version still running beside a newer one is worse: it
takes no lock and writes its own copy of the ledger over the file, so what the newer one
recorded since is lost and can be said again after a restart. Restart every `watch`, and
the app, after upgrading.
