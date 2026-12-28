//! Tests of the rule order with real directory trees in a temporary
//! directory. A test cannot set the ctime of a file, and the age is the
//! newest of the mtime and the ctime (ADR 0005). Thus all files of a test
//! are new, and a test moves `now` forward to make them old.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use tempfile::TempDir;

use super::*;
use crate::config::{ByteSize, Config, Policy, Root, StandingRule};
use crate::fsops::MountTable;
use crate::model::{Action, Class, Decision, ItemId, Reason, SuggestionKind, group_suggestions};
use crate::paths::Paths;
use crate::stop::StopFlag;

const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";

struct Fixture {
    _dir: TempDir,
    home: PathBuf,
    paths: Paths,
    config: Config,
    keep_ids: HashSet<ItemId>,
    held: HeldFiles,
    bind_sources: Vec<PathBuf>,
    unreadable_worktrees: HashSet<PathBuf>,
    protected: Vec<PathBuf>,
    mounts: MountTable,
    time_zone: TimeZone,
    stop: StopFlag,
}

fn fixture(policy: Policy) -> Fixture {
    let dir = TempDir::new().unwrap();
    let home = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir(home.join("tmp")).unwrap();
    let config = Config {
        roots: vec![Root {
            path: "~/tmp".to_owned(),
            policy,
            build_output_age_days: None,
        }],
        ..Config::default()
    };
    Fixture {
        paths: Paths::for_home(&home),
        _dir: dir,
        home,
        config,
        keep_ids: HashSet::new(),
        held: HeldFiles::new(HashSet::new()),
        bind_sources: Vec::new(),
        unreadable_worktrees: HashSet::new(),
        protected: Vec::new(),
        mounts: MountTable::default(),
        time_zone: TimeZone::UTC,
        stop: StopFlag::never(),
    }
}

impl Fixture {
    /// A path below the root `~/tmp`.
    fn path(&self, relative: &str) -> PathBuf {
        self.home.join("tmp").join(relative)
    }

    fn file(&self, relative: &str, content: &[u8]) -> &Self {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        self
    }

    fn dir(&self, relative: &str) -> &Self {
        fs::create_dir_all(self.path(relative)).unwrap();
        self
    }

    fn cargo_target(&self, relative: &str) -> &Self {
        self.file(&format!("{relative}/.rustc_info.json"), b"{}")
            .file(&format!("{relative}/debug/app"), &[1u8; 20_000])
    }

    fn git_repo(&self, relative: &str, config: &str) -> &Self {
        self.file(&format!("{relative}/.git/config"), config.as_bytes())
            .file(&format!("{relative}/.git/HEAD"), b"ref: refs/heads/main\n")
            .file(&format!("{relative}/README.md"), b"# myapp\n")
    }

    fn inputs(&self, days: i64) -> Inputs<'_> {
        self.inputs_at(Timestamp::now() + SignedDuration::from_hours(24 * days))
    }

    fn inputs_at(&self, now: Timestamp) -> Inputs<'_> {
        Inputs {
            config: &self.config,
            paths: &self.paths,
            now,
            time_zone: &self.time_zone,
            mounts: &self.mounts,
            keep_ids: &self.keep_ids,
            held: &self.held,
            bind_sources: &self.bind_sources,
            unreadable_worktrees: &self.unreadable_worktrees,
            protected: &self.protected,
            stop: &self.stop,
        }
    }

    /// Classifies the root as if `days` days passed since the files were
    /// made.
    fn scan(&self, days: i64) -> RootScan {
        classify_root(&self.config.roots[0], &self.inputs(days)).unwrap()
    }

    fn recheck(&self, relative: &str, days: i64) -> Verdict {
        classify_path(
            &self.path(relative),
            &self.config.roots[0],
            &self.inputs(days),
        )
        .unwrap()
    }

    fn key(&self, relative: &str) -> FileKey {
        let meta = fs::symlink_metadata(self.path(relative)).unwrap();
        (meta.dev(), meta.ino())
    }
}

impl RootScan {
    fn automatic_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<_> = self
            .automatic
            .iter()
            .map(|e| e.subject.path.clone().unwrap())
            .collect();
        paths.sort();
        paths
    }

    fn automatic_reason(&self, path: &Path) -> Option<Reason> {
        self.automatic
            .iter()
            .find(|e| e.subject.path.as_deref() == Some(path))
            .map(|e| e.reason)
    }

    fn suggestion(&self, path: &Path) -> Option<(Class, Reason)> {
        self.suggestions
            .iter()
            .find(|s| s.subject.path.as_deref() == Some(path))
            .map(|s| (s.class, s.reason))
    }

    fn kept_reason(&self, path: &Path) -> Option<Reason> {
        self.kept.iter().find(|k| k.path == path).map(|k| k.reason)
    }
}

// Temporary names.

#[test]
fn a_temporary_name_is_removed_after_one_day() {
    let f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/data.bin", b"x");
    assert!(f.scan(0).automatic.is_empty());
    let scan = f.scan(1);
    let entry = &scan.automatic[0];
    assert_eq!(scan.automatic.len(), 1);
    assert_eq!(
        entry.subject.path.as_deref(),
        Some(f.path("tmpk2j4h1x9").as_path())
    );
    assert_eq!(entry.class, Class::Temporary);
    assert_eq!(entry.reason, Reason::TempName);
    assert_eq!(
        entry.action,
        Action::RemoveTree {
            path: f.path("tmpk2j4h1x9"),
            root: f.path("")
        }
    );
    assert!(scan.suggestions.is_empty());
}

#[test]
fn a_name_that_is_almost_temporary_is_only_a_suggestion() {
    let f = fixture(Policy::All);
    f.file("tmpK2J4H1X9/data.bin", b"x");
    f.file("tmp-k2j4h1x9/data.bin", b"x");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    for name in ["tmpK2J4H1X9", "tmp-k2j4h1x9"] {
        assert_eq!(
            scan.suggestion(&f.path(name)),
            Some((Class::Unknown, Reason::SmallUnknown)),
            "{name}"
        );
    }
}

#[test]
fn a_temporary_name_below_the_top_level_is_not_a_proof() {
    let f = fixture(Policy::All);
    f.file("project/tmpk2j4h1x9/data.bin", b"x");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestion(&f.path("project")).is_some());
}

#[test]
fn podman_temporary_directories_are_removed_with_podman_unshare() {
    let f = fixture(Policy::All);
    f.file("buildah-cache-1234/layer", b"x");
    let scan = f.scan(2);
    assert_eq!(
        scan.automatic[0].action,
        Action::PodmanUnshareRm {
            path: f.path("buildah-cache-1234"),
            root: f.path("")
        }
    );
}

#[test]
fn a_temporary_file_is_removed_like_a_directory() {
    let f = fixture(Policy::All);
    f.file("tmpabcd_123", b"x");
    let scan = f.scan(2);
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpabcd_123")]);
}

// Signatures: only the proven directory, after the age limit of its class.

#[test]
fn cargo_output_in_a_project_is_removed_alone_after_the_root_age() {
    let f = fixture(Policy::All);
    f.cargo_target("myapp/target")
        .file("myapp/src/main.rs", b"fn main() {}");
    let young = f.scan(2);
    assert!(young.automatic.is_empty());
    let scan = f.scan(3);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp/target")]);
    assert_eq!(
        scan.automatic_reason(&f.path("myapp/target")),
        Some(Reason::CargoTarget)
    );
    assert!(
        scan.suggestions.is_empty(),
        "the project is younger than the suggestion age"
    );
}

#[test]
fn the_rest_of_an_item_is_a_suggestion_without_the_removed_bytes() {
    let f = fixture(Policy::All);
    f.cargo_target("myapp/target")
        .file("myapp/src/main.rs", b"fn main() {}");
    let scan = f.scan(8);
    let target = &scan.automatic[0];
    let project = scan
        .suggestions
        .iter()
        .find(|s| s.subject.path.as_deref() == Some(f.path("myapp").as_path()))
        .unwrap();
    assert_eq!(
        (project.class, project.reason),
        (Class::Unknown, Reason::SmallUnknown)
    );
    assert_eq!(
        project.subject.bytes + target.subject.bytes,
        scan.scanned_bytes
    );
}

#[test]
fn a_signature_on_the_item_itself_removes_the_item() {
    let f = fixture(Policy::All);
    f.file("myapp-cache/CACHEDIR.TAG", TAG)
        .file("myapp-cache/data", b"x");
    let scan = f.scan(3);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp-cache")]);
    assert_eq!(scan.automatic[0].reason, Reason::CachedirTag);
    assert!(
        scan.automatic[0]
            .evidence
            .as_deref()
            .unwrap()
            .ends_with("myapp-cache/CACHEDIR.TAG")
    );
}

#[test]
fn a_name_pattern_without_a_signature_is_only_a_suggestion() {
    let f = fixture(Policy::All);
    f.file("myapp-target/debug/app", b"x");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.suggestion(&f.path("myapp-target")),
        Some((Class::BuildOutput, Reason::NoSignature))
    );
}

#[test]
fn a_package_cache_uses_its_own_age() {
    let f = fixture(Policy::All);
    f.dir("cargo-home/registry/index/index.crates.io-6f17d22bba15001f")
        .dir("cargo-home/registry/cache")
        .file("cargo-home/credentials.toml", b"x");
    assert!(f.scan(13).automatic.is_empty());
    let scan = f.scan(14);
    assert_eq!(scan.automatic_paths(), vec![f.path("cargo-home/registry")]);
    assert_eq!(scan.automatic[0].reason, Reason::PackageCache);
}

#[test]
fn a_venv_is_removed_and_an_in_place_venv_is_a_suggestion() {
    let f = fixture(Policy::All);
    for name in ["venv-only", "in-place"] {
        f.file(&format!("{name}/pyvenv.cfg"), b"home = /usr/bin\n")
            .dir(&format!("{name}/bin"))
            .dir(&format!("{name}/lib/python3.12"));
    }
    f.file("in-place/train.py", b"print()");
    let scan = f.scan(8);
    assert_eq!(scan.automatic_paths(), vec![f.path("venv-only")]);
    assert_eq!(
        scan.suggestion(&f.path("in-place")),
        Some((Class::BuildOutput, Reason::InPlaceVenv))
    );
}

#[test]
fn a_signature_deeper_than_the_search_depth_is_not_found() {
    let f = fixture(Policy::All);
    f.cargo_target("a/b/c/d/e/target");
    f.cargo_target("x/b/c/d/target");
    let scan = f.scan(30);
    assert_eq!(scan.automatic_paths(), vec![f.path("x/b/c/d/target")]);
}

#[test]
fn a_symbolic_link_to_build_output_is_not_followed() {
    let f = fixture(Policy::All);
    let outside = f.home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("CACHEDIR.TAG"), TAG).unwrap();
    symlink(&outside, f.path("link")).unwrap();
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.suggestion(&f.path("link")),
        Some((Class::Unknown, Reason::SmallUnknown))
    );
    assert!(outside.join("CACHEDIR.TAG").exists());
}

// Model caches: only the cache directory, never its parent.

#[test]
fn a_hugging_face_cache_is_removed_and_not_its_parent() {
    let f = fixture(Policy::All);
    f.file(
        "hf/hub/models--example-org--tiny/snapshots/abc/model.safetensors",
        b"x",
    )
    .dir("hf/hub/models--example-org--tiny/blobs");
    assert!(f.scan(6).automatic.is_empty());
    let scan = f.scan(7);
    let cache = f.path("hf/hub/models--example-org--tiny");
    assert_eq!(scan.automatic_paths(), vec![cache.clone()]);
    assert_eq!(scan.automatic[0].class, Class::ModelCache);
    assert_eq!(
        scan.automatic_reason(&cache),
        Some(Reason::HuggingFaceCache)
    );
}

#[test]
fn a_hauler_store_next_to_its_manifest_is_removed() {
    let f = fixture(Policy::All);
    f.file("bundle/store/oci-layout", b"{}")
        .file("bundle/store/index.json", b"{}")
        .file("bundle/store/blobs/sha256/aa", &[1u8; 10_000])
        .file(
            "bundle/hauler-manifest.yaml",
            b"apiVersion: content.hauler.cattle.io/v1\nkind: Files\n",
        );
    let scan = f.scan(7);
    assert_eq!(scan.automatic_paths(), vec![f.path("bundle/store")]);
    assert_eq!(scan.automatic[0].reason, Reason::HaulerStore);
}

#[test]
fn model_files_outside_a_cache_are_a_suggestion() {
    let f = fixture(Policy::All);
    f.file("models/llama/model-q4.gguf", b"x");
    f.file("single.safetensors", b"x");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    for name in ["models", "single.safetensors"] {
        assert_eq!(
            scan.suggestion(&f.path(name)),
            Some((Class::ModelFiles, Reason::ModelFilesOutsideCache)),
            "{name}"
        );
    }
}

// Keep rules, also the process and container checks.

#[test]
fn a_keep_file_at_the_top_keeps_the_item_and_its_build_output() {
    let f = fixture(Policy::All);
    f.cargo_target("myapp/target").file("myapp/.keep", b"");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestions.is_empty());
    assert_eq!(scan.kept_reason(&f.path("myapp")), Some(Reason::KeepFile));
}

#[test]
fn a_keep_file_at_a_lower_level_does_not_count() {
    let f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/sub/.keep", b"");
    let scan = f.scan(2);
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpk2j4h1x9")]);
}

#[test]
fn keep_until_keeps_the_item_to_the_end_of_the_date() {
    let f = fixture(Policy::All);
    let now = Timestamp::now() + SignedDuration::from_hours(24 * 2);
    let today = TimeZone::UTC.to_datetime(now).date();
    let yesterday = today.yesterday().unwrap();
    f.file("tmpaaaaaaaa/.keep-until", format!("{today}\n").as_bytes());
    f.file(
        "tmpbbbbbbbb/.keep-until",
        format!("{yesterday}\n").as_bytes(),
    );
    f.file("tmpcccccccc/.keep-until", b"next week\n");
    let scan = f.scan(2);
    assert_eq!(
        scan.kept_reason(&f.path("tmpaaaaaaaa")),
        Some(Reason::KeepUntil)
    );
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpbbbbbbbb")]);
    assert_eq!(
        scan.kept_reason(&f.path("tmpcccccccc")),
        Some(Reason::KeepUntil),
        "a date that cannot be read keeps the item"
    );
}

#[test]
fn keep_until_ends_at_the_end_of_the_date_in_the_local_time_zone() {
    let mut f = fixture(Policy::All);
    let now = Timestamp::now() + SignedDuration::from_hours(24 * 2);
    // A time zone west of UTC where the local date is one day before the
    // UTC date.
    let hours_west = TimeZone::UTC.to_datetime(now).hour() + 1;
    f.time_zone = TimeZone::fixed(jiff::tz::Offset::from_hours(-hours_west).unwrap());
    let today = f.time_zone.to_datetime(now).date();
    assert_eq!(
        today,
        TimeZone::UTC.to_datetime(now).date().yesterday().unwrap()
    );
    f.file("tmpaaaaaaaa/.keep-until", format!("{today}\n").as_bytes());
    let yesterday = today.yesterday().unwrap();
    f.file(
        "tmpbbbbbbbb/.keep-until",
        format!("{yesterday}\n").as_bytes(),
    );
    let scan = classify_root(&f.config.roots[0], &f.inputs_at(now)).unwrap();
    assert_eq!(
        scan.kept_reason(&f.path("tmpaaaaaaaa")),
        Some(Reason::KeepUntil)
    );
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpbbbbbbbb")]);
}

#[test]
fn an_exception_keeps_matching_items_and_all_below_them() {
    let mut f = fixture(Policy::All);
    f.config.exceptions = vec![
        "~/tmp/data-*".to_owned(),
        "~/tmp/web/node_modules".to_owned(),
    ];
    f.file("data-1/tmpk2j4h1x9/x", b"x");
    f.file("tmpk2j4h1x9/x", b"x");
    f.file("web/node_modules/.package-lock.json", b"{}");
    f.file("web/node_modules/left-pad/index.js", b"x");
    f.file("api/node_modules/.package-lock.json", b"{}");
    let scan = f.scan(8);
    assert_eq!(scan.kept_reason(&f.path("data-1")), Some(Reason::Exception));
    assert_eq!(
        scan.kept_reason(&f.path("web/node_modules")),
        Some(Reason::Exception)
    );
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("api/node_modules"), f.path("tmpk2j4h1x9")]
    );
}

#[test]
fn an_exception_below_an_item_stops_each_removal_that_holds_it() {
    let mut f = fixture(Policy::All);
    f.config.exceptions = vec![
        "~/tmp/*/fixtures".to_owned(),
        "~/tmp/**/keep-me.txt".to_owned(),
    ];
    // A temporary name and a signature are no proof for a directory that
    // holds an excepted path.
    f.file("tmpk2j4h1x9/fixtures/data.json", b"{}");
    f.cargo_target("lib/target");
    f.file("lib/target/debug/deep/keep-me.txt", b"x");
    // The item suggestion has no action, also for a standing remove rule,
    // but the build output beside the excepted path goes.
    f.file("notes/fixtures/case.txt", b"x")
        .cargo_target("notes/target");
    standing_remove(&mut f, Class::Unknown, Reason::SmallUnknown);
    f.file("tmpaaaaaaaa/x", b"x");
    let scan = f.scan(30);
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("notes/target"), f.path("tmpaaaaaaaa")]
    );
    assert_eq!(
        scan.kept_reason(&f.path("tmpk2j4h1x9")),
        Some(Reason::Exception)
    );
    assert_eq!(
        scan.kept_reason(&f.path("lib/target")),
        Some(Reason::Exception)
    );
    for item in ["notes", "lib"] {
        let found = scan
            .suggestions
            .iter()
            .find(|s| s.subject.path.as_deref() == Some(&f.path(item)))
            .unwrap_or_else(|| panic!("{item} is a suggestion: {:#?}", scan.suggestions));
        assert_eq!(found.action, None, "{item}");
        assert!(
            found.hint.as_deref().unwrap().contains("exception"),
            "{item}"
        );
    }
    let Verdict::Kept(kept) = f.recheck("tmpk2j4h1x9", 30) else {
        panic!("the check before a removal keeps it too");
    };
    assert_eq!(kept.reason, Reason::Exception);
}

#[test]
fn an_exception_below_a_worktree_keeps_the_worktree() {
    for policy in [Policy::All, Policy::Worktrees] {
        let mut f = fixture(policy);
        f.config.exceptions = vec!["~/tmp/**/fixtures".to_owned()];
        let worktree = if policy == Policy::All {
            "feature-a"
        } else {
            "myapp/feature-a"
        };
        linked_worktree(&f, "myapp/main", worktree);
        f.file(&format!("{worktree}/tests/fixtures/case.txt"), b"x")
            .cargo_target(&format!("{worktree}/target"));
        let scan = f.scan(30);
        assert!(scan.worktrees.is_empty(), "{policy:?}");
        assert_eq!(
            scan.kept_reason(&f.path(worktree)),
            Some(Reason::Exception),
            "{policy:?}"
        );
        assert!(
            scan.automatic_paths()
                .contains(&f.path(&format!("{worktree}/target"))),
            "{policy:?}"
        );
    }
}

#[test]
fn an_exception_for_a_directory_also_keeps_the_directory_itself() {
    let mut f = fixture(Policy::All);
    f.config.exceptions = vec![
        "~/tmp/tmpaaaaaaaa/".to_owned(),
        "~/tmp/tmpbbbbbbbb/**".to_owned(),
        "~/tmp/tmpcccccccc/**/".to_owned(),
    ];
    for name in ["tmpaaaaaaaa", "tmpbbbbbbbb", "tmpcccccccc", "tmpdddddddd"] {
        f.file(&format!("{name}/x"), b"x");
    }
    let scan = f.scan(2);
    for name in ["tmpaaaaaaaa", "tmpbbbbbbbb", "tmpcccccccc"] {
        assert_eq!(
            scan.kept_reason(&f.path(name)),
            Some(Reason::Exception),
            "{name}"
        );
    }
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpdddddddd")]);
}

#[test]
fn a_keep_decision_keeps_the_item_with_that_id() {
    let mut f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/x", b"x");
    let id = f.scan(2).automatic[0].subject.id.clone();
    f.keep_ids.insert(id);
    let scan = f.scan(2);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.kept_reason(&f.path("tmpk2j4h1x9")),
        Some(Reason::KeepDecision)
    );
}

impl Fixture {
    /// Keeps the directory at `relative` with a keep decision.
    fn keep_decision(&mut self, relative: &str) {
        let (device, inode) = self.key(relative);
        let id = ItemId::for_path(&self.path(relative), device, inode);
        self.keep_ids.insert(id);
    }
}

impl Fixture {
    fn venv(&self, relative: &str) -> &Self {
        self.file(&format!("{relative}/pyvenv.cfg"), b"home = /usr/bin\n")
            .dir(&format!("{relative}/bin"))
            .dir(&format!("{relative}/lib/python3.12"))
    }

    /// The text of an item suggestion that holds a kept directory.
    fn kept_hint(&self, relative: &str) -> String {
        format!(
            "a keep decision keeps {}, thus harava does not remove the item that holds it",
            self.paths.display(&self.path(relative))
        )
    }
}

#[test]
fn a_keep_decision_below_an_item_keeps_the_item() {
    let mut f = fixture(Policy::All);
    f.cargo_target("tmpk2j4h1x9/target");
    f.venv("tmpaaaaaaaa/.venv");
    let scan = f.scan(30);
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("tmpaaaaaaaa"), f.path("tmpk2j4h1x9")]
    );

    f.keep_decision("tmpk2j4h1x9/target");
    f.keep_decision("tmpaaaaaaaa/.venv");
    // The venv loses its signature: a file that a venv does not have.
    f.file("tmpaaaaaaaa/.venv/LICENSE", b"x");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty(), "{:#?}", scan.automatic);
    for item in ["tmpk2j4h1x9", "tmpaaaaaaaa"] {
        assert_eq!(
            scan.kept_reason(&f.path(item)),
            Some(Reason::KeepDecision),
            "{item}"
        );
    }
    let Verdict::Kept(kept) = f.recheck("tmpk2j4h1x9", 30) else {
        panic!("the check before a removal keeps it too");
    };
    assert_eq!(kept.reason, Reason::KeepDecision);
}

#[test]
fn a_directory_with_a_new_proof_that_holds_a_kept_directory_is_kept() {
    for policy in [Policy::All, Policy::BuildOutput] {
        let mut f = fixture(policy);
        f.file("proj/README.md", b"x").cargo_target("proj/a/target");
        f.keep_decision("proj/a/target");
        f.file("proj/a/CACHEDIR.TAG", TAG);
        let scan = f.scan(30);
        assert!(
            scan.automatic.is_empty(),
            "{policy:?}: {:#?}",
            scan.automatic
        );
        assert_eq!(
            scan.kept_reason(&f.path("proj/a")),
            Some(Reason::KeepDecision),
            "{policy:?}"
        );
    }
}

#[test]
fn an_item_suggestion_that_holds_a_kept_directory_has_no_action() {
    for policy in [Policy::All, Policy::SuggestOnly] {
        let mut f = fixture(policy);
        f.file("notes/todo.txt", b"x").cargo_target("notes/target");
        // A standing remove rule does not remove it either.
        standing_remove(&mut f, Class::Unknown, Reason::SmallUnknown);
        f.keep_decision("notes/target");
        let scan = f.scan(30);
        assert!(
            scan.automatic.is_empty(),
            "{policy:?}: {:#?}",
            scan.automatic
        );
        let found = scan
            .suggestions
            .iter()
            .find(|s| s.subject.path.as_deref() == Some(&f.path("notes")))
            .unwrap_or_else(|| panic!("{policy:?}: {:#?}", scan.suggestions));
        assert_eq!(found.action, None, "{policy:?}");
        assert_eq!(found.hint, Some(f.kept_hint("notes/target")), "{policy:?}");
    }
}

#[test]
fn a_keep_decision_below_a_worktree_keeps_the_worktree() {
    for policy in [Policy::All, Policy::Worktrees] {
        let worktree = if policy == Policy::All {
            "feature-a"
        } else {
            "myapp/feature-a"
        };
        // A target, a venv that loses its signature, and a model cache that
        // the policy `worktrees` does not examine.
        for kept in ["target", ".venv", "models--org--m"] {
            let mut f = fixture(policy);
            linked_worktree(&f, "myapp/main", worktree);
            f.cargo_target(&format!("{worktree}/target"))
                .cargo_target(&format!("{worktree}/tool/target"))
                .venv(&format!("{worktree}/.venv"))
                .dir(&format!("{worktree}/models--org--m/snapshots/abc"));
            assert_eq!(f.scan(30).worktrees.len(), 1, "{policy:?} {kept}");

            f.keep_decision(&format!("{worktree}/{kept}"));
            f.file(&format!("{worktree}/.venv/LICENSE"), b"x");
            let scan = f.scan(30);
            assert!(scan.worktrees.is_empty(), "{policy:?} {kept}");
            assert_eq!(
                scan.kept_reason(&f.path(worktree)),
                Some(Reason::KeepDecision),
                "{policy:?} {kept}"
            );
            assert!(
                scan.automatic_paths()
                    .contains(&f.path(&format!("{worktree}/tool/target"))),
                "{policy:?} {kept}: the other build output goes"
            );
        }
    }
}

#[test]
fn the_protected_prefix_keeps_the_item() {
    let f = fixture(Policy::All);
    f.file("claude-1234/x", b"x");
    let scan = f.scan(30);
    assert_eq!(
        scan.kept_reason(&f.path("claude-1234")),
        Some(Reason::ProtectedName)
    );
    assert!(scan.suggestions.is_empty());
}

#[test]
fn a_live_process_keeps_the_item_it_uses() {
    let mut f = fixture(Policy::All);
    f.file("tmpaaaaaaaa/work/file", b"x");
    f.file("tmpbbbbbbbb/work/file", b"x");
    let proc_root = f.home.join("proc");
    fs::create_dir_all(proc_root.join("42/fd")).unwrap();
    symlink(f.path("tmpaaaaaaaa/work"), proc_root.join("42/cwd")).unwrap();
    f.held = held_files(&proc_root);
    let scan = f.scan(2);
    assert_eq!(
        scan.kept_reason(&f.path("tmpaaaaaaaa")),
        Some(Reason::LiveProcess)
    );
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpbbbbbbbb")]);
}

#[test]
fn unknown_processes_make_each_removal_a_suggestion() {
    let mut f = fixture(Policy::All);
    f.file("tmpaaaaaaaa/x", b"x");
    f.cargo_target("myapp/target");
    f.file("myapp-run1/notes.txt", b"x");
    f.config.standing_rules.push(StandingRule::new(
        Decision::Remove,
        f.path(""),
        Class::Unknown,
        Reason::SmallUnknown,
        Timestamp::now(),
    ));
    assert_eq!(f.scan(30).automatic.len(), 4);
    f.held = held_files(&f.home.join("no-proc"));
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    for (path, class) in [
        ("tmpaaaaaaaa", Class::Temporary),
        ("myapp/target", Class::BuildOutput),
        ("myapp", Class::Unknown),
        ("myapp-run1", Class::Unknown),
    ] {
        let found = scan
            .suggestions
            .iter()
            .find(|s| s.subject.path.as_deref() == Some(f.path(path).as_path()))
            .unwrap_or_else(|| panic!("{path} is a suggestion"));
        assert_eq!(
            (found.class, found.reason),
            (class, Reason::ProcessesUnknown)
        );
        assert!(found.action.is_some(), "{path}");
        assert!(found.hint.as_deref().unwrap().contains("no-proc"), "{path}");
        assert!(!found.group_decision, "{path}");
    }
    assert!(matches!(
        f.recheck("tmpaaaaaaaa", 30),
        Verdict::Suggestion(_)
    ));
}

#[test]
fn a_container_bind_mount_keeps_the_items_that_it_touches() {
    let mut f = fixture(Policy::All);
    f.file("tmpaaaaaaaa/data/x", b"x");
    f.file("tmpbbbbbbbb/x", b"x");
    f.file("tmpcccccccc/x", b"x");
    f.bind_sources = vec![f.path("tmpaaaaaaaa/data"), f.path("tmpbbbbbbbb")];
    let scan = f.scan(2);
    for name in ["tmpaaaaaaaa", "tmpbbbbbbbb"] {
        assert_eq!(
            scan.kept_reason(&f.path(name)),
            Some(Reason::ContainerMount),
            "{name}"
        );
    }
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpcccccccc")]);
}

// Suggestion conditions.

#[test]
fn an_unknown_item_is_suggested_after_seven_days_with_its_size_class() {
    let mut f = fixture(Policy::All);
    f.config.unknown_size_limit = ByteSize(50_000);
    f.file("small/notes.txt", b"x");
    f.file("large/blob.bin", &[1u8; 60_000]);
    assert!(f.scan(6).suggestions.is_empty());
    let scan = f.scan(7);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.suggestion(&f.path("small")),
        Some((Class::Unknown, Reason::SmallUnknown))
    );
    assert_eq!(
        scan.suggestion(&f.path("large")),
        Some((Class::Unknown, Reason::LargeUnknown))
    );
    let small = scan
        .suggestions
        .iter()
        .find(|s| s.subject.name == "small")
        .unwrap();
    assert_eq!(
        small.action,
        Some(Action::RemoveTree {
            path: f.path("small"),
            root: f.path("")
        })
    );
    assert_eq!(small.age_days, Some(7));
}

const NETWORK_REMOTE: &str =
    "[remote \"origin\"]\n\turl = https://github.com/example-org/myapp.git\n";

#[test]
fn git_repositories_are_suggested_by_their_remotes() {
    let f = fixture(Policy::All);
    f.git_repo("no-remote", "[core]\n\tbare = false\n");
    f.git_repo(
        "local-remote",
        "[remote \"origin\"]\n\turl = /srv/backup/myapp.git\n",
    );
    f.git_repo("clone", NETWORK_REMOTE);
    f.file("clone/run.log", b"x");
    let scan = f.scan(30);
    assert_eq!(
        scan.suggestion(&f.path("no-remote")),
        Some((Class::GitRepository, Reason::NoRemote))
    );
    assert_eq!(
        scan.suggestion(&f.path("local-remote")),
        Some((Class::GitRepository, Reason::LocalRemote))
    );
    assert_eq!(
        scan.suggestion(&f.path("clone")),
        Some((Class::GitRepository, Reason::GitRepository)),
        "a network remote does not tell that all work is pushed"
    );
}

#[test]
fn a_main_repository_of_linked_worktrees_is_never_automatic() {
    let f = fixture(Policy::All);
    f.git_repo("tmpk2j4h1x9", NETWORK_REMOTE);
    f.file("tmpk2j4h1x9/.git/worktrees/feature/HEAD", b"x");
    f.cargo_target("tmpk2j4h1x9/target");
    // A signature on the item, with the main repository next to it and
    // lower down.
    f.file("proj/CACHEDIR.TAG", TAG);
    f.git_repo("proj/repo", NETWORK_REMOTE);
    f.file("proj/repo/.git/worktrees/feature/HEAD", b"x");
    f.file("deep/CACHEDIR.TAG", TAG);
    f.git_repo("deep/src/myapp", NETWORK_REMOTE);
    f.file("deep/src/myapp/.git/worktrees/feature/HEAD", b"x");
    let scan = f.scan(30);
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("tmpk2j4h1x9/target")],
        "only the build output next to the repository"
    );
    for name in ["tmpk2j4h1x9", "proj", "deep"] {
        assert_eq!(
            scan.suggestion(&f.path(name)),
            Some((Class::GitRepository, Reason::MainRepository)),
            "{name}"
        );
    }
}

#[test]
fn a_git_repository_below_a_signature_makes_the_proof_a_suggestion() {
    let f = fixture(Policy::All);
    f.file("web/node_modules/.package-lock.json", b"{}")
        .file("web/node_modules/left-pad/index.js", b"x");
    f.git_repo("web/node_modules/@scope/patched-dep", NETWORK_REMOTE);
    f.file("api/node_modules/.package-lock.json", b"{}");
    f.file("api/package.json", b"{}");
    let scan = f.scan(30);
    assert_eq!(scan.automatic_paths(), vec![f.path("api/node_modules")]);
    let node_modules = f.path("web/node_modules");
    assert_eq!(
        scan.suggestion(&node_modules),
        Some((Class::GitRepository, Reason::GitRepository))
    );
    assert_eq!(
        scan.suggestion(&f.path("web")),
        Some((Class::GitRepository, Reason::GitRepository))
    );
    assert!(matches!(
        f.recheck("web/node_modules", 30),
        Verdict::Suggestion(_)
    ));
}

#[test]
fn a_git_repository_deep_below_a_signature_is_found() {
    let f = fixture(Policy::All);
    // The signature is at the deepest level of the search, and the
    // repository is four levels below it.
    f.file("a/b/c/d/cache/CACHEDIR.TAG", TAG);
    f.git_repo("a/b/c/d/cache/e/f/g/repo", "[core]\n");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.suggestion(&f.path("a/b/c/d/cache")),
        Some((Class::GitRepository, Reason::NoRemote))
    );
}

#[test]
fn a_temporary_name_with_a_repository_in_it_is_a_suggestion() {
    let f = fixture(Policy::All);
    f.git_repo("tmpab12cd34", NETWORK_REMOTE);
    f.file("tmpbare0001/mirror.git/HEAD", b"ref: refs/heads/main\n")
        .file("tmpbare0001/mirror.git/config", b"[core]\n\tbare = true\n")
        .dir("tmpbare0001/mirror.git/objects")
        .dir("tmpbare0001/mirror.git/refs");
    f.file("tmpwork0001/run.log", b"x")
        .file("tmpwork0001/setup.sh", b"x");
    let scan = f.scan(30);
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpwork0001")]);
    assert_eq!(
        scan.suggestion(&f.path("tmpab12cd34")),
        Some((Class::GitRepository, Reason::GitRepository))
    );
    assert_eq!(
        scan.suggestion(&f.path("tmpbare0001")),
        Some((Class::GitRepository, Reason::NoRemote))
    );
}

#[test]
fn a_temporary_item_with_a_linked_worktree_in_it_is_a_suggestion_with_no_action() {
    let f = fixture(Policy::All);
    linked_worktree(&f, "myapp", "tmpab12cd34/feature");
    f.file("tmpab12cd34/feature/notes.txt", b"not committed");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    let item = scan
        .suggestions
        .iter()
        .find(|s| s.subject.path.as_deref() == Some(f.path("tmpab12cd34").as_path()))
        .unwrap();
    assert_eq!(
        (item.class, item.reason),
        (Class::GitRepository, Reason::LinkedWorktree)
    );
    assert_eq!(item.action, None);
    assert!(
        item.hint
            .as_deref()
            .unwrap()
            .contains("git worktree remove")
    );
    assert!(!item.group_decision);
}

#[test]
fn a_linked_worktree_never_gets_a_remove_tree_action() {
    let f = fixture(Policy::SuggestOnly);
    linked_worktree(&f, "myapp", "myapp-feature");
    linked_worktree(&f, "other", "proj/feature");
    let scan = f.scan(30);
    for name in ["myapp-feature", "proj"] {
        let found = scan
            .suggestions
            .iter()
            .find(|s| s.subject.path.as_deref() == Some(f.path(name).as_path()))
            .unwrap_or_else(|| panic!("{name} is a suggestion"));
        assert_eq!(found.reason, Reason::LinkedWorktree, "{name}");
        assert_eq!(found.action, None, "{name}");
        assert!(found.hint.is_some(), "{name}");
    }
}

#[test]
fn a_build_output_root_keeps_build_output_with_a_repository_in_it() {
    let f = fixture(Policy::BuildOutput);
    f.file("myapp/node_modules/.package-lock.json", b"{}");
    f.git_repo("myapp/node_modules/@scope/dep", NETWORK_REMOTE);
    f.file("cache/CACHEDIR.TAG", TAG);
    f.git_repo("cache/a/b/repo", NETWORK_REMOTE);
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    for path in ["myapp/node_modules", "cache"] {
        assert_eq!(
            scan.suggestion(&f.path(path)),
            Some((Class::GitRepository, Reason::GitRepository)),
            "{path}"
        );
    }
    assert!(scan.suggestion(&f.path("myapp")).is_none());
}

#[test]
fn a_worktrees_root_keeps_build_output_with_a_repository_in_it() {
    let f = fixture(Policy::Worktrees);
    linked_worktree(&f, "myapp/main", "myapp/feature-a");
    f.file("myapp/feature-a/node_modules/.package-lock.json", b"{}");
    f.git_repo("myapp/feature-a/node_modules/@scope/dep", "[core]\n");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    assert_eq!(
        scan.suggestion(&f.path("myapp/feature-a/node_modules")),
        Some((Class::GitRepository, Reason::NoRemote))
    );
    assert_eq!(scan.worktrees.len(), 1);
}

#[test]
fn similar_suggestions_form_one_group() {
    let f = fixture(Policy::All);
    f.file("myapp-run1/notes.txt", b"x");
    f.file("myapp-run2/notes.txt", b"x");
    let scan = f.scan(8);
    let rows = group_suggestions(scan.suggestions, Timestamp::now());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, SuggestionKind::Group);
    assert_eq!(rows[0].subject.name, "myapp-run*");
    assert_eq!(rows[0].subject.path.as_deref(), Some(f.path("").as_path()));
}

#[test]
fn an_unreadable_part_makes_the_age_unknown() {
    let f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/locked/x", b"x");
    let locked = f.path("tmpk2j4h1x9/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = fs::read_dir(&locked).is_ok();
    let scan = f.scan(8);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable_anyway {
        return; // root can read the directory: nothing to test
    }
    assert!(scan.automatic.is_empty());
    let suggestion = &scan.suggestions[0];
    assert_eq!(
        (suggestion.class, suggestion.reason),
        (Class::Temporary, Reason::AgeUnknown)
    );
    assert_eq!(suggestion.age_days, None);
}

// Standing rules.

#[test]
fn a_standing_remove_rule_removes_similar_items_after_the_class_age() {
    let mut f = fixture(Policy::All);
    f.file("myapp-run3/notes.txt", b"x");
    f.file("other/notes.txt", b"x").file("other/run.log", b"x");
    f.config.standing_rules.push(StandingRule::new(
        Decision::Remove,
        f.path(""),
        Class::Unknown,
        Reason::SmallUnknown,
        Timestamp::now(),
    ));
    let before = f.scan(13);
    assert!(before.automatic.is_empty());
    assert!(before.suggestion(&f.path("myapp-run3")).is_some());
    let scan = f.scan(14);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp-run3")]);
    assert_eq!(scan.automatic[0].reason, Reason::StandingRemove);
    assert_eq!(scan.automatic[0].class, Class::Unknown);
    assert_eq!(
        scan.suggestion(&f.path("other")),
        Some((Class::WorkFiles, Reason::WorkFiles)),
        "another reason is not similar"
    );
}

#[test]
fn a_standing_remove_rule_never_removes_a_git_repository() {
    let mut f = fixture(Policy::All);
    f.git_repo("clone", NETWORK_REMOTE);
    f.git_repo("no-remote", "[core]\n");
    linked_worktree(&f, "myapp", "proj/feature");
    for (class, reason) in [
        (Class::Unknown, Reason::SmallUnknown),
        (Class::GitRepository, Reason::GitRepository),
        (Class::GitRepository, Reason::NoRemote),
        (Class::GitRepository, Reason::LinkedWorktree),
        (Class::GitRepository, Reason::MainRepository),
    ] {
        f.config.standing_rules.push(StandingRule::new(
            Decision::Remove,
            f.path(""),
            class,
            reason,
            Timestamp::now(),
        ));
    }
    let scan = f.scan(60);
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    let reasons: Vec<_> = ["clone", "no-remote", "proj", "myapp"]
        .into_iter()
        .map(|name| scan.suggestion(&f.path(name)))
        .collect();
    assert_eq!(
        reasons,
        [
            Some((Class::GitRepository, Reason::GitRepository)),
            Some((Class::GitRepository, Reason::NoRemote)),
            Some((Class::GitRepository, Reason::LinkedWorktree)),
            Some((Class::GitRepository, Reason::MainRepository)),
        ]
    );
}

#[test]
fn a_standing_keep_rule_keeps_similar_items_and_their_build_output() {
    let mut f = fixture(Policy::All);
    f.cargo_target("myapp/target").file("myapp/notes.txt", b"x");
    f.config.standing_rules.push(StandingRule::new(
        Decision::Keep,
        f.path(""),
        Class::Unknown,
        Reason::SmallUnknown,
        Timestamp::now(),
    ));
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestions.is_empty());
    assert_eq!(
        scan.kept_reason(&f.path("myapp")),
        Some(Reason::StandingKeep)
    );
}

// Root policies.

#[test]
fn a_build_output_root_removes_only_build_output_and_suggests_nothing() {
    let f = fixture(Policy::BuildOutput);
    f.file("tmpk2j4h1x9/x", b"x");
    f.cargo_target("myapp/target")
        .file("myapp/src/main.rs", b"x");
    f.dir("hf/models--example-org--tiny/snapshots");
    assert!(f.scan(6).automatic.is_empty());
    let scan = f.scan(30);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp/target")]);
    assert!(scan.suggestions.is_empty());
}

#[test]
fn a_suggest_only_root_removes_nothing() {
    let f = fixture(Policy::SuggestOnly);
    f.file("tmpk2j4h1x9/x", b"x");
    f.file("cache/CACHEDIR.TAG", TAG);
    f.cargo_target("myapp/target");
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.suggestion(&f.path("tmpk2j4h1x9")),
        Some((Class::Temporary, Reason::Old))
    );
    assert_eq!(
        scan.suggestion(&f.path("cache")),
        Some((Class::BuildOutput, Reason::Old))
    );
    assert_eq!(
        scan.suggestion(&f.path("myapp")),
        Some((Class::Unknown, Reason::SmallUnknown))
    );
}

fn standing_remove(f: &mut Fixture, class: Class, reason: Reason) {
    f.config.standing_rules.push(StandingRule::new(
        Decision::Remove,
        f.path(""),
        class,
        reason,
        Timestamp::now(),
    ));
}

#[test]
fn a_standing_remove_rule_never_removes_an_item_with_an_unknown_age() {
    let mut f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/locked/x", b"x");
    f.file("notes/locked/x", b"x");
    standing_remove(&mut f, Class::Temporary, Reason::AgeUnknown);
    standing_remove(&mut f, Class::Unknown, Reason::SmallUnknown);
    let locked = [f.path("tmpk2j4h1x9/locked"), f.path("notes/locked")];
    for dir in &locked {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let readable_anyway = fs::read_dir(&locked[0]).is_ok();
    let scan = f.scan(60);
    for dir in &locked {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    if readable_anyway {
        return; // root can read the directory: nothing to test
    }
    assert!(scan.automatic.is_empty(), "{:?}", scan.automatic);
    assert_eq!(
        scan.suggestion(&f.path("tmpk2j4h1x9")),
        Some((Class::Temporary, Reason::AgeUnknown))
    );
    assert_eq!(
        scan.suggestion(&f.path("notes")),
        Some((Class::Unknown, Reason::SmallUnknown))
    );
}

#[test]
fn a_standing_remove_rule_for_build_output_uses_the_build_output_age() {
    let mut f = fixture(Policy::All);
    f.file("myapp-target/debug/app", b"x");
    standing_remove(&mut f, Class::BuildOutput, Reason::NoSignature);
    let young = f.scan(2);
    assert!(young.automatic.is_empty());
    assert!(young.suggestions.is_empty(), "too new for a suggestion");
    let scan = f.scan(3);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp-target")]);
    assert_eq!(scan.automatic[0].reason, Reason::StandingRemove);
}

#[test]
fn the_age_limit_of_a_standing_remove_rule_follows_the_class() {
    let mut f = fixture(Policy::All);
    f.config.roots[0].build_output_age_days = Some(5);
    let inputs = f.inputs(0);
    let scanner = Scanner::new(&f.config.roots[0], &inputs).unwrap().unwrap();
    let ages = &f.config.age_days;
    for (class, days) in [
        (Class::Temporary, ages.temporary),
        (Class::BuildOutput, 5),
        (Class::ModelCache, ages.model_cache),
        (Class::Unknown, ages.unknown),
        (Class::WorkFiles, ages.unknown),
    ] {
        assert_eq!(scanner.class_age_limit(class), days, "{class:?}");
    }
    assert_eq!((ages.temporary, ages.model_cache, ages.unknown), (1, 7, 14));
}

#[test]
fn a_standing_remove_rule_does_not_remove_in_a_suggest_only_root() {
    let mut f = fixture(Policy::SuggestOnly);
    f.file("notes/x.txt", b"x");
    f.config.standing_rules.push(StandingRule::new(
        Decision::Remove,
        f.path(""),
        Class::Unknown,
        Reason::SmallUnknown,
        Timestamp::now(),
    ));
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestion(&f.path("notes")).is_some());
}

// Worktrees (ADR 0004).

fn linked_worktree(f: &Fixture, main: &str, worktree: &str) {
    f.git_repo(
        main,
        "[remote \"origin\"]\n\turl = https://github.com/example-org/myapp.git\n",
    );
    let name = Path::new(worktree).file_name().unwrap().to_str().unwrap();
    let gitdir = f.path(main).join(".git/worktrees").join(name);
    fs::create_dir_all(&gitdir).unwrap();
    fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    f.file(
        &format!("{worktree}/.git"),
        format!("gitdir: {}\n", gitdir.display()).as_bytes(),
    )
    .file(&format!("{worktree}/src/main.rs"), b"fn main() {}");
}

#[test]
fn a_worktrees_root_gives_worktrees_and_their_build_output() {
    let f = fixture(Policy::Worktrees);
    linked_worktree(&f, "myapp/main", "myapp/feature-a");
    f.cargo_target("myapp/feature-a/target");
    f.cargo_target("myapp/main/target");
    f.file("loose/tmpk2j4h1x9/x", b"x");
    assert!(f.scan(6).automatic.is_empty());
    let scan = f.scan(7);
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("myapp/feature-a/target")]
    );
    assert_eq!(scan.worktrees.len(), 1);
    let worktree = &scan.worktrees[0];
    assert_eq!(worktree.item.path, f.path("myapp/feature-a"));
    assert_eq!(
        worktree.gitdir,
        f.path("myapp/main/.git/worktrees/feature-a")
    );
    assert!(
        worktree.item.bytes > 20_000,
        "the worktree includes its target"
    );
    assert!(scan.suggestions.is_empty());
    assert!(scan.scanned_bytes > worktree.item.bytes);
}

#[test]
fn a_keep_file_or_a_process_in_one_worktree_keeps_only_that_worktree() {
    let mut f = fixture(Policy::Worktrees);
    linked_worktree(&f, "myapp/main", "myapp/feature-a");
    linked_worktree(&f, "myapp/main", "myapp/feature-b");
    linked_worktree(&f, "myapp/main", "myapp/feature-c");
    f.file("myapp/feature-a/.keep", b"");
    f.cargo_target("myapp/feature-a/target");
    f.held.insert(f.key("myapp/feature-b"));
    let scan = f.scan(8);
    assert!(scan.automatic.is_empty());
    assert_eq!(
        scan.kept_reason(&f.path("myapp/feature-a")),
        Some(Reason::KeepFile)
    );
    assert_eq!(
        scan.kept_reason(&f.path("myapp/feature-b")),
        Some(Reason::LiveProcess)
    );
    let paths: Vec<_> = scan.worktrees.iter().map(|w| w.item.path.clone()).collect();
    assert_eq!(paths, vec![f.path("myapp/feature-c")]);
}

#[test]
fn a_worktree_at_the_top_of_an_all_root_is_a_candidate() {
    let f = fixture(Policy::All);
    linked_worktree(&f, "myapp", "myapp-feature");
    f.cargo_target("myapp-feature/target");
    let scan = f.scan(30);
    let paths: Vec<_> = scan.worktrees.iter().map(|w| w.item.path.clone()).collect();
    assert_eq!(paths, vec![f.path("myapp-feature")]);
    assert_eq!(scan.automatic_paths(), vec![f.path("myapp-feature/target")]);
    assert_eq!(
        scan.suggestion(&f.path("myapp")),
        Some((Class::GitRepository, Reason::MainRepository))
    );
    assert!(scan.suggestion(&f.path("myapp-feature")).is_none());
}

#[test]
fn a_worktree_that_the_worktree_module_cannot_read_gets_the_item_rules() {
    let mut f = fixture(Policy::All);
    linked_worktree(&f, "myapp", "tmpk2j4h1x9");
    f.cargo_target("tmpk2j4h1x9/target");
    f.unreadable_worktrees.insert(f.path("tmpk2j4h1x9"));
    let scan = f.scan(30);
    assert!(scan.worktrees.is_empty());
    // The temporary name is not a proof for a worktree. It is a suggestion
    // that only git removes, and the build output in it goes as usual.
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpk2j4h1x9/target")]);
    assert_eq!(
        scan.suggestion(&f.path("tmpk2j4h1x9")),
        Some((Class::GitRepository, Reason::LinkedWorktree))
    );
    let Verdict::Suggestion(found) = f.recheck("tmpk2j4h1x9", 30) else {
        panic!("the worktree is a suggestion");
    };
    assert_eq!(found.action, None);
    assert!(found.hint.unwrap().contains("git worktree remove"));
}

#[test]
fn an_unreadable_worktree_in_a_worktrees_root_keeps_only_its_build_output() {
    let mut f = fixture(Policy::Worktrees);
    linked_worktree(&f, "myapp/main", "myapp/feature-a");
    f.cargo_target("myapp/feature-a/target");
    f.unreadable_worktrees.insert(f.path("myapp/feature-a"));
    let scan = f.scan(30);
    assert!(scan.worktrees.is_empty());
    assert!(scan.suggestions.is_empty());
    assert_eq!(
        scan.automatic_paths(),
        vec![f.path("myapp/feature-a/target")]
    );
}

// Items that are not examined.

#[test]
fn a_root_that_holds_tool_storage_is_refused() {
    let mut f = fixture(Policy::All);
    f.config.roots[0].path = "~/.cache".to_owned();
    let cache = f.home.join(".cache");
    let go_build = cache.join("go-build");
    fs::create_dir_all(go_build.join("00")).unwrap();
    fs::write(
        go_build.join("README"),
        "This directory holds cached build artifacts from the Go build command.\n",
    )
    .unwrap();
    fs::create_dir_all(cache.join("other")).unwrap();
    fs::write(cache.join("other/CACHEDIR.TAG"), TAG).unwrap();
    // The config refuses such a root, and the classifier checks it again.
    let inputs = f.inputs(30);
    let error = classify_root(&f.config.roots[0], &inputs).unwrap_err();
    assert!(
        error.to_string().contains("only its own tool cleans"),
        "{error}"
    );
    let error = classify_path(&go_build, &f.config.roots[0], &inputs).unwrap_err();
    assert!(
        error.to_string().contains("only its own tool cleans"),
        "{error}"
    );
}

#[test]
fn a_protected_path_from_the_engine_is_skipped_with_the_items_around_it() {
    let mut f = fixture(Policy::All);
    f.file("podman/storage/volumes/v1/_data/CACHEDIR.TAG", TAG);
    f.file("gomodcache/cache/download/x", b"x");
    f.file("tmpaaaaaaaa/x", b"x");
    f.protected = vec![f.path("podman/storage"), f.path("gomodcache")];
    let scan = f.scan(30);
    assert_eq!(scan.automatic_paths(), vec![f.path("tmpaaaaaaaa")]);
    let skipped: Vec<_> = scan.skipped.iter().map(|s| s.path.clone()).collect();
    assert_eq!(skipped, vec![f.path("gomodcache"), f.path("podman")]);

    f.protected = vec![f.home.clone()];
    let inside = f.scan(30);
    assert!(inside.automatic.is_empty());
    assert_eq!(inside.skipped.len(), 3, "the root is in a protected path");
}

#[test]
fn the_git_directory_of_a_root_is_not_an_item() {
    let f = fixture(Policy::All);
    f.file(".git/config", NETWORK_REMOTE.as_bytes())
        .file(".git/HEAD", b"ref: refs/heads/main\n")
        .file("README.md", b"# myapp\n");
    let scan = f.scan(30);
    assert!(scan.suggestion(&f.path(".git")).is_none());
    assert!(scan.automatic.is_empty());
    assert!(scan.skipped.iter().any(|s| s.path == f.path(".git")));
}

#[test]
fn mount_points_other_roots_and_keep_markers_are_not_examined() {
    let mut f = fixture(Policy::All);
    f.file("tmpaaaaaaaa/x", b"x");
    f.file("tmpbbbbbbbb/x", b"x");
    f.file(".keep", b"");
    f.config.roots.push(Root {
        path: "~/tmp/tmpbbbbbbbb".to_owned(),
        policy: Policy::SuggestOnly,
        build_output_age_days: None,
    });
    f.mounts = MountTable::from_points([f.path("tmpaaaaaaaa")]);
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestions.is_empty());
    let skipped: Vec<_> = scan.skipped.iter().map(|s| s.path.clone()).collect();
    assert_eq!(skipped, vec![f.path("tmpaaaaaaaa"), f.path("tmpbbbbbbbb")]);
    assert_eq!(scan.kept_reason(&f.path(".keep")), Some(Reason::KeepFile));
}

#[test]
fn a_name_that_is_not_utf8_is_skipped() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = fixture(Policy::All);
    let name = OsStr::from_bytes(b"tmp\xffabcdefg");
    fs::create_dir(f.path("").join(name)).unwrap();
    let scan = f.scan(30);
    assert!(scan.automatic.is_empty());
    assert!(scan.suggestions.is_empty());
    assert_eq!(scan.skipped.len(), 1);
}

#[test]
fn a_missing_root_gives_an_empty_result() {
    let f = fixture(Policy::All);
    fs::remove_dir(f.path("")).unwrap();
    assert_eq!(f.scan(30), RootScan::default());
}

// Classify one item again, as before a removal.

#[test]
fn classify_path_gives_the_same_result_as_the_scan() {
    let f = fixture(Policy::All);
    f.cargo_target("myapp/target")
        .file("myapp/src/main.rs", b"fn main() {}");
    let scan = f.scan(8);
    let Verdict::Automatic(target) = f.recheck("myapp/target", 8) else {
        panic!("the target must be automatic");
    };
    assert_eq!(target, scan.automatic[0]);
    let Verdict::Suggestion(project) = f.recheck("myapp", 8) else {
        panic!("the project must be a suggestion");
    };
    assert_eq!(project, scan.suggestions[0]);
    assert_eq!(f.recheck("myapp/src", 8), Verdict::Nothing);
    assert_eq!(f.recheck("gone", 8), Verdict::Missing);
}

#[test]
fn classify_path_sees_a_change_and_a_new_item() {
    let f = fixture(Policy::All);
    f.file("tmpk2j4h1x9/x", b"x");
    let Verdict::Automatic(before) = f.recheck("tmpk2j4h1x9", 2) else {
        panic!("the item must be automatic");
    };
    std::thread::sleep(std::time::Duration::from_millis(20));
    f.file("tmpk2j4h1x9/y", b"new");
    let Verdict::Automatic(after) = f.recheck("tmpk2j4h1x9", 2) else {
        panic!("the item must be automatic");
    };
    assert!(after.subject.newest_change > before.subject.newest_change);
    assert_eq!(after.subject.id, before.subject.id);
    // The old directory stays, so that the new one cannot get its inode.
    fs::rename(f.path("tmpk2j4h1x9"), f.home.join("old")).unwrap();
    f.file("tmpk2j4h1x9/x", b"x");
    let Verdict::Automatic(new) = f.recheck("tmpk2j4h1x9", 2) else {
        panic!("the item must be automatic");
    };
    assert_ne!(new.subject.id, before.subject.id);
}

#[test]
fn classify_path_refuses_a_path_outside_the_root() {
    let f = fixture(Policy::All);
    let outside = f.home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let result = classify_path(&outside, &f.config.roots[0], &f.inputs(30));
    assert!(result.is_err());
}
