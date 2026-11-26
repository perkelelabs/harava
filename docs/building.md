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

The CI workflow `.github/workflows/ci.yml` runs `just fmt-check`, `just lint` and `just test`.

## Tests

- A test makes its files in a `tempfile::TempDir`. No test reads or changes the real home directory, real worktrees or real container volumes.
- A test does not run the real `gh`, `podman` or `go`. It writes a fake command with `testutil::write_script` into a directory from `testutil::exec_tempdir`, and gives that directory to `run::Runner::with_path`.
- `testutil::exec_tempdir` makes the directory below `target/test-tmp/`, because `/tmp` can be mounted `noexec`. A test that does not run a program can use `TempDir::new()`.
- A mount point test uses an injected `fsops::MountTable`, because a test cannot make a mount without root.

## Manual runs

Do not run `harava` on your real home directory during development. Give it a temporary home:

```sh
HOME=$(mktemp -d) XDG_CONFIG_HOME= XDG_STATE_HOME= just run config get
```
