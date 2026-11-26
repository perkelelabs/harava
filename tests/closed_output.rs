//! The binary must finish its removals when the reader of its output stops
//! reading, for example the GNOME Shell menu during the lock screen. Then
//! each write to standard output and standard error fails with `EPIPE`.
//!
//! The test runs the binary with a temporary `HOME`, no XDG variables, and a
//! `PATH` that has only a fake `go`. The Go build cache is the only removal
//! that a new file can have: it has a size limit, not an age limit.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use tempfile::TempDir;

const README: &str = "This directory holds cached build artifacts from the Go build command.\n";

struct Home {
    _dir: TempDir,
    base: PathBuf,
}

impl Home {
    /// A home in mode `apply` with a Go build cache of 64K and a limit of 4K.
    fn new() -> Self {
        // Below `target/`, because `/tmp` can be mounted `noexec`.
        let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let cache = base.join("home/.cache/go-build");
        fs::create_dir_all(cache.join("0a")).unwrap();
        fs::write(cache.join("README"), README).unwrap();
        fs::write(cache.join("0a/0a1b-d"), vec![7u8; 64 << 10]).unwrap();
        let config = base.join("home/.config/harava");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.json"),
            r#"{"mode": "apply", "roots": [{"path": "~/tmp", "policy": "all"}], "go_cache_limit": "4K"}"#,
        )
        .unwrap();
        fs::create_dir_all(base.join("bin")).unwrap();
        let go = base.join("bin/go");
        fs::write(
            &go,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
                 case \"$*\" in\n\
                 'env GOCACHE') echo '{}' ;;\n\
                 'env GOMODCACHE') echo '{}' ;;\n\
                 'clean -cache') ;;\n\
                 *) exit 2 ;;\n\
                 esac\n",
                base.join("go.log").display(),
                cache.display(),
                base.join("home/go/pkg/mod").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&go, fs::Permissions::from_mode(0o755)).unwrap();
        Self { _dir: dir, base }
    }

    /// Runs the binary with standard output and standard error on a pipe
    /// whose reader is closed.
    fn run_with_closed_output(&self, args: &[&str]) -> ExitStatus {
        let (reader, writer) = io::pipe().unwrap();
        drop(reader);
        Command::new(env!("CARGO_BIN_EXE_harava"))
            .args(args)
            .env_clear()
            .env("HOME", self.base.join("home"))
            .env("PATH", self.base.join("bin"))
            .stdin(Stdio::null())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .status()
            .unwrap()
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.base.join(relative)).unwrap_or_default()
    }
}

fn history_lines(home: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(home.join(".local/state/harava/history.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn clean_with_closed_output_pipes_finishes_and_writes_the_history() {
    let home = Home::new();
    let status = home.run_with_closed_output(&["clean"]);
    assert!(status.success(), "{status:?}");
    assert!(home.read("go.log").contains("clean -cache"));
    let lines = history_lines(&home.base.join("home"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["rule"], "go_cache_over_limit");
    assert_eq!(lines[0]["dry_run"], false);
    let state = home.base.join("home/.local/state/harava");
    assert!(state.join("suggestions.json").exists());
    assert!(state.join("usage.json").exists());
}

#[test]
fn an_error_with_a_closed_standard_error_exits_with_code_1() {
    let home = Home::new();
    let status = home.run_with_closed_output(&["approve", "--plan", "0123456789abcdef"]);
    assert_eq!(status.code(), Some(1), "{status:?}");
}
