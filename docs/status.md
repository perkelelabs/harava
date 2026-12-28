# JSON output: the contract with the extension

The GNOME Shell extension reads these outputs of `harava`:

- `harava status`: the state for the top bar and the menu.
- `harava history --json [--limit N]`: the removal history.
- `harava pending --json`: the plan of the last dry run.
- `harava rule list --json`: the standing rules and the keep decisions, for the preferences.
- `harava approve --json` and `harava remove --json`: the result of a removal.

This file defines each field. The Rust types are in `src/report.rs` and `src/model.rs`. A test in `src/report.rs` reads the examples in this file and makes sure that they agree with the types. Change this file, the types and the extension together.

## General rules

- The output is one JSON object on standard output. The exit code is 0. On an error, the exit code is 1 and standard error has the message.
- Each object has all of its fields. A field with no value is `null`, never missing.
- A size is a number of bytes (an integer).
- A time is an RFC 3339 string in UTC, for example `"2026-11-26T11:42:00Z"`.
- A path is an absolute path string.
- `version` is the version of the format, now `1`. A new field does not change the version, so the extension ignores fields that it does not know. When a field changes its meaning or is removed, the version increases.

## `harava status`

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version. |
| `harava_version` | string | The version of the `harava` binary, as `harava --version` shows it: `v1.2.3`, `git-<commit>` or `dev`. See [building.md](building.md), "Version". |
| `free_bytes` | integer | Free space for a normal user on the file system of `$HOME`. |
| `total_bytes` | integer | Size of the file system of `$HOME`. |
| `target_free_percent` | integer | The free space target from the config (ADR 0003). |
| `state` | string | `ok`: free space is at the target or more. `below_target_reclaimable`: below the target, and the automatic removal can remove `reclaimable_bytes`. `below_target_nothing_safe`: below the target, and nothing is safe to remove automatically. `paused`: the automatic removal is paused. `paused` has priority over the other values. |
| `mode` | string | `dry-run` or `apply`. In `dry-run`, the automatic removal removes nothing and stores its plan as pending. |
| `paused_until` | time or null | The end of the pause. `null` when there is no pause, and also when the pause has no end (`state` is then `paused`). |
| `freed_today_bytes` | integer | Sum of the removals since 00:00 local time. Dry run lines are not included. |
| `freed_total_bytes` | integer | Sum of all removals. Dry run lines are not included. |
| `freed_since` | time or null | The time of the first removal that is not a dry run. |
| `reclaimable_bytes` | integer | Size of the items that the automatic removal removes, from the last `scan` or `clean`. After a `clean` in mode `apply`, only the items whose removal failed. `approve` subtracts the items that it removed. `keep` and `config set keep_images` subtract the items that they take out of the pending plan. |
| `suggested_bytes` | integer | Sum of `bytes` of all `suggestions`. |
| `suggested_count` | integer | Number of suggested items. A group counts its members. |
| `pending_count` | integer | Number of entries in the pending plan. 0 when there is no pending plan. |
| `pending_bytes` | integer | Sum of `bytes` of the pending entries. |
| `last_scan` | time or null | The start of the last `scan` or `clean`. The extension shows a message in its menu when this value changes and there are new suggestions, or free space is below the target. |
| `suggestions` | list of suggestion | The suggested removals, the largest first. |
| `usage` | list of usage entry | "Where is the rest?": large places that harava does not clean, the largest first. |
| `recent` | list of history entry | The last removals, the newest first. |

### Suggestion

A suggestion is one item, or a group of similar items. Similar items have the same parent directory, the same class and the same reason. A group has two or more members.

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Stable ID, 16 hex characters. For an item: a hash of the path, device and inode. For a group: a hash of the parent directory, class and reason. A standing rule made from the group has the same ID. |
| `name` | string | Short name for the menu. For an item: the file name, the image name or the volume name. The name of an image from a pull by digest has only 8 hex characters of the digest, for example `ghcr.io/team/lint@sha256:32dac941`. A dangling image has the first 12 characters of its ID. For a group: the common name prefix of the members, then `*`, for example `myapp-*`. |
| `path` | string or null | For an item: its path, or `null` for an object with no path (an image, a container, a volume). For a group: the parent directory. |
| `bytes` | integer | Size. For a group: the sum of the members. |
| `newest_change` | time or null | The newest change time of the files (ADR 0005). `null` when the age is unknown, for example because a part cannot be read. For a group: the newest of the members, or `null` when one member has an unknown age. |
| `kind` | string | `item` or `group`. |
| `class` | string | The class, see "Values" below. |
| `reason` | string | The reason code, see "Values" below. |
| `reason_text` | string | The reason in English, for the menu. |
| `age_days` | integer or null | Whole days since `newest_change`. `null` when the age is unknown. |
| `group_decision` | boolean | `true` when the person can apply one decision to all similar items: one time with the member IDs, or as a standing rule with the group ID. A single item with `true` has no group row: the standing rule then takes the ID of the item (see "Commands for decisions"). |
| `action` | action or null | What `harava remove` runs for this item. `null` for a group, and when harava does not remove the item itself. |
| `hint` | string or null | A text for the person, for example `kind delete cluster --name dev`. |
| `members` | list of suggestion | For a group: the members, each of kind `item`. For an item: an empty list. |

### Action

An object with a `type` field. The other fields depend on the type.

| `type` | Fields | Removal |
|---|---|---|
| `remove_tree` | `path`, `root` | harava removes the tree below the root. |
| `remove_worktree` | `repository`, `worktree`, `branch`, `head`, `delete_branch` | `git worktree remove`. Then, when `delete_branch` is `true`, the local branch is deleted. `head` is the commit of the worktree when harava examined it. When the worktree or the branch is at a different commit, harava does not remove it. Only the merged pull request proof sets `delete_branch` (ADR 0004): a worktree suggestion has `false`, because its branch can be the only reference to its commits. A missing `delete_branch` is `false`. |
| `podman_image_rm` | `id`, `names`, `repo_digests` | `podman image rm`. `names` and `repo_digests` are the lists of the image when harava examined it. When the image has different names or digests, harava does not remove it. |
| `podman_container_rm` | `id` | `podman container rm` |
| `podman_volume_rm` | `name`, `created` | `podman volume rm`. `created` is the creation time that Podman showed when harava examined the volume. When the volume has a different time, it is a new volume with the same name, and harava does not remove it. |
| `go_clean_cache` | none | `go clean -cache` |
| `podman_unshare_rm` | `path`, `root` | Removal through `podman unshare`, for files that a subuid owns. |

### Usage entry

| Field | Type | Meaning |
|---|---|---|
| `kind` | string | `directory`, `podman_images` or `podman_volumes`. |
| `path` | string or null | The directory for kind `directory`, else `null`. |
| `bytes` | integer | Size. The rows do not overlap: when a directory has rows below it, its `bytes` are only the bytes that those rows do not show. Thus the sum of all rows is the space that the rows show. |

### History entry

The same object is in `recent`, in `harava history --json` and in each line of `~/.local/state/harava/history.jsonl`.

| Field | Type | Meaning |
|---|---|---|
| `time` | time | The time of the removal. |
| `name` | string | Short name, as in a suggestion. |
| `path` | string or null | The path, or `null` for an object with no path. |
| `class` | string | The class. |
| `rule` | string | The reason code of the removal. |
| `bytes` | integer | Bytes freed. In a dry run: the bytes that the removal would free. |
| `trigger` | string | `auto`: a rule with a proof removed it. `manual`: a person selected it (`remove`, `approve`). |
| `dry_run` | boolean | `true` for a removal that a dry run only listed. The freed sums do not include these lines. |

### Example

<!-- example: status -->
```json
{
  "version": 1,
  "harava_version": "v0.1.0",
  "free_bytes": 254000000000,
  "total_bytes": 2000000000000,
  "target_free_percent": 15,
  "state": "below_target_reclaimable",
  "mode": "dry-run",
  "paused_until": null,
  "freed_today_bytes": 0,
  "freed_total_bytes": 52428800,
  "freed_since": "2026-11-25T18:03:00Z",
  "reclaimable_bytes": 18228445184,
  "suggested_bytes": 12700000000,
  "suggested_count": 3,
  "pending_count": 2,
  "pending_bytes": 18228445184,
  "last_scan": "2026-11-26T11:42:00Z",
  "suggestions": [
    {
      "id": "6f1c2a9e0b7d4e35",
      "name": "myapp-cache",
      "path": null,
      "bytes": 8300000000,
      "newest_change": "2026-11-11T10:00:00Z",
      "kind": "item",
      "class": "volume",
      "reason": "volume_suggest",
      "reason_text": "volume class is set to suggest",
      "age_days": 15,
      "group_decision": false,
      "action": {"type": "podman_volume_rm", "name": "myapp-cache", "created": "2026-11-01T10:00:00.5+02:00"},
      "hint": null,
      "members": []
    },
    {
      "id": "3240e10a2d591cd1",
      "name": "myapp-*",
      "path": "/home/user/tmp",
      "bytes": 4400000000,
      "newest_change": "2026-11-10T09:00:00Z",
      "kind": "group",
      "class": "unknown",
      "reason": "large_unknown",
      "reason_text": "large item with no known class",
      "age_days": 16,
      "group_decision": true,
      "action": null,
      "hint": null,
      "members": [
        {
          "id": "1a2b3c4d5e6f7081",
          "name": "myapp-data",
          "path": "/home/user/tmp/myapp-data",
          "bytes": 3200000000,
          "newest_change": "2026-11-10T09:00:00Z",
          "kind": "item",
          "class": "unknown",
          "reason": "large_unknown",
          "reason_text": "large item with no known class",
          "age_days": 16,
          "group_decision": true,
          "action": {"type": "remove_tree", "path": "/home/user/tmp/myapp-data", "root": "/home/user/tmp"},
          "hint": null,
          "members": []
        },
        {
          "id": "9e8d7c6b5a4f3021",
          "name": "myapp-logs",
          "path": "/home/user/tmp/myapp-logs",
          "bytes": 1200000000,
          "newest_change": "2026-11-08T17:30:00Z",
          "kind": "item",
          "class": "unknown",
          "reason": "large_unknown",
          "reason_text": "large item with no known class",
          "age_days": 17,
          "group_decision": true,
          "action": {"type": "remove_tree", "path": "/home/user/tmp/myapp-logs", "root": "/home/user/tmp"},
          "hint": null,
          "members": []
        }
      ]
    }
  ],
  "usage": [
    {"kind": "podman_volumes", "path": null, "bytes": 98000000000},
    {"kind": "podman_images", "path": null, "bytes": 45000000000},
    {"kind": "directory", "path": "/home/user/.cache", "bytes": 30000000000}
  ],
  "recent": [
    {
      "time": "2026-11-26T11:42:00Z",
      "name": "tmpk2j4h1x9",
      "path": "/home/user/tmp/tmpk2j4h1x9",
      "class": "temporary",
      "rule": "temp_name",
      "bytes": 1048576000,
      "trigger": "auto",
      "dry_run": true
    },
    {
      "time": "2026-11-25T18:03:00Z",
      "name": "myapp-old-run",
      "path": "/home/user/tmp/myapp-old-run",
      "class": "unknown",
      "rule": "small_unknown",
      "bytes": 52428800,
      "trigger": "manual",
      "dry_run": false
    }
  ]
}
```

## `harava history --json [--limit N]`

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version. |
| `entries` | list of history entry | The removals, the newest first. With `--limit N`, only the newest N. |

<!-- example: history -->
```json
{
  "version": 1,
  "entries": [
    {
      "time": "2026-11-26T11:42:00Z",
      "name": "tmpk2j4h1x9",
      "path": "/home/user/tmp/tmpk2j4h1x9",
      "class": "temporary",
      "rule": "temp_name",
      "bytes": 1048576000,
      "trigger": "auto",
      "dry_run": true
    },
    {
      "time": "2026-11-25T18:03:00Z",
      "name": "myapp-old-run",
      "path": "/home/user/tmp/myapp-old-run",
      "class": "unknown",
      "rule": "small_unknown",
      "bytes": 52428800,
      "trigger": "manual",
      "dry_run": false
    }
  ]
}
```

## `harava pending --json`

The plan of the last dry run of `harava clean`, without the entries that `approve` removed or `keep` kept after it, and without the images that `harava config set` found in `keep_images` after it. `harava clean --dry-run` makes the plan in the two modes, also during a pause. During a pause, `harava clean` with no option does not change the plan. With no pause, it makes the plan in mode `dry-run`, and removes the pending plan in mode `apply`. When a pending plan exists, `plan_id` is always a string. When there is no pending plan, the output is `{"version": 1, "plan_id": null, "created": null, "count": 0, "bytes": 0, "entries": []}`. A dry run that finds nothing to remove removes the pending plan, and so does an `approve` that removes the last entry. An `approve` that receives `SIGTERM` or `SIGINT` stops cleanly: it saves the items that were not removed back to the pending plan, updates the last scan for the completed removals, stops any running child process group, and does not change the mode to `apply` when `--apply` was set. Only a `SIGKILL` or a crash writes no new plan: then the items that it already removed stay in the plan until the next dry run, and each later `approve` skips them.

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version. |
| `plan_id` | string or null | The ID of the plan, 16 hex characters: a hash of the entries. Give it to `harava approve --plan <PLAN_ID>`. Two plans with the same entries have the same ID. `null` when there is no pending plan. |
| `created` | time or null | The time of the dry run that made the plan. `null` when there is no pending plan. |
| `count` | integer | Number of entries. |
| `bytes` | integer | Sum of `bytes` of the entries. |
| `entries` | list of plan entry | The entries, the largest first. |

### Plan entry

| Field | Type | Meaning |
|---|---|---|
| `id`, `name`, `path`, `bytes`, `newest_change` | | As in a suggestion, at the time of the plan. |
| `action` | action | What the removal runs. |
| `class` | string | The class. |
| `reason` | string | The reason code. |
| `reason_text` | string | The reason in English. |
| `trigger` | string | `auto` (a rule with a proof) or `manual` (a person selected it). |
| `evidence` | string or null | What the proof found, for example the path of the `CACHEDIR.TAG` file. `null` for a manual entry. |
| `setting` | setting or null | The config value that the rule of this entry uses. `null` for `merged_pull_request` and `standing_remove`, and when the root of the entry is not in the config now. |

### Setting

harava makes `setting` at each output, from the reason, the action and the config of that time. It is not in `pending.json`, thus it does not change the plan ID. A changed value does not change the list until the next dry run. `approve` examines each entry again with the config of its time, thus a larger age limit protects an entry at once. `go_cache_limit` does not: `approve` removes the Go build cache also when it is no longer larger than the limit.

| Field | Type | Meaning |
|---|---|---|
| `key` | string | `go_cache_limit`, `age_days.<name>`, or `build_output_age_days` for a field of a root. `harava config get` and `harava config set` use the key as it is. For a field of a root, they use `roots.<INDEX>.build_output_age_days`, where `<INDEX>` is the position of `root` in `roots` of the config, from 0. For a root, `config get` gives `null` when the root uses the default of its policy. |
| `root` | string or null | The `path` of the root as the config has it, also when the root is a symbolic link. `null` when the key is not a field of a root. |
| `kind` | string | `days` (an integer, 1 or more) or `size` (a text with `K`, `M`, `G` or `T`). A field of a root can also be `null`: the default of the policy of the root. `config get` gives `null` for it, and `config set` writes it with the value `null`. The window shows `null` as 0, and saves 0 as `null`. |
| `title` | string | The name in English, for example `Go build cache limit`. |

| Reason | Key |
|---|---|
| `temp_name` | `age_days.temporary` |
| `cachedir_tag`, `cargo_target`, `node_modules`, `python_venv`, `go_build_cache`, `zig_cache` below a root | `build_output_age_days` of the root |
| the same reasons in a volume | `age_days.volume` |
| `package_cache` | `age_days.package_cache` |
| `hugging_face_cache`, `hauler_store` | `age_days.model_cache` |
| `dangling_image` | `age_days.image` |
| `pullable_image` | `age_days.pullable_image` |
| `empty_anonymous_volume` | `age_days.empty_volume` |
| `go_cache_over_limit` | `go_cache_limit` |

<!-- example: pending -->
```json
{
  "version": 1,
  "plan_id": "8fd055ce95870d21",
  "created": "2026-11-26T11:42:00Z",
  "count": 2,
  "bytes": 18228445184,
  "entries": [
    {
      "id": "5b4a39281706f5e4",
      "name": "Go build cache",
      "path": "/home/user/.cache/go-build",
      "bytes": 17179869184,
      "newest_change": "2026-11-26T09:00:00Z",
      "action": {"type": "go_clean_cache"},
      "class": "go_cache",
      "reason": "go_cache_over_limit",
      "reason_text": "Go build cache is larger than its limit",
      "trigger": "auto",
      "evidence": "16G is more than the limit 15G",
      "setting": {"key": "go_cache_limit", "root": null, "kind": "size", "title": "Go build cache limit"}
    },
    {
      "id": "0d9c8b7a6f5e4d3c",
      "name": "tmpk2j4h1x9",
      "path": "/home/user/tmp/tmpk2j4h1x9",
      "bytes": 1048576000,
      "newest_change": "2026-11-24T08:00:00Z",
      "action": {"type": "remove_tree", "path": "/home/user/tmp/tmpk2j4h1x9", "root": "/home/user/tmp"},
      "class": "temporary",
      "reason": "temp_name",
      "reason_text": "name of a temporary-file program",
      "trigger": "auto",
      "evidence": "the name matches tmp followed by 8 characters",
      "setting": {"key": "age_days.temporary", "root": null, "kind": "days", "title": "Temporary file age limit"}
    }
  ]
}
```

## `harava rule list --json`

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version. |
| `rules` | list of standing rule | The standing rules from the config, the oldest first. |
| `keeps` | list of keep decision | The keep decisions (`harava keep`) that did not end, the oldest first. |

### Standing rule

The same object is in `standing_rules` in the config ([config.md](config.md)).

| Field | Type | Meaning |
|---|---|---|
| `id` | string | The ID of the group that the rule was made from. `harava rule cancel <ID>` cancels the rule. |
| `decision` | string | `remove` or `keep`. |
| `directory` | string | The parent directory of the group. |
| `class` | string | The class of the group. |
| `reason` | string | The reason code of the group. |
| `created` | time | The time when the person made the rule. |

### Keep decision

| Field | Type | Meaning |
|---|---|---|
| `id` | string | The ID of the kept item, or of the group decision. `harava unkeep <ID>` cancels the decision. |
| `name` | string | The name of the item at the time of the decision. For a group decision, the name that `harava keep --group <NAME>` got, for example `1567 items in ~/tmp`. |
| `path` | string or null | The path of the item, or `null` for an object with no path. For a group decision, the directory of the members when they are all in one directory, else `null`. |
| `until` | time or null | The end of the decision (`harava keep --days N`). `null`: the item is kept always. |
| `created` | time | The time of the decision. |
| `members` | list of string | Only in a group decision: the IDs of the kept entries, sorted. The ID of the decision is a hash of them. The field is not there for a decision on one item. |

<!-- example: rules -->
```json
{
  "version": 1,
  "rules": [
    {
      "id": "3240e10a2d591cd1",
      "decision": "keep",
      "directory": "/home/user/tmp",
      "class": "unknown",
      "reason": "large_unknown",
      "created": "2026-11-26T12:00:00Z"
    }
  ],
  "keeps": [
    {
      "id": "6f1c2a9e0b7d4e35",
      "name": "myapp-cache",
      "path": null,
      "until": null,
      "created": "2026-11-26T12:00:00Z"
    },
    {
      "id": "1a2b3c4d5e6f7081",
      "name": "myapp-data",
      "path": "/home/user/tmp/myapp-data",
      "until": "2026-12-03T12:00:00Z",
      "created": "2026-11-26T12:00:00Z"
    },
    {
      "id": "2ea8624bb49adc60",
      "name": "2 items in ~/tmp",
      "path": "/home/user/tmp",
      "until": null,
      "created": "2026-11-26T12:00:00Z",
      "members": ["7c1e5a3b9d2f4068", "8d2f6b4c0e3a5179"]
    }
  ]
}
```

## `harava approve --json` and `harava remove --json`

The result of the removal. The exit code is 0 also when harava skipped items, when a removal failed, or when `SIGTERM` or `SIGINT` stopped the removal cleanly (so the caller still receives the JSON report). Without `--json`, a stopped removal prints the summary and a `Stopped.` line with the remaining count, and exits with code 130 (`SIGINT`) or 143 (`SIGTERM`). When harava refuses the command, for example because of the plan ID or the run lock, it prints no JSON. Then the exit code is 1, and the reason is on standard error.

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version. |
| `dry_run` | boolean | `true`: the command had `--dry-run`, and removed nothing. |
| `stopped` | boolean | `true`: `SIGTERM` or `SIGINT` stopped the command before all selected items finished. |
| `remaining_count` | integer | Number of selected items that were not started because of stop. `0` on normal completion. |
| `removed_count` | integer | Number of items that were removed (in a dry run: would be removed). |
| `removed_bytes` | integer | Sum of their sizes. |
| `skipped` | list of item | The check right before the removal found a change. Nothing of the item was removed. |
| `failed` | list of item | The removal failed, or stopped while removing the item. |
| `notes` | list of string | More information in English, for example the new standing rule, the new mode, or a part of a removed item that stayed. A note about one item starts with its path or its name. |

An item that harava removed only in part counts as removed, and a note tells what stayed. An item interrupted by stop during its removal does not count as removed and appears in `failed` instead.

An item of `skipped` and `failed` has `id`, `name` and `path` as in a plan entry, and `why`, the reason in English.

<!-- example: removal -->
```json
{
  "version": 1,
  "dry_run": false,
  "stopped": false,
  "remaining_count": 0,
  "removed_count": 60,
  "removed_bytes": 101000000000,
  "skipped": [
    {
      "id": "0d9c8b7a6f5e4d3c",
      "name": "tmpk2j4h1x9",
      "path": "/home/user/tmp/tmpk2j4h1x9",
      "why": "it changed after the plan"
    }
  ],
  "failed": [
    {
      "id": "1b2c3d4e5f607182",
      "name": "localhost/example-image:latest",
      "path": null,
      "why": "podman: the image is in use"
    }
  ],
  "notes": []
}
```

### Live progress (`--progress`)

`harava approve` and `harava remove` accept `--progress`. When `--progress` is set, harava writes one JSON object per line (NDJSON) to standard error and flushes each line. Standard output keeps only the normal text or the single `RemovalReport` JSON object.

harava writes one event before it rechecks each item (with `current` set to the display name of the item) and one event after each item finishes (with `done` incremented and `current` set to `null`).

| Field | Type | Meaning |
|---|---|---|
| `version` | integer | The format version (`1`). |
| `event` | string | Always `"progress"`. |
| `done` | integer | Number of items completed so far (`0..=total`). |
| `total` | integer | Total number of items selected for this command. |
| `current` | string or null | Display name of the item being examined or removed now, or `null` after an item finishes. |
| `removed_count` | integer | Running count of removed items. |
| `removed_bytes` | integer | Running sum of freed bytes. |
| `skipped_count` | integer | Running count of skipped items. |
| `failed_count` | integer | Running count of failed items. |

<!-- example: progress -->
```json
{
  "version": 1,
  "event": "progress",
  "done": 0,
  "total": 1585,
  "current": "myapp-cache",
  "removed_count": 0,
  "removed_bytes": 0,
  "skipped_count": 0,
  "failed_count": 0
}
```

## Commands for decisions

The extension does not change files. It calls these commands with an asynchronous `Gio.Subprocess`:

| Menu choice | Command |
|---|---|
| Make the pending plan, and remove nothing | `harava clean --dry-run` |
| Remove one item | `harava remove <ID> --json --progress` |
| Remove the shown members of a group, one time | `harava remove <MEMBER_ID>... --json --progress` |
| Remove the shown members, and similar items in the future | `harava remove --standing <GROUP_ID> <MEMBER_ID>... --json --progress` |
| Keep one item or the shown members | `harava keep <ID>... [--days N]` |
| Keep the entries of a directory group of the removal list as one decision | `harava keep --group <NAME> <ID>...` |
| Keep similar items now and in the future | `harava keep --standing <GROUP_ID>` |
| Cancel a keep decision or a group decision | `harava unkeep <ID>` |
| Show or cancel the standing rules | `harava rule list --json`, `harava rule cancel <RULE_ID>` |
| Remove the items of the pending plan | `harava approve --plan <PLAN_ID> --json --progress` |
| Remove only some items of the pending plan | `harava approve --plan <PLAN_ID> --only <ID>... --json --progress` (`--only` before each ID) |
| Remove the items of the pending plan, and turn on the automatic removal | `harava approve --plan <PLAN_ID> --apply --json --progress` |
| Read or change a setting | `harava config get <KEY>`, `harava config set <KEY> <VALUE>` |
| Add a cleaning path | `harava root add --policy suggest-only -- <PATH>` |
| Remove a cleaning path | `harava root remove <PATH>`, with the path as `harava config get roots` shows it |

- `root add` also accepts the form `harava root add <PATH> --policy <POLICY>`. The extension gives the path after `--`, so that clap does not read a path that starts with `-` as an option. Such a path is not absolute, thus `root add` refuses it.
- `remove` refuses a group ID. The extension gives the member IDs that it showed, so that a new similar item is not removed before a person sees it.
- `remove` refuses an item with `action: null`, for example a kind cluster or a worktree with changes that are not committed, and shows its `hint`. `remove --standing` also refuses a group when one of its members has no action. `keep` and `keep --standing` accept these items.
- `keep <ID>` accepts the ID of an item suggestion of the last scan and the ID of an entry of the pending plan. It works also with a pending plan and no last scan. It finds all IDs before it writes a file: when one ID is in none of the two lists, or is the ID of a group of suggestions, it gives an error and changes no file. An ID that is in the two lists gets one decision. A kept entry leaves the pending plan, which then has a new `plan_id` and the same `created`. An entry that holds a kept item, for example the worktree of a kept `target`, also leaves the pending plan, because its removal would remove the kept item. When no entry stays, there is no pending plan.
- `keep --group <NAME> <ID>...` accepts only IDs of entries of the pending plan. It writes one keep decision with the IDs in `members`, and the entries leave the pending plan. The engine keeps each member, thus a later scan does not list it. `harava unkeep` of the ID of the decision cancels it for all members, and the next scan lists them again. A new item in the same directory is not kept. With an ID that is not an entry of the pending plan, or with no pending plan, it gives an error and changes no file. `--group` and `--standing` do not go together.
- `remove --standing` and `keep --standing` refuse a suggestion of the class `git_repository` or `worktree`, because a person decides about each git repository and each worktree (ADR 0002). Such a suggestion has `group_decision: false`. `keep <ID>` accepts it.
- `approve` needs the `plan_id` of the list that the person saw. When the pending plan changed after that, because of a later dry run or an earlier approval, `approve` refuses and removes nothing. The entries that it removed leave the plan, which then has a new ID. The entries that it skipped or could not remove stay in the plan. When no entry stays, there is no pending plan. With `--apply`, it changes the mode to `apply`, also when entries stay, except when a stop signal ended the run early. With `--only`, it removes only these entries, and the other entries stay in the plan. An ID that is not in the plan is an error, and then harava removes nothing. `--only` and `--apply` do not go together.
- `remove` and `approve` remove in all modes, because a person selected the items. `--dry-run` does all checks and removes nothing. Right before each removal, harava examines the item again with the current config, keep rules, processes and container mounts. It skips an item that is no longer a suggestion (or no longer removed by the same rule for `approve`), that has a different ID or a different removal (for example a new head commit of a worktree), that is newer than shown, or whose root is no longer in the config or is refused now. `remove` also skips a tree or a worktree when podman is installed but fails, because a running container can mount it (reason `containers_unknown`). The Go build cache must only be the same directory and have no keep decision. `approve` removes it also when it is no longer larger than its limit. The output tells why an item was skipped.
- `remove` of a worktree suggestion removes the worktree directory but keeps the branch, because its commits can exist nowhere else. Only the automatic removal of a worktree with a merged pull request deletes the branch.
- A command that writes the config (`config set`, `root add`, `root remove`, a standing rule, `approve --apply`) holds the run lock. During a long `clean`, such a command fails with "another harava run is active". Try again later.
- `remove --standing` and `keep --standing` also accept the ID of a single item with `group_decision: true`. A single similar item has no group row, thus the output has no group ID for it. The rule then uses the parent directory, the class and the reason of the item, and its ID is the group ID that a group of such items would have.
- A standing rule is in the config. Its ID is the ID of the group that it was made from. A standing "remove" rule uses the age limit of the class. The next `clean` applies it.

## Values

`class`: `temporary`, `build_output`, `model_cache`, `model_files`, `worktree`, `git_repository`, `work_files`, `unknown`, `container_image`, `container`, `volume`, `go_cache`.

`reason` of a keep rule. These are not in the output, because a kept item is not listed: `keep_file`, `keep_until`, `exception`, `standing_keep`, `keep_decision`, `live_process`, `container_mount`, `protected_name`.

`reason` of a proof (automatic removal): `temp_name`, `cachedir_tag`, `cargo_target`, `node_modules`, `python_venv`, `go_build_cache`, `zig_cache`, `package_cache`, `hugging_face_cache`, `hauler_store`, `merged_pull_request`, `dangling_image`, `pullable_image`, `empty_anonymous_volume`, `go_cache_over_limit`, `standing_remove`.

`reason` of a suggestion: `no_remote`, `local_remote`, `work_files`, `model_files_outside_cache`, `large_unknown`, `small_unknown`, `old`, `closed_pull_request`, `no_pull_request`, `uncommitted_changes`, `unpushed_commits`, `git_refused`, `pull_request_unknown`, `merged_other_head`, `main_repository`, `linked_worktree`, `processes_unknown`, `containers_unknown`, `go_cache_unknown`, `ignored_repository`, `hidden_change`, `git_repository`, `age_unknown`, `no_signature`, `in_place_venv`, `local_only_image`, `stopped_container`, `volume_suggest`, `orphan_volume`, `kind_node`.

The extension shows `reason_text`. It uses `reason` only to compare two values. A new reason code does not change the format version.
