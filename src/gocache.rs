//! The Go build cache of the user (`go env GOCACHE`): measure it, and remove
//! it with `go clean -cache` when it is larger than `go_cache_limit`
//! (ADR 0002). See docs/containers.md.
//!
//! The cache is outside the roots, thus harava removes it only through `go`.
//! The commands go through `run::Runner`; a test never runs the real `go`.
//! Each `go` command runs in `/` with `GOTOOLCHAIN=local`, so that a `go.mod`
//! cannot make `go` download a toolchain: the only network access of harava
//! is `gh`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::Config;
use crate::fsops::{self, MountTable};
use crate::model::{Action, Class, PlanEntry, Proof, Reason, Subject};
use crate::run::{Cmd, RunError, Runner};

const ENV_TIMEOUT: Duration = Duration::from_secs(60);
const CLEAN_TIMEOUT: Duration = Duration::from_secs(1800);

/// The start of the `README` that `go` writes in its build cache.
const README_START: &[u8] = b"This directory holds cached build artifacts from the Go build";

#[derive(Debug, thiserror::Error)]
pub enum GoCacheError {
    #[error(transparent)]
    Run(#[from] RunError),
    #[error("{0} does not have the README of the Go build cache: harava does not clean it")]
    NoSignature(PathBuf),
    #[error("cannot measure {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{0} is not a go_clean_cache action")]
    NotGoAction(String),
    #[error("the Go build cache {path} changed after the plan: {reason}")]
    Changed { path: PathBuf, reason: String },
}

/// The location of the Go build cache. `None` when the cache is off
/// (`GOCACHE=off`) or the value is not an absolute path.
pub fn locate(runner: &Runner) -> Result<Option<PathBuf>, RunError> {
    env_path(runner, "GOCACHE")
}

/// The location of the Go module cache (`go env GOMODCACHE`). harava does
/// not clean it, but a removal in a root must not remove it either.
pub fn locate_module_cache(runner: &Runner) -> Result<Option<PathBuf>, RunError> {
    env_path(runner, "GOMODCACHE")
}

fn env_path(runner: &Runner, name: &str) -> Result<Option<PathBuf>, RunError> {
    let value = runner.run_ok(&go(&["env", name], ENV_TIMEOUT))?;
    let path = PathBuf::from(value.trim());
    Ok(path.is_absolute().then_some(path))
}

/// True when `dir/README` starts with the text that `go` writes.
pub fn has_signature(dir: &Path) -> bool {
    fsops::read_head(&dir.join("README"), README_START.len()).is_ok_and(|head| head == README_START)
}

/// A plan entry `go_clean_cache` when the Go build cache is larger than
/// `go_cache_limit`: the size is the proof (ADR 0002). `None` when the cache
/// is smaller, off, or not made yet. The caller shows an error as a note.
pub fn plan(
    runner: &Runner,
    config: &Config,
    mounts: &MountTable,
) -> Result<Option<PlanEntry>, GoCacheError> {
    let Some(subject) = find(runner, mounts)? else {
        return Ok(None);
    };
    let limit = config.go_cache_limit;
    if subject.bytes <= limit.0 {
        return Ok(None);
    }
    let evidence = format!(
        "{} is more than the limit {limit}",
        human_size(subject.bytes)
    );
    let proof = Proof::new(Reason::GoCacheOverLimit, evidence).expect("a proof reason");
    Ok(Some(PlanEntry::automatic(
        subject,
        Action::GoCleanCache,
        Class::GoCache,
        proof,
    )))
}

/// The Go build cache that `go` uses now, with its size. `None` when the
/// cache is off or not made yet.
pub fn find(runner: &Runner, mounts: &MountTable) -> Result<Option<Subject>, GoCacheError> {
    let Some(path) = locate(runner)? else {
        return Ok(None);
    };
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(GoCacheError::Io { path, source }),
    }
    if !has_signature(&path) {
        return Err(GoCacheError::NoSignature(path));
    }
    let item = match fsops::measure(&path, mounts) {
        Ok(item) => item,
        Err(source) => return Err(GoCacheError::Io { path, source }),
    };
    let mut subject = Subject::from_item(&item);
    subject.name = "Go build cache".to_owned();
    Ok(Some(subject))
}

/// Runs `go clean -cache` for a `go_clean_cache` plan entry, for the
/// directory of the plan (the path of the subject). Returns the bytes that
/// the entry shows.
///
/// Before the command, harava examines the directory again: it must be a
/// directory, not a symbolic link, and have the `README` of `go`. Then `go`
/// gets this directory in `GOCACHE`, with no config of the user that can
/// change it (`GOENV=off`, `GOFLAGS` empty), and `go env GOCACHE` must give
/// it back. A dry run does the same checks and does not clean.
pub fn execute(runner: &Runner, entry: &PlanEntry, dry_run: bool) -> Result<u64, GoCacheError> {
    if entry.action != Action::GoCleanCache {
        return Err(GoCacheError::NotGoAction(format!("{:?}", entry.action)));
    }
    let Some(path) = entry.subject.path.as_deref() else {
        return Err(GoCacheError::Changed {
            path: PathBuf::new(),
            reason: "the plan entry has no path".to_owned(),
        });
    };
    check_again(runner, path)?;
    if !dry_run {
        runner.run_ok(&pinned(path, &["clean", "-cache"], CLEAN_TIMEOUT))?;
    }
    Ok(entry.subject.bytes)
}

fn check_again(runner: &Runner, path: &Path) -> Result<(), GoCacheError> {
    let changed = |reason: String| GoCacheError::Changed {
        path: path.to_path_buf(),
        reason,
    };
    let meta = fs::symlink_metadata(path).map_err(|source| GoCacheError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(changed("it is not a directory".to_owned()));
    }
    if !has_signature(path) {
        return Err(GoCacheError::NoSignature(path.to_path_buf()));
    }
    let used = runner.run_ok(&pinned(path, &["env", "GOCACHE"], ENV_TIMEOUT))?;
    if Path::new(used.trim()) != path {
        return Err(changed(format!("go uses {} as the cache", used.trim())));
    }
    Ok(())
}

/// A `go` command whose build cache is `cache`, also when the go env file
/// or `GOFLAGS` of the user has other values.
fn pinned(cache: &Path, args: &[&str], timeout: Duration) -> Cmd {
    go(args, timeout)
        .env("GOCACHE", cache)
        .env("GOFLAGS", "")
        .env("GOENV", "off")
}

fn go(args: &[&str], timeout: Duration) -> Cmd {
    Cmd::new("go")
        .args(args)
        .current_dir("/")
        .env("GOTOOLCHAIN", "local")
        .timeout(timeout)
}

/// A size for the evidence text, for example `16.2G`.
fn human_size(bytes: u64) -> String {
    for (unit, shift) in [("G", 30), ("M", 20), ("K", 10)] {
        if bytes >= 1 << shift {
            return format!("{:.1}{unit}", bytes as f64 / (1u64 << shift) as f64);
        }
    }
    bytes.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ByteSize;
    use crate::model::{ItemId, Trigger};
    use crate::testutil::{exec_tempdir, write_script};
    use tempfile::TempDir;

    const README: &str = "This directory holds cached build artifacts from the Go build system.\n\
        Run \"go clean -cache\" if the directory is getting too large.\n";

    /// A fake `go` that logs each command line with its environment and
    /// working directory. `go env GOCACHE` prints `$GOCACHE` when it is set,
    /// as `go` does, else `gocache`.
    struct FakeGo {
        dir: TempDir,
    }

    impl FakeGo {
        fn new(gocache: &str) -> Self {
            Self::with_answer(&format!("${{GOCACHE:-{gocache}}}"))
        }

        /// A `go` that prints `gocache` and does not look at `$GOCACHE`, for
        /// example a wrapper script.
        fn ignoring_the_environment(gocache: &str) -> Self {
            Self::with_answer(gocache)
        }

        fn with_answer(answer: &str) -> Self {
            let dir = exec_tempdir();
            let log = dir.path().join("log");
            let body = format!(
                "printf '%s GOTOOLCHAIN=%s GOCACHE=%s GOFLAGS=%s GOENV=%s PWD=%s\\n' \
                 \"$*\" \"$GOTOOLCHAIN\" \"$GOCACHE\" \"$GOFLAGS\" \"$GOENV\" \"$(pwd)\" >> '{}'\n\
                 case \"$*\" in\n\
                 \"env GOCACHE\") echo \"{answer}\" ;;\n\
                 \"clean -cache\") ;;\n\
                 *) echo 'go: unknown command' >&2; exit 2 ;;\n\
                 esac\n",
                log.display()
            );
            write_script(dir.path(), "go", &body);
            Self { dir }
        }

        /// The variables of the user are empty, so that the variables of
        /// the person who runs the tests do not change the result.
        fn runner(&self) -> Runner {
            Runner::new()
                .with_path(self.dir.path())
                .with_env("GOCACHE", "")
                .with_env("GOFLAGS", "")
                .with_env("GOENV", "")
        }

        fn log(&self) -> Vec<String> {
            fs::read_to_string(self.dir.path().join("log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    /// A Go build cache with the README and 64K of cache files.
    fn cache(readme: Option<&str>) -> TempDir {
        let dir = TempDir::new().unwrap();
        if let Some(readme) = readme {
            fs::write(dir.path().join("README"), readme).unwrap();
        }
        fs::create_dir(dir.path().join("0a")).unwrap();
        fs::write(dir.path().join("0a/0a1b-d"), vec![7u8; 64 << 10]).unwrap();
        dir
    }

    fn config(limit: u64) -> Config {
        Config {
            go_cache_limit: ByteSize(limit),
            ..Config::default()
        }
    }

    fn plan_for(go: &FakeGo, limit: u64) -> Result<Option<PlanEntry>, GoCacheError> {
        plan(&go.runner(), &config(limit), &MountTable::default())
    }

    #[test]
    fn a_cache_larger_than_the_limit_gets_go_clean_cache() {
        let cache = cache(Some(README));
        let go = FakeGo::new(&cache.path().display().to_string());
        let entry = plan_for(&go, 4 << 10).unwrap().expect("an entry");
        assert_eq!(entry.action, Action::GoCleanCache);
        assert_eq!(entry.class, Class::GoCache);
        assert_eq!(entry.reason, Reason::GoCacheOverLimit);
        assert_eq!(entry.trigger, Trigger::Auto);
        assert_eq!(entry.subject.name, "Go build cache");
        assert_eq!(
            entry.subject.path.as_deref(),
            Some(fs::canonicalize(cache.path()).unwrap().as_path())
        );
        assert!(entry.subject.bytes > 64 << 10);
        let evidence = entry.evidence.as_deref().unwrap();
        assert!(
            evidence.ends_with("is more than the limit 4K"),
            "{evidence}"
        );
        assert_eq!(
            go.log(),
            ["env GOCACHE GOTOOLCHAIN=local GOCACHE= GOFLAGS= GOENV= PWD=/"]
        );
    }

    #[test]
    fn a_cache_at_or_below_the_limit_is_kept() {
        let cache = cache(Some(README));
        let go = FakeGo::new(&cache.path().display().to_string());
        assert!(plan_for(&go, 1 << 30).unwrap().is_none());
    }

    #[test]
    fn a_directory_without_the_readme_of_go_is_not_cleaned() {
        for readme in [None, Some("This directory holds my own files.\n")] {
            let cache = cache(readme);
            let go = FakeGo::new(&cache.path().display().to_string());
            let error = plan_for(&go, 4 << 10).unwrap_err();
            assert!(matches!(error, GoCacheError::NoSignature(_)), "{error}");
        }
    }

    #[test]
    fn an_off_or_missing_cache_gives_no_entry() {
        assert!(plan_for(&FakeGo::new("off"), 0).unwrap().is_none());
        let missing = TempDir::new().unwrap().path().join("go-build");
        let go = FakeGo::new(&missing.display().to_string());
        assert!(plan_for(&go, 0).unwrap().is_none());
    }

    #[test]
    fn go_that_is_not_installed_is_an_error() {
        let empty = exec_tempdir();
        let runner = Runner::new().with_path(empty.path());
        let error = plan(&runner, &config(0), &MountTable::default()).unwrap_err();
        assert!(
            matches!(error, GoCacheError::Run(RunError::NotFound(_))),
            "{error}"
        );
    }

    /// The plan entry for the cache in `dir`.
    fn planned(dir: &Path) -> PlanEntry {
        let subject = Subject {
            id: ItemId::for_object("test", "go"),
            name: "Go build cache".into(),
            path: Some(fs::canonicalize(dir).unwrap()),
            bytes: 4321,
            newest_change: None,
        };
        PlanEntry::manual(
            subject,
            Action::GoCleanCache,
            Class::GoCache,
            Reason::GoCacheOverLimit,
        )
    }

    #[test]
    fn execute_cleans_only_the_planned_cache_and_a_dry_run_only_checks() {
        let cache = cache(Some(README));
        let entry = planned(cache.path());
        let path = entry.subject.path.clone().unwrap();
        // The cache of the user is now another directory.
        let go = FakeGo::new("/home/user/other-cache");
        let pinned = format!(
            "GOTOOLCHAIN=local GOCACHE={} GOFLAGS= GOENV=off PWD=/",
            path.display()
        );
        assert_eq!(execute(&go.runner(), &entry, true).unwrap(), 4321);
        assert_eq!(go.log(), [format!("env GOCACHE {pinned}")]);
        assert_eq!(execute(&go.runner(), &entry, false).unwrap(), 4321);
        assert_eq!(
            go.log()[1..],
            [
                format!("env GOCACHE {pinned}"),
                format!("clean -cache {pinned}")
            ]
        );

        let mut other = entry.clone();
        other.action = Action::PodmanVolumeRm {
            name: "myapp-target".into(),
            created: "2026-11-01T10:00:00Z".into(),
        };
        let error = execute(&go.runner(), &other, false).unwrap_err();
        assert!(matches!(error, GoCacheError::NotGoAction(_)), "{error}");
        assert_eq!(go.log().len(), 3);
    }

    #[test]
    fn execute_checks_the_cache_again_and_refuses_a_change() {
        let cache = cache(Some(README));
        let entry = planned(cache.path());
        let mut no_path = entry.clone();
        no_path.subject.path = None;
        // `go` does not use the planned directory.
        let wrapper = FakeGo::ignoring_the_environment("/home/user/other-cache");
        let go = FakeGo::new("/home/user/other-cache");
        let without_readme = self::cache(None);
        let link_dir = TempDir::new().unwrap();
        let link = link_dir.path().join("go-build");
        std::os::unix::fs::symlink(cache.path(), &link).unwrap();
        let mut through_link = entry.clone();
        through_link.subject.path = Some(link);
        let cases = [
            (&wrapper, &entry),
            (&go, &no_path),
            (&go, &planned(without_readme.path())),
            (&go, &through_link),
        ];
        for (go, entry) in cases {
            for dry_run in [true, false] {
                let error = execute(&go.runner(), entry, dry_run).unwrap_err();
                assert!(
                    matches!(
                        error,
                        GoCacheError::Changed { .. } | GoCacheError::NoSignature(_)
                    ),
                    "{error}"
                );
            }
            let log = go.log();
            assert!(log.iter().all(|line| !line.starts_with("clean")), "{log:?}");
        }
    }

    #[test]
    fn human_size_uses_the_largest_unit() {
        assert_eq!(human_size(17_400_000_000), "16.2G");
        assert_eq!(human_size(3 << 20), "3.0M");
        assert_eq!(human_size(512), "512");
    }
}
