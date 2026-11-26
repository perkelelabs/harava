//! The lock file `~/.local/state/harava/lock`: one run at a time.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;

use anyhow::{Context, bail};

use crate::paths::Paths;

/// An exclusive lock on the lock file (`flock`). A run that changes state
/// holds it until the value is dropped. The kernel releases the lock also
/// when the process stops.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

impl RunLock {
    /// Takes the lock, or fails at once with "another harava run is active".
    /// Writes the process ID into the file, for the message of the next run.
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
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let holder = fs::read_to_string(&path).unwrap_or_default();
                match holder.trim() {
                    "" => bail!("another harava run is active"),
                    pid => bail!("another harava run is active (process {pid})"),
                }
            }
            Err(TryLockError::Error(error)) => return Err(error).with_context(cannot),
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
}
