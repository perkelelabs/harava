//! A tree with files of a subuid goes from the engine through `podman
//! unshare` to `harava internal-remove`. The fake podman runs the command
//! line that it gets, with the real harava binary in place of the test
//! binary, and with no user namespace.
//!
//! The test calls the commands of the library with a time 40 days after
//! now, because a test cannot make the ctime of a file old (ADR 0005).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use clap::Parser;
use harava::cli::Cli;
use harava::commands::{self, Context};
use harava::fsops::MountTable;
use harava::paths::Paths;
use harava::run::Runner;
use harava::state;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use tempfile::TempDir;

struct World {
    _dir: TempDir,
    base: PathBuf,
    ctx: Context,
}

impl World {
    /// A home in mode `apply` with the root `~/tmp`, a fake podman with no
    /// objects, and no `go`.
    fn new() -> Self {
        // Below `target/`, because `/tmp` can be mounted `noexec`.
        let dir = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let bin = base.join("bin");
        // A process that harava can read, so that the process check is
        // complete.
        for path in [home.join("tmp"), bin.clone(), base.join("proc/1/fd")] {
            fs::create_dir_all(path).unwrap();
        }
        let config = home.join(".config/harava");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.json"),
            r#"{"mode": "apply", "roots": [{"path": "~/tmp", "policy": "all"}]}"#,
        )
        .unwrap();
        write_podman(&base, &bin);
        let ctx = Context {
            paths: Paths::for_home(&home),
            runner: Runner::new().with_path(&bin).with_env("HOME", &home),
            mounts: MountTable::default(),
            now: Timestamp::now() + SignedDuration::from_hours(24 * 40),
            time_zone: TimeZone::UTC,
            proc_root: base.join("proc"),
        };
        Self {
            _dir: dir,
            base,
            ctx,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.ctx.paths.home().join(relative)
    }

    fn run(&self, line: &str) -> String {
        let cli = Cli::try_parse_from(line.split_whitespace()).unwrap();
        let mut out = Vec::new();
        commands::run(&self.ctx, &cli.command, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// The `podman unshare` lines that the fake got.
    fn unshare_calls(&self) -> Vec<String> {
        fs::read_to_string(self.base.join("podman.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with("unshare "))
            .map(str::to_owned)
            .collect()
    }
}

/// A fake podman with no objects. `podman unshare <exe> ARGS` runs the real
/// harava with ARGS.
fn write_podman(base: &Path, bin: &Path) {
    let info = format!(
        r#"{{"host": {{"security": {{"rootless": true}}, "serviceIsRemote": false}}, "store": {{"graphRoot": "{storage}", "graphDriverName": "overlay", "volumePath": "{storage}/volumes", "imageStore": {{"number": 0}}}}}}"#,
        storage = base.join("storage").display()
    );
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{log}'\n\
         case \"$*\" in\n\
         'info --format json') printf '%s\\n' '{info}' ;;\n\
         'volume ls --format json' | 'image ls --format json' | 'system df --format json') echo '[]' ;;\n\
         'ps --all --quiet --no-trunc') ;;\n\
         'unshare '*) shift 2; exec '{harava}' \"$@\" ;;\n\
         *) echo \"Error: the fake has no answer for: $*\" >&2; exit 125 ;;\n\
         esac\n",
        log = base.join("podman.log").display(),
        harava = env!("CARGO_BIN_EXE_harava"),
    );
    let podman = bin.join("podman");
    fs::write(&podman, script).unwrap();
    fs::set_permissions(&podman, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn clean_removes_a_buildah_cache_with_internal_remove_in_podman_unshare() {
    let w = World::new();
    let cache = w.path("tmp/buildah-cache-1000");
    fs::create_dir_all(cache.join("layer/usr")).unwrap();
    fs::write(cache.join("layer/usr/file"), "x").unwrap();
    let call = format!(
        "unshare {} internal-remove --root {} --path {}",
        std::env::current_exe().unwrap().display(),
        w.path("tmp").display(),
        cache.display()
    );

    let output = w.run("harava clean --dry-run");
    assert!(output.contains("Dry run: 1 item"), "{output}");
    assert!(cache.join("layer/usr/file").exists());
    assert_eq!(w.unshare_calls(), vec![format!("{call} --dry-run")]);

    // The parent harava holds the run lock: internal-remove must not take it.
    let output = w.run("harava clean");
    assert!(output.contains("Removed 1 item"), "{output}");
    assert!(!cache.exists());
    assert_eq!(w.unshare_calls().last(), Some(&call));
    let history = state::read_history(&w.ctx.paths, None).unwrap();
    let removals: Vec<_> = history.iter().filter(|line| !line.dry_run).collect();
    assert_eq!(removals.len(), 1);
    assert!(w.path("tmp").exists(), "the root stays");
}
