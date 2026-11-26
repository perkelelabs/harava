//! The state files in `~/.local/state/harava/` (see `paths::Paths`):
//! suggestions, history, pending plan, keep decisions, usage, pause, and the
//! lock file that stops two runs at the same time.
//!
//! Owner: the state area. Write each file with `fsops::write_atomic`.
//! `history.jsonl` has one `model::HistoryEntry` for each line; the freed
//! sums leave out the lines with `dry_run: true`. The lock is a
//! `std::fs::File::try_lock` on `Paths::lock_file`.
