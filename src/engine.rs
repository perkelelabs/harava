//! Plan then execute: one path for all removals, also the external commands.
//!
//! Owner: the engine area. A command makes one [`Engine`] while it holds the
//! run lock ([`Engine::new`] takes a reference to the [`RunLock`]). The
//! engine reads the inputs of all rules one time: the keep decisions, the
//! files that live processes use (`/proc`), and the podman inventory with the
//! bind mounts of the running containers.
//!
//! - [`Engine::plan`] classifies the roots, gives the linked worktrees to the
//!   worktree module, and classifies the podman objects and the Go build
//!   cache. The result is the automatic plan entries and the suggestions.
//!   A failure of podman, `gh` or `go` is a note, not a failed run.
//! - [`Engine::recheck_planned`] (for `clean`), [`Engine::recheck_approved`]
//!   (for `approve`) and
//!   [`Engine::recheck_suggestion`] (for `remove`) examine one entry again
//!   with the current config, keep rules, processes and container mounts.
//!   [`Engine::refresh`] reads these inputs again after a long plan.
//! - [`Engine::execute`] runs the check of each entry right before its
//!   remover, and adds one history line for each entry that it removed, or
//!   in a dry run would remove.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::classify::signature::{self, DirMatch};
use crate::classify::{self, HeldFiles, Inputs, Verdict};
use crate::commands::Context;
use crate::config::{Config, Root};
use crate::fsops::{self, DirVisit, RemoveOptions};
use crate::gocache;
use crate::model::{
    Action, Class, HistoryEntry, ItemId, Plan, PlanEntry, Reason, Suggestion, SuggestionKind,
    UsageEntry, group_suggestions,
};
use crate::podman::{self, Findings, Inventory, PodmanError};
use crate::report::ProgressEvent;
use crate::run::RunError;
use crate::state::{self, KeepDecision, RunLock};
use crate::usage::{self, UsageOptions};
use crate::worktree::{self, Assessor, BranchOutcome};

/// The result of [`Engine::plan`].
#[derive(Debug, Clone)]
pub struct Scan {
    /// The automatic removals, each with a proof.
    pub plan: Plan,
    /// The suggestion rows of all roots and modules, grouped.
    pub suggestions: Vec<Suggestion>,
    /// Problems that did not stop the plan, for example a failed `podman`.
    pub notes: Vec<String>,
}

/// The result of [`Engine::execute`] or [`Engine::execute_checked`].
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub dry_run: bool,
    pub stopped: bool,
    pub remaining_count: usize,
    pub results: Vec<Executed>,
    /// Entries that became suggestions, for example a worktree that git
    /// refused to remove.
    pub suggestions: Vec<Suggestion>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Executed {
    pub entry: PlanEntry,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Removed, or in a dry run: all checks passed. `note` tells what stayed
    /// or how the removal was done.
    Removed { bytes: u64, note: Option<String> },
    /// The check before the removal found a change. Nothing was removed.
    Skipped(String),
    /// The remover failed. Nothing was removed.
    Failed(String),
}

impl Summary {
    /// The entries that were removed (in a dry run: would be removed), with
    /// the bytes of each.
    pub fn removed(&self) -> impl Iterator<Item = (&PlanEntry, u64)> {
        self.results
            .iter()
            .filter_map(|result| match result.outcome {
                Outcome::Removed { bytes, .. } => Some((&result.entry, bytes)),
                _ => None,
            })
    }

    pub fn removed_bytes(&self) -> u64 {
        self.removed().map(|(_, bytes)| bytes).sum()
    }
}

/// The result of the check right before a removal.
#[derive(Debug, Clone)]
pub enum Checked {
    /// The entry passed the check: execute it.
    Execute(PlanEntry),
    /// The check found a change: skip the entry, for this reason.
    Skip(PlanEntry, String),
}

/// The current result of the rules for one item.
enum Fresh {
    Automatic(PlanEntry),
    Suggestion(Suggestion),
}

pub struct Engine<'a> {
    ctx: &'a Context,
    config: &'a Config,
    _lock: &'a RunLock,
    /// The configured roots that exist, with their canonical paths.
    roots: Vec<(&'a Root, PathBuf)>,
    keep_ids: HashSet<ItemId>,
    /// The files that live processes use, from all checks of this run.
    held: HeldFiles,
    /// The error text when podman is not installed or failed.
    inventory: Result<Inventory, String>,
    bind_sources: Vec<PathBuf>,
    /// The error when podman is installed but failed: then the bind mounts
    /// of the running containers are unknown. It stays for the run, also
    /// when a later check works.
    containers_unknown: Option<String>,
    /// The error when `go` is installed but `go env` failed: then the Go
    /// build cache of `go` can be any directory with its signature. It stays
    /// for the run.
    go_cache_unknown: Option<String>,
    /// The real Go build cache, the Go module cache, the podman storage and
    /// the podman volumes, canonical. Only their own tool cleans them, also
    /// when a root holds them.
    tool_storage: Vec<PathBuf>,
    assessor: Assessor<'a>,
    /// The podman rules applied to the inventory, for the checks before a
    /// removal. Made at the first use.
    current_podman: OnceCell<Findings>,
}

impl<'a> Engine<'a> {
    /// Reads the inputs of the rules. A podman failure is kept as a note:
    /// then the plan has no podman entries.
    pub fn new(ctx: &'a Context, config: &'a Config, lock: &'a RunLock) -> anyhow::Result<Self> {
        // A root that the config refuses now gives a note in the plan.
        let roots = config
            .roots
            .iter()
            .filter_map(|root| {
                let canonical = crate::config::resolve_root(root, &ctx.paths).ok()??;
                Some((root, canonical))
            })
            .collect();
        let mut engine = Self {
            ctx,
            config,
            _lock: lock,
            roots,
            keep_ids: HashSet::new(),
            held: HeldFiles::new(HashSet::new()),
            inventory: Err(String::new()),
            bind_sources: Vec::new(),
            containers_unknown: None,
            go_cache_unknown: None,
            tool_storage: Vec::new(),
            assessor: Assessor::new(&ctx.runner, config, ctx.now)?,
            current_podman: OnceCell::new(),
        };
        engine.refresh()?;
        Ok(engine)
    }

    /// Reads again the keep decisions, the files that live processes use,
    /// the podman inventory with the bind mounts of the running containers,
    /// and the locations of the tool storage. `clean` calls it between a
    /// long plan and the removals. The new values add to the old ones: an
    /// item that a process or a container used at the time of the plan stays
    /// kept, also when podman fails now. A failed check of the processes,
    /// of podman or of `go` stops the affected automatic removals for the
    /// rest of the run (see [`Engine::fail_closed`]).
    pub fn refresh(&mut self) -> anyhow::Result<()> {
        let (ctx, runner) = (self.ctx, &self.ctx.runner);
        let keeps = state::load_keeps(&ctx.paths, ctx.now)?;
        self.keep_ids
            .extend(keeps.iter().flat_map(KeepDecision::ids).cloned());
        self.held.extend(classify::held_files(&ctx.proc_root));
        self.inventory = Inventory::load(runner).map_err(|error| {
            // Only a podman that is not installed has no containers.
            if !matches!(error, PodmanError::Run(RunError::NotFound(_))) {
                self.containers_unknown
                    .get_or_insert_with(|| error.to_string());
            }
            error.to_string()
        });
        if let Ok(inventory) = &self.inventory {
            self.bind_sources.extend(inventory.running_bind_sources());
            self.bind_sources.sort();
            self.bind_sources.dedup();
        }
        self.current_podman = OnceCell::new();

        let mut storage = Vec::new();
        for found in [
            gocache::locate(runner),
            gocache::locate_module_cache(runner),
        ] {
            match found {
                Ok(path) => storage.extend(path),
                Err(RunError::NotFound(_)) => {}
                Err(error) => {
                    self.go_cache_unknown
                        .get_or_insert_with(|| error.to_string());
                }
            }
        }
        if let Ok(inventory) = &self.inventory {
            storage.extend(inventory.image_records.parent().map(Path::to_path_buf));
            storage.extend(inventory.volumes.iter().filter_map(volume_directory));
        }
        for path in &mut storage {
            if let Ok(canonical) = fs::canonicalize(&*path) {
                *path = canonical;
            }
        }
        self.tool_storage.extend(storage);
        self.tool_storage.sort();
        self.tool_storage.dedup();
        Ok(())
    }

    fn inputs<'b>(&'b self, unreadable_worktrees: &'b HashSet<PathBuf>) -> Inputs<'b> {
        Inputs {
            config: self.config,
            paths: &self.ctx.paths,
            now: self.ctx.now,
            time_zone: &self.ctx.time_zone,
            mounts: &self.ctx.mounts,
            keep_ids: &self.keep_ids,
            held: &self.held,
            bind_sources: &self.bind_sources,
            unreadable_worktrees,
            protected: &self.tool_storage,
            stop: self.ctx.stop(),
        }
    }

    /// Classifies everything. Removes nothing.
    pub fn plan(&self) -> Scan {
        let mut entries = Vec::new();
        let mut suggestions = Vec::new();
        let mut notes = Vec::new();
        let mut repositories = BTreeSet::new();
        // The branch and directory names of the worktrees that the plan
        // removes. They are not known names for the volume orphan rule.
        let mut removed_names = Vec::new();
        let no_paths = HashSet::new();
        notes.extend(self.fail_closed_notes());

        for root in &self.config.roots {
            let scan = match classify::classify_root(root, &self.inputs(&no_paths)) {
                Ok(scan) => scan,
                Err(error) => {
                    notes.push(format!("cannot examine the root {}: {error}", root.path));
                    continue;
                }
            };
            for skipped in scan.skipped.iter().filter(|skipped| skipped.tool_storage) {
                notes.push(self.tool_storage_note(&skipped.path));
            }
            let mut automatic = scan.automatic;
            let first_suggestion = suggestions.len();
            suggestions.extend(scan.suggestions);
            let mut unreadable = HashSet::new();
            for candidate in scan.worktrees {
                let dir = candidate.item.path.clone();
                if let Ok(Some(link)) = worktree::Link::read(&dir) {
                    repositories.insert(link.repository);
                }
                let verdict = match self.assessor.assess(&candidate.item) {
                    Ok(worktree::Verdict::Remove(entry)) => match self.fail_closed(entry) {
                        Fresh::Automatic(entry) => Ok(worktree::Verdict::Remove(entry)),
                        Fresh::Suggestion(found) => Ok(worktree::Verdict::Suggest(found)),
                    },
                    other => other,
                };
                match verdict {
                    Ok(worktree::Verdict::Remove(entry)) => {
                        // `git worktree remove` removes the build output too.
                        automatic.retain(|inside| !is_below(inside, &dir));
                        if let Action::RemoveWorktree { branch, .. } = &entry.action {
                            removed_names.push(branch.clone());
                        }
                        if let Some(name) = dir.file_name() {
                            removed_names.push(name.to_string_lossy().into_owned());
                        }
                        automatic.push(entry);
                    }
                    Ok(worktree::Verdict::Suggest(mut suggestion)) => {
                        // As for other suggestions, the size does not include
                        // the build output that goes automatically.
                        let inside: u64 = automatic
                            .iter()
                            .filter(|entry| is_below(entry, &dir))
                            .map(|entry| entry.subject.bytes)
                            .sum();
                        suggestion.subject.bytes = suggestion.subject.bytes.saturating_sub(inside);
                        suggestions.push(suggestion);
                    }
                    Ok(worktree::Verdict::Nothing) => {}
                    Err(error) => {
                        notes.push(format!(
                            "cannot examine the worktree {}: {error}",
                            self.ctx.paths.display(&dir)
                        ));
                        unreadable.insert(dir);
                    }
                }
            }
            // A worktree that the worktree module cannot examine goes through
            // the item rules of the classifier.
            for dir in &unreadable {
                match classify::classify_path(dir, root, &self.inputs(&unreadable)) {
                    Ok(Verdict::Suggestion(suggestion)) => suggestions.push(suggestion),
                    Ok(_) => {}
                    Err(error) => notes.push(format!(
                        "cannot examine {}: {error}",
                        self.ctx.paths.display(dir)
                    )),
                }
            }
            let mut root_suggestions = suggestions.split_off(first_suggestion);
            for path in automatic
                .iter()
                .filter_map(|entry| entry.subject.path.as_deref())
                .chain(
                    root_suggestions
                        .iter()
                        .filter_map(|row| row.subject.path.as_deref()),
                )
                .filter(|path| self.holds_tool_storage(path))
            {
                notes.push(self.tool_storage_note(path));
            }
            automatic.retain(|entry| !self.holds_tool_storage_entry(&entry.subject));
            root_suggestions.retain(|row| !self.holds_tool_storage_entry(&row.subject));
            suggestions.append(&mut root_suggestions);
            entries.extend(automatic);
        }

        if self.assessor.gh_not_installed() {
            notes.push(
                "gh is not installed or not in PATH: the pull request state of the worktrees \
                 is unknown, thus no worktree is removed automatically"
                    .to_owned(),
            );
        }
        match &self.inventory {
            Ok(_) => {
                let mut known = BTreeSet::new();
                for repository in &repositories {
                    match worktree::repository_names(&self.ctx.runner, repository) {
                        Ok(names) => {
                            known.extend(names.branches);
                            known.extend(names.worktrees);
                        }
                        Err(error) => notes.push(format!(
                            "cannot read the branches of {}: {error}",
                            self.ctx.paths.display(repository)
                        )),
                    }
                }
                for name in &removed_names {
                    known.remove(name);
                }
                let findings = self.podman_findings(&known);
                entries.extend(findings.entries);
                suggestions.extend(findings.suggestions);
            }
            Err(error) => notes.push(format!("podman: {error}. No container items.")),
        }

        match gocache::plan(&self.ctx.runner, self.config, &self.ctx.mounts) {
            Ok(Some(entry)) if !self.keep_ids.contains(&entry.subject.id) => entries.push(entry),
            Ok(_) => {}
            Err(error) => notes.push(format!("Go build cache: {error}")),
        }

        let mut automatic = Vec::new();
        for entry in entries {
            match self.fail_closed(entry) {
                Fresh::Automatic(entry) => automatic.push(entry),
                Fresh::Suggestion(found) => suggestions.push(found),
            }
        }
        Scan {
            plan: Plan {
                created: self.ctx.now,
                entries: automatic,
            },
            suggestions: group_suggestions(suggestions, self.ctx.now),
            notes,
        }
    }

    /// The entry, or a suggestion when a failed check of this run cannot
    /// exclude that the item is in use or is the storage of a tool (fail
    /// closed, ADR 0002):
    ///
    /// - podman is installed but failed: the bind mounts of the running
    ///   containers are unknown, thus no tree and no worktree. The
    ///   suggestion has no action, because `remove` also refuses it.
    /// - `go env` failed: no directory with the Go build cache signature.
    /// - The processes cannot be read: nothing, other than `go clean
    ///   -cache`, which `go` does safely. The classifier makes its own
    ///   entries suggestions already.
    fn fail_closed(&self, entry: PlanEntry) -> Fresh {
        let mut action = Some(entry.action.clone());
        let (reason, hint) = if let Some(hint) = self.containers_unknown_for(&entry.action) {
            action = None;
            (Reason::ContainersUnknown, hint)
        } else if let Some(error) = self
            .go_cache_unknown
            .as_ref()
            .filter(|_| entry.reason == Reason::GoBuildCache)
        {
            (
                Reason::GoCacheUnknown,
                format!("harava cannot find the Go build cache that only go cleans: {error}"),
            )
        } else if let Some(problem) = self
            .held
            .problem()
            .filter(|_| entry.action != Action::GoCleanCache)
        {
            (
                Reason::ProcessesUnknown,
                format!("harava cannot see which files running processes use: {problem}"),
            )
        } else {
            return Fresh::Automatic(entry);
        };
        let mut suggestion =
            Suggestion::item(entry.subject, entry.class, reason, action, self.ctx.now);
        suggestion.group_decision = false;
        suggestion.hint = Some(hint);
        Fresh::Suggestion(suggestion)
    }

    /// The reason to refuse a removal of a tree or a worktree when podman
    /// failed in this run: a running container can mount the item, and the
    /// keep rule for container mounts cannot see it.
    fn containers_unknown_for(&self, action: &Action) -> Option<String> {
        let tree = matches!(
            action,
            Action::RemoveTree { .. }
                | Action::PodmanUnshareRm { .. }
                | Action::RemoveWorktree { .. }
        );
        let error = self.containers_unknown.as_ref().filter(|_| tree)?;
        Some(format!(
            "harava cannot see the bind mounts of the running containers: {error}"
        ))
    }

    /// One note for each failed check that stops automatic removals in this
    /// run.
    fn fail_closed_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.containers_unknown.is_some() {
            notes.push(
                "the bind mounts of the running containers are unknown: no directory or \
                 worktree is removed automatically in this run"
                    .to_owned(),
            );
        }
        if let Some(error) = &self.go_cache_unknown {
            notes.push(format!(
                "the Go build cache of go is unknown ({error}): no directory with the \
                 signature of a Go build cache is removed automatically in this run"
            ));
        }
        if let Some(problem) = self.held.problem() {
            notes.push(format!(
                "harava cannot see which files running processes use ({problem}): nothing \
                 is removed automatically in this run, other than the Go build cache"
            ));
        }
        notes
    }

    /// True when the path is the real Go build cache or the podman storage,
    /// is in one of them, or contains one of them.
    fn holds_tool_storage(&self, path: &Path) -> bool {
        self.tool_storage
            .iter()
            .any(|storage| path.starts_with(storage) || storage.starts_with(path))
    }

    fn tool_storage_note(&self, path: &Path) -> String {
        format!(
            "{} is or holds the storage of a tool: only the tool cleans it",
            self.ctx.paths.display(path)
        )
    }

    fn holds_tool_storage_entry(&self, subject: &crate::model::Subject) -> bool {
        subject
            .path
            .as_deref()
            .is_some_and(|path| self.holds_tool_storage(path))
    }

    /// The podman rules applied to the inventory. Keep decisions by ID also
    /// apply to podman objects. Empty when podman failed.
    fn podman_findings(&self, known_names: &BTreeSet<String>) -> Findings {
        let Ok(inventory) = &self.inventory else {
            return Findings::default();
        };
        let check = |dir: &DirVisit<'_>| match signature::match_dir(dir) {
            Some(DirMatch::Signature(found)) => Some(found.proof()),
            _ => None,
        };
        let rules = podman::Rules {
            config: self.config,
            mounts: &self.ctx.mounts,
            now: self.ctx.now,
            signature: &check,
            known_names,
        };
        let mut findings = podman::classify(inventory, &rules);
        let kept = |id: &ItemId| self.keep_ids.contains(id);
        findings.entries.retain(|entry| !kept(&entry.subject.id));
        findings
            .suggestions
            .retain(|suggestion| !kept(&suggestion.subject.id));
        findings
    }

    /// The usage summary: the large directories below `$HOME`, and the
    /// podman images and volumes. A failure is a note.
    pub fn usage(&self, notes: &mut Vec<String>) -> Vec<UsageEntry> {
        let mut options = UsageOptions::new(&self.ctx.paths, self.config, &self.ctx.mounts);
        let mut extra = Vec::new();
        if let Ok(inventory) = &self.inventory {
            match podman::usage(&self.ctx.runner) {
                Ok(rows) => {
                    extra = rows;
                    // The podman rows show the storage, thus the walk leaves
                    // it out.
                    if let Some(storage) = inventory.image_records.parent() {
                        options = options.exclude(storage);
                    }
                }
                Err(error) => notes.push(format!("podman usage: {error}")),
            }
        }
        usage::summarize(&options, extra).unwrap_or_else(|error| {
            notes.push(format!("cannot measure the home directory: {error}"));
            Vec::new()
        })
    }

    /// Examines an entry of the pending plan again, for `approve`. A person
    /// approved the removal, so the Go build cache needs no size limit: it
    /// must only be the same directory. The limit is the proof of the
    /// automatic removal (ADR 0002). The other entries get
    /// [`Engine::recheck_planned`].
    pub fn recheck_approved(&self, planned: &PlanEntry) -> Result<PlanEntry, String> {
        if planned.action != Action::GoCleanCache {
            return self.recheck_planned(planned);
        }
        // The Go build cache is not below a root, thus the classifier does
        // not examine its keep decision.
        if self.keep_ids.contains(&planned.subject.id) {
            return Err(format!("it is kept: {}", Reason::KeepDecision.text()));
        }
        match gocache::find(&self.ctx.runner, &self.ctx.mounts) {
            Ok(Some(subject)) if subject.id == planned.subject.id => Ok(PlanEntry {
                subject,
                ..planned.clone()
            }),
            Ok(Some(_)) => Err("the Go build cache is a different directory now".into()),
            Ok(None) => Err("the Go build cache is off or empty now".into()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Examines a plan entry again, for `clean`. It gives the current entry
    /// when the same rule still removes the same item, and the item is not
    /// newer than in the plan. The Go build cache must only be the same
    /// directory and still be larger than its limit: it changes at each
    /// build. The error text tells why the entry is skipped.
    pub fn recheck_planned(&self, planned: &PlanEntry) -> Result<PlanEntry, String> {
        let fresh = match &planned.action {
            Action::GoCleanCache => {
                return match gocache::plan(&self.ctx.runner, self.config, &self.ctx.mounts) {
                    Ok(Some(fresh)) if fresh.subject.id == planned.subject.id => Ok(fresh),
                    Ok(Some(_)) => Err("the Go build cache is a different directory now".into()),
                    Ok(None) => Err("the Go build cache is no longer larger than its limit".into()),
                    Err(error) => Err(error.to_string()),
                };
            }
            action => self.fresh(action, &planned.subject.id)?,
        };
        let fresh = match fresh {
            Fresh::Automatic(fresh) => fresh,
            Fresh::Suggestion(found) => {
                return Err(format!(
                    "it is no longer removed automatically: it is a suggestion now ({})",
                    found.reason_text
                ));
            }
        };
        if fresh.subject.id != planned.subject.id {
            return Err("a different item has its place now".into());
        }
        if fresh.action != planned.action {
            return Err("its removal is different now, for example a new head commit".into());
        }
        if fresh.reason != planned.reason {
            return Err(format!("another rule applies now: {}", fresh.reason_text));
        }
        if is_newer(fresh.subject.newest_change, planned.subject.newest_change) {
            return Err("it changed after the plan".into());
        }
        Ok(fresh)
    }

    /// Examines a suggestion again, for `remove`. It gives a manual entry
    /// when the item is still a suggestion (or a rule now removes it
    /// automatically), has the same ID and the same removal, and is not newer
    /// than shown. A tree or a worktree is refused when podman failed in
    /// this run. The error text tells why the item is skipped.
    pub fn recheck_suggestion(&self, shown: &Suggestion) -> Result<PlanEntry, String> {
        let Some(action) = &shown.action else {
            return Err(shown
                .hint
                .clone()
                .unwrap_or_else(|| "harava does not remove it itself".into()));
        };
        if let Some(why) = self.containers_unknown_for(action) {
            return Err(why);
        }
        let (subject, class, reason, fresh_action, hint) =
            match self.fresh(action, &shown.subject.id)? {
                Fresh::Automatic(entry) => (
                    entry.subject,
                    entry.class,
                    entry.reason,
                    Some(entry.action),
                    None,
                ),
                Fresh::Suggestion(found) => (
                    found.subject,
                    found.class,
                    found.reason,
                    found.action,
                    found.hint,
                ),
            };
        if subject.id != shown.subject.id {
            return Err("a different item has its place now".into());
        }
        match fresh_action {
            None => {
                let why = hint.unwrap_or_else(|| "harava does not remove it itself".into());
                return Err(format!("harava cannot remove it now: {why}"));
            }
            Some(fresh_action) if fresh_action != *action => {
                return Err("its removal is different now, for example a new head commit".into());
            }
            Some(_) => {}
        }
        if is_newer(subject.newest_change, shown.subject.newest_change) {
            return Err("it changed after the scan".into());
        }
        Ok(PlanEntry::manual(subject, action.clone(), class, reason))
    }

    /// The current result of the rules for the item of `action`.
    fn fresh(&self, action: &Action, id: &ItemId) -> Result<Fresh, String> {
        match action {
            Action::RemoveTree { path, root } | Action::PodmanUnshareRm { path, root } => {
                if self.holds_tool_storage(path) {
                    return Err(
                        "it is or holds the storage of a tool: only the tool cleans it".into(),
                    );
                }
                let root = self
                    .roots
                    .iter()
                    .find(|(_, canonical)| canonical == root)
                    .map(|(root, _)| *root)
                    .ok_or_else(|| {
                        format!(
                            "its root {} is no longer in the config, or the config refuses it now",
                            root.display()
                        )
                    })?;
                self.examine(path, root)
            }
            Action::RemoveWorktree { worktree, .. } => {
                if self.holds_tool_storage(worktree) {
                    return Err(
                        "it is or holds the storage of a tool: only the tool cleans it".into(),
                    );
                }
                let root = self
                    .roots
                    .iter()
                    .filter(|(_, canonical)| {
                        worktree.starts_with(canonical) && worktree != canonical
                    })
                    .max_by_key(|(_, canonical)| canonical.as_os_str().len())
                    .map(|(root, _)| *root)
                    .ok_or("it is no longer below a root of the config")?;
                self.examine(worktree, root)
            }
            Action::PodmanImageRm { .. }
            | Action::PodmanContainerRm { .. }
            | Action::PodmanVolumeRm { .. } => {
                if let Err(error) = &self.inventory {
                    return Err(format!("podman: {error}"));
                }
                let findings = self
                    .current_podman
                    .get_or_init(|| self.podman_findings(&BTreeSet::new()));
                if let Some(entry) = findings.entries.iter().find(|e| e.subject.id == *id) {
                    return Ok(self.fail_closed(entry.clone()));
                }
                if let Some(found) = findings.suggestions.iter().find(|s| s.subject.id == *id) {
                    return Ok(Fresh::Suggestion(found.clone()));
                }
                Err("podman has no such object to remove now: it is gone, kept or in use".into())
            }
            Action::GoCleanCache => Err("the Go build cache is only an automatic entry".into()),
        }
    }

    /// The classifier, and the worktree module for a linked worktree, for
    /// one path below `root`.
    fn examine(&self, path: &Path, root: &Root) -> Result<Fresh, String> {
        let classify = |unreadable: &HashSet<PathBuf>| {
            classify::classify_path(path, root, &self.inputs(unreadable))
                .map_err(|error| error.to_string())
        };
        let mut verdict = classify(&HashSet::new())?;
        if let Verdict::Worktree(candidate) = &verdict {
            match self.assessor.assess(&candidate.item) {
                Ok(worktree::Verdict::Remove(entry)) => return Ok(self.fail_closed(entry)),
                Ok(worktree::Verdict::Suggest(found)) => return Ok(Fresh::Suggestion(found)),
                Ok(worktree::Verdict::Nothing) => {
                    return Err("no worktree rule applies to it now".into());
                }
                Err(_) => verdict = classify(&HashSet::from([candidate.item.path.clone()]))?,
            }
        }
        match verdict {
            Verdict::Automatic(entry) => Ok(self.fail_closed(entry)),
            Verdict::Suggestion(found) => Ok(Fresh::Suggestion(found)),
            Verdict::Worktree(_) => Err("harava cannot examine the worktree".into()),
            Verdict::Kept(kept) => Err(format!("it is kept: {}", kept.reason.text())),
            Verdict::Skipped(skipped) => Err(skipped.why),
            Verdict::Nothing => Err("no rule removes or suggests it now".into()),
            Verdict::Missing => Err("it does not exist".into()),
        }
    }

    /// Runs the remover of each entry. `entries` is lazy, so that the check
    /// of an entry runs right before its removal, not before the removals of
    /// the entries in front of it. In a dry run, each remover does its checks
    /// and removes nothing. Each entry that was removed (in a dry run: that
    /// passed the checks) adds one history line.
    pub fn execute(&self, entries: impl IntoIterator<Item = Checked>, dry_run: bool) -> Summary {
        let mut summary = Summary {
            dry_run,
            ..Summary::default()
        };
        let stop = self.ctx.stop();
        let mut iter = entries.into_iter();
        loop {
            if stop.is_requested() {
                summary.stopped = true;
                break;
            }
            let Some(checked) = iter.next() else {
                break;
            };
            if stop.is_requested() {
                summary.stopped = true;
                break;
            }
            let (entry, outcome) = match checked {
                Checked::Execute(entry) => {
                    let outcome = self.execute_one(&entry, dry_run, &mut summary.suggestions);
                    (entry, outcome)
                }
                Checked::Skip(entry, why) => (entry, Outcome::Skipped(why)),
            };
            self.record_outcome(&mut summary, entry, outcome, dry_run);
            if stop.is_requested() {
                summary.stopped = true;
                break;
            }
        }
        summary
    }

    /// Runs the remover for each selected item in `items`, calling `check`
    /// right before each item, emitting [`ProgressEvent`] before and after
    /// each item, and stopping cleanly when the stop flag is requested.
    pub fn execute_checked<T>(
        &self,
        items: &[T],
        dry_run: bool,
        mut name: impl FnMut(&T) -> String,
        mut check: impl FnMut(&T) -> Checked,
        mut on_progress: impl FnMut(&ProgressEvent),
    ) -> Summary {
        let total = items.len();
        let mut summary = Summary {
            dry_run,
            ..Summary::default()
        };
        let stop = self.ctx.stop();
        let mut removed_count = 0usize;
        let mut removed_bytes = 0u64;
        let mut skipped_count = 0usize;
        let mut failed_count = 0usize;

        for (index, item) in items.iter().enumerate() {
            if stop.is_requested() {
                summary.stopped = true;
                summary.remaining_count = total - index;
                break;
            }
            let item_name = name(item);
            on_progress(&ProgressEvent::new(
                index,
                total,
                Some(item_name),
                removed_count,
                removed_bytes,
                skipped_count,
                failed_count,
            ));
            let checked = check(item);
            if stop.is_requested() {
                summary.stopped = true;
                summary.remaining_count = total - index;
                break;
            }
            let (entry, outcome) = match checked {
                Checked::Execute(entry) => {
                    let outcome = self.execute_one(&entry, dry_run, &mut summary.suggestions);
                    (entry, outcome)
                }
                Checked::Skip(entry, why) => (entry, Outcome::Skipped(why)),
            };
            match &outcome {
                Outcome::Removed { bytes, .. } => {
                    removed_count += 1;
                    removed_bytes += *bytes;
                }
                Outcome::Skipped(_) => skipped_count += 1,
                Outcome::Failed(_) => failed_count += 1,
            }
            self.record_outcome(&mut summary, entry, outcome, dry_run);
            let done = index + 1;
            let stopped_now = stop.is_requested();
            on_progress(&ProgressEvent::new(
                done,
                total,
                None,
                removed_count,
                removed_bytes,
                skipped_count,
                failed_count,
            ));
            if stopped_now {
                summary.stopped = true;
                summary.remaining_count = total - done;
                break;
            }
        }
        summary
    }

    fn record_outcome(
        &self,
        summary: &mut Summary,
        entry: PlanEntry,
        outcome: Outcome,
        dry_run: bool,
    ) {
        if let Outcome::Removed { bytes, .. } = outcome {
            let line = HistoryEntry::from_plan_entry(&entry, self.ctx.now, bytes, dry_run);
            // A full disk must not stop the removals that free space.
            if let Err(error) = state::append_history(&self.ctx.paths, &[line]) {
                let note = format!("{error:#}");
                if !summary.notes.contains(&note) {
                    summary.notes.push(note);
                }
            }
        }
        summary.results.push(Executed { entry, outcome });
    }

    fn execute_one(
        &self,
        entry: &PlanEntry,
        dry_run: bool,
        suggestions: &mut Vec<Suggestion>,
    ) -> Outcome {
        let (runner, mounts) = (&self.ctx.runner, &self.ctx.mounts);
        match &entry.action {
            Action::RemoveTree { path, root } if needs_podman_unshare(path) => {
                match podman::remove_unshare(runner, mounts, path, root, dry_run) {
                    Ok(()) => Outcome::Removed {
                        bytes: entry.subject.bytes,
                        note: None,
                    },
                    Err(PodmanError::Run(RunError::Interrupted { .. })) => {
                        Outcome::Failed(stopped_reason(!dry_run))
                    }
                    Err(error) => Outcome::Failed(error.to_string()),
                }
            }
            Action::RemoveTree { path, root } => self.remove_tree(entry, path, root, dry_run),
            Action::RemoveWorktree { .. } => {
                match worktree::remove(runner, mounts, &entry.action, dry_run) {
                    Ok(removal) => Outcome::Removed {
                        bytes: removal.bytes,
                        note: match removal.branch {
                            BranchOutcome::Kept(why) => Some(why),
                            BranchOutcome::Deleted | BranchOutcome::NotChanged => None,
                        },
                    },
                    Err(worktree::RemoveError::Interrupted { partial }) => {
                        Outcome::Failed(stopped_reason(partial))
                    }
                    Err(worktree::RemoveError::Git(RunError::Interrupted { .. })) => {
                        Outcome::Failed(stopped_reason(false))
                    }
                    Err(error) => {
                        if let Some(reason) = error.suggestion_reason() {
                            let mut suggestion = Suggestion::item(
                                entry.subject.clone(),
                                Class::Worktree,
                                reason,
                                None,
                                self.ctx.now,
                            );
                            suggestion.hint = Some(error.to_string());
                            suggestions.push(suggestion);
                        }
                        Outcome::Failed(error.to_string())
                    }
                }
            }
            Action::PodmanImageRm { .. }
            | Action::PodmanContainerRm { .. }
            | Action::PodmanVolumeRm { .. }
            | Action::PodmanUnshareRm { .. } => {
                match podman::execute(runner, mounts, entry, &self.config.keep_images, dry_run) {
                    Ok(bytes) => Outcome::Removed { bytes, note: None },
                    Err(PodmanError::Run(RunError::Interrupted { .. })) => {
                        let partial =
                            !dry_run && matches!(entry.action, Action::PodmanUnshareRm { .. });
                        Outcome::Failed(stopped_reason(partial))
                    }
                    Err(error) => Outcome::Failed(error.to_string()),
                }
            }
            Action::GoCleanCache => match gocache::execute(runner, entry, dry_run) {
                Ok(bytes) => Outcome::Removed { bytes, note: None },
                Err(gocache::GoCacheError::Run(RunError::Interrupted { .. })) => {
                    Outcome::Failed(stopped_reason(false))
                }
                Err(error) => Outcome::Failed(error.to_string()),
            },
        }
    }

    /// `fsops::remove_tree`. When the system refuses the access to a part,
    /// for example to files that a subuid owns, `podman unshare` removes the
    /// rest.
    fn remove_tree(&self, entry: &PlanEntry, path: &Path, root: &Path, dry_run: bool) -> Outcome {
        let options = RemoveOptions {
            root,
            mounts: &self.ctx.mounts,
            dry_run,
            stop: self.ctx.runner.stop(),
        };
        let removal = match fsops::remove_tree(path, &options) {
            Ok(removal) => removal,
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        if removal.stopped {
            return Outcome::Failed(stopped_reason(!dry_run && removal.bytes > 0));
        }
        if removal.is_complete() {
            return Outcome::Removed {
                bytes: removal.bytes,
                note: None,
            };
        }
        let mut unshare_error = None;
        if removal
            .failed
            .iter()
            .any(|failure| failure.permission_denied)
        {
            let (runner, mounts) = (&self.ctx.runner, &self.ctx.mounts);
            match podman::remove_unshare(runner, mounts, path, root, dry_run) {
                Ok(()) => {
                    return Outcome::Removed {
                        bytes: removal.bytes.max(entry.subject.bytes),
                        note: Some("podman unshare removes the parts of other user IDs".into()),
                    };
                }
                Err(PodmanError::Run(RunError::Interrupted { .. })) => {
                    return Outcome::Failed(stopped_reason(!dry_run && removal.bytes > 0));
                }
                Err(error) => unshare_error = Some(error.to_string()),
            }
        }
        let first = removal
            .failed
            .first()
            .map(|failure| format!("{}: {}", failure.path.display(), failure.error))
            .or_else(|| {
                removal
                    .not_entered
                    .first()
                    .map(|dir| format!("{} is a mount point or another file system", dir.display()))
            })
            .unwrap_or_default();
        let stayed = removal.failed.len() + removal.not_entered.len();
        let mut note = format!("{stayed} parts stayed, for example {first}");
        // A dry run must not list an entry that `approve` can remove only in
        // part, for example with no podman for `podman unshare`.
        let refused_in_dry_run = dry_run && unshare_error.is_some();
        if let Some(error) = unshare_error {
            note.push_str(&format!("; {error}"));
        }
        if removal.bytes > 0 && !refused_in_dry_run {
            Outcome::Removed {
                bytes: removal.bytes,
                note: Some(note),
            }
        } else {
            Outcome::Failed(note)
        }
    }
}

fn stopped_reason(partial: bool) -> String {
    if partial {
        "stopped before removal finished; part of the item may remain".to_owned()
    } else {
        "stopped before removal finished".to_owned()
    }
}

/// The volume directory of podman, from a mount point of the form
/// `.../volumes/<name>/_data`. A volume with another mount point gives
/// nothing, so that a wide directory never becomes tool storage.
fn volume_directory(volume: &podman::Volume) -> Option<PathBuf> {
    let point = &volume.mount_point;
    let directory = point.parent()?.parent()?;
    let layout = point.file_name()? == "_data" && directory.file_name()? == "volumes";
    layout.then(|| directory.to_path_buf())
}

/// True when the entry is in `dir`.
fn is_below(entry: &PlanEntry, dir: &Path) -> bool {
    entry
        .subject
        .path
        .as_deref()
        .is_some_and(|path| path.starts_with(dir))
}

/// The temporary directories of Podman and Buildah can have files of a
/// subuid, thus `podman unshare` removes them.
fn needs_podman_unshare(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(classify::needs_podman_unshare)
}

/// True when the item is newer now than when a person saw it. An age that
/// became unknown is a change. An age that was unknown when the person saw
/// it was accepted as unknown.
fn is_newer(now: Option<Timestamp>, shown: Option<Timestamp>) -> bool {
    match (now, shown) {
        (Some(now), Some(shown)) => now > shown,
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

/// The suggestion rows without the items in `drop`, with the items in
/// `add`, grouped again.
pub fn regroup(
    rows: &[Suggestion],
    drop: &HashSet<ItemId>,
    add: Vec<Suggestion>,
    now: Timestamp,
) -> Vec<Suggestion> {
    let added: HashSet<&ItemId> = add.iter().map(|item| &item.subject.id).collect();
    let mut items: Vec<Suggestion> = rows
        .iter()
        .flat_map(|row| match row.kind {
            SuggestionKind::Item => std::slice::from_ref(row),
            SuggestionKind::Group => row.members.as_slice(),
        })
        .filter(|item| !drop.contains(&item.subject.id) && !added.contains(&item.subject.id))
        .cloned()
        .collect();
    items.extend(add);
    group_suggestions(items, now)
}

#[cfg(test)]
mod tests;
