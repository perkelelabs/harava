//! harava: a disk cleaner for developer machines. See docs/architecture.md
//! for the module map and the owner area of each module.

pub mod classify;
pub mod cli;
pub mod commands;
pub mod config;
pub mod engine;
pub mod fsops;
pub mod gocache;
pub mod model;
pub mod paths;
pub mod podman;
pub mod report;
pub mod run;
pub mod state;
pub mod stop;
pub mod usage;
pub mod worktree;

#[cfg(test)]
pub(crate) mod testutil;
