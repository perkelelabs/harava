# Worktree removal uses the pull request state from gh

Status: accepted.

A squash merge or a rebase merge makes new commits on the target branch, so `git branch --merged` does not show the branch as merged. harava reads the pull request state of the branch with `gh pr list --head <branch> --state all`. It removes a worktree and its local branch only when the pull request is merged, the head commit of the merged pull request is the local head of the branch, no other pull request of the branch is open, the worktree has no changes that are not committed, and the branch has no commits that are not pushed.

## Considered Options

- `git branch --merged` or `git cherry`: they miss squash merges, and a missed merge keeps the worktree, but a wrong match removes work.
- Branch removed on the remote: many repositories keep the branch after the merge, and a removed branch does not tell whether the pull request was merged or closed.

## Consequences

- This is the only network access of harava. When `gh` is not installed, is not logged in or gives an error, the state is unknown and the worktree is never removed automatically.
- `--head` finds pull requests by the branch name only. The check of the head commit stops a match with an old pull request or a fork that used the same branch name.
- `gh` uses its active account. The config can map a remote URL pattern to a different `gh` account, for a user who has more than one account. harava then gives the token of that account to each `gh` call in `GH_TOKEN`. It never changes the active account.
- Files that git ignores do not stop the removal, and `git worktree remove` deletes them together with the worktree. There are two exceptions, because `git status` does not show the work in them: an ignored directory that holds a git repository, and a changed file that is marked skip-worktree or assume-unchanged. Then the worktree is a suggestion.
- Only the merged pull request proof deletes the local branch. When a person removes a worktree suggestion, harava removes the worktree and keeps the branch, because the branch can be the only reference to its commits.
- harava never uses `git worktree remove --force`. When git refuses to remove a worktree, for example because of submodules, the worktree is a suggestion.
- A worktree with a closed pull request that is not merged is a suggestion (ADR 0002).
