//! The bodies of the CLI commands.
//!
//! Owner: the commands area. Each command is one function that writes its
//! output to `out`, so that tests can read it. Human output is short text;
//! `--json` output follows docs/status.md.
//!
//! The commands that read, change and write state (`scan`, `clean`,
//! `approve`, `remove`, `keep`, `unkeep`, `rule cancel`) take the lock in
//! `state` first. `pause` and `resume` do not: they only replace or remove
//! the pause file, and a pause must also work while a long `clean` runs.

use std::io::Write;
use std::path::Path;

use anyhow::{Context as _, bail, ensure};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::cli::{
    ApproveArgs, CleanArgs, Command, ConfigCommand, HistoryArgs, JsonArgs, KeepArgs, PauseArgs,
    PauseFor, RemoveArgs, RuleCommand, UnkeepArgs,
};
use crate::config::{Config, StandingRule};
use crate::fsops::{self, DiskSpace, MountTable};
use crate::model::{Decision, DiskState, HistoryEntry, Plan, Suggestion};
use crate::paths::Paths;
use crate::report::{FORMAT_VERSION, HistoryReport, PendingReport, Status};
use crate::run::Runner;
use crate::state::{self, KeepDecision, Pause, RunLock};

/// The number of history entries in `recent` of `harava status`.
pub const RECENT_COUNT: usize = 10;

/// Everything that a command reads from the environment. Tests make one for
/// a temporary home directory, a fake `PATH`, an injected mount table and a
/// fixed time.
#[derive(Debug, Clone)]
pub struct Context {
    pub paths: Paths,
    pub runner: Runner,
    pub mounts: MountTable,
    pub now: Timestamp,
    pub time_zone: TimeZone,
}

impl Context {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            paths: Paths::from_env()?,
            runner: Runner::new(),
            mounts: MountTable::from_proc()?,
            now: Timestamp::now(),
            time_zone: TimeZone::system(),
        })
    }

    /// A time in the local time zone, for human output.
    fn local(&self, time: Timestamp) -> String {
        time.to_zoned_datetime(self.time_zone.clone())
            .strftime("%Y-%m-%d %H:%M")
            .to_string()
    }
}

pub fn run(ctx: &Context, command: &Command, out: &mut dyn Write) -> anyhow::Result<()> {
    match command {
        Command::Scan => scan(ctx, out),
        Command::Clean(args) => clean(ctx, args, out),
        Command::Pending(args) => pending(ctx, args, out),
        Command::Approve(args) => approve(ctx, args, out),
        Command::Remove(args) => remove(ctx, args, out),
        Command::Keep(args) => keep(ctx, args, out),
        Command::Unkeep(args) => unkeep(ctx, args, out),
        Command::Rule(command) => rule(ctx, command, out),
        Command::Pause(args) => pause(ctx, args, out),
        Command::Resume => resume(ctx, out),
        Command::Status => status(ctx, out),
        Command::History(args) => history(ctx, args, out),
        Command::Config(command) => config(ctx, command, out),
    }
}

fn not_implemented(command: &str) -> anyhow::Result<()> {
    bail!("{command} is not implemented yet")
}

pub fn scan(_ctx: &Context, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("scan")
}

pub fn clean(_ctx: &Context, _args: &CleanArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("clean")
}

pub fn approve(_ctx: &Context, _args: &ApproveArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("approve")
}

pub fn remove(_ctx: &Context, _args: &RemoveArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("remove")
}

/// `pending [--json]`: the plan of the last dry run.
pub fn pending(ctx: &Context, args: &JsonArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let plan = state::load_pending(&ctx.paths)?;
    if args.json {
        return write_json(out, &PendingReport::new(plan.as_ref()));
    }
    let Some(plan) = plan else {
        writeln!(
            out,
            "No pending plan. In dry-run mode, harava clean makes one."
        )?;
        return Ok(());
    };
    writeln!(
        out,
        "Dry run of {}: {} would be removed.",
        ctx.local(plan.created),
        count_and_size(plan.entries.len(), plan.bytes())
    )?;
    for entry in &plan.entries {
        writeln!(
            out,
            "{:>8}  {}  {}: {}",
            human_bytes(entry.subject.bytes),
            place(
                &ctx.paths,
                entry.subject.path.as_deref(),
                &entry.subject.name
            ),
            code(entry.class),
            entry.reason_text
        )?;
    }
    if !plan.entries.is_empty() {
        writeln!(out, "Remove these items with: harava approve")?;
    }
    Ok(())
}

/// `keep <ID>... [--days N]` and `keep --standing <GROUP_ID>`.
pub fn keep(ctx: &Context, args: &KeepArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    ensure!(args.days != Some(0), "--days must be 1 or more");
    let _lock = RunLock::acquire(&ctx.paths)?;
    let scan = state::load_last_scan(&ctx.paths)?
        .context("there are no suggestions yet: run harava scan first")?;
    let until = args
        .days
        .map(|days| {
            ctx.now
                .checked_add(SignedDuration::from_hours(24 * i64::from(days)))
        })
        .transpose()?;
    let items = args
        .ids
        .iter()
        .map(|id| scan.item(id))
        .collect::<anyhow::Result<Vec<&Suggestion>>>()?;
    let rule = args
        .standing
        .as_deref()
        .map(|id| scan.standing_rule(id, Decision::Keep, ctx.now))
        .transpose()?;

    if let Some(rule) = rule {
        add_standing_rule(ctx, &rule)?;
        writeln!(
            out,
            "Kept all similar items in {} ({}, {}) with the standing rule {}.",
            ctx.paths.display(&rule.directory),
            code(rule.class),
            code(rule.reason),
            rule.id
        )?;
    }
    if items.is_empty() {
        return Ok(());
    }
    let mut keeps = state::load_keeps(&ctx.paths, ctx.now)?;
    for item in &items {
        keeps.retain(|keep| keep.id != item.subject.id);
        keeps.push(KeepDecision {
            id: item.subject.id.clone(),
            name: item.subject.name.clone(),
            path: item.subject.path.clone(),
            until,
            created: ctx.now,
        });
    }
    state::save_keeps(&ctx.paths, &keeps)?;
    let end = match until {
        Some(until) => format!(" until {}", ctx.local(until)),
        None => String::new(),
    };
    for item in &items {
        let place = place(&ctx.paths, item.subject.path.as_deref(), &item.subject.name);
        writeln!(out, "Kept {place}{end}.")?;
    }
    Ok(())
}

/// Adds the rule to the config. It replaces a rule with the same ID, so that
/// the newest decision for a group is the one that applies.
fn add_standing_rule(ctx: &Context, rule: &StandingRule) -> anyhow::Result<()> {
    let mut config = Config::load(&ctx.paths)?;
    config.standing_rules.retain(|old| old.id != rule.id);
    config.standing_rules.push(rule.clone());
    config.validate(&ctx.paths)?;
    config.save(&ctx.paths)
}

/// `unkeep <ID>`: cancels a keep decision from the menu.
pub fn unkeep(ctx: &Context, args: &UnkeepArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let _lock = RunLock::acquire(&ctx.paths)?;
    let id = args.id.as_str();
    let mut keeps = state::load_keeps(&ctx.paths, ctx.now)?;
    let Some(index) = keeps.iter().position(|keep| keep.id.as_str() == id) else {
        let config = Config::load(&ctx.paths)?;
        if config
            .standing_rules
            .iter()
            .any(|rule| rule.id.as_str() == id)
        {
            bail!("{id} is a standing rule: cancel it with harava rule cancel {id}");
        }
        bail!("no keep decision has the ID {id}: harava rule list shows them");
    };
    let removed = keeps.remove(index);
    state::save_keeps(&ctx.paths, &keeps)?;
    let place = place(&ctx.paths, removed.path.as_deref(), &removed.name);
    writeln!(out, "{place} is no longer kept.")?;
    Ok(())
}

/// The output of `harava rule list --json`: the standing rules from the
/// config and the keep decisions from the menu that have not ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleReport {
    pub version: u32,
    pub rules: Vec<StandingRule>,
    pub keeps: Vec<KeepDecision>,
}

/// `rule list [--json]` and `rule cancel <ID>`.
pub fn rule(ctx: &Context, command: &RuleCommand, out: &mut dyn Write) -> anyhow::Result<()> {
    match command {
        RuleCommand::List(args) => rule_list(ctx, args, out),
        RuleCommand::Cancel { id } => rule_cancel(ctx, id, out),
    }
}

fn rule_list(ctx: &Context, args: &JsonArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let report = RuleReport {
        version: FORMAT_VERSION,
        rules: Config::load(&ctx.paths)?.standing_rules,
        keeps: state::load_keeps(&ctx.paths, ctx.now)?,
    };
    if args.json {
        return write_json(out, &report);
    }
    if report.rules.is_empty() && report.keeps.is_empty() {
        writeln!(out, "No standing rules and no keep decisions.")?;
    }
    if !report.rules.is_empty() {
        writeln!(out, "Standing rules:")?;
    }
    for rule in &report.rules {
        writeln!(
            out,
            "  {}  {:<6}  {}  {}, {}  since {}",
            rule.id,
            code(rule.decision),
            ctx.paths.display(&rule.directory),
            code(rule.class),
            code(rule.reason),
            ctx.local(rule.created)
        )?;
    }
    if !report.keeps.is_empty() {
        writeln!(out, "Keep decisions:")?;
    }
    for keep in &report.keeps {
        let end = match keep.until {
            Some(until) => format!("until {}", ctx.local(until)),
            None => "always".to_owned(),
        };
        writeln!(
            out,
            "  {}  {:<22}  {}",
            keep.id,
            end,
            place(&ctx.paths, keep.path.as_deref(), &keep.name)
        )?;
    }
    Ok(())
}

fn rule_cancel(ctx: &Context, id: &str, out: &mut dyn Write) -> anyhow::Result<()> {
    let _lock = RunLock::acquire(&ctx.paths)?;
    let mut config = Config::load(&ctx.paths)?;
    let Some(index) = config
        .standing_rules
        .iter()
        .position(|rule| rule.id.as_str() == id)
    else {
        let keeps = state::load_keeps(&ctx.paths, ctx.now)?;
        if keeps.iter().any(|keep| keep.id.as_str() == id) {
            bail!("{id} is a keep decision: cancel it with harava unkeep {id}");
        }
        bail!("no standing rule has the ID {id}: harava rule list shows them");
    };
    let removed = config.standing_rules.remove(index);
    config.save(&ctx.paths)?;
    writeln!(
        out,
        "Cancelled the standing {} rule for {}.",
        code(removed.decision),
        ctx.paths.display(&removed.directory)
    )?;
    Ok(())
}

/// `pause <DURATION>`: stops the automatic removal for a time.
pub fn pause(ctx: &Context, args: &PauseArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let pause = match args.duration {
        PauseFor::Duration(duration) => Pause::Until(ctx.now.checked_add(duration)?),
        PauseFor::UntilTomorrow => Pause::Until(
            ctx.now
                .to_zoned_datetime(ctx.time_zone.clone())
                .tomorrow()?
                .start_of_day()?
                .timestamp(),
        ),
        PauseFor::Forever => Pause::Forever,
    };
    state::save_pause(&ctx.paths, pause)?;
    match pause.until() {
        Some(until) => writeln!(out, "Paused until {}.", ctx.local(until))?,
        None => writeln!(out, "Paused until harava resume.")?,
    }
    Ok(())
}

/// `resume`: ends a pause.
pub fn resume(ctx: &Context, out: &mut dyn Write) -> anyhow::Result<()> {
    state::clear_pause(&ctx.paths)?;
    writeln!(out, "The automatic removal is on.")?;
    Ok(())
}

/// `status`: the JSON for the extension (docs/status.md).
pub fn status(ctx: &Context, out: &mut dyn Write) -> anyhow::Result<()> {
    let config = Config::load(&ctx.paths)?;
    let home = ctx.paths.home();
    let space = fsops::disk_space(home)
        .with_context(|| format!("cannot read the free space of {}", home.display()))?;
    write_json(out, &build_status(ctx, &config, space)?)
}

/// Assembles the status from the config, the state files and the free space
/// of the file system of `$HOME`.
pub fn build_status(ctx: &Context, config: &Config, space: DiskSpace) -> anyhow::Result<Status> {
    let paths = &ctx.paths;
    let last_scan = state::load_last_scan(paths)?;
    let keeps = state::load_keeps(paths, ctx.now)?;
    let pause = state::load_pause(paths, ctx.now)?;
    let pending = state::load_pending(paths)?;
    let freed = state::freed_sums(paths, ctx.now, &ctx.time_zone)?;
    let suggestions = last_scan
        .as_ref()
        .map(|scan| state::visible_suggestions(scan, &keeps, &config.standing_rules, ctx.now))
        .unwrap_or_default();
    let reclaimable_bytes = last_scan.as_ref().map_or(0, |scan| scan.reclaimable_bytes);
    Ok(Status {
        version: FORMAT_VERSION,
        harava_version: env!("CARGO_PKG_VERSION").to_owned(),
        free_bytes: space.free_bytes,
        total_bytes: space.total_bytes,
        target_free_percent: config.target_free_percent,
        state: disk_state(
            pause.is_some(),
            space,
            config.target_free_percent,
            reclaimable_bytes,
        ),
        mode: config.mode,
        paused_until: pause.and_then(Pause::until),
        freed_today_bytes: freed.today_bytes,
        freed_total_bytes: freed.total_bytes,
        freed_since: freed.since,
        reclaimable_bytes,
        suggested_bytes: suggestions.iter().map(|row| row.subject.bytes).sum(),
        suggested_count: suggestions.iter().map(|row| row.member_ids().len()).sum(),
        pending_count: pending.as_ref().map_or(0, |plan| plan.entries.len()),
        pending_bytes: pending.as_ref().map_or(0, Plan::bytes),
        last_scan: last_scan.as_ref().map(|scan| scan.time),
        suggestions,
        usage: state::load_usage(paths)?,
        recent: state::read_history(paths, Some(RECENT_COUNT))?,
    })
}

/// The `state` field of the status. A pause has priority.
pub fn disk_state(
    paused: bool,
    space: DiskSpace,
    target_free_percent: u8,
    reclaimable_bytes: u64,
) -> DiskState {
    let target = u128::from(space.total_bytes) * u128::from(target_free_percent);
    if paused {
        DiskState::Paused
    } else if u128::from(space.free_bytes) * 100 >= target {
        DiskState::Ok
    } else if reclaimable_bytes > 0 {
        DiskState::BelowTargetReclaimable
    } else {
        DiskState::BelowTargetNothingSafe
    }
}

/// `history [--json] [--limit N]`: the removals, the newest first.
pub fn history(ctx: &Context, args: &HistoryArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let entries = state::read_history(&ctx.paths, args.limit)?;
    if args.json {
        return write_json(
            out,
            &HistoryReport {
                version: FORMAT_VERSION,
                entries,
            },
        );
    }
    if entries.is_empty() {
        writeln!(out, "No removals yet.")?;
    }
    for entry in &entries {
        writeln!(out, "{}", history_line(ctx, entry))?;
    }
    Ok(())
}

fn history_line(ctx: &Context, entry: &HistoryEntry) -> String {
    format!(
        "{}  {:>8}  {:<6}  {:<7}  {}  {}, {}",
        ctx.local(entry.time),
        human_bytes(entry.bytes),
        code(entry.trigger),
        if entry.dry_run { "dry run" } else { "removed" },
        place(&ctx.paths, entry.path.as_deref(), &entry.name),
        code(entry.class),
        code(entry.rule)
    )
}

/// `config get [KEY]` prints the JSON value. `config set KEY VALUE` checks
/// the new config and writes it.
pub fn config(ctx: &Context, command: &ConfigCommand, out: &mut dyn Write) -> anyhow::Result<()> {
    let config = Config::load(&ctx.paths)?;
    match command {
        ConfigCommand::Get { key } => {
            let value = config.get(key.as_deref().unwrap_or(""))?;
            writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        }
        ConfigCommand::Set { key, value } => {
            config
                .with_value(key, value, &ctx.paths)?
                .save(&ctx.paths)?;
        }
    }
    Ok(())
}

fn write_json(out: &mut dyn Write, value: &impl Serialize) -> anyhow::Result<()> {
    writeln!(out, "{}", serde_json::to_string_pretty(value)?)?;
    Ok(())
}

/// The JSON name of a value, for example `large_unknown`.
fn code(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        other => format!("{other:?}"),
    }
}

/// The path with `~` for home, or the name of an object with no path.
fn place(paths: &Paths, path: Option<&Path>, name: &str) -> String {
    path.map_or_else(|| name.to_owned(), |path| paths.display(path))
}

fn count_and_size(count: usize, bytes: u64) -> String {
    let items = if count == 1 { "item" } else { "items" };
    format!("{count} {items}, {}", human_bytes(bytes))
}

/// A size with a binary unit and one decimal, for example `1.5G`.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["K", "M", "G", "T"];
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1}{}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Class, ItemId, Reason, UsageEntry};
    use crate::state::LastScan;
    use serde_json::Value;
    use tempfile::TempDir;

    const DOC: &str = include_str!("../docs/status.md");

    fn context(home: &TempDir) -> Context {
        Context {
            paths: Paths::for_home(home.path()),
            runner: Runner::new().with_path(home.path().join("no-commands")),
            mounts: MountTable::default(),
            now: "2026-11-26T12:00:00Z".parse().unwrap(),
            time_zone: TimeZone::UTC,
        }
    }

    fn run_line(ctx: &Context, line: &str) -> anyhow::Result<String> {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from(line.split_whitespace())?;
        let mut out = Vec::new();
        run(ctx, &cli.command, &mut out)?;
        Ok(String::from_utf8(out)?)
    }

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// The JSON block that follows the line `<!-- example: NAME -->` in
    /// docs/status.md.
    fn example(name: &str) -> Value {
        let marker = format!("<!-- example: {name} -->");
        let block = DOC
            .split_once(&marker)
            .and_then(|(_, after)| after.split_once("```json\n"))
            .and_then(|(_, rest)| rest.split_once("```"))
            .unwrap_or_else(|| panic!("docs/status.md has no {marker}"))
            .0;
        serde_json::from_str(block).unwrap()
    }

    /// Writes the state files of the examples in docs/status.md: the last
    /// scan, the usage, the history and the pending plan.
    fn write_example_state(paths: &Paths) -> Value {
        let status = example("status");
        let scan = LastScan {
            time: serde_json::from_value(status["last_scan"].clone()).unwrap(),
            reclaimable_bytes: status["reclaimable_bytes"].as_u64().unwrap(),
            suggestions: serde_json::from_value(status["suggestions"].clone()).unwrap(),
        };
        state::save_last_scan(paths, &scan).unwrap();
        let usage: Vec<UsageEntry> = serde_json::from_value(status["usage"].clone()).unwrap();
        state::save_usage(paths, &usage).unwrap();
        let mut recent: Vec<HistoryEntry> =
            serde_json::from_value(status["recent"].clone()).unwrap();
        recent.reverse();
        state::append_history(paths, &recent).unwrap();
        let pending: PendingReport = serde_json::from_value(example("pending")).unwrap();
        let plan = Plan {
            created: pending.created.unwrap(),
            entries: pending.entries,
        };
        state::save_pending(paths, &plan).unwrap();
        status
    }

    /// The free space of the example: 12.7% of the disk.
    const EXAMPLE_SPACE: DiskSpace = DiskSpace {
        free_bytes: 254_000_000_000,
        total_bytes: 2_000_000_000_000,
    };

    #[test]
    fn status_of_the_example_state_is_the_example_in_the_docs() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let mut expected = write_example_state(&ctx.paths);
        let status = build_status(&ctx, &Config::default(), EXAMPLE_SPACE).unwrap();

        // The example has a made-up group ID; status computes the real one.
        let group = &mut expected["suggestions"][1];
        assert_eq!(group["kind"], "group");
        let real_id = ItemId::for_group(
            Path::new("/home/user/tmp"),
            Class::Unknown,
            Reason::LargeUnknown,
        );
        group["id"] = Value::String(real_id.to_string());
        expected["harava_version"] = Value::String(env!("CARGO_PKG_VERSION").to_owned());
        assert_eq!(serde_json::to_value(&status).unwrap(), expected);
    }

    #[test]
    fn status_hides_kept_items_and_pause_has_priority() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        run_line(&ctx, "harava keep 1a2b3c4d5e6f7081 --days 7").unwrap();
        run_line(&ctx, "harava pause 1h").unwrap();
        let status = build_status(&ctx, &Config::default(), EXAMPLE_SPACE).unwrap();
        assert_eq!(status.state, DiskState::Paused);
        assert_eq!(status.paused_until, Some(time("2026-11-26T13:00:00Z")));
        assert_eq!(status.suggested_count, 2);
        assert_eq!(status.suggested_bytes, 8_300_000_000 + 1_200_000_000);
        assert!(status.suggestions.iter().all(|row| row.members.is_empty()));

        run_line(&ctx, "harava pause forever").unwrap();
        let status = build_status(&ctx, &Config::default(), EXAMPLE_SPACE).unwrap();
        assert_eq!(
            (status.state, status.paused_until),
            (DiskState::Paused, None)
        );
    }

    #[test]
    fn status_of_an_empty_state_has_all_fields() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let output = run_line(&ctx, "harava status").unwrap();
        let status: Status = serde_json::from_str(&output).unwrap();
        assert_eq!(status.last_scan, None);
        assert_eq!(status.reclaimable_bytes, 0);
        assert_eq!((status.pending_count, status.pending_bytes), (0, 0));
        assert!(status.suggestions.is_empty() && status.recent.is_empty());
        assert_ne!(status.state, DiskState::Paused);
    }

    #[test]
    fn disk_state_follows_the_target_and_the_reclaimable_bytes() {
        let space = |free_bytes| DiskSpace {
            free_bytes,
            total_bytes: 1000,
        };
        assert_eq!(disk_state(false, space(150), 15, 0), DiskState::Ok);
        assert_eq!(
            disk_state(false, space(149), 15, 0),
            DiskState::BelowTargetNothingSafe
        );
        assert_eq!(
            disk_state(false, space(149), 15, 1),
            DiskState::BelowTargetReclaimable
        );
        assert_eq!(disk_state(true, space(900), 15, 0), DiskState::Paused);
        let huge = DiskSpace {
            free_bytes: u64::MAX,
            total_bytes: u64::MAX,
        };
        assert_eq!(disk_state(false, huge, 90, 0), DiskState::Ok);
    }

    #[test]
    fn keep_refuses_unknown_and_group_ids_and_writes_nothing() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let error = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081").unwrap_err();
        assert!(error.to_string().contains("run harava scan"), "{error}");
        write_example_state(&ctx.paths);
        let error = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081 ffffffffffffffff").unwrap_err();
        assert!(error.to_string().contains("ffffffffffffffff"), "{error}");
        let error = run_line(&ctx, "harava keep c84d07e5a2f913b6").unwrap_err();
        assert!(error.to_string().contains("is a group"), "{error}");
        let error = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081 --days 0").unwrap_err();
        assert!(error.to_string().contains("--days"), "{error}");
        assert!(!ctx.paths.keep_file().exists());
    }

    #[test]
    fn keep_with_days_ends_and_unkeep_cancels() {
        let home = TempDir::new().unwrap();
        let mut ctx = context(&home);
        write_example_state(&ctx.paths);
        let output = run_line(
            &ctx,
            "harava keep 1a2b3c4d5e6f7081 9e8d7c6b5a4f3021 --days 7",
        )
        .unwrap();
        assert_eq!(
            output,
            "Kept /home/user/tmp/myapp-data until 2026-12-03 12:00.\n\
             Kept /home/user/tmp/myapp-logs until 2026-12-03 12:00.\n"
        );
        let keeps = state::load_keeps(&ctx.paths, ctx.now).unwrap();
        assert_eq!(keeps.len(), 2);
        assert_eq!(keeps[0].until, Some(time("2026-12-03T12:00:00Z")));

        let output = run_line(&ctx, "harava unkeep 9e8d7c6b5a4f3021").unwrap();
        assert_eq!(output, "/home/user/tmp/myapp-logs is no longer kept.\n");
        assert!(run_line(&ctx, "harava unkeep 9e8d7c6b5a4f3021").is_err());

        ctx.now = time("2026-12-03T12:00:01Z");
        assert_eq!(state::load_keeps(&ctx.paths, ctx.now).unwrap(), []);
    }

    #[test]
    fn keep_standing_makes_a_rule_and_rule_cancel_removes_it() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let group = state::load_last_scan(&ctx.paths)
            .unwrap()
            .unwrap()
            .suggestions[1]
            .subject
            .id
            .clone();
        // The member ID gives the same group as the group ID.
        let output = run_line(&ctx, "harava keep --standing 1a2b3c4d5e6f7081").unwrap();
        let real_id = ItemId::for_group(
            Path::new("/home/user/tmp"),
            Class::Unknown,
            Reason::LargeUnknown,
        );
        assert!(output.contains(real_id.as_str()), "{output}");
        let config = Config::load(&ctx.paths).unwrap();
        assert_eq!(config.standing_rules.len(), 1);
        assert_eq!(config.standing_rules[0].decision, Decision::Keep);
        run_line(&ctx, &format!("harava keep --standing {group}")).unwrap();
        assert_eq!(Config::load(&ctx.paths).unwrap().standing_rules.len(), 1);

        let status = build_status(&ctx, &config, EXAMPLE_SPACE).unwrap();
        assert_eq!(status.suggested_count, 1);

        let list: RuleReport =
            serde_json::from_str(&run_line(&ctx, "harava rule list --json").unwrap()).unwrap();
        assert_eq!(list.rules.len(), 1);
        assert!(list.keeps.is_empty());
        let error = run_line(&ctx, &format!("harava unkeep {real_id}")).unwrap_err();
        assert!(error.to_string().contains("rule cancel"), "{error}");

        let output = run_line(&ctx, &format!("harava rule cancel {real_id}")).unwrap();
        assert_eq!(
            output,
            "Cancelled the standing keep rule for /home/user/tmp.\n"
        );
        assert!(Config::load(&ctx.paths).unwrap().standing_rules.is_empty());
        assert!(run_line(&ctx, &format!("harava rule cancel {real_id}")).is_err());
    }

    #[test]
    fn rule_list_shows_rules_and_keep_decisions() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        assert_eq!(
            run_line(&ctx, "harava rule list").unwrap(),
            "No standing rules and no keep decisions.\n"
        );
        write_example_state(&ctx.paths);
        run_line(&ctx, "harava keep 6f1c2a9e0b7d4e35").unwrap();
        run_line(&ctx, "harava keep --standing c84d07e5a2f913b6").unwrap();
        let text = run_line(&ctx, "harava rule list").unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(lines[0], "Standing rules:");
        assert!(
            lines[1].contains("keep    /home/user/tmp  unknown, large_unknown"),
            "{text}"
        );
        assert_eq!(lines[2], "Keep decisions:");
        assert!(lines[3].contains("6f1c2a9e0b7d4e35  always"), "{text}");
        assert!(lines[3].ends_with("myapp-cache"), "{text}");
        let error = run_line(&ctx, "harava rule cancel 6f1c2a9e0b7d4e35").unwrap_err();
        assert!(error.to_string().contains("harava unkeep"), "{error}");
    }

    #[test]
    fn a_running_lock_stops_keep() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let _lock = RunLock::acquire(&ctx.paths).unwrap();
        let error = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081").unwrap_err();
        assert!(error.to_string().contains("another harava run is active"));
        run_line(&ctx, "harava pause 1h").unwrap();
    }

    #[test]
    fn pause_until_tomorrow_ends_at_local_midnight_and_resume_ends_it() {
        let home = TempDir::new().unwrap();
        let mut ctx = context(&home);
        ctx.time_zone = TimeZone::fixed(jiff::tz::offset(-5));
        let output = run_line(&ctx, "harava pause until-tomorrow").unwrap();
        assert_eq!(output, "Paused until 2026-11-27 00:00.\n");
        assert_eq!(
            state::load_pause(&ctx.paths, ctx.now).unwrap(),
            Some(Pause::Until(time("2026-11-27T05:00:00Z")))
        );
        assert_eq!(
            run_line(&ctx, "harava pause forever").unwrap(),
            "Paused until harava resume.\n"
        );
        run_line(&ctx, "harava resume").unwrap();
        assert_eq!(state::load_pause(&ctx.paths, ctx.now).unwrap(), None);
        run_line(&ctx, "harava resume").unwrap();
    }

    #[test]
    fn history_json_and_text_with_a_limit() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        assert_eq!(
            run_line(&ctx, "harava history").unwrap(),
            "No removals yet.\n"
        );
        write_example_state(&ctx.paths);
        let report: HistoryReport =
            serde_json::from_str(&run_line(&ctx, "harava history --json").unwrap()).unwrap();
        let expected: HistoryReport = serde_json::from_value(example("history")).unwrap();
        assert_eq!(report, expected);
        let report: HistoryReport =
            serde_json::from_str(&run_line(&ctx, "harava history --json --limit 1").unwrap())
                .unwrap();
        assert_eq!(report.entries, expected.entries[..1]);
        let text = run_line(&ctx, "harava history --limit 1").unwrap();
        assert_eq!(
            text,
            "2026-11-26 11:42   1000.0M  auto    dry run  /home/user/tmp/tmpk2j4h1x9  temporary, temp_name\n"
        );
    }

    #[test]
    fn pending_json_and_text() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let empty: PendingReport =
            serde_json::from_str(&run_line(&ctx, "harava pending --json").unwrap()).unwrap();
        assert_eq!(empty, PendingReport::new(None));
        assert!(
            run_line(&ctx, "harava pending")
                .unwrap()
                .starts_with("No pending plan.")
        );
        write_example_state(&ctx.paths);
        let report: PendingReport =
            serde_json::from_str(&run_line(&ctx, "harava pending --json").unwrap()).unwrap();
        let expected: PendingReport = serde_json::from_value(example("pending")).unwrap();
        assert_eq!(report, expected);
        let text = run_line(&ctx, "harava pending").unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "Dry run of 2026-11-26 11:42: 2 items, 17.0G would be removed."
        );
        assert_eq!(
            lines[2],
            "   16.0G  /home/user/.cache/go-build  go_cache: Go build cache is larger than its limit"
        );
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn paths_below_home_are_shown_with_a_tilde() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let inside = ctx.paths.home().join("tmp/a");
        assert_eq!(place(&ctx.paths, Some(&inside), "a"), "~/tmp/a");
        assert_eq!(place(&ctx.paths, None, "myapp-cache"), "myapp-cache");
    }

    #[test]
    fn human_bytes_uses_binary_units() {
        assert_eq!(human_bytes(0), "0B");
        assert_eq!(human_bytes(1023), "1023B");
        assert_eq!(human_bytes(1536), "1.5K");
        assert_eq!(human_bytes(17_179_869_184), "16.0G");
        assert_eq!(human_bytes(u64::MAX), "16777216.0T");
    }

    #[test]
    fn config_set_writes_the_file_and_get_reads_it() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        assert_eq!(
            run_line(&ctx, "harava config get mode").unwrap(),
            "\"dry-run\"\n"
        );
        run_line(&ctx, "harava config set mode apply").unwrap();
        assert_eq!(
            run_line(&ctx, "harava config get mode").unwrap(),
            "\"apply\"\n"
        );
        assert!(ctx.paths.config_file().exists());
        assert!(run_line(&ctx, "harava config set mode never").is_err());
        assert_eq!(
            run_line(&ctx, "harava config get mode").unwrap(),
            "\"apply\"\n"
        );
    }

    #[test]
    fn a_stub_command_fails_with_a_message() {
        let home = TempDir::new().unwrap();
        let error = run_line(&context(&home), "harava scan").unwrap_err();
        assert!(error.to_string().contains("not implemented"));
    }
}
