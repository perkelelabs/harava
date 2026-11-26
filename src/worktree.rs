//! Git worktrees: find linked worktrees below a root, and decide with `git`
//! and `gh` whether the pull request of the branch is merged (ADR 0004).
//!
//! Owner: the worktree area. All commands go through `run::Runner`. Each
//! `gh` call gets `GH_TOKEN` from `gh auth token --user <account>` when the
//! config maps the remote to an account; harava never runs
//! `gh auth switch`. A `gh` error means "unknown", never "no pull request".
//! Removal is `Action::RemoveWorktree`: `git worktree remove` without
//! `--force`, then the local branch is deleted.
