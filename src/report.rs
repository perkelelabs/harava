//! The JSON output of `harava status`, `harava history --json`,
//! `harava pending --json`, `harava rule list --json`, `harava approve --json`
//! and `harava remove --json`: the contract with the GNOME extension.
//!
//! docs/status.md defines each field. A test checks that the examples in
//! docs/status.md and these types agree. Change the two together, and
//! increase [`FORMAT_VERSION`] when a field changes its meaning or goes away.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::{self, Config, Root, StandingRule};
use crate::model::{
    Action, DiskState, HistoryEntry, ItemId, Mode, Plan, PlanEntry, Reason, Suggestion, UsageEntry,
};
use crate::paths::Paths;
use crate::state::KeepDecision;

/// The version of the output format.
pub const FORMAT_VERSION: u32 = 1;

/// The output of `harava status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: u32,
    pub harava_version: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub target_free_percent: u8,
    pub state: DiskState,
    pub mode: Mode,
    pub paused_until: Option<Timestamp>,
    pub freed_today_bytes: u64,
    pub freed_total_bytes: u64,
    pub freed_since: Option<Timestamp>,
    pub reclaimable_bytes: u64,
    pub suggested_bytes: u64,
    pub suggested_count: usize,
    pub pending_count: usize,
    pub pending_bytes: u64,
    pub last_scan: Option<Timestamp>,
    pub suggestions: Vec<Suggestion>,
    pub usage: Vec<UsageEntry>,
    pub recent: Vec<HistoryEntry>,
}

/// The output of `harava history --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReport {
    pub version: u32,
    /// The newest first.
    pub entries: Vec<HistoryEntry>,
}

/// The output of `harava pending --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReport {
    pub version: u32,
    /// [`Plan::id`], for `harava approve --plan`. `None` when there is no
    /// pending plan.
    pub plan_id: Option<String>,
    /// `None` when there is no pending plan.
    pub created: Option<Timestamp>,
    pub count: usize,
    pub bytes: u64,
    /// The largest first. The plan keeps its own order, because `approve`
    /// removes in that order and the ID is a hash of it.
    pub entries: Vec<PendingEntry>,
}

impl PendingReport {
    /// `config` and `paths` give the [`Setting`] of each entry.
    pub fn new(plan: Option<&Plan>, config: &Config, paths: &Paths) -> Self {
        let roots: Vec<(&Root, PathBuf)> = config
            .roots
            .iter()
            .filter_map(|root| Some((root, config::resolve_root(root, paths).ok()??)))
            .collect();
        let mut entries: Vec<PendingEntry> = plan
            .map(|plan| plan.entries.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|entry| PendingEntry {
                setting: Setting::of(entry, &roots),
                entry: entry.clone(),
            })
            .collect();
        entries.sort_by_key(|pending| Reverse(pending.entry.subject.bytes));
        Self {
            version: FORMAT_VERSION,
            plan_id: plan.map(Plan::id),
            created: plan.map(|plan| plan.created),
            count: plan.map_or(0, |plan| plan.entries.len()),
            bytes: plan.map_or(0, Plan::bytes),
            entries,
        }
    }
}

/// An entry of `harava pending --json`: the plan entry and the setting of
/// its rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEntry {
    #[serde(flatten)]
    pub entry: PlanEntry,
    /// harava makes it at each output. It is not in `pending.json`,
    /// because the plan ID is a hash of the stored entries.
    pub setting: Option<Setting>,
}

/// The config value that the rule of a plan entry uses, so that a person
/// can change the rule from the removal list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    /// `go_cache_limit`, `age_days.<name>`, or `build_output_age_days` for
    /// a field of [`Setting::root`].
    pub key: String,
    /// The `path` of the root as the config has it, when the key is a
    /// field of a root.
    pub root: Option<String>,
    pub kind: SettingKind,
    /// The name in English.
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    /// A number of days, 1 or more.
    Days,
    /// A size text with `K`, `M`, `G` or `T`.
    Size,
}

impl Setting {
    /// The setting of the rule that put `entry` in the plan. `roots` are
    /// the roots of the config with their canonical paths, as the action of
    /// an entry has them.
    fn of(entry: &PlanEntry, roots: &[(&Root, PathBuf)]) -> Option<Self> {
        use Reason::*;
        // No wildcard: a new reason must get its setting here.
        match entry.reason {
            TempName => Some(Self::age("temporary", "Temporary file age limit")),
            CachedirTag | CargoTarget | NodeModules | PythonVenv | GoBuildCache | ZigCache => {
                match &entry.action {
                    Action::PodmanVolumeRm { .. } => Some(Self::age(
                        "volume",
                        "Build output age limit in container volumes",
                    )),
                    Action::RemoveTree { root, .. } | Action::PodmanUnshareRm { root, .. } => {
                        Self::root_age(root, roots)
                    }
                    _ => None,
                }
            }
            PackageCache => Some(Self::age(
                "package_cache",
                "Package download cache age limit",
            )),
            HuggingFaceCache | HaulerStore => {
                Some(Self::age("model_cache", "Model download cache age limit"))
            }
            DanglingImage => Some(Self::age("image", "Dangling image age limit")),
            PullableImage => Some(Self::age("pullable_image", "Pullable image age limit")),
            EmptyAnonymousVolume => Some(Self::age(
                "empty_volume",
                "Empty anonymous volume age limit",
            )),
            GoCacheOverLimit => Some(Self {
                key: "go_cache_limit".to_owned(),
                root: None,
                kind: SettingKind::Size,
                title: "Go build cache limit".to_owned(),
            }),
            // No one value decides: the policy of the root
            // (docs/worktrees.md), or a standing rule that a person cancels.
            MergedPullRequest | StandingRemove => None,
            // A dry run plans only proofs.
            KeepFile
            | KeepUntil
            | Exception
            | StandingKeep
            | KeepDecision
            | LiveProcess
            | ContainerMount
            | ProtectedName
            | NoRemote
            | LocalRemote
            | WorkFiles
            | ModelFilesOutsideCache
            | LargeUnknown
            | SmallUnknown
            | Old
            | ClosedPullRequest
            | NoPullRequest
            | UncommittedChanges
            | UnpushedCommits
            | GitRefused
            | PullRequestUnknown
            | MergedOtherHead
            | MainRepository
            | LinkedWorktree
            | ProcessesUnknown
            | ContainersUnknown
            | GoCacheUnknown
            | IgnoredRepository
            | HiddenChange
            | GitRepository
            | AgeUnknown
            | NoSignature
            | InPlaceVenv
            | LocalOnlyImage
            | StoppedContainer
            | VolumeSuggest
            | OrphanVolume
            | KindNode => None,
        }
    }

    fn age(name: &str, title: &str) -> Self {
        Self {
            key: format!("age_days.{name}"),
            root: None,
            kind: SettingKind::Days,
            title: title.to_owned(),
        }
    }

    /// The build output age of the root whose canonical path is
    /// `canonical`. `None` when the config has no such root now.
    fn root_age(canonical: &Path, roots: &[(&Root, PathBuf)]) -> Option<Self> {
        let (root, _) = roots.iter().find(|(_, path)| path == canonical)?;
        Some(Self {
            key: "build_output_age_days".to_owned(),
            root: Some(root.path.clone()),
            kind: SettingKind::Days,
            title: "Build output age limit".to_owned(),
        })
    }
}

/// The output of `harava approve --json` and `harava remove --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalReport {
    pub version: u32,
    pub dry_run: bool,
    pub stopped: bool,
    pub remaining_count: usize,
    pub removed_count: usize,
    pub removed_bytes: u64,
    /// The check before the removal found a change. Nothing was removed.
    pub skipped: Vec<NotRemoved>,
    /// The remover failed.
    pub failed: Vec<NotRemoved>,
    /// The notes of the command, of the removed items and of the run.
    pub notes: Vec<String>,
}

/// One live progress line written to standard error when `--progress` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub version: u32,
    pub event: String,
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
    pub removed_count: usize,
    pub removed_bytes: u64,
    pub skipped_count: usize,
    pub failed_count: usize,
}

impl ProgressEvent {
    pub fn new(
        done: usize,
        total: usize,
        current: Option<String>,
        removed_count: usize,
        removed_bytes: u64,
        skipped_count: usize,
        failed_count: usize,
    ) -> Self {
        Self {
            version: FORMAT_VERSION,
            event: "progress".to_owned(),
            done,
            total,
            current,
            removed_count,
            removed_bytes,
            skipped_count,
            failed_count,
        }
    }
}

/// An entry that a removal command did not remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotRemoved {
    pub id: ItemId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub why: String,
}

/// The output of `harava rule list --json`: the standing rules from the
/// config and the keep decisions that have not ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleReport {
    pub version: u32,
    pub rules: Vec<StandingRule>,
    pub keeps: Vec<KeepDecision>,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::model::{Class, Proof, Subject};
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    const DOC: &str = include_str!("../docs/status.md");

    /// The JSON block that follows the line `<!-- example: NAME -->`.
    fn example(name: &str) -> Value {
        let marker = format!("<!-- example: {name} -->");
        let after = DOC
            .split_once(&marker)
            .unwrap_or_else(|| panic!("docs/status.md has no {marker}"))
            .1;
        let block = after
            .split_once("```json\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .unwrap_or_else(|| panic!("no json block after {marker}"))
            .0;
        serde_json::from_str(block).unwrap_or_else(|e| panic!("example {name}: {e}"))
    }

    /// The example must read into the type and give the same JSON back:
    /// then no field is missing or extra on either side.
    fn round_trip<T: Serialize + DeserializeOwned>(name: &str) -> T {
        let value = example(name);
        let typed: T = serde_json::from_value(value.clone())
            .unwrap_or_else(|e| panic!("example {name} does not match the type: {e}"));
        assert_eq!(
            serde_json::to_value(&typed).unwrap(),
            value,
            "example {name}"
        );
        typed
    }

    #[test]
    fn status_example_matches_the_type() {
        let status: Status = round_trip("status");
        assert_eq!(status.version, FORMAT_VERSION);
        let members: usize = status
            .suggestions
            .iter()
            .map(|s| s.member_ids().len())
            .sum();
        assert_eq!(status.suggested_count, members);
        let bytes: u64 = status.suggestions.iter().map(|s| s.subject.bytes).sum();
        assert_eq!(status.suggested_bytes, bytes);
    }

    #[test]
    fn history_example_matches_the_type() {
        let history: HistoryReport = round_trip("history");
        assert_eq!(history.version, FORMAT_VERSION);
    }

    /// The plan of the example in docs/status.md, with the entries in
    /// the order of `order`.
    fn example_plan(pending: &PendingReport, order: impl Fn(&mut Vec<PlanEntry>)) -> Plan {
        let mut entries = pending.entries.iter().map(|e| e.entry.clone()).collect();
        order(&mut entries);
        Plan {
            created: pending.created.unwrap(),
            entries,
        }
    }

    fn example_paths() -> Paths {
        Paths::for_home(Path::new("/home/user"))
    }

    #[test]
    fn pending_example_matches_the_type() {
        let pending: PendingReport = round_trip("pending");
        let plan = example_plan(&pending, |_| {});
        let (config, paths) = (Config::default(), example_paths());
        assert_eq!(PendingReport::new(Some(&plan), &config, &paths), pending);
        // The setting is not in the plan: the plan ID stays as it was.
        assert_eq!(plan.id(), "8fd055ce95870d21");
        assert_eq!(PendingReport::new(None, &config, &paths).count, 0);
    }

    #[test]
    fn pending_shows_the_largest_entry_first_and_keeps_the_plan_id() {
        let pending: PendingReport = round_trip("pending");
        let plan = example_plan(&pending, |entries| entries.reverse());
        let report = PendingReport::new(Some(&plan), &Config::default(), &example_paths());
        let sizes: Vec<u64> = report
            .entries
            .iter()
            .map(|e| e.entry.subject.bytes)
            .collect();
        assert!(sizes.is_sorted_by(|a, b| a >= b), "{sizes:?}");
        assert_eq!(report.plan_id, Some(plan.id()));
    }

    /// A home with the roots `~/tmp` and `~/link`. `~/link` is a symbolic
    /// link to `~/real`. `~/other` exists, but is not a root.
    fn home_with_roots() -> (TempDir, Paths, Config) {
        let dir = TempDir::new().unwrap();
        let home = dir.path().canonicalize().unwrap();
        for name in ["tmp", "real", "other"] {
            fs::create_dir(home.join(name)).unwrap();
        }
        symlink(home.join("real"), home.join("link")).unwrap();
        let config: Config = serde_json::from_value(json!({"roots": [
            {"path": "~/tmp", "policy": "all"},
            {"path": "~/link", "policy": "build-output", "build_output_age_days": 5},
        ]}))
        .unwrap();
        (dir, Paths::for_home(&home), config)
    }

    fn entry(reason: Reason, class: Class, action: Action) -> PlanEntry {
        let subject = Subject {
            id: ItemId::for_path(Path::new("/x"), 1, 1),
            name: "x".to_owned(),
            path: None,
            bytes: 1,
            newest_change: None,
        };
        let proof = Proof::new(reason, "evidence").expect("a proof reason");
        PlanEntry::automatic(subject, action, class, proof)
    }

    /// The setting of the entry in `harava pending --json`, as `(key,
    /// root, kind)`. Each setting has a title, and each key is in the
    /// config.
    fn setting_of(
        entry: PlanEntry,
        config: &Config,
        paths: &Paths,
    ) -> Option<(String, Option<String>, SettingKind)> {
        let plan = Plan {
            created: Timestamp::UNIX_EPOCH,
            entries: vec![entry],
        };
        let mut report = PendingReport::new(Some(&plan), config, paths);
        let setting = report.entries.remove(0).setting?;
        assert!(!setting.title.is_empty(), "{setting:?}");
        let key = match &setting.root {
            None => setting.key.clone(),
            Some(root) => {
                let index = config.roots.iter().position(|r| &r.path == root).unwrap();
                format!("roots.{index}.{}", setting.key)
            }
        };
        config.get(&key).unwrap();
        Some((setting.key, setting.root, setting.kind))
    }

    fn tree(paths: &Paths, root: &str) -> Action {
        let root = paths.home().join(root).canonicalize().unwrap();
        Action::RemoveTree {
            path: root.join("x"),
            root,
        }
    }

    fn volume() -> Action {
        Action::PodmanVolumeRm {
            name: "cache".to_owned(),
            created: String::new(),
        }
    }

    fn image() -> Action {
        Action::PodmanImageRm {
            id: "0123".to_owned(),
            names: Vec::new(),
            repo_digests: Vec::new(),
        }
    }

    fn days(name: &str) -> Option<(String, Option<String>, SettingKind)> {
        Some((format!("age_days.{name}"), None, SettingKind::Days))
    }

    fn root_days(root: &str) -> Option<(String, Option<String>, SettingKind)> {
        Some((
            "build_output_age_days".to_owned(),
            Some(root.to_owned()),
            SettingKind::Days,
        ))
    }

    #[test]
    fn each_proof_reason_gives_the_setting_of_its_rule() {
        use Reason::*;
        let (_dir, paths, config) = home_with_roots();
        let of = |reason, class, action| setting_of(entry(reason, class, action), &config, &paths);
        let unshare = match tree(&paths, "tmp") {
            Action::RemoveTree { path, root } => Action::PodmanUnshareRm { path, root },
            _ => unreachable!(),
        };

        assert_eq!(
            of(TempName, Class::Temporary, tree(&paths, "tmp")),
            days("temporary")
        );
        assert_eq!(of(TempName, Class::Temporary, unshare), days("temporary"));
        for reason in [
            CachedirTag,
            CargoTarget,
            NodeModules,
            PythonVenv,
            GoBuildCache,
            ZigCache,
        ] {
            assert_eq!(
                of(reason, Class::BuildOutput, tree(&paths, "tmp")),
                root_days("~/tmp"),
                "{reason:?}"
            );
            assert_eq!(
                of(reason, Class::Volume, volume()),
                days("volume"),
                "{reason:?}"
            );
        }
        assert_eq!(
            of(PackageCache, Class::BuildOutput, tree(&paths, "tmp")),
            days("package_cache")
        );
        assert_eq!(
            of(PackageCache, Class::Volume, volume()),
            days("package_cache")
        );
        for reason in [HuggingFaceCache, HaulerStore] {
            assert_eq!(
                of(reason, Class::ModelCache, tree(&paths, "tmp")),
                days("model_cache"),
                "{reason:?}"
            );
        }
        assert_eq!(
            of(DanglingImage, Class::ContainerImage, image()),
            days("image")
        );
        assert_eq!(
            of(PullableImage, Class::ContainerImage, image()),
            days("pullable_image")
        );
        assert_eq!(
            of(EmptyAnonymousVolume, Class::Volume, volume()),
            days("empty_volume")
        );
        assert_eq!(
            of(GoCacheOverLimit, Class::GoCache, Action::GoCleanCache),
            Some(("go_cache_limit".to_owned(), None, SettingKind::Size))
        );
    }

    #[test]
    fn a_merged_pull_request_and_a_standing_rule_have_no_setting() {
        let (_dir, paths, config) = home_with_roots();
        let worktree = Action::RemoveWorktree {
            repository: paths.home().join("src/app"),
            worktree: paths.home().join("tmp/feature"),
            branch: "feature".to_owned(),
            head: "0123".to_owned(),
            delete_branch: true,
        };
        let merged = entry(Reason::MergedPullRequest, Class::Worktree, worktree);
        assert_eq!(setting_of(merged, &config, &paths), None);
        let standing = entry(Reason::StandingRemove, Class::Unknown, tree(&paths, "tmp"));
        assert_eq!(setting_of(standing, &config, &paths), None);
    }

    #[test]
    fn a_root_that_is_a_symbolic_link_gives_the_root_as_the_config_has_it() {
        let (_dir, paths, config) = home_with_roots();
        // The action has the canonical path of the root.
        let action = tree(&paths, "link");
        assert!(matches!(&action, Action::RemoveTree { root, .. } if root.ends_with("real")));
        let target = entry(Reason::CargoTarget, Class::BuildOutput, action);
        assert_eq!(setting_of(target, &config, &paths), root_days("~/link"));
    }

    #[test]
    fn an_entry_whose_root_is_not_in_the_config_has_no_setting() {
        let (_dir, paths, config) = home_with_roots();
        let target = entry(
            Reason::CargoTarget,
            Class::BuildOutput,
            tree(&paths, "other"),
        );
        assert_eq!(setting_of(target, &config, &paths), None);
        let gone = Action::RemoveTree {
            path: paths.home().join("gone/x"),
            root: paths.home().join("gone"),
        };
        let target = entry(Reason::NodeModules, Class::BuildOutput, gone);
        assert_eq!(setting_of(target, &config, &paths), None);
        // A setting that does not depend on the root stays.
        let temporary = entry(Reason::TempName, Class::Temporary, tree(&paths, "other"));
        assert_eq!(setting_of(temporary, &config, &paths), days("temporary"));
    }

    #[test]
    fn removal_example_matches_the_type() {
        let removal: RemovalReport = round_trip("removal");
        assert_eq!(removal.version, FORMAT_VERSION);
        assert!(!removal.stopped);
        assert_eq!(removal.remaining_count, 0);
        assert_eq!((removal.skipped.len(), removal.failed.len()), (1, 1));
    }

    #[test]
    fn progress_example_matches_the_type() {
        let progress: ProgressEvent = round_trip("progress");
        assert_eq!(progress.version, FORMAT_VERSION);
        assert_eq!(progress.event, "progress");
    }

    #[test]
    fn rules_example_matches_the_type() {
        let rules: RuleReport = round_trip("rules");
        assert_eq!(rules.version, FORMAT_VERSION);
    }
}
