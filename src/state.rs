//! The state files in `~/.local/state/harava/` (see `paths::Paths`) and the
//! lock that stops two runs at the same time.
//!
//! Owner: the state area. Each JSON file has a `version` field and is written
//! with `fsops::write_atomic`. A load function gives the empty state when the
//! file does not exist. When a file is not valid, the load function gives an
//! error that names the file, and does not change or delete the file.
//!
//! | File | Content | Written by |
//! |---|---|---|
//! | `suggestions.json` | [`LastScan`]: time, reclaimable bytes, suggestions | `scan`, `clean` |
//! | `pending.json` | the [`Plan`] of the last dry run and its ID | `clean` (dry run), `approve`, `keep`, `config set` |
//! | `usage.json` | the usage summary, [`UsageEntry`] | `scan`, `clean` |
//! | `keep.json` | [`KeepDecision`]s from the menu and the window | `keep`, `unkeep` |
//! | `pause` | the [`Pause`] | `pause`, `resume` |
//! | `history.jsonl` | one [`HistoryEntry`](crate::model::HistoryEntry) for each line | the engine |
//! | `lock` | the [`RunLock`] | each run that changes state |

mod history;
mod lock;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::StandingRule;
use crate::fsops::write_atomic;
use crate::model::{
    Decision, ItemId, Plan, Suggestion, SuggestionKind, UsageEntry, age_days, group_suggestions,
};
use crate::paths::Paths;

pub use history::{FreedSums, History, append_history, freed_sums, load_history, read_history};
pub use lock::RunLock;

/// The schema version of the JSON state files.
pub const STATE_VERSION: u32 = 1;

/// The result of the last `scan` or `clean`, in `suggestions.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastScan {
    /// The start of the scan: the time of the command.
    pub time: Timestamp,
    /// The size of the automatic plan of the scan: what `clean` in apply
    /// mode removes.
    pub reclaimable_bytes: u64,
    /// The rows from [`group_suggestions`], the largest first. Kept items are
    /// in this list until the next scan; `harava status` hides them.
    pub suggestions: Vec<Suggestion>,
}

impl LastScan {
    /// All item suggestions: the single rows and the members of the groups.
    pub fn items(&self) -> impl Iterator<Item = &Suggestion> {
        self.suggestions.iter().flat_map(|row| match row.kind {
            SuggestionKind::Item => std::slice::from_ref(row),
            SuggestionKind::Group => row.members.as_slice(),
        })
    }

    /// The row or the group member with this ID.
    pub fn find(&self, id: &str) -> Option<&Suggestion> {
        self.suggestions
            .iter()
            .chain(self.suggestions.iter().flat_map(|row| &row.members))
            .find(|suggestion| suggestion.subject.id.as_str() == id)
    }

    /// The item suggestion with this ID, for a decision on one item. A group
    /// ID is refused, so that a decision covers only the items that a person
    /// saw.
    pub fn item(&self, id: &str) -> anyhow::Result<&Suggestion> {
        match self.find(id) {
            Some(found) if found.kind == SuggestionKind::Group => {
                bail!("{id} is a group: give the IDs of its members, or use --standing {id}")
            }
            Some(found) => Ok(found),
            None => bail!(
                "no suggestion has the ID {id}: harava status lists the suggestions of the last scan"
            ),
        }
    }

    /// A standing rule for the group with this ID. The ID of an item that
    /// allows a group decision also gives its group, because a single item
    /// has no group row and thus no group ID in the output.
    pub fn standing_rule(
        &self,
        id: &str,
        decision: Decision,
        now: Timestamp,
    ) -> anyhow::Result<StandingRule> {
        let found = self.find(id).with_context(|| {
            format!("no suggestion has the ID {id}: harava status lists the suggestions of the last scan")
        })?;
        let directory = match found.kind {
            SuggestionKind::Group => found.subject.path.as_deref(),
            SuggestionKind::Item if found.group_decision => found.directory(),
            SuggestionKind::Item => None,
        }
        .with_context(|| format!("{id} cannot have a group decision"))?;
        Ok(StandingRule::new(
            decision,
            directory.to_path_buf(),
            found.class,
            found.reason,
            now,
        ))
    }
}

/// The suggestions that `harava status` shows: the last scan without the
/// kept items and without the items that a standing "keep" rule covers.
/// The ages are for `now`.
pub fn visible_suggestions(
    scan: &LastScan,
    keeps: &[KeepDecision],
    rules: &[StandingRule],
    now: Timestamp,
) -> Vec<Suggestion> {
    let kept_ids: HashSet<&ItemId> = keeps.iter().flat_map(KeepDecision::ids).collect();
    let kept = |item: &Suggestion| {
        kept_ids.contains(&item.subject.id)
            || rules
                .iter()
                .any(|rule| rule.decision == Decision::Keep && covers(rule, item))
    };
    let items = scan
        .items()
        .filter(|item| !kept(item))
        .map(|item| Suggestion {
            age_days: age_days(item.subject.newest_change, now),
            ..item.clone()
        })
        .collect();
    group_suggestions(items, now)
}

/// True when the item is in the group of the rule: the same parent
/// directory, class and reason.
fn covers(rule: &StandingRule, item: &Suggestion) -> bool {
    item.group_decision
        && item.directory() == Some(rule.directory.as_path())
        && item.class == rule.class
        && item.reason == rule.reason
}

/// A keep decision from the menu or the window (`harava keep`): one item,
/// or a group of entries of the pending plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepDecision {
    pub id: ItemId,
    /// The name of the item at the time of the decision.
    pub name: String,
    /// The path of the item, or `None` for an object with no path.
    pub path: Option<PathBuf>,
    /// The end of the decision. `None`: keep always.
    pub until: Option<Timestamp>,
    pub created: Timestamp,
    /// The IDs of the items of a group decision (`harava keep --group`),
    /// sorted. Empty for a decision on one item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<ItemId>,
}

impl KeepDecision {
    pub fn is_active(&self, now: Timestamp) -> bool {
        self.until.is_none_or(|until| until > now)
    }

    /// The IDs that the decision keeps: its own ID and the IDs of its
    /// members.
    pub fn ids(&self) -> impl Iterator<Item = &ItemId> {
        std::iter::once(&self.id).chain(&self.members)
    }
}

/// A pause of the automatic removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    Until(Timestamp),
    /// Until `harava resume`.
    Forever,
}

impl Pause {
    /// The end, or `None` for a pause with no end.
    pub fn until(self) -> Option<Timestamp> {
        match self {
            Pause::Until(until) => Some(until),
            Pause::Forever => None,
        }
    }
}

/// The last scan, or `None` before the first scan.
pub fn load_last_scan(paths: &Paths) -> anyhow::Result<Option<LastScan>> {
    load(&paths.suggestions_file())
}

pub fn save_last_scan(paths: &Paths, scan: &LastScan) -> anyhow::Result<()> {
    save(&paths.suggestions_file(), scan)
}

/// `pending.json`: the plan and its ID. The ID is there for the reader of
/// the file; [`load_pending`] makes sure that it agrees with the entries.
#[derive(Serialize, Deserialize)]
struct PendingFile {
    plan_id: String,
    #[serde(flatten)]
    plan: Plan,
}

/// The plan of the last dry run, or `None` when there is no pending plan.
pub fn load_pending(paths: &Paths) -> anyhow::Result<Option<Plan>> {
    let path = paths.pending_file();
    let Some(file) = load::<PendingFile>(&path)? else {
        return Ok(None);
    };
    ensure!(
        file.plan_id == file.plan.id(),
        "{} is not valid: its plan_id does not agree with its entries \
         (harava does not change it: correct or remove the file)",
        path.display()
    );
    Ok(Some(file.plan))
}

pub fn save_pending(paths: &Paths, plan: &Plan) -> anyhow::Result<()> {
    let file = PendingFile {
        plan_id: plan.id(),
        plan: plan.clone(),
    };
    save(&paths.pending_file(), &file)
}

/// Removes the pending plan, for example after `approve`.
pub fn clear_pending(paths: &Paths) -> anyhow::Result<()> {
    remove_if_exists(&paths.pending_file())?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct UsageFile {
    entries: Vec<UsageEntry>,
}

/// The usage summary of the last scan. Empty before the first scan.
pub fn load_usage(paths: &Paths) -> anyhow::Result<Vec<UsageEntry>> {
    Ok(load::<UsageFile>(&paths.usage_file())?
        .map(|file| file.entries)
        .unwrap_or_default())
}

pub fn save_usage(paths: &Paths, entries: &[UsageEntry]) -> anyhow::Result<()> {
    let file = UsageFile {
        entries: entries.to_vec(),
    };
    save(&paths.usage_file(), &file)
}

#[derive(Serialize, Deserialize)]
struct KeepFile {
    decisions: Vec<KeepDecision>,
}

/// The keep decisions that have not ended at `now`. The ended decisions drop
/// out here, and thus from the file at the next save.
pub fn load_keeps(paths: &Paths, now: Timestamp) -> anyhow::Result<Vec<KeepDecision>> {
    let mut decisions = load::<KeepFile>(&paths.keep_file())?
        .map(|file| file.decisions)
        .unwrap_or_default();
    decisions.retain(|decision| decision.is_active(now));
    Ok(decisions)
}

pub fn save_keeps(paths: &Paths, decisions: &[KeepDecision]) -> anyhow::Result<()> {
    let file = KeepFile {
        decisions: decisions.to_vec(),
    };
    save(&paths.keep_file(), &file)
}

#[derive(Serialize, Deserialize)]
struct PauseFile {
    /// `null`: until `harava resume`. The field must be in the file, so that
    /// a damaged file does not become a pause with no end.
    #[serde(deserialize_with = "Option::deserialize")]
    until: Option<Timestamp>,
}

/// The pause at `now`, or `None` when there is no pause or the pause ended.
pub fn load_pause(paths: &Paths, now: Timestamp) -> anyhow::Result<Option<Pause>> {
    Ok(
        match load::<PauseFile>(&paths.pause_file())?.map(|file| file.until) {
            None => None,
            Some(None) => Some(Pause::Forever),
            Some(Some(until)) => (until > now).then_some(Pause::Until(until)),
        },
    )
}

pub fn save_pause(paths: &Paths, pause: Pause) -> anyhow::Result<()> {
    save(
        &paths.pause_file(),
        &PauseFile {
            until: pause.until(),
        },
    )
}

/// Ends a pause. Returns false when there was no pause file.
pub fn clear_pause(paths: &Paths) -> anyhow::Result<bool> {
    remove_if_exists(&paths.pause_file())
}

/// The content of each JSON state file: the version, then the fields of `T`.
#[derive(Serialize, Deserialize)]
struct Versioned<T> {
    version: u32,
    #[serde(flatten)]
    data: T,
}

#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

/// Reads a JSON state file. A missing file gives `None`.
fn load<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    let not_valid = || {
        format!(
            "{} is not valid (harava does not change it: correct or remove the file)",
            path.display()
        )
    };
    let VersionOnly { version } = serde_json::from_slice(&text).with_context(not_valid)?;
    ensure!(
        version == STATE_VERSION,
        "{} has version {version}, but this harava reads version {STATE_VERSION}",
        path.display()
    );
    let file: Versioned<T> = serde_json::from_slice(&text).with_context(not_valid)?;
    Ok(Some(file.data))
}

fn save<T: Serialize>(path: &Path, data: &T) -> anyhow::Result<()> {
    let file = Versioned {
        version: STATE_VERSION,
        data,
    };
    let mut text = serde_json::to_string_pretty(&file)?;
    text.push('\n');
    write_atomic(path, text.as_bytes()).with_context(|| format!("cannot write {}", path.display()))
}

/// Returns false when the file did not exist.
fn remove_if_exists(path: &Path) -> anyhow::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot remove {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Class, PlanEntry, Proof, Reason, Subject, UsageKind};
    use tempfile::TempDir;

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn home() -> (TempDir, Paths) {
        let dir = TempDir::new().unwrap();
        let paths = Paths::for_home(dir.path());
        (dir, paths)
    }

    fn suggestion(path: &str, bytes: u64, class: Class, reason: Reason) -> Suggestion {
        let path = PathBuf::from(path);
        let subject = Subject {
            id: ItemId::for_path(&path, 1, bytes),
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path: Some(path.clone()),
            bytes,
            newest_change: Some(time("2026-11-10T09:00:00Z")),
        };
        let action = Action::RemoveTree {
            root: path.parent().unwrap().to_path_buf(),
            path,
        };
        Suggestion::item(
            subject,
            class,
            reason,
            Some(action),
            time("2026-11-20T00:00:00Z"),
        )
    }

    /// Two similar items in one group, and one other item.
    fn last_scan() -> LastScan {
        let items = vec![
            suggestion(
                "/h/tmp/myapp-data",
                300,
                Class::Unknown,
                Reason::LargeUnknown,
            ),
            suggestion(
                "/h/tmp/myapp-logs",
                100,
                Class::Unknown,
                Reason::LargeUnknown,
            ),
            suggestion("/h/tmp/notes", 50, Class::WorkFiles, Reason::WorkFiles),
        ];
        LastScan {
            time: time("2026-11-26T11:42:00Z"),
            reclaimable_bytes: 1234,
            suggestions: group_suggestions(items, time("2026-11-26T11:42:00Z")),
        }
    }

    fn plan() -> Plan {
        let path = PathBuf::from("/h/tmp/tmpk2j4h1x9");
        let subject = Subject {
            id: ItemId::for_path(&path, 1, 2),
            name: "tmpk2j4h1x9".into(),
            path: Some(path.clone()),
            bytes: 1 << 20,
            newest_change: Some(time("2026-11-24T08:00:00Z")),
        };
        let action = Action::RemoveTree {
            path,
            root: "/h/tmp".into(),
        };
        let proof = Proof::new(Reason::TempName, "tmp and 8 characters").unwrap();
        Plan {
            created: time("2026-11-26T11:42:00Z"),
            entries: vec![
                PlanEntry::automatic(subject, action, Class::Temporary, proof),
                PlanEntry::manual(
                    Subject {
                        id: ItemId::for_object("go-cache", "go-build"),
                        name: "Go build cache".into(),
                        path: None,
                        bytes: 5 << 30,
                        newest_change: None,
                    },
                    Action::GoCleanCache,
                    Class::GoCache,
                    Reason::GoCacheOverLimit,
                ),
            ],
        }
    }

    fn keep(id: &str, until: Option<&str>) -> KeepDecision {
        KeepDecision {
            id: id.into(),
            name: format!("item-{id}"),
            path: Some(PathBuf::from(format!("/h/tmp/item-{id}"))),
            until: until.map(time),
            created: time("2026-11-01T00:00:00Z"),
            members: Vec::new(),
        }
    }

    /// A file that is not valid gives an error with the file name, and the
    /// file stays as it was.
    fn assert_corrupt_is_reported<T: std::fmt::Debug>(
        paths: &Paths,
        file: &Path,
        load: impl Fn(&Paths) -> anyhow::Result<T>,
    ) {
        for content in [
            "{\"version\": 1, \"entries\": [{]",
            "not json",
            "{\"version\": 1}",
        ] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
            let error = format!("{:#}", load(paths).unwrap_err());
            assert!(error.contains(&file.display().to_string()), "{error}");
            assert!(error.contains("not valid"), "{error}");
            assert_eq!(fs::read_to_string(file).unwrap(), content);
        }
    }

    #[test]
    fn last_scan_round_trip_missing_and_corrupt() {
        let (_dir, paths) = home();
        assert_eq!(load_last_scan(&paths).unwrap(), None);
        let scan = last_scan();
        save_last_scan(&paths, &scan).unwrap();
        assert_eq!(load_last_scan(&paths).unwrap(), Some(scan));
        let text = fs::read_to_string(paths.suggestions_file()).unwrap();
        assert!(text.starts_with("{\n  \"version\": 1,"), "{text}");
        assert_corrupt_is_reported(&paths, &paths.suggestions_file(), load_last_scan);
    }

    #[test]
    fn pending_round_trip_missing_corrupt_and_clear() {
        let (_dir, paths) = home();
        assert_eq!(load_pending(&paths).unwrap(), None);
        clear_pending(&paths).unwrap();
        save_pending(&paths, &plan()).unwrap();
        assert_eq!(load_pending(&paths).unwrap(), Some(plan()));
        clear_pending(&paths).unwrap();
        assert_eq!(load_pending(&paths).unwrap(), None);
        assert_corrupt_is_reported(&paths, &paths.pending_file(), load_pending);
    }

    #[test]
    fn pending_file_has_the_plan_id_and_a_changed_entry_is_refused() {
        let (_dir, paths) = home();
        save_pending(&paths, &plan()).unwrap();
        let text = fs::read_to_string(paths.pending_file()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["plan_id"], plan().id());
        let changed = text.replace("\"bytes\": 1048576", "\"bytes\": 2097152");
        assert_ne!(changed, text);
        fs::write(paths.pending_file(), &changed).unwrap();
        let error = format!("{:#}", load_pending(&paths).unwrap_err());
        assert!(error.contains("plan_id does not agree"), "{error}");
        assert_eq!(fs::read_to_string(paths.pending_file()).unwrap(), changed);
    }

    #[test]
    fn usage_round_trip_missing_and_corrupt() {
        let (_dir, paths) = home();
        assert_eq!(load_usage(&paths).unwrap(), []);
        let entries = vec![
            UsageEntry {
                kind: UsageKind::PodmanVolumes,
                path: None,
                bytes: 98 << 30,
            },
            UsageEntry {
                kind: UsageKind::Directory,
                path: Some("/h/.cache".into()),
                bytes: 30 << 30,
            },
        ];
        save_usage(&paths, &entries).unwrap();
        assert_eq!(load_usage(&paths).unwrap(), entries);
        assert_corrupt_is_reported(&paths, &paths.usage_file(), load_usage);
    }

    #[test]
    fn keeps_round_trip_missing_corrupt_and_ended_decisions_drop_out() {
        let (_dir, paths) = home();
        let now = time("2026-11-26T12:00:00Z");
        assert_eq!(load_keeps(&paths, now).unwrap(), []);
        let always = keep("a1", None);
        let later = keep("b2", Some("2026-11-27T00:00:00Z"));
        let ended = keep("c3", Some("2026-11-26T12:00:00Z"));
        save_keeps(&paths, &[always.clone(), later.clone(), ended]).unwrap();
        assert_eq!(
            load_keeps(&paths, now).unwrap(),
            [always.clone(), later.clone()]
        );
        assert_eq!(
            load_keeps(&paths, time("2026-11-28T00:00:00Z")).unwrap(),
            [always]
        );
        assert_corrupt_is_reported(&paths, &paths.keep_file(), |paths| load_keeps(paths, now));
    }

    #[test]
    fn a_keep_file_with_no_members_loads_and_a_single_decision_writes_none() {
        let (_dir, paths) = home();
        let now = time("2026-11-26T12:00:00Z");
        fs::create_dir_all(paths.state_dir()).unwrap();
        let older = r#"{"version": 1, "decisions": [{"id": "a1", "name": "item-a1",
            "path": "/h/tmp/item-a1", "until": null, "created": "2026-11-01T00:00:00Z"}]}"#;
        fs::write(paths.keep_file(), older).unwrap();
        assert_eq!(load_keeps(&paths, now).unwrap(), [keep("a1", None)]);

        let group = KeepDecision {
            members: vec!["a1".into(), "b2".into()],
            ..keep("g1", None)
        };
        save_keeps(&paths, &[keep("a1", None), group.clone()]).unwrap();
        let text = fs::read_to_string(paths.keep_file()).unwrap();
        assert_eq!(text.matches("\"members\"").count(), 1, "{text}");
        assert_eq!(load_keeps(&paths, now).unwrap(), [keep("a1", None), group]);
    }

    #[test]
    fn pause_round_trip_missing_corrupt_end_and_clear() {
        let (_dir, paths) = home();
        let now = time("2026-11-26T12:00:00Z");
        assert_eq!(load_pause(&paths, now).unwrap(), None);
        assert!(!clear_pause(&paths).unwrap());
        let until = time("2026-11-26T13:00:00Z");
        save_pause(&paths, Pause::Until(until)).unwrap();
        assert_eq!(load_pause(&paths, now).unwrap(), Some(Pause::Until(until)));
        assert_eq!(load_pause(&paths, until).unwrap(), None);
        save_pause(&paths, Pause::Forever).unwrap();
        assert_eq!(
            load_pause(&paths, time("2099-01-01T00:00:00Z")).unwrap(),
            Some(Pause::Forever)
        );
        assert!(clear_pause(&paths).unwrap());
        assert_eq!(load_pause(&paths, now).unwrap(), None);
        assert_corrupt_is_reported(&paths, &paths.pause_file(), |paths| load_pause(paths, now));
    }

    #[test]
    fn a_file_of_another_version_is_refused_and_kept() {
        let (_dir, paths) = home();
        fs::create_dir_all(paths.state_dir()).unwrap();
        let content = r#"{"version": 2, "entries": []}"#;
        fs::write(paths.usage_file(), content).unwrap();
        let error = format!("{:#}", load_usage(&paths).unwrap_err());
        assert!(error.contains("version 2"), "{error}");
        assert_eq!(fs::read_to_string(paths.usage_file()).unwrap(), content);
    }

    #[test]
    fn find_and_item_resolve_ids_of_rows_and_members() {
        let scan = last_scan();
        let group = &scan.suggestions[0];
        assert_eq!(group.kind, SuggestionKind::Group);
        let member = &group.members[1];
        assert_eq!(scan.find(group.subject.id.as_str()), Some(group));
        assert_eq!(scan.item(member.subject.id.as_str()).unwrap(), member);
        assert_eq!(scan.items().count(), 3);
        let error = scan.item(group.subject.id.as_str()).unwrap_err();
        assert!(error.to_string().contains("is a group"), "{error}");
        let error = scan.item("0000000000000000").unwrap_err();
        assert!(error.to_string().contains("no suggestion"), "{error}");
    }

    #[test]
    fn standing_rule_comes_from_a_group_or_a_single_item() {
        let scan = last_scan();
        let now = time("2026-11-26T12:00:00Z");
        let group = &scan.suggestions[0];
        let rule = scan
            .standing_rule(group.subject.id.as_str(), Decision::Keep, now)
            .unwrap();
        assert_eq!(rule.id, group.subject.id);
        assert_eq!(rule.directory, Path::new("/h/tmp"));
        assert_eq!(
            (rule.class, rule.reason),
            (Class::Unknown, Reason::LargeUnknown)
        );
        let single = scan.suggestions.last().unwrap();
        assert_eq!(single.kind, SuggestionKind::Item);
        let rule = scan
            .standing_rule(single.subject.id.as_str(), Decision::Remove, now)
            .unwrap();
        assert_eq!(rule.reason, Reason::WorkFiles);
        assert_eq!(rule.decision, Decision::Remove);
        assert!(
            scan.standing_rule("0000000000000000", Decision::Keep, now)
                .is_err()
        );
    }

    #[test]
    fn kept_items_and_standing_keep_rules_are_hidden() {
        let scan = last_scan();
        let now = time("2026-11-26T12:00:00Z");
        let group = &scan.suggestions[0];
        let data = &group.members[0];

        let all = visible_suggestions(&scan, &[], &[], now);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].age_days, Some(16), "the age is for now");

        let keeps = [keep(data.subject.id.as_str(), None)];
        let rows = visible_suggestions(&scan, &keeps, &[], now);
        let names: Vec<&str> = rows.iter().map(|r| r.subject.name.as_str()).collect();
        assert_eq!(names, ["myapp-logs", "notes"], "the group falls apart");

        let group_decision = KeepDecision {
            members: vec![data.subject.id.clone()],
            ..keep("9999999999999999", None)
        };
        let rows = visible_suggestions(&scan, &[group_decision], &[], now);
        let names: Vec<&str> = rows.iter().map(|r| r.subject.name.as_str()).collect();
        assert_eq!(
            names,
            ["myapp-logs", "notes"],
            "a group decision keeps its members"
        );

        let rule = scan
            .standing_rule(group.subject.id.as_str(), Decision::Keep, now)
            .unwrap();
        let rows = visible_suggestions(&scan, &[], std::slice::from_ref(&rule), now);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject.name, "notes");

        let remove_rule = StandingRule {
            decision: Decision::Remove,
            ..rule
        };
        assert_eq!(visible_suggestions(&scan, &[], &[remove_rule], now), all);
    }
}
