# Classification rules

This file tells how harava decides about each item in a root. The code is in `src/classify.rs` and `src/classify/`. The decisions are in ADR 0002 (proofs and suggestions) and ADR 0005 (age). The worktree rules are in [worktrees.md](worktrees.md). The rules for the Podman objects and the Go build cache, which are outside the roots, are in [containers.md](containers.md).

## Items and results

An item is one entry directly in a root: a directory, a file or a symbolic link. harava examines each item and gives it one result:

| Result | Meaning |
|---|---|
| Kept | A keep rule protects the item and all of its content. The menu does not show it. |
| Worktree | The item is a linked worktree. The worktree module decides about it (ADR 0004). |
| Automatic | A proof applies, and the item is older than the age limit of its class. In mode `dry-run`, `clean` only lists it. In mode `apply`, `clean` removes it. |
| Suggestion | A person decides in the menu. |
| Nothing | No rule applies now, for example because the item is too new. |
| Skipped | harava does not examine the item. |

A proof can also apply to a directory in the item, for example `myapp/target`. Then harava removes only that directory, and applies the rules to the rest of the item.

Right before `harava approve`, `harava remove` or `harava clean` in mode `apply` removes an item, harava examines the top-level item again with the same rules, the current config, keep decisions, processes and container mounts. When the result is different, or the item is newer than in the plan, harava does not remove the item.

## Skipped items

harava does not examine these top-level items:

- An item whose path is not valid UTF-8, because the state files and the JSON output need UTF-8 paths. harava also does not remove or suggest a path in an item that is not valid UTF-8.
- A mount point.
- An item on a different file system than the root.
- An item that is a different configured root, or that contains one.
- An item that is tool storage, contains tool storage or is in tool storage. Only the tool removes its storage (see [containers.md](containers.md)). The tool storage is `~/.local/share/containers`, `~/.cache/go-build` and `~/go/pkg/mod`, and also the places that the tools tell: the `graphRoot` and `volumePath` of `podman info`, and `go env GOCACHE GOMODCACHE`.
- The `.git` directory or file of a root that is itself a git checkout or a worktree.

harava keeps the files `.keep` and `.keep-until` directly in the root.

## Age

The age of an item is the time since its newest change. The newest change is the newest mtime or ctime of all files and directories in the item, the item itself included (ADR 0005). The walk does not follow symbolic links. It does not go into a mount point or to a different file system. The content of these is not in the size and not in the age.

When harava cannot read a part of an item, the age is unknown. harava never removes an item with an unknown age automatically:

- A directory with a proof and an unknown age is a suggestion with the reason `age_unknown`.
- An item with no proof and an unknown age gets the usual suggestion reason, and its `age_days` is `null`.
- When a part that harava can read changed less than `age_days.suggestion` days ago, the item is not a suggestion.

## Rule order

harava applies the rules to each item in this order. The first rule that applies gives the result.

1. Keep rules.
2. Linked worktrees go to the worktree module.
3. Proofs: a proof removes the directory that has it, when the directory is older than the age limit.
4. Suggestion conditions, then standing rules.

### 1. Keep rules

A keep rule protects the whole item, also the build output in it. harava examines the keep rules in this order:

| Reason | Rule |
|---|---|
| `keep_file` | The item has a `.keep` file directly in it. A `.keep` file at a lower level has no effect. |
| `keep_until` | The item has a `.keep-until` file directly in it, and the file starts with a date `YYYY-MM-DD`. harava keeps the item to the end of that date in the local time zone. When the file has no valid date, harava keeps the item, because a wrong date must not remove it. |
| `exception` | A glob in `exceptions` in the config matches the path of the item or of a directory above it. |
| `keep_decision` | A person kept the item (`harava keep`), alone or as a member of a group decision (`harava keep --group`), and the decision did not end. The Go build cache has this rule too. |
| `live_process` | A running process uses a file or a directory in the item: its working directory, an open file or a mapped file. harava compares the device and inode numbers that it reads in `/proc`. |
| `container_mount` | A running container has a bind mount whose source is in the item or contains the item. |
| `protected_name` | The name starts with `claude-`. A coding agent uses this prefix for the temporary directories of a session that runs now. |
| `standing_keep` | A standing "keep" rule matches the item. harava examines this rule last, because it needs the class and the reason of the suggestion (see "Standing rules"). |

The rules `exception`, `keep_decision` and `protected_name` also apply to a directory with a proof in an item. Then harava keeps that directory. For `protected_name`, harava keeps only that directory. For `exception`, see "Exceptions" below.

A directory with a keep decision also protects the item or the linked worktree that holds it, because a removal of the item or of the worktree would remove the kept directory. The walk finds the kept directory by its ID. Thus this is also true when the directory has no proof now (for example a venv with a new file in it), and when the policy of the root does not examine its class. The protection needs the kept directory within the walk depth of the current root. A root that is replaced by its parent, or a new linked worktree above a worktree, can put the kept directory deeper.

- A linked worktree, or an item with a proof (a temporary name or a signature), is kept with the reason `keep_decision`. Thus a merged pull request or an old temporary name does not remove it.
- An item suggestion has no action, and its hint tells the kept path. A standing "remove" rule does not apply to it.
- The other build output in the worktree or in the item suggestion goes as usual.

The ID of a keep decision comes from the path, the device and the inode of the item. After a rename, or after `cargo clean` and a new build make a new `target` at the same path, the decision no longer matches the item and has no effect. It stays on the page Exceptions until a person cancels it.

The rule `live_process` needs the processes in `/proc`. When harava cannot read `/proc`, or can read the open files of no process other than its own (for example with `hidepid`, `ProtectProc` or a PID namespace), it cannot know which items are in use. Then no removal is automatic: each removal that a proof or a standing rule allows is a suggestion with the reason `processes_unknown`, and its hint tells the problem.

The rule `container_mount` needs the bind mounts of the running containers. When podman is installed but fails, the engine makes each removal of a tree or a worktree in the roots a suggestion with the reason `containers_unknown` and no action, for that run. When `go` is installed but `go env` fails, a directory with the signature of a Go build cache can be the Go build cache of `go`, which only `go` cleans: it is a suggestion with the reason `go_cache_unknown`. See "Engine" in [architecture.md](architecture.md).

Exceptions:

- An exception is a glob. A `~/` at the start is the home directory.
- `*` and `?` do not match `/`. Thus `~/tmp/*/fixtures` matches `~/tmp/myapp/fixtures`, but not `~/tmp/myapp/test/fixtures`. `**` matches any number of directory levels.
- An exception also keeps all paths below the path that it matches. A `/` at the end has no effect, and `X/**` also matches `X` itself. Thus `~/tmp/data/` and `~/tmp/data/**` keep `~/tmp/data`.
- harava compares the canonical path and the path in the form of the config. Thus an exception also works when a root is a symbolic link.
- harava never removes a directory that holds a path that an exception matches, because the removal would delete that path. Thus `~/tmp/*/fixtures` also protects `~/tmp/myapp`, which holds `~/tmp/myapp/fixtures`:
  - A directory with a proof (a temporary name or a signature) that holds an excepted path is kept with the reason `exception`.
  - A linked worktree that holds an excepted path is kept: `git worktree remove` would delete the path. The build output in the worktree goes as usual.
  - An item suggestion that holds an excepted path has no action, and its hint tells the path. A standing "remove" rule does not apply to it. The build output in the item goes as usual.
  - A directory that harava cannot read counts as a directory with an excepted path, when a pattern can match below it.

### 2. Linked worktrees

A linked worktree is a directory with a `.git` file that starts with `gitdir:`.

- In an `all` root, a top-level item that is a linked worktree goes to the worktree module.
- In a `worktrees` root, harava finds the linked worktrees in the top-level item and in the two directory levels below it.

The worktree module removes the worktree or makes a suggestion ([worktrees.md](worktrees.md)). The classifier applies the build output rules to the worktree as usual.

In the other cases, the worktree module does not decide about a linked worktree: a top-level linked worktree in a `suggest-only` root, a linked worktree below the top level of an item in an `all` or `suggest-only` root, and a linked worktree that the worktree module cannot examine. Then the item is a suggestion with the reason `linked_worktree` (see "Suggestion conditions"). The suggestion has no action, only a hint: remove the worktree with `git worktree remove`, because `git` refuses when the worktree has work in it.

A directory whose `.git` file points to a git directory that does not exist also counts as a linked worktree, because its main repository can have moved. A submodule has a `.git` file too, but its git directory exists and has no `commondir` file.

### 3. Proofs

A proof is a temporary name, a content signature or a model download cache. A name pattern alone is never a proof. The only exception is the temporary names below.

- harava searches for signatures in the item and in the four directory levels below it. It does not search for signatures below a directory that has a signature.
- Below a directory with a signature, harava searches only for git repositories, in the four directory levels below that directory. A git repository (a `.git` entry or a bare repository) or a linked worktree there makes the directory a suggestion with the class `git_repository`, not a removal. The reason comes from the repository, as in "Suggestion conditions". For example, a `node_modules` with a dependency that is a git checkout is a suggestion.
- A signature proves only the directory that has it, never its parent.
- A directory that is a git repository never has a signature: it has a `.git` entry, or it is a bare repository (`HEAD`, `objects/` and `refs/`). A directory with such a repository directly in it also has no signature. Thus a `CACHEDIR.TAG` in a source directory cannot remove the source.
- When a proof applies to the top-level item, harava removes the whole item. When a proof applies to a directory in the item, harava removes only that directory.
- harava never removes the main repository of linked worktrees automatically, also when it has a temporary name or a signature. Its `.git` directory holds the commits of the worktrees. harava removes the build output next to it as usual.

When a proof applies:

- When the directory is older than the age limit, harava removes it automatically.
- When the age of the directory is unknown, the directory is a suggestion with the reason `age_unknown`.
- When the directory is newer than the age limit, nothing occurs. The next run examines it again.
- When the policy of the root does not allow the class, see "Root policies".

#### Temporary names

| Name | Program |
|---|---|
| `tmp` and 8 characters from `[a-z0-9_]`, for example `tmpk2j4h1x9` | Python `tempfile` |
| `pytest-of-*` | pytest |
| `container_images_storage*` | Podman |
| `buildah-cache-*` | Buildah |

- The pattern must match the full name. The case of the letters must be the same.
- Only a top-level item can have this proof. A file can have it too.
- The reason is `temp_name`, the class is `temporary`, and the age limit is `age_days.temporary` (1 day).
- The proof does not apply when harava finds a git repository, a bare repository or a linked worktree in the item (the search is the same as for the suggestion conditions). Then the item is a suggestion with the class `git_repository`. Logs and scripts do not stop the proof.
- harava removes `container_images_storage*` and `buildah-cache-*` with `podman unshare` (action `podman_unshare_rm`), because a subuid can own files in them (see [containers.md](containers.md)). When harava cannot read a part of them, their age is unknown, and they are suggestions.

#### Signatures

harava examines the signatures in this order. The first signature that matches applies.

| Reason | The directory | Class | Age limit |
|---|---|---|---|
| `node_modules` | Its name is `node_modules`, and it has `.package-lock.json`, `.modules.yaml` or `.yarn-integrity`. | `build_output` | build output age |
| `python_venv` | It has `pyvenv.cfg` with a `home =` line, `bin/` or `Scripts/`, and `lib/` or `Lib/`. All its entries are in the venv layout (see below). | `build_output` | build output age |
| `cargo_target` | It has `.rustc_info.json`, and `debug/` or `release/`. It has no `Cargo.toml` and no `src/`. | `build_output` | build output age |
| `go_build_cache` | It has a `README` with the text "cached build artifacts from the Go build command". | `build_output` | build output age |
| `zig_cache` | It has only directories from `o/`, `h/`, `z/` and `tmp/`. It has `o/`, and `h/` or `z/`. `o/` has one or more entries, and each entry is a directory with a hash name of 32 characters. | `build_output` | build output age |
| `package_cache` | A package download cache (see below). | `build_output` | `age_days.package_cache` (14 days) |
| `hugging_face_cache` | Its name is `models--` and one or more characters, and it has `snapshots/`. | `model_cache` | `age_days.model_cache` (7 days) |
| `hauler_store` | It has `oci-layout`, `index.json` and `blobs/`. Its parent directory has a `*.yaml` or `*.yml` file with `apiVersion: content.hauler.cattle.io` in the first 64 KiB. This manifest can fill the store again. | `model_cache` | `age_days.model_cache` (7 days) |
| `cachedir_tag` | It has a `CACHEDIR.TAG` file that starts with `Signature: 8a477f597d28d172789f06886806bc55`. | `build_output` | build output age |

The build output age is `build_output_age_days` of the root. When this value is `null`, the build output age is 3 days in an `all` root and 7 days in the other roots.

The venv layout is `pyvenv.cfg`, `bin`, `Scripts`, `lib`, `Lib`, `lib64`, `include`, `Include`, `share`, `etc`, `.gitignore`, `.lock`, `CACHEDIR.TAG` and `selfcheck.json`. A venv with other entries, for example source files, is an in-place venv. A top-level in-place venv is a suggestion with the reason `in_place_venv`.

The package download caches:

| Cache | The directory |
|---|---|
| Cargo registry | Its entries are only `index`, `cache`, `src`, `CACHEDIR.TAG` and `.package-cache`. It has `index/`, and `cache/` or `src/`. Each entry in `index/` is a directory whose name ends with `-` and 16 hex characters, for example `index.crates.io-6f17d22bba15001f`. |
| Cargo git sources | Its entries are only `db`, `checkouts` and `CACHEDIR.TAG`. Each entry in `db/` is a directory whose name ends with `-` and 16 hex characters. |
| npm | Its name is `_cacache`, and it has `index-v5/` and `content-v2/`. Only this directory is proven, not all of `~/.npm`. |
| pip | Its entries are only `http`, `http-v2`, `wheels`, `selfcheck` and `selfcheck.json`. It has `http-v2/`, or `http/` with `wheels/` or `selfcheck/`. That HTTP cache directory has one or more entries, and each entry is a directory with a name of one hex character, for example `a/`. |
| uv | It has a valid `CACHEDIR.TAG` and a bucket directory, for example `wheels-v5`. A bucket name is `archive`, `builds`, `built-wheels`, `environments`, `flat-index`, `git`, `interpreter`, `python`, `sdists`, `simple` or `wheels`, then `-v` and a number. |
| Flatpak | A Flatpak installation: it has `repo/`, and `repo/` is an OSTree repository. `repo/` has the directory `objects/` and the file `config` with a `repo_version=` line, and it has no `HEAD`. Thus a bare git repository with the name `repo` is not proven. Its other entries are only `app`, `runtime`, `exports`, `appstream`, `db`, `.changed` and `.removed`. An installation with `overrides/` is not proven, because `overrides/` holds settings of the user. |

CMake output and Go output in `bin/` have no signature. A top-level item with a `CMakeCache.txt` file is a suggestion with the reason `no_signature`.

### 4. Suggestion conditions

An item with no proof is a suggestion when it is older than `age_days.suggestion` (7 days). The first row that applies gives the class and the reason:

| Reason | Class | Condition |
|---|---|---|
| `main_repository` | `git_repository` | The item contains the main repository of linked worktrees: its `.git/worktrees/` directory is not empty. |
| `linked_worktree` | `git_repository` | The item is or contains a linked worktree, and the worktree module does not decide about it (see "Linked worktrees"). The suggestion has no action. |
| `no_remote` | `git_repository` | A git repository in the item has no remote. |
| `local_remote` | `git_repository` | All remotes of a git repository in the item are paths on this machine or `file:` URLs. |
| `git_repository` | `git_repository` | The item contains a git repository with a remote on the network, or a `.git` entry that harava cannot read. A remote does not tell that all commits are pushed. |
| `work_files` | `work_files` | The item has logs, results or scripts: `*.log`, `*.csv`, `*.sh`, or `*.json` with `result` in the name. |
| `model_files_outside_cache` | `model_files` | The item has model files: `*.safetensors`, `*.gguf`, `*.onnx` or `*.tar.zst`. |
| `in_place_venv` | `build_output` | The item is a Python venv with other files in it. |
| `no_signature` | `build_output` | The item has a `CMakeCache.txt` file, or a part of its name is `target`, `build`, `bin`, `dist` or `out`. harava splits the name at `-`, `_` and `.`, thus `myapp-target` and `build_debug` match. |
| `old` | the class of the proof | The item has a proof, but the policy of the root does not allow its class. |
| `large_unknown` | `unknown` | The item is `unknown_size_limit` (100M) or larger. |
| `small_unknown` | `unknown` | All other items. |

- harava searches for git repositories, work files and model files in the item and in the four directory levels below it. It does not search for work files and model files in a directory that has a signature, but it searches for git repositories there (see "Proofs"). The case of the letters in a file name is not important. A top-level file can also be a work file or a model file.
- The size of a suggestion does not include the directories in it that harava removes automatically. For example, `myapp/` is 2G and harava removes `myapp/target/` (1.5G). Then the suggestion `myapp` shows 0.5G.
- Similar suggestions make a group: they have the same parent directory, the same class and the same reason. A group has two or more members. A person can apply one decision to the group (see [status.md](status.md)).
- Suggestions of the classes `git_repository` and `worktree` do not make groups, and their `group_decision` is `false`. A git repository and a worktree can hold commits that exist nowhere else, thus a person decides about each one.

### Standing rules

A person makes a standing rule from a suggestion or a group (`harava remove --standing`, `harava keep --standing`). The rule has a parent directory, a class and a reason. It applies to each item that would be a suggestion with the same parent directory, class and reason, now and in the future.

- A standing "keep" rule keeps the item and all build output in it.
- A standing "remove" rule removes the item automatically when it is older than the age limit of its class. The reason of the removal is `standing_remove`.

| Class | Age limit of a standing "remove" rule |
|---|---|
| `temporary` | `age_days.temporary` (1 day) |
| `build_output` | the build output age of the root |
| `model_cache` | `age_days.model_cache` (7 days) |
| All other classes | `age_days.unknown` (14 days) |

- An item that is older than `age_days.suggestion` but newer than this limit stays a suggestion.
- A standing "remove" rule does not remove an item in a `suggest-only` root, an item of the class `git_repository`, an item with the reason `age_unknown`, or an item with an unknown age.
- harava refuses a standing rule for the classes `git_repository` and `worktree`.

## Root policies

| | `all` | `worktrees` | `build-output` | `suggest-only` |
|---|---|---|---|---|
| Keep rules | yes | yes | yes | yes |
| Linked worktrees to the worktree module | top-level items | to two levels below the top-level item | no | no |
| Temporary names | removed | no | no | suggestion `old` |
| Build output and package caches | removed | removed, only in worktrees | removed | suggestion `old` for a top-level item |
| Model download caches | removed | no | no | suggestion `old` for a top-level item |
| Item suggestions | yes | no | no | yes |
| Default build output age | 3 days | 7 days | 7 days | 7 days |

- A `build-output` root and a `worktrees` root give no item suggestions. They give only the build output, and a suggestion for a directory with a build output signature whose age is unknown (`age_unknown`) or that holds a git repository (class `git_repository`). Thus an old source project in a source root is not a suggestion.
- In a `worktrees` root, harava does not remove build output outside a worktree, for example in the main checkout. harava examines the processes and the container mounts for each worktree, so that a process in one worktree does not keep the other worktrees.
- In a `suggest-only` root, harava removes nothing automatically. A top-level item with a proof is a suggestion with the class of the proof and the reason `old`. A proof in a directory below the top-level item has no effect, and the item gets the usual suggestion reason.

## Examples

A root `~/tmp` with the policy `all` and the default config. The age is the time since the newest change.

```text
~/tmp/
├── tmpk2j4h1x9/                    2 days    removed: temp_name
├── pytest-of-user/                 2 days    removed: temp_name
├── myapp/                          20 days   suggestion: small_unknown, without target/
│   ├── src/main.rs
│   └── target/                     20 days   removed: cargo_target
│       ├── .rustc_info.json
│       └── debug/
├── myapp-target/                   30 days   suggestion: no_signature
├── experiment-1/                   9 days    suggestion: work_files, group experiment-*
│   └── run.log
├── experiment-2/                   9 days    suggestion: work_files, group experiment-*
│   └── run.log
├── hf/                             10 days   suggestion: small_unknown, without the cache
│   └── models--example-org--tiny/  10 days   removed: hugging_face_cache
│       └── snapshots/
├── data-2026/                      40 days   kept: exception "~/tmp/data-*"
├── shared/                         60 days   kept: keep_file
│   └── .keep
└── notes/                          3 days    nothing: too new for a suggestion
```

To keep an item to a date, write the date into `.keep-until` at the top of the item:

```sh
echo 2026-12-31 > ~/tmp/myapp-data/.keep-until
```

harava keeps `~/tmp/myapp-data` to the end of 31 December 2026 in the local time zone.

A root `~/src/worktrees` with the policy `worktrees`:

```text
~/src/worktrees/
└── myapp/
    ├── main/                 main checkout: never removed
    │   └── target/           not removed, because it is not in a linked worktree
    └── feature-a/            linked worktree: the worktree module decides
        └── target/           removed after 7 days: cargo_target
```

A root `~/src` with the policy `build-output`: harava removes `~/src/myapp/target/` after 7 days. `~/src/myapp/` is never a suggestion.
