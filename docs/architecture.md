# Architecture

## Two parts

- `harava`, one Rust binary, has all the logic: it classifies, plans, removes and writes the state files. A systemd user timer runs `harava clean` one time each day.
- The GNOME Shell extension in `extension/` only shows the output of `harava status` and calls `harava` commands (ADR 0001). It never removes a file, and it does not write `config.json`.

The JSON of `harava status`, `harava history --json` and `harava pending --json` is the contract between the two parts. [status.md](status.md) defines it.

## Module map

All modules are in one crate. `src/lib.rs` declares all of them, so that a new module does not change `lib.rs`. `src/main.rs` only parses the command line and calls `commands::run`.

| Module | File | Content | Owner area |
|---|---|---|---|
| `cli` | `src/cli.rs` | The command line (clap): commands and their arguments. | foundation |
| `commands` | `src/commands.rs` | The body of each command, and the `Context` (paths, runner, mount table, time). | commands |
| `config` | `src/config.rs` | `config.json`: schema, defaults, load, save, `get` and `set` by a dotted key. See [config.md](config.md). | foundation |
| `paths` | `src/paths.rs` | Locations of the config file and the state files, from `HOME` and the XDG variables. | foundation |
| `model` | `src/model.rs` | Shared types: `Class`, `Reason`, `Proof`, `Item`, `Subject`, `Suggestion`, `Action`, `PlanEntry`, `Plan`, `HistoryEntry`, `UsageEntry`. | foundation |
| `report` | `src/report.rs` | The JSON output types `Status`, `HistoryReport`, `PendingReport`. | foundation |
| `fsops` | `src/fsops.rs` | The safety core: the walk that measures an item, the remover, the mount table, atomic writes, free space. | foundation |
| `run` | `src/run.rs` | Runs external commands (`gh`, `git`, `podman`, `go`) with captured output, environment overrides and a timeout. | foundation |
| `classify` | `src/classify.rs` | The rules: keep rules, signatures, temporary names, suggestion conditions, process check. See [rules.md](rules.md). | classify |
| `worktree` | `src/worktree.rs` | Linked git worktrees and the pull request state from `gh` (ADR 0004). See [worktrees.md](worktrees.md). | worktree |
| `podman` | `src/podman.rs` | Podman images, containers and volumes. See [containers.md](containers.md). | podman and Go cache |
| `gocache` | `src/gocache.rs` | The Go build cache of the user. See [containers.md](containers.md). | podman and Go cache |
| `state` | `src/state.rs` | The state files, the lock, the history, the pending plan, keep decisions and the pause. | state |
| `usage` | `src/usage.rs` | The usage summary ("Where is the rest?"). | usage |
| `engine` | `src/engine.rs` | Plan then execute: one path for all removals. | engine |

An agent changes the modules of its area. A change to a foundation module or to the JSON contract is a separate, small step that keeps the tree compiling (see AGENTS.md).

## Data flow

1. `harava scan` classifies all items in the roots and the caches. It writes the suggestions, the usage summary and the time of the scan. It removes nothing.
2. `harava clean` classifies like `scan`, and then makes a plan: a list of `PlanEntry`, each with one `Action`. In mode `apply`, it executes the plan. In mode `dry-run`, or with `--dry-run`, it writes the plan to `pending.json` and removes nothing.
3. `harava approve` executes the pending plan. `harava remove <ID>...` executes the suggestions that a person selected. These two commands remove in all modes, because a person selected the items. With `--dry-run`, they do all checks and remove nothing. Before each removal, harava examines the item again and skips an item that changed.
4. Each executed entry, and each entry of a dry run, adds one line to `history.jsonl`. A dry run line has `"dry_run": true`.
5. `harava status` reads the state files, the config and the free space, and prints the JSON for the extension. It does not scan.

All removals go through `engine`, also the external commands. Each `Action` has one remover:

| Action | Remover |
|---|---|
| `remove_tree` | `fsops::remove_tree` |
| `remove_worktree` | `worktree` (`git worktree remove`, never `--force`) |
| `podman_image_rm`, `podman_container_rm`, `podman_volume_rm`, `podman_unshare_rm` | `podman` |
| `go_clean_cache` | `gocache` (`go clean -cache`) |

Files are removed only below a configured root. The only exception is the caches outside the roots (the Go build cache and the Podman storage): harava removes them only through their own tool.

## Safety core

`fsops` applies these rules, and has a test for each:

- The walk and the remover never follow a symbolic link. A link is measured and removed as a link.
- They do not cross to another device, and they do not go into a mount point. A bind mount can have the same device number as its source, so harava also reads `/proc/self/mountinfo`. The remover also asks the kernel (`statx`) whether a directory is a mount root.
- The remover removes only a path below the canonical root. It refuses a relative path, a path with `..`, the root itself, and a path through a symbolic link to outside the root. It opens each directory relative to its parent with `O_NOFOLLOW`.
- In a dry run, the remover does all checks, counts the bytes and removes nothing.
- The age of an item is the newest mtime or ctime of all its entries, the item directory included (ADR 0005). When a part cannot be read, the age is unknown and the item is a suggestion.

## State files and the lock

The state files are in `~/.local/state/harava/` (or `$XDG_STATE_HOME/harava/`). `paths::Paths` gives each location. The module `state` reads and writes them.

| File | Content |
|---|---|
| `suggestions.json` | The last `scan` or `clean`: its end time, the size of its automatic plan (`reclaimable_bytes`) and its suggestions. |
| `history.jsonl` | One `HistoryEntry` for each line, the oldest first. |
| `pending.json` | The `Plan` of the last dry run. |
| `keep.json` | Keep decisions from the menu: ID, name, path, and end time or no end. |
| `usage.json` | The usage summary of the last scan. |
| `pause` | The end time of a pause, or `null` for a pause until `harava resume`. |
| `lock` | The lock file. It contains the process ID of the run that holds the lock. |

- Each JSON file has a `version` field. The lines of `history.jsonl` are the history entry of [status.md](status.md), and the format version of status.md applies to them.
- harava writes the JSON files with `fsops::write_atomic`, so a reader never sees a part of a file. It adds lines at the end of `history.jsonl`. When this write fails, for example because the disk is full, harava removes the part of a line that it wrote.
- When a file does not exist, the state is empty. When a file or a history line is not valid, the command stops with a message that names the file and the line. harava does not change or remove that file.
- A keep decision with an end time in the past has no effect. It goes out of `keep.json` at the next `keep` or `unkeep`.
- `harava status` does not show a suggestion that a keep decision or a standing "keep" rule covers. Then it groups the other suggestions again.
- `harava history --limit N` and the `recent` field of `harava status` read only the end of `history.jsonl`. The freed sums read the whole file, one line at a time.

The commands `scan`, `clean`, `approve`, `remove`, `keep`, `unkeep` and `rule cancel` read, change and write state. Each of them holds an exclusive `flock` on `lock` (`state::RunLock`), so that two of these runs cannot occur at the same time. A second run waits up to one second for the lock, and then stops with the message "another harava run is active". The wait is necessary because a child process has a copy of the lock descriptor from its fork until it executes its program, and an `flock` lock stays held while a copy is open. A command that harava starts does not hold the lock after it executes its program, because the descriptor is close-on-exec. `pause` and `resume` do not take the lock: they only replace or remove the `pause` file, and a pause must also work while a long `clean` runs.

## Usage summary

`usage::summarize` makes the usage summary ("Where is the rest?") for `usage.json`:

- A row is a directory below `$HOME`, from depth 1 (directly in `$HOME`) to depth 3, with a size of 1G or more.
- The rows do not overlap. When a directory has rows below it, its own row has only the bytes that are not in those rows. Thus the sum of the rows is the space that the rows show.
- The walk stays on the file system of `$HOME`. It does not go into a mount point or into a directory on another device, for example sshfs or NFS. It does not follow symbolic links.
- The walk does not go into the configured roots, and does not count them, because the scan examines them. The caller can exclude more directories, for example the Podman storage, and give the size of the Podman images and volumes as extra rows.

## External commands

`run::Runner` runs all external commands. A test gives the runner a `PATH` with fake commands; a test never runs the real `gh`, `podman` or `go`. The only network access is `gh`, to read the pull request state.
