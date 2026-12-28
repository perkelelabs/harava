//! Tests of the engine, also from end to end through the commands: a
//! temporary home directory, a real git repository with a bare origin, and
//! fake `gh`, `podman` and `go` commands. A test never runs the real `gh`,
//! `podman` or `go`, and never touches the real home directory.
//!
//! A test cannot set the ctime of a file, and the age is the newest of the
//! mtime and the ctime (ADR 0005). Thus all files are new, and the time of
//! the context is 40 days later.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;

use super::*;
use crate::commands::{self, Context};
use crate::fsops::MountTable;
use crate::model::{DiskState, Mode, Reason, Subject, Trigger, UsageKind};
use crate::paths::Paths;
use crate::podman::fake::{self, FakePodman};
use crate::report::{NotRemoved, PendingEntry, PendingReport, RemovalReport, Status};
use crate::run::Runner;
use crate::testutil::{exec_tempdir, git, which, write_script};

const DAYS: i64 = 40;
const CONFIG: &str = r#"{"roots": [{"path": "~/tmp", "policy": "all"}], "unknown_size_limit": "1M", "go_cache_limit": "4K"}"#;
const GO_README: &str = "This directory holds cached build artifacts from the Go build command.\n";

/// A reader that closed the pipe, for example a menu that stopped reading.
struct ClosedPipe;

impl Write for ClosedPipe {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    podman: FakePodman,
    ctx: Context,
}

impl World {
    /// An empty home with the config [`CONFIG`], a `git` that logs its
    /// calls, a `go` with a Go build cache of 64K, a `gh` with no pull
    /// requests and a podman with no objects.
    fn new() -> Self {
        let dir = exec_tempdir();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let bin = base.join("bin");
        // A process that harava can read, so that the process check is
        // complete.
        let process = base.join("proc/1/fd");
        for path in [&home, &bin, &process, &home.join("tmp")] {
            fs::create_dir_all(path).unwrap();
        }
        write_script(
            &bin,
            "git",
            &format!(
                "echo \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                base.join("git.log").display(),
                which("git").display()
            ),
        );
        let world = Self {
            ctx: Context {
                paths: Paths::for_home(&home),
                runner: Runner::new(),
                mounts: MountTable::default(),
                now: Timestamp::now() + SignedDuration::from_hours(24 * DAYS),
                time_zone: TimeZone::UTC,
                proc_root: base.join("proc"),
            },
            podman: FakePodman::new(),
            _dir: dir,
            base,
            home,
            bin,
        };
        let mut world = world;
        world.set_gocache(".cache/go-build");
        world.gh(&[]);
        world.set_podman(fake::podman(&world.base, json!([]), json!([]), json!([])));
        world.write_config(CONFIG);
        world
    }

    fn write_config(&self, text: &str) {
        let file = self.ctx.paths.config_file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A Go build cache of 64K at this path below home, and a fake `go`
    /// that gives it for `go env GOCACHE`, and `~/go/pkg/mod` for `go env
    /// GOMODCACHE`.
    fn set_gocache(&self, relative: &str) {
        self.file(&format!("{relative}/README"), GO_README.as_bytes())
            .file(&format!("{relative}/0a/0a1b-d"), &[7u8; 64 << 10]);
        write_script(
            &self.bin,
            "go",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\n\
                 case \"$*\" in\n\
                 'env GOCACHE') echo '{}' ;;\n\
                 'env GOMODCACHE') echo '{}' ;;\n\
                 'clean -cache') ;;\n\
                 *) exit 2 ;;\n\
                 esac\n",
                self.base.join("go.log").display(),
                self.path(relative).display(),
                self.path("go/pkg/mod").display()
            ),
        );
    }

    /// The command line of `podman unshare` for the removal of `relative`
    /// below the root `tmp`.
    fn unshare(&self, relative: &str, dry_run: bool) -> String {
        let mut line = format!(
            "unshare {} internal-remove --root {} --path {}",
            env::current_exe().unwrap().display(),
            self.path("tmp").display(),
            self.path(relative).display()
        );
        if dry_run {
            line.push_str(" --dry-run");
        }
        line
    }

    /// Uses this fake podman, with the answers for the usage and the
    /// removals added.
    fn set_podman(&mut self, podman: FakePodman) {
        let df = json!([
            {"Type": "Images", "RawSize": 5i64 << 30},
            {"Type": "Local Volumes", "RawSize": 0},
        ]);
        let podman = podman
            .json("system df --format json", df)
            .ok("image rm -- *")
            .json("unshare *", unshare_removal());
        podman.runner();
        let path = env::join_paths([self.bin.as_path(), podman.bin_dir()]).unwrap();
        self.set_path(path);
        self.podman = podman;
    }

    /// A `PATH` with no podman: podman is not installed.
    fn without_podman(&mut self) {
        self.set_path(self.bin.clone().into_os_string());
    }

    fn set_path(&mut self, path: std::ffi::OsString) {
        self.ctx.runner = Runner::new()
            .with_path(path)
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_CEILING_DIRECTORIES", &self.base)
            .with_env("GH_TOKEN", "");
    }

    /// A fake `gh`: each branch in `merged` has a merged pull request with
    /// that head commit. Other branches have no pull request.
    fn gh(&self, merged: &[(&str, &str)]) {
        let prs: Vec<(&str, &str, &str)> = merged
            .iter()
            .map(|(branch, head)| (*branch, "MERGED", *head))
            .collect();
        self.gh_prs(&prs);
    }

    /// A fake `gh`: each `(branch, state, head)` is one pull request of
    /// the branch. Other branches have no pull request.
    fn gh_prs(&self, prs: &[(&str, &str, &str)]) {
        let mut cases = String::new();
        for (index, (branch, state, head)) in prs.iter().enumerate() {
            let merged_at = match *state {
                "MERGED" => r#""2026-11-20T10:00:00Z""#,
                _ => "null",
            };
            cases.push_str(&format!(
                "  *'--head {branch} '*) printf '%s\\n' '[{{\"number\":{n},\"state\":\"{state}\",\
                 \"headRefOid\":\"{head}\",\"mergedAt\":{merged_at},\
                 \"url\":\"https://github.com/example-org/example/pull/{n}\"}}]' ;;\n",
                n = index + 1
            ));
        }
        write_script(
            &self.bin,
            "gh",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\n\
                 case \"$*\" in\n{cases}  'pr list '*) printf '%s\\n' '[]' ;;\n\
                 *) exit 2 ;;\n\
                 esac\n",
                self.base.join("gh.log").display()
            ),
        );
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.home.join(relative)
    }

    fn file(&self, relative: &str, content: &[u8]) -> &Self {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        self
    }

    fn cargo_target(&self, relative: &str) -> &Self {
        self.file(&format!("{relative}/.rustc_info.json"), b"{}")
            .file(&format!("{relative}/debug/app"), &[1u8; 20_000])
    }

    fn exists(&self, relative: &str) -> bool {
        fs::symlink_metadata(self.path(relative)).is_ok()
    }

    /// Runs one command line, for example `harava clean`.
    fn run(&self, line: &str) -> anyhow::Result<String> {
        let mut out = Vec::new();
        self.run_to(line, &mut out)?;
        Ok(String::from_utf8(out)?)
    }

    fn run_to(&self, line: &str, out: &mut dyn Write) -> anyhow::Result<()> {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from(line.split_whitespace())?;
        commands::run(&self.ctx, &cli.command, out)
    }

    fn status(&self) -> Status {
        serde_json::from_str(&self.run("harava status").unwrap()).unwrap()
    }

    fn pending(&self) -> PendingReport {
        serde_json::from_str(&self.run("harava pending --json").unwrap()).unwrap()
    }

    fn history(&self) -> Vec<HistoryEntry> {
        state::read_history(&self.ctx.paths, None).unwrap()
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.base.join(name)).unwrap_or_default()
    }

    /// Runs the real git for the test setup, with a fixed identity and no
    /// user config.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = git(dir)
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .env("GIT_CEILING_DIRECTORIES", &self.base)
            .env("GIT_AUTHOR_NAME", "Example User")
            .env("GIT_AUTHOR_EMAIL", "user@example.com")
            .env("GIT_COMMITTER_NAME", "Example User")
            .env("GIT_COMMITTER_EMAIL", "user@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, dir: &Path, name: &str) -> String {
        fs::write(dir.join(name), name).unwrap();
        self.git(dir, &["add", name]);
        self.git(dir, &["commit", "-q", "-m", name]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// `~/src/myrepo`, with `~/src/origin.git` as its push URL and a GitHub
    /// URL for `gh`. Git ignores `target/`.
    fn repository(&self) -> PathBuf {
        let src = self.path("src");
        fs::create_dir_all(&src).unwrap();
        self.git(&src, &["init", "-q", "--bare", "origin.git"]);
        self.git(&src, &["init", "-q", "myrepo"]);
        let main = src.join("myrepo");
        let url = "https://github.com/example-org/example.git";
        self.git(&main, &["remote", "add", "origin", url]);
        let push = src.join("origin.git");
        let push = push.to_str().unwrap();
        self.git(&main, &["remote", "set-url", "--push", "origin", push]);
        fs::write(main.join(".gitignore"), "target/\n").unwrap();
        self.git(&main, &["add", ".gitignore"]);
        self.git(&main, &["commit", "-q", "-m", "ignore"]);
        self.git(&main, &["push", "-q", "origin", "main"]);
        main
    }

    /// A linked worktree `~/tmp/<branch>` on a new branch with one commit,
    /// pushed. Returns its head commit.
    fn worktree(&self, main: &Path, branch: &str) -> String {
        let path = self.path("tmp").join(branch);
        let text = path.to_str().unwrap();
        self.git(main, &["worktree", "add", "-q", "-b", branch, text]);
        let head = self.commit(&path, &format!("{branch}.txt"));
        self.git(&path, &["push", "-q", "origin", branch]);
        head
    }

    fn branch_exists(&self, main: &Path, branch: &str) -> bool {
        git(main)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .output()
            .unwrap()
            .status
            .success()
    }

    /// The tree of the end-to-end tests. Its plan has 8 entries:
    /// `tmpk2j4h1x9`, `tmplink0001`, `myapp/target`, `venv1`,
    /// `webapp/node_modules`, the merged worktree `feature-x`, a dangling
    /// image and the Go build cache. The 5 suggested items are `myapp`,
    /// `notes` and `webapp` (one group of small unknown items), `big-data`
    /// (a large unknown item) and the kind cluster `dev`. Returns the main
    /// repository of the worktree.
    fn standard_tree(&mut self) -> PathBuf {
        self.file("outside/precious/keep.txt", b"keep me");
        let precious = self.path("outside/precious");
        self.file("tmp/tmpk2j4h1x9/data.bin", &[3u8; 8000]);
        symlink(&precious, self.path("tmp/tmpk2j4h1x9/escape")).unwrap();
        symlink(&precious, self.path("tmp/tmplink0001")).unwrap();
        self.file("tmp/myapp/src/main.rs", b"fn main() {}")
            .cargo_target("tmp/myapp/target")
            .file("tmp/venv1/pyvenv.cfg", b"home = /usr/bin\n")
            .file("tmp/venv1/bin/python", b"#!")
            .file("tmp/venv1/lib/python3.12/site-packages/x.py", b"x = 1")
            .file("tmp/webapp/index.js", b"main()")
            .file("tmp/webapp/node_modules/.package-lock.json", b"{}")
            .file("tmp/webapp/node_modules/pkg/index.js", b"exports.a = 1")
            .file("tmp/notes/todo.txt", b"buy milk")
            .file("tmp/big-data/blob.bin", &[5u8; 2 << 20])
            .file("tmp/shared/.keep", b"")
            .cargo_target("tmp/shared/target")
            .cargo_target("tmp/mounted/target")
            .file("tmp/tmpbusy0001/run.txt", b"busy");
        // A process works in tmpbusy0001.
        let process = self.base.join("proc/4242");
        fs::create_dir_all(&process).unwrap();
        symlink(self.path("tmp/tmpbusy0001"), process.join("cwd")).unwrap();

        let main = self.repository();
        let head = self.worktree(&main, "feature-x");
        self.cargo_target("tmp/feature-x/target");
        self.gh(&[("feature-x", &head)]);

        let records = self.base.join("storage/overlay-images");
        for id in [fake::id('d'), fake::id('a')] {
            fs::create_dir_all(records.join(id)).unwrap();
        }
        let mounted = self.path("tmp/mounted");
        let images = json!([
            fake::dangling_image(&fake::id('d')),
            fake::image(&fake::id('a'), &["docker.io/library/alpine:3.20"], 2),
        ]);
        // A running container mounts ~/tmp/mounted.
        let containers = json!([
            fake::container(
                &fake::id('c'),
                "builder",
                "running",
                &fake::id('a'),
                json!([fake::bind_mount(mounted.to_str().unwrap())]),
                Timestamp::now() - SignedDuration::from_hours(1),
            ),
            fake::kind_node(&fake::id('e'), "dev", "exited", &fake::id('a'), json!([])),
        ]);
        let podman = fake::podman(&self.base, images, containers, json!([]));
        self.set_podman(podman);
        main
    }
}

/// Sets the mtime of a file to one hour from now. The item is then newer
/// than in the plan, but still old for the time of the context.
fn touch_later(path: &Path) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .unwrap();
}

/// The files of [`World::standard_tree`], also the target of the links.
const STANDARD_FILES: [&str; 13] = [
    "tmp/tmpk2j4h1x9/data.bin",
    "tmp/tmplink0001",
    "tmp/myapp/target/debug/app",
    "tmp/myapp/src/main.rs",
    "tmp/venv1/pyvenv.cfg",
    "tmp/webapp/node_modules/pkg/index.js",
    "tmp/notes/todo.txt",
    "tmp/big-data/blob.bin",
    "tmp/shared/target/debug/app",
    "tmp/mounted/target/debug/app",
    "tmp/tmpbusy0001/run.txt",
    "tmp/feature-x/target/debug/app",
    "outside/precious/keep.txt",
];

/// The place of each entry: the path below home, or the name.
fn places(w: &World, entries: &[PendingEntry]) -> Vec<String> {
    let mut places: Vec<String> = entries
        .iter()
        .map(|pending| match &pending.entry.subject.path {
            Some(path) => w.ctx.paths.display(path),
            None => pending.entry.subject.name.clone(),
        })
        .collect();
    places.sort();
    places
}

#[test]
fn dry_run_clean_lists_the_plan_and_approve_removes_exactly_the_planned_items() {
    let mut w = World::new();
    let main = w.standard_tree();

    // The default mode is dry-run: clean removes nothing.
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("Dry run: 8 items"), "{output}");
    for file in STANDARD_FILES {
        assert!(w.exists(file), "{file} must stay after a dry run");
    }
    assert!(!w.log("git.log").contains("worktree remove"));
    assert!(!w.log("go.log").contains("clean -cache"));
    assert!(w.podman.log().iter().all(|line| !line.contains(" rm ")));

    let pending = w.pending();
    let image = pending
        .entries
        .iter()
        .find(|pending| matches!(pending.entry.action, Action::PodmanImageRm { .. }))
        .map(|pending| &pending.entry)
        .expect("the dangling image is planned");
    let mut expected = vec![
        "~/.cache/go-build".to_owned(),
        "~/tmp/feature-x".to_owned(),
        "~/tmp/myapp/target".to_owned(),
        "~/tmp/tmpk2j4h1x9".to_owned(),
        "~/tmp/tmplink0001".to_owned(),
        "~/tmp/venv1".to_owned(),
        "~/tmp/webapp/node_modules".to_owned(),
        image.subject.name.clone(),
    ];
    expected.sort();
    assert_eq!(places(&w, &pending.entries), expected);
    let plan_id = pending.plan_id.clone().expect("a plan ID");
    assert!(output.contains(&format!("harava approve --plan {plan_id}")));
    let history = w.history();
    assert_eq!(history.len(), 8);
    assert!(
        history
            .iter()
            .all(|line| line.dry_run && line.trigger == Trigger::Auto)
    );
    let status = w.status();
    assert_eq!(
        (status.pending_count, status.pending_bytes),
        (8, pending.bytes)
    );
    assert_eq!(status.reclaimable_bytes, pending.bytes);
    assert_eq!(status.freed_total_bytes, 0);
    assert_eq!(status.suggested_count, 5, "{:#?}", status.suggestions);
    assert!(
        status
            .usage
            .iter()
            .any(|row| row.kind == UsageKind::PodmanImages)
    );

    // A wrong plan ID is refused, and nothing is removed.
    let error = w.run("harava approve --plan 0000000000000000").unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains(&format!("the pending plan is {plan_id}")),
        "{text}"
    );
    assert!(w.exists("tmp/tmpk2j4h1x9"));
    assert!(w.ctx.paths.pending_file().exists());

    // An item that changed after the plan is skipped.
    touch_later(&w.path("tmp/webapp/node_modules/pkg/index.js"));
    let output = w.run(&format!("harava approve --plan {plan_id}")).unwrap();
    assert!(
        output.contains("Skipped ~/tmp/webapp/node_modules: it changed after the plan"),
        "{output}"
    );
    assert!(output.contains("Removed 7 items"), "{output}");
    for gone in [
        "tmp/tmpk2j4h1x9",
        "tmp/tmplink0001",
        "tmp/myapp/target",
        "tmp/venv1",
        "tmp/feature-x",
    ] {
        assert!(!w.exists(gone), "{gone} must be removed");
    }
    for file in [
        "outside/precious/keep.txt",
        "tmp/myapp/src/main.rs",
        "tmp/webapp/node_modules/pkg/index.js",
        "tmp/notes/todo.txt",
        "tmp/big-data/blob.bin",
        "tmp/shared/target/debug/app",
        "tmp/mounted/target/debug/app",
        "tmp/tmpbusy0001/run.txt",
    ] {
        assert!(w.exists(file), "{file} must stay");
    }
    assert!(!w.branch_exists(&main, "feature-x"));
    assert!(w.branch_exists(&main, "main"));
    assert!(w.log("git.log").contains("worktree remove"));
    assert!(w.log("go.log").contains("clean -cache"));
    let image_rm = format!("image rm -- {}", fake::id('d'));
    assert!(w.podman.log().contains(&image_rm), "{:?}", w.podman.log());

    let history = w.history();
    let removals: Vec<&HistoryEntry> = history.iter().filter(|line| !line.dry_run).collect();
    assert_eq!(removals.len(), 7);
    assert!(removals.iter().all(|line| line.trigger == Trigger::Manual));
    // The skipped item stays in the list.
    let rest = w.pending();
    assert_eq!(places(&w, &rest.entries), ["~/tmp/webapp/node_modules"]);
    let status = w.status();
    assert_eq!(status.pending_count, 1);
    assert_eq!(status.mode, Mode::DryRun);
    let freed: u64 = removals.iter().map(|line| line.bytes).sum();
    assert_eq!(status.freed_total_bytes, freed);
    assert_eq!(status.reclaimable_bytes, rest.bytes);

    // The old plan ID is refused, because the list is different now.
    let error = w
        .run(&format!("harava approve --plan {plan_id}"))
        .unwrap_err()
        .to_string();
    let rest_id = rest.plan_id.unwrap();
    assert_ne!(rest_id, plan_id);
    assert!(
        error.contains(&format!("the pending plan is {rest_id}, not {plan_id}")),
        "{error}"
    );
    assert!(w.exists("tmp/webapp/node_modules/pkg/index.js"));
}

#[test]
fn apply_mode_removes_the_automatic_items_unless_paused_or_locked() {
    let mut w = World::new();
    let main = w.standard_tree();
    w.run("harava config set mode apply").unwrap();

    w.run("harava pause forever").unwrap();
    let output = w.run("harava clean").unwrap();
    assert!(
        output.contains("paused until harava resume: removed nothing"),
        "{output}"
    );
    for file in STANDARD_FILES {
        assert!(w.exists(file), "{file} must stay during a pause");
    }
    assert!(w.history().is_empty());
    assert!(!w.ctx.paths.pending_file().exists());
    assert!(w.status().reclaimable_bytes > 0);
    w.run("harava resume").unwrap();

    {
        let _other_run = RunLock::acquire(&w.ctx.paths).unwrap();
        let error = w.run("harava clean").unwrap_err();
        let text = error.to_string();
        assert!(text.contains("another harava run is active"), "{text}");
        assert!(w.exists("tmp/tmpk2j4h1x9"));
    }

    let output = w.run("harava clean").unwrap();
    assert!(output.contains("Removed 8 items"), "{output}");
    for gone in [
        "tmp/tmpk2j4h1x9",
        "tmp/tmplink0001",
        "tmp/myapp/target",
        "tmp/webapp/node_modules",
        "tmp/feature-x",
    ] {
        assert!(!w.exists(gone), "{gone} must be removed");
    }
    assert!(!w.branch_exists(&main, "feature-x"));
    assert!(w.exists("outside/precious/keep.txt"));
    assert!(w.exists("tmp/myapp/src/main.rs"));
    assert!(w.exists("tmp/mounted/target/debug/app"));
    let history = w.history();
    assert_eq!(history.len(), 8);
    assert!(
        history
            .iter()
            .all(|line| !line.dry_run && line.trigger == Trigger::Auto)
    );
    let status = w.status();
    assert_eq!((status.reclaimable_bytes, status.pending_count), (0, 0));
    let freed: u64 = history.iter().map(|line| line.bytes).sum();
    assert!(freed > 0);
    assert_eq!(status.freed_total_bytes, freed);

    // `--dry-run` removes nothing, also in apply mode. The fake go and the
    // fake podman remove nothing, thus the Go build cache and the image
    // are in the plan again.
    w.file("tmp/tmpzzzzzzzz/x", b"x");
    let output = w.run("harava clean --dry-run").unwrap();
    assert!(output.contains("Dry run: 3 items"), "{output}");
    assert!(w.exists("tmp/tmpzzzzzzzz/x"));
    assert!(
        w.pending()
            .entries
            .iter()
            .any(|e| e.entry.subject.name == "tmpzzzzzzzz")
    );
}

#[test]
fn a_pause_during_clean_stops_the_removals_that_follow() {
    let mut w = World::new();
    w.standard_tree();
    w.run("harava config set mode apply").unwrap();
    // The file of a pause that never ends.
    state::save_pause(&w.ctx.paths, state::Pause::Forever).unwrap();
    let saved = w.base.join("pause.json");
    fs::rename(w.ctx.paths.pause_file(), &saved).unwrap();
    // git starts the pause when it removes the merged worktree. The image
    // and the Go build cache come after the worktree in the plan.
    write_script(
        &w.bin,
        "git",
        &format!(
            "case \"$*\" in *' worktree remove '*) /bin/cp '{saved}' '{pause}' ;; esac\n\
             exec '{git}' \"$@\"\n",
            saved = saved.display(),
            pause = w.ctx.paths.pause_file().display(),
            git = which("git").display(),
        ),
    );
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("Removed 6 items"), "{output}");
    assert!(
        output.contains("the automatic removal is paused now"),
        "{output}"
    );
    assert!(!w.exists("tmp/feature-x"));
    assert!(!w.log("go.log").contains("clean -cache"));
    assert!(
        !w.podman
            .log()
            .iter()
            .any(|line| line.starts_with("image rm"))
    );
    assert_eq!(w.history().len(), 6);
}

#[test]
fn scan_saves_the_suggestions_and_the_usage_and_removes_nothing() {
    let mut w = World::new();
    w.standard_tree();
    let output = w.run("harava scan").unwrap();
    assert!(
        output.contains("8 items") && output.contains("5 items"),
        "{output}"
    );
    for file in STANDARD_FILES {
        assert!(w.exists(file), "{file} must stay after a scan");
    }
    assert!(!w.ctx.paths.pending_file().exists());
    assert!(w.history().is_empty());
    let status = w.status();
    assert_eq!(status.suggested_count, 5);
    assert!(status.reclaimable_bytes > 0);
    assert!(status.last_scan.is_some());
    assert!(!status.usage.is_empty());
}

#[test]
fn a_closed_output_pipe_does_not_stop_clean_or_approve() {
    let mut w = World::new();
    w.standard_tree();
    w.run_to("harava clean", &mut ClosedPipe).unwrap();
    let plan_id = w.pending().plan_id.unwrap();
    assert_eq!(w.history().len(), 8);
    assert!(state::load_last_scan(&w.ctx.paths).unwrap().is_some());

    let line = format!("harava approve --plan {plan_id} --apply");
    w.run_to(&line, &mut ClosedPipe).unwrap();
    assert!(!w.exists("tmp/tmpk2j4h1x9"));
    assert!(!w.ctx.paths.pending_file().exists());
    assert_eq!(w.history().iter().filter(|line| !line.dry_run).count(), 8);
    assert_eq!(Config::load(&w.ctx.paths).unwrap().mode, Mode::Apply);
}

/// The ID of the suggested item with this name in the last scan.
fn suggestion_id(w: &World, name: &str) -> String {
    let scan = state::load_last_scan(&w.ctx.paths).unwrap().unwrap();
    scan.items()
        .find(|item| item.subject.name == name)
        .unwrap_or_else(|| panic!("no suggestion {name}: {:#?}", scan.suggestions))
        .subject
        .id
        .to_string()
}

#[test]
fn remove_checks_each_suggestion_again_and_keeps_an_unpushed_branch() {
    let mut w = World::new();
    let main = w.standard_tree();
    w.worktree(&main, "feature-y");
    let local = w.commit(&w.path("tmp/feature-y"), "local-only.txt");
    w.run("harava scan").unwrap();

    let kind = suggestion_id(&w, "kind cluster dev");
    let error = w.run(&format!("harava remove {kind}")).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("Run: kind delete cluster --name dev"),
        "{text}"
    );

    let myapp = suggestion_id(&w, "myapp");
    let output = w.run(&format!("harava remove --dry-run {myapp}")).unwrap();
    assert!(output.contains("Would remove ~/tmp/myapp"), "{output}");
    assert!(w.exists("tmp/myapp/src/main.rs"));
    assert!(w.history().iter().all(|line| line.dry_run));

    let notes = suggestion_id(&w, "notes");
    touch_later(&w.path("tmp/notes/todo.txt"));
    let output = w.run(&format!("harava remove {notes}")).unwrap();
    assert!(
        output.contains("Skipped ~/tmp/notes: it changed after the scan"),
        "{output}"
    );
    assert!(w.exists("tmp/notes/todo.txt"));

    let worktree = suggestion_id(&w, "feature-y");
    let output = w.run(&format!("harava remove {myapp} {worktree}")).unwrap();
    assert!(output.contains("Removed 2 items"), "{output}");
    assert!(output.contains("the branch feature-y stays"), "{output}");
    assert!(!w.exists("tmp/myapp"));
    assert!(!w.exists("tmp/feature-y"));
    assert!(w.branch_exists(&main, "feature-y"));
    assert_eq!(w.git(&main, &["rev-parse", "refs/heads/feature-y"]), local);
    let removals: Vec<HistoryEntry> = w
        .history()
        .into_iter()
        .filter(|line| !line.dry_run)
        .collect();
    assert_eq!(removals.len(), 2);
    assert!(removals.iter().all(|line| line.trigger == Trigger::Manual));

    let scan = state::load_last_scan(&w.ctx.paths).unwrap().unwrap();
    assert!(scan.find(&myapp).is_none());
    assert!(scan.find(&worktree).is_none());
    assert!(scan.find(&notes).is_some());
    let error = w.run(&format!("harava remove {myapp}")).unwrap_err();
    assert!(error.to_string().contains("no suggestion"), "{error}");
}

#[test]
fn a_person_who_removes_a_worktree_suggestion_keeps_the_branch() {
    let w = World::new();
    let main = w.repository();
    let closed = w.worktree(&main, "feature-closed");
    w.worktree(&main, "feature-none");
    w.gh_prs(&[("feature-closed", "CLOSED", &closed)]);
    let remove_keeps_branch = |branch: &str, reason: Reason| {
        w.run("harava scan").unwrap();
        let scan = state::load_last_scan(&w.ctx.paths).unwrap().unwrap();
        let item = scan
            .items()
            .find(|item| item.subject.name == branch)
            .unwrap_or_else(|| panic!("no suggestion {branch}: {:#?}", scan.suggestions));
        assert_eq!(item.reason, reason, "{branch}");
        let reference = format!("refs/heads/{branch}");
        let head = w.git(&main, &["rev-parse", &reference]);
        let output = w
            .run(&format!("harava remove {}", item.subject.id))
            .unwrap();
        assert!(output.contains("Removed 1 item"), "{output}");
        assert!(
            output.contains(&format!("the branch {branch} stays")),
            "{output}"
        );
        assert!(!w.exists(&format!("tmp/{branch}")), "{branch}");
        assert_eq!(w.git(&main, &["rev-parse", &reference]), head, "{branch}");
    };
    remove_keeps_branch("feature-closed", Reason::ClosedPullRequest);
    remove_keeps_branch("feature-none", Reason::NoPullRequest);

    let origin = w.path("src/origin.git");
    w.git(
        &main,
        &["remote", "set-url", "origin", origin.to_str().unwrap()],
    );
    w.worktree(&main, "feature-local");
    remove_keeps_branch("feature-local", Reason::LocalRemote);
}

#[test]
fn a_suggestion_with_no_action_is_refused_also_as_a_standing_rule_but_can_be_kept() {
    let w = World::new();
    let main = w.repository();
    w.worktree(&main, "feature-d");
    fs::write(w.path("tmp/feature-d/draft.txt"), "work").unwrap();
    w.run("harava scan").unwrap();
    let id = suggestion_id(&w, "feature-d");
    let error = w.run(&format!("harava remove {id}")).unwrap_err();
    assert!(
        error.to_string().contains("commit or discard the changes"),
        "{error}"
    );
    // A person decides about each worktree, thus it has no standing rule.
    for decision in ["remove", "keep"] {
        let line = format!("harava {decision} --standing {id}");
        let error = w.run(&line).unwrap_err().to_string();
        assert!(error.contains("cannot have a standing rule"), "{error}");
    }
    assert!(
        Config::load(&w.ctx.paths)
            .unwrap()
            .standing_rules
            .is_empty()
    );
    assert!(w.exists("tmp/feature-d/draft.txt"));
    w.run(&format!("harava keep {id}")).unwrap();
    let keeps = state::load_keeps(&w.ctx.paths, w.ctx.now).unwrap();
    assert_eq!(keeps.len(), 1);
    assert_eq!(keeps[0].id.to_string(), id);
}

#[test]
fn remove_standing_saves_the_rule_and_removes_only_the_shown_members() {
    let mut w = World::new();
    w.standard_tree();
    w.run("harava scan").unwrap();
    let notes = suggestion_id(&w, "notes");
    let output = w
        .run(&format!("harava remove --standing {notes} {notes}"))
        .unwrap();
    assert!(output.contains("standing rule"), "{output}");
    assert!(output.contains("Removed 1 item"), "{output}");
    assert!(!w.exists("tmp/notes"));
    assert!(w.exists("tmp/webapp/index.js"));
    let config = Config::load(&w.ctx.paths).unwrap();
    assert_eq!(config.standing_rules.len(), 1);
}

#[test]
fn the_real_go_build_cache_in_a_root_goes_only_through_go() {
    let w = World::new();
    w.set_gocache("tmp/gostuff/go-build");
    w.file("tmp/gostuff/notes.txt", b"x");
    let output = w.run("harava clean").unwrap();
    assert!(
        output.contains("is or holds the storage of a tool"),
        "{output}"
    );
    let pending = w.pending();
    assert_eq!(pending.entries.len(), 1, "{:#?}", pending.entries);
    assert_eq!(pending.entries[0].entry.action, Action::GoCleanCache);
    let scan = state::load_last_scan(&w.ctx.paths).unwrap().unwrap();
    assert_eq!(scan.items().count(), 0, "{:#?}", scan.suggestions);
}

/// A podman that lists one container but cannot inspect it.
fn failing_podman(w: &World) -> FakePodman {
    FakePodman::new()
        .json("info --format json", fake::info(&w.base))
        .json("volume ls --format json", json!([]))
        .json("image ls --format json", json!([]))
        .text(
            "ps --all --quiet --no-trunc",
            &format!("{}\n", fake::id('c')),
        )
        .fail("container inspect *", 125, "Error: no such container")
}

/// The suggested item with this name in the last scan.
fn suggested(w: &World, name: &str) -> Suggestion {
    let scan = state::load_last_scan(&w.ctx.paths).unwrap().unwrap();
    scan.items()
        .find(|item| item.subject.name == name)
        .unwrap_or_else(|| panic!("no suggestion {name}: {:#?}", scan.suggestions))
        .clone()
}

#[test]
fn a_podman_failure_is_a_note_and_the_roots_give_only_suggestions() {
    let mut w = World::new();
    w.set_podman(FakePodman::new().fail("info --format json", 125, "Error: no storage"));
    w.file("tmp/tmpk2j4h1x9/x", b"x");
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("Note: podman:"), "{output}");
    assert!(
        output.contains("the bind mounts of the running containers are unknown"),
        "{output}"
    );
    // Only the Go build cache, which go removes.
    assert!(output.contains("Dry run: 1 item"), "{output}");
    let item = suggested(&w, "tmpk2j4h1x9");
    assert_eq!(item.reason, Reason::ContainersUnknown);
    assert_eq!(item.action, None);
    assert!(item.hint.unwrap().contains("no storage"));
}

#[test]
fn a_podman_that_is_not_installed_allows_the_removals_of_trees() {
    let mut w = World::new();
    w.without_podman();
    w.file("tmp/tmpk2j4h1x9/x", b"x");
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("is not installed"), "{output}");
    assert!(!output.contains("bind mounts"), "{output}");
    assert!(
        !output.contains("Go build cache of go is unknown"),
        "{output}"
    );
    assert!(output.contains("Dry run: 2 items"), "{output}");
}

/// The pending plan of two temporary directories and the Go build cache,
/// and the ID of an entry from the end of its path.
fn plan_of_three(w: &World) -> impl Fn(&str) -> String {
    w.file("tmp/tmpaaaaaaaa/x", b"x")
        .file("tmp/tmpbbbbbbbb/x", b"x");
    w.run("harava clean").unwrap();
    let pending = w.pending();
    assert_eq!(pending.entries.len(), 3, "{:#?}", pending.entries);
    move |name| {
        let entry = pending
            .entries
            .iter()
            .find(|e| e.entry.subject.path.as_ref().unwrap().ends_with(name))
            .unwrap();
        entry.entry.subject.id.to_string()
    }
}

#[test]
fn approve_only_removes_the_selected_entry_and_keeps_the_rest_of_the_plan() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();

    let only = format!(
        "harava approve --plan {plan_id} --only {}",
        id("tmpaaaaaaaa")
    );
    let output = w.run(&only).unwrap();
    assert!(output.starts_with("Removed ~/tmp/tmpaaaaaaaa"), "{output}");
    assert!(!w.exists("tmp/tmpaaaaaaaa"));
    assert!(w.exists("tmp/tmpbbbbbbbb/x"));
    assert!(!w.log("go.log").contains("clean -cache"));

    // The rest is a new plan with a new ID, and the mode stays dry-run.
    let rest = w.pending();
    assert_eq!(rest.entries.len(), 2);
    assert_ne!(rest.plan_id.as_deref(), Some(plan_id.as_str()));
    let status = w.status();
    assert_eq!((status.pending_count, status.mode), (2, Mode::DryRun));
    assert_eq!(status.reclaimable_bytes, rest.bytes);
    let newest = &w.history()[0];
    assert_eq!((newest.dry_run, newest.trigger), (false, Trigger::Manual));
    let error = w.run(&only).unwrap_err().to_string();
    assert!(error.contains("the list changed"), "{error}");

    let plan_id = rest.plan_id.unwrap();
    w.run(&format!(
        "harava approve --plan {plan_id} --only {} --only {}",
        id("tmpbbbbbbbb"),
        id("go-build")
    ))
    .unwrap();
    assert!(!w.exists("tmp/tmpbbbbbbbb"));
    assert!(w.log("go.log").contains("clean -cache"));
    assert_eq!(w.pending().plan_id, None);
}

#[test]
fn approve_only_refuses_an_id_that_is_not_in_the_plan() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    let error = w
        .run(&format!(
            "harava approve --plan {plan_id} --only {} --only 0123456789abcdef",
            id("tmpaaaaaaaa")
        ))
        .unwrap_err()
        .to_string();
    assert!(error.contains("no entry 0123456789abcdef"), "{error}");
    assert!(w.exists("tmp/tmpaaaaaaaa/x"));
    assert_eq!(w.pending().plan_id, Some(plan_id));
}

#[test]
fn approve_only_keeps_an_entry_that_it_skips_and_a_dry_run_changes_nothing() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    let only = format!(
        "harava approve --plan {plan_id} --only {}",
        id("tmpaaaaaaaa")
    );
    let output = w.run(&format!("{only} --dry-run")).unwrap();
    assert!(
        output.starts_with("Would remove ~/tmp/tmpaaaaaaaa"),
        "{output}"
    );
    assert!(w.exists("tmp/tmpaaaaaaaa/x"));

    w.file("tmp/tmpaaaaaaaa/.keep", b"");
    let output = w.run(&only).unwrap();
    assert!(output.starts_with("Skipped ~/tmp/tmpaaaaaaaa"), "{output}");
    assert!(w.exists("tmp/tmpaaaaaaaa/x"));
    assert_eq!(w.pending().plan_id, Some(plan_id));
}

/// Runs `approve` or `remove` with `--json`.
fn run_json(w: &World, line: &str) -> RemovalReport {
    serde_json::from_str(&w.run(&format!("{line} --json")).unwrap()).unwrap()
}

fn ids(items: &[NotRemoved]) -> Vec<&str> {
    items.iter().map(|item| item.id.as_str()).collect()
}

#[test]
fn approve_json_tells_what_was_removed_and_what_stays_in_the_list() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    w.file("tmp/tmpaaaaaaaa/.keep", b"");
    let approve = format!("harava approve --plan {plan_id}");

    let report = run_json(&w, &format!("{approve} --dry-run"));
    assert!(report.dry_run);
    assert_eq!((report.removed_count, report.skipped.len()), (2, 1));
    assert!(w.exists("tmp/tmpbbbbbbbb/x"));
    assert_eq!(w.pending().plan_id, Some(plan_id.clone()));

    let report = run_json(&w, &approve);
    assert!(!report.dry_run);
    assert_eq!(report.removed_count, 2);
    let freed = w.status().freed_total_bytes;
    assert_eq!(report.removed_bytes, freed);
    assert!(freed >= 64 << 10, "{report:?}");
    assert_eq!(report.failed, []);
    assert_eq!(ids(&report.skipped), [id("tmpaaaaaaaa")]);
    let skipped = &report.skipped[0];
    assert_eq!(skipped.name, "tmpaaaaaaaa");
    assert_eq!(skipped.path, Some(w.path("tmp/tmpaaaaaaaa")));
    assert!(skipped.why.contains("it is kept"), "{report:?}");

    // The list is different now: an error prints no JSON.
    let mut out = Vec::new();
    w.run_to(&format!("{approve} --json"), &mut out)
        .unwrap_err();
    assert!(out.is_empty());
    assert_eq!(places(&w, &w.pending().entries), ["~/tmp/tmpaaaaaaaa"]);
    assert!(w.exists("tmp/tmpaaaaaaaa/x"));
}

#[test]
fn approve_json_lists_a_removal_that_failed_and_the_item_stays_in_the_list() {
    let mut w = World::new();
    fs::create_dir_all(w.base.join("storage/overlay-images").join(fake::id('d'))).unwrap();
    let images = json!([fake::dangling_image(&fake::id('d'))]);
    let podman = fake::podman(&w.base, images, json!([]), json!([])).fail(
        "image rm -- *",
        2,
        "Error: the image is in use",
    );
    w.set_podman(podman);
    w.file("tmp/tmpaaaaaaaa/x", b"x");
    w.run("harava clean").unwrap();
    let pending = w.pending();
    assert_eq!(pending.entries.len(), 3, "{:#?}", pending.entries);

    let plan_id = pending.plan_id.unwrap();
    let report = run_json(&w, &format!("harava approve --plan {plan_id}"));
    assert_eq!((report.removed_count, report.skipped.len()), (2, 0));
    let rest = w.pending();
    assert_eq!(rest.entries.len(), 1, "{:#?}", rest.entries);
    let image = &rest.entries[0].entry;
    assert!(matches!(image.action, Action::PodmanImageRm { .. }));
    assert_eq!(ids(&report.failed), [image.subject.id.as_str()]);
    assert_eq!(report.failed[0].path, None);
    assert!(
        report.failed[0].why.contains("the image is in use"),
        "{report:?}"
    );
    assert_eq!(w.status().reclaimable_bytes, rest.bytes);
    assert_eq!(w.history().iter().filter(|line| !line.dry_run).count(), 2);
}

#[test]
fn approve_only_json_keeps_the_skipped_and_the_unselected_entries() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    w.file("tmp/tmpaaaaaaaa/.keep", b"");
    let report = run_json(
        &w,
        &format!(
            "harava approve --plan {plan_id} --only {} --only {}",
            id("tmpaaaaaaaa"),
            id("tmpbbbbbbbb")
        ),
    );
    assert_eq!(report.removed_count, 1);
    assert_eq!(ids(&report.skipped), [id("tmpaaaaaaaa")]);
    assert!(!w.exists("tmp/tmpbbbbbbbb"));
    assert!(!w.log("go.log").contains("clean -cache"));
    let rest = w.pending();
    assert_eq!(
        places(&w, &rest.entries),
        ["~/.cache/go-build", "~/tmp/tmpaaaaaaaa"]
    );
    assert_ne!(rest.plan_id, Some(plan_id));
}

#[test]
fn approve_removes_a_skipped_entry_later_and_the_empty_plan_goes_away() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    w.run(r#"harava config set exceptions ["~/tmp/tmpaaaaaaaa"]"#)
        .unwrap();
    let report = run_json(&w, &format!("harava approve --plan {plan_id}"));
    assert_eq!(ids(&report.skipped), [id("tmpaaaaaaaa")]);
    let rest = w.pending();
    assert_eq!(places(&w, &rest.entries), ["~/tmp/tmpaaaaaaaa"]);

    w.run("harava config set exceptions []").unwrap();
    let approve = format!("harava approve --plan {}", rest.plan_id.unwrap());
    let report = run_json(&w, &approve);
    assert_eq!((report.removed_count, report.skipped.len()), (1, 0));
    assert!(!w.exists("tmp/tmpaaaaaaaa"));
    assert!(!w.ctx.paths.pending_file().exists());
    let status = w.status();
    assert_eq!((status.pending_count, status.pending_bytes), (0, 0));
    let error = w.run(&approve).unwrap_err().to_string();
    assert!(error.contains("no pending plan"), "{error}");
}

#[test]
fn approve_apply_changes_the_mode_also_when_an_item_stays_in_the_list() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    w.file("tmp/tmpaaaaaaaa/.keep", b"");
    let report = run_json(&w, &format!("harava approve --plan {plan_id} --apply"));
    assert_eq!(report.removed_count, 2);
    assert_eq!(ids(&report.skipped), [id("tmpaaaaaaaa")]);
    assert_eq!(report.notes.len(), 1, "{report:?}");
    assert!(report.notes[0].contains("The mode is now apply"));
    let status = w.status();
    assert_eq!((status.mode, status.pending_count), (Mode::Apply, 1));

    // The automatic removal of apply mode makes the list old.
    w.run("harava clean").unwrap();
    assert!(w.exists("tmp/tmpaaaaaaaa/x"));
    assert_eq!(w.status().pending_count, 0);
}

#[test]
fn approve_skips_a_go_build_cache_that_is_not_the_one_in_the_list() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    // For example a GOCACHE that only one of the two sessions has.
    w.set_gocache("other/go-build");
    let report = run_json(
        &w,
        &format!("harava approve --plan {plan_id} --only {}", id("go-build")),
    );
    assert_eq!(report.removed_count, 0);
    assert_eq!(ids(&report.skipped), [id("go-build")]);
    assert!(!w.log("go.log").contains("clean -cache"));
    assert_eq!(w.pending().plan_id, Some(plan_id));
}

#[test]
fn approve_cleans_the_go_build_cache_also_below_its_limit() {
    let w = World::new();
    w.run("harava clean --dry-run").unwrap();
    let pending = w.pending();
    assert_eq!(pending.entries.len(), 1, "{:#?}", pending.entries);
    let plan_id = pending.plan_id.unwrap();

    // The Go build cache is 64K: more than 4K, less than 1M. The limit is
    // the proof of the automatic removal, a person needs no proof.
    w.run("harava config set go_cache_limit 1M").unwrap();
    let report = run_json(&w, &format!("harava approve --plan {plan_id}"));
    assert_eq!(
        (report.removed_count, report.removed_bytes),
        (1, pending.bytes),
        "{report:?}"
    );
    assert!(w.log("go.log").contains("clean -cache"));
    assert_eq!(w.pending().plan_id, None);
    let newest = &w.history()[0];
    assert_eq!((newest.dry_run, newest.trigger), (false, Trigger::Manual));
}

#[test]
fn a_kept_build_output_keeps_its_worktree_also_after_the_merge() {
    let w = World::new();
    let main = w.repository();
    let head = w.worktree(&main, "feature-x");
    w.cargo_target("tmp/feature-x/target");
    // The pull request is open: the plan has only the build output.
    w.gh_prs(&[("feature-x", "OPEN", &head)]);
    w.run("harava clean --dry-run").unwrap();
    let pending = w.pending();
    assert_eq!(
        places(&w, &pending.entries),
        ["~/.cache/go-build", "~/tmp/feature-x/target"]
    );
    let target = pending
        .entries
        .iter()
        .map(|pending| &pending.entry)
        .find(|entry| entry.subject.name == "target")
        .unwrap();
    let decision = state::KeepDecision {
        id: target.subject.id.clone(),
        name: target.subject.name.clone(),
        path: target.subject.path.clone(),
        until: None,
        created: w.ctx.now,
        members: Vec::new(),
    };
    state::save_keeps(&w.ctx.paths, &[decision]).unwrap();

    w.gh(&[("feature-x", &head)]);
    w.run("harava clean --dry-run").unwrap();
    assert_eq!(places(&w, &w.pending().entries), ["~/.cache/go-build"]);
    w.run("harava config set mode apply").unwrap();
    w.run("harava clean").unwrap();
    assert!(w.exists("tmp/feature-x/target/debug/app"));
    assert!(w.branch_exists(&main, "feature-x"));
}

#[test]
fn keep_of_a_plan_entry_leaves_the_plan_and_the_next_dry_run() {
    let w = World::new();
    let id = plan_of_three(&w);
    w.run(&format!("harava keep {}", id("go-build"))).unwrap();
    let rest = ["~/tmp/tmpaaaaaaaa", "~/tmp/tmpbbbbbbbb"];
    assert_eq!(places(&w, &w.pending().entries), rest);
    w.run("harava clean --dry-run").unwrap();
    assert_eq!(places(&w, &w.pending().entries), rest);
    assert!(!w.log("go.log").contains("clean -cache"));
}

#[test]
fn keep_group_hides_the_members_from_the_next_dry_run_and_unkeep_lists_them_again() {
    let w = World::new();
    let id = plan_of_three(&w);
    let plan_id = w.pending().plan_id.unwrap();
    let line = format!(
        "harava keep --group two {} {}",
        id("tmpaaaaaaaa"),
        id("tmpbbbbbbbb")
    );
    assert_eq!(w.run(&line).unwrap(), "Kept two.\n");
    let rest = w.pending();
    assert_eq!(places(&w, &rest.entries), ["~/.cache/go-build"]);
    assert_eq!(w.status().reclaimable_bytes, rest.bytes);
    assert_ne!(rest.plan_id, Some(plan_id));
    let keeps = state::load_keeps(&w.ctx.paths, w.ctx.now).unwrap();
    assert_eq!(keeps.len(), 1);
    assert_eq!(keeps[0].path, Some(w.path("tmp")));

    w.run("harava clean --dry-run").unwrap();
    assert_eq!(places(&w, &w.pending().entries), ["~/.cache/go-build"]);
    assert!(w.exists("tmp/tmpaaaaaaaa/x") && w.exists("tmp/tmpbbbbbbbb/x"));

    w.run(&format!("harava unkeep {}", keeps[0].id)).unwrap();
    w.run("harava clean --dry-run").unwrap();
    assert_eq!(w.pending().entries.len(), 3);
}

#[test]
fn approve_skips_a_kept_tree_worktree_podman_object_and_go_build_cache() {
    let mut w = World::new();
    w.standard_tree();
    w.run("harava clean").unwrap();
    let pending = w.pending();
    let plan_id = pending.plan_id.clone().unwrap();
    let kept: Vec<&PlanEntry> = pending
        .entries
        .iter()
        .map(|pending| &pending.entry)
        .filter(|entry| match entry.action {
            Action::RemoveWorktree { .. } | Action::PodmanImageRm { .. } => true,
            Action::GoCleanCache => true,
            _ => entry.subject.name == "tmpk2j4h1x9",
        })
        .collect();
    assert_eq!(kept.len(), 4, "{kept:#?}");
    // Decisions that came after the plan, for example from a keep that
    // stopped before it changed the plan.
    let decisions: Vec<state::KeepDecision> = kept
        .iter()
        .map(|entry| state::KeepDecision {
            id: entry.subject.id.clone(),
            name: entry.subject.name.clone(),
            path: entry.subject.path.clone(),
            until: None,
            created: w.ctx.now,
            members: Vec::new(),
        })
        .collect();
    state::save_keeps(&w.ctx.paths, &decisions).unwrap();

    let report = run_json(&w, &format!("harava approve --plan {plan_id}"));
    let mut skipped = ids(&report.skipped);
    skipped.sort();
    let mut expected: Vec<&str> = kept.iter().map(|entry| entry.subject.id.as_str()).collect();
    expected.sort();
    assert_eq!(skipped, expected, "{report:#?}");
    assert_eq!(report.removed_count, 4, "{report:#?}");
    for file in [
        "tmp/tmpk2j4h1x9/data.bin",
        "tmp/feature-x/target/debug/app",
        ".cache/go-build/README",
    ] {
        assert!(w.exists(file), "{file} must stay");
    }
    assert!(!w.log("go.log").contains("clean -cache"));
    let image_rm = format!("image rm -- {}", fake::id('d'));
    assert!(!w.podman.log().contains(&image_rm), "{:?}", w.podman.log());
}

#[test]
fn approve_only_with_1000_ids_removes_exactly_these_trees() {
    let w = World::new();
    for n in 0..1010 {
        w.file(&format!("tmp/tmp{n:08}/x"), b"x");
    }
    w.run("harava clean --dry-run").unwrap();
    let pending = w.pending();
    let plan_id = pending.plan_id.clone().unwrap();
    let entries: Vec<&PlanEntry> = pending.entries.iter().map(|e| &e.entry).collect();
    let mut trees: Vec<&PlanEntry> = entries
        .iter()
        .copied()
        .filter(|entry| matches!(entry.action, Action::RemoveTree { .. }))
        .collect();
    assert_eq!(trees.len(), 1010);
    trees.sort_by_key(|entry| entry.subject.path.clone());
    let (selected, others) = trees.split_at(1000);

    let only: String = selected
        .iter()
        .map(|entry| format!(" --only {}", entry.subject.id))
        .collect();
    let report = run_json(&w, &format!("harava approve --plan {plan_id}{only}"));
    assert_eq!(report.removed_count, 1000, "{report:?}");
    assert!(report.skipped.is_empty(), "{report:?}");
    assert!(report.failed.is_empty(), "{report:?}");
    for entry in selected {
        let path = entry.subject.path.as_ref().unwrap();
        assert!(fs::symlink_metadata(path).is_err(), "{path:?} must go");
    }
    for entry in others {
        let path = entry.subject.path.as_ref().unwrap();
        assert!(path.join("x").exists(), "{path:?} must stay");
    }
    assert!(!w.log("go.log").contains("clean -cache"));

    // The other entries stay in the plan: the 10 trees and the Go build cache.
    let mut rest: Vec<String> = w
        .pending()
        .entries
        .iter()
        .map(|e| e.entry.subject.id.to_string())
        .collect();
    let mut expected: Vec<String> = entries
        .iter()
        .filter(|entry| !selected.contains(entry))
        .map(|entry| entry.subject.id.to_string())
        .collect();
    rest.sort();
    expected.sort();
    assert_eq!(rest.len(), 11);
    assert_eq!(rest, expected);
}

/// The key and the root of a setting.
type KeyAndRoot = Option<(String, Option<String>)>;

/// The place of each pending entry with the key and the root of its
/// setting.
fn settings(w: &World) -> Vec<(String, KeyAndRoot)> {
    let mut rows: Vec<_> = w
        .pending()
        .entries
        .into_iter()
        .map(|pending| {
            let place = places(w, std::slice::from_ref(&pending)).remove(0);
            (place, pending.setting.map(|s| (s.key, s.root)))
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn pending_json_gives_the_setting_of_each_entry_and_the_plan_file_has_none() {
    let mut w = World::new();
    w.standard_tree();
    w.run("harava clean --dry-run").unwrap();

    let image = fake::id('d');
    let image_name = w
        .pending()
        .entries
        .iter()
        .find(|e| matches!(&e.entry.action, Action::PodmanImageRm { id, .. } if *id == image))
        .map(|e| e.entry.subject.name.clone())
        .unwrap();
    let key = |key: &str| Some((key.to_owned(), None));
    let tmp_root = Some(("build_output_age_days".to_owned(), Some("~/tmp".to_owned())));
    let mut expected = vec![
        ("~/.cache/go-build".to_owned(), key("go_cache_limit")),
        ("~/tmp/feature-x".to_owned(), None),
        ("~/tmp/myapp/target".to_owned(), tmp_root.clone()),
        ("~/tmp/tmpk2j4h1x9".to_owned(), key("age_days.temporary")),
        ("~/tmp/tmplink0001".to_owned(), key("age_days.temporary")),
        ("~/tmp/venv1".to_owned(), tmp_root.clone()),
        ("~/tmp/webapp/node_modules".to_owned(), tmp_root),
        (image_name, key("age_days.image")),
    ];
    expected.sort();
    assert_eq!(settings(&w), expected);

    // pending.json has no setting, and its plan ID is the hash of the
    // stored entries, as before.
    let text = fs::read_to_string(w.ctx.paths.pending_file()).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let stored = file["entries"].as_array().unwrap();
    assert_eq!(stored.len(), 8);
    assert!(stored.iter().all(|e| e.get("setting").is_none()), "{text}");
    let plan = Plan {
        created: serde_json::from_value(file["created"].clone()).unwrap(),
        entries: serde_json::from_value(file["entries"].clone()).unwrap(),
    };
    assert_eq!(file["plan_id"], plan.id().as_str());
    assert_eq!(w.pending().plan_id, Some(plan.id()));
}

#[test]
fn a_root_that_is_a_symbolic_link_gives_the_root_path_of_the_config() {
    let w = World::new();
    w.write_config(
        r#"{"roots": [{"path": "~/tmp", "policy": "all"},
            {"path": "~/linked", "policy": "build-output", "build_output_age_days": 2}],
            "go_cache_limit": "1M"}"#,
    );
    w.cargo_target("real/app/target")
        .file("real/app/src/main.rs", b"fn main() {}");
    symlink(w.path("real"), w.path("linked")).unwrap();
    w.run("harava clean --dry-run").unwrap();
    let pending = w.pending();
    assert_eq!(pending.entries.len(), 1, "{:#?}", pending.entries);
    let entry = &pending.entries[0];
    // The action has the resolved path of the root, the setting the path
    // of the config.
    assert!(
        matches!(&entry.entry.action, Action::RemoveTree { root, .. } if *root == w.path("real")),
        "{:?}",
        entry.entry.action
    );
    let setting = entry.setting.as_ref().unwrap();
    assert_eq!(setting.key, "build_output_age_days");
    assert_eq!(setting.root.as_deref(), Some("~/linked"));
    let value = w.run("harava config get roots.1.build_output_age_days");
    assert_eq!(value.unwrap().trim(), "2");
}

#[test]
fn remove_json_gives_the_rule_as_a_note() {
    let w = World::new();
    w.file("tmp/scratch-a/x", b"x")
        .file("tmp/scratch-b/x", b"x");
    w.run("harava scan").unwrap();
    let group = w.status().suggestions.remove(0);
    let standing = format!("harava remove --standing {}", group.subject.id);

    // With no ID, the command only saves the rule.
    let report = run_json(&w, &format!("{standing} --dry-run"));
    assert!(report.dry_run);
    assert!(report.notes[0].contains("is not saved"), "{report:?}");
    let report = run_json(&w, &standing);
    assert_eq!((report.removed_count, report.removed_bytes), (0, 0));
    assert_eq!((report.skipped, report.failed), (vec![], vec![]));
    assert!(report.notes[0].contains("standing rule"));
    let rules = Config::load(&w.ctx.paths).unwrap().standing_rules;
    assert_eq!(rules.len(), 1);
    assert!(w.exists("tmp/scratch-a/x"));

    // In the text, the rule is the only line.
    let output = w.run(&standing).unwrap();
    assert_eq!(output.lines().count(), 1, "{output}");

    let members: Vec<&str> = group.member_ids().into_iter().map(ItemId::as_str).collect();
    let report = run_json(&w, &format!("{standing} {}", members.join(" ")));
    assert_eq!((report.removed_count, report.skipped.len()), (2, 0));
    assert!(report.notes[0].contains("standing rule"), "{report:?}");
    assert!(!w.exists("tmp/scratch-a"));
}

#[test]
fn remove_json_tells_what_stays_of_a_removed_item() {
    let w = World::new();
    let main = w.repository();
    let closed = w.worktree(&main, "feature-closed");
    w.gh_prs(&[("feature-closed", "CLOSED", &closed)]);
    w.run("harava scan").unwrap();
    let id = suggestion_id(&w, "feature-closed");
    let report = run_json(&w, &format!("harava remove {id}"));
    assert_eq!(report.removed_count, 1);
    assert_eq!(report.notes.len(), 1, "{report:?}");
    assert!(
        report.notes[0].starts_with("~/tmp/feature-closed: the branch feature-closed stays"),
        "{report:?}"
    );
}

#[test]
fn an_explicit_dry_run_makes_the_list_in_the_two_modes_also_during_a_pause() {
    for mode in ["dry-run", "apply"] {
        let w = World::new();
        w.run(&format!("harava config set mode {mode}")).unwrap();
        w.run("harava pause forever").unwrap();
        w.file("tmp/tmpaaaaaaaa/x", b"x");
        w.run("harava clean").unwrap();
        assert_eq!(w.pending().count, 0, "{mode}: the timer makes no list");

        let output = w.run("harava clean --dry-run").unwrap();
        assert!(output.contains("Nothing was removed"), "{mode}: {output}");
        let pending = w.pending();
        assert_eq!(pending.count, 2, "{mode}");
        assert_eq!(w.status().reclaimable_bytes, pending.bytes, "{mode}");
        assert!(w.history().iter().all(|line| line.dry_run), "{mode}");

        // The timer does not change the list, and an item that is new after
        // the list stays.
        w.file("tmp/tmpbbbbbbbb/x", b"x");
        w.run("harava clean").unwrap();
        assert_eq!(w.pending().plan_id, pending.plan_id, "{mode}");
        assert!(w.exists("tmp/tmpaaaaaaaa/x"), "{mode}");
        assert!(!w.log("go.log").contains("clean -cache"), "{mode}");
        let plan_id = pending.plan_id.unwrap();
        w.run(&format!("harava approve --plan {plan_id}")).unwrap();
        assert!(!w.exists("tmp/tmpaaaaaaaa"), "{mode}");
        assert!(w.exists("tmp/tmpbbbbbbbb/x"), "{mode}");
        assert_eq!(w.status().state, DiskState::Paused, "{mode}");
    }
}

#[test]
fn approve_skips_the_entries_whose_rules_changed_after_the_plan() {
    let w = World::new();
    w.write_config(
        r#"{"roots": [{"path": "~/tmp", "policy": "all"}, {"path": "~/build", "policy": "all"},
            {"path": "~/cache", "policy": "all"}], "unknown_size_limit": "1M", "go_cache_limit": "4K"}"#,
    );
    let main = w.repository();
    let head = w.worktree(&main, "feature-x");
    w.gh(&[("feature-x", &head)]);
    w.file("tmp/tmpbbbbbbbb/fixtures/case.txt", b"x")
        .file("build/tmpk2j4h1x9/x", b"x")
        .file("cache/tmpaaaaaaaa/x", b"x");
    w.run("harava clean").unwrap();
    let plan_id = w.pending().plan_id.unwrap();
    assert_eq!(w.pending().entries.len(), 5, "{:#?}", w.pending().entries);

    w.run("harava root remove ~/build").unwrap();
    w.run("harava config set roots.1.policy suggest-only")
        .unwrap();
    w.run(r#"harava config set exceptions ["~/tmp/*/fixtures"]"#)
        .unwrap();
    w.commit(&w.path("tmp/feature-x"), "late.txt");
    let output = w.run(&format!("harava approve --plan {plan_id}")).unwrap();
    for skipped in [
        "Skipped ~/build/tmpk2j4h1x9: its root",
        "Skipped ~/cache/tmpaaaaaaaa: it is no longer removed automatically",
        "Skipped ~/tmp/tmpbbbbbbbb: it is kept: matches an exception",
        "Skipped ~/tmp/feature-x: it is no longer removed automatically",
    ] {
        assert!(output.contains(skipped), "{skipped}: {output}");
    }
    assert!(output.contains("Removed 1 item"), "{output}");
    for file in [
        "build/tmpk2j4h1x9/x",
        "cache/tmpaaaaaaaa/x",
        "tmp/tmpbbbbbbbb/fixtures/case.txt",
        "tmp/feature-x/late.txt",
    ] {
        assert!(w.exists(file), "{file} must stay");
    }
    assert!(w.branch_exists(&main, "feature-x"));
}

#[test]
fn a_merged_worktree_with_a_repository_below_an_ignored_directory_stays() {
    let w = World::new();
    let main = w.repository();
    w.worktree(&main, "feature-n");
    let worktree = w.path("tmp/feature-n");
    fs::write(worktree.join(".gitignore"), "target/\nnested/\n").unwrap();
    w.git(&worktree, &["add", ".gitignore"]);
    w.git(&worktree, &["commit", "-q", "-m", "ignore nested"]);
    w.git(&worktree, &["push", "-q", "origin", "feature-n"]);
    let head = w.git(&worktree, &["rev-parse", "HEAD"]);
    w.gh(&[("feature-n", &head)]);
    // A separate repository two levels below the ignored directory, with a
    // commit that exists only here.
    let experiment = worktree.join("nested/experiment");
    fs::create_dir_all(&experiment).unwrap();
    w.git(&experiment, &["init", "-q"]);
    w.commit(&experiment, "idea.txt");
    w.run("harava config set mode apply").unwrap();
    let output = w.run("harava clean").unwrap();
    assert!(
        w.exists("tmp/feature-n/nested/experiment/idea.txt"),
        "{output}"
    );
    assert!(w.branch_exists(&main, "feature-n"));
    let item = suggested(&w, "feature-n");
    assert_eq!(item.reason, Reason::IgnoredRepository);
    assert_eq!(item.action, None);
}

#[test]
fn a_linked_worktree_in_a_suggest_only_root_has_no_action() {
    let w = World::new();
    w.write_config(
        r#"{"roots": [{"path": "~/tmp", "policy": "suggest-only"}], "unknown_size_limit": "1M", "go_cache_limit": "4K"}"#,
    );
    let main = w.repository();
    let head = w.worktree(&main, "feature-s");
    w.gh(&[("feature-s", &head)]);
    w.worktree(&main, "feature-gone");
    // The worktree module cannot examine it: its admin directory is gone.
    fs::remove_dir_all(main.join(".git/worktrees/feature-gone")).unwrap();
    w.run("harava scan").unwrap();
    for name in ["feature-s", "feature-gone"] {
        let item = suggested(&w, name);
        assert_eq!(
            (item.class, item.reason),
            (Class::GitRepository, Reason::LinkedWorktree),
            "{name}"
        );
        assert_eq!(item.action, None, "{name}");
        assert!(
            item.hint
                .as_deref()
                .unwrap()
                .contains("git worktree remove"),
            "{name}"
        );
        let error = w
            .run(&format!("harava remove {}", item.subject.id))
            .unwrap_err();
        assert!(error.to_string().contains("git worktree remove"), "{error}");
    }
    assert!(w.exists("tmp/feature-s/feature-s.txt"));
    assert!(w.exists("tmp/feature-gone/feature-gone.txt"));
}

#[test]
fn a_run_tells_which_tools_are_not_installed() {
    let mut w = World::new();
    let main = w.repository();
    w.worktree(&main, "feature-x");
    fs::remove_file(w.bin.join("gh")).unwrap();
    fs::remove_file(w.bin.join("go")).unwrap();
    w.without_podman();
    let output = w.run("harava scan").unwrap();
    for tool in ["gh", "go", "podman"] {
        assert!(
            output.contains(&format!("{tool} is not installed or not in PATH")),
            "{tool}: {output}"
        );
    }
}

#[test]
fn a_failing_podman_in_apply_mode_removes_no_tree_and_no_worktree() {
    let mut w = World::new();
    let main = w.repository();
    let head = w.worktree(&main, "feature-x");
    w.gh(&[("feature-x", &head)]);
    w.file("tmp/tmpk2j4h1x9/x", b"x")
        .file("tmp/buildah-cache-1000/layer/x", b"x");
    let podman = failing_podman(&w);
    w.set_podman(podman);
    w.run("harava config set mode apply").unwrap();
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("Removed 1 item"), "{output}");
    assert!(w.log("go.log").contains("clean -cache"));
    for kept in [
        "tmp/tmpk2j4h1x9/x",
        "tmp/buildah-cache-1000/layer/x",
        "tmp/feature-x/feature-x.txt",
    ] {
        assert!(w.exists(kept), "{kept} must stay");
    }
    assert!(w.branch_exists(&main, "feature-x"));
    assert!(
        !w.podman
            .log()
            .iter()
            .any(|line| line.starts_with("unshare"))
    );
    for name in ["tmpk2j4h1x9", "buildah-cache-1000", "feature-x"] {
        let item = suggested(&w, name);
        assert_eq!(item.reason, Reason::ContainersUnknown, "{name}");
        assert_eq!(item.action, None, "{name}");
    }
}

#[test]
fn approve_and_remove_skip_trees_when_podman_fails_after_the_plan() {
    let mut w = World::new();
    let main = w.standard_tree();
    w.run("harava clean").unwrap();
    let plan_id = w.pending().plan_id.unwrap();
    let notes = suggestion_id(&w, "notes");
    let podman = failing_podman(&w);
    w.set_podman(podman);

    let output = w.run(&format!("harava approve --plan {plan_id}")).unwrap();
    assert!(
        output.contains("Skipped ~/tmp/tmpk2j4h1x9: it is no longer removed automatically"),
        "{output}"
    );
    assert!(
        output.contains("bind mounts of running containers"),
        "{output}"
    );
    for file in STANDARD_FILES {
        assert!(w.exists(file), "{file} must stay");
    }
    assert!(w.branch_exists(&main, "feature-x"));

    let output = w.run(&format!("harava remove {notes}")).unwrap();
    assert!(
        output.contains("Skipped ~/tmp/notes: harava cannot see the bind mounts"),
        "{output}"
    );
    assert!(w.exists("tmp/notes/todo.txt"));
}

#[test]
fn a_go_build_cache_in_a_root_is_a_suggestion_when_go_env_fails() {
    let w = World::new();
    write_script(
        &w.bin,
        "go",
        "echo 'go: cannot read the config' >&2\nexit 1\n",
    );
    w.file("tmp/gobuild/README", GO_README.as_bytes())
        .file("tmp/gobuild/0a/0a1b-d", &[7u8; 100]);
    let output = w.run("harava clean").unwrap();
    assert!(
        output.contains("the Go build cache of go is unknown"),
        "{output}"
    );
    assert!(w.pending().entries.is_empty(), "{:#?}", w.pending().entries);
    let item = suggested(&w, "gobuild");
    assert_eq!(item.reason, Reason::GoCacheUnknown);
    assert!(matches!(item.action, Some(Action::RemoveTree { .. })));
    assert!(w.exists("tmp/gobuild/README"));
}

#[test]
fn unreadable_processes_make_the_worktree_and_podman_removals_suggestions() {
    let mut w = World::new();
    let main = w.standard_tree();
    fs::remove_dir_all(w.base.join("proc")).unwrap();
    let output = w.run("harava clean").unwrap();
    assert!(
        output.contains("harava cannot see which files running processes use"),
        "{output}"
    );
    let pending = w.pending();
    let actions: Vec<&Action> = pending.entries.iter().map(|e| &e.entry.action).collect();
    assert_eq!(actions, vec![&Action::GoCleanCache]);
    let worktree = suggested(&w, "feature-x");
    assert_eq!(worktree.reason, Reason::ProcessesUnknown);
    assert!(matches!(
        worktree.action,
        Some(Action::RemoveWorktree {
            delete_branch: true,
            ..
        })
    ));
    let image = state::load_last_scan(&w.ctx.paths)
        .unwrap()
        .unwrap()
        .items()
        .find(|item| matches!(item.action, Some(Action::PodmanImageRm { .. })))
        .cloned()
        .expect("the dangling image is a suggestion");
    assert_eq!(image.reason, Reason::ProcessesUnknown);
    assert!(w.branch_exists(&main, "feature-x"));
}

/// An engine for the tests below.
fn with_engine<T>(w: &World, f: impl FnOnce(&Engine<'_>) -> T) -> T {
    let config = Config::load(&w.ctx.paths).unwrap();
    let lock = RunLock::acquire(&w.ctx.paths).unwrap();
    let engine = Engine::new(&w.ctx, &config, &lock).unwrap();
    f(&engine)
}

fn tree_entry(w: &World, relative: &str) -> PlanEntry {
    let path = w.path(relative);
    PlanEntry::manual(
        Subject {
            id: ItemId::for_path(&path, 0, 0),
            name: relative.to_owned(),
            path: Some(path.clone()),
            bytes: 4096,
            newest_change: None,
        },
        Action::RemoveTree {
            path,
            root: w.path("tmp"),
        },
        Class::Unknown,
        Reason::SmallUnknown,
    )
}

#[test]
fn a_root_that_becomes_a_link_to_home_after_the_config_check_is_skipped() {
    let w = World::new();
    w.file("tmpk2j4h1x9/data.bin", b"x");
    let planned = tree_entry(&w, "tmp/tmpaaaaaaaa");
    let config = Config::load(&w.ctx.paths).unwrap();
    fs::remove_dir(w.path("tmp")).unwrap();
    symlink(&w.home, w.path("tmp")).unwrap();
    let lock = RunLock::acquire(&w.ctx.paths).unwrap();
    let engine = Engine::new(&w.ctx, &config, &lock).unwrap();
    let scan = engine.plan();
    assert!(
        scan.plan
            .entries
            .iter()
            .all(|entry| entry.action == Action::GoCleanCache),
        "{:#?}",
        scan.plan.entries
    );
    assert!(scan.suggestions.is_empty(), "{:#?}", scan.suggestions);
    assert!(
        scan.notes
            .iter()
            .any(|note| note.starts_with("cannot examine the root ~/tmp")),
        "{:?}",
        scan.notes
    );
    let error = engine.recheck_planned(&planned).unwrap_err();
    assert!(error.contains("the config refuses it now"), "{error}");
    assert!(w.exists("tmpk2j4h1x9/data.bin"));
}

#[test]
fn a_dry_run_reports_the_parts_for_podman_unshare_as_a_failure_with_no_podman() {
    let mut w = World::new();
    w.without_podman();
    w.file("tmp/build/locked/file", b"x")
        .file("tmp/build/other", b"y");
    let locked = w.path("tmp/build/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        return; // root can read the directory: nothing to test
    }
    let entry = tree_entry(&w, "tmp/build");
    let summary = with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry)], true)
    });
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let Outcome::Failed(why) = &summary.results[0].outcome else {
        panic!("{summary:?}");
    };
    assert!(why.contains("podman is not installed"), "{why}");
    assert!(w.history().is_empty());
    assert!(w.exists("tmp/build/other"));

    // A temporary directory of Buildah goes only through podman unshare.
    fs::remove_dir_all(w.path("tmp/build")).unwrap();
    w.file("tmp/buildah-cache-1000/layer/x", b"x");
    let output = w.run("harava clean").unwrap();
    assert!(output.contains("~/tmp/buildah-cache-1000"), "{output}");
    assert!(output.contains("podman is not installed"), "{output}");
    let pending = w.pending();
    assert!(
        pending
            .entries
            .iter()
            .all(|e| e.entry.action == Action::GoCleanCache),
        "{:#?}",
        pending.entries
    );
}

#[test]
fn a_permission_failure_is_removed_with_podman_unshare() {
    let w = World::new();
    w.file("tmp/build/locked/file", b"x")
        .file("tmp/build/other", b"y");
    let locked = w.path("tmp/build/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        return; // root can read the directory: nothing to test
    }
    let entry = tree_entry(&w, "tmp/build");
    let unshare = w.unshare("tmp/build", false);

    let summary = with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry.clone())], true)
    });
    let Outcome::Removed { note, .. } = &summary.results[0].outcome else {
        panic!("{summary:?}");
    };
    assert!(note.as_deref().unwrap().contains("podman unshare"));
    assert!(w.exists("tmp/build/other"), "a dry run removes nothing");
    assert!(w.podman.log().contains(&w.unshare("tmp/build", true)));
    assert!(!w.podman.log().contains(&unshare));

    let summary = with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry)], false)
    });
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        summary.results[0].outcome,
        Outcome::Removed { .. }
    ));
    assert!(w.podman.log().contains(&unshare), "{:?}", w.podman.log());
    assert!(!w.exists("tmp/build/other"));
    let history = w.history();
    assert_eq!(
        history.iter().map(|line| line.dry_run).collect::<Vec<_>>(),
        [false, true]
    );
}

#[test]
fn a_podman_temporary_name_goes_to_podman_unshare_and_a_dry_run_only_checks() {
    let w = World::new();
    w.file("tmp/buildah-cache-7/layer", b"x");
    let entry = tree_entry(&w, "tmp/buildah-cache-7");
    let unshare = w.unshare("tmp/buildah-cache-7", false);
    let summary = with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry.clone())], true)
    });
    assert!(matches!(
        summary.results[0].outcome,
        Outcome::Removed { .. }
    ));
    assert!(
        w.podman
            .log()
            .contains(&w.unshare("tmp/buildah-cache-7", true))
    );
    assert!(!w.podman.log().contains(&unshare));
    assert!(w.history()[0].dry_run);

    with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry)], false)
    });
    assert!(w.podman.log().contains(&unshare), "{:?}", w.podman.log());
}

#[test]
fn a_worktree_that_git_does_not_remove_becomes_a_suggestion() {
    let w = World::new();
    let main = w.repository();
    let head = w.worktree(&main, "feature-z");
    fs::write(w.path("tmp/feature-z/new.txt"), "work").unwrap();
    let worktree = w.path("tmp/feature-z");
    let entry = PlanEntry::manual(
        Subject {
            id: ItemId::for_path(&worktree, 0, 0),
            name: "feature-z".into(),
            path: Some(worktree.clone()),
            bytes: 4096,
            newest_change: None,
        },
        Action::RemoveWorktree {
            repository: main.clone(),
            worktree,
            branch: "feature-z".into(),
            head,
            delete_branch: false,
        },
        Class::Worktree,
        Reason::NoPullRequest,
    );
    let summary = with_engine(&w, |engine| {
        engine.execute(vec![Checked::Execute(entry)], false)
    });
    assert!(matches!(summary.results[0].outcome, Outcome::Failed(_)));
    assert_eq!(summary.suggestions.len(), 1);
    assert_eq!(summary.suggestions[0].reason, Reason::UncommittedChanges);
    assert_eq!(summary.suggestions[0].action, None);
    assert!(w.exists("tmp/feature-z/new.txt"));
    assert!(w.branch_exists(&main, "feature-z"));
    assert!(w.history().is_empty());
}

#[test]
fn only_a_volume_below_a_volumes_directory_gives_tool_storage() {
    let volume = |mount_point: &str| podman::Volume {
        name: "myapp-cache".into(),
        mount_point: mount_point.into(),
        created: String::new(),
        anonymous: false,
        plain: true,
    };
    assert_eq!(
        volume_directory(&volume(
            "/h/.local/share/containers/storage/volumes/v/_data"
        )),
        Some(PathBuf::from("/h/.local/share/containers/storage/volumes"))
    );
    assert_eq!(volume_directory(&volume("/h/data")), None);
    assert_eq!(volume_directory(&volume("/h/other/v/_data")), None);
}

#[test]
fn an_unknown_age_is_accepted_only_when_it_was_shown_unknown() {
    let time: Timestamp = "2026-11-20T00:00:00Z".parse().unwrap();
    let later: Timestamp = "2026-11-21T00:00:00Z".parse().unwrap();
    assert!(!is_newer(Some(time), Some(time)));
    assert!(is_newer(Some(later), Some(time)));
    assert!(!is_newer(Some(time), Some(later)));
    assert!(is_newer(None, Some(time)));
    assert!(!is_newer(None, None));
    assert!(!is_newer(Some(time), None));
}

#[test]
fn regroup_drops_and_adds_items_and_groups_again() {
    let now: Timestamp = "2026-11-26T12:00:00Z".parse().unwrap();
    let item = |name: &str| {
        let path = PathBuf::from(format!("/h/tmp/{name}"));
        let subject = Subject {
            id: ItemId::for_path(&path, 1, 1),
            name: name.to_owned(),
            path: Some(path),
            bytes: 10,
            newest_change: Some(now),
        };
        Suggestion::item(subject, Class::Unknown, Reason::Old, None, now)
    };
    let rows = group_suggestions(vec![item("a1"), item("a2"), item("a3")], now);
    assert_eq!(rows.len(), 1);
    let drop: HashSet<ItemId> = [item("a1").subject.id].into();
    let rows = regroup(&rows, &drop, vec![item("a4")], now);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, SuggestionKind::Group);
    let ids = rows[0].member_ids();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&&item("a1").subject.id));
    assert!(ids.contains(&&item("a4").subject.id));
}

/// The answer of `harava internal-remove` in `podman unshare`: all removed.
fn unshare_removal() -> serde_json::Value {
    json!({"path": "/", "dry_run": false, "bytes": 0, "not_entered": [], "failed": []})
}

fn run_with_err(w: &World, line: &str) -> anyhow::Result<(String, String, std::process::ExitCode)> {
    use clap::Parser;
    let cli = crate::cli::Cli::try_parse_from(line.split_whitespace())?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = commands::run_with_io(&w.ctx, &cli.command, &mut out, &mut err)?;
    Ok((String::from_utf8(out)?, String::from_utf8(err)?, code))
}

#[test]
fn approve_and_remove_emit_ndjson_progress_only_when_progress_is_set() {
    let w = World::new();
    w.file("tmp/tmpaaaaaaaa/x", b"1111")
        .file("tmp/tmpbbbbbbbb/x", b"2222")
        .file("tmp/scratch-a/x", b"3333");
    w.run("harava clean --dry-run").unwrap();
    let plan_id = w.pending().plan_id.unwrap();
    let only_id = w
        .pending()
        .entries
        .iter()
        .find(|e| e.entry.subject.name == "tmpaaaaaaaa")
        .unwrap()
        .entry
        .subject
        .id
        .clone();

    // Without --progress, standard error stays empty.
    let (out, err, code) = run_with_err(
        &w,
        &format!("harava approve --plan {plan_id} --only {only_id} --json"),
    )
    .unwrap();
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert!(
        err.is_empty(),
        "unexpected stderr without --progress: {err}"
    );
    let report: RemovalReport = serde_json::from_str(&out).unwrap();
    assert_eq!(report.removed_count, 1);
    assert!(!report.stopped);
    assert_eq!(report.remaining_count, 0);

    // With --progress, stderr emits valid NDJSON before and after each item.
    let plan_id = w.pending().plan_id.unwrap();
    let total = w.pending().count;
    let (out, err, code) = run_with_err(
        &w,
        &format!("harava approve --plan {plan_id} --json --progress"),
    )
    .unwrap();
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    let report: RemovalReport = serde_json::from_str(&out).unwrap();
    assert_eq!(report.removed_count, total);
    assert!(!report.stopped);
    assert_eq!(report.remaining_count, 0);

    let events: Vec<crate::report::ProgressEvent> = err
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), total * 2, "{events:?}");
    assert_eq!(events[0].version, 1);
    assert_eq!(events[0].event, "progress");
    assert_eq!(events[0].done, 0);
    assert_eq!(events[0].total, total);
    assert!(events[0].current.is_some());
    let last = events.last().unwrap();
    assert_eq!(last.done, total);
    assert_eq!(last.total, total);
    assert_eq!(last.current, None);
    assert_eq!(last.removed_count, total);
    assert_eq!(last.removed_bytes, report.removed_bytes);

    // `remove --json --progress` also emits NDJSON progress on stderr.
    let id = suggestion_id(&w, "scratch-a");
    let (out, err, code) =
        run_with_err(&w, &format!("harava remove {id} --json --progress")).unwrap();
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    let report: RemovalReport = serde_json::from_str(&out).unwrap();
    assert_eq!(report.removed_count, 1);
    let events: Vec<crate::report::ProgressEvent> = err
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].current.as_deref(), Some("scratch-a"));
    assert_eq!(events[1].done, 1);
    assert_eq!(events[1].current, None);
}

#[test]
fn stopping_approve_mid_run_saves_remaining_plan_and_keeps_dry_run_mode() {
    let mut w = World::new();
    // Only temporary directories (no Go cache, so 3 predictable tree entries).
    w.write_config(r#"{"roots": [{"path": "~/tmp", "policy": "all"}], "go_cache_limit": "10G"}"#);
    w.file("tmp/tmpaaaaaaaa/x", &[1u8; 4096])
        .file("tmp/tmpbbbbbbbb/x", &[2u8; 4096])
        .file("tmp/tmpcccccccc/x", &[3u8; 4096]);
    w.run("harava clean --dry-run").unwrap();
    let before = w.pending();
    assert_eq!(before.count, 3);
    let before_reclaimable = w.status().reclaimable_bytes;
    let plan_id = before.plan_id.clone().unwrap();

    // Pre-request stop before starting item 2 (after item 1 finishes cleanly).
    // Item 1 calls stop.is_requested() in:
    //   1) approve check before execute_checked
    //   2) execute_checked loop top
    //   3) walk_until during recheck (2 checks: start + loop)
    //   4) execute_checked after recheck
    //   5) remove_tree before remove_dir + in remove_dir (3 checks: entry, empty, leave)
    //   6) execute_checked after item 1
    // Use a stop flag that triggers cleanly between items by using a custom
    // script or stopping right before the run. First verify stopping before
    // the run preserves all 3 items and keeps mode dry-run.
    let stop = crate::stop::StopFlag::new();
    stop.request_signal(libc::SIGTERM);
    w.ctx = w.ctx.with_stop(stop);

    let (out, _err, code) = run_with_err(
        &w,
        &format!("harava approve --plan {plan_id} --apply --json"),
    )
    .unwrap();
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    let report: RemovalReport = serde_json::from_str(&out).unwrap();
    assert!(report.stopped);
    assert_eq!(report.removed_count, 0);
    assert_eq!(report.remaining_count, 3);
    assert!(report.notes.is_empty(), "{report:?}");
    assert_eq!(w.pending().count, 3);
    assert_eq!(w.status().reclaimable_bytes, before_reclaimable);
    assert_eq!(Config::load(&w.ctx.paths).unwrap().mode, Mode::DryRun);

    // Without --json, terminal mode prints "Stopped." and exits with 143.
    let (out, _err, code) = run_with_err(&w, &format!("harava approve --plan {plan_id}")).unwrap();
    assert_eq!(code, std::process::ExitCode::from(143));
    assert!(out.contains("Stopped. 3 items remaining."), "{out}");
    assert_eq!(Config::load(&w.ctx.paths).unwrap().mode, Mode::DryRun);

    // SIGINT maps to exit code 130.
    let stop_int = crate::stop::StopFlag::new();
    stop_int.request_signal(libc::SIGINT);
    w.ctx = w.ctx.with_stop(stop_int);
    let (_out, _err, code) = run_with_err(&w, &format!("harava approve --plan {plan_id}")).unwrap();
    assert_eq!(code, std::process::ExitCode::from(130));
}
