# Config

harava reads `~/.config/harava/config.json` (or `$XDG_CONFIG_HOME/harava/config.json`) at each start. When the file does not exist, harava uses the defaults. A key that the file does not have gets its default. A key that harava does not know is an error, so that a wrong name (for example of an exception) cannot be ignored without a message. The file has no secrets.

The preferences window does not write the file. It uses `harava config`:

```sh
harava config get                      # the whole config
harava config get age_days.temporary   # one value, as JSON
harava config set mode apply
harava config set roots.0.build_output_age_days 5
harava config set exceptions '["~/tmp/data-*"]'
harava config set keep_images '["fedora:44"]'
```

A key is a dotted path. A number selects an item of a list (`roots.0.policy`). The value is read as JSON when it is valid JSON, else as a string. `set` checks the complete new config, and writes nothing when it is not valid.

The window with the lists also does not write the file. It changes one value at a time with `harava config set`: "Rule…" of the removal list changes the setting of a rule, and "Keep…" adds an image to `keep_images` (see [extension.md](extension.md)).

`config set`, `root add` and `root remove` hold the run lock while they read and write the file, so that a parallel change is not lost. During a long `clean`, they stop with "another harava run is active".

## Keys

| Key | Default | Meaning |
|---|---|---|
| `mode` | `"dry-run"` | `dry-run`: the automatic removal (`clean`, the timer) makes the removal list and removes nothing. `apply`: `clean`, and thus the timer, makes its own list and removes it with no question. `clean --dry-run` makes the list and removes nothing in the two modes. `remove` and `approve` remove in the two modes, and the buttons of the menu and the window work in the same way (ADR 0007). The preferences window calls the values "Off (dry run)" and "On (apply)". |
| `roots` | `[{"path": "~/tmp", "policy": "all", "build_output_age_days": null}]` | The directories whose top-level items harava examines. See "Roots". |
| `age_days` | see "Age limits" | Age limits in days. |
| `unknown_size_limit` | `"100M"` | An unknown item of this size or more is a "large unknown" suggestion. |
| `go_cache_limit` | `"15G"` | `go clean -cache` runs when the Go build cache is larger than this. The value must be more than 0. |
| `target_free_percent` | `15` | The free space target, 1 to 90. It changes only what the user sees (ADR 0003). |
| `exceptions` | `[]` | Glob patterns of paths to keep always, for example `~/tmp/data-*`. A pattern must be absolute or start with `~/`, because harava compares absolute paths: a relative pattern never matches. |
| `keep_images` | `[]` | Container images to keep always: an image name, for example `fedora:44`, or an image ID, for example `sha256:<hex>` or 12 or more hex characters of the ID. A value with no tag keeps all tags. A value cannot be empty or have whitespace. See "Kept images" in [containers.md](containers.md). |
| `standing_rules` | `[]` | Decisions for all similar suggestions. See "Standing rules". |
| `volume_classes` | all `"suggest"` | `suggest` or `auto` for each class of container volume: `build_output`, `go_cache`, `zig_cache`, `package_cache`, `empty_anonymous`. |
| `gh_accounts` | `[]` | A list of `{"remote": "github.com/example-org/*", "account": "example-user"}`. For a remote that matches the glob, `gh` gets the token of that account. |

A size is a string with a binary unit `K`, `M`, `G` or `T` (powers of 1024), or a number of bytes.

## Roots

| Field | Meaning |
|---|---|
| `path` | An absolute path, or a path that starts with `~/`, with no `..` component. It cannot be `/`, the home directory, a directory above it, a directory in the tool storage (`~/.local/share/containers`, `~/.cache/go-build`, `~/go/pkg/mod`), or a directory that contains tool storage, for example `~/.cache`, `~/.local` or `~/go`. harava resolves the symbolic links in the path before these checks, thus a link to the home directory is also refused. |
| `policy` | `all`: all rules. `worktrees`: worktree rules and build output. `build-output`: build output only. `suggest-only`: no automatic removal, only suggestions. |
| `build_output_age_days` | The build output age in this root. `null` uses the default of the policy: 3 days for `all`, 7 days for the other policies. |

A symbolic link can change after `config set`. Thus harava resolves each root again at each run, and does the same checks. When a root fails a check, harava skips the root and shows a note. Each removal below a root uses the resolved path of the root. When the root resolves to another path at the time of the removal, harava does not remove the item.

No worktree root is in the defaults. Add one, for example `{"path": "~/src/worktrees", "policy": "worktrees", "build_output_age_days": null}`.

To add or remove one root, and keep the other entries of the config as they are:

```sh
harava root add ~/src/worktrees --policy worktrees   # the default policy is suggest-only
harava root remove ~/src/worktrees                   # also as an absolute path
```

`root add` needs an existing directory. It writes the path with `~/` when the path is below the home directory. It refuses a path that is a root already, a path with `..`, and a path in or above the tool storage, also through a symbolic link.

When the real Go build cache, the Go module cache or the podman storage of `go env` and `podman info` is in a root, harava does not remove or suggest it, and also not an item that contains it. Only the tool cleans its storage.

## Age limits

All values are 1 or more.

| Key | Default | Applies to |
|---|---|---|
| `temporary` | 1 | Names of temporary-file programs. |
| `model_cache` | 7 | Hugging Face caches and hauler stores. |
| `package_cache` | 14 | Package download caches: Cargo registry, npm `_cacache`, pip or uv cache, Flatpak repository. |
| `volume` | 7 | Build output and build caches in a container volume. |
| `empty_volume` | 1 | An anonymous volume with zero regular files. |
| `image` | 7 | Dangling container images. The age of an image is the ctime of its directory in the image storage. |
| `pullable_image` | 14 | Unused container images with a registry digest. This limit is longer, because an image that was built on this machine and has a registry name also has a registry digest. |
| `container` | 7 | Stopped containers. |
| `unknown` | 14 | Unknown items. A standing "remove" rule uses it. |
| `suggestion` | 7 | The minimum age of a suggestion. |
| `worktree_without_pr` | 30 | A worktree with no pull request becomes a suggestion after this. |

Build output and build caches below a root (Cargo output, `node_modules`, venv, Go build cache directory, Zig cache) use the build output age of the root.

## Standing rules

A person makes a standing rule from a group of suggestions with `harava remove --standing <GROUP_ID>` or `harava keep --standing <GROUP_ID>` (see [status.md](status.md)). The ID of a single item with `group_decision: true` also makes a rule. The preferences window shows the rules (`harava rule list --json`), and `harava rule cancel <RULE_ID>` cancels a rule.

| Field | Meaning |
|---|---|
| `id` | The ID of the group that the rule was made from. |
| `decision` | `remove` or `keep`. |
| `directory` | The parent directory of the group, an absolute path. |
| `class` | The class of the group. It cannot be `git_repository` or `worktree`: a person decides about each git repository and each worktree (ADR 0002). |
| `reason` | The reason of the group. It must be a suggestion reason. |
| `created` | The time when the person made the rule. |

A standing "remove" rule removes only items that are older than the age limit of their class.

## Trial runs

Two environment variables move the files of harava to other directories, for example to try harava on a computer where it is not installed yet:

| Variable | Replaces |
|---|---|
| `HARAVA_CONFIG_DIR` | `~/.config/harava`: harava reads `config.json` in this directory. |
| `HARAVA_STATE_DIR` | `~/.local/state/harava`: the state files and the run lock. |

They take precedence over `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. A value must be an absolute path, else harava stops with an error, so that a trial run never uses the real files. The variables change only the files of harava: `HOME` stays, the roots with `~/` are below the real home directory, and `git`, `gh`, `go` and `podman` get the environment of harava as it is.

```sh
HARAVA_CONFIG_DIR=/tmp/trial/config HARAVA_STATE_DIR=/tmp/trial/state harava clean --dry-run
```
