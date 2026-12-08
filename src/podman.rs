//! Podman images, containers and volumes: list them, classify them and
//! remove them through `podman` only (ADR 0002). See docs/containers.md.
//!
//! The engine uses this module in four steps:
//!
//! 1. [`Inventory::load`] reads the images, containers and volumes from the
//!    podman CLI. When podman is not installed or fails, it returns an error:
//!    the caller shows it as a note and makes no podman entries.
//! 2. [`Inventory::running_bind_sources`] gives the bind mount sources of the
//!    running containers to the keep check of the classifier.
//! 3. [`classify`] makes the automatic plan entries and the suggestions.
//! 4. [`execute`] runs the podman action of one plan entry. A dry run does
//!    the same checks and removes nothing.
//!
//! [`usage`] gives the sizes for "Where is the rest?".
//!
//! All commands go through `run::Runner`; tests use a fake `podman` in
//! `PATH`. A removal never uses `--force`.

use std::io;
use std::path::PathBuf;

use crate::run::RunError;

mod inventory;
mod keep;
mod remove;
mod rules;

#[cfg(test)]
pub(crate) mod fake;

pub use inventory::{Container, Image, Inventory, KIND_LABEL, Mount, MountKind, Volume, usage};
pub use keep::keeps_image;
pub use remove::{
    INTERNAL_REMOVE, execute, internal_remove, remove_container, remove_image, remove_unshare,
    remove_volume,
};
pub use rules::{Findings, Rules, SignatureCheck, classify};

#[derive(Debug, thiserror::Error)]
pub enum PodmanError {
    #[error(transparent)]
    Run(#[from] RunError),
    #[error("cannot read the output of {command}: {source}")]
    Output {
        command: String,
        source: serde_json::Error,
    },
    #[error("refused to remove {what}: {reason}")]
    Refused { what: String, reason: String },
    #[error("cannot examine {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{0} is not a podman action")]
    NotPodmanAction(String),
    #[error("podman uses a remote service: harava examines and removes only local objects")]
    Remote,
    #[error("podman unshare did not remove all of {path}: {detail}")]
    Incomplete { path: PathBuf, detail: String },
}
