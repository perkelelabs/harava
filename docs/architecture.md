# Architecture

## Two parts

- `harava`, one Rust binary, has all the logic: it classifies, plans, removes and writes the state files. A systemd user timer runs `harava clean` one time each day.
- The GNOME Shell extension in `extension/` only shows the output of `harava status` and calls `harava` commands (ADR 0001). It never removes a file, and it does not write `config.json`. Its menu opens a window with the lists, which runs in its own process and follows the same rules (ADR 0006). The menu and the window make the pending plan only with `harava clean --dry-run`, and the window removes a plan only with `harava approve` (ADR 0007). The window changes the config only with `harava` commands, for example `harava config set` for one value. The window and the preferences also read the state of the timer from systemd.

The JSON of `harava status`, `harava history --json`, `harava pending --json`, `harava rule list --json`, `harava approve --json` and `harava remove --json` is the contract between the two parts. [status.md](status.md) defines it.

## Module map

All modules are in one crate. `src/lib.rs` declares all of them, so that a new module does not change `lib.rs`. `src/main.rs` only parses the command line and calls `commands::run`.

| Module | File | Content | Owner area |
|---|---|---|---|
| `cli` | `src/cli.rs` | The command line (clap): commands and their arguments. | foundation |
| `commands` | `src/commands.rs` | The body of each command, and the `Context` (paths, runner, mount table, time). | commands |
| `config` | `src/config.rs` | `config.json`: schema, defaults, load, save, `get` and `set` by a dotted key. See [config.md](config.md). | foundation |
| `paths` | `src/paths.rs` | Locations of the config file and the state files, from `HOME` and the XDG variables. | foundation |
| `model` | `src/model.rs` | Shared types: `Class`, `Reason`, `Proof`, `Item`, `Subject`, `Suggestion`, `Action`, `PlanEntry`, `Plan`, `HistoryEntry`, `UsageEntry`. | foundation |
| `report` | `src/report.rs` | The JSON output types `Status`, `HistoryReport`, `PendingReport`, `RemovalReport`, `RuleReport`. | foundation |
| `fsops` | `src/fsops.rs` | The safety core: the walk that measures an item, the remover, the mount table, atomic writes, free space. | foundation |
| `run` | `src/run.rs` | Runs external commands (`gh`, `git`, `podman`, `go`) with captured output, environment overrides and a timeout. | foundation |
| `classify` | `src/classify.rs` | The rules: keep rules, signatures, temporary names, suggestion conditions, process check. See [rules.md](rules.md). | classify |
| `worktree` | `src/worktree.rs` | Linked git worktrees and the pull request state from `gh` (ADR 0004). See [worktrees.md](worktrees.md). | worktree |
| `podman` | `src/podman.rs` | Podman images, containers and volumes. See [containers.md](containers.md). | podman and Go cache |
| `gocache` | `src/gocache.rs` | The Go build cache of the user. See [containers.md](containers.md). | podman and Go cache |
| `state` | `src/state.rs` | The state files, the lock, the history, the pending plan, keep decisions and the pause. | state |
| `usage` | `src/usage.rs` | The usage summary ("Where is the rest?"). | usage |
| `engine` | `src/engine.rs` | Plan then execute: one path for all removals. See "Engine" below. | engine |

An agent changes the modules of its area. A change to a foundation module or to the JSON contract is a separate, small step that keeps the tree compiling (see AGENTS.md).

## Data flow

1. `harava scan` makes the plan (see "Engine"): a list of `PlanEntry` with a proof, each with one `Action`, and the suggestions. It writes the suggestions, the size of the plan (`reclaimable_bytes`), the usage summary and the time of the scan. It removes nothing, and it does not change `pending.json`.
2. `harava clean` makes the plan in the same way, and also writes the suggestions and the usage summary. The systemd timer runs it.
   - In mode `dry-run`, or with `--dry-run`, each remover does only its checks. The entries that pass go to `pending.json`, with the `plan_id` (a hash of the entries).
   - In mode `apply`, harava reads the processes, the container mounts and the keep decisions again after the plan, examines each entry again right before its removal, and removes it. The old pending plan goes away.
   - During a pause, `clean` removes nothing and does not change `pending.json`. It tells this in its output. `clean --dry-run` makes the list as usual, because a person asks for it and it removes nothing. In mode `apply`, `clean` reads the pause again before the check of each entry: when a pause starts during the removals, it skips the entries that remain.
3. `harava approve --plan <PLAN_ID>` executes the pending plan, but only when its ID is the ID that the person saw. The entries that it removed leave `pending.json`. The entries that it skipped or could not remove stay. `harava remove <ID>...` executes the suggestions that a person selected. These two commands remove in all modes, because a person selected the items. With `--dry-run`, they do all checks and remove nothing. Before each removal, harava examines the item again and skips an item that changed (see "Engine").
4. Each executed entry, and each entry of a dry run, adds one line to `history.jsonl`. A dry run line has `"dry_run": true`. `approve` and `remove` write the trigger `manual`, `clean` writes `auto`.
5. `harava status` reads the state files, the config and the free space, and prints the JSON for the extension. It does not scan.

## Engine

`engine::Engine` is the one path for all removals, also the external commands. A command makes one engine while it holds the run lock: `Engine::new` takes a reference to the `RunLock`.

The inputs, read one time for each run: the config, the keep decisions, the files that live processes use (`/proc`), the podman inventory with the bind mount sources of the running containers, and the locations of the tool storage (`go env GOCACHE`, `go env GOMODCACHE`, the podman storage and the podman volumes). `Engine::refresh` reads them again.

The plan (`Engine::plan`):

1. For each root, `classify::classify_root` ([rules.md](rules.md)). The classifier resolves the root again with `config::resolve_root`, which does the checks of the config: a symbolic link in the path can change after the config check. A root that the config refuses now is skipped with a note. The engine gives the locations of the tool storage to the classifier (`Inputs::protected`), and the classifier skips an item that is, holds or is in tool storage. Each skipped item of tool storage is a note.
2. The linked worktrees go to one `worktree::Assessor` for the run ([worktrees.md](worktrees.md)):
   - A merged worktree is an automatic entry. The build output entries in it drop out, because `git worktree remove` removes them.
   - The size of a worktree suggestion does not include the build output in it that goes automatically.
   - "Nothing": no rule removes or suggests the worktree directory, but the build output in it can go.
   - When the worktree module cannot examine a worktree, for example because its main repository is gone, the classifier examines the worktree again. It is a `linked_worktree` suggestion with no action, and the build output in it goes as usual. The worktree never gets a proof of its own.
3. An entry or a suggestion in a root that is, is in, or contains the real Go build cache, the Go module cache or the podman storage drops out, with a note. Only the tool cleans its storage.
4. The podman rules ([containers.md](containers.md)), with the signature table of the classifier, and with the names of the worktrees and the local branches of the main repositories that the run found (for the orphan rule). A branch of a worktree that the plan removes is not a known name.
5. The Go build cache: `go_clean_cache` when it is larger than its limit.
6. The keep decisions by ID also apply to the podman objects and the Go build cache. All suggestions are grouped together with `model::group_suggestions`.

A failure of `podman`, `gh` or `go` is a note in the output, not a failed run. When podman fails, the plan has no podman entries. A tool that is not installed is also a note.

When a check that keeps items in use fails, the engine fails closed: the affected automatic entries become suggestions for the rest of the run (`Engine::fail_closed`), in the plan and in the check before a removal. Each case adds a note.

| Failed check | Entries that become suggestions | Reason |
|---|---|---|
| podman is installed but fails, for example `container inspect` exits with 125 or times out: the bind mounts of the running containers are unknown. A podman that is not installed is not a failure. | Trees, `podman unshare` trees and worktrees. The suggestion has no action, and `remove` also refuses these items in that run. | `containers_unknown` |
| `go` is installed but `go env` fails: the Go build cache of `go` can be any directory with its signature. | A directory in a root with the signature of a Go build cache. | `go_cache_unknown` |
| harava cannot read the processes in `/proc` (`classify::HeldFiles::problem`). | All entries, other than `go clean -cache`. The classifier makes its own entries suggestions, and the engine does the same for the merged worktrees and the podman objects. A person can still remove them. | `processes_unknown` |

The check before a removal (`Engine::recheck_planned` for `clean` in mode `apply` and for `approve`, `Engine::recheck_suggestion` for `remove`) runs right before the removal of each entry, not before all of them:

| Entry | Check |
|---|---|
| A tree or a `podman unshare` tree | Its root must be a configured root now. `classify::classify_path` with the current config, keep rules, processes and container mounts must give the same ID, the same removal and (for `approve`) the same rule. The item must not be newer than shown. |
| A worktree | The same, then a new assessment with `git` and `gh`. The head commit must be the same. |
| A podman object | A new inventory: the object must have the same ID (for a volume: the same name and creation time) and the same rule. |
| The Go build cache | `go env GOCACHE` must give the same directory, and the cache must have no keep decision. For `clean`, it must still be larger than its limit. `approve` does not compare the size, because a person approved the removal. The cache changes at each build, thus its age is not compared. |

Each `Action` has one remover:

| Action | Remover |
|---|---|
| `remove_tree` | `fsops::remove_tree`. When the system refuses the access to a part (for example to files that a subuid owns), `podman unshare` removes the rest. A temporary name of Podman or Buildah goes to `podman unshare` at once. |
| `remove_worktree` | `worktree::remove` (`git worktree remove`, never `--force`). Only when the action has `delete_branch` (the merged pull request proof), the branch is deleted, and only when it still points to the planned head commit. A worktree suggestion that a person removes keeps its branch. When git refuses, or the worktree has local work, the worktree becomes a suggestion. |
| `podman_image_rm`, `podman_container_rm`, `podman_volume_rm`, `podman_unshare_rm` | `podman` |
| `go_clean_cache` | `gocache` (`go clean -cache`) |

The human output of a command does not stop its work: when the reader closed the pipe (for example the menu during the lock screen), the output is dropped, and the command finishes its removals and its state files.

Files are removed only below a configured root. The only exception is the caches outside the roots (the Go build cache and the Podman storage): harava removes them only through their own tool.

## Safety core

`fsops` applies these rules, and has a test for each:

- The walk and the remover never follow a symbolic link. A link is measured and removed as a link.
- They do not cross to another device, and they do not go into a mount point. A bind mount can have the same device number as its source, so harava also reads `/proc/self/mountinfo`. The remover also asks the kernel (`statx`) whether a directory is a mount root.
- The remover removes only a path below the canonical root. It refuses a relative path, a path with `..`, the root itself, and a path through a symbolic link to outside the root. The plan gives the canonical root and path: when one of them resolves to another place at the time of the removal, a symbolic link changed after the plan, and the remover refuses.
- The walk and the remover open each directory relative to its parent with `O_NOFOLLOW`, and go back to the parent with `..`. Each step checks the device and the inode, so that a directory that a symbolic link or a rename replaced is not used. They hold one open directory at a time and use a loop, not a recursion, thus a very deep tree cannot use all file descriptors or overflow the stack.
- The remover gives a directory with no write permission for the owner that permission, so that it can empty it. When the directory stays, for example because a mount point is in it, it gets its old mode back.
- In a dry run, the remover does all checks, counts the bytes and removes nothing. A directory that another user owns and that harava cannot write is a permission failure with the note that the removal may need `podman unshare`, because the real run cannot empty it.
- The age of an item is the newest mtime or ctime of all its entries, the item directory included (ADR 0005). When a part cannot be read, the age is unknown and the item is a suggestion.

## State files and the lock

The state files are in `~/.local/state/harava/` (or `$XDG_STATE_HOME/harava/`, or `$HARAVA_STATE_DIR`, see [config.md](config.md)). `paths::Paths` gives each location. The module `state` reads and writes them.

| File | Content |
|---|---|
| `suggestions.json` | The last `scan` or `clean`: its end time, the size of its automatic plan (`reclaimable_bytes`) and its suggestions. |
| `history.jsonl` | One `HistoryEntry` for each line, the oldest first. |
| `pending.json` | The `Plan` of the last dry run, without the entries that `approve` removed, that `keep` kept or that a new `keep_images` keeps, and its `plan_id`. When the `plan_id` does not agree with the entries, the file is not valid. |
| `keep.json` | Keep decisions from the menu and the window: ID, name, path, and end time or no end. A group decision (`harava keep --group`) also has the IDs of its members. |
| `usage.json` | The usage summary of the last scan. |
| `pause` | The end time of a pause, or `null` for a pause until `harava resume`. |
| `lock` | The lock file. It contains the process ID of the run that holds the lock. |

- Each JSON file has a `version` field. The lines of `history.jsonl` are the history entry of [status.md](status.md), and the format version of status.md applies to them.
- harava writes the JSON files with `fsops::write_atomic`, so a reader never sees a part of a file. It adds lines at the end of `history.jsonl`. When this write fails, for example because the disk is full, harava removes the part of a line that it wrote. When the file does not end with a line end, because a crash cut the last line, the new lines start on a new line.
- When a file does not exist, the state is empty. When a file is not valid, the command stops with a message that names the file. A line of `history.jsonl` that is not valid, for example a line that a crash cut, is skipped with a note on standard error that names the line, so that `status` and `history` still work. harava does not change or remove that file.
- A keep decision with an end time in the past has no effect. It goes out of `keep.json` at the next `keep` or `unkeep`.
- `harava status` does not show a suggestion that a keep decision or a standing "keep" rule covers. Then it groups the other suggestions again.
- `harava history --limit N` and the `recent` field of `harava status` read only the end of `history.jsonl`. The freed sums read the whole file, one line at a time.

The commands `scan`, `clean`, `approve`, `remove`, `keep`, `unkeep` and `rule cancel` read, change and write state. `config set`, `root add` and `root remove` write the config. Each of them holds an exclusive `flock` on `lock` (`state::RunLock`), so that two of these runs cannot occur at the same time. A second run waits up to one second for the lock, and then stops with the message "another harava run is active". The wait is necessary because a child process has a copy of the lock descriptor from its fork until it executes its program, and an `flock` lock stays held while a copy is open. A command that harava starts does not hold the lock after it executes its program, because the descriptor is close-on-exec. `pause` and `resume` do not take the lock: they only replace or remove the `pause` file, and a pause must also work while a long `clean` runs.

## Usage summary

`usage::summarize` makes the usage summary ("Where is the rest?") for `usage.json`:

- A row is a directory below `$HOME`, from depth 1 (directly in `$HOME`) to depth 3, with a size of 1G or more.
- The rows do not overlap. When a directory has rows below it, its own row has only the bytes that are not in those rows. Thus the sum of the rows is the space that the rows show.
- The walk stays on the file system of `$HOME`. It does not go into a mount point or into a directory on another device, for example sshfs or NFS. It does not follow symbolic links.
- The walk does not go into the configured roots, and does not count them, because the scan examines them. The caller can exclude more directories, for example the Podman storage, and give the size of the Podman images and volumes as extra rows.

## External commands

`run::Runner` runs all external commands. A test gives the runner a `PATH` with fake commands; a test never runs the real `gh`, `podman` or `go`. A command inherits none of the git variables that select a repository (the list of `git rev-parse --local-env-vars`, for example `GIT_DIR`). Thus, when a git hook or `git rebase --exec` starts harava, `git -C <dir>` examines `<dir>`, not the repository of the caller. The only network access is `gh`, to read the pull request state.
