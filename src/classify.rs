//! Classification: decides for each item in a root whether to keep it,
//! remove it automatically, give it to the worktree module, or suggest it
//! (docs/rules.md, ADR 0002, ADR 0005).
//!
//! The input is plain values ([`Inputs`]), so that a test needs no real
//! system state. [`classify_root`] examines all top-level items of a root.
//! [`classify_path`] examines one item again, so that `approve` and
//! `remove` can check that it did not change.
//!
//! The rule order for each item:
//!
//! 1. Keep rules: `.keep`, `.keep-until`, exceptions, keep decisions, a
//!    live process, a container mount, the `claude-` prefix. A keep
//!    protects the whole item.
//! 2. A linked worktree goes to the worktree module (merged pull request).
//! 3. A proof (temporary name, signature, model cache), only for the
//!    directory that has it, when the directory is old enough and holds no
//!    git repository.
//! 4. Suggestion conditions, then standing rules: "keep" first, then
//!    "remove". A standing rule needs the class and the reason of the
//!    suggestion, thus it comes last.

mod git;
mod names;
mod process;
pub mod signature;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::config::{self, Config, Policy, Root};
use crate::fsops::{self, DirVisit, EntryKind, MountTable, Visit, Walk};
use crate::model::{
    self, Action, Class, Decision, Item, ItemId, PlanEntry, Proof, Reason, Subject, Suggestion,
    age_days,
};
use crate::paths::Paths;
use crate::stop::StopFlag;

pub use git::is_repository_path;
pub use names::{is_temporary_name, needs_podman_unshare};
pub use process::{FileKey, HeldFiles, held_files};
use signature::{DirMatch, Signature};

/// How deep the classifier searches for signatures, model files and work
/// files below an item or a worktree. Depth 0 is the item itself. Below a
/// directory with a signature, the classifier searches for git
/// repositories to the same depth.
pub const SIGNATURE_DEPTH: usize = 4;

/// How deep the classifier searches for worktrees below a top-level item of
/// a `worktrees` root. Depth 0 is the top-level item itself.
pub const WORKTREE_DEPTH: usize = 2;

/// The name prefix of the live temporary directories of a coding agent.
const PROTECTED_PREFIX: &str = "claude-";

/// The default places of the tool storage that only its own tool removes
/// (ADR 0002): the Podman storage, the Go build cache and the Go module
/// cache. The classifier skips them, also when they are below a root.
pub const TOOL_STORAGE: [&str; 3] = [
    "~/.local/share/containers",
    "~/.cache/go-build",
    "~/go/pkg/mod",
];

/// The hint of a suggestion that is or holds a linked worktree. Only `git`
/// removes a worktree correctly, and only `git` can refuse when the
/// worktree has work in it.
const LINKED_WORKTREE_HINT: &str = "remove the linked worktree with git worktree remove, \
     then harava examines the rest of the item again";

/// Everything that the classifier reads, other than the files below the
/// root.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub config: &'a Config,
    /// Expands `~` in the roots and the exceptions.
    pub paths: &'a Paths,
    pub now: Timestamp,
    /// The local time zone, normally `TimeZone::system()`. A `.keep-until`
    /// date ends at the end of the day in this time zone.
    pub time_zone: &'a TimeZone,
    pub mounts: &'a MountTable,
    /// The item IDs of the keep decisions that did not end, also the
    /// members of a group decision.
    pub keep_ids: &'a HashSet<ItemId>,
    /// The files and directories that live processes use, from
    /// [`held_files`]. When it has a problem, no removal is automatic: each
    /// one is a suggestion with the reason `processes_unknown`.
    pub held: &'a HeldFiles,
    /// The source paths of the bind mounts of running containers.
    pub bind_sources: &'a [PathBuf],
    /// Linked worktrees that the worktree module cannot examine, for example
    /// because their main repository is gone. The classifier does not give
    /// them to the worktree module again. In an `all` root it applies the
    /// suggestion conditions to them, with no proof for the worktree itself.
    pub unreadable_worktrees: &'a HashSet<PathBuf>,
    /// Tool storage that only its own tool removes, in addition to
    /// [`TOOL_STORAGE`]: the Podman `graphRoot` and `volumePath`, and the Go
    /// `GOCACHE` and `GOMODCACHE`. An item that is, holds or is in one of
    /// these paths is skipped.
    pub protected: &'a [PathBuf],
    /// Checked during directory walks so a stop request interrupts a slow
    /// recheck.
    pub stop: &'a StopFlag,
}

/// The result for one root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootScan {
    /// The canonical path of the root.
    pub root: PathBuf,
    /// Removals with a proof, each old enough. Each has a `remove_tree` or
    /// `podman_unshare_rm` action.
    pub automatic: Vec<PlanEntry>,
    /// Item suggestions, not grouped. Group them with
    /// `model::group_suggestions` after the suggestions of all roots and
    /// modules are together.
    pub suggestions: Vec<Suggestion>,
    /// Linked worktrees. The worktree module decides about them (ADR 0004).
    /// Build output in a worktree is in `automatic`. It is no longer
    /// necessary when the worktree module removes the worktree.
    pub worktrees: Vec<WorktreeCandidate>,
    pub kept: Vec<Kept>,
    pub skipped: Vec<Skipped>,
    /// The size of all top-level items that the classifier measured.
    pub scanned_bytes: u64,
}

/// A linked worktree for the worktree module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCandidate {
    /// The worktree, measured: path, size, newest change, device and inode.
    pub item: Item,
    /// The canonical root.
    pub root: PathBuf,
    /// The git directory from the `.git` file of the worktree.
    pub gitdir: PathBuf,
}

/// An item that a keep rule protects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub path: PathBuf,
    pub bytes: u64,
    /// A reason of kind `Keep`.
    pub reason: Reason,
}

/// An item that the classifier did not examine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub path: PathBuf,
    pub why: String,
    /// True when the item is, holds or is in tool storage.
    pub tool_storage: bool,
}

/// The result of [`classify_path`] for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Automatic(PlanEntry),
    Suggestion(Suggestion),
    Worktree(WorktreeCandidate),
    /// A keep rule protects the path or an item that holds it.
    Kept(Kept),
    Skipped(Skipped),
    /// The item exists, but no rule applies now (for example it is too new).
    Nothing,
    /// The path or the root does not exist.
    Missing,
}

/// Classifies all top-level items of `root`. A root that does not exist
/// gives an empty result.
pub fn classify_root(root: &Root, inputs: &Inputs<'_>) -> io::Result<RootScan> {
    let Some(scanner) = Scanner::new(root, inputs)? else {
        return Ok(RootScan::default());
    };
    let mut scan = RootScan {
        root: scanner.root_path.clone(),
        ..RootScan::default()
    };
    let mut names: Vec<_> = fs::read_dir(&scanner.root_path)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .collect();
    names.sort();
    for name in names {
        scanner.scan_item(&scanner.root_path.join(name), &mut scan);
    }
    Ok(scan)
}

/// Classifies one path again: a top-level item, a directory with a proof in
/// an item, or a worktree. The classifier examines the top-level item that
/// holds the path with the same rules as [`classify_root`], and returns
/// the result for the path. The caller compares the ID, the class, the
/// reason and the newest change with what the person saw.
pub fn classify_path(path: &Path, root: &Root, inputs: &Inputs<'_>) -> io::Result<Verdict> {
    let Some(scanner) = Scanner::new(root, inputs)? else {
        return Ok(Verdict::Missing);
    };
    let path = match fsops::canonical_parent(path) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Verdict::Missing),
        Err(error) => return Err(error),
    };
    let first = path
        .strip_prefix(&scanner.root_path)
        .ok()
        .and_then(|relative| relative.components().next())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is not below the root {}",
                    path.display(),
                    scanner.root_path.display()
                ),
            )
        })?;
    if fs::symlink_metadata(&path).is_err() {
        return Ok(Verdict::Missing);
    }
    let mut scan = RootScan {
        root: scanner.root_path.clone(),
        ..RootScan::default()
    };
    scanner.scan_item(&scanner.root_path.join(first), &mut scan);
    Ok(scan.verdict_for(&path))
}

impl RootScan {
    fn verdict_for(self, path: &Path) -> Verdict {
        let is = |p: Option<&Path>| p == Some(path);
        if let Some(entry) = self
            .automatic
            .into_iter()
            .find(|e| is(e.subject.path.as_deref()))
        {
            return Verdict::Automatic(entry);
        }
        if let Some(found) = self
            .suggestions
            .into_iter()
            .find(|s| is(s.subject.path.as_deref()))
        {
            return Verdict::Suggestion(found);
        }
        if let Some(found) = self.worktrees.into_iter().find(|w| w.item.path == path) {
            return Verdict::Worktree(found);
        }
        if let Some(found) = self.kept.into_iter().find(|k| path.starts_with(&k.path)) {
            return Verdict::Kept(found);
        }
        if let Some(found) = self.skipped.into_iter().find(|s| path.starts_with(&s.path)) {
            return Verdict::Skipped(found);
        }
        Verdict::Nothing
    }
}

/// The values for one root, prepared one time.
struct Scanner<'a> {
    inputs: &'a Inputs<'a>,
    root: &'a Root,
    root_path: PathBuf,
    /// The root as the config writes it, with `~` expanded. Exceptions can
    /// use this form when the root is a symbolic link.
    root_as_configured: PathBuf,
    root_device: u64,
    exceptions: GlobSet,
    /// The exception patterns with `~` expanded, for [`Self::exception_below`].
    exception_patterns: Vec<String>,
    bind_sources: Vec<PathBuf>,
    other_roots: Vec<PathBuf>,
    /// [`TOOL_STORAGE`] and [`Inputs::protected`], canonical when they
    /// exist.
    protected: Vec<PathBuf>,
    today: Date,
}

impl<'a> Scanner<'a> {
    fn new(root: &'a Root, inputs: &'a Inputs<'a>) -> io::Result<Option<Self>> {
        let root_as_configured = root.path(inputs.paths);
        // The checks of the config again: a symbolic link in the path can
        // change after the config check, and make the root a wide
        // directory.
        let root_path = match config::resolve_root(root, inputs.paths) {
            Ok(Some(path)) => path,
            Ok(None) => return Ok(None),
            Err(error) => return Err(io::Error::other(format!("{error:#}"))),
        };
        let root_device = fs::metadata(&root_path)?.dev();
        let mut exceptions = GlobSetBuilder::new();
        let mut exception_patterns = Vec::new();
        for pattern in inputs
            .config
            .exceptions
            .iter()
            .flat_map(|p| exception_forms(p))
        {
            let expanded = inputs.paths.expand(pattern).to_string_lossy().into_owned();
            let glob = GlobBuilder::new(&expanded).literal_separator(true).build();
            // The config check refuses a pattern that is not a glob.
            if let Ok(glob) = glob {
                exceptions.add(glob);
            }
            exception_patterns.push(expanded);
        }
        let canonical = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let other_roots = inputs
            .config
            .roots
            .iter()
            .map(|other| canonical(&other.path(inputs.paths)))
            .filter(|other| *other != root_path)
            .collect();
        let protected = TOOL_STORAGE
            .iter()
            .map(|storage| inputs.paths.expand(storage))
            .chain(inputs.protected.iter().cloned())
            .map(|path| canonical(&path))
            .collect();
        Ok(Some(Self {
            inputs,
            root,
            root_as_configured,
            root_device,
            exceptions: exceptions.build().unwrap_or_else(|_| GlobSet::empty()),
            exception_patterns,
            bind_sources: inputs.bind_sources.iter().map(|p| canonical(p)).collect(),
            other_roots,
            protected,
            today: inputs.time_zone.to_datetime(inputs.now).date(),
            root_path,
        }))
    }

    fn policy(&self) -> Policy {
        self.root.policy
    }

    /// True when the policy of the root allows an automatic removal of this
    /// class.
    fn allows(&self, class: Class) -> bool {
        match self.policy() {
            Policy::All => true,
            Policy::Worktrees | Policy::BuildOutput => class == Class::BuildOutput,
            Policy::SuggestOnly => false,
        }
    }

    fn scan_item(&self, path: &Path, scan: &mut RootScan) {
        let skip = |why: &str| Skipped {
            path: path.to_owned(),
            why: why.to_owned(),
            tool_storage: false,
        };
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|_| path.to_str().is_some())
        else {
            scan.skipped.push(skip("the path is not valid UTF-8"));
            return;
        };
        if self.other_roots.iter().any(|other| other.starts_with(path)) {
            scan.skipped
                .push(skip("another root is at or below this item"));
            return;
        }
        let tool_storage =
            |storage: &PathBuf| storage.starts_with(path) || path.starts_with(storage);
        if self.protected.iter().any(tool_storage) {
            scan.skipped.push(Skipped {
                tool_storage: true,
                ..skip("tool storage is at, below or above this item: only its own tool removes it")
            });
            return;
        }
        if name == ".git" {
            scan.skipped
                .push(skip("the git directory or file of the root"));
            return;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                scan.skipped.push(skip(&error.to_string()));
                return;
            }
        };
        if meta.is_dir() && self.inputs.mounts.is_mount_point(path) {
            scan.skipped.push(skip("the item is a mount point"));
            return;
        }
        if meta.dev() != self.root_device {
            scan.skipped
                .push(skip("the item is on another file system"));
            return;
        }
        if name == ".keep" || name == ".keep-until" {
            scan.kept.push(Kept {
                path: path.to_owned(),
                bytes: meta.blocks() * 512,
                reason: Reason::KeepFile,
            });
            return;
        }

        let worktree_mode = self.policy() == Policy::Worktrees;
        let mut survey = Survey::new(worktree_mode);
        // The search for git repositories below a signature goes deeper
        // than the search for signatures.
        let depth = if worktree_mode {
            WORKTREE_DEPTH + 2 * SIGNATURE_DEPTH
        } else {
            2 * SIGNATURE_DEPTH
        };
        let keep_ids = self.inputs.keep_ids;
        let visit = |dir: &DirVisit<'_>| {
            // A kept directory keeps the item that holds it, also when it
            // is not a directory with a proof now.
            if dir.depth > 0
                && !keep_ids.is_empty()
                && keep_ids.contains(&ItemId::for_path(dir.path, dir.device, dir.inode))
            {
                survey.kept.push(dir.path.to_owned());
            }
            survey.visit(dir)
        };
        let walk = match fsops::walk_until(path, self.inputs.mounts, self.inputs.stop, depth, visit)
        {
            Ok(walk) => walk,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::Interrupted
                ) =>
            {
                return;
            }
            Err(error) => {
                scan.skipped.push(skip(&error.to_string()));
                return;
            }
        };
        if meta.is_file() {
            survey.work_files = names::is_work_file(name);
            survey.model_files = names::is_model_file(name);
        }
        scan.scanned_bytes += walk.item.bytes;
        let mut result = ItemResult::default();
        if worktree_mode {
            self.decide_worktree_root_item(walk, survey, &mut result);
        } else {
            self.decide_item(name, walk, survey, &mut result);
        }
        if let Some(problem) = self.inputs.held.problem() {
            result.demote(problem, self.inputs.now);
        }
        result.add_to(scan);
    }

    /// The rules for a top-level item of an `all`, `build-output` or
    /// `suggest-only` root.
    fn decide_item(&self, name: &str, walk: Walk, survey: Survey, result: &mut ItemResult) {
        let item = walk.item;
        let top = survey.units.first();
        let kept = &survey.kept;
        if let Some(reason) = self.keep_reason(&item, top.map(|unit| &unit.facts), true) {
            result.keep(&item, reason);
            return;
        }
        let mut marked = by_path(walk.marked);
        let mut nested = ItemResult::default();
        for proven in &survey.proven {
            if let Some(dir) = marked.remove(&proven.path) {
                let source = ProofSource::Signature(proven.signature.clone());
                self.decide_proven(&dir, &source, false, &proven.git, kept, &mut nested);
            }
        }

        let worktree = top
            .and_then(|unit| unit.facts.gitdir.clone())
            .filter(|_| self.policy() == Policy::All);
        if let Some(gitdir) = worktree.clone()
            && !self.inputs.unreadable_worktrees.contains(&item.path)
        {
            if self.exception_below(&item.path).is_some() {
                result.keep(&item, Reason::Exception);
                result.append(nested);
                return;
            }
            if kept_below(&item.path, kept).is_some() {
                result.keep(&item, Reason::KeepDecision);
                result.append(nested);
                return;
            }
            result.worktrees.push(WorktreeCandidate {
                item,
                root: self.root_path.clone(),
                gitdir,
            });
            result.append(nested);
            return;
        }

        // A linked worktree that the worktree module cannot examine gets the
        // suggestion conditions, never a proof of its own.
        let own = if worktree.is_some() {
            None
        } else if names::is_temporary_name(name) {
            Some(ProofSource::TemporaryName(name.to_owned()))
        } else {
            match top.and_then(|unit| unit.facts.own.clone()) {
                Some(DirMatch::Signature(signature)) => Some(ProofSource::Signature(signature)),
                _ => None,
            }
        };
        let unshare = names::needs_podman_unshare(name);
        let git = &survey.git;
        // A repository in the item stops the proof of the whole item (ADR
        // 0002). In an `all` or `suggest-only` root the item is then an item
        // suggestion. A `build-output` root has no item suggestions, thus
        // `decide_proven` makes the suggestion.
        if let Some(own) = &own
            && self.allows(own.class())
            && (!git.repository || self.policy() == Policy::BuildOutput)
        {
            let mut whole = ItemResult::default();
            self.decide_proven(&item, own, unshare, git, kept, &mut whole);
            if whole.automatic.is_empty() && whole.kept.is_empty() {
                result.append(nested);
            }
            result.append(whole);
            return;
        }

        if !matches!(self.policy(), Policy::All | Policy::SuggestOnly) {
            result.append(nested);
            return;
        }
        let removed: u64 = nested.automatic.iter().map(|e| e.subject.bytes).sum();
        let remaining = item.bytes.saturating_sub(removed);
        let own_class = own.as_ref().map(ProofSource::class);
        let kind = self.suggestion_reason(name, top, &survey, remaining, own_class);
        let mut subject = Subject::from_item(&item);
        subject.bytes = remaining;
        let removal = self.removal(&item.path, unshare, git, kept);
        let mut whole = ItemResult::default();
        self.decide_suggestion(&item, subject, kind, removal, &mut whole);
        if whole.kept.is_empty() {
            result.append(nested);
        }
        result.append(whole);
    }

    /// The rules for a top-level item of a `worktrees` root: worktrees, and
    /// build output in them.
    fn decide_worktree_root_item(&self, walk: Walk, survey: Survey, result: &mut ItemResult) {
        let item = walk.item;
        let top = survey.units.first().filter(|unit| unit.depth == 0);
        // A process in one worktree must not keep the other worktrees, so
        // the process and container checks are done for each worktree.
        if let Some(reason) = self.keep_reason(&item, top.map(|unit| &unit.facts), false) {
            result.keep(&item, reason);
            return;
        }
        let mut marked = by_path(walk.marked);
        for (index, unit) in survey.units.iter().enumerate() {
            let Some(gitdir) = unit.facts.gitdir.clone() else {
                continue;
            };
            let worktree = if unit.depth == 0 {
                item.clone()
            } else {
                match marked.remove(&unit.path) {
                    Some(worktree) => worktree,
                    None => continue,
                }
            };
            if let Some(reason) = self.keep_reason(&worktree, Some(&unit.facts), true) {
                result.keep(&worktree, reason);
                continue;
            }
            for proven in survey.proven.iter().filter(|p| p.unit == index) {
                if let Some(dir) = marked.remove(&proven.path) {
                    let source = ProofSource::Signature(proven.signature.clone());
                    self.decide_proven(&dir, &source, false, &proven.git, &survey.kept, result);
                }
            }
            // A `worktrees` root gives no item suggestions, thus a worktree
            // that the worktree module cannot examine only keeps its build
            // output rules.
            if self.inputs.unreadable_worktrees.contains(&worktree.path) {
                continue;
            }
            // `git worktree remove` would delete the kept directory.
            if kept_below(&worktree.path, &survey.kept).is_some() {
                result.keep(&worktree, Reason::KeepDecision);
                continue;
            }
            // `git worktree remove` would delete the excepted path.
            if self.exception_below(&worktree.path).is_some() {
                result.keep(&worktree, Reason::Exception);
                continue;
            }
            result.worktrees.push(WorktreeCandidate {
                item: worktree,
                root: self.root_path.clone(),
                gitdir,
            });
        }
    }

    /// A directory with a proof: automatic when old enough, a suggestion
    /// when its age is unknown, else nothing. `git` tells the repositories
    /// below the directory: one of them makes the directory a suggestion.
    fn decide_proven(
        &self,
        dir: &Item,
        source: &ProofSource,
        unshare: bool,
        git: &GitSummary,
        kept: &[PathBuf],
        result: &mut ItemResult,
    ) {
        if !self.allows(source.class()) {
            return;
        }
        if let Some(reason) = self.keep_reason(dir, None, false) {
            result.keep(dir, reason);
            return;
        }
        if self.exception_below(&dir.path).is_some() {
            result.keep(dir, Reason::Exception);
            return;
        }
        if kept_below(&dir.path, kept).is_some() {
            result.keep(dir, Reason::KeepDecision);
            return;
        }
        let subject = Subject::from_item(dir);
        if let Some(kind) = git.suggestion() {
            let removal = self.removal(&dir.path, unshare, git, kept);
            self.decide_suggestion(dir, subject, kind, removal, result);
            return;
        }
        match dir.age_days(self.inputs.now) {
            Some(age) if age >= u64::from(self.age_limit(source)) => {
                result.automatic.push(PlanEntry::automatic(
                    subject,
                    self.action(&dir.path, unshare),
                    source.class(),
                    source.proof(),
                ));
            }
            Some(_) => {}
            None => {
                let kind = (source.class(), Reason::AgeUnknown);
                let removal = self.removal(&dir.path, unshare, git, kept);
                self.decide_suggestion(dir, subject, kind, removal, result);
            }
        }
    }

    /// The last steps for a suggestion: standing rules and the minimum
    /// age of a suggestion. `kind` is the class and the reason.
    fn decide_suggestion(
        &self,
        item: &Item,
        subject: Subject,
        (class, reason): (Class, Reason),
        removal: Removal,
        result: &mut ItemResult,
    ) {
        let config = self.inputs.config;
        let directory = item.path.parent();
        let rule = |decision| {
            config.standing_rules.iter().find(|rule| {
                rule.decision == decision
                    && Some(rule.directory.as_path()) == directory
                    && rule.class == class
                    && rule.reason == reason
            })
        };
        if rule(Decision::Keep).is_some() {
            result.keep(item, Reason::StandingKeep);
            return;
        }
        let age = item.age_days(self.inputs.now);
        if let Some(rule) = rule(Decision::Remove)
            && let Some(action) = &removal.action
            && model::standing_rule_allowed(class)
            && self.policy() != Policy::SuggestOnly
            && reason != Reason::AgeUnknown
            && age.is_some_and(|age| age >= u64::from(self.class_age_limit(class)))
        {
            let proof = Proof::new(Reason::StandingRemove, format!("standing rule {}", rule.id))
                .expect("standing_remove is a proof");
            result
                .automatic
                .push(PlanEntry::automatic(subject, action.clone(), class, proof));
            return;
        }
        // When a part cannot be read, the newest change of the readable
        // part is still a lower limit: a new item is not suggested.
        let lower_limit = age_days(item.newest_change, self.inputs.now);
        if lower_limit.is_none_or(|age| age >= u64::from(config.age_days.suggestion)) {
            let mut suggestion =
                Suggestion::item(subject, class, reason, removal.action, self.inputs.now);
            suggestion.hint = removal.hint;
            result.suggestions.push(suggestion);
        }
    }

    /// The suggestion conditions in their order.
    fn suggestion_reason(
        &self,
        name: &str,
        top: Option<&Unit>,
        survey: &Survey,
        bytes: u64,
        own_class: Option<Class>,
    ) -> (Class, Reason) {
        if let Some(kind) = survey.git.suggestion() {
            return kind;
        }
        if survey.work_files {
            return (Class::WorkFiles, Reason::WorkFiles);
        }
        if survey.model_files {
            return (Class::ModelFiles, Reason::ModelFilesOutsideCache);
        }
        if let Some(DirMatch::Hint { class, reason }) = top.and_then(|unit| unit.facts.own.clone())
        {
            return (class, reason);
        }
        if names::looks_like_build_output(name) {
            return (Class::BuildOutput, Reason::NoSignature);
        }
        // A proof that the policy of the root does not allow.
        if let Some(class) = own_class {
            return (class, Reason::Old);
        }
        if bytes >= self.inputs.config.unknown_size_limit.0 {
            (Class::Unknown, Reason::LargeUnknown)
        } else {
            (Class::Unknown, Reason::SmallUnknown)
        }
    }

    /// The keep rules, except standing "keep" rules (they need the class and
    /// reason, see [`Self::decide_suggestion`]). `facts` are the `.keep`
    /// files at the top of the item. `use_processes` is false for a
    /// directory whose processes were already checked with a larger item,
    /// and for a directory that holds worktrees (each worktree is checked
    /// alone).
    fn keep_reason(
        &self,
        item: &Item,
        facts: Option<&Facts>,
        use_processes: bool,
    ) -> Option<Reason> {
        if let Some(facts) = facts {
            if facts.keep_file {
                return Some(Reason::KeepFile);
            }
            if facts
                .keep_until
                .is_some_and(|until| until.keeps(self.today))
            {
                return Some(Reason::KeepUntil);
            }
        }
        if self.is_exception(&item.path) {
            return Some(Reason::Exception);
        }
        if self.inputs.keep_ids.contains(&item.id()) {
            return Some(Reason::KeepDecision);
        }
        if use_processes {
            if self.inputs.held.contains(&(item.device, item.inode)) {
                return Some(Reason::LiveProcess);
            }
            let mounted = self
                .bind_sources
                .iter()
                .any(|source| source.starts_with(&item.path) || item.path.starts_with(source));
            if mounted {
                return Some(Reason::ContainerMount);
            }
        }
        let name = item.path.file_name().and_then(|n| n.to_str());
        if name.is_some_and(|name| name.starts_with(PROTECTED_PREFIX)) {
            return Some(Reason::ProtectedName);
        }
        None
    }

    /// True when an exception matches the path or a directory above it, in
    /// the canonical form or in the form of the config.
    fn is_exception(&self, path: &Path) -> bool {
        let configured = path
            .strip_prefix(&self.root_path)
            .map(|relative| self.root_as_configured.join(relative));
        [Ok(path.to_owned()), configured]
            .into_iter()
            .flatten()
            .any(|form| form.ancestors().any(|p| self.exceptions.is_match(p)))
    }

    /// A path below `dir` that an exception matches, or `None`. A removal
    /// of `dir` would delete that path. The search goes only where a pattern
    /// can still match, does not follow symbolic links, and counts a
    /// directory that cannot be read as a match.
    fn exception_below(&self, dir: &Path) -> Option<PathBuf> {
        let configured = dir
            .strip_prefix(&self.root_path)
            .ok()
            .map(|relative| self.root_as_configured.join(relative));
        let mut search_all = false;
        for pattern in &self.exception_patterns {
            for form in [Some(dir), configured.as_deref()].into_iter().flatten() {
                match rest_below(pattern, form) {
                    Below::No => {}
                    Below::Fixed(rest) => {
                        if let Some(found) = find_fixed(dir, &rest) {
                            return Some(found);
                        }
                    }
                    Below::Any => search_all = true,
                }
            }
        }
        if search_all { self.find_any(dir) } else { None }
    }

    /// A path below `dir` that an exception matches, for a pattern with
    /// `**`. The search stays on the file system of `dir`.
    fn find_any(&self, dir: &Path) -> Option<PathBuf> {
        let device = fs::symlink_metadata(dir).ok()?.dev();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(listing) = fs::read_dir(&dir) else {
                return Some(dir);
            };
            for entry in listing.filter_map(Result::ok) {
                let path = entry.path();
                if self.is_exception(&path) {
                    return Some(path);
                }
                // The metadata of a directory entry does not follow a
                // symbolic link.
                if entry
                    .metadata()
                    .is_ok_and(|meta| meta.is_dir() && meta.dev() == device)
                {
                    stack.push(path);
                }
            }
        }
        None
    }

    /// How a person can remove the item at `path`. `unshare` is true for the
    /// temporary directories of Podman and Buildah, whose files can belong
    /// to a subuid. An item that is or holds a linked worktree has no
    /// action: only the worktree module removes a worktree. An item that
    /// holds an excepted or a kept directory has no action either.
    fn removal(&self, path: &Path, unshare: bool, git: &GitSummary, kept: &[PathBuf]) -> Removal {
        if git.linked_worktree {
            Removal {
                action: None,
                hint: Some(LINKED_WORKTREE_HINT.to_owned()),
            }
        } else if let Some(excepted) = self.exception_below(path) {
            Removal {
                action: None,
                hint: Some(format!(
                    "an exception in the config keeps {}, thus harava does not remove the item \
                     that holds it",
                    self.inputs.paths.display(&excepted)
                )),
            }
        } else if let Some(kept) = kept_below(path, kept) {
            Removal {
                action: None,
                hint: Some(format!(
                    "a keep decision keeps {}, thus harava does not remove the item that holds it",
                    self.inputs.paths.display(kept)
                )),
            }
        } else {
            Removal {
                action: Some(self.action(path, unshare)),
                hint: None,
            }
        }
    }

    fn action(&self, path: &Path, unshare: bool) -> Action {
        let (path, root) = (path.to_owned(), self.root_path.clone());
        if unshare {
            Action::PodmanUnshareRm { path, root }
        } else {
            Action::RemoveTree { path, root }
        }
    }

    fn age_limit(&self, source: &ProofSource) -> u32 {
        let ages = &self.inputs.config.age_days;
        match source {
            ProofSource::TemporaryName(_) => ages.temporary,
            ProofSource::Signature(signature) => {
                signature.age_limit_days(ages, self.root.build_output_age_days())
            }
        }
    }

    /// The age limit of a class, for a standing "remove" rule.
    fn class_age_limit(&self, class: Class) -> u32 {
        let ages = &self.inputs.config.age_days;
        match class {
            Class::Temporary => ages.temporary,
            Class::BuildOutput => self.root.build_output_age_days(),
            Class::ModelCache => ages.model_cache,
            _ => ages.unknown,
        }
    }
}

/// Where an exception pattern can match below a path.
enum Below<'p> {
    /// Not below the path: the pattern does not match its start, or it
    /// matches the path itself or a directory above it.
    No,
    /// These components below the path, with no `**`.
    Fixed(Vec<&'p str>),
    /// At any depth, because of a `**`.
    Any,
}

/// Compares the components of `path` with the first components of the
/// pattern, one by one.
fn rest_below<'p>(pattern: &'p str, path: &Path) -> Below<'p> {
    let mut parts = pattern.split('/').filter(|part| !part.is_empty());
    let names = path.components().filter_map(|component| match component {
        std::path::Component::Normal(name) => Some(name),
        _ => None,
    });
    for name in names {
        let Some(part) = parts.next() else {
            return Below::No;
        };
        if part.contains("**") {
            return Below::Any;
        }
        if !component_matches(part, name) {
            return Below::No;
        }
    }
    let rest: Vec<&str> = parts.collect();
    if rest.is_empty() {
        Below::No
    } else if rest.iter().any(|part| part.contains("**")) {
        Below::Any
    } else {
        Below::Fixed(rest)
    }
}

/// True when one component of a pattern matches a file name. A part that
/// is not a glob alone, for example a `{a/b,c}` that the split cut, can
/// match.
fn component_matches(part: &str, name: &std::ffi::OsStr) -> bool {
    match GlobBuilder::new(part).literal_separator(true).build() {
        Ok(glob) => glob.compile_matcher().is_match(Path::new(name)),
        Err(_) => true,
    }
}

/// The first path below `dir` whose components match `rest`. A directory
/// that cannot be read counts as a match.
fn find_fixed(dir: &Path, rest: &[&str]) -> Option<PathBuf> {
    let (part, below) = rest.split_first()?;
    let Ok(listing) = fs::read_dir(dir) else {
        return Some(dir.to_owned());
    };
    for entry in listing.filter_map(Result::ok) {
        if !component_matches(part, &entry.file_name()) {
            continue;
        }
        let path = entry.path();
        if below.is_empty() {
            return Some(path);
        }
        // The file type of a directory entry does not follow a symbolic
        // link.
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Some(found) = find_fixed(&path, below)
        {
            return Some(found);
        }
    }
    None
}

/// The globs of one exception. A path has no `/` at the end, thus `X/` is
/// `X`. `X/**` also matches `X` itself, because a person who keeps all
/// below `X` also keeps `X`.
fn exception_forms(pattern: &str) -> Vec<&str> {
    let pattern = match pattern.trim_end_matches('/') {
        "" => pattern,
        trimmed => trimmed,
    };
    match pattern.strip_suffix("/**") {
        Some(directory) if !directory.is_empty() => vec![pattern, directory],
        _ => vec![pattern],
    }
}

fn by_path(items: Vec<Item>) -> HashMap<PathBuf, Item> {
    items
        .into_iter()
        .map(|item| (item.path.clone(), item))
        .collect()
}

/// What proves a removal.
#[derive(Debug, Clone)]
enum ProofSource {
    TemporaryName(String),
    Signature(Signature),
}

impl ProofSource {
    fn class(&self) -> Class {
        match self {
            Self::TemporaryName(_) => Class::Temporary,
            Self::Signature(signature) => signature.class,
        }
    }

    fn proof(&self) -> Proof {
        match self {
            Self::TemporaryName(name) => {
                Proof::new(Reason::TempName, names::temporary_evidence(name))
                    .expect("temp_name is a proof")
            }
            Self::Signature(signature) => signature.proof(),
        }
    }
}

/// How a person can remove a suggestion: an action, or a hint when harava
/// does not remove it itself.
#[derive(Debug)]
struct Removal {
    action: Option<Action>,
    hint: Option<String>,
}

/// The results of one top-level item, before they go to the [`RootScan`].
#[derive(Debug, Default)]
struct ItemResult {
    automatic: Vec<PlanEntry>,
    suggestions: Vec<Suggestion>,
    worktrees: Vec<WorktreeCandidate>,
    kept: Vec<Kept>,
}

impl ItemResult {
    fn keep(&mut self, item: &Item, reason: Reason) {
        self.kept.push(Kept {
            path: item.path.clone(),
            bytes: item.bytes,
            reason,
        });
    }

    /// Makes each automatic removal a suggestion, because the live-process
    /// check could not run. A standing rule cannot apply to such a
    /// suggestion, thus it has no group decision.
    fn demote(&mut self, problem: &str, now: Timestamp) {
        for entry in self.automatic.drain(..) {
            let mut suggestion = Suggestion::item(
                entry.subject,
                entry.class,
                Reason::ProcessesUnknown,
                Some(entry.action),
                now,
            );
            suggestion.group_decision = false;
            suggestion.hint = Some(format!(
                "harava cannot see which files running processes use: {problem}"
            ));
            self.suggestions.push(suggestion);
        }
    }

    fn append(&mut self, mut other: ItemResult) {
        self.automatic.append(&mut other.automatic);
        self.suggestions.append(&mut other.suggestions);
        self.worktrees.append(&mut other.worktrees);
        self.kept.append(&mut other.kept);
    }

    /// Moves the results to the scan. The state files and the JSON output
    /// need UTF-8 paths: an entry below the item with another path is
    /// skipped (the top-level item was checked before).
    fn add_to(self, scan: &mut RootScan) {
        let utf8 = |path: &Path| path.to_str().is_some();
        let mut skip = |path: &Path| {
            scan.skipped.push(Skipped {
                path: path.to_owned(),
                why: "the path is not valid UTF-8".to_owned(),
                tool_storage: false,
            });
        };
        let mut automatic = Vec::new();
        for entry in self.automatic {
            match entry.subject.path.as_deref() {
                Some(path) if !utf8(path) => skip(path),
                _ => automatic.push(entry),
            }
        }
        let mut worktrees = Vec::new();
        for worktree in self.worktrees {
            if utf8(&worktree.item.path) {
                worktrees.push(worktree);
            } else {
                skip(&worktree.item.path);
            }
        }
        scan.automatic.append(&mut automatic);
        scan.worktrees.append(&mut worktrees);
        scan.suggestions.extend(
            self.suggestions
                .into_iter()
                .filter(|s| s.subject.path.as_deref().is_none_or(utf8)),
        );
        scan.kept.extend(self.kept);
    }
}

/// A `.keep-until` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepUntil {
    Date(Date),
    /// The file has no valid date. The item is kept: the person wanted to
    /// keep it, and a wrong date must not remove it.
    NotADate,
}

impl KeepUntil {
    fn read(path: &Path) -> Self {
        fsops::read_head(path, 64)
            .ok()
            .and_then(|head| String::from_utf8(head).ok())
            .and_then(|text| text.split_whitespace().next()?.parse().ok())
            .map_or(Self::NotADate, Self::Date)
    }

    /// The item is kept to the end of the date in the local time zone.
    fn keeps(self, today: Date) -> bool {
        match self {
            Self::Date(date) => date >= today,
            Self::NotADate => true,
        }
    }
}

/// Facts at the top of an item or a worktree.
#[derive(Debug, Clone, Default)]
struct Facts {
    keep_file: bool,
    keep_until: Option<KeepUntil>,
    /// The signature table result of the directory itself.
    own: Option<DirMatch>,
    /// For a linked worktree: its git directory.
    gitdir: Option<PathBuf>,
}

impl Facts {
    fn read(dir: &DirVisit<'_>, own: Option<DirMatch>) -> Self {
        let keep_until = dir
            .entries
            .iter()
            .find(|e| e.name == ".keep-until")
            .map(|entry| match entry.kind {
                EntryKind::File => KeepUntil::read(&dir.path.join(".keep-until")),
                _ => KeepUntil::NotADate,
            });
        Self {
            keep_file: dir.entries.iter().any(|e| e.name == ".keep"),
            keep_until,
            own,
            gitdir: git::linked_worktree_gitdir(dir),
        }
    }
}

/// A unit: the top-level item (depth 0), or a worktree in a `worktrees`
/// root.
#[derive(Debug, Clone)]
struct Unit {
    path: PathBuf,
    depth: usize,
    facts: Facts,
}

/// A directory with a signature, below the unit with index `unit`.
#[derive(Debug, Clone)]
struct ProvenDir {
    path: PathBuf,
    depth: usize,
    unit: usize,
    signature: Signature,
    /// The repositories below the directory.
    git: GitSummary,
}

/// Git facts of all repositories in an item or below a directory.
#[derive(Debug, Clone, Copy, Default)]
struct GitSummary {
    /// A `.git` entry, a bare repository or a linked worktree.
    repository: bool,
    main_repository: bool,
    linked_worktree: bool,
    no_remote: bool,
    local_remote: bool,
}

impl GitSummary {
    fn add(&mut self, dir: &DirVisit<'_>) {
        if !git::is_repository(dir) {
            return;
        }
        self.repository = true;
        if let Some(repository) = git::examine(dir) {
            self.main_repository |= repository.main_repository;
            self.linked_worktree |= repository.linked_worktree;
            self.no_remote |= repository.remotes == Some(git::Remotes::None);
            self.local_remote |= repository.remotes == Some(git::Remotes::LocalOnly);
        }
    }

    /// The suggestion class and reason of an item with a repository in it.
    /// A remote on the network does not tell that all work is pushed, thus
    /// each repository is a suggestion.
    fn suggestion(&self) -> Option<(Class, Reason)> {
        let reason = if self.main_repository {
            Reason::MainRepository
        } else if self.linked_worktree {
            Reason::LinkedWorktree
        } else if self.no_remote {
            Reason::NoRemote
        } else if self.local_remote {
            Reason::LocalRemote
        } else if self.repository {
            Reason::GitRepository
        } else {
            return None;
        };
        Some((Class::GitRepository, reason))
    }
}

/// The first directory in `kept` that is below `dir`. A removal of `dir`
/// would remove it.
fn kept_below<'a>(dir: &Path, kept: &'a [PathBuf]) -> Option<&'a Path> {
    kept.iter()
        .map(PathBuf::as_path)
        .find(|path| path.starts_with(dir) && *path != dir)
}

/// The visitor of the walk: it collects the facts of one top-level item.
struct Survey {
    worktree_mode: bool,
    /// The top-level item first (in item mode, the only unit), then the
    /// worktrees in a `worktrees` root.
    units: Vec<Unit>,
    proven: Vec<ProvenDir>,
    /// The top-level item has a signature.
    top_proven: bool,
    /// All repositories in the item, also those below a signature.
    git: GitSummary,
    work_files: bool,
    model_files: bool,
    /// The directories below the item whose ID has a keep decision, also
    /// when they are not a directory with a proof now. The walk visits
    /// them when they are in the walk depth of the root now, as when harava
    /// found them. A root replaced by its parent, or a new linked worktree
    /// above a worktree, can put a kept directory deeper.
    kept: Vec<PathBuf>,
}

impl Survey {
    fn new(worktree_mode: bool) -> Self {
        Self {
            worktree_mode,
            units: Vec::new(),
            proven: Vec::new(),
            top_proven: false,
            git: GitSummary::default(),
            work_files: false,
            model_files: false,
            kept: Vec::new(),
        }
    }

    fn visit(&mut self, dir: &DirVisit<'_>) -> Visit {
        if dir.depth > 0 && dir.path.file_name().is_some_and(|name| name == ".git") {
            return Visit::SkipBelow;
        }
        if let Some(visit) = self.visit_below_signature(dir) {
            return visit;
        }
        if self.worktree_mode {
            self.visit_in_worktree_root(dir)
        } else {
            self.visit_in_item(dir)
        }
    }

    /// Below a directory with a signature, the walk only looks for git
    /// repositories, to [`SIGNATURE_DEPTH`] levels below that directory. A
    /// repository there makes the signature a suggestion. Returns `None`
    /// for a directory that is not below a signature.
    fn visit_below_signature(&mut self, dir: &DirVisit<'_>) -> Option<Visit> {
        let signature_depth = if self.top_proven {
            0
        } else {
            let proven = self
                .proven
                .iter_mut()
                .find(|proven| dir.path.starts_with(&proven.path))?;
            proven.git.add(dir);
            proven.depth
        };
        self.git.add(dir);
        Some(if dir.depth - signature_depth >= SIGNATURE_DEPTH {
            Visit::SkipBelow
        } else {
            Visit::Continue
        })
    }

    fn visit_in_item(&mut self, dir: &DirVisit<'_>) -> Visit {
        let found = signature::match_dir(dir);
        if dir.depth == 0 {
            self.units.push(Unit {
                path: dir.path.to_owned(),
                depth: 0,
                facts: Facts::read(dir, found.clone()),
            });
        }
        if let Some(DirMatch::Signature(signature)) = found {
            if dir.depth == 0 {
                self.top_proven = true;
                return Visit::Continue;
            }
            self.proven.push(ProvenDir {
                path: dir.path.to_owned(),
                depth: dir.depth,
                unit: 0,
                signature,
                git: GitSummary::default(),
            });
            return Visit::MarkAndContinue;
        }
        self.git.add(dir);
        for entry in dir.entries.iter().filter(|e| e.kind == EntryKind::File) {
            if let Some(name) = entry.name.to_str() {
                self.work_files |= names::is_work_file(name);
                self.model_files |= names::is_model_file(name);
            }
        }
        if dir.depth >= SIGNATURE_DEPTH {
            Visit::SkipBelow
        } else {
            Visit::Continue
        }
    }

    fn visit_in_worktree_root(&mut self, dir: &DirVisit<'_>) -> Visit {
        let inside = self
            .units
            .iter()
            .position(|unit| unit.facts.gitdir.is_some() && dir.path.starts_with(&unit.path));
        if let Some(unit) = inside {
            let depth = dir.depth - self.units[unit].depth;
            if depth > 0
                && let Some(DirMatch::Signature(signature)) = signature::match_dir(dir)
            {
                self.proven.push(ProvenDir {
                    path: dir.path.to_owned(),
                    depth: dir.depth,
                    unit,
                    signature,
                    git: GitSummary::default(),
                });
                return Visit::MarkAndContinue;
            }
            return if depth >= SIGNATURE_DEPTH {
                Visit::SkipBelow
            } else {
                Visit::Continue
            };
        }
        let facts = Facts::read(dir, None);
        let is_worktree = facts.gitdir.is_some();
        if dir.depth == 0 || is_worktree {
            self.units.push(Unit {
                path: dir.path.to_owned(),
                depth: dir.depth,
                facts,
            });
        }
        if is_worktree {
            Visit::MarkAndContinue
        } else if dir.depth >= WORKTREE_DEPTH {
            Visit::SkipBelow
        } else {
            Visit::Continue
        }
    }
}

#[cfg(test)]
mod tests;
