//! The command line. The argument types are in the library, so that
//! `commands` and the tests can use them. `main.rs` only parses and calls
//! `commands::run`.

use std::path::PathBuf;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use jiff::SignedDuration;

use crate::config::Policy;
use crate::podman;

#[derive(Debug, Parser)]
#[command(
    name = "harava",
    version = env!("HARAVA_VERSION"),
    about = "Disk cleaner for developer machines"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Classify all items, and write the suggestions and the usage summary.
    /// Removes nothing.
    Scan,
    /// Make the removal plan and execute it. In dry-run mode or with
    /// --dry-run, store the plan as pending and remove nothing. During a
    /// pause, remove nothing, and store the plan only with --dry-run.
    Clean(CleanArgs),
    /// Show the pending plan of the last dry run and its plan ID.
    Pending(JsonArgs),
    /// Remove the items of the pending plan, in all modes. Give the plan ID
    /// that `harava pending` showed: a different plan is refused.
    Approve(ApproveArgs),
    /// Remove suggestions, in all modes. A one-time group decision gives the
    /// member IDs that the menu showed.
    Remove(RemoveArgs),
    /// Keep suggestions or entries of the pending plan, always or for some
    /// days. A kept entry leaves the pending plan.
    Keep(KeepArgs),
    /// Cancel a keep decision or a group decision.
    Unkeep(UnkeepArgs),
    /// Show or cancel the standing rules.
    #[command(subcommand)]
    Rule(RuleCommand),
    /// Stop the automatic removal for a time.
    Pause(PauseArgs),
    /// Start the automatic removal again after a pause.
    Resume,
    /// Print the state as JSON for the GNOME extension (docs/status.md).
    Status,
    /// Show the removal history.
    History(HistoryArgs),
    /// Read or change the config.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Add or remove a cleaning path (a root). The other roots stay as they
    /// are.
    #[command(subcommand)]
    Root(RootCommand),
    /// The tree remover in the user namespace of Podman. Only harava runs
    /// it, through `podman unshare`.
    #[command(name = podman::INTERNAL_REMOVE, hide = true)]
    InternalRemove(InternalRemoveArgs),
}

#[derive(Debug, Args)]
pub struct InternalRemoveArgs {
    /// The root that the path must be below.
    #[arg(long, value_name = "PATH")]
    pub root: PathBuf,
    /// The tree to remove.
    #[arg(long, value_name = "PATH")]
    pub path: PathBuf,
    /// Do all checks, but remove nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct CleanArgs {
    /// Remove nothing in this run, also in apply mode.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct JsonArgs {
    /// Print JSON (docs/status.md).
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ApproveArgs {
    /// The plan ID from `harava pending`. harava refuses the approval when
    /// the plan changed after that, so that only a list that a person saw is
    /// removed.
    #[arg(long, value_name = "PLAN_ID")]
    pub plan: String,
    /// Remove only the entry with this ID from `harava pending --json`. The
    /// other entries stay in the plan, which then has a new ID. Repeat the
    /// option for more entries.
    #[arg(long, value_name = "ID", conflicts_with = "apply")]
    pub only: Vec<String>,
    /// Also change the mode to apply, which turns on the automatic removal.
    #[arg(long)]
    pub apply: bool,
    /// Do all checks, but remove nothing.
    #[arg(long, conflicts_with = "apply")]
    pub dry_run: bool,
    /// Print the result as JSON (docs/status.md).
    #[arg(long)]
    pub json: bool,
    /// Write live NDJSON progress events to standard error (docs/status.md).
    #[arg(long)]
    pub progress: bool,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// IDs of item suggestions or of group members. A group ID is refused:
    /// give the member IDs that the menu showed.
    #[arg(value_name = "ID", required_unless_present = "standing")]
    pub ids: Vec<String>,
    /// Store a standing "remove" rule for the group (same parent directory,
    /// class and reason). Give the group ID, or the ID of a single item that
    /// allows a group decision. The next `clean` applies the rule with the
    /// age limit of the class. The IDs, when given, are removed now.
    #[arg(long, value_name = "GROUP_ID")]
    pub standing: Option<String>,
    /// Do all checks, but remove nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Print the result as JSON (docs/status.md).
    #[arg(long)]
    pub json: bool,
    /// Write live NDJSON progress events to standard error (docs/status.md).
    #[arg(long)]
    pub progress: bool,
}

#[derive(Debug, Args)]
pub struct KeepArgs {
    /// IDs of item suggestions, of group members or of entries of the
    /// pending plan. A group ID is refused. With --group, only IDs of
    /// entries of the pending plan.
    #[arg(value_name = "ID", required_unless_present = "standing")]
    pub ids: Vec<String>,
    /// Keep for this number of days. Without it, keep always.
    #[arg(long, conflicts_with = "standing")]
    pub days: Option<u32>,
    /// Store a standing "keep" rule for the group (same parent directory,
    /// class and reason). Give the group ID, or the ID of a single item that
    /// allows a group decision. It keeps the current and future members.
    #[arg(long, value_name = "GROUP_ID")]
    pub standing: Option<String>,
    /// Keep the entries of the pending plan as one decision with this name,
    /// for example "1567 items in ~/tmp". `harava unkeep` of the ID of the
    /// decision cancels it for all of them.
    #[arg(long, value_name = "NAME", conflicts_with = "standing")]
    pub group: Option<String>,
}

#[derive(Debug, Args)]
pub struct UnkeepArgs {
    /// The ID of a kept item or of a group decision.
    pub id: String,
}

#[derive(Debug, Subcommand)]
pub enum RuleCommand {
    /// List the standing rules.
    List(JsonArgs),
    /// Cancel a standing rule.
    Cancel {
        /// The rule ID (the ID of the group that the rule was made from).
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct PauseArgs {
    /// `30m`, `1h`, `2d`, `until-tomorrow` or `forever`.
    pub duration: PauseFor,
}

/// The length of a pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseFor {
    Duration(SignedDuration),
    /// Until 00:00 of the next day, local time.
    UntilTomorrow,
    /// Until `harava resume`.
    Forever,
}

impl FromStr for PauseFor {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "until-tomorrow" => return Ok(Self::UntilTomorrow),
            "forever" => return Ok(Self::Forever),
            _ => {}
        }
        let error = || format!("{text:?} is not 30m, 1h, 2d, until-tomorrow or forever");
        let unit = text.chars().last().ok_or_else(error)?;
        let number: i64 = text[..text.len() - unit.len_utf8()]
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(error)?;
        let minutes = match unit {
            'm' => number,
            'h' => number.checked_mul(60).ok_or_else(error)?,
            'd' => number.checked_mul(24 * 60).ok_or_else(error)?,
            _ => return Err(error()),
        };
        Ok(Self::Duration(SignedDuration::from_mins(minutes)))
    }
}

#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// Print JSON (docs/status.md).
    #[arg(long)]
    pub json: bool,
    /// Show only the newest N removals.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
}

#[derive(Debug, Subcommand)]
pub enum RootCommand {
    /// Add a root. The path must be a directory: an absolute path, or a
    /// path that starts with `~/`. harava refuses a path that is in the tool
    /// storage or contains it (`~/.local/share/containers`,
    /// `~/.cache/go-build`, `~/go/pkg/mod`).
    Add {
        path: String,
        /// `all`, `worktrees`, `build-output` or `suggest-only`.
        #[arg(long, default_value = "suggest-only", value_parser = parse_policy)]
        policy: Policy,
    },
    /// Remove a root. Give the path as `harava config get roots` shows it,
    /// for example `~/src/worktrees`, or as an absolute path.
    Remove { path: String },
}

fn parse_policy(text: &str) -> Result<Policy, String> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .map_err(|_| format!("{text:?} is not all, worktrees, build-output or suggest-only"))
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print the JSON value of a dotted key, for example `age_days.temporary`.
    /// Without a key, print the whole config.
    Get { key: Option<String> },
    /// Change one key. The value is read as JSON when it is valid JSON, else
    /// as a string.
    Set { key: String, value: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(line: &str) -> Result<Command, clap::Error> {
        Cli::try_parse_from(line.split_whitespace()).map(|cli| cli.command)
    }

    #[test]
    fn the_cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn remove_takes_ids_or_a_standing_group() {
        let Command::Remove(args) = parse("harava remove a1 b2").unwrap() else {
            panic!()
        };
        assert_eq!(args.ids, ["a1", "b2"]);
        assert_eq!(args.standing, None);
        let Command::Remove(args) = parse("harava remove --standing g1 a1 --dry-run").unwrap()
        else {
            panic!()
        };
        assert_eq!(args.standing.as_deref(), Some("g1"));
        assert_eq!(args.ids, ["a1"]);
        assert!(args.dry_run);
        assert!(parse("harava remove").is_err());
    }

    #[test]
    fn keep_days_and_standing_do_not_go_together() {
        let Command::Keep(args) = parse("harava keep --days 7 a1").unwrap() else {
            panic!()
        };
        assert_eq!(args.days, Some(7));
        assert!(parse("harava keep --standing g1").is_ok());
        assert!(parse("harava keep --standing g1 --days 7").is_err());
        assert!(parse("harava keep").is_err());
    }

    #[test]
    fn approve_needs_the_plan_and_apply_and_dry_run_do_not_go_together() {
        let Command::Approve(args) = parse("harava approve --plan 0123abcd --apply").unwrap()
        else {
            panic!()
        };
        assert_eq!(args.plan, "0123abcd");
        assert!(args.apply);
        assert!(parse("harava approve --plan 0123abcd --dry-run").is_ok());
        assert!(parse("harava approve --plan 0123abcd --apply --dry-run").is_err());
        let error = parse("harava approve").unwrap_err().to_string();
        assert!(error.contains("--plan"), "{error}");
        assert!(parse("harava approve --apply").is_err());
    }

    #[test]
    fn approve_only_takes_item_ids_and_does_not_go_with_apply() {
        let Command::Approve(args) = parse("harava approve --plan 01 --only a1 --only b2").unwrap()
        else {
            panic!()
        };
        assert_eq!(args.only, ["a1", "b2"]);
        assert!(parse("harava approve --plan 01 --only a1 --apply").is_err());
        assert!(parse("harava approve --plan 01 --only a1 --dry-run").is_ok());
    }

    #[test]
    fn approve_and_remove_give_json_in_the_forms_that_the_extension_uses() {
        for line in [
            "harava approve --plan 01 --json",
            "harava approve --plan 01 --json --progress",
            "harava approve --plan 01 --only a1 --only b2 --json --progress",
            "harava approve --plan 01 --apply --json --progress",
            "harava remove a1 b2 --json --progress",
            "harava remove --standing g1 a1 --json --progress",
            "harava remove --standing g1 --json",
        ] {
            match parse(line).unwrap() {
                Command::Approve(args) => {
                    assert!(args.json, "{line}");
                    assert_eq!(args.progress, line.contains("--progress"), "{line}");
                }
                Command::Remove(args) => {
                    assert!(args.json, "{line}");
                    assert_eq!(args.progress, line.contains("--progress"), "{line}");
                }
                other => panic!("{line}: {other:?}"),
            }
        }
        assert!(parse("harava remove --json").is_err());
    }

    #[test]
    fn root_add_has_the_policy_suggest_only_by_default() {
        let Command::Root(RootCommand::Add { path, policy }) =
            parse("harava root add ~/src/new").unwrap()
        else {
            panic!()
        };
        assert_eq!((path.as_str(), policy), ("~/src/new", Policy::SuggestOnly));
        let Command::Root(RootCommand::Add { policy, .. }) =
            parse("harava root add /srv/build --policy build-output").unwrap()
        else {
            panic!()
        };
        assert_eq!(policy, Policy::BuildOutput);
        assert!(parse("harava root add ~/x --policy sometimes").is_err());
        assert!(matches!(
            parse("harava root remove ~/src/new").unwrap(),
            Command::Root(RootCommand::Remove { .. })
        ));
    }

    #[test]
    fn pause_durations() {
        let pause = |text: &str| text.parse::<PauseFor>();
        assert_eq!(pause("forever"), Ok(PauseFor::Forever));
        assert_eq!(pause("until-tomorrow"), Ok(PauseFor::UntilTomorrow));
        assert_eq!(
            pause("1h"),
            Ok(PauseFor::Duration(SignedDuration::from_hours(1)))
        );
        assert_eq!(
            pause("2d"),
            Ok(PauseFor::Duration(SignedDuration::from_hours(48)))
        );
        for bad in ["", "h", "0h", "-1h", "1w", "1.5h", "1ä"] {
            assert!(pause(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(parse("harava pause banana").is_err());
    }

    #[test]
    fn history_and_config_arguments() {
        let Command::History(args) = parse("harava history --json --limit 5").unwrap() else {
            panic!()
        };
        assert!(args.json);
        assert_eq!(args.limit, Some(5));
        let Command::Config(ConfigCommand::Set { key, value }) =
            parse("harava config set mode apply").unwrap()
        else {
            panic!()
        };
        assert_eq!((key.as_str(), value.as_str()), ("mode", "apply"));
        assert!(matches!(
            parse("harava config get").unwrap(),
            Command::Config(ConfigCommand::Get { key: None })
        ));
    }
}
