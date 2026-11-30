# harava

- Disk cleaner for developer machines: removes build output, temporary directories, old model downloads, container images and merged git worktrees. A GNOME top bar menu shows free space, history and suggested removals
- Detail lives in `docs/`: architecture, classification rules, config, building. Design decisions live in `docs/adr/` (see below)
- Two parts: the `harava` Rust binary holds all logic; the GNOME Shell extension in `extension/` stays thin. It only shows `harava status` and calls `harava` commands. It never removes files itself. The lists and the decisions are in a GTK window, `extension/window/`, which the menu starts as its own process (ADR 0006)
- `harava status` JSON is the backend <-> extension contract; change it deliberately, update both sides
- Several agents share one working tree: it must compile at every save. Land changes across modules in one compiling step (add new API first, switch callers, then remove old)
- Never block the GNOME Shell main loop: call the backend with async `Gio.Subprocess`, never synchronous spawn or file reads of unknown size
- Safety before features. Remove files only below a configured root (the only exception: the caches outside the roots, the Go build cache and the Podman storage, which harava removes only through their own tool), never follow symbolic links, never cross to another file system. When the classifier is not sure, the item is a suggestion, not an automatic removal. Every rule that removes something has a test
- The default mode is `dry-run`: an automatic run lists what it would remove and removes nothing. Dry run covers every remover, also `podman` and the Go cache. The user examines the list (the window, or `harava pending`) and can approve all or a part of it (`harava approve --plan <PLAN_ID> [--only <ID>]...`), which removes only the listed items. The items that it skipped or could not remove stay in the list. A button of the menu or the window never runs `harava clean` without `--dry-run` (ADR 0007). Automatic removal starts only when the user changes the mode to `apply`
- Tests build their directory trees in a `tempfile::TempDir`. No test touches the real home directory, real worktrees or real container volumes
- Config is one JSON file, `~/.config/harava/config.json`, read at each start; no secrets in config
- No AI features
- The only network access is `gh` to read pull request state. Never send the user's identity, paths or file names to other services
- Public repository: no host names, internal paths, internal project names or ticket numbers in code, tests, docs or commits. Defaults are generic (`~/tmp`); the paths of one machine go only to the user's config
- Extension test runs happen in an isolated headless GNOME Shell (`gnome-shell --headless` under `dbus-run-session`, with all XDG directories, `XDG_RUNTIME_DIR` and a keyfile GSettings backend in a temporary directory), because a nested shell opens a window in the user's session. Never install, enable or reload the extension in the user's own session without the user's OK
- Keep `docs/` accurate when behaviour or commands change
- Run tasks with `just` recipes (`just` lists them), not with the commands behind them. If a task you do more than once has no recipe, add one to the `justfile`
- All Rust code is formatted with `cargo fmt` and passes `cargo clippy -- -D warnings`. Run `just fmt` before each commit: the lint workflow fails on unformatted files, and `just fmt-check` lists them
- Use conventional commits, because the release changelog is generated from them. Types: `feat`, `fix`, `docs`, `chore`. After the type, start with a capitalized verb in present tense (`feat: Remove X from Y`, `fix: Prevent X from doing Y`). Title at most 72 characters, body lines at most 80. A commit that changes only tests is `chore`. For a breaking change, use `feat!` or `fix!` and start the body with `BREAKING CHANGE: <what breaks and why>`

## Architecture decision records

`docs/adr/` records the decisions that later agents must know, with the reason for each. Read the ADRs before you change the architecture or a classification rule.

Write an ADR only when the decision has all three properties:

1. It is hard to reverse.
2. A reader of the code finds it surprising without the context.
3. It is the result of a real trade-off between alternatives.

A decision that a later change can easily reverse does not get an ADR.

### Format

File name: `docs/adr/NNNN-slug.md`. `NNNN` is the highest number in `docs/adr/` plus one.

```md
# Short title of the decision

Status: accepted.

One to three sentences: the context, the decision and the reason.
```

Add these sections only when they give the reader information that the code does not give:

- `## Decision`: a list, when the decision has several parts.
- `## Considered Options`: the rejected alternatives and the reason for each rejection.
- `## Consequences`: effects of the decision that are not obvious.

### Change a decision

Write a new ADR. Do not change the decision text of the old ADR. Write the relation in the `Status` line of the two ADRs:

- New ADR: `Status: accepted. Supersedes ADR-0003 for volume removal.` Use `Extends` or `Changes` when the old decision stays partly true.
- Old ADR: `Status: superseded by ADR-0007 for volume removal.` Or, when the old decision stays true: `Status: accepted. ADR 0008 moves the age limits to the config.`

When a README or code comment depends on a decision, refer to it as `ADR NNNN`.
