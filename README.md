# harava

harava is a disk cleaner for Linux developer machines. In the cleaning paths that you configure, by default only `~/tmp`, it removes:

- old build output such as Cargo `target/`, `node_modules` and Python virtual environments
- old temporary directories of Python `tempfile`, pytest, Podman and Buildah
- old Hugging Face caches and hauler stores
- git worktrees that have a merged pull request and no uncommitted or unpushed work, together with the local branch

It also removes old Podman images that no container uses, and runs `go clean -cache` when the Go build cache is larger than 15 GiB.

By default, harava removes an item automatically only when a rule proves that the item is temporary, that you can build or download it again, or that the pull request of the worktree is merged. harava lists other old items as suggestions, and you decide about them. A GNOME top bar menu shows the free space, and opens a window with the suggestions, the removal list and the removal history.

The default mode is `dry-run`. In this mode, the daily run makes a list of what it would remove, and removes nothing. You examine the list and remove all or a part of it. harava then removes only the items that you saw (ADR 0007).

## Requirements

- Linux with systemd
- Rust 1.89 or later, and [just](https://github.com/casey/just)
- Optional: GNOME Shell 46, `zip` and `unzip` for the top bar menu
- Optional: `git` and `gh` for the worktrees. Log in with `gh auth login`. Without `gh`, harava removes no worktree automatically.
- Optional: `podman`. Without it, harava examines no images, containers or volumes.
- Optional: `go`. Without it, harava does not clean the Go build cache.

## Installation

1. Install the binary and the systemd user units:

   ```sh
   git clone https://github.com/pre/harava.git
   cd harava
   just install
   ```

   The binary goes to `~/.local/bin/harava`. Make sure that `~/.local/bin` is in your `PATH`.

2. Install the GNOME Shell extension for the top bar menu. Without GNOME Shell, skip this step and the steps after it.

   ```sh
   just ext-install
   ```

3. Log out and log in. GNOME Shell finds a new extension only at the start of a session.

4. Enable the extension:

   ```sh
   gnome-extensions enable harava@repo.pet
   ```

## Usage

1. Optional: add a cleaning path. The directory must exist. This example adds a directory of git worktrees.

   ```sh
   harava root add ~/src/worktrees --policy worktrees
   ```

2. Make the list of what harava would remove, and read it. This removes nothing. In the top bar menu, the button is "Scan".

   ```sh
   harava clean --dry-run
   harava pending
   ```

3. Optional: remove the items of the list. `harava pending` shows the plan ID. In the top bar menu, the card "Removal list" opens a window that shows the items in groups. Each group has a check box, and the button "Remove selected…" asks before the removal of the selected groups.

   ```sh
   harava approve --plan <PLAN_ID>
   ```

4. Start the timer that runs `harava clean` one time each day. The installation does not start it. In `dry-run` mode, the timer makes a new list and removes nothing.

   ```sh
   just enable-timer
   ```

5. Optional: when the list has only items that you want to remove, turn on the automatic removal. Then the timer makes its own list and removes it with no question:

   ```sh
   harava config set mode apply
   ```

   `harava config set mode dry-run` turns it off again.

## Update

```sh
git pull
just install-replace
```

This replaces the binary and the running top bar menu with no logout. A window of harava that is open runs the old version until you close it. When a new login is necessary, the command tells you. Without GNOME Shell, use `just install`.

## Uninstall

```sh
gnome-extensions uninstall harava@repo.pet
just uninstall
```

The config in `~/.config/harava/` and the state files in `~/.local/state/harava/` stay.

## Documentation

- [Classification rules](docs/rules.md)
- [Config](docs/config.md)
- [Worktrees](docs/worktrees.md) and [containers](docs/containers.md)
- [GNOME extension](docs/extension.md)
- [Building and tests](docs/building.md)
- [Architecture](docs/architecture.md) and [decision records](docs/adr/)

## License

[MIT](LICENSE)
