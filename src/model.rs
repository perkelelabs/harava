//! Shared types: the words that the scan, the plan, the state files and the
//! JSON output use.
//!
//! Paths in these types are UTF-8, because the state files and the JSON
//! output are JSON. The scan keeps (does not list and does not remove) an item
//! whose path is not valid UTF-8.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The run mode. In `dry-run`, the automatic removal (`clean`, the timer)
/// makes the plan and removes nothing. Commands where a person selects the
/// items (`remove`, `approve`) remove in all modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    DryRun,
    Apply,
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// A name that a temporary-file program makes.
    Temporary,
    /// Build output, a build cache or a package download cache.
    BuildOutput,
    /// A model download cache: Hugging Face `models--*` or a hauler store.
    ModelCache,
    /// Model files outside a download cache.
    ModelFiles,
    /// A linked git worktree.
    Worktree,
    /// A git repository that is not a linked worktree.
    GitRepository,
    /// Logs, results or scripts.
    WorkFiles,
    /// No known class.
    Unknown,
    ContainerImage,
    Container,
    Volume,
    /// The Go build cache of the user (`go env GOCACHE`).
    GoCache,
}

/// The kind of a [`Reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonKind {
    /// A keep rule protects the item.
    Keep,
    /// The content is temporary or can be made again: automatic removal is
    /// allowed when the item is old enough (ADR 0002).
    Proof,
    /// A person must decide.
    Suggestion,
}

/// The rule that decided about an item. The JSON value is the snake case
/// name, for example `cachedir_tag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    // Keep rules.
    KeepFile,
    KeepUntil,
    Exception,
    StandingKeep,
    KeepDecision,
    LiveProcess,
    ContainerMount,
    ProtectedName,
    // Proofs.
    TempName,
    CachedirTag,
    CargoTarget,
    NodeModules,
    PythonVenv,
    GoBuildCache,
    ZigCache,
    PackageCache,
    HuggingFaceCache,
    HaulerStore,
    MergedPullRequest,
    DanglingImage,
    PullableImage,
    EmptyAnonymousVolume,
    GoCacheOverLimit,
    StandingRemove,
    // Suggestions.
    NoRemote,
    LocalRemote,
    WorkFiles,
    ModelFilesOutsideCache,
    LargeUnknown,
    SmallUnknown,
    Old,
    ClosedPullRequest,
    NoPullRequest,
    UncommittedChanges,
    UnpushedCommits,
    GitRefused,
    PullRequestUnknown,
    MergedOtherHead,
    MainRepository,
    LinkedWorktree,
    ProcessesUnknown,
    ContainersUnknown,
    GoCacheUnknown,
    IgnoredRepository,
    HiddenChange,
    GitRepository,
    AgeUnknown,
    NoSignature,
    InPlaceVenv,
    LocalOnlyImage,
    StoppedContainer,
    VolumeSuggest,
    OrphanVolume,
    KindNode,
}

impl Reason {
    pub fn kind(self) -> ReasonKind {
        use Reason::*;
        match self {
            KeepFile | KeepUntil | Exception | StandingKeep | KeepDecision | LiveProcess
            | ContainerMount | ProtectedName => ReasonKind::Keep,
            TempName | CachedirTag | CargoTarget | NodeModules | PythonVenv | GoBuildCache
            | ZigCache | PackageCache | HuggingFaceCache | HaulerStore | MergedPullRequest
            | DanglingImage | PullableImage | EmptyAnonymousVolume | GoCacheOverLimit
            | StandingRemove => ReasonKind::Proof,
            NoRemote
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
            | KindNode => ReasonKind::Suggestion,
        }
    }

    pub fn is_proof(self) -> bool {
        self.kind() == ReasonKind::Proof
    }

    /// A short English text for the menu and the command output.
    pub fn text(self) -> &'static str {
        use Reason::*;
        match self {
            KeepFile => "has a .keep file",
            KeepUntil => "has a .keep-until date in the future",
            Exception => "matches an exception in the config",
            StandingKeep => "a standing keep rule",
            KeepDecision => "a keep decision",
            LiveProcess => "a running process uses it",
            ContainerMount => "a running container mounts it",
            ProtectedName => "the name of a live tool directory",
            TempName => "name of a temporary-file program",
            CachedirTag => "has a CACHEDIR.TAG",
            CargoTarget => "Cargo build output",
            NodeModules => "installed node_modules",
            PythonVenv => "Python virtual environment",
            GoBuildCache => "Go build cache",
            ZigCache => "Zig cache",
            PackageCache => "package download cache",
            HuggingFaceCache => "Hugging Face download cache",
            HaulerStore => "hauler store with its manifest",
            MergedPullRequest => "pull request is merged",
            DanglingImage => "dangling image",
            PullableImage => "unused image that can be pulled again",
            EmptyAnonymousVolume => "empty anonymous volume",
            GoCacheOverLimit => "Go build cache is larger than its limit",
            StandingRemove => "a standing remove rule",
            NoRemote => "git repository with no remote",
            LocalRemote => "git repository with a local remote",
            WorkFiles => "has logs, results or scripts",
            ModelFilesOutsideCache => "model files outside a download cache",
            LargeUnknown => "large item with no known class",
            SmallUnknown => "small item with no known class",
            Old => "old, no other rule",
            ClosedPullRequest => "pull request is closed, not merged",
            NoPullRequest => "worktree with no pull request",
            UncommittedChanges => "worktree has changes that are not committed",
            UnpushedCommits => "branch has commits that are not pushed",
            GitRefused => "git refused to remove the worktree",
            PullRequestUnknown => "pull request state is unknown",
            MergedOtherHead => "pull request is merged with another head commit",
            MainRepository => "main repository of linked worktrees",
            LinkedWorktree => "is or holds a linked git worktree",
            ProcessesUnknown => "the running processes cannot be read",
            ContainersUnknown => "the bind mounts of running containers cannot be read",
            GoCacheUnknown => "go env fails, thus the Go build cache of go is unknown",
            IgnoredRepository => "an ignored directory in the worktree holds a git repository",
            HiddenChange => "a file is marked skip-worktree or assume-unchanged",
            GitRepository => "holds a git repository",
            AgeUnknown => "a part cannot be read, the age is unknown",
            NoSignature => "looks like build output, but has no signature",
            InPlaceVenv => "virtual environment next to other files",
            LocalOnlyImage => "image exists only locally",
            StoppedContainer => "stopped container",
            VolumeSuggest => "volume class is set to suggest",
            OrphanVolume => "no worktree or branch for the volume name",
            KindNode => "volume of a kind node",
        }
    }
}

/// Who started a removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// A rule with a proof, in `clean`.
    Auto,
    /// A person selected the item (`remove`, `approve`).
    Manual,
}

/// The decision of a standing rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Remove,
    Keep,
}

/// True when a person can make a standing rule or a group decision for
/// suggestions of this class. A git repository and a worktree can hold
/// commits that exist nowhere else, thus a person decides about each one.
pub fn standing_rule_allowed(class: Class) -> bool {
    !matches!(class, Class::GitRepository | Class::Worktree)
}

/// A stable ID for a suggestion, a group or a plan entry: 16 hex characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// The ID of a file system item. The device and inode make the ID change
    /// when a new item takes the path of an old one.
    pub fn for_path(path: &Path, device: u64, inode: u64) -> Self {
        Self::hash(&[
            b"path",
            path.as_os_str().as_bytes(),
            &device.to_le_bytes(),
            &inode.to_le_bytes(),
        ])
    }

    /// The ID of an object that has no path, for example
    /// `for_object("podman-image", image_id)`.
    pub fn for_object(kind: &str, name: &str) -> Self {
        Self::hash(&[b"object", kind.as_bytes(), name.as_bytes()])
    }

    /// The ID of a group of similar suggestions.
    pub fn for_group(directory: &Path, class: Class, reason: Reason) -> Self {
        let class = serde_json::to_string(&class).expect("class serializes");
        let reason = serde_json::to_string(&reason).expect("reason serializes");
        Self::hash(&[
            b"group",
            directory.as_os_str().as_bytes(),
            class.as_bytes(),
            reason.as_bytes(),
        ])
    }

    /// The ID of a keep decision for a group of entries: a hash of the
    /// member IDs. The caller sorts them, so that the order of the
    /// arguments has no effect.
    pub fn for_members(sorted: &[ItemId]) -> Self {
        let mut parts: Vec<&[u8]> = vec![b"members"];
        parts.extend(sorted.iter().map(|id| id.0.as_bytes()));
        Self::hash(&parts)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn hash(parts: &[&[u8]]) -> Self {
        let mut hasher = Sha256::new();
        for part in parts {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        let digest = hasher.finalize();
        Self(digest[..8].iter().map(|b| format!("{b:02x}")).collect())
    }
}

impl From<&str> for ItemId {
    fn from(id: &str) -> Self {
        Self(id.to_owned())
    }
}

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The age in whole days, or `None` when the age is unknown.
pub fn age_days(newest_change: Option<Timestamp>, now: Timestamp) -> Option<u64> {
    let seconds = now.duration_since(newest_change?).as_secs();
    Some(u64::try_from(seconds).unwrap_or(0) / 86_400)
}

/// One file system item, as the walk in `fsops` measured it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub path: PathBuf,
    /// Allocated size of all entries. A file with more than one hard link is
    /// counted one time.
    pub bytes: u64,
    /// The newest mtime or ctime of all entries (ADR 0005).
    pub newest_change: Option<Timestamp>,
    /// A part of the item could not be read. Then the age is unknown.
    pub unreadable: bool,
    pub device: u64,
    pub inode: u64,
}

impl Item {
    pub fn id(&self) -> ItemId {
        ItemId::for_path(&self.path, self.device, self.inode)
    }

    /// The newest change time, or `None` when the age is unknown.
    pub fn known_change(&self) -> Option<Timestamp> {
        if self.unreadable {
            None
        } else {
            self.newest_change
        }
    }

    pub fn age_days(&self, now: Timestamp) -> Option<u64> {
        age_days(self.known_change(), now)
    }
}

/// The thing that a plan entry or a suggestion is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub id: ItemId,
    /// A short name for the menu: a file name, an image name, a volume name.
    pub name: String,
    /// The file system path, when the subject has one.
    pub path: Option<PathBuf>,
    pub bytes: u64,
    /// `None` when the age is unknown.
    pub newest_change: Option<Timestamp>,
}

impl Subject {
    /// A subject for a file system item. The name is the file name.
    pub fn from_item(item: &Item) -> Self {
        let name = item
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| item.path.display().to_string());
        Self {
            id: item.id(),
            name,
            path: Some(item.path.clone()),
            bytes: item.bytes,
            newest_change: item.known_change(),
        }
    }
}

/// Evidence that allows an automatic removal (ADR 0002). Only a reason of
/// kind [`ReasonKind::Proof`] makes a `Proof`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    reason: Reason,
    evidence: String,
}

impl Proof {
    /// `evidence` tells what was found, for example the path of the
    /// `CACHEDIR.TAG` file or the URL and head commit of the pull request.
    pub fn new(reason: Reason, evidence: impl Into<String>) -> Option<Self> {
        reason.is_proof().then(|| Self {
            reason,
            evidence: evidence.into(),
        })
    }

    pub fn reason(&self) -> Reason {
        self.reason
    }

    pub fn evidence(&self) -> &str {
        &self.evidence
    }
}

/// One removal step. Each remover of harava has one variant here, so that all
/// removals go through one plan-then-execute path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Remove a file system tree below a root with `fsops::remove_tree`.
    RemoveTree { path: PathBuf, root: PathBuf },
    /// `git worktree remove` (never `--force`), then delete the local branch
    /// when `delete_branch` is true.
    RemoveWorktree {
        repository: PathBuf,
        worktree: PathBuf,
        branch: String,
        /// The commit that the worktree and the branch must still be at.
        head: String,
        /// Delete the local branch after the worktree. Only the merged pull
        /// request proof sets it (ADR 0004): the branch of a suggestion can
        /// be the only reference to its commits.
        #[serde(default)]
        delete_branch: bool,
    },
    /// `podman image rm <id>`. `names` and `repo_digests` are the names and
    /// the repository digests of the image when harava examined it. When
    /// they changed, for example after a `podman tag`, the image is kept.
    PodmanImageRm {
        id: String,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        repo_digests: Vec<String>,
    },
    /// `podman container rm <id>`.
    PodmanContainerRm { id: String },
    /// `podman volume rm <name>` (never `--force`).
    PodmanVolumeRm {
        name: String,
        /// The creation time that podman showed when harava examined the
        /// volume. A volume with the same name and another time is a new
        /// volume, and harava keeps it.
        #[serde(default)]
        created: String,
    },
    /// `go clean -cache`.
    GoCleanCache,
    /// `podman unshare` removal of a tree below a root, for files that a
    /// subuid owns.
    PodmanUnshareRm { path: PathBuf, root: PathBuf },
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntry {
    #[serde(flatten)]
    pub subject: Subject,
    pub action: Action,
    pub class: Class,
    pub reason: Reason,
    pub reason_text: String,
    pub trigger: Trigger,
    /// What the proof found. `None` for a manual entry.
    pub evidence: Option<String>,
}

impl PlanEntry {
    /// An automatic entry. It needs a proof.
    pub fn automatic(subject: Subject, action: Action, class: Class, proof: Proof) -> Self {
        Self {
            subject,
            action,
            class,
            reason: proof.reason,
            reason_text: proof.reason.text().to_owned(),
            trigger: Trigger::Auto,
            evidence: Some(proof.evidence),
        }
    }

    /// An entry that a person selected.
    pub fn manual(subject: Subject, action: Action, class: Class, reason: Reason) -> Self {
        Self {
            subject,
            action,
            class,
            reason,
            reason_text: reason.text().to_owned(),
            trigger: Trigger::Manual,
            evidence: None,
        }
    }
}

/// A list of removal steps. `clean` makes one and executes it, or stores it
/// in `pending.json` in dry-run mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub created: Timestamp,
    pub entries: Vec<PlanEntry>,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|entry| entry.subject.bytes).sum()
    }

    /// A stable ID of the entries, 16 hex characters. `approve` refuses a
    /// plan with a different ID, so that a person approves only the list that
    /// they saw. Two plans with the same entries have the same ID, also when
    /// they have a different `created` time.
    pub fn id(&self) -> String {
        let entries = serde_json::to_vec(&self.entries).expect("plan entries serialize");
        ItemId::hash(&[b"plan", &entries]).0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionKind {
    Item,
    Group,
}

/// A suggested removal: a person decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// For a group: the ID from [`ItemId::for_group`], the common name prefix
    /// of the members followed by `*`, the parent directory, the sum of the
    /// sizes and the newest change of the members.
    #[serde(flatten)]
    pub subject: Subject,
    pub kind: SuggestionKind,
    pub class: Class,
    pub reason: Reason,
    pub reason_text: String,
    /// Whole days since `newest_change`, at the time of the output.
    pub age_days: Option<u64>,
    /// A person can apply one decision to similar suggestions (same parent
    /// directory, class and reason), one time or as a standing rule. Always
    /// `false` for a class that [`standing_rule_allowed`] refuses.
    pub group_decision: bool,
    /// What `remove` runs. `None` for a group, and when harava does not
    /// remove the item itself (then `hint` tells what to do).
    pub action: Option<Action>,
    /// A text for the person, for example `kind delete cluster --name dev`.
    pub hint: Option<String>,
    /// The members of a group, each of kind `item`. Empty for an item.
    pub members: Vec<Suggestion>,
}

impl Suggestion {
    pub fn item(
        subject: Subject,
        class: Class,
        reason: Reason,
        action: Option<Action>,
        now: Timestamp,
    ) -> Self {
        Self {
            age_days: age_days(subject.newest_change, now),
            group_decision: subject.path.is_some() && standing_rule_allowed(class),
            subject,
            kind: SuggestionKind::Item,
            class,
            reason,
            reason_text: reason.text().to_owned(),
            action,
            hint: None,
            members: Vec::new(),
        }
    }

    /// The parent directory, used to group similar suggestions.
    pub fn directory(&self) -> Option<&Path> {
        self.subject.path.as_deref().and_then(Path::parent)
    }

    /// The IDs of the items that a decision on this row covers.
    pub fn member_ids(&self) -> Vec<&ItemId> {
        match self.kind {
            SuggestionKind::Item => vec![&self.subject.id],
            SuggestionKind::Group => self.members.iter().map(|m| &m.subject.id).collect(),
        }
    }
}

/// Puts similar item suggestions (same parent directory, class and reason)
/// into one group row when there are two or more of them. Items that cannot
/// have a group decision stay single rows. The order is: groups and items by
/// size, the largest first.
pub fn group_suggestions(items: Vec<Suggestion>, now: Timestamp) -> Vec<Suggestion> {
    let mut groups: BTreeMap<(PathBuf, Class, Reason), Vec<Suggestion>> = BTreeMap::new();
    let mut rows = Vec::new();
    for item in items {
        match item.directory().filter(|_| item.group_decision) {
            Some(directory) => groups
                .entry((directory.to_path_buf(), item.class, item.reason))
                .or_default()
                .push(item),
            None => rows.push(item),
        }
    }
    for ((directory, class, reason), mut members) in groups {
        if members.len() == 1 {
            rows.append(&mut members);
            continue;
        }
        members.sort_by_key(|m| std::cmp::Reverse(m.subject.bytes));
        // One unknown age makes the age of the group unknown.
        let newest_change = members
            .iter()
            .map(|m| m.subject.newest_change)
            .collect::<Option<Vec<_>>>()
            .and_then(|times| times.into_iter().max());
        let names: Vec<&str> = members.iter().map(|m| m.subject.name.as_str()).collect();
        let subject = Subject {
            id: ItemId::for_group(&directory, class, reason),
            name: format!("{}*", common_prefix(&names)),
            path: Some(directory),
            bytes: members.iter().map(|m| m.subject.bytes).sum(),
            newest_change,
        };
        rows.push(Suggestion {
            age_days: age_days(newest_change, now),
            subject,
            kind: SuggestionKind::Group,
            class,
            reason,
            reason_text: reason.text().to_owned(),
            group_decision: true,
            action: None,
            hint: None,
            members,
        });
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.subject.bytes));
    rows
}

fn common_prefix<'a>(names: &[&'a str]) -> &'a str {
    let Some((first, rest)) = names.split_first() else {
        return "";
    };
    let mut end = first.len();
    for name in rest {
        end = first
            .char_indices()
            .zip(name.chars())
            .take_while(|((_, a), b)| a == b)
            .map(|((i, a), _)| i + a.len_utf8())
            .last()
            .unwrap_or(0)
            .min(end);
    }
    &first[..end]
}

/// One line of `history.jsonl`: one removal, or one removal that a dry run
/// would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub time: Timestamp,
    pub name: String,
    pub path: Option<PathBuf>,
    pub class: Class,
    /// The reason of the plan entry.
    pub rule: Reason,
    /// Bytes freed. In a dry run, the bytes that the removal would free.
    pub bytes: u64,
    pub trigger: Trigger,
    /// A dry run line. The freed sums leave it out.
    pub dry_run: bool,
}

impl HistoryEntry {
    pub fn from_plan_entry(entry: &PlanEntry, time: Timestamp, bytes: u64, dry_run: bool) -> Self {
        Self {
            time,
            name: entry.subject.name.clone(),
            path: entry.subject.path.clone(),
            class: entry.class,
            rule: entry.reason,
            bytes,
            trigger: entry.trigger,
            dry_run,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageKind {
    /// A directory below `$HOME` that harava does not clean.
    Directory,
    /// All Podman images.
    PodmanImages,
    /// All Podman volumes.
    PodmanVolumes,
}

/// One line of "Where is the rest?".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEntry {
    pub kind: UsageKind,
    /// The directory, for kind `directory`.
    pub path: Option<PathBuf>,
    pub bytes: u64,
}

/// The state of the disk for the top bar and the status card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskState {
    Ok,
    BelowTargetReclaimable,
    BelowTargetNothingSafe,
    Paused,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn suggestion(path: &str, bytes: u64, changed: Option<&str>, reason: Reason) -> Suggestion {
        let path = PathBuf::from(path);
        let subject = Subject {
            id: ItemId::for_path(&path, 1, bytes),
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path: Some(path),
            bytes,
            newest_change: changed.map(time),
        };
        Suggestion::item(
            subject,
            Class::Unknown,
            reason,
            None,
            time("2026-11-26T12:00:00Z"),
        )
    }

    #[test]
    fn item_id_is_stable_and_depends_on_inode() {
        let path = Path::new("/home/user/tmp/build");
        let id = ItemId::for_path(path, 2049, 7);
        assert_eq!(id, ItemId::for_path(path, 2049, 7));
        assert_ne!(id, ItemId::for_path(path, 2049, 8));
        assert_eq!(id.as_str().len(), 16);
        assert!(id.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn plan_id_depends_on_the_entries_only() {
        let path = PathBuf::from("/h/tmp/tmpk2j4h1x9");
        let item = Item {
            path: path.clone(),
            bytes: 100,
            newest_change: Some(time("2026-11-20T00:00:00Z")),
            unreadable: false,
            device: 1,
            inode: 2,
        };
        let entry = PlanEntry::automatic(
            Subject::from_item(&item),
            Action::RemoveTree {
                path,
                root: "/h/tmp".into(),
            },
            Class::Temporary,
            Proof::new(Reason::TempName, "tmp and 8 characters").unwrap(),
        );
        let plan = Plan {
            created: time("2026-11-26T12:00:00Z"),
            entries: vec![entry],
        };
        let id = plan.id();
        assert_eq!(id.len(), 16);
        let later = Plan {
            created: time("2026-11-27T12:00:00Z"),
            ..plan.clone()
        };
        assert_eq!(later.id(), id);
        let mut bigger = plan.clone();
        bigger.entries[0].subject.bytes = 101;
        assert_ne!(bigger.id(), id);
        let empty = Plan {
            entries: Vec::new(),
            ..plan
        };
        assert_ne!(empty.id(), id);
    }

    #[test]
    fn proof_needs_a_proof_reason() {
        assert!(Proof::new(Reason::CachedirTag, "target/CACHEDIR.TAG").is_some());
        assert!(Proof::new(Reason::SmallUnknown, "").is_none());
        assert!(Proof::new(Reason::KeepFile, "").is_none());
    }

    #[test]
    fn enums_use_documented_json_names() {
        assert_eq!(serde_json::to_string(&Mode::DryRun).unwrap(), "\"dry-run\"");
        assert_eq!(
            serde_json::to_string(&Reason::HuggingFaceCache).unwrap(),
            "\"hugging_face_cache\""
        );
        assert_eq!(
            serde_json::to_string(&DiskState::BelowTargetNothingSafe).unwrap(),
            "\"below_target_nothing_safe\""
        );
        let action = Action::PodmanVolumeRm {
            name: "myapp-target".into(),
            created: "2026-11-01T10:00:00Z".into(),
        };
        assert_eq!(
            serde_json::to_value(&action).unwrap(),
            serde_json::json!({
                "type": "podman_volume_rm",
                "name": "myapp-target",
                "created": "2026-11-01T10:00:00Z",
            })
        );
    }

    #[test]
    fn age_is_whole_days_and_unknown_without_time() {
        let now = time("2026-11-26T12:00:00Z");
        assert_eq!(age_days(Some(time("2026-11-19T13:00:00Z")), now), Some(6));
        assert_eq!(age_days(Some(time("2026-11-27T00:00:00Z")), now), Some(0));
        assert_eq!(age_days(None, now), None);
    }

    #[test]
    fn git_repositories_and_worktrees_have_no_group_decision() {
        let now = time("2026-11-26T12:00:00Z");
        for class in [Class::GitRepository, Class::Worktree] {
            assert!(!standing_rule_allowed(class));
            let mut item = suggestion("/h/tmp/a1", 1, None, Reason::NoRemote);
            item = Suggestion::item(item.subject, class, item.reason, None, now);
            assert!(!item.group_decision, "{class:?}");
        }
        assert!(standing_rule_allowed(Class::Unknown));
        let two = vec![
            Suggestion::item(
                suggestion("/h/tmp/r1", 1, None, Reason::NoRemote).subject,
                Class::GitRepository,
                Reason::NoRemote,
                None,
                now,
            ),
            Suggestion::item(
                suggestion("/h/tmp/r2", 1, None, Reason::NoRemote).subject,
                Class::GitRepository,
                Reason::NoRemote,
                None,
                now,
            ),
        ];
        let rows = group_suggestions(two, now);
        assert_eq!(rows.len(), 2, "each repository is decided alone");
        assert!(rows.iter().all(|row| row.kind == SuggestionKind::Item));
    }

    #[test]
    fn similar_suggestions_become_one_group() {
        let now = time("2026-11-26T12:00:00Z");
        let rows = group_suggestions(
            vec![
                suggestion(
                    "/h/tmp/myapp-logs",
                    10,
                    Some("2026-11-01T00:00:00Z"),
                    Reason::Old,
                ),
                suggestion(
                    "/h/tmp/myapp-data",
                    30,
                    Some("2026-11-10T00:00:00Z"),
                    Reason::Old,
                ),
                suggestion(
                    "/h/tmp/other",
                    5,
                    Some("2026-11-01T00:00:00Z"),
                    Reason::WorkFiles,
                ),
            ],
            now,
        );
        assert_eq!(rows.len(), 2);
        let group = &rows[0];
        assert_eq!(group.kind, SuggestionKind::Group);
        assert_eq!(group.subject.name, "myapp-*");
        assert_eq!(group.subject.bytes, 40);
        assert_eq!(group.subject.path.as_deref(), Some(Path::new("/h/tmp")));
        assert_eq!(group.age_days, Some(16));
        assert_eq!(group.member_ids().len(), 2);
        assert_eq!(rows[1].kind, SuggestionKind::Item);
    }

    #[test]
    fn one_unknown_age_makes_the_group_age_unknown() {
        let now = time("2026-11-26T12:00:00Z");
        let rows = group_suggestions(
            vec![
                suggestion("/h/tmp/a1", 1, Some("2026-11-01T00:00:00Z"), Reason::Old),
                suggestion("/h/tmp/a2", 1, None, Reason::Old),
            ],
            now,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject.newest_change, None);
        assert_eq!(rows[0].age_days, None);
    }

    #[test]
    fn common_prefix_handles_no_common_part() {
        assert_eq!(common_prefix(&["abc", "abd"]), "ab");
        assert_eq!(common_prefix(&["abc", "xyz"]), "");
        assert_eq!(common_prefix(&["äx", "äy"]), "ä");
    }
}
