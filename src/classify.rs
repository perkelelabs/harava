//! Classification: decides for each item in a root whether to keep it,
//! remove it automatically or suggest it (docs/rules.md, ADR 0002).
//!
//! Owner: the classify area. To be filled: the rule order (keep rules, merged
//! worktree, proofs, suggestion conditions), the signature table (searched
//! to a fixed depth with the visitor of `fsops::walk`; only the directory
//! with the signature is removed), the temporary-name rule, the keep rules
//! (`.keep`, `.keep-until`, exceptions, standing rules, the `claude-`
//! prefix) and the process check (device and inode of `/proc/*/cwd`,
//! `/proc/*/fd/*`, `/proc/*/maps`). Results use the types in `model`: a
//! `Proof` for an automatic removal, a `Reason` for a suggestion.
