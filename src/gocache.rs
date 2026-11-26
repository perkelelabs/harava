//! The Go build cache of the user (`go env GOCACHE`): measure it, and remove
//! it with `go clean -cache` when it is larger than `go_cache_limit`.
//!
//! Owner: the podman and Go cache area. The command goes through
//! `run::Runner`; a test never runs the real `go clean`. Removal action:
//! `Action::GoCleanCache`.
