# Worktrees

harava removes a linked git worktree when its pull request is merged (ADR 0004). This file tells how harava decides, and what it does. The code is in `src/worktree.rs`.

## What is a worktree

A linked worktree is a directory with a `.git` file that starts with `gitdir:`. The classifier finds these directories below the roots. Then harava reads the `.git` file and the files in the administrative directory of the worktree (`<repository>/.git/worktrees/<name>`) to find the main repository.

harava does not examine these directories as worktrees:

- A main checkout: its `.git` is a directory. harava never removes a main checkout.
- A submodule: it has a `.git` file, but its git directory has no `commondir` file.
- A copy or a moved worktree: the main repository has the worktree at a different path.
- A symbolic link to a worktree.

harava keeps a worktree that is locked with `git worktree lock`.

## The data that harava reads

From `git`, in the worktree:

- The head commit and the branch. A detached HEAD has no branch.
- Changes that are not committed: `git status --porcelain`. Untracked files are changes. Files that git ignores are not changes, because `git worktree remove` removes them with the worktree.
- Work that `git status` does not show (ADR 0004):
  - An ignored directory that holds a git repository at any level. harava reads the ignored directories with `git ls-files --others --ignored --exclude-standard --directory`. The repository can have commits that exist nowhere else.
  - A file that is marked skip-worktree or assume-unchanged (`git ls-files -v`), and that exists. A file that a sparse checkout leaves out is also marked skip-worktree, but it does not exist, thus it does not count.
- Commits that are not pushed: commits of HEAD that are on no remote-tracking branch and in no pull request head. A squash merge, and a remote branch that was deleted after the merge, do not make the commits of a merged pull request "not pushed", because GitHub has them.
- The remote: `upstream`, `github` or `origin`, in this order (the order of `gh`). When none of these exists, harava uses the first remote.

From `gh`, for the branch:

```sh
gh pr list --repo HOST/OWNER/NAME --head BRANCH --state all --limit 100 \
  --json number,state,headRefOid,mergedAt,url
```

harava reads `HOST/OWNER/NAME` from the remote URL. It reads the ssh form (`git@github.com:example-org/example.git`) and the URL forms (`https://`, `ssh://`, `git://`).

## Automatic removal

harava removes a worktree and its local branch automatically only when all these conditions are true:

1. A pull request of the branch is merged.
2. The head commit of that pull request (`headRefOid`) is the local head commit of the worktree.
3. No pull request of the branch is open.
4. The worktree has no changes that are not committed, no ignored directory with a git repository, and no file marked skip-worktree or assume-unchanged.
5. The branch has no commits that are not pushed.
6. The age of the worktree is known (ADR 0005).

The age limit does not apply: a merged worktree is removed at the next `clean`. In mode `dry-run`, `clean` only lists it.

## Suggestions

When a condition is false, the worktree can be a suggestion. The first row that applies gives the reason.

| Reason | Condition | Age before the suggestion |
|---|---|---|
| `uncommitted_changes` | The worktree has changes that are not committed. | 7 days with a pull request, else 30 days |
| `ignored_repository` | An ignored directory in the worktree holds a git repository. | 7 days with a pull request, else 30 days |
| `hidden_change` | A file in the worktree is marked skip-worktree or assume-unchanged. | 7 days with a pull request, else 30 days |
| `unpushed_commits` | The branch has commits that are not pushed. | 7 days with a pull request, else 30 days |
| `merged_other_head` | A pull request is merged, but its head commit is not the local head commit. | 7 days |
| `closed_pull_request` | A pull request is closed, not merged. | 7 days |
| `no_pull_request` | The branch has no pull request, or the HEAD is detached. | 30 days |
| `no_remote` | The repository has no remote. | 30 days |
| `local_remote` | The remote is a path on this machine. | 30 days |
| `pull_request_unknown` | `gh` did not give the state (see below). | 30 days |
| `age_unknown` | All conditions of the automatic removal are true, but a part of the worktree cannot be read. | none |

The age is the time since the newest change of a file in the worktree (ADR 0005). The 7 days are `age_days.suggestion` and the 30 days are `age_days.worktree_without_pr` in the config. When the age is unknown, the worktree is a suggestion at once.

When a pull request of the branch is open, the worktree is not a suggestion.

You can remove a suggested worktree from the menu, except in two cases. When the worktree has one of the three kinds of work above (`uncommitted_changes`, `ignored_repository`, `hidden_change`), or when the HEAD is detached, the suggestion shows what to do and a `git` command to use.

When a person removes a suggested worktree, harava removes the worktree and keeps the local branch, because the branch can be the only reference to its commits (ADR 0004). `git worktree add <path> <branch>` makes a worktree for the branch again. Only the automatic removal with a merged pull request deletes the branch.

## When `gh` does not give the state

These problems make the pull request state unknown. An unknown state is never "no pull request", and it never allows an automatic removal:

- `gh` is not installed or is not logged in.
- `gh` gives an error, or does not answer in 30 seconds.
- `gh` gives JSON that is not valid, or a head commit that is not a full commit ID.
- The branch has 100 or more pull requests, thus the list can be incomplete.
- The remote URL does not have the form `HOST/OWNER/NAME`, for example a GitLab subgroup.

The suggestion shows the problem.

## Accounts

`gh` uses its active account. When you have more than one `gh` account, you can map a remote to an account in the config:

```json
"gh_accounts": [{"remote": "github.com/example-org/*", "account": "work-account"}]
```

The pattern is a glob for `HOST/OWNER/NAME`, and the case of the letters is not important. For a remote that matches, harava gets the token with `gh auth token --hostname HOST --user ACCOUNT` one time for each run. It gives the token to `gh pr list` in `GH_TOKEN` (and in `GH_ENTERPRISE_TOKEN` for a GitHub Enterprise Server host). harava never runs `gh auth switch`, thus the active account does not change.

## Network access

`gh pr list` is the only network access of harava. harava runs `gh` with `GH_TELEMETRY=0`, `GH_NO_UPDATE_NOTIFIER=1` and `GH_PROMPT_DISABLED=1`, so that `gh` does not send telemetry, does not look for a new version, and does not ask questions.

## Removal

Right before the removal, harava examines the worktree again with the classifier (keep rules, processes, container mounts) and with a new assessment (`git` and `gh`). It skips the worktree when the result is different from the plan or the suggestion, for example when the head commit moved. Then the remover examines it one more time. It does not remove the worktree when one of these is true:

- The worktree is no longer a linked worktree of the same main repository.
- The head commit or the branch is not the same as in the plan.
- The worktree has changes that are not committed, an ignored directory with a git repository, or a file marked skip-worktree or assume-unchanged.
- The worktree contains a mount point or a directory on another file system.

Then harava measures the size of the worktree, and runs `git -C <repository> worktree remove <worktree>`. It never uses `--force`. When git refuses, for example because the worktree contains submodules, the worktree becomes a `git_refused` suggestion.

Then, only for a merged pull request, harava deletes the local branch with `git update-ref -d refs/heads/<branch> <head>`. git deletes the branch only when it still points to the head commit of the plan, and it compares and deletes in one step. Else the branch stays. A branch that another worktree uses also stays. After the deletion, harava removes the settings of the branch (`branch.<name>` in the git config), as `git branch -D` does.

When harava cannot examine a worktree, for example because its main repository is gone, the worktree is not removed automatically. It is a `linked_worktree` suggestion with no action, and the suggestion tells to use `git worktree remove`. The output has a note.

A dry run does the checks, which only read, and measures the size. It does not run `git worktree remove` or `git update-ref`.
