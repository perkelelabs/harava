//! Helpers for tests.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

use crate::run::GIT_REPOSITORY_VARIABLES;

/// A temporary directory where scripts can run. It is below `target/`,
/// because `/tmp` can be mounted `noexec`.
pub fn exec_tempdir() -> TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
    fs::create_dir_all(&base).unwrap();
    TempDir::new_in(base).unwrap()
}

/// Writes an executable `/bin/sh` script, for example a fake `gh`.
pub fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// An executable in the `PATH` of the test process.
pub fn which(name: &str) -> PathBuf {
    env::split_paths(&env::var_os("PATH").expect("PATH is set"))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("{name} is not in PATH"))
}

/// The real git for the setup of a test, in `dir`, with no user config and
/// with none of the git variables of the test process. A test can run in
/// `git rebase --exec`, which sets `GIT_DIR`: then `git -C <dir>` acts on the
/// repository of harava, not on `dir`.
pub fn git(dir: &Path) -> Command {
    let mut command = Command::new(which("git"));
    for name in GIT_REPOSITORY_VARIABLES {
        command.env_remove(name);
    }
    command
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}
