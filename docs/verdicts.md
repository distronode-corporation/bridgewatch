# Icon states and verdict rules

## Icon states

| State | Glyph (builtin) | Means |
| --- | --- | --- |
| `failed` | <img src="../src-tauri/icons/tray/color/failed@1x.png" width="22" height="22" alt=""> red octagon | The pipeline carrying the deploy marker failed before any marker succeeded, a bridge is dead (it never produced its downstream) and no marker exists, a blocking job in the parent failed, (with no marker) a bridge failed, or the pipeline failed before it had any job. |
| `deployed_with_failure` | <img src="../src-tauri/icons/tray/color/deployed_with_failure@1x.png" width="22" height="22" alt=""> amber triangle | A marker succeeded, and a sibling bridge failed or a blocking job failed around it, under the default `downgrade` policies. |
| `deployed` | <img src="../src-tauri/icons/tray/color/deployed@1x.png" width="22" height="22" alt=""> green filled check | A marker succeeded, no other marker can still move, and nothing is holding it back. |
| `running` | <img src="../src-tauri/icons/tray/color/running@1x.png" width="22" height="22" alt=""> blue arrows | A marker is in flight (even after another one succeeded), or (with no marker) something is still running. |
| `canceled` | <img src="../src-tauri/icons/tray/color/canceled@1x.png" width="22" height="22" alt=""> grey slash | The parent was canceled, a child under a green trigger job was, or every marker was. A skipped pipeline ran nothing and is not listed. |
| `parked_gate` | <img src="../src-tauri/icons/tray/color/parked_gate@1x.png" width="22" height="22" alt=""> amber hourglass | No marker, nothing running, nothing broken, and a manual job or bridge is waiting for a person. |
| `succeeded_no_deploy` | <img src="../src-tauri/icons/tray/color/succeeded_no_deploy@1x.png" width="22" height="22" alt=""> green outline check | Everything settled green and no marker ran. Normal for a lane that does not deploy. |
| `unknown` | <img src="../src-tauri/icons/tray/color/unknown@1x.png" width="22" height="22" alt=""> grey question mark | No data yet, the watch's pipelines could not be listed, the pipeline's job lists could not be read, or not all of them and what was read shows no failure, something in it is in a status this build does not know, or a verdict script failed. |

The icon reflects the newest pipeline of each primary watch. With more than one primary
watch the worst state wins (in the order `failed`, `deployed_with_failure`, `running`,
`canceled`, `parked_gate`, `unknown`, `deployed`, `succeeded_no_deploy`), so a watch whose
pipelines could not be listed is not hidden by another one that is green, and
`config validate` warns about it. On macOS the glyphs are monochrome template images
that follow the menu bar; on Linux they are coloured. The exact rules are under
[Verdict rules](#verdict-rules).

## Verdict rules

For the newest pipeline of each watch that matches its `ref` and `sources` (a `skipped`
pipeline, which ran nothing, is passed over), bridgewatch
reads the parent's jobs and bridges, then the jobs of every child pipeline that `dive`
selects, classifies each job, and looks for the `deploy_markers` across all of them. On
GitHub the "parent" is a workflow run (with no bridges), or with `group = "commit"` the
push, whose bridges are its runs and whose own jobs are empty. The same rules apply to
both.

A bridge is a trigger job and its child pipeline, and the two do not always say the same:
a trigger job without `strategy: depend` turns green the moment its child exists. So both
count, and everything that was read of the child. The first line that fits is the bridge's
verdict:

1. `failed` when a job in the child failed, a bridge of its own did, or the child or the
   trigger job itself. Also while something else in the child still runs: the bridge is red
   then, and keeps being checked until the child settles. A job that is run again does not
   count as failed while the new attempt runs or after it passed.
2. `running` while the child, the trigger job or a job in the child still goes, even when the
   parent pipeline finished long before, or `awaiting_gate` when all that is left is a manual
   job and the jobs that come after it.
3. `canceled`, `skipped` or `awaiting_gate` when the trigger job says so.
4. `unknown` when the trigger job or the child is in a status that is not known.
5. `awaiting_gate`, `canceled` or `skipped` when the child says so.
6. `passed_with_warnings` or `passed`. Once the child has finished green, an optional manual
   job or trigger job left in it does not hold the bridge back. What is waiting is still
   listed in `gates`.

What you take out with `ignore` or `warning` does not count there, and it explains the
status of the pipeline it is in. The child of a trigger job with `ignore` is not read at
all: nothing in it counts, a deploy included. A pipeline that says that it failed, the one of
the row or a child, is never green on its own. Something on its own list has to be why, a
failed job or trigger job, and you have to take out every one that failed. Then the pipeline
is green, and so is the trigger job that failed with it. A job with `allow_failure` never fails its
pipeline, so it is not why. When nothing on the list is, the pipeline is `failed` itself: the
row names it `pipeline failed` in `failures`, and a child by its trigger job.

A trigger job that failed and may (`allow_failure`, or your `warning` for it) makes a warning
of what failed in its child, and of nothing else: a child that still runs, waits for a person
or is in a status that is not known is not green. A job in there that started after a deploy
is a post-deploy failure all the same (rule 4 below). So such a row is green without a deploy
and `deployed_with_failure` after one: here the trigger job is tolerated, but the failed job
inside its child is not, and a job that fails after a deploy may be the one that checks it.

With `dive.depth = 1` the trigger jobs of a child are not read, with one exception. When a
child failed and you take out every job in it that did, one of its own trigger jobs may have
failed too. bridgewatch asks for those then, which costs one more request for that child, once
it has settled. A trigger job that failed there counts as a failure of the child,
unless you take it out as well, and until there is an answer the row is `unknown`.

The state is the first rule that matches:

1. **`unknown`** if the pipeline's job lists could not be read and nothing was cached. When
   only a part could not be read (a child pipeline that answers with an error or has more
   jobs than bridgewatch reads, or a new look at a pipeline that failed), the rules below
   see the part that was: `failed`, `deployed_with_failure` and `running` stand, and
   anything else is `unknown`, because the missing list may hold the job that failed. Once
   the list of pipelines says that the pipeline has ended, a job that was seen running
   before does not count as running any more. The watch shows the error, no `deployed`
   notification is sent, and the row has `"incomplete": true` in the JSON. A child that can never be read, one in a project your
   token cannot see for example, keeps its pipeline there: give the token access, or leave
   the trigger job out with `dive.exclude`. The same goes for a watch whose pipelines could
   not be listed: a newer one may be on the list, so of the pipelines it still shows only
   those three states stand, until the list is read again.
2. **`failed`** if no marker succeeded and the markers' own pipeline has a blocking
   failure (a marker that failed counts even when it was allowed to fail), or no marker
   job exists and a bridge is dead (a trigger job that never created its child pipeline,
   or an expected GitHub workflow that never started), or a blocking job in the parent
   failed (unless it started after a successful marker, which rule 4 handles), or there
   is no marker and any bridge failed, or, with or without a marker, the pipeline itself
   failed and nothing on its own list is why (a `.gitlab-ci.yml` that does not parse, a
   GitHub run that ended `startup_failure`). That last one is named `pipeline failed` in
   `failures`.
3. **`unknown`** if a marker is in a status this build does not recognise. When a job, a
   bridge or the pipeline itself is in one, the rules below still say `failed`,
   `deployed_with_failure` or `running`, and anything else is `unknown`: that status may be
   one that says that something failed. The row has `"incomplete": true` too, and names what
   it is with the word GitLab or GitHub sent, `scan (neutral)` for example (in the JSON under
   `unknown_statuses`). `"<job>" = "ignore"` under `[watches.jobs]` leaves such a job out,
   and with it the same word on the pipeline the job is in, and on a push or a trigger job
   that has the word from that pipeline. It explains no other word and no other pipeline, and
   never a child that still runs.
4. If a marker succeeded and no marker can still move: **`failed`** when a sibling failure or post-deploy failure
   applies with policy `fail`; **`deployed_with_failure`** when one applies with policy
   `downgrade`; otherwise **`deployed`**. A sibling failure is a failed or dead bridge
   of the parent other than the one the marker is under, however deep; a post-deploy
   failure is a blocking job that started after the marker, or a failure in the marker's
   own lane: in its own pipeline or, with `dive.depth` above 1, in a pipeline between
   the parent and it, or a failed or dead bridge under any of those, or the lane itself
   when it failed and nothing in it says why. Of the marker's lane, `deploy_failures` lists
   what did not start after the marker and `post_deploy_failures` what did, a bridge with no
   job to name by when its trigger job started. A lane that still runs, waits or was canceled
   does not take `deployed` away.
5. **`running`** if a marker is in flight, or there is no marker and something is live. The
   pipeline itself is, when it says so and neither a manual gate nor an ignored job is what it
   waits for: every job on the list may have finished while the next one is not listed yet.
   A job waiting on a manual gate is not live, and neither is one that is still `created` in
   a pipeline that has ended or waits for a person: it needs a manual job that nobody
   started, and GitLab leaves it like that. A pipeline is asked for its state before its
   jobs, though. When a job in it is on its way after all, somebody has started that one in
   between, and the ones that are `created` may follow. A marker still queued after another one
   succeeded counts as in flight, and so does a trigger job that `dive` walks into while it
   or its child still runs and the child has not been read yet (it may not exist yet): a
   marker in there has not been seen. When the child cannot be read, the row is `running`
   for as long as GitLab or GitHub says that the child runs, and `unknown` from then on. A
   child that your settings never let bridgewatch read holds no deploy back.
6. **`canceled`** if the parent was canceled (or skipped, when a watch has nothing
   newer to show), a child was under a trigger job that is green, or every marker was. A
   marker that is left `created` while nothing in its pipeline waits for a person counts as
   skipped.
7. **`parked_gate`** if there is no marker, nothing is live, nothing blocking failed,
   and something is waiting on a manual gate. A marker that is itself a manual job counts
   as "no marker" here. One that is left `created` behind a manual job or trigger job does
   too, and it parks the row also when it is in a child that has passed.
8. **`succeeded_no_deploy`** if there is no marker, nothing is live and nothing blocking
   failed.

`[verdict].script` replaces all of this for a watch's pipelines if your project needs
different rules. `bridgewatch check --json` prints each pipeline's facts (`deploy`,
`failures`, `warnings`, `gates`, `sibling_failures`, `post_deploy_failures`,
`deploy_failures` for the marker's own lane, the bridges and their jobs), which is the
fastest way to see why a pipeline got the state it did. `gates` names manual trigger jobs
as well as manual jobs.

## Known limits

- On GitHub, a watch with two deploy markers can read `deployed` while the run is still
  going: when the first one has succeeded and GitHub does not list the job of the second one
  yet. `wait` waits for the end of the run.
- GitLab calls a pipeline `manual` when it has a delayed job beside a manual one that it waits
  for. A deploy in it that is still `created` counts as waiting for the person, also when it
  is the delayed job that it waits for. So `deployed` is said when the first deploy is out,
  and the end of the second one is the end of the pipeline (`finished`).
- What happens to a child pipeline that had finished, or that waits for a person, is not
  noticed when its trigger job has no `strategy: depend` and the parent pipeline does not
  change: a job in it is run again, an approval is started, or the child is canceled. The row
  then keeps the state and the details that it had. Any change of the parent pipeline puts
  that right, and so does a restart of bridgewatch.
- When a pipeline that waits for a person is canceled, GitLab can go on calling it `manual`,
  with the time it had, so nothing says that there is something to read. Its row then keeps
  its old details: the jobs, the child pipelines and the list of approvals that wait. Any
  change of the pipeline puts that right, and so does a restart of bridgewatch. These do it:
  - GitLab up to 18.1. The state of the row is right.
  - GitLab 18.2 and later with `auto_cancel: on_new_commit: interruptible`, when the job that
    waits is not interruptible and one behind it is. The state of the row is right here too.
  - GitLab 18.2 to 18.5, when only a child pipeline is canceled that had passed with an
    approval left over. Here the state of the row is old as well: it still says that the
    pipeline waits, where a first look says `canceled`.

  This is read in GitLab's source, and was not tried on a server.
