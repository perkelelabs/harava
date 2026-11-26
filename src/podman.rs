//! Podman images, containers and volumes: list them, classify them and
//! remove them through `podman` only (B6, B11).
//!
//! Owner: the podman and Go cache area. All commands go through
//! `run::Runner`; tests use a fake `podman` in `PATH`. Removal actions:
//! `Action::PodmanImageRm`, `PodmanContainerRm`, `PodmanVolumeRm` (never
//! `--force`) and `PodmanUnshareRm` for files that a subuid owns. The age of
//! an image is the ctime of its directory in the image storage.
