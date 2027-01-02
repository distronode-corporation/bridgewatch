// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The noise controls: one "failing" per pipeline, "fixed again", and folding
//! a burst into one notification.

mod support;

use bridgewatch_core::config::Watch;
use bridgewatch_core::notify::{BATCH_OVER, Notification, NotifyKind, NotifyLedger, batch};
use bridgewatch_core::verdict::{PipelineView, WatchView};
use support::{is_failing, notifications_for};

fn watch() -> Watch {
    support::config_with(&[]).watches.remove(0)
}

/// One row, built from JSON so a test says only what it means.
fn row(id: u64, state: &str, deploy: &str, live: bool, failures: &[&str]) -> PipelineView {
    let failures = serde_json::to_string(failures).unwrap();
    serde_json::from_str(&format!(
        r#"{{"id":{id},"iid":1,"sha":"4cfaced9d33af808","sha7":"4cfaced",
            "ref":"main","source":"push","status":"success",
            "web_url":"https://gitlab.example/p/-/pipelines/{id}",
            "state":"{state}","deploy":"{deploy}",
            "deploy_marker":{{"name":"deploy:origins","id":1,"pipeline_id":2,"web_url":null,
                              "started_at":null}},
            "deploy_failures":[],"failures":{failures},"warnings":[],"gates":[],
            "post_deploy_failures":[],"sibling_failures":[],"bridges":[],"parent_jobs":[],
            "updated_at":null,"created_at":null,"live":{live}}}"#
    ))
    .expect("view decodes")
}

fn view(watch: &Watch, rows: Vec<PipelineView>) -> WatchView {
    WatchView {
        id: watch.id.clone(),
        name: None,
        role: watch.role,
        icon_state: None,
        rows,
        error: None,
        jobs: Default::default(),
        provider: Default::default(),
        actions: false,
        account: String::new(),
    }
}

fn baselined(watch: &Watch) -> NotifyLedger {
    let mut ledger = NotifyLedger::default();
    ledger.baseline(&watch.id);
    ledger
}

fn kinds(out: &[Notification]) -> Vec<&'static str> {
    out.iter().map(|n| n.kind.as_str()).collect()
}

// ---------------------------------------------------------------------------
// "Still failing" is said once per pipeline
// ---------------------------------------------------------------------------

/// ⛔ A fan-out of jobs going red one after another in ONE pipeline used to
/// announce that pipeline again for each new first-three set of names.
#[test]
fn a_pipeline_reported_failing_is_not_reported_again_as_more_jobs_fail() {
    let w = watch();
    let mut ledger = baselined(&w);

    let first = notifications_for(
        &w,
        &view(&w, vec![row(10, "failed", "absent", true, &["shard-1"])]),
        &mut ledger,
    );
    assert_eq!(kinds(&first), ["blocking_failure"]);

    let again = notifications_for(
        &w,
        &view(
            &w,
            vec![row(10, "failed", "absent", true, &["shard-1", "shard-2"])],
        ),
        &mut ledger,
    );
    assert!(again.is_empty(), "still failing, same pipeline: {again:?}");
}

/// ⛔ And when that pipeline settles red, "finished: failed" is the same news
/// a second time.
#[test]
fn a_pipeline_reported_failing_is_not_announced_again_when_it_settles() {
    let w = watch();
    let mut ledger = baselined(&w);

    let first = notifications_for(
        &w,
        &view(&w, vec![row(11, "failed", "absent", true, &["lint"])]),
        &mut ledger,
    );
    assert_eq!(kinds(&first), ["blocking_failure"]);

    let settled = notifications_for(
        &w,
        &view(&w, vec![row(11, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    assert!(settled.is_empty(), "{:?}", kinds(&settled));
}

/// A ledger from before the key changed holds `<pid>|blocking_failure|<names>`.
/// Upgrading must not read that as "never said".
#[test]
fn a_ledger_from_before_the_failure_key_changed_is_not_announced_again() {
    let w = watch();
    let mut ledger = baselined(&w);
    ledger.record("12|blocking_failure|lint".into());

    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![row(12, "failed", "absent", true, &["lint", "test"])],
        ),
        &mut ledger,
    );
    assert!(out.is_empty(), "{out:?}");

    // The prefix is the whole id: pipeline 1 is not pipeline 12.
    let other = notifications_for(
        &w,
        &view(&w, vec![row(1, "failed", "absent", true, &["lint"])]),
        &mut ledger,
    );
    assert_eq!(kinds(&other), ["blocking_failure"]);
}

/// A NEW pipeline failing is news, however red the watch already is.
#[test]
fn a_new_pipeline_failing_is_still_news() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(20, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(21, "failed", "absent", true, &["lint"]),
                row(20, "failed", "absent", false, &["lint"]),
            ],
        ),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["blocking_failure"]);
    assert_eq!(out[0].pipeline_id, 21);
}

// ---------------------------------------------------------------------------
// "Fixed again"
// ---------------------------------------------------------------------------

/// A failing watch whose next settled pipeline passes says "fixed again",
/// ONCE, in place of the deploy and finish banners for that push.
#[test]
fn a_failing_watch_that_passes_says_fixed_again_once() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(30, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    assert!(is_failing(&ledger, &w));

    let rows = vec![
        row(31, "deployed", "live", false, &[]),
        row(30, "failed", "absent", false, &["lint"]),
    ];
    let out = notifications_for(&w, &view(&w, rows.clone()), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "{out:#?}");
    assert_eq!(out[0].pipeline_id, 31);
    assert_eq!(out[0].title, "main-push 4cfaced: deployed, fixed again");
    assert!(!is_failing(&ledger, &w));

    let again = notifications_for(&w, &view(&w, rows), &mut ledger);
    assert!(
        again.is_empty(),
        "the stood-down deploy and finish do not arrive a tick late: {again:?}"
    );
}

/// ⛔ A deploy reached while post-deploy jobs still run used to be announced
/// at once, so "fixed again" arrived as a SECOND banner when the row settled
/// (Seer, #58). On a failing watch the deploy waits for the settle.
#[test]
fn a_deploy_on_a_failing_watch_waits_for_the_settle_and_is_replaced() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(40, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );

    let red = row(40, "failed", "absent", false, &["lint"]);
    let live = notifications_for(
        &w,
        &view(
            &w,
            vec![row(41, "deployed", "live", true, &[]), red.clone()],
        ),
        &mut ledger,
    );
    assert!(live.is_empty(), "held while live: {:?}", kinds(&live));

    let settled = vec![row(41, "deployed", "live", false, &[]), red.clone()];
    let out = notifications_for(&w, &view(&w, settled.clone()), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "one banner for the push");
    assert!(notifications_for(&w, &view(&w, settled), &mut ledger).is_empty());

    // Settling red instead, the held deploy is still said, beside the failure.
    let mut ledger = baselined(&w);
    notifications_for(&w, &view(&w, vec![red.clone()]), &mut ledger);
    let live = notifications_for(
        &w,
        &view(
            &w,
            vec![row(42, "deployed", "live", true, &[]), red.clone()],
        ),
        &mut ledger,
    );
    assert!(live.is_empty(), "{:?}", kinds(&live));
    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(42, "deployed_with_failure", "live", false, &["fuzz"]),
                red,
            ],
        ),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["deployed", "blocking_failure"], "{out:#?}");
}

/// A green watch's deploy is not held: it is said while post-deploy jobs run.
#[test]
fn a_deploy_on_a_green_watch_is_said_at_once() {
    let w = watch();
    let mut ledger = baselined(&w);
    let out = notifications_for(
        &w,
        &view(&w, vec![row(50, "deployed", "live", true, &[])]),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["deployed"]);
}

/// ⛔ A "fixed again" whose template fails to render is retried, and said
/// ONCE when the template works again. Clearing the failing flag before the
/// render made the retry see a watch that was no longer failing, so it was
/// never said (Seer, #58).
#[test]
fn a_fixed_again_that_failed_to_render_is_said_once_it_renders() {
    let mut w = watch();
    let mut ledger = baselined(&w);
    let red = row(60, "failed", "absent", false, &["lint"]);
    notifications_for(&w, &view(&w, vec![red.clone()]), &mut ledger);
    assert!(is_failing(&ledger, &w));

    let rows = vec![row(61, "deployed", "live", false, &[]), red];
    let good = w.notify.title.clone();
    w.notify.title = "{{ watch.id | no_such_filter }}".into();
    let broken = notifications_for(&w, &view(&w, rows.clone()), &mut ledger);
    assert!(broken.is_empty(), "nothing renders: {:?}", kinds(&broken));
    assert!(is_failing(&ledger, &w), "still owed a fixed again");

    w.notify.title = good;
    let fixed = notifications_for(&w, &view(&w, rows.clone()), &mut ledger);
    assert_eq!(kinds(&fixed), ["recovered"], "{fixed:#?}");
    assert!(!is_failing(&ledger, &w));

    let after = notifications_for(&w, &view(&w, rows), &mut ledger);
    assert!(after.is_empty(), "{:?}", kinds(&after));
}

/// Turned off, a recovering push says what any green push says.
#[test]
fn recovered_off_says_the_ordinary_thing() {
    let mut w = watch();
    w.notify.recovered = false;
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(40, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(41, "deployed", "live", false, &[]),
                row(40, "failed", "absent", false, &["lint"]),
            ],
        ),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["deployed"]);
}

/// The baseline learns that a watch is failing without saying so, and the
/// first green push after a launch still says "fixed again".
#[test]
fn the_baseline_learns_a_failing_watch_silently() {
    let w = watch();
    let mut ledger = NotifyLedger::default();
    let first = notifications_for(
        &w,
        &view(&w, vec![row(50, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    assert!(first.is_empty());
    assert!(is_failing(&ledger, &w));

    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(51, "succeeded_no_deploy", "absent", false, &[]),
                row(50, "failed", "absent", false, &["lint"]),
            ],
        ),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["recovered"]);
    assert_eq!(
        out[0].title,
        "main-push 4cfaced: succeeded_no_deploy, fixed again"
    );
}

/// A cancelled or still-running push neither breaks nor fixes the watch.
#[test]
fn a_cancelled_or_running_push_neither_breaks_nor_fixes() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(60, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(62, "running", "in_progress", true, &[]),
                row(61, "canceled", "canceled", false, &[]),
                row(60, "failed", "absent", false, &["lint"]),
            ],
        ),
        &mut ledger,
    );
    assert!(!kinds(&out).contains(&"recovered"), "{:?}", kinds(&out));
    assert!(is_failing(&ledger, &w));
}

/// ⛔ A failing pipeline retried in place runs again under its own id. The
/// green pipeline before the failure is not its fix: nothing is said while
/// the retry runs, and "fixed again" is said ONCE, for the retry, when it
/// passes (Seer, #58).
#[test]
fn a_retried_failing_pipeline_is_not_fixed_by_the_green_one_before_it() {
    let w = watch();
    let mut ledger = baselined(&w);
    let green = row(70, "deployed", "live", false, &[]);
    notifications_for(
        &w,
        &view(
            &w,
            vec![row(71, "failed", "absent", false, &["lint"]), green.clone()],
        ),
        &mut ledger,
    );
    assert!(is_failing(&ledger, &w));

    let retrying = vec![row(71, "running", "in_progress", true, &[]), green.clone()];
    for tick in 1..=2 {
        let out = notifications_for(&w, &view(&w, retrying.clone()), &mut ledger);
        assert!(
            !kinds(&out).contains(&"recovered"),
            "tick {tick}: {:?}",
            kinds(&out)
        );
        assert!(is_failing(&ledger, &w), "tick {tick}: still failing");
    }

    let passed = vec![row(71, "deployed", "live", false, &[]), green];
    let out = notifications_for(&w, &view(&w, passed.clone()), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "{out:#?}");
    assert_eq!(out[0].pipeline_id, 71, "the retry fixed it");
    assert!(notifications_for(&w, &view(&w, passed), &mut ledger).is_empty());
}

/// ⛔ A new push running over a red watch says nothing about recovery until
/// it settles, even where the rows show an older green pipeline and no
/// longer the red one.
#[test]
fn a_new_push_running_over_a_red_watch_is_silent_until_it_settles() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(81, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    assert!(is_failing(&ledger, &w));

    let green = row(80, "deployed", "live", false, &[]);
    let running = vec![row(82, "running", "in_progress", true, &[]), green.clone()];
    let out = notifications_for(&w, &view(&w, running), &mut ledger);
    assert!(!kinds(&out).contains(&"recovered"), "{:?}", kinds(&out));
    assert!(is_failing(&ledger, &w));

    let settled = vec![row(82, "deployed", "live", false, &[]), green];
    let out = notifications_for(&w, &view(&w, settled), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "{out:#?}");
    assert_eq!(out[0].pipeline_id, 82);
}

/// ⛔ A failure that settles while a newer push is still running makes the
/// watch failing, and that push passing says "fixed again" (Seer, #61).
#[test]
fn a_failure_that_settles_under_a_running_push_is_still_a_failure() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(90, "deployed", "live", false, &[])]),
        &mut ledger,
    );
    assert!(!is_failing(&ledger, &w));

    let both_running = vec![
        row(92, "running", "in_progress", true, &[]),
        row(91, "running", "in_progress", true, &[]),
        row(90, "deployed", "live", false, &[]),
    ];
    notifications_for(&w, &view(&w, both_running), &mut ledger);
    assert!(!is_failing(&ledger, &w));

    let red_under_running = vec![
        row(92, "running", "in_progress", true, &[]),
        row(91, "failed", "absent", false, &["lint"]),
    ];
    notifications_for(&w, &view(&w, red_under_running), &mut ledger);
    assert!(is_failing(&ledger, &w), "91 failed, whatever 92 is doing");

    let fixed = vec![
        row(92, "deployed", "live", false, &[]),
        row(91, "failed", "absent", false, &["lint"]),
    ];
    let out = notifications_for(&w, &view(&w, fixed.clone()), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "{out:#?}");
    assert_eq!(out[0].pipeline_id, 92);
    assert!(notifications_for(&w, &view(&w, fixed), &mut ledger).is_empty());
}

/// ⛔ A failure that showed while its pipeline still ran was announced, so what undoes
/// it is too: a job of the same pipeline that is run again and passes. Once, in place
/// of the deploy and finish of that push.
#[test]
fn a_failure_that_a_retry_undoes_before_the_pipeline_ends_is_said_to_be_fixed_once() {
    let w = watch();
    let green = row(95, "deployed", "live", false, &[]);
    let tick = |ledger: &mut NotifyLedger, now: PipelineView| {
        let rows = vec![now, green.clone()];
        kinds(&notifications_for(&w, &view(&w, rows), ledger))
    };
    let red = || row(96, "failed", "absent", true, &["lint"]);
    let again = || row(96, "running", "in_progress", true, &[]);

    let mut ledger = baselined(&w);
    tick(&mut ledger, green.clone());
    assert_eq!(tick(&mut ledger, red()), ["blocking_failure"]);
    assert!(
        is_failing(&ledger, &w),
        "it has failed, whatever still runs"
    );
    assert!(tick(&mut ledger, again()).is_empty());
    // The deploy is held for the fix, as on any watch that is failing.
    let deployed = |live| row(96, "deployed", "live", live, &[]);
    assert!(tick(&mut ledger, deployed(true)).is_empty());
    assert_eq!(tick(&mut ledger, deployed(false)), ["recovered"]);
    assert!(!is_failing(&ledger, &w));
    assert!(tick(&mut ledger, deployed(false)).is_empty());

    // It fails again: that was said. And the push after it is the fix.
    let mut ledger = baselined(&w);
    tick(&mut ledger, red());
    tick(&mut ledger, again());
    assert!(tick(&mut ledger, row(96, "failed", "absent", false, &["lint"])).is_empty());
    let next = tick(&mut ledger, row(97, "deployed", "live", false, &[]));
    assert_eq!(next, ["recovered"]);

    // A launch learns it silently, and the fix is said.
    let mut ledger = NotifyLedger::default();
    assert!(tick(&mut ledger, red()).is_empty());
    assert!(is_failing(&ledger, &w));
    assert_eq!(tick(&mut ledger, deployed(false)), ["recovered"]);
}

/// ⛔ A newer pipeline passed while an older one that has failed still ran, and that was
/// said. The older one runs on and is no new failure: the push after it is a deploy like
/// any other. Also after a restart, and when the newest one that ended was not read.
#[test]
fn a_failure_under_a_pipeline_that_passed_does_not_set_the_watch_on_fire_again() {
    let w = watch();
    let red = || row(96, "failed", "absent", true, &["lint"]);
    let green = |id| row(id, "deployed", "live", false, &[]);
    let tick =
        |ledger: &mut NotifyLedger, rows| kinds(&notifications_for(&w, &view(&w, rows), ledger));
    let mut ledger = baselined(&w);
    assert_eq!(tick(&mut ledger, vec![red()]), ["blocking_failure"]);
    assert_eq!(tick(&mut ledger, vec![green(97), red()]), ["recovered"]);
    assert!(!is_failing(&ledger, &w));

    let saved = serde_json::to_string(&ledger).expect("a ledger is saved");
    let mut ledger: NotifyLedger = serde_json::from_str(&saved).expect("and loaded");
    let mut unread = row(98, "unknown", "absent", false, &[]);
    unread.incomplete = true;
    assert!(tick(&mut ledger, vec![unread, green(97), red()]).is_empty());
    assert!(!is_failing(&ledger, &w));
    let news = tick(&mut ledger, vec![green(98), green(97), red()]);
    assert_eq!(news, ["deployed"]);
    assert!(!is_failing(&ledger, &w));
}

/// ⛔ A job failed while the deploy was still on its way: the row says `running`, and the
/// failure is told. So it is remembered, and when a retry passes before the deploy is
/// out, "fixed again" is said in place of the deploy. A pipeline with nothing to tell
/// leaves the watch as it was.
#[test]
fn a_failure_told_beside_a_deploy_on_its_way_is_said_to_be_fixed() {
    let w = watch();
    let tick = |ledger: &mut NotifyLedger, now| {
        kinds(&notifications_for(&w, &view(&w, vec![now]), ledger))
    };
    let on_its_way = |failures: &[&str]| row(96, "running", "in_progress", true, failures);
    let done = || row(96, "deployed", "live", false, &[]);

    let mut ledger = baselined(&w);
    let told = tick(&mut ledger, on_its_way(&["lint"]));
    assert_eq!(told, ["blocking_failure"]);
    assert!(is_failing(&ledger, &w));
    assert!(tick(&mut ledger, on_its_way(&[])).is_empty());
    assert_eq!(tick(&mut ledger, done()), ["recovered"]);
    assert!(!is_failing(&ledger, &w));
    assert!(tick(&mut ledger, done()).is_empty());

    let mut ledger = baselined(&w);
    assert!(tick(&mut ledger, on_its_way(&[])).is_empty());
    assert!(!is_failing(&ledger, &w));
    assert_eq!(tick(&mut ledger, done()), ["deployed"]);
}

/// ⛔ A job failed after the deploy, below a trigger job that may fail: the row names no
/// blocking failure, and the deploy is announced as `deployed_with_failure`. So that is
/// remembered too, also while the watch is failing for an older pipeline, and "fixed
/// again" is said when a retry passes before the pipeline has ended.
#[test]
fn a_failure_that_only_the_state_of_a_running_pipeline_says_is_said_to_be_fixed() {
    let w = watch();
    let tick = |ledger: &mut NotifyLedger, rows| -> Vec<&'static str> {
        kinds(&notifications_for(&w, &view(&w, rows), ledger))
    };
    let amber = || {
        let mut row = row(96, "deployed_with_failure", "live", true, &[]);
        row.post_deploy_failures = vec!["smoke".into()];
        row
    };
    let green = |live| row(96, "deployed", "live", live, &[]);

    let mut ledger = baselined(&w);
    assert_eq!(tick(&mut ledger, vec![amber()]), ["deployed"]);
    assert!(is_failing(&ledger, &w));
    assert!(tick(&mut ledger, vec![green(true)]).is_empty());
    assert_eq!(tick(&mut ledger, vec![green(false)]), ["recovered"]);
    assert!(!is_failing(&ledger, &w));
    assert!(tick(&mut ledger, vec![green(false)]).is_empty());

    let old = || row(95, "failed", "absent", false, &["lint"]);
    let mut ledger = baselined(&w);
    assert_eq!(tick(&mut ledger, vec![old()]), ["blocking_failure"]);
    assert_eq!(tick(&mut ledger, vec![amber(), old()]), ["deployed"]);
    assert_eq!(tick(&mut ledger, vec![green(false), old()]), ["recovered"]);
}

/// A deploy beside a failure that its own pipeline still shows is said at once, as it
/// is when that pipeline has ended: nothing is waited for to replace it.
#[test]
fn a_deploy_beside_a_failure_of_its_own_pipeline_is_said_at_once() {
    let w = watch();
    let both = || row(98, "deployed_with_failure", "live", true, &["fuzz"]);
    let mut ledger = baselined(&w);
    let out = notifications_for(&w, &view(&w, vec![both()]), &mut ledger);
    assert_eq!(kinds(&out), ["deployed", "blocking_failure"]);

    let mut ledger = baselined(&w);
    let failed = row(98, "failed", "absent", true, &["fuzz"]);
    notifications_for(&w, &view(&w, vec![failed]), &mut ledger);
    let out = notifications_for(&w, &view(&w, vec![both()]), &mut ledger);
    assert_eq!(kinds(&out), ["deployed"]);
}

/// ⛔ The same when the newer push could not be read whole: it still runs, so it
/// has not fixed the failure, and what is not known of it hides none.
#[test]
fn a_running_push_that_was_not_read_whole_does_not_hide_the_failure_under_it() {
    let w = watch();
    let mut ledger = baselined(&w);
    let red = row(91, "failed", "absent", false, &["lint"]);
    let mut running = row(92, "running", "in_progress", true, &[]);
    running.incomplete = true;
    notifications_for(&w, &view(&w, vec![running, red.clone()]), &mut ledger);
    assert!(is_failing(&ledger, &w));

    let fixed = view(&w, vec![row(92, "deployed", "live", false, &[]), red]);
    let out = notifications_for(&w, &fixed, &mut ledger);
    assert_eq!(kinds(&out), ["recovered"], "{out:#?}");
    assert_eq!(out[0].pipeline_id, 92);
    assert!(!is_failing(&ledger, &w));
    assert!(notifications_for(&w, &fixed, &mut ledger).is_empty());
}

/// ⛔ The failed pipeline, or a newer one, cannot be read on a tick. The green
/// one before it is not the fix, and is still not when the read works again:
/// "fixed again" is said once, for the pipeline that passed.
#[test]
fn a_pipeline_that_cannot_be_read_is_not_passed_over_for_the_green_one_before_it() {
    let w = watch();
    let green = row(9, "deployed", "live", false, &[]);
    let red = row(10, "failed", "absent", false, &["lint"]);
    // As a job list that failed leaves it, and as a verdict script does that
    // cannot judge it.
    let mut unread = row(10, "unknown", "absent", false, &[]);
    unread.incomplete = true;
    let unjudged = row(10, "unknown", "absent", false, &[]);
    let mut newer = row(11, "running", "absent", true, &[]);
    newer.incomplete = true;
    for rows in [
        vec![unread, green.clone()],
        vec![unjudged, green.clone()],
        vec![newer, green.clone()],
    ] {
        let mut ledger = baselined(&w);
        notifications_for(&w, &view(&w, vec![red.clone(), green.clone()]), &mut ledger);
        assert!(is_failing(&ledger, &w));

        let case = format!("{} {}", rows[0].id, rows[0].state);
        let out = notifications_for(&w, &view(&w, rows), &mut ledger);
        assert!(out.is_empty(), "{case}: {:?}", kinds(&out));
        assert!(is_failing(&ledger, &w), "{case}");

        let back = view(&w, vec![red.clone(), green.clone()]);
        assert!(
            notifications_for(&w, &back, &mut ledger).is_empty(),
            "{case}"
        );
        assert!(is_failing(&ledger, &w), "{case}");

        let fixed = view(
            &w,
            vec![row(12, "deployed", "live", false, &[]), red.clone()],
        );
        let out = notifications_for(&w, &fixed, &mut ledger);
        assert_eq!(kinds(&out), ["recovered"], "{case}");
        assert_eq!(out[0].pipeline_id, 12);
    }
}

/// ⛔ Nor the other way round: the pipeline that fixed a watch cannot be read
/// on a tick, and the failed one below it does not make the watch failing. Its
/// fix would be announced a second time.
#[test]
fn a_fix_that_cannot_be_read_for_a_tick_is_not_announced_twice() {
    let w = watch();
    let mut ledger = baselined(&w);
    let red = row(20, "failed", "absent", false, &["lint"]);
    let fixed = view(
        &w,
        vec![row(21, "deployed", "live", false, &[]), red.clone()],
    );
    notifications_for(&w, &view(&w, vec![red]), &mut ledger);
    assert_eq!(
        kinds(&notifications_for(&w, &fixed, &mut ledger)),
        ["recovered"]
    );

    let mut unread = fixed.clone();
    unread.mark_unread();
    unread.error = Some("transport error".into());
    assert!(notifications_for(&w, &unread, &mut ledger).is_empty());
    assert!(!is_failing(&ledger, &w));
    assert!(notifications_for(&w, &fixed, &mut ledger).is_empty());
}

/// A green watch that stays green never says "fixed again".
#[test]
fn a_green_watch_is_never_fixed_again() {
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(70, "deployed", "live", false, &[])]),
        &mut ledger,
    );
    let out = notifications_for(
        &w,
        &view(
            &w,
            vec![
                row(71, "deployed", "live", false, &[]),
                row(70, "deployed", "live", false, &[]),
            ],
        ),
        &mut ledger,
    );
    assert_eq!(kinds(&out), ["deployed"]);
}

/// The failing set survives a restart, so a fix after one still says so.
#[test]
fn the_failing_set_round_trips_through_the_ledger_file() {
    let path = std::env::temp_dir().join(format!(
        "bw-noise-failing-{}-{}.json",
        std::process::id(),
        line!()
    ));
    let w = watch();
    let mut ledger = baselined(&w);
    notifications_for(
        &w,
        &view(&w, vec![row(80, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    ledger.save(&path).unwrap();
    let back = NotifyLedger::load(&path);
    let _ = std::fs::remove_file(&path);
    assert!(is_failing(&back, &w));

    // And a ledger written before the field existed reads as nothing failing.
    let old: NotifyLedger =
        serde_json::from_str(r#"{"seen":[],"baselined":["main-push"]}"#).unwrap();
    assert!(!is_failing(&old, &w));
}

/// ⛔ A ledger that an older version wrote says that the watch is failing and not
/// on what: pipeline 80 failed, and it may be gone by now, or the watch may show
/// another branch. No green one is announced as its fix. A failure that is still
/// there on the first tick is recorded with its pipeline, and owed its fix.
#[test]
fn an_older_versions_failing_watch_is_fixed_by_nothing_it_cannot_be_proven_by() {
    let old =
        r#"{"seen":["80|blocking_failure|"],"baselined":["main-push"],"failing":["main-push"]}"#;
    let main = watch();
    let mut next = main.clone();
    next.ref_pattern = "next".into();
    let green = |id| row(id, "deployed", "live", false, &[]);
    let red = |id| row(id, "failed", "absent", false, &["lint"]);
    let running = |id| row(id, "running", "absent", true, &[]);
    for w in [&main, &next] {
        // The first tick after the upgrade, and whether the failure is on it.
        for (rows, proven) in [
            (vec![green(79)], false),
            (vec![green(80)], false),
            (vec![green(81)], false),
            (vec![running(80), green(79)], false),
            (vec![running(81), green(79)], false),
            (vec![red(80), green(79)], true),
            (vec![running(81), red(80)], true),
        ] {
            let case = format!("{} {}, {}", rows[0].id, rows[0].state, w.ref_pattern);
            let mut ledger: NotifyLedger = serde_json::from_str(old).unwrap();
            assert!(!is_failing(&ledger, w), "{case}");
            let out = notifications_for(w, &view(w, rows), &mut ledger);
            assert!(!kinds(&out).contains(&"recovered"), "{case}");
            assert_eq!(is_failing(&ledger, w), proven, "{case}");
            assert!(!ledger.failing.contains("main-push"), "{case}");

            let out = notifications_for(w, &view(w, vec![green(82)]), &mut ledger);
            let said = if proven { "recovered" } else { "deployed" };
            assert_eq!(kinds(&out), [said], "{case}");

            // From here on it is a watch like any other.
            notifications_for(w, &view(w, vec![red(83)]), &mut ledger);
            let out = notifications_for(w, &view(w, vec![green(84)]), &mut ledger);
            assert_eq!(kinds(&out), ["recovered"], "{case}");
            assert!(ledger.failing.is_empty(), "{case}");
        }
    }
}

/// The old record is gone from the file too, also when nothing else changed.
#[test]
fn an_older_versions_failing_record_is_dropped_from_the_file() {
    let path = std::env::temp_dir().join(format!("bw-noise-old-{}.json", std::process::id()));
    let w = watch();
    let green = view(&w, vec![row(81, "deployed", "live", false, &[])]);
    let mut ledger = baselined(&w);
    notifications_for(&w, &green, &mut ledger);
    ledger.failing = ["main-push".to_string(), "other".to_string()].into();
    ledger.save(&path).unwrap();

    let mut ledger = NotifyLedger::load(&path);
    assert!(notifications_for(&w, &green, &mut ledger).is_empty());
    ledger.save_if_changed(&path).unwrap();
    let kept = NotifyLedger::load(&path).failing;
    let _ = std::fs::remove_file(&path);
    assert_eq!(kept, ["other".to_string()].into());
}

/// ⛔ The pipeline that failed is deleted, or drops off the page that is read, or
/// is run again and stopped. The green one before it is then the newest that
/// passed, and has fixed nothing. The next one that passes has.
#[test]
fn an_older_green_pipeline_is_not_the_fix_of_a_failed_one_that_is_gone() {
    let w = watch();
    let green = row(9, "deployed", "live", false, &[]);
    let red = row(10, "failed", "absent", false, &["lint"]);
    for left in [
        vec![green.clone()],
        vec![row(10, "canceled", "absent", false, &[]), green.clone()],
        // The one before it had failed too, and passes when it is run again.
        vec![row(8, "deployed", "live", false, &[])],
    ] {
        let mut ledger = baselined(&w);
        notifications_for(&w, &view(&w, vec![red.clone(), green.clone()]), &mut ledger);
        let case = format!("{} of {}", left[0].id, left.len());
        for _ in 0..2 {
            let out = notifications_for(&w, &view(&w, left.clone()), &mut ledger);
            assert!(!kinds(&out).contains(&"recovered"), "{case}");
            assert!(is_failing(&ledger, &w), "{case}");
        }
        let fixed = view(
            &w,
            [vec![row(12, "deployed", "live", false, &[])], left].concat(),
        );
        let out = notifications_for(&w, &fixed, &mut ledger);
        assert_eq!(kinds(&out), ["recovered"], "{case}");
        assert_eq!(out[0].pipeline_id, 12);
        assert!(!is_failing(&ledger, &w), "{case}");
    }
}

/// ⛔ A watch that is failing is pointed at another branch and keeps its id. The
/// green pipeline there fixed nothing: not a word of "fixed again", and each
/// branch is owed its own.
#[test]
fn a_watch_that_is_pointed_at_another_branch_does_not_hear_that_the_old_one_is_fixed() {
    let main = watch();
    let mut next = main.clone();
    next.ref_pattern = "next".into();
    let mut ledger = baselined(&main);
    let red = |id| row(id, "failed", "absent", false, &["lint"]);
    let green = |id| row(id, "deployed", "live", false, &[]);
    notifications_for(&main, &view(&main, vec![red(10)]), &mut ledger);
    assert!(is_failing(&ledger, &main) && !is_failing(&ledger, &next));

    let out = notifications_for(&next, &view(&next, vec![green(11)]), &mut ledger);
    assert_eq!(kinds(&out), ["deployed"]);
    notifications_for(&next, &view(&next, vec![red(12)]), &mut ledger);
    let out = notifications_for(&next, &view(&next, vec![green(13)]), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"]);
    assert!(is_failing(&ledger, &main) && !is_failing(&ledger, &next));

    let out = notifications_for(&main, &view(&main, vec![green(14)]), &mut ledger);
    assert_eq!(kinds(&out), ["recovered"]);
    assert!(!is_failing(&ledger, &main));
}

// ---------------------------------------------------------------------------
// A burst is folded into one
// ---------------------------------------------------------------------------

fn note(watch: &str, n: u64, url: Option<&str>) -> Notification {
    Notification {
        watch: watch.into(),
        kind: NotifyKind::Deployed,
        pipeline_id: n,
        title: format!("{watch} #{n}: deployed"),
        body: "all green".into(),
        url: url.map(str::to_string),
        key: format!("{n}|deployed|"),
    }
}

#[test]
fn up_to_three_notifications_are_delivered_as_they_are() {
    assert_eq!(BATCH_OVER, 3);
    let three: Vec<_> = (1..=3).map(|n| note("web", n, None)).collect();
    assert_eq!(batch(three.clone()), three);
    assert!(batch(Vec::new()).is_empty());
}

#[test]
fn more_than_three_in_one_poll_are_folded_into_one() {
    let five: Vec<_> = (1..=5)
        .map(|n| {
            note(
                if n % 2 == 0 { "api" } else { "web" },
                n,
                Some("https://x/1"),
            )
        })
        .collect();
    let out = batch(five);
    assert_eq!(out.len(), 1, "{out:#?}");
    let n = &out[0];
    assert_eq!(n.kind.as_str(), "batch");
    assert_eq!(n.title, "bridgewatch: 5 updates");
    assert_eq!(
        n.body,
        "web #1: deployed\napi #2: deployed\nweb #3: deployed\nand 2 more"
    );
    assert_eq!(
        n.url.as_deref(),
        Some("https://x/1"),
        "every one pointed there"
    );
    assert_eq!(n.watch, "", "more than one watch");
}

#[test]
fn a_folded_burst_links_nowhere_when_its_parts_disagree() {
    let four = vec![
        note("web", 1, Some("https://x/1")),
        note("web", 2, Some("https://x/2")),
        note("web", 3, None),
        note("web", 4, Some("https://x/1")),
    ];
    let out = batch(four);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].url, None);
    assert_eq!(out[0].watch, "web");
}

// ---------------------------------------------------------------------------
// The rest of the kinds, the click target, and the ledger at its edges
// ---------------------------------------------------------------------------

/// `started` is off in the shipped config; turned on, a live row says so.
#[test]
fn a_live_row_is_announced_as_started_when_asked_for() {
    let mut w = watch();
    w.notify.started = true;
    let mut ledger = baselined(&w);
    let out = notifications_for(
        &w,
        &view(&w, vec![row(7, "running", "in_progress", true, &[])]),
        &mut ledger,
    );
    assert!(kinds(&out).contains(&"started"), "{:?}", kinds(&out));
}

#[test]
fn each_click_target_lands_where_it_says() {
    use bridgewatch_core::config::ClickTarget;
    use bridgewatch_core::notify::click_url;
    let mut r = row(7, "deployed", "live", false, &[]);
    let pipeline = Some("https://gitlab.example/p/-/pipelines/7".to_string());
    assert_eq!(click_url(ClickTarget::None, &r), None);
    assert_eq!(click_url(ClickTarget::Pipeline, &r), pipeline);
    // A marker with no page of its own falls back to the pipeline.
    assert_eq!(click_url(ClickTarget::MarkerJob, &r), pipeline);
    r.deploy_marker.as_mut().unwrap().web_url = Some("https://gitlab.example/p/-/jobs/1".into());
    assert_eq!(
        click_url(ClickTarget::MarkerJob, &r).as_deref(),
        Some("https://gitlab.example/p/-/jobs/1")
    );
}

#[test]
fn a_key_recorded_twice_is_kept_once() {
    let mut ledger = NotifyLedger::default();
    ledger.record("7|finished|deployed".into());
    ledger.record("7|finished|deployed".into());
    assert_eq!(ledger.seen.len(), 1);
}

/// ⛔ When every key left belongs to a pipeline on screen, the ledger runs over
/// its cap rather than trim one, by at most what is on screen.
#[test]
fn a_full_ledger_of_on_screen_keys_runs_over_the_cap_rather_than_trim_one() {
    use bridgewatch_core::notify::LEDGER_MAX_KEYS;
    let w = watch();
    let mut ledger = baselined(&w);
    for i in 0..LEDGER_MAX_KEYS {
        ledger.record(format!("7|old|{i}"));
    }
    let out = notifications_for(
        &w,
        &view(&w, vec![row(7, "failed", "absent", false, &["lint"])]),
        &mut ledger,
    );
    assert!(kinds(&out).contains(&"blocking_failure"));
    assert!(ledger.seen.len() > LEDGER_MAX_KEYS);
    assert!(ledger.contains("7|old|0"), "no on-screen key was trimmed");
}

// ---------------------------------------------------------------------------
// A pipeline that was not read whole
// ---------------------------------------------------------------------------

/// `row`, from a tick that could not read all of it.
fn unread(row: PipelineView) -> PipelineView {
    let mut row = serde_json::to_value(row).expect("view encodes");
    row["incomplete"] = true.into();
    serde_json::from_value(row).expect("view decodes")
}

/// ⛔ A marker succeeded, and a list is missing: another marker may be in it. The
/// deploy is not said until the tick that reads all of it, and then once.
#[test]
fn a_deploy_is_said_once_its_pipeline_is_read_whole() {
    let w = watch();
    let mut ledger = baselined(&w);
    for state in ["unknown", "running"] {
        let rows = vec![unread(row(10, state, "live", state == "running", &[]))];
        let out = notifications_for(&w, &view(&w, rows), &mut ledger);
        assert!(out.is_empty(), "{state}: {:?}", kinds(&out));
    }
    let whole = || view(&w, vec![row(10, "deployed", "live", false, &[])]);
    assert_eq!(
        kinds(&notifications_for(&w, &whole(), &mut ledger)),
        ["deployed"]
    );
    assert!(notifications_for(&w, &whole(), &mut ledger).is_empty());
}

/// A failure that was seen is one whatever the missing list holds.
#[test]
fn a_failure_is_said_although_the_pipeline_was_not_read_whole() {
    let w = watch();
    let mut ledger = baselined(&w);
    let rows = vec![unread(row(10, "failed", "absent", false, &["build"]))];
    let out = notifications_for(&w, &view(&w, rows), &mut ledger);
    assert_eq!(kinds(&out), ["blocking_failure"]);
}

/// ⛔ A pipeline that ended before the launch is not news on the second tick
/// either, however it ended, when the first one could not read all of it.
#[test]
fn a_pipeline_half_read_at_the_launch_is_not_announced_when_it_is_read() {
    let w = watch();
    for (state, deploy, failures) in [
        ("deployed", "live", vec![]),
        ("deployed_with_failure", "live", vec!["lint"]),
        ("succeeded_no_deploy", "absent", vec![]),
        ("canceled", "canceled", vec![]),
        ("failed", "failed", vec!["build"]),
    ] {
        let mut ledger = NotifyLedger::default();
        let older = || row(9, "failed", "absent", false, &["build"]);
        let first = vec![unread(row(10, "unknown", "absent", false, &[])), older()];
        assert!(notifications_for(&w, &view(&w, first), &mut ledger).is_empty());
        let second = vec![row(10, state, deploy, false, &failures), older()];
        let out = notifications_for(&w, &view(&w, second), &mut ledger);
        assert!(out.is_empty(), "{state}: {:?}", kinds(&out));

        // The next push is news.
        let third = vec![row(11, "failed", "absent", false, &["build"])];
        let out = notifications_for(&w, &view(&w, third), &mut ledger);
        assert_eq!(kinds(&out), ["blocking_failure"], "{state}");
    }
}
