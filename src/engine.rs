//! Plan then execute: one path for all removals, also the external commands.
//!
//! Owner: the engine area. `clean` classifies the roots and the caches,
//! makes a `model::Plan`, and executes it unless the run is a dry run (mode
//! `dry-run` or `--dry-run`); in a dry run the plan goes to `pending.json`.
//! `approve` and `remove` execute entries that a person selected, in all
//! modes, after the item is checked again (still the same ID, not newer than
//! shown, same class). Each `model::Action` maps to one remover:
//! `RemoveTree` to `fsops::remove_tree`, `RemoveWorktree` to `worktree`,
//! the Podman actions to `podman`, `GoCleanCache` to `gocache`. Each
//! executed entry adds one `model::HistoryEntry`.
