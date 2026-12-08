# Containers and the Go build cache

harava removes Podman images, containers and volumes, and the Go build cache, only through their own tools: `podman` and `go`. These caches are outside the roots. harava never removes their files itself (ADR 0002). The code is in `src/podman.rs`, `src/podman/` and `src/gocache.rs`.

## General rules

- harava reads the Podman objects with `podman info`, `podman volume ls`, `podman image ls`, `podman ps --all` and `podman container inspect`, all with JSON output. For the usage it runs `podman system df`, and for the Go build cache `go env`. A scan and a dry run run these commands, which only read.
- When `podman` is not installed or a command fails, harava makes no Podman plan entries and no Podman suggestions. It shows the error as a note. Without the full list of containers, harava cannot tell which images and volumes are in use.
- harava uses only the local Podman service. It removes `CONTAINER_HOST` and `CONTAINER_CONNECTION` from the environment of each `podman` command, because they make podman use a remote service: that is network access, and the objects of another machine. The config of Podman can also select a remote service. Thus, when `podman info` shows `host.serviceIsRemote: true`, harava makes no Podman plan entries, no Podman suggestions and no Podman usage rows, and it refuses each Podman removal.
- harava never touches a running container. A container state that harava does not know counts as running.
- harava keeps an image or a volume that a container uses. A stopped container also counts as a use.
- Each removal is one `podman` command without `--force`. Podman refuses to remove a running container, and a volume that a container uses. For an image with more than one name, Podman can remove names before it refuses (see "Images").
- Before each removal, harava examines the object again with commands that only read: `podman info`, `podman image ls`, `podman volume inspect`, `go env GOCACHE`. A dry run does the same checks, and runs no command that removes. The dry run of a tree with files that a subuid owns runs `podman unshare <harava> internal-remove --dry-run` (see "Files that a subuid owns"). Like each `podman` command, `podman unshare` can start the user namespace of rootless Podman.
- The bind mount sources of the running containers go to the keep rules. harava keeps an item in a root when a running container mounts it.
- When a root holds the podman storage (`graphRoot` of `podman info`, and the volume directory) or the real Go build cache or module cache, harava does not remove or suggest it there, and also not an item that contains it.
- Images, containers and volumes have no path in the output. Thus a person cannot make a group decision for them.
- After a removal, the history shows the size of the plan entry, because Podman does not tell how much space a removal freed.

## Images

| Image | Result |
|---|---|
| A container uses it. | Kept. |
| A value of `keep_images` in the config matches it (see "Kept images"). | Kept. |
| Dangling: Podman marks it as dangling. It has no name, and no image is made from it. An image with no name that has child images is not dangling. | Removed automatically when it is older than `age_days.image` (7 days). |
| No container uses it, and it has a registry digest. | Removed automatically when it is older than `age_days.pullable_image` (14 days). Podman can pull it again. |
| It has only local digests (`localhost/...`). | A suggestion when it is older than `age_days.suggestion` (7 days). |
| Its age is unknown. | A suggestion. |

- Age: Podman does not record when it pulled an image, or when a container used it last. The age of an image is the ctime of its directory in the image storage, for example `~/.local/share/containers/storage/overlay-images/<id>`. This is the time of the pull or the build. The `Created` field of an image is the upstream build time, thus harava does not use it.
- A registry digest is a `RepoDigests` value that does not start with `localhost/`. Podman also shows such a digest for an image that was built on this machine and has a registry name. harava cannot tell this image from a pulled image. Thus the age limit of an image with a registry digest is longer than the age limit of a dangling image.
- Podman makes the `RepoDigests` from the names of the image, for each name that does not start with `localhost/`. Thus an image from `podman commit`, `podman load` or `podman import` with such a name also has a registry digest, and the 14-day rule removes it when no container uses it, also when no registry has it. This is an accepted trade-off. An image with only `localhost/` names has no registry digest, thus it is only a suggestion.
- The plan entry has the names and the repository digests of the image. Before the removal, harava reads the image again with `podman image ls`. It does not remove the image when its names or its digests are different, or when a container uses it. A `podman tag` does not change the ID or the age of an image, thus without this check, harava could remove an image that a person named after the plan. A dry run does the same checks.
- The removal is `podman image rm -- <id>`. Podman refuses to remove an image with more than one name by its ID without `--force`. For such an image, harava gives all its names to `podman image rm`: each name removes one name, and the last name removes the image.
- Podman refuses to remove an image that a container uses. But for an image with more than one name, Podman removes each name before it checks for containers. harava reads the containers of the image with `podman image ls` just before the removal. When a container starts between this check and the removal, Podman keeps the image, but only with its last name: the other names are gone. The image and the container stay.
- The size is the size that Podman shows. It includes the layers that other images share, thus a removal can free less.

### Kept images

`keep_images` in the config is a list of image names and image IDs. harava does not remove or suggest an image that a value matches, also when no container uses it. Use it for an image that you want to keep, for example `fedora:44`. An image has no path, thus `exceptions` and standing rules cannot keep it.

A value matches when one of these conditions is true:

- The value is equal to a name of the image in `podman image ls`, for example `registry.fedoraproject.org/fedora:44`.
- The value has no registry part, and it is equal to a name without its registry. Thus `fedora:44` matches `registry.fedoraproject.org/fedora:44` and `docker.io/library/fedora:44`. For `docker.io`, `library/` can also be left out: `fedora:44`, `library/fedora:44` and `docker.io/fedora:44` match `docker.io/library/fedora:44`.
- The value has no tag, and it is equal to the repository of a name. Thus `fedora` matches all tags of `fedora`.
- The value is `sha256:<hex>` or `<hex>`, with 12 or more hex characters, and the image ID starts with the hex characters. Upper case and lower case letters are the same. This is how you keep a dangling image, which has no name.

A value has a registry part when it has a `/`, and the part before the first `/` has a `.` or a `:`, or is `localhost`. This is the rule of Podman. A value is not a glob: `*` matches only `*`.

- A name rule follows the name, not the image. When a new pull moves `fedora:44` to a new image, harava keeps the new image. When the old image has no other name, it is dangling now: harava does not keep it, and the dangling rule applies to it. To keep an image after a new pull, keep its ID.
- `harava config set` takes the images that `keep_images` keeps now out of the pending plan, so that the removal list does not show them. It changes the plan ID. When no entry stays, it removes the plan.
- `approve` and `remove` examine the config again. Before the removal of an image, and in its dry run, harava reads the image again with `podman image ls`. It does not remove the image when a value of `keep_images` now matches its names or its ID.

## Containers

- A stopped container is a suggestion when it is older than `age_days.container` (7 days). The states `created`, `configured`, `exited` and `stopped` are stopped states. The age is the newest of the times when Podman made, started or stopped the container. The size is the writable layer.
- The removal is `podman container rm -- <id>`. The volumes of the container stay, and the volume rules apply to them.
- The infra container of a pod is not a suggestion. It goes away with its pod.

### kind nodes

A kind node is a container with the label `io.x-k8s.kind.cluster`. The value of the label is the name of the cluster. harava never removes a kind node, its image or its volumes, because this makes the kind state wrong.

- When no node of a cluster runs, the cluster is one suggestion with the reason `kind_node`. The suggestion has no action. Its hint is the command that a person runs: `kind delete cluster --name <cluster>`.
- The size is the sum of the volumes of the nodes. The age is the newest change in these volumes or of the nodes. The suggestion needs an age of `age_days.suggestion` (7 days).
- A cluster with a running node is not a suggestion.

## Volumes

harava keeps a volume that a container uses, also when the container is stopped. harava examines only volumes of the `local` driver with no mount options. It keeps all other volumes.

For each other volume, harava walks the content directory (`.../volumes/<name>/_data`). The walk does not follow symbolic links, and it does not go into mount points. It gives the size, the age and the content signature. The age is the newest mtime or ctime of all files (ADR 0005).

### Volume classes

`volume_classes` in the config has one value for each class: `suggest` or `auto`. All classes start at `suggest`.

| Class | Proof | Age limit for `auto` |
|---|---|---|
| `build_output` | `CACHEDIR.TAG`, Cargo build output, `node_modules` or a Python venv | `age_days.volume` (7 days) |
| `go_cache` | Go build cache | `age_days.volume` |
| `zig_cache` | Zig cache | `age_days.volume` |
| `package_cache` | Package download cache | `age_days.package_cache` (14 days) |
| `empty_anonymous` | Anonymous volume with zero regular files | `age_days.empty_volume` (1 day) |

- The content signatures are the same as for the directories in a root.
- The signature must be at the top of the volume. A signature deeper in the volume does not count, because harava removes a volume only as a whole.
- An anonymous volume has a name of 64 hex characters, and Podman marks it as anonymous.

### Rules

1. A container uses the volume: kept.
2. The volume has a proof, its class is `auto`, its age is known and it is older than the age limit of the class: removed automatically with `podman volume rm -- <name>`.
3. The volume has a proof and its class is `auto`, but it is newer than the age limit: kept. harava removes it when it is old enough.
4. All other volumes: a suggestion when they are older than `age_days.suggestion` (7 days).

The plan entry of a volume has its creation time. Before the removal, harava reads the volume again with `podman volume inspect`. It does not remove the volume when the creation time is different: that is a new volume with the same name. A dry run does the same check.

The reason of a volume suggestion:

| Reason | Condition |
|---|---|
| `age_unknown` | harava cannot read a part of the volume, or a mount point is in the volume. For example, a subuid owns some files. |
| `orphan_volume` | The orphan rule applies (see below). |
| `volume_suggest` | The volume has a proof, and its class is `suggest`. |
| `old` | The volume has no proof. |

An unknown age always gives a suggestion, never an automatic removal. But when a part that harava can read changed less than `age_days.suggestion` days ago, the volume is not old, and it is not a suggestion.

### Orphan rule

The name of a volume often ends with the name of a branch or a worktree, for example `myapp-target-feature-x`. A volume is an orphan when these two conditions are true:

- The name of a different volume, followed by `-`, is the start of its name. For example, `myapp-target` is the start of `myapp-target-feature-x`.
- No known worktree or branch name is at the end of its name. A branch name also matches with `/` changed to `-`, and by its last part after `/`.

The known names are the names of the worktrees and the local branches that exist. A branch whose pull request is merged is not a known name. When harava has no known names, the orphan rule is off.

The orphan rule only changes the reason of a suggestion. It never gives an automatic removal, and it never skips the age limit.

## Files that a subuid owns

Rootless Podman maps the users in a container to subuids. A temporary item such as `container_images_storage*` or `buildah-cache-*` can contain files that a subuid owns. harava cannot remove these files itself, because only the user namespace of Podman maps the subuids. Thus it runs its own tree remover in that namespace: `podman unshare <harava> internal-remove --root <root> --path <path>`. `internal-remove` is a hidden command of harava. It writes the result as JSON. harava also uses this command for the rest of an item in a root when its own remover gets a permission error (`EACCES` or `EPERM`) for a part of the item.

Before the command, harava examines the path. It refuses the removal when one of these conditions is true:

- The path is not absolute, or it has a `..` component.
- The path is not below its root, or it is the root.
- The root or the path resolves to another place than in the plan, because a symbolic link changed.
- The path is a symbolic link.
- The path is on a different file system than the root.
- The path is a mount point, or it is below a mount point.
- A mount point is below the path.

In the namespace, the remover does all the checks of the remover of harava again (see [architecture.md](architecture.md)): it opens each directory relative to its parent with `O_NOFOLLOW` and checks the inode, it does not cross to another device, it asks the kernel (`statx`) whether a directory is a mount root, and it reads the mount table of the namespace. The namespace of Podman can have mounts that the mount table of harava does not show, for example the storage of a build that runs. When a part stays, the removal is a failure that names the first part.

A dry run runs the same command with `--dry-run`: the checks run in the namespace too, and nothing is removed. When podman is not installed or `podman unshare` fails, the dry run reports the item as a failure, and the item is not in the pending plan: `approve` could remove it only in part.

This replaces `podman unshare rm -rf --one-file-system`. That command uses the mount table of harava, which is not the mount table of the namespace, and `--one-file-system` compares only device numbers, thus `rm` can go into a bind mount that has the device number of its source.

## Go build cache

- `go env GOCACHE` gives the path. When the value is `off` or is not an absolute path, or the directory does not exist, harava does nothing.
- The directory must have the `README` that `go` writes. Its text starts with "This directory holds cached build artifacts from the Go build". When the directory has no such `README`, harava does not clean it and shows a note.
- harava measures the directory. When it is larger than `go_cache_limit` (default `15G`), the plan has the entry `go_clean_cache`. The size is the proof (ADR 0002).
- The removal is `go clean -cache`. harava never removes the files of the cache itself.
- The plan entry has the path of the cache. When `go env GOCACHE` gives a different directory now, harava skips the entry. `approve` does not compare the size with the limit again: a person approved the removal, and the limit is only the proof of the automatic removal. `harava clean` in mode `apply` skips the entry when the cache is no longer larger than its limit. Before the removal, harava examines the directory again: it must be a directory, not a symbolic link, and have the `README` of `go`. Then `go` gets the path in `GOCACHE`, with `GOENV=off` and an empty `GOFLAGS`, so that the go env file and the flags of the user cannot select another directory. `go env GOCACHE` with these values must give the path back. A dry run does the same checks and does not clean.
- harava runs `go` in `/` with `GOTOOLCHAIN=local`. Thus a `go.mod` cannot make `go` download a toolchain.

## Usage

"Where is the rest?" shows the total size of all Podman images and of all volumes. harava gets these sizes from `podman system df`.
