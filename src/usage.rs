//! The usage summary ("Where is the rest?"): the directories below `$HOME`
//! larger than 1G to a depth of 3, plus the Podman images and volumes.
//!
//! Owner: the usage area. The walk stays on one file system and uses
//! `fsops::walk`. The result is a list of `model::UsageEntry`.
