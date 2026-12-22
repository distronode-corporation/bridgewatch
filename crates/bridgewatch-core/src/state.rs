// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! What the two state files (the notification ledger and the deploy-time
//! history) share: the lock a save holds.
//!
//! Both files are one per user, whatever configuration is loaded, and several
//! processes write them: the app, a `bridgewatch watch`, the one the VS Code
//! extension starts.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a save waits for another process's save before it gives up. A save
/// takes milliseconds, so only a process stopped in the middle of one gets
/// near it, and the poller must not stop with that process: it keeps what it
/// has not saved and tries again on its next tick.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(1);

/// How often a waiting save looks again.
const LOCK_RETRY: Duration = Duration::from_millis(5);

/// The lock file beside `path`: `eta.json.lock` for `eta.json`.
///
/// ⛔ Not the state file itself, which every save replaces by a rename: a lock
/// on the replaced file holds nobody back. Never deleted, because a process
/// waiting on a deleted lock file and one creating it anew would both get in.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// Run `save` while holding `path`'s lock, so that a read, merge and write is
/// one step to every other process that saves through here.
///
/// The operating system drops the lock when its holder exits, however it
/// exits, so a crash never leaves the file locked. An error of kind
/// [`ErrorKind::WouldBlock`] means `wait` passed and nothing was written.
///
/// ⚠️ A file system that cannot lock (some network mounts) saves without one,
/// as every version before this did: losing a sample to a race is better than
/// never keeping any.
pub(crate) fn locked<T>(
    path: &Path,
    wait: Duration,
    save: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lock_path(path))?;
    acquire(|| File::try_lock(&lock), wait)?;
    // Dropped (and so released) after `save`, on every path out of it.
    let out = save();
    drop(lock);
    out
}

/// Take the lock through `try_lock`, waiting at most `wait`.
fn acquire(
    mut try_lock: impl FnMut() -> std::result::Result<(), TryLockError>,
    wait: Duration,
) -> Result<()> {
    let start = Instant::now();
    loop {
        match try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Error::new(
                    ErrorKind::WouldBlock,
                    "another bridgewatch process is saving it",
                ));
            }
            Err(TryLockError::Error(e)) => {
                tracing::debug!(error = %e, "the state file cannot be locked; saving without a lock");
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_is_waited_for_and_then_given_up_on() {
        let mut answers = vec![Ok(()), Err(TryLockError::WouldBlock)];
        assert!(acquire(|| answers.pop().unwrap(), Duration::from_secs(60)).is_ok());
        assert!(answers.is_empty(), "it asked twice");

        let refused = acquire(|| Err(TryLockError::WouldBlock), Duration::ZERO);
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn a_file_system_without_locks_still_saves() {
        let unsupported = || Err(TryLockError::Error(ErrorKind::Unsupported.into()));
        assert!(acquire(unsupported, Duration::ZERO).is_ok());
    }
}
