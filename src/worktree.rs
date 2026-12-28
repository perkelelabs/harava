//! Linked git worktrees (ADR 0004): read the state of a worktree with `git`
//! and the pull request state of its branch with `gh`, decide between an
//! automatic removal, a suggestion and nothing, and remove.
//!
//! Owner: the worktree area. docs/worktrees.md describes the rules for the
//! user. All commands go through `run::Runner`. harava never runs
//! `gh auth switch`, and never `git worktree remove --force`.

mod gh;
mod remote;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;

pub use gh::{PrLookup, PrState, PullRequest};
pub use remote::{Remote, RepoRef};

use crate::classify;
use crate::config::{AgeLimits, Config};
use crate::fsops::{self, MountTable, Visit};
use crate::model::{Action, Class, Item, PlanEntry, Proof, Reason, Subject, Suggestion};
use crate::run::{Cmd, RunError, Runner};

/// A local `git` command that runs longer than this is stopped.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// A `gh` command that runs longer than this is stopped, and the pull
/// request state is unknown.
pub const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest `.git` file or administrative file that harava reads.
const SMALL_FILE: usize = 4096;

/// What the worktree rules decided about one worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Remove automatically: the pull request is merged (ADR 0004).
    Remove(PlanEntry),
    /// A person decides.
    Suggest(Suggestion),
    /// No worktree rule applies now. The worktree stays. Other rules must
    /// not remove or suggest the worktree directory itself, because only
    /// `git worktree remove` removes a worktree correctly. Build output
    /// proofs can still apply to directories inside it.
    Nothing,
}

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("{path}: {message}")]
    NotLinked { path: PathBuf, message: String },
    #[error("cannot read {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Git(#[from] RunError),
}

/// A linked worktree, read from its `.git` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The canonical worktree directory.
    pub worktree: PathBuf,
    /// The administrative directory, `<common git dir>/worktrees/<name>`.
    pub admin_dir: PathBuf,
    /// The main repository: the main checkout, or the bare repository.
    pub repository: PathBuf,
}

impl Link {
    /// Reads `<path>/.git`. Gives `Ok(None)` when `.git` is a directory:
    /// then `path` is a main checkout, which harava never removes.
    ///
    /// The worktree must be registered in its main repository at this
    /// path. A copy or a moved worktree is an error.
    pub fn read(path: &Path) -> Result<Option<Self>, WorktreeError> {
        let not_linked = |message: &str| WorktreeError::NotLinked {
            path: path.to_path_buf(),
            message: message.to_owned(),
        };
        if !symlink_metadata(path)?.is_dir() {
            return Err(not_linked("not a directory"));
        }
        let dot_git = path.join(".git");
        let meta = symlink_metadata(&dot_git)?;
        if meta.is_dir() {
            return Ok(None);
        }
        if !meta.is_file() {
            return Err(not_linked(".git is not a file"));
        }
        let worktree = canonicalize(path)?;
        let text = read_small(&dot_git)?;
        let gitdir = text
            .strip_prefix("gitdir:")
            .ok_or_else(|| not_linked(".git has no gitdir line"))?
            .trim();
        let admin_dir = canonicalize(&worktree.join(gitdir))?;
        // A submodule also has a .git file, but its git dir has no commondir.
        let commondir = admin_dir.join("commondir");
        if !commondir.is_file() {
            return Err(not_linked("not a linked worktree"));
        }
        let registered = canonicalize(&admin_dir.join(read_small(&admin_dir.join("gitdir"))?))?;
        if registered != worktree.join(".git") {
            return Err(not_linked(
                "the main repository has this worktree at another path",
            ));
        }
        let common = canonicalize(&admin_dir.join(read_small(&commondir)?))?;
        let repository = match (common.file_name(), common.parent()) {
            (Some(name), Some(parent)) if name == ".git" => parent.to_path_buf(),
            _ => common,
        };
        Ok(Some(Self {
            worktree,
            admin_dir,
            repository,
        }))
    }

    /// `git worktree lock` protects the worktree.
    pub fn is_locked(&self) -> bool {
        self.admin_dir.join("locked").exists()
    }
}

/// Decides about worktree candidates. Make one for each run: it keeps the
/// `gh` tokens of the run.
#[derive(Debug)]
pub struct Assessor<'a> {
    runner: &'a Runner,
    gh: gh::Gh<'a>,
    limits: AgeLimits,
    now: Timestamp,
}

impl<'a> Assessor<'a> {
    pub fn new(runner: &'a Runner, config: &Config, now: Timestamp) -> anyhow::Result<Self> {
        Ok(Self {
            runner,
            gh: gh::Gh::new(runner, &config.gh_accounts, GH_TIMEOUT)?,
            limits: config.age_days.clone(),
            now,
        })
    }

    pub fn with_gh_timeout(mut self, timeout: Duration) -> Self {
        self.gh.set_timeout(timeout);
        self
    }

    /// True when an assessment of this run found no `gh` in `PATH`.
    pub fn gh_not_installed(&self) -> bool {
        self.gh.not_installed()
    }

    /// Decides about the worktree `item`, a directory with a `.git` file
    /// that the classifier found. The age of the item is its newest change
    /// (ADR 0005). An error means that harava cannot read the worktree, for
    /// example because its main repository is gone; then no worktree rule
    /// applies.
    pub fn assess(&self, item: &Item) -> Result<Verdict, WorktreeError> {
        let Some(link) = Link::read(&item.path)? else {
            return Ok(Verdict::Nothing);
        };
        if link.is_locked() {
            return Ok(Verdict::Nothing);
        }
        let facts = self.facts(&link)?;
        let subject = Subject::from_item(item);
        let verdict = match decide(&facts, item.age_days(self.now), &self.limits) {
            Rule::Remove(pr) => {
                let evidence = format!("{} is merged with head {}", pr.url, pr.head_ref_oid);
                let proof = Proof::new(Reason::MergedPullRequest, evidence)
                    .expect("merged_pull_request is a proof");
                let branch = facts.branch.as_deref().expect("a merged branch has a name");
                let action = remove_action(&link, branch, &facts.head, true);
                Verdict::Remove(PlanEntry::automatic(
                    subject,
                    action,
                    Class::Worktree,
                    proof,
                ))
            }
            Rule::Suggest(reason) => {
                let action = match &facts.branch {
                    Some(branch) if facts.local_work.is_none() => {
                        Some(remove_action(&link, branch, &facts.head, false))
                    }
                    _ => None,
                };
                let mut suggestion =
                    Suggestion::item(subject, Class::Worktree, reason, action, self.now);
                suggestion.hint = hint(&link, &facts);
                Verdict::Suggest(suggestion)
            }
            Rule::Nothing => Verdict::Nothing,
        };
        Ok(verdict)
    }

    fn facts(&self, link: &Link) -> Result<Facts, WorktreeError> {
        let worktree = &link.worktree;
        let head = head_oid(self.runner, worktree)?;
        let branch = current_branch(self.runner, worktree)?;
        let local_work = local_work(self.runner, worktree)?;
        let prs = match &branch {
            None => Prs::NoBranch,
            Some(branch) => self.pull_requests(worktree, branch)?,
        };
        let pr_heads = match &prs {
            Prs::Lookup(PrLookup::Known(prs)) => {
                prs.iter().map(|pr| pr.head_ref_oid.as_str()).collect()
            }
            _ => Vec::new(),
        };
        let unpushed = has_unpushed(self.runner, worktree, &pr_heads)?;
        Ok(Facts {
            head,
            branch,
            local_work,
            unpushed,
            prs,
        })
    }

    fn pull_requests(&self, worktree: &Path, branch: &str) -> Result<Prs, RunError> {
        let Some(url) = remote_url(self.runner, worktree)? else {
            return Ok(Prs::NoRemote);
        };
        Ok(match remote::parse(&url) {
            Remote::Local => Prs::LocalRemote,
            Remote::Other => Prs::Lookup(PrLookup::Unknown(
                "the remote URL has no owner/name path".to_owned(),
            )),
            Remote::Hosted(repo) => Prs::Lookup(self.gh.pull_requests(&repo, branch)),
        })
    }
}

/// What `git` and `gh` tell about one worktree.
#[derive(Debug, Clone)]
struct Facts {
    head: String,
    /// `None` for a detached HEAD.
    branch: Option<String>,
    /// Work that `git worktree remove` would delete, and that exists
    /// nowhere else.
    local_work: Option<LocalWork>,
    /// HEAD has commits that are on no remote-tracking branch and in no
    /// pull request head.
    unpushed: bool,
    prs: Prs,
}

/// Work in a worktree that exists nowhere else (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalWork {
    /// `git status` shows changes. Untracked files count. Ignored files do
    /// not, because they are build output or caches.
    Uncommitted,
    /// An ignored directory, relative to the worktree, holds a git
    /// repository. `git status` does not show its commits and changes.
    IgnoredRepository(String),
    /// A file marked skip-worktree or assume-unchanged exists. `git status`
    /// does not show its changes.
    HiddenChange(String),
}

impl LocalWork {
    fn reason(&self) -> Reason {
        match self {
            Self::Uncommitted => Reason::UncommittedChanges,
            Self::IgnoredRepository(_) => Reason::IgnoredRepository,
            Self::HiddenChange(_) => Reason::HiddenChange,
        }
    }

    /// What a person must do before `git worktree remove`.
    fn advice(&self) -> String {
        match self {
            Self::Uncommitted => "commit or discard the changes".to_owned(),
            Self::IgnoredRepository(dir) => {
                format!("the ignored directory {dir} holds a git repository: push or move its work")
            }
            Self::HiddenChange(file) => {
                format!("{file} is marked skip-worktree or assume-unchanged: examine its changes")
            }
        }
    }
}

/// Where the pull request state comes from.
#[derive(Debug, Clone)]
enum Prs {
    /// A detached HEAD has no branch to look up.
    NoBranch,
    NoRemote,
    LocalRemote,
    Lookup(PrLookup),
}

#[derive(Debug, PartialEq, Eq)]
enum Rule<'a> {
    Remove(&'a PullRequest),
    Suggest(Reason),
    Nothing,
}

/// The rules of ADR 0004 and the suggestion ages of docs/worktrees.md. `age`
/// is the age of the worktree in days, `None` when it is unknown.
fn decide<'a>(facts: &'a Facts, age: Option<u64>, limits: &AgeLimits) -> Rule<'a> {
    let prs: &[PullRequest] = match &facts.prs {
        Prs::Lookup(PrLookup::Known(prs)) => prs,
        _ => &[],
    };
    let has = |state: PrState| prs.iter().any(|pr| pr.state == state);
    if has(PrState::Open) {
        return Rule::Nothing;
    }
    let merged_here = prs
        .iter()
        .find(|pr| pr.state == PrState::Merged && pr.head_ref_oid == facts.head);
    if let Some(pr) = merged_here
        && facts.branch.is_some()
        && facts.local_work.is_none()
        && !facts.unpushed
    {
        // ADR 0005: an unknown age never allows an automatic removal.
        return match age {
            Some(_) => Rule::Remove(pr),
            None => Rule::Suggest(Reason::AgeUnknown),
        };
    }
    let reason = if let Some(work) = &facts.local_work {
        work.reason()
    } else if facts.unpushed {
        Reason::UnpushedCommits
    } else if has(PrState::Merged) {
        Reason::MergedOtherHead
    } else if has(PrState::Closed) {
        Reason::ClosedPullRequest
    } else {
        match &facts.prs {
            Prs::NoRemote => Reason::NoRemote,
            Prs::LocalRemote => Reason::LocalRemote,
            Prs::Lookup(PrLookup::Unknown(_)) => Reason::PullRequestUnknown,
            Prs::NoBranch | Prs::Lookup(PrLookup::Known(_)) => Reason::NoPullRequest,
        }
    };
    let wait = if has(PrState::Merged) || has(PrState::Closed) {
        limits.suggestion
    } else {
        limits.worktree_without_pr
    };
    match age {
        Some(days) if days < u64::from(wait) => Rule::Nothing,
        _ => Rule::Suggest(reason),
    }
}

fn remove_action(link: &Link, branch: &str, head: &str, delete_branch: bool) -> Action {
    Action::RemoveWorktree {
        repository: link.repository.clone(),
        worktree: link.worktree.clone(),
        branch: branch.to_owned(),
        head: head.to_owned(),
        delete_branch,
    }
}

/// A text for a suggestion that harava cannot remove itself, or that needs
/// a fix of `gh`.
fn hint(link: &Link, facts: &Facts) -> Option<String> {
    let command = format!(
        "git -C {} worktree remove {}",
        link.repository.display(),
        link.worktree.display()
    );
    if let Some(work) = &facts.local_work {
        Some(format!("{}, then: {command}", work.advice()))
    } else if facts.branch.is_none() {
        Some(command)
    } else if let Prs::Lookup(PrLookup::Unknown(why)) = &facts.prs {
        Some(why.clone())
    } else {
        None
    }
}

/// The result of [`remove`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    /// Bytes freed, measured before the removal. In a dry run, the bytes
    /// that the removal would free.
    pub bytes: u64,
    pub dry_run: bool,
    pub branch: BranchOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchOutcome {
    Deleted,
    /// The worktree is removed, but the branch stays. The text tells why.
    Kept(String),
    /// A dry run changes nothing.
    NotChanged,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error("the action is not a worktree removal")]
    NotWorktreeAction,
    #[error(transparent)]
    NotLinked(#[from] WorktreeError),
    #[error("{0} is a main checkout")]
    MainCheckout(PathBuf),
    #[error("{path} changed after the scan: {what}")]
    Changed { path: PathBuf, what: String },
    #[error("{0} has changes that are not committed")]
    Dirty(PathBuf),
    #[error("{path}: {what}")]
    LocalWork {
        path: PathBuf,
        reason: Reason,
        what: String,
    },
    #[error("{0} contains a mount point or another file system")]
    MountInside(PathBuf),
    #[error("git refused to remove {path}: {message}")]
    Refused { path: PathBuf, message: String },
    #[error("cannot measure {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("stopped before removal finished")]
    Interrupted { partial: bool },
    #[error(transparent)]
    Git(#[from] RunError),
}

impl RemoveError {
    /// The suggestion reason for the worktree when the removal failed, or
    /// `None` when the engine only skips the item.
    pub fn suggestion_reason(&self) -> Option<Reason> {
        match self {
            RemoveError::Refused { .. } => Some(Reason::GitRefused),
            RemoveError::Dirty(_) => Some(Reason::UncommittedChanges),
            RemoveError::LocalWork { reason, .. } => Some(*reason),
            _ => None,
        }
    }
}

/// Executes an [`Action::RemoveWorktree`].
///
/// It checks again that the worktree is a linked worktree of `repository`,
/// that it is on `branch` at the commit `head`, that it has no local work
/// (changes that are not committed, an ignored repository, a hidden change),
/// and that it contains no mount point. Then it runs `git worktree remove`
/// without `--force`. With `delete_branch`, it deletes the branch only when
/// `refs/heads/<branch>` still points to `head`. A dry run does the checks,
/// which only read, and changes nothing.
pub fn remove(
    runner: &Runner,
    mounts: &MountTable,
    action: &Action,
    dry_run: bool,
) -> Result<Removal, RemoveError> {
    let Action::RemoveWorktree {
        repository,
        worktree,
        branch,
        head,
        delete_branch,
    } = action
    else {
        return Err(RemoveError::NotWorktreeAction);
    };
    let link = Link::read(worktree)?.ok_or_else(|| RemoveError::MainCheckout(worktree.clone()))?;
    let changed = |what: String| RemoveError::Changed {
        path: worktree.clone(),
        what,
    };
    if fs::canonicalize(repository).ok().as_ref() != Some(&link.repository) {
        return Err(changed(format!(
            "its main repository is {}",
            link.repository.display()
        )));
    }
    let found_head = head_oid(runner, &link.worktree)?;
    if found_head != *head {
        return Err(changed(format!("HEAD is {found_head}, not {head}")));
    }
    let found_branch = current_branch(runner, &link.worktree)?;
    if found_branch.as_deref() != Some(branch.as_str()) {
        return Err(changed(format!("the branch is no longer {branch}")));
    }
    match local_work(runner, &link.worktree)? {
        None => {}
        Some(LocalWork::Uncommitted) => return Err(RemoveError::Dirty(worktree.clone())),
        Some(work) => {
            return Err(RemoveError::LocalWork {
                path: worktree.clone(),
                reason: work.reason(),
                what: work.advice(),
            });
        }
    }
    let walk = fsops::walk_until(&link.worktree, mounts, runner.stop(), 0, |_| {
        Visit::SkipBelow
    })
    .map_err(|source| {
        if source.kind() == io::ErrorKind::Interrupted {
            RemoveError::Interrupted { partial: false }
        } else {
            RemoveError::Io {
                path: worktree.clone(),
                source,
            }
        }
    })?;
    if !walk.not_entered.is_empty() {
        return Err(RemoveError::MountInside(worktree.clone()));
    }
    let bytes = walk.item.bytes;
    if dry_run {
        return Ok(Removal {
            bytes,
            dry_run,
            branch: BranchOutcome::NotChanged,
        });
    }
    let output = runner
        .run(&git(
            &link.repository,
            [
                OsString::from("worktree"),
                "remove".into(),
                link.worktree.clone().into(),
            ],
        ))
        .map_err(|error| match error {
            RunError::Interrupted { .. } => RemoveError::Interrupted { partial: true },
            other => RemoveError::Git(other),
        })?;
    if !output.success() {
        return Err(RemoveError::Refused {
            path: worktree.clone(),
            message: output.stderr.trim().to_owned(),
        });
    }
    let branch = if *delete_branch {
        if runner.stop().is_requested() {
            BranchOutcome::Kept(format!(
                "the branch {branch} stays: stopped after removing the worktree"
            ))
        } else {
            delete_branch_at_head(runner, &link.repository, branch, head)
        }
    } else {
        BranchOutcome::Kept(format!(
            "the branch {branch} stays: only a merged pull request removes it"
        ))
    };
    Ok(Removal {
        bytes,
        dry_run,
        branch,
    })
}

/// Deletes `branch` only when `refs/heads/<branch>` points to `head`.
/// `git update-ref` compares and deletes in one step, under the lock of the
/// reference, thus a commit that arrives after the check stays.
fn delete_branch_at_head(
    runner: &Runner,
    repository: &Path,
    branch: &str,
    head: &str,
) -> BranchOutcome {
    let reference = format!("refs/heads/{branch}");
    // `git branch -D` refuses a branch that a worktree uses, but `git
    // update-ref` does not.
    match runner.run_ok(&git(repository, ["worktree", "list", "--porcelain"])) {
        Ok(list)
            if list
                .lines()
                .any(|line| line == format!("branch {reference}")) =>
        {
            return BranchOutcome::Kept(format!("a worktree uses the branch {branch}"));
        }
        Ok(_) => {}
        Err(error) => return BranchOutcome::Kept(error.to_string()),
    }
    match runner.run(&git(repository, ["update-ref", "-d", &reference, head])) {
        Ok(output) if output.success() => {}
        Ok(output) => {
            return BranchOutcome::Kept(format!(
                "the branch {branch} is not at {head}: {}",
                output.stderr.trim()
            ));
        }
        Err(error) => return BranchOutcome::Kept(error.to_string()),
    }
    // `git branch -D` also removes the settings of the branch. A branch
    // with no settings gives an error, which does not matter.
    let section = format!("branch.{branch}");
    let _ = runner.run(&git(repository, ["config", "--remove-section", &section]));
    BranchOutcome::Deleted
}

/// The local branch names and the worktree directory names of a main
/// repository, for the volume orphan rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryNames {
    pub branches: BTreeSet<String>,
    /// The directory name of each worktree, the main checkout included.
    pub worktrees: BTreeSet<String>,
}

pub fn repository_names(runner: &Runner, repository: &Path) -> Result<RepositoryNames, RunError> {
    let refs = runner.run_ok(&git(
        repository,
        ["for-each-ref", "--format=%(refname)", "refs/heads/"],
    ))?;
    let list = runner.run_ok(&git(repository, ["worktree", "list", "--porcelain"]))?;
    Ok(RepositoryNames {
        branches: refs
            .lines()
            .filter_map(|line| line.strip_prefix("refs/heads/"))
            .map(str::to_owned)
            .collect(),
        worktrees: list
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .filter_map(|path| Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect(),
    })
}

/// A `git -C <dir>` command. Optional locks are off, so that a command that
/// only reads (`git status`) does not write the index.
fn git<I, S>(dir: &Path, args: I) -> Cmd
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    Cmd::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .timeout(GIT_TIMEOUT)
}

fn head_oid(runner: &Runner, worktree: &Path) -> Result<String, RunError> {
    Ok(runner
        .run_ok(&git(worktree, ["rev-parse", "--verify", "HEAD"]))?
        .trim()
        .to_owned())
}

/// The branch of HEAD, or `None` for a detached HEAD.
fn current_branch(runner: &Runner, worktree: &Path) -> Result<Option<String>, RunError> {
    let cmd = git(worktree, ["symbolic-ref", "--quiet", "HEAD"]);
    let output = runner.run(&cmd)?;
    match output.code {
        Some(0) => Ok(output
            .stdout
            .trim()
            .strip_prefix("refs/heads/")
            .map(str::to_owned)),
        Some(1) => Ok(None),
        code => Err(RunError::Failed {
            command: cmd.display(),
            code,
            stderr: output.stderr.trim().to_owned(),
        }),
    }
}

/// The local work in a worktree, or `None` when `git worktree remove` would
/// delete only content that exists elsewhere or can be made again.
fn local_work(runner: &Runner, worktree: &Path) -> Result<Option<LocalWork>, RunError> {
    if is_dirty(runner, worktree)? {
        return Ok(Some(LocalWork::Uncommitted));
    }
    if let Some(dir) = ignored_repository(runner, worktree)? {
        return Ok(Some(LocalWork::IgnoredRepository(dir)));
    }
    Ok(hidden_change(runner, worktree)?.map(LocalWork::HiddenChange))
}

/// An ignored directory that holds a git repository at any level. A name
/// that is not valid UTF-8 cannot be examined, thus it counts.
fn ignored_repository(runner: &Runner, worktree: &Path) -> Result<Option<String>, RunError> {
    let listing = runner.run_ok(&git(
        worktree,
        [
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    ))?;
    Ok(listing
        .split('\0')
        .filter_map(|path| path.strip_suffix('/'))
        .find(|dir| {
            dir.contains(char::REPLACEMENT_CHARACTER) || holds_repository(&worktree.join(dir))
        })
        .map(str::to_owned))
}

/// True when the directory, or a directory below it, is a git repository.
/// The search does not follow symbolic links and stays on one file system.
/// A directory that cannot be read counts as a repository.
fn holds_repository(dir: &Path) -> bool {
    let Ok(device) = fs::symlink_metadata(dir).map(|meta| meta.dev()) else {
        return true;
    };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if classify::is_repository_path(&dir) {
            return true;
        }
        let Ok(listing) = fs::read_dir(&dir) else {
            return true;
        };
        for entry in listing {
            let Ok(entry) = entry else {
                return true;
            };
            // The metadata of a directory entry does not follow a symbolic
            // link.
            let Ok(meta) = entry.metadata() else {
                return true;
            };
            if meta.is_dir() && meta.dev() == device {
                stack.push(entry.path());
            }
        }
    }
    false
}

/// A file that is marked skip-worktree (`S`) or assume-unchanged (a lower
/// case tag) in `git ls-files -v`, and that exists. A sparse checkout marks
/// the files outside its cone skip-worktree, but they do not exist.
fn hidden_change(runner: &Runner, worktree: &Path) -> Result<Option<String>, RunError> {
    let listing = runner.run_ok(&git(worktree, ["ls-files", "-z", "-v"]))?;
    Ok(listing
        .split('\0')
        .filter_map(|line| line.split_once(' '))
        .filter(|(tag, _)| *tag == "S" || tag.chars().all(|c| c.is_ascii_lowercase()))
        .map(|(_, path)| path)
        .find(|path| {
            path.contains(char::REPLACEMENT_CHARACTER)
                || fs::symlink_metadata(worktree.join(path)).is_ok()
        })
        .map(str::to_owned))
}

/// Untracked files count as changes; ignored files do not. The options
/// override a user config that hides untracked files or submodules.
fn is_dirty(runner: &Runner, worktree: &Path) -> Result<bool, RunError> {
    let status = runner.run_ok(&git(
        worktree,
        [
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    ))?;
    Ok(!status.trim().is_empty())
}

/// True when HEAD has a commit that is on no remote-tracking branch and in
/// no pull request head. A squash merge and a removed remote branch do not
/// make the commits of a merged pull request unpushed: GitHub has them.
fn has_unpushed(runner: &Runner, worktree: &Path, pr_heads: &[&str]) -> Result<bool, RunError> {
    let mut args = vec![
        "rev-list",
        "--max-count=1",
        "--ignore-missing",
        "HEAD",
        "--not",
        "--remotes",
    ];
    args.extend(pr_heads.iter().copied().filter(|oid| gh::is_oid(oid)));
    Ok(!runner.run_ok(&git(worktree, args))?.trim().is_empty())
}

/// The URL of the remote, in the order of `gh`: `upstream`, `github`,
/// `origin`, else the first remote.
fn remote_url(runner: &Runner, worktree: &Path) -> Result<Option<String>, RunError> {
    let remotes = runner.run_ok(&git(worktree, ["remote"]))?;
    let names: Vec<&str> = remotes.lines().collect();
    let Some(name) = ["upstream", "github", "origin"]
        .into_iter()
        .find(|name| names.contains(name))
        .or(names.first().copied())
    else {
        return Ok(None);
    };
    let url = runner.run_ok(&git(worktree, ["remote", "get-url", name]))?;
    Ok(Some(url.trim().to_owned()))
}

fn symlink_metadata(path: &Path) -> Result<fs::Metadata, WorktreeError> {
    fs::symlink_metadata(path).map_err(|source| WorktreeError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn canonicalize(path: &Path) -> Result<PathBuf, WorktreeError> {
    fs::canonicalize(path).map_err(|source| WorktreeError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// The content of a small git file, without the line end.
fn read_small(path: &Path) -> Result<String, WorktreeError> {
    let bytes = fsops::read_head(path, SMALL_FILE).map_err(|source| WorktreeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}
