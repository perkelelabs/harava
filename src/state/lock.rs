//! The lock file `~/.local/state/harava/lock`: one run at a time.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::paths::Paths;

/// How long a run waits for a lock that another run holds.
///
/// A child process has a copy of the lock descriptor from the fork until it
/// executes its program (the descriptor is close-on-exec). An `flock` lock
/// belongs to the open file, so the child holds the lock for this short time,
/// also after the holder drops its guard. This occurs when one thread starts
/// a command while another thread releases the lock and takes it again. The
/// wait also lets a command from the menu wait for a run that ends now.
const WAIT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(10);

/// An exclusive lock on the lock file (`flock`). A run that changes state
/// holds it until the value is dropped. The kernel releases the lock also
/// when the process stops.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

impl RunLock {
    /// Takes the lock. When another run holds it, waits up to one second,
    /// then fails with "another harava run is active". Writes the process ID
    /// into the file, for the message of the next run.
    pub fn acquire(paths: &Paths) -> anyhow::Result<Self> {
        let path = paths.lock_file();
        let cannot = || format!("cannot lock {}", path.display());
        fs::create_dir_all(paths.state_dir()).with_context(cannot)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(cannot)?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if started.elapsed() < WAIT => thread::sleep(POLL),
                Err(TryLockError::WouldBlock) => {
                    let holder = fs::read_to_string(&path).unwrap_or_default();
                    match holder.trim() {
                        "" => bail!("another harava run is active"),
                        pid => bail!("another harava run is active (process {pid})"),
                    }
                }
                Err(TryLockError::Error(error)) => return Err(error).with_context(cannot),
            }
        }
        file.set_len(0)
            .and_then(|()| writeln!(file, "{}", std::process::id()))
            .with_context(cannot)?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use tempfile::TempDir;

    #[test]
    fn a_second_lock_fails_while_the_first_is_held() {
        let home = TempDir::new().unwrap();
        let paths = Paths::for_home(home.path());
        let first = RunLock::acquire(&paths).unwrap();
        let error = RunLock::acquire(&paths).unwrap_err().to_string();
        assert!(error.contains("another harava run is active"), "{error}");
        assert!(error.contains(&std::process::id().to_string()), "{error}");
        drop(first);
        let _again = RunLock::acquire(&paths).unwrap();
    }

    #[test]
    fn a_child_that_has_not_executed_its_program_does_not_stop_the_next_run() {
        let home = TempDir::new().unwrap();
        let paths = Paths::for_home(home.path());
        let first = RunLock::acquire(&paths).unwrap();
        thread::scope(|scope| {
            let child = scope.spawn(|| {
                let mut command = Command::new("true");
                // SAFETY: the closure only sleeps, which is safe after a fork.
                unsafe {
                    command.pre_exec(|| {
                        thread::sleep(Duration::from_millis(300));
                        Ok(())
                    });
                }
                command.status().unwrap()
            });
            // The child is now between its fork and its exec, and has a copy
            // of the lock descriptor.
            thread::sleep(Duration::from_millis(100));
            drop(first);
            let _again = RunLock::acquire(&paths).unwrap();
            assert!(child.join().unwrap().success());
        });
    }

    #[test]
    fn a_command_that_runs_on_after_the_run_does_not_hold_the_lock() {
        let home = TempDir::new().unwrap();
        let paths = Paths::for_home(home.path());
        let first = RunLock::acquire(&paths).unwrap();
        let mut sleeper = Command::new("sleep").arg("10").spawn().unwrap();
        drop(first);
        let again = RunLock::acquire(&paths);
        sleeper.kill().unwrap();
        sleeper.wait().unwrap();
        again.unwrap();
    }
}
