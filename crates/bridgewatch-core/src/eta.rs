// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! How long a deploy usually takes, learned from the watch's own history.
//!
//! The tray answers "did my push deploy". While it is still running, the next
//! question is "how long until it does", and the watch already knows: every
//! pipeline it has seen deploy is one measurement of that, taken from data the
//! poller had fetched anyway. Nothing here sends a request.
//!
//! One sample is `marker.finished_at - pipeline.created_at` for a pipeline whose
//! deploy outcome is `live`, that is, from the push to the moment the marker
//! job finished. The estimate is the median of the last [`MAX_SAMPLES`], and it
//! is only offered once there are [`MIN_SAMPLES`] of them.
//!
//! Samples are keyed by what the watch points at as well as its `id`
//! ([`watch_key`]): the file is one per user, and two configurations may each
//! have a `main-push` on a different project. Renaming a watch, or pointing it
//! at another project, starts its history again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::{Account, Watch};
use crate::state;
use crate::verdict::PipelineView;

/// How many samples a watch keeps. The newest pipelines win.
pub const MAX_SAMPLES: usize = 20;

/// How many samples a watch needs before it offers an estimate. Fewer than
/// three is not a typical duration, it is an anecdote.
pub const MIN_SAMPLES: usize = 3;

/// What a running row shows: the usual duration and how far in it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eta {
    /// The median of the watch's samples, in seconds.
    pub typical_secs: u64,
    /// Seconds since the pipeline was created, at the poll that built the row.
    pub elapsed_secs: u64,
}

/// One pipeline's push-to-deployed time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// The pipeline it was measured on, which is what makes recording it twice
    /// a no-op.
    pub pipeline_id: u64,
    /// `marker.finished_at - pipeline.created_at`, in whole seconds.
    pub secs: u64,
}

/// The median of `samples`, or `None` for none. An even count takes the mean
/// of the middle two, rounded down.
pub fn median(samples: &[u64]) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    Some(if sorted.len().is_multiple_of(2) {
        // Widened, so two samples near `u64::MAX` cannot overflow the sum.
        ((u128::from(sorted[mid - 1]) + u128::from(sorted[mid])) / 2) as u64
    } else {
        sorted[mid]
    })
}

/// The estimate for a running row, or `None` when there is nothing honest to
/// say.
///
/// * fewer than [`MIN_SAMPLES`] samples: `None`;
/// * `elapsed_secs` negative, which is clock skew between this machine and the
///   provider on a pipeline created a moment ago: clamped to 0;
/// * `elapsed_secs` more than twice the median: `None`. A deploy that has run
///   for twice its usual time is not "usually ~11m" any more; it is stuck or
///   unusual, and a typical figure beside it only reads as a broken promise.
pub fn estimate(samples: &[u64], elapsed_secs: i64) -> Option<Eta> {
    if samples.len() < MIN_SAMPLES {
        return None;
    }
    let typical_secs = median(samples)?;
    let elapsed_secs = u64::try_from(elapsed_secs).unwrap_or(0);
    if elapsed_secs > typical_secs.saturating_mul(2) {
        return None;
    }
    Some(Eta {
        typical_secs,
        elapsed_secs,
    })
}

/// Seconds from `from` to `to`, both RFC 3339, or `None` when either does not
/// parse. Negative when `to` is earlier.
pub fn seconds_between(from: &str, to: &str) -> Option<i64> {
    let from: Timestamp = from.parse().ok()?;
    let to: Timestamp = to.parse().ok()?;
    Some(to.duration_since(from).as_secs())
}

/// The sample one deployed pipeline gives, or `None` when it gives none.
///
/// ⛔ A missing or unreadable time is NO sample, not a guess. Falling back to
/// `updated_at` or to "now" would record how long ago the pipeline was polled
/// rather than how long it took to deploy, and on the first `check` after a
/// week away that is a week-long sample in a median of minutes. A duration that
/// is zero or negative is clock skew or a provider bug, and is dropped the same
/// way.
pub fn deploy_sample(created_at: Option<&str>, marker_finished_at: Option<&str>) -> Option<u64> {
    let secs = seconds_between(created_at?, marker_finished_at?)?;
    u64::try_from(secs).ok().filter(|s| *s > 0)
}

/// Whether a row is still on its way to a deploy, which is the only kind of row
/// that carries an estimate.
///
/// A marker in flight (`in_progress`) is the plain case. The other is a live
/// pipeline on a watch that HAS markers, none of which has been seen yet
/// (`absent`): the lane that carries the marker has not started, and that is
/// exactly the stretch of a push somebody is waiting through. Every other
/// outcome has settled (`live`, `failed`, `dead`, `canceled`) or cannot be read
/// (`unknown`), and an estimate beside it would be noise.
pub fn is_running(row: &PipelineView, has_markers: bool) -> bool {
    match row.deploy.as_str() {
        "in_progress" => true,
        "absent" => has_markers && row.live,
        _ => false,
    }
}

/// The key a watch's samples are kept under:
/// `<provider>|<server>|<project>|<watch id>`.
///
/// Provider and server are the account's, so the account's alias and its token
/// do not matter: two accounts that see the same project see the same deploys.
///
/// ⚠️ An older version keyed by the id alone. A key of its is never read here
/// (nothing says which project it measured, and two may be mixed in it) and
/// never removed, so that version still finds it. The two shapes share one map
/// because that version writes back what it knows and drops the rest: samples
/// in a field of their own would be gone after its first save. An id spelled
/// exactly like a key of this shape would be read as one, which no id is by
/// accident.
pub fn watch_key(account: &Account, watch: &Watch) -> String {
    state::key(&[
        account.provider.as_str(),
        &state::server(&account.base_url),
        &state::project(&watch.project),
        &watch.id,
    ])
}

/// Every watch's samples, persisted beside the notification ledger.
///
/// ⚠️ One file for the app AND the CLI, where the ledger keeps two: a sample is
/// a fact about one pipeline, so [`EtaHistory::save_merged`] re-reads the file
/// and takes the union before it writes, and a `bridgewatch check` both learns
/// from the app's history and adds to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EtaHistory {
    /// Samples per [`watch_key`], in ascending pipeline id.
    #[serde(default)]
    pub watches: BTreeMap<String, Vec<Sample>>,
}

impl EtaHistory {
    /// `<state or data dir>/bridgewatch/eta.json`, the directory the
    /// notification ledger lives in.
    pub fn default_path() -> PathBuf {
        crate::notify::NotifyLedger::path_named("eta.json")
    }

    /// Load the history. A missing file is an empty history and says nothing,
    /// because that is every first run. An unreadable or corrupt one is an
    /// empty history with one `warn`: the estimate is a convenience, and a bad
    /// file must cost the samples, never the poll.
    pub fn load(path: &Path) -> Self {
        match Self::read(path) {
            Ok(history) => history,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "the deploy-time history cannot be read; starting it again"
                );
                Self::default()
            }
        }
    }

    fn read(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let mut history: Self = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Whatever wrote it, the rules for a sample hold on the way in too.
        for samples in history.watches.values_mut() {
            normalise(samples);
        }
        Ok(history)
    }

    /// Record one sample under a watch's key. Returns `false`, and changes nothing, when that
    /// pipeline already has one, when `secs` is zero, or when the pipeline is
    /// older than every one of a full set of samples (it would be trimmed
    /// straight back out).
    pub fn record(&mut self, key: &str, pipeline_id: u64, secs: u64) -> bool {
        if secs == 0 {
            return false;
        }
        let samples = self.watches.entry(key.to_string()).or_default();
        if samples.iter().any(|s| s.pipeline_id == pipeline_id) {
            return false;
        }
        samples.push(Sample { pipeline_id, secs });
        normalise(samples);
        samples.iter().any(|s| s.pipeline_id == pipeline_id)
    }

    /// Has this pipeline been measured for this watch?
    pub fn contains(&self, key: &str, pipeline_id: u64) -> bool {
        self.watches
            .get(key)
            .is_some_and(|s| s.iter().any(|s| s.pipeline_id == pipeline_id))
    }

    /// A watch's samples, in seconds, oldest pipeline first.
    pub fn samples(&self, key: &str) -> Vec<u64> {
        self.watches
            .get(key)
            .map(|s| s.iter().map(|s| s.secs).collect())
            .unwrap_or_default()
    }

    /// Take the union with `other`. Where both hold a pipeline, `self` wins:
    /// it is the same measurement either way.
    pub fn merge(&mut self, other: &EtaHistory) {
        for (watch, theirs) in &other.watches {
            let ours = self.watches.entry(watch.clone()).or_default();
            for sample in theirs {
                if !ours.iter().any(|s| s.pipeline_id == sample.pipeline_id) {
                    ours.push(*sample);
                }
            }
            normalise(ours);
        }
    }

    /// Merge what is on disk into this history, then write the result.
    ///
    /// The read, the merge and the write are one step to every other process
    /// that saves: they happen under a lock on `<path>.lock`. An error of kind
    /// `WouldBlock` means another process held it throughout and nothing was
    /// written; this history still holds every sample, so a later call saves
    /// them.
    ///
    /// ⚠ Through [`crate::config::write_atomic`], as the ledger is: an
    /// interrupted plain write leaves a truncated file, which `load` would read
    /// as corrupt and every sample would go with it. A file that exists and
    /// does not parse is replaced by this history rather than merged, and was
    /// already warned about by `load`.
    pub fn save_merged(&mut self, path: &Path) -> std::io::Result<()> {
        self.save_merged_within(path, state::LOCK_WAIT)
    }

    /// [`Self::save_merged`], waiting at most `wait` for the lock.
    pub(crate) fn save_merged_within(
        &mut self,
        path: &Path,
        wait: std::time::Duration,
    ) -> std::io::Result<()> {
        self.save_merged_with(path, wait, &mut || ())
    }

    /// [`Self::save_merged_within`], with a step between its read and its write: where a test puts the other process.
    fn save_merged_with(
        &mut self,
        path: &Path,
        wait: std::time::Duration,
        between: &mut dyn FnMut(),
    ) -> std::io::Result<()> {
        let _lock = state::lock(path, wait)?;
        if let Ok(on_disk) = Self::read(path) {
            self.merge(&on_disk);
        }
        between();
        // Maps keyed by strings: always serialisable.
        let body = serde_json::to_string(self).expect("the history serialises");
        crate::config::write_atomic(path, &body)
    }
}

/// Sort by pipeline id, drop zero-second and duplicate samples, and keep the
/// newest [`MAX_SAMPLES`].
///
/// ⛔ "Newest" is the highest pipeline id, not the last one recorded. By
/// insertion order a pipeline still on screen that had been trimmed out would
/// be recorded again on the next tick as the newest sample, and then again
/// after the next trim. By id it is the oldest, and is trimmed on arrival.
fn normalise(samples: &mut Vec<Sample>) {
    samples.retain(|s| s.secs > 0);
    samples.sort_by_key(|s| s.pipeline_id);
    samples.dedup_by_key(|s| s.pipeline_id);
    if samples.len() > MAX_SAMPLES {
        samples.drain(..samples.len() - MAX_SAMPLES);
    }
}

/// Seconds from `created_at` to `now`, or `None` when it does not parse.
pub fn elapsed_since(created_at: Option<&str>, now: Timestamp) -> Option<i64> {
    let created: Timestamp = created_at?.parse().ok()?;
    Some(now.duration_since(created).as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_key_names_the_server_the_project_and_the_watch_and_nothing_of_the_account() {
        let key = |alias: &str, account: &str, project: &str| {
            let raw = format!(
                "[accounts.{alias}]\n{account}\n[[watches]]\nid = \"main\"\n\
                 account = \"{alias}\"\nproject = {project}\n"
            );
            let config: crate::Config = toml::from_str(&raw).expect("deserialises");
            watch_key(&config.accounts[alias], &config.watches[0])
        };
        let env = r#"token = { env = "A" }"#;
        assert_eq!(key("a", env, "7"), "gitlab|https://gitlab.com|7|main");
        assert_eq!(key("b", "token = { own = true }", "7"), key("a", env, "7"));
        assert_ne!(key("a", env, "8"), key("a", env, "7"));
        assert_eq!(
            key("a", "provider = \"github\"", "\"Acme/App\""),
            "github|https://api.github.com|acme/app|main"
        );
        let on = |provider: &str| {
            let raw = format!("provider = \"{provider}\"\nbase_url = \"https://ci.example\"");
            key("a", &raw, "\"acme/app\"")
        };
        assert_ne!(on("gitlab"), on("github"), "two forges on one host");
    }

    /// Two processes save at once: the second arrives after the first has read
    /// the file and before it writes. It is told to wait, and whichever writes
    /// last still has both samples.
    #[test]
    fn a_save_that_lands_inside_another_save_loses_nothing() {
        let dir = std::env::temp_dir().join(format!("bw-eta-race-{}", std::process::id()));
        let path = dir.join("eta.json");
        let mut app = EtaHistory::default();
        app.record("w", 1, 600);
        let mut cli = EtaHistory::default();
        cli.record("w", 2, 700);

        let mut inside = Ok(());
        app.save_merged_with(&path, Duration::ZERO, &mut || {
            inside = cli.save_merged_with(&path, Duration::ZERO, &mut || ());
        })
        .expect("the first save writes");
        let after = cli.save_merged(&path);

        let kept = EtaHistory::load(&path).samples("w");
        std::fs::remove_dir_all(&dir).ok();
        assert!(after.is_ok());
        assert_eq!(kept, [600, 700]);
        assert_eq!(
            inside.expect_err("held back").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
