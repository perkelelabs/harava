# Building

## Requirements

- Rust 1.89 or later, with `rustfmt` and `clippy`.
- [just](https://github.com/casey/just).
- Linux 4.11 or later (the remover uses `statx`).

## Recipes

Run `just` to list the recipes.

| Recipe | Function |
|---|---|
| `just build` | Build the release binary `target/release/harava`. |
| `just test` | Run all tests. |
| `just fmt` | Format the code. Do this before each commit. |
| `just fmt-check` | List the files that are not formatted. |
| `just lint` | Run clippy. A warning is an error. |
| `just check` | Do the same checks as the CI: `fmt-check`, `lint` and `test`. |
| `just run <args>` | Run harava, for example `just run config get mode`. |
| `just release <version> [--dry-run]` | Make a draft GitHub release. See "Publish a release". |
| `just install` | Build the release binary, copy it from the cargo target directory (`$CARGO_TARGET_DIR` or `target/`) to `~/.local/bin/harava`, copy the systemd user units of `systemd/` to `~/.config/systemd/user/`, and run `systemctl --user daemon-reload`. It does not enable the timer. |
| `just install-replace` | Do `install` and `ext-install`, and replace the running GNOME Shell extension with no logout. See [extension.md](extension.md), "Update with no logout". |
| `just enable-timer` | Enable and start the daily timer: `systemctl --user enable --now harava.timer`. |
| `just uninstall` | Stop and disable the timer, and remove the units and the binary. The config and the state files stay. |
| `just ext-unit` | Run the unit tests of the extension helpers. Needs `gjs`, not GNOME Shell. |
| `just ext-pack` | Make the extension package `target/harava@repo.pet.zip`, with no test files. |
| `just ext-test` | Run the extension tests in an isolated headless GNOME Shell. |
| `just ext-install [dir]` | Install the GNOME Shell extension to `$XDG_DATA_HOME/gnome-shell/extensions`, or to `~/.local/share/gnome-shell/extensions` when `XDG_DATA_HOME` is not set. GNOME Shell looks for the extensions of the user there. For development, give a different directory as the argument. It does not enable the extension. |

The CI workflow `.github/workflows/ci.yml` runs `just fmt-check`, `just lint` and `just test`. The GNOME Shell extension and its tests are in [extension.md](extension.md).

## Version

The build script `build.rs` sets the version that `harava --version`, `harava status` (`harava_version`) and the About menu show:

- The release tag, for example `v1.2.3`, when the commit has a tag that starts with `v` and a digit.
- Else `git-<commit>`, with the short hash of the commit, for example `git-209964f`.
- Else `dev`, for example when the source has no git repository.

A build with `HARAVA_VERSION` in the environment uses that value, for example `HARAVA_VERSION=v1.2.3 just build` for a source archive. Cargo runs the build script again after a commit, a checkout or a new tag. The version in `Cargo.toml` is not used.

## Publish a release

```sh
just release v1.2.3    # or major, minor or patch
just release patch --dry-run    # show the notes, change nothing
```

`bin/release-github` makes a draft GitHub release at HEAD, with notes from the conventional commits since the previous `v*` tag. HEAD must be on `origin/main`. Then it starts `.github/workflows/release.yml`. The workflow runs `just check` and `just ext-unit`, builds the binary with the release version in `HARAVA_VERSION`, writes the version to `version-name` in `metadata.json`, and packs the extension. It attaches `harava-x86_64-linux` and `harava@repo.pet.zip` to the draft with the `GITHUB_TOKEN` of the workflow. When the build is done, the script opens the draft. Examine the draft and press **Publish release**. Publishing creates the git tag.

## Installation

1. `just install`. The binary goes to `~/.local/bin/harava`, and the units `harava.service` and `harava.timer` go to `~/.config/systemd/user/`. The service runs `harava clean` with a low CPU and IO priority. It sets `PATH` to `~/.local/bin`, `~/go/bin`, `~/.linuxbrew/bin`, `/home/linuxbrew/.linuxbrew/bin`, `/usr/local/go/bin`, `/usr/local/bin`, `/usr/bin` and `/bin`, because the systemd user manager gives a short `PATH`. The two Homebrew directories are before the system directories, as `brew shellenv` puts them in a shell. `/home/linuxbrew/.linuxbrew` is the default prefix of Homebrew on Linux, and `~/.linuxbrew` is a custom prefix in the home directory. When `gh`, `go` or `podman` is in another directory, add the directory to the `Environment=PATH=` line of the unit. Each run writes a note for a tool that it does not find: without `gh` no worktree is removed automatically, without `go` the Go build cache is not cleaned, and without `podman` no container item is examined.
2. Optional: add your cleaning paths. The default root is `~/tmp`. For example `harava root add ~/src/worktrees --policy worktrees`. See [config.md](config.md).
3. `just enable-timer`. The timer runs `harava clean` one time each day. When the computer was off at that time, the timer runs it at the next start (`Persistent=true`).
4. The default mode is `dry-run`. Thus the first `clean` removes nothing: it writes the list of what it would remove to the pending plan. Run `harava clean --dry-run` to make the list at once.
5. `harava pending` shows the list, with the class and the reason of each item, and the plan ID.
6. `harava approve --plan <PLAN_ID>` removes the items of the list. harava examines each item again before the removal, and skips an item that changed. The items that harava skipped or could not remove stay in the list. When the list changed after you read it, because of a later dry run or an earlier approval, harava refuses the approval: run `harava pending` again. The plan ID is different then.
7. `harava approve --plan <PLAN_ID> --apply` also changes the mode to `apply`. Then the timer removes the proven items with no question. `harava config set mode dry-run` turns the automatic removal off again.
8. Install the GNOME Shell extension for the top bar menu: see [extension.md](extension.md).

`harava pause 1h`, `harava pause until-tomorrow` and `harava pause forever` stop the automatic removal for a time. During a pause, the timer does not change the list, but `harava clean --dry-run` makes a new one, and `harava approve` removes. `harava resume` ends the pause.

## Tests

- A test makes its files in a `tempfile::TempDir`. No test reads or changes the real home directory, real worktrees or real container volumes.
- A test does not run the real `gh`, `podman` or `go`. It writes a fake command with `testutil::write_script` into a directory from `testutil::exec_tempdir`, and gives that directory to `run::Runner::with_path`.
- The end-to-end tests in `src/engine/tests.rs` run the commands with a temporary home, a real git repository with a bare origin, a fake `/proc` and fake `gh`, `podman` and `go`. The time of their context is 40 days later, because a test cannot make a file old (ADR 0005).
- `tests/closed_output.rs` runs the binary with a temporary `HOME`, no other environment variables, and a `PATH` with only a fake `go`.
- `tests/unshare_remove.rs` runs a removal through `podman unshare` from the engine to `harava internal-remove`. Its fake `podman` runs the real binary with the arguments that it gets, with no user namespace.
- `testutil::exec_tempdir` makes the directory below `target/test-tmp/`, because `/tmp` can be mounted `noexec`.
- A test that runs the real git for its setup uses `testutil::git`. It removes the git variables that select a repository, because a test can run in `git rebase --exec`, which sets `GIT_DIR`. Without this, `git -C <dir> init` changes the repository of harava. A test that does not run a program can use `TempDir::new()`.
- A mount point test uses an injected `fsops::MountTable`, because a test cannot make a mount without root.

## Manual runs

Do not run `harava` on your real home directory during development. Give it a temporary home, and a `PATH` with no real `podman`, `go` or `gh`:

```sh
just build
try=$(mktemp -d)
mkdir "$try/home" "$try/bin"
env -i HOME="$try/home" PATH="$try/bin" target/release/harava scan
```
