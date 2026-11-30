//! The JSON output of `harava status`, `harava history --json`,
//! `harava pending --json`, `harava rule list --json`, `harava approve --json`
//! and `harava remove --json`: the contract with the GNOME extension.
//!
//! docs/status.md defines each field. A test checks that the examples in
//! docs/status.md and these types agree. Change the two together, and
//! increase [`FORMAT_VERSION`] when a field changes its meaning or goes away.

use std::cmp::Reverse;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::StandingRule;
use crate::model::{
    DiskState, HistoryEntry, ItemId, Mode, Plan, PlanEntry, Suggestion, UsageEntry,
};
use crate::state::KeepDecision;

/// The version of the output format.
pub const FORMAT_VERSION: u32 = 1;

/// The output of `harava status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: u32,
    pub harava_version: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub target_free_percent: u8,
    pub state: DiskState,
    pub mode: Mode,
    pub paused_until: Option<Timestamp>,
    pub freed_today_bytes: u64,
    pub freed_total_bytes: u64,
    pub freed_since: Option<Timestamp>,
    pub reclaimable_bytes: u64,
    pub suggested_bytes: u64,
    pub suggested_count: usize,
    pub pending_count: usize,
    pub pending_bytes: u64,
    pub last_scan: Option<Timestamp>,
    pub suggestions: Vec<Suggestion>,
    pub usage: Vec<UsageEntry>,
    pub recent: Vec<HistoryEntry>,
}

/// The output of `harava history --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReport {
    pub version: u32,
    /// The newest first.
    pub entries: Vec<HistoryEntry>,
}

/// The output of `harava pending --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReport {
    pub version: u32,
    /// [`Plan::id`], for `harava approve --plan`. `None` when there is no
    /// pending plan.
    pub plan_id: Option<String>,
    /// `None` when there is no pending plan.
    pub created: Option<Timestamp>,
    pub count: usize,
    pub bytes: u64,
    /// The largest first. The plan keeps its own order, because `approve`
    /// removes in that order and the ID is a hash of it.
    pub entries: Vec<PlanEntry>,
}

impl PendingReport {
    pub fn new(plan: Option<&Plan>) -> Self {
        let mut entries = plan.map(|plan| plan.entries.clone()).unwrap_or_default();
        entries.sort_by_key(|entry| Reverse(entry.subject.bytes));
        Self {
            version: FORMAT_VERSION,
            plan_id: plan.map(Plan::id),
            created: plan.map(|plan| plan.created),
            count: plan.map_or(0, |plan| plan.entries.len()),
            bytes: plan.map_or(0, Plan::bytes),
            entries,
        }
    }
}

/// The output of `harava approve --json` and `harava remove --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalReport {
    pub version: u32,
    pub dry_run: bool,
    pub removed_count: usize,
    pub removed_bytes: u64,
    /// The check before the removal found a change. Nothing was removed.
    pub skipped: Vec<NotRemoved>,
    /// The remover failed.
    pub failed: Vec<NotRemoved>,
    /// The notes of the command, of the removed items and of the run.
    pub notes: Vec<String>,
}

/// An entry that a removal command did not remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotRemoved {
    pub id: ItemId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub why: String,
}

/// The output of `harava rule list --json`: the standing rules from the
/// config and the keep decisions from the menu that have not ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleReport {
    pub version: u32,
    pub rules: Vec<StandingRule>,
    pub keeps: Vec<KeepDecision>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    const DOC: &str = include_str!("../docs/status.md");

    /// The JSON block that follows the line `<!-- example: NAME -->`.
    fn example(name: &str) -> Value {
        let marker = format!("<!-- example: {name} -->");
        let after = DOC
            .split_once(&marker)
            .unwrap_or_else(|| panic!("docs/status.md has no {marker}"))
            .1;
        let block = after
            .split_once("```json\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .unwrap_or_else(|| panic!("no json block after {marker}"))
            .0;
        serde_json::from_str(block).unwrap_or_else(|e| panic!("example {name}: {e}"))
    }

    /// The example must read into the type and give the same JSON back:
    /// then no field is missing or extra on either side.
    fn round_trip<T: Serialize + DeserializeOwned>(name: &str) -> T {
        let value = example(name);
        let typed: T = serde_json::from_value(value.clone())
            .unwrap_or_else(|e| panic!("example {name} does not match the type: {e}"));
        assert_eq!(
            serde_json::to_value(&typed).unwrap(),
            value,
            "example {name}"
        );
        typed
    }

    #[test]
    fn status_example_matches_the_type() {
        let status: Status = round_trip("status");
        assert_eq!(status.version, FORMAT_VERSION);
        let members: usize = status
            .suggestions
            .iter()
            .map(|s| s.member_ids().len())
            .sum();
        assert_eq!(status.suggested_count, members);
        let bytes: u64 = status.suggestions.iter().map(|s| s.subject.bytes).sum();
        assert_eq!(status.suggested_bytes, bytes);
    }

    #[test]
    fn history_example_matches_the_type() {
        let history: HistoryReport = round_trip("history");
        assert_eq!(history.version, FORMAT_VERSION);
    }

    #[test]
    fn pending_example_matches_the_type() {
        let pending: PendingReport = round_trip("pending");
        let plan = Plan {
            created: pending.created.unwrap(),
            entries: pending.entries.clone(),
        };
        assert_eq!(PendingReport::new(Some(&plan)), pending);
        assert_eq!(PendingReport::new(None).count, 0);
    }

    #[test]
    fn pending_shows_the_largest_entry_first_and_keeps_the_plan_id() {
        let pending: PendingReport = round_trip("pending");
        let plan = Plan {
            created: pending.created.unwrap(),
            entries: pending.entries.iter().rev().cloned().collect(),
        };
        let report = PendingReport::new(Some(&plan));
        let sizes: Vec<u64> = report.entries.iter().map(|e| e.subject.bytes).collect();
        assert!(sizes.is_sorted_by(|a, b| a >= b), "{sizes:?}");
        assert_eq!(report.plan_id, Some(plan.id()));
    }

    #[test]
    fn removal_example_matches_the_type() {
        let removal: RemovalReport = round_trip("removal");
        assert_eq!(removal.version, FORMAT_VERSION);
        assert_eq!((removal.skipped.len(), removal.failed.len()), (1, 1));
    }

    #[test]
    fn rules_example_matches_the_type() {
        let rules: RuleReport = round_trip("rules");
        assert_eq!(rules.version, FORMAT_VERSION);
    }
}
