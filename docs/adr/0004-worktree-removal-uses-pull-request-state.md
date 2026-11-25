# Worktree removal uses the pull request state from gh

Status: accepted.

A squash merge or a rebase merge makes new commits on the target branch, so `git branch --merged` does not show the branch as merged. harava reads the pull request state of the branch with `gh pr list --head <branch> --state all`. It removes a worktree and its local branch only when the pull request is merged, the worktree has no changes that are not committed, and the branch has no commits that are not pushed.

## Considered Options

- `git branch --merged` or `git cherry`: they miss squash merges, and a missed merge keeps the worktree, but a wrong match removes work.
- Branch removed on the remote: many repositories keep the branch after the merge, and a removed branch does not tell whether the pull request was merged or closed.

## Consequences

- This is the only network access of harava. When `gh` is not installed or not logged in, worktrees are never removed automatically.
- `gh` uses its active account. The config can map a remote URL pattern to a different `gh` account, for a user who has more than one account.
- A worktree with a closed pull request that is not merged is a suggestion (ADR 0002).
