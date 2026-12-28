//! The bodies of the CLI commands.
//!
//! Owner: the commands area. Each command is one function that writes its
//! output to `out`, so that tests can read it. Human output is short text;
//! `--json` output follows docs/status.md.
//!
//! The commands that read, change and write state or the config (`scan`,
//! `clean`, `approve`, `remove`, `keep`, `unkeep`, `rule cancel`,
//! `config set`, `root add`, `root remove`) take the lock in `state` first.
//! `pause` and `resume` do not: they only replace or remove the pause file,
//! and a pause must also work while a long `clean` runs.
//!
//! The human output goes through [`HumanOutput`]: when the reader closed
//! the pipe, the command still finishes its removals and its state files.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, bail, ensure};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::cli::{
    ApproveArgs, CleanArgs, Command, ConfigCommand, HistoryArgs, JsonArgs, KeepArgs, PauseArgs,
    PauseFor, RemoveArgs, RootCommand, RuleCommand, UnkeepArgs,
};
use crate::config::{self as config_file, Config, Policy, Root, StandingRule};
use crate::engine::{self, Checked, Engine, Outcome, Summary};
use crate::fsops::{self, DiskSpace, MountTable};
use crate::model::{
    self, Decision, DiskState, HistoryEntry, ItemId, Mode, Plan, PlanEntry, Reason, Subject,
    Suggestion, SuggestionKind, Trigger, UsageEntry,
};
use crate::paths::Paths;
use crate::podman;
use crate::report::{
    FORMAT_VERSION, HistoryReport, NotRemoved, PendingReport, ProgressEvent, RemovalReport,
    RuleReport, Status,
};
use crate::run::Runner;
use crate::state::{self, KeepDecision, LastScan, Pause, RunLock};
use crate::stop::StopFlag;

/// The number of history entries in `recent` of `harava status`.
pub const RECENT_COUNT: usize = 10;

/// Everything that a command reads from the environment. Tests make one for
/// a temporary home directory, a fake `PATH`, an injected mount table, a
/// fake `/proc` and a fixed time.
#[derive(Debug, Clone)]
pub struct Context {
    pub paths: Paths,
    pub runner: Runner,
    pub mounts: MountTable,
    pub now: Timestamp,
    pub time_zone: TimeZone,
    /// `/proc`, for the files that live processes use.
    pub proc_root: PathBuf,
}

impl Context {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            paths: Paths::from_env()?,
            runner: Runner::new(),
            mounts: MountTable::from_proc()?,
            now: Timestamp::now(),
            time_zone: TimeZone::system(),
            proc_root: PathBuf::from("/proc"),
        })
    }

    pub fn with_stop(mut self, stop: StopFlag) -> Self {
        self.runner = self.runner.with_stop(stop);
        self
    }

    pub fn stop(&self) -> &StopFlag {
        self.runner.stop()
    }

    /// A time in the local time zone, for human output.
    fn local(&self, time: Timestamp) -> String {
        time.to_zoned_datetime(self.time_zone.clone())
            .strftime("%Y-%m-%d %H:%M")
            .to_string()
    }
}

pub fn run(ctx: &Context, command: &Command, out: &mut dyn Write) -> anyhow::Result<()> {
    run_with_io(ctx, command, out, &mut io::sink()).map(|_| ())
}

pub fn run_with_io(
    ctx: &Context,
    command: &Command,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    let out = &mut HumanOutput {
        inner: out,
        closed: false,
    };
    let err = &mut HumanOutput {
        inner: err,
        closed: false,
    };
    match command {
        Command::Scan => scan(ctx, out).map(|()| ExitCode::SUCCESS),
        Command::Clean(args) => clean(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Pending(args) => pending(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Approve(args) => approve_with_progress(ctx, args, out, err),
        Command::Remove(args) => remove_with_progress(ctx, args, out, err),
        Command::Keep(args) => keep(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Unkeep(args) => unkeep(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Rule(command) => rule(ctx, command, out).map(|()| ExitCode::SUCCESS),
        Command::Pause(args) => pause(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Resume => resume(ctx, out).map(|()| ExitCode::SUCCESS),
        Command::Status => status(ctx, out).map(|()| ExitCode::SUCCESS),
        Command::History(args) => history(ctx, args, out).map(|()| ExitCode::SUCCESS),
        Command::Config(command) => config(ctx, command, out).map(|()| ExitCode::SUCCESS),
        Command::Root(command) => root(ctx, command, out).map(|()| ExitCode::SUCCESS),
        // The parent harava holds the run lock.
        Command::InternalRemove(args) => {
            podman::internal_remove(&args.root, &args.path, args.dry_run, ctx.stop(), out)
                .map(|()| ExitCode::SUCCESS)
        }
    }
}

/// The output of a command. When the reader closed the pipe, for example
/// a menu that stopped reading during the lock screen, the output is
/// dropped and the command goes on: a removal must not stop half done.
struct HumanOutput<'a> {
    inner: &'a mut dyn Write,
    closed: bool,
}

impl Write for HumanOutput<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Ok(buf.len());
        }
        match self.inner.write(buf) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(buf.len())
            }
            other => other,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.inner.flush() {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                self.closed = true;
                Ok(())
            }
            other => other,
        }
    }
}

/// `scan`: classifies everything and saves the suggestions and the usage
/// summary. Removes nothing and does not change the pending plan.
pub fn scan(ctx: &Context, out: &mut dyn Write) -> anyhow::Result<()> {
    let lock = RunLock::acquire(&ctx.paths)?;
    let config = Config::load(&ctx.paths)?;
    let engine = Engine::new(ctx, &config, &lock)?;
    let mut scan = engine.plan();
    let usage = engine.usage(&mut scan.notes);
    save_scan(ctx, scan.suggestions.clone(), scan.plan.bytes(), &usage)?;
    writeln!(
        out,
        "Scan: {} can be removed automatically. {} suggested.",
        count_and_size(scan.plan.entries.len(), scan.plan.bytes()),
        suggested(&scan.suggestions)
    )?;
    write_notes(out, &scan.notes)
}

/// `clean [--dry-run]`: makes the plan and executes it. In mode `dry-run` or
/// with `--dry-run`, the removers only do their checks, and the plan goes
/// to `pending.json`. During a pause, it removes nothing and does not
/// change the pending plan, but `--dry-run` does: a person asks for the list.
/// It also saves the suggestions and the usage summary, as `scan` does.
pub fn clean(ctx: &Context, args: &CleanArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let lock = RunLock::acquire(&ctx.paths)?;
    let config = Config::load(&ctx.paths)?;
    let mut engine = Engine::new(ctx, &config, &lock)?;
    let scan = engine.plan();
    let mut notes = scan.notes;
    let usage = engine.usage(&mut notes);
    let planned_bytes = scan.plan.bytes();
    let planned_count = scan.plan.entries.len();

    if let Some(pause) = state::load_pause(&ctx.paths, ctx.now)?
        && !args.dry_run
    {
        save_scan(ctx, scan.suggestions, planned_bytes, &usage)?;
        let until = match pause.until() {
            Some(until) => format!("until {}", ctx.local(until)),
            None => "until harava resume".to_owned(),
        };
        writeln!(
            out,
            "The automatic removal is paused {until}: removed nothing. {} can be removed.",
            count_and_size(planned_count, planned_bytes)
        )?;
        return write_notes(out, &notes);
    }

    let dry_run = args.dry_run || config.mode == Mode::DryRun;
    let summary = if dry_run {
        engine.execute(scan.plan.entries.into_iter().map(Checked::Execute), true)
    } else {
        // The plan of a large home takes minutes. Each entry is examined
        // again with the processes, mounts and keep decisions of now.
        engine.refresh()?;
        // `pause` does not wait for the run lock, thus a pause can start
        // during the removals. A pause file that cannot be read also stops
        // them.
        let mut paused = false;
        let checked = scan.plan.entries.iter().map(|planned| {
            paused = paused || !matches!(state::load_pause(&ctx.paths, ctx.now), Ok(None));
            if paused {
                return Checked::Skip(
                    planned.clone(),
                    "the automatic removal is paused now".to_owned(),
                );
            }
            match engine.recheck_planned(planned) {
                Ok(fresh) => Checked::Execute(fresh),
                Err(why) => Checked::Skip(planned.clone(), why),
            }
        });
        engine.execute(checked, false)
    };
    let suggestions = engine::regroup(
        &scan.suggestions,
        &HashSet::new(),
        summary.suggestions.clone(),
        ctx.now,
    );
    notes.extend(summary.notes.iter().cloned());
    // The state files first: an error of the output must not stop them.
    let pending = dry_run.then(|| Plan {
        created: ctx.now,
        entries: summary.removed().map(|(entry, _)| entry.clone()).collect(),
    });
    match &pending {
        Some(plan) if !plan.entries.is_empty() => state::save_pending(&ctx.paths, plan)?,
        // A dry run that finds nothing, and a removal in mode apply, make the
        // plan of an earlier dry run old.
        _ => state::clear_pending(&ctx.paths)?,
    }
    let reclaimable = match &pending {
        Some(plan) => plan.bytes(),
        // The entries that failed are still there, and still proven.
        None => summary
            .results
            .iter()
            .filter(|result| matches!(result.outcome, Outcome::Failed(_)))
            .map(|result| result.entry.subject.bytes)
            .sum(),
    };
    let suggested_text = suggested(&suggestions);
    save_scan(ctx, suggestions, reclaimable, &usage)?;

    match &pending {
        Some(plan) => {
            write_problems(ctx, out, &summary)?;
            writeln!(
                out,
                "Dry run: {} would be removed. Nothing was removed.",
                count_and_size(plan.entries.len(), plan.bytes())
            )?;
            if !plan.entries.is_empty() {
                writeln!(out, "Examine the list with: harava pending")?;
                writeln!(
                    out,
                    "Remove these items with: harava approve --plan {}",
                    plan.id()
                )?;
            }
        }
        None => write_summary(ctx, out, &summary)?,
    }
    writeln!(out, "{suggested_text} suggested.")?;
    write_notes(out, &notes)
}

/// `approve --plan <PLAN_ID> [--only <ID>]... [--apply] [--dry-run] [--progress]`:
/// removes the entries of the pending plan, in all modes. It refuses a plan
/// with another ID, and skips each entry that changed after the plan. The
/// entries that it did not remove stay in the plan.
pub fn approve(ctx: &Context, args: &ApproveArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    approve_with_progress(ctx, args, out, &mut io::sink()).map(|_| ())
}

fn approve_with_progress(
    ctx: &Context,
    args: &ApproveArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    let lock = RunLock::acquire(&ctx.paths)?;
    let plan = state::load_pending(&ctx.paths)?
        .context("there is no pending plan: harava clean --dry-run makes one")?;
    let id = plan.id();
    ensure!(
        args.plan == id,
        "the pending plan is {id}, not {}: the list changed. \
         Examine it with harava pending, then approve its ID",
        args.plan
    );
    for id in &args.only {
        ensure!(
            plan.entries
                .iter()
                .any(|entry| entry.subject.id.as_str() == id),
            "the pending plan {} has no entry {id}",
            args.plan
        );
    }
    let selected: Vec<&PlanEntry> = plan
        .entries
        .iter()
        .filter(|entry| {
            args.only.is_empty() || args.only.iter().any(|id| entry.subject.id.as_str() == id)
        })
        .collect();
    let config = Config::load(&ctx.paths)?;
    let engine = Engine::new(ctx, &config, &lock)?;
    let summary = if ctx.stop().is_requested() {
        Summary {
            dry_run: args.dry_run,
            stopped: true,
            remaining_count: selected.len(),
            ..Summary::default()
        }
    } else {
        engine.execute_checked(
            &selected,
            args.dry_run,
            |planned| planned.subject.name.clone(),
            |planned| match engine.recheck_approved(planned) {
                // A person approved the list.
                Ok(fresh) => Checked::Execute(PlanEntry {
                    trigger: Trigger::Manual,
                    ..fresh
                }),
                Err(why) => Checked::Skip((*planned).clone(), why),
            },
            |event| {
                if args.progress {
                    write_progress(err, event);
                }
            },
        )
    };
    if !args.dry_run {
        let removed: HashSet<&ItemId> = summary
            .removed()
            .map(|(entry, _)| &entry.subject.id)
            .collect();
        let rest = Plan {
            created: plan.created,
            entries: plan
                .entries
                .iter()
                .filter(|entry| !removed.contains(&entry.subject.id))
                .cloned()
                .collect(),
        };
        if rest.entries.is_empty() {
            state::clear_pending(&ctx.paths)?;
        } else {
            state::save_pending(&ctx.paths, &rest)?;
        }
        let removed_bytes = summary
            .removed()
            .map(|(entry, _)| entry.subject.bytes)
            .sum();
        update_last_scan(
            ctx,
            &HashSet::new(),
            summary.suggestions.clone(),
            removed_bytes,
        )?;
        if args.apply && !summary.stopped {
            let mut config = Config::load(&ctx.paths)?;
            config.mode = Mode::Apply;
            config.save(&ctx.paths)?;
        }
    }
    let note = (args.apply && !summary.stopped).then(|| {
        "The mode is now apply: harava clean removes the proven items automatically.".to_owned()
    });
    if args.json {
        write_json(out, &removal_report(ctx, &summary, note))?;
        return Ok(ExitCode::SUCCESS);
    }
    write_summary(ctx, out, &summary)?;
    if let Some(note) = note {
        writeln!(out, "{note}")?;
    }
    if summary.stopped {
        write_stopped(out, summary.remaining_count)?;
        return Ok(ExitCode::from(ctx.stop().exit_code()));
    }
    Ok(ExitCode::SUCCESS)
}

/// `remove <ID>... [--standing <GROUP_ID>] [--dry-run] [--progress]`: removes
/// suggestions that a person selected, in all modes. Each item must still be
/// a suggestion (or removed automatically now) and not newer than shown.
pub fn remove(ctx: &Context, args: &RemoveArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    remove_with_progress(ctx, args, out, &mut io::sink()).map(|_| ())
}

fn remove_with_progress(
    ctx: &Context,
    args: &RemoveArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    let lock = RunLock::acquire(&ctx.paths)?;
    let scan = state::load_last_scan(&ctx.paths)?
        .context("there are no suggestions yet: run harava scan first")?;
    let mut ids: Vec<&str> = Vec::new();
    for id in &args.ids {
        if !ids.contains(&id.as_str()) {
            ids.push(id);
        }
    }
    let items = ids
        .iter()
        .map(|id| scan.item(id).cloned())
        .collect::<anyhow::Result<Vec<Suggestion>>>()?;
    if let Some(id) = args.standing.as_deref() {
        refuse_standing_rule(ctx, &scan, id, Decision::Remove)?;
    }
    for item in &items {
        refuse_without_action(ctx, item)?;
    }
    if let Some(id) = args.standing.as_deref()
        && let Some(found) = scan.find(id)
    {
        // A standing "remove" rule is for items that harava removes itself.
        for member in std::slice::from_ref(found).iter().chain(&found.members) {
            if member.kind == SuggestionKind::Item {
                refuse_without_action(ctx, member)?;
            }
        }
    }
    let rule = args
        .standing
        .as_deref()
        .map(|id| scan.standing_rule(id, Decision::Remove, ctx.now))
        .transpose()?;
    let mut note = None;
    if let Some(rule) = &rule {
        let place = ctx.paths.display(&rule.directory);
        let text = if args.dry_run {
            format!("Dry run: the standing rule for {place} is not saved.")
        } else {
            add_standing_rule(ctx, rule)?;
            format!(
                "The next clean removes old similar items in {place} ({}, {}): standing rule {}.",
                code(rule.class),
                code(rule.reason),
                rule.id
            )
        };
        if !args.json {
            writeln!(out, "{text}")?;
        }
        note = Some(text);
    }
    if items.is_empty() {
        if args.json {
            let summary = Summary {
                dry_run: args.dry_run,
                ..Summary::default()
            };
            write_json(out, &removal_report(ctx, &summary, note))?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let config = Config::load(&ctx.paths)?;
    let engine = Engine::new(ctx, &config, &lock)?;
    let summary = if ctx.stop().is_requested() {
        Summary {
            dry_run: args.dry_run,
            stopped: true,
            remaining_count: items.len(),
            ..Summary::default()
        }
    } else {
        engine.execute_checked(
            &items,
            args.dry_run,
            |item| item.subject.name.clone(),
            |item| match engine.recheck_suggestion(item) {
                Ok(entry) => Checked::Execute(entry),
                Err(why) => {
                    let action = item.action.clone().expect("refused above when missing");
                    let entry =
                        PlanEntry::manual(item.subject.clone(), action, item.class, item.reason);
                    Checked::Skip(entry, why)
                }
            },
            |event| {
                if args.progress {
                    write_progress(err, event);
                }
            },
        )
    };
    if !args.dry_run {
        let removed: HashSet<ItemId> = summary
            .removed()
            .map(|(entry, _)| entry.subject.id.clone())
            .collect();
        update_last_scan(ctx, &removed, summary.suggestions.clone(), 0)?;
    }
    if args.json {
        write_json(out, &removal_report(ctx, &summary, note))?;
        return Ok(ExitCode::SUCCESS);
    }
    write_summary(ctx, out, &summary)?;
    if summary.stopped {
        write_stopped(out, summary.remaining_count)?;
        return Ok(ExitCode::from(ctx.stop().exit_code()));
    }
    Ok(ExitCode::SUCCESS)
}

fn write_progress(err: &mut dyn Write, event: &ProgressEvent) {
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(err, "{line}");
        let _ = err.flush();
    }
}

fn write_stopped(out: &mut dyn Write, remaining_count: usize) -> anyhow::Result<()> {
    let items = if remaining_count == 1 {
        "item"
    } else {
        "items"
    };
    writeln!(out, "Stopped. {remaining_count} {items} remaining.")?;
    Ok(())
}

/// Refuses a suggestion that harava does not remove itself, with the text
/// that tells the person what to do.
fn refuse_without_action(ctx: &Context, item: &Suggestion) -> anyhow::Result<()> {
    if item.action.is_some() {
        return Ok(());
    }
    let place = place(&ctx.paths, item.subject.path.as_deref(), &item.subject.name);
    let hint = item
        .hint
        .as_deref()
        .unwrap_or("harava has no removal for it");
    if item.reason == Reason::KindNode {
        bail!(
            "harava does not remove {place}, because the kind state must stay correct. \
             Run: {hint}"
        );
    }
    bail!("harava does not remove {place}: {hint}")
}

/// Refuses a standing rule for a git repository or a worktree: a person
/// decides about each one (ADR 0002). An unknown ID gets its error from
/// [`LastScan::standing_rule`].
fn refuse_standing_rule(
    ctx: &Context,
    scan: &LastScan,
    id: &str,
    decision: Decision,
) -> anyhow::Result<()> {
    match scan.find(id) {
        Some(found) if !model::standing_rule_allowed(found.class) => {
            let place = place(
                &ctx.paths,
                found.subject.path.as_deref(),
                &found.subject.name,
            );
            bail!(
                "{place} cannot have a standing rule: a person decides about each git \
                 repository and each worktree. Use harava {} <ID> for it",
                code(decision)
            )
        }
        _ => Ok(()),
    }
}

/// Writes the suggestions, the reclaimable bytes and the usage summary of a
/// scan.
fn save_scan(
    ctx: &Context,
    suggestions: Vec<Suggestion>,
    reclaimable_bytes: u64,
    usage: &[UsageEntry],
) -> anyhow::Result<()> {
    state::save_last_scan(
        &ctx.paths,
        &LastScan {
            time: ctx.now,
            reclaimable_bytes,
            suggestions,
        },
    )?;
    state::save_usage(&ctx.paths, usage)
}

/// After `approve` or `remove`: the last scan without the removed items,
/// with the items that became suggestions, and with less reclaimable space.
fn update_last_scan(
    ctx: &Context,
    removed: &HashSet<ItemId>,
    new_suggestions: Vec<Suggestion>,
    reclaimed_bytes: u64,
) -> anyhow::Result<()> {
    let Some(mut scan) = state::load_last_scan(&ctx.paths)? else {
        return Ok(());
    };
    if removed.is_empty() && new_suggestions.is_empty() && reclaimed_bytes == 0 {
        return Ok(());
    }
    scan.suggestions = engine::regroup(&scan.suggestions, removed, new_suggestions, ctx.now);
    scan.reclaimable_bytes = scan.reclaimable_bytes.saturating_sub(reclaimed_bytes);
    state::save_last_scan(&ctx.paths, &scan)
}

/// The JSON of `approve` and `remove`. `note` is the note of the command.
fn removal_report(ctx: &Context, summary: &Summary, note: Option<String>) -> RemovalReport {
    let mut notes = Vec::from_iter(note);
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    for result in &summary.results {
        let subject = &result.entry.subject;
        let (list, why) = match &result.outcome {
            Outcome::Removed { note, .. } => {
                let place = place(&ctx.paths, subject.path.as_deref(), &subject.name);
                notes.extend(note.iter().map(|note| format!("{place}: {note}")));
                continue;
            }
            Outcome::Skipped(why) => (&mut skipped, why),
            Outcome::Failed(why) => (&mut failed, why),
        };
        list.push(NotRemoved {
            id: subject.id.clone(),
            name: subject.name.clone(),
            path: subject.path.clone(),
            why: why.clone(),
        });
    }
    notes.extend(summary.notes.iter().cloned());
    RemovalReport {
        version: FORMAT_VERSION,
        dry_run: summary.dry_run,
        stopped: summary.stopped,
        remaining_count: summary.remaining_count,
        removed_count: summary.removed().count(),
        removed_bytes: summary.removed_bytes(),
        skipped,
        failed,
        notes,
    }
}

/// One line for each entry, then the sum.
fn write_summary(ctx: &Context, out: &mut dyn Write, summary: &Summary) -> anyhow::Result<()> {
    for result in &summary.results {
        let entry = &result.entry;
        let place = place(
            &ctx.paths,
            entry.subject.path.as_deref(),
            &entry.subject.name,
        );
        match &result.outcome {
            Outcome::Removed { bytes, note } => {
                let verb = if summary.dry_run {
                    "Would remove"
                } else {
                    "Removed"
                };
                let note = note
                    .as_deref()
                    .map(|n| format!(": {n}"))
                    .unwrap_or_default();
                writeln!(out, "{verb} {place} ({}){note}", human_bytes(*bytes))?;
            }
            Outcome::Skipped(why) => writeln!(out, "Skipped {place}: {why}")?,
            Outcome::Failed(error) => writeln!(out, "Failed {place}: {error}")?,
        }
    }
    let count = summary.removed().count();
    let bytes = summary.removed_bytes();
    if summary.dry_run {
        writeln!(
            out,
            "Dry run: {} would be removed. Nothing was removed.",
            count_and_size(count, bytes)
        )?;
    } else {
        writeln!(out, "Removed {}.", count_and_size(count, bytes))?;
    }
    write_notes(out, &summary.notes)
}

/// The lines for the entries that were skipped or failed, for the dry run
/// of `clean`: `harava pending` lists the others.
fn write_problems(ctx: &Context, out: &mut dyn Write, summary: &Summary) -> anyhow::Result<()> {
    for result in &summary.results {
        let entry = &result.entry;
        let place = place(
            &ctx.paths,
            entry.subject.path.as_deref(),
            &entry.subject.name,
        );
        match &result.outcome {
            Outcome::Removed { .. } => {}
            Outcome::Skipped(why) => writeln!(out, "Skipped {place}: {why}")?,
            Outcome::Failed(error) => writeln!(out, "Failed {place}: {error}")?,
        }
    }
    Ok(())
}

fn write_notes(out: &mut dyn Write, notes: &[String]) -> anyhow::Result<()> {
    for note in notes {
        writeln!(out, "Note: {note}")?;
    }
    Ok(())
}

/// For example `3 items, 1.2G`.
fn suggested(rows: &[Suggestion]) -> String {
    let count = rows.iter().map(|row| row.member_ids().len()).sum();
    let bytes = rows.iter().map(|row| row.subject.bytes).sum();
    count_and_size(count, bytes)
}

/// `root add <PATH> [--policy <POLICY>]` and `root remove <PATH>`. They
/// change one root and keep the other entries of the config.
pub fn root(ctx: &Context, command: &RootCommand, out: &mut dyn Write) -> anyhow::Result<()> {
    match command {
        RootCommand::Add { path, policy } => root_add(ctx, path, *policy, out),
        RootCommand::Remove { path } => root_remove(ctx, path, out),
    }
}

fn root_add(ctx: &Context, text: &str, policy: Policy, out: &mut dyn Write) -> anyhow::Result<()> {
    let path = root_path(&ctx.paths, text)?;
    let canonical = fs::canonicalize(&path)
        .ok()
        .filter(|canonical| canonical.is_dir())
        .with_context(|| format!("{text} is not a directory"))?;
    // The config check compares the path as written; this one also finds
    // tool storage through a symbolic link.
    config_file::check_tool_storage(&canonical, text, &ctx.paths)?;
    let _lock = RunLock::acquire(&ctx.paths)?;
    let mut config = Config::load(&ctx.paths)?;
    let exists = config.roots.iter().any(|root| {
        let other = root_path(&ctx.paths, &root.path).ok();
        other.as_ref() == Some(&path)
            || other.and_then(|other| fs::canonicalize(other).ok()) == Some(canonical.clone())
    });
    ensure!(!exists, "{text} is a root already");
    let shown = ctx.paths.display(&path);
    config.roots.push(Root {
        path: shown.clone(),
        policy,
        build_output_age_days: None,
    });
    config.validate(&ctx.paths)?;
    config.save(&ctx.paths)?;
    writeln!(
        out,
        "Added the root {shown} with the policy {}.",
        code(policy)
    )?;
    Ok(())
}

fn root_remove(ctx: &Context, text: &str, out: &mut dyn Write) -> anyhow::Result<()> {
    let path = root_path(&ctx.paths, text)?;
    let _lock = RunLock::acquire(&ctx.paths)?;
    let mut config = Config::load(&ctx.paths)?;
    let before = config.roots.len();
    config
        .roots
        .retain(|root| root_path(&ctx.paths, &root.path).ok().as_ref() != Some(&path));
    ensure!(
        config.roots.len() < before,
        "{text} is not a root: harava config get roots shows the roots"
    );
    config.save(&ctx.paths)?;
    writeln!(
        out,
        "Removed the root {}. harava does not examine it any more.",
        ctx.paths.display(&path)
    )?;
    Ok(())
}

/// A root path with `~` expanded, with no `.` components and no end slash.
fn root_path(paths: &Paths, text: &str) -> anyhow::Result<PathBuf> {
    let expanded = paths.expand(text);
    ensure!(
        expanded.is_absolute(),
        "{text:?} is not an absolute path or a path that starts with ~/"
    );
    let mut path = PathBuf::new();
    for component in expanded.components() {
        match component {
            Component::ParentDir => bail!("{text:?} has a '..' component"),
            Component::CurDir => {}
            other => path.push(other),
        }
    }
    Ok(path)
}

/// `pending [--json]`: the plan of the last dry run.
pub fn pending(ctx: &Context, args: &JsonArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    let plan = state::load_pending(&ctx.paths)?;
    let config = Config::load(&ctx.paths)?;
    let report = PendingReport::new(plan.as_ref(), &config, &ctx.paths);
    if args.json {
        return write_json(out, &report);
    }
    let Some(plan) = plan else {
        writeln!(out, "No pending plan. harava clean --dry-run makes one.")?;
        return Ok(());
    };
    writeln!(
        out,
        "Dry run of {}: {} would be removed.",
        ctx.local(plan.created),
        count_and_size(plan.entries.len(), plan.bytes())
    )?;
    for pending in &report.entries {
        let entry = &pending.entry;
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
        writeln!(
            out,
            "Remove these items with: harava approve --plan {}",
            plan.id()
        )?;
    }
    Ok(())
}

/// `keep <ID>... [--days N]`, `keep --standing <GROUP_ID>` and
/// `keep --group <NAME> <ID>...`. An ID is a suggestion of the last scan or
/// an entry of the pending plan. A kept entry leaves the pending plan. The
/// command finds all IDs before it writes a file.
pub fn keep(ctx: &Context, args: &KeepArgs, out: &mut dyn Write) -> anyhow::Result<()> {
    ensure!(args.days != Some(0), "--days must be 1 or more");
    let _lock = RunLock::acquire(&ctx.paths)?;
    let until = args
        .days
        .map(|days| {
            ctx.now
                .checked_add(SignedDuration::from_hours(24 * i64::from(days)))
        })
        .transpose()?;
    let end = match until {
        Some(until) => format!(" until {}", ctx.local(until)),
        None => String::new(),
    };
    let mut ids: Vec<&str> = Vec::new();
    for id in &args.ids {
        if !ids.contains(&id.as_str()) {
            ids.push(id);
        }
    }
    let plan = state::load_pending(&ctx.paths)?;
    if let Some(name) = &args.group {
        let decision = group_decision(ctx, plan.as_ref(), name, &ids, until)?;
        keep_and_drop(ctx, vec![decision])?;
        writeln!(out, "Kept {name}{end}.")?;
        return Ok(());
    }

    let scan = state::load_last_scan(&ctx.paths)?;
    let no_scan = || anyhow::anyhow!("there are no suggestions yet: run harava scan first");
    if scan.is_none() && plan.is_none() {
        return Err(no_scan());
    }
    let subjects = ids
        .iter()
        .map(|id| kept_subject(plan.as_ref(), scan.as_ref(), id))
        .collect::<anyhow::Result<Vec<&Subject>>>()?;
    let rule = match args.standing.as_deref() {
        Some(id) => {
            let scan = scan.as_ref().ok_or_else(no_scan)?;
            refuse_standing_rule(ctx, scan, id, Decision::Keep)?;
            Some(scan.standing_rule(id, Decision::Keep, ctx.now)?)
        }
        None => None,
    };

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
    if subjects.is_empty() {
        return Ok(());
    }
    let decisions = subjects
        .iter()
        .map(|subject| KeepDecision {
            id: subject.id.clone(),
            name: subject.name.clone(),
            path: subject.path.clone(),
            until,
            created: ctx.now,
            members: Vec::new(),
        })
        .collect();
    keep_and_drop(ctx, decisions)?;
    for subject in &subjects {
        let place = place(&ctx.paths, subject.path.as_deref(), &subject.name);
        writeln!(out, "Kept {place}{end}.")?;
    }
    Ok(())
}

/// The item of a keep decision: an entry of the pending plan, or an item
/// suggestion of the last scan. A group ID of a suggestion is refused.
fn kept_subject<'a>(
    plan: Option<&'a Plan>,
    scan: Option<&'a LastScan>,
    id: &str,
) -> anyhow::Result<&'a Subject> {
    let planned = plan.and_then(|plan| {
        plan.entries
            .iter()
            .find(|entry| entry.subject.id.as_str() == id)
    });
    if let Some(entry) = planned {
        return Ok(&entry.subject);
    }
    match scan {
        Some(scan) if scan.find(id).is_some() => Ok(&scan.item(id)?.subject),
        _ => bail!(
            "no suggestion and no entry of the pending plan has the ID {id}: \
             harava status and harava pending list them"
        ),
    }
}

/// One keep decision for entries of the pending plan. Its path is the
/// directory of the members when they all have a path in one directory,
/// else it has no path and its name tells the place.
fn group_decision(
    ctx: &Context,
    plan: Option<&Plan>,
    name: &str,
    ids: &[&str],
    until: Option<Timestamp>,
) -> anyhow::Result<KeepDecision> {
    ensure!(!name.trim().is_empty(), "--group needs a name");
    let plan = plan.context("there is no pending plan: harava clean --dry-run makes one")?;
    let members = ids
        .iter()
        .map(|id| {
            plan.entries
                .iter()
                .find(|entry| entry.subject.id.as_str() == *id)
                .with_context(|| {
                    format!(
                        "{id} is not an entry of the pending plan: keep --group takes only \
                         entries of the pending plan, and harava pending lists them"
                    )
                })
        })
        .collect::<anyhow::Result<Vec<&PlanEntry>>>()?;
    let mut directories = members
        .iter()
        .map(|entry| entry.subject.path.as_deref().and_then(Path::parent));
    let first = directories.next().flatten();
    let path = first
        .filter(|_| directories.all(|other| other == first))
        .map(Path::to_path_buf);
    let mut member_ids: Vec<ItemId> = members
        .iter()
        .map(|entry| entry.subject.id.clone())
        .collect();
    member_ids.sort();
    Ok(KeepDecision {
        id: ItemId::for_members(&member_ids),
        name: name.to_owned(),
        path,
        until,
        created: ctx.now,
        members: member_ids,
    })
}

/// Saves the keep decisions, each in place of an older decision with the
/// same ID. Then it removes from the pending plan the kept items and the
/// entries that hold a kept item, and their bytes from the reclaimable space.
fn keep_and_drop(ctx: &Context, decisions: Vec<KeepDecision>) -> anyhow::Result<()> {
    let kept: HashSet<ItemId> = decisions
        .iter()
        .flat_map(KeepDecision::ids)
        .cloned()
        .collect();
    // The paths of the kept items. A group decision has only the directory
    // of its members, thus their paths come from the plan.
    let plan = state::load_pending(&ctx.paths)?;
    let planned = plan.iter().flat_map(|plan| &plan.entries);
    let kept_paths: Vec<PathBuf> = planned
        .filter(|entry| kept.contains(&entry.subject.id))
        .filter_map(|entry| entry.subject.path.clone())
        .chain(decisions.iter().filter_map(|keep| keep.path.clone()))
        .collect();
    let holds_kept = |entry: &PlanEntry| {
        entry.subject.path.as_deref().is_some_and(|path| {
            kept_paths
                .iter()
                .any(|kept| kept.starts_with(path) && kept != path)
        })
    };

    let mut keeps = state::load_keeps(&ctx.paths, ctx.now)?;
    keeps.retain(|keep| decisions.iter().all(|new| new.id != keep.id));
    keeps.extend(decisions);
    state::save_keeps(&ctx.paths, &keeps)?;
    let dropped = drop_from_pending(&ctx.paths, |entry| {
        kept.contains(&entry.subject.id) || holds_kept(entry)
    })?;
    update_last_scan(ctx, &HashSet::new(), Vec::new(), dropped)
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

/// `unkeep <ID>`: cancels a keep decision on one item or on a group.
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
    if removed.members.is_empty() {
        let place = place(&ctx.paths, removed.path.as_deref(), &removed.name);
        writeln!(out, "{place} is no longer kept.")?;
    } else {
        writeln!(out, "Cancelled the keep decision for {}.", removed.name)?;
    }
    Ok(())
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
        // The name of a group decision tells the number and the place.
        let shown = if keep.members.is_empty() {
            place(&ctx.paths, keep.path.as_deref(), &keep.name)
        } else {
            keep.name.clone()
        };
        writeln!(out, "  {}  {:<22}  {shown}", keep.id, end)?;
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
        harava_version: env!("HARAVA_VERSION").to_owned(),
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
/// the new config and writes it. Each command that writes the config holds
/// the lock, so that a parallel change (for example a cancelled standing
/// rule) is not lost. The pending plan loses the images that the new
/// `keep_images` keeps, so that the removal list does not show them.
pub fn config(ctx: &Context, command: &ConfigCommand, out: &mut dyn Write) -> anyhow::Result<()> {
    match command {
        ConfigCommand::Get { key } => {
            let value = Config::load(&ctx.paths)?.get(key.as_deref().unwrap_or(""))?;
            writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        }
        ConfigCommand::Set { key, value } => {
            let _lock = RunLock::acquire(&ctx.paths)?;
            let config = Config::load(&ctx.paths)?.with_value(key, value, &ctx.paths)?;
            config.save(&ctx.paths)?;
            let dropped = drop_from_pending(&ctx.paths, |entry| match &entry.action {
                model::Action::PodmanImageRm { id, names, .. } => {
                    podman::keeps_image(&config.keep_images, id, names)
                }
                _ => false,
            })?;
            update_last_scan(ctx, &HashSet::new(), Vec::new(), dropped)?;
        }
    }
    Ok(())
}

/// Removes the entries that `drop` selects from the pending plan. With no
/// entry left, it removes the plan. Returns the bytes of the removed
/// entries, which the last scan can no longer reclaim.
fn drop_from_pending(paths: &Paths, drop: impl Fn(&PlanEntry) -> bool) -> anyhow::Result<u64> {
    let Some(mut plan) = state::load_pending(paths)? else {
        return Ok(0);
    };
    let (count, bytes) = (plan.entries.len(), plan.bytes());
    plan.entries.retain(|entry| !drop(entry));
    if plan.entries.is_empty() {
        state::clear_pending(paths)?;
    } else if plan.entries.len() < count {
        state::save_pending(paths, &plan)?;
    }
    Ok(bytes - plan.bytes())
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
    use crate::model::Class;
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
            proc_root: home.path().join("no-proc"),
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
            entries: pending.entries.into_iter().map(|e| e.entry).collect(),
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
        expected["harava_version"] = Value::String(env!("HARAVA_VERSION").to_owned());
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
        let plan = fs::read(ctx.paths.pending_file()).unwrap();
        for line in [
            "harava keep 1a2b3c4d5e6f7081 ffffffffffffffff",
            "harava keep 0d9c8b7a6f5e4d3c ffffffffffffffff",
        ] {
            let error = run_line(&ctx, line).unwrap_err();
            assert!(error.to_string().contains("ffffffffffffffff"), "{error}");
        }
        assert_eq!(fs::read(ctx.paths.pending_file()).unwrap(), plan);
        let error = run_line(&ctx, "harava keep 3240e10a2d591cd1").unwrap_err();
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
        run_line(&ctx, "harava keep 1a2b3c4d5e6f7081 --days 7").unwrap();
        run_line(&ctx, "harava keep --standing 3240e10a2d591cd1").unwrap();
        let plan = plan_with_trees(&[
            ("7c1e5a3b9d2f4068", "tmpaaaaaaaa"),
            ("8d2f6b4c0e3a5179", "tmpbbbbbbbb"),
        ]);
        state::save_pending(&ctx.paths, &plan).unwrap();
        let group = [
            "keep",
            "--group",
            "2 items in ~/tmp",
            "7c1e5a3b9d2f4068",
            "8d2f6b4c0e3a5179",
        ];
        run_args(&ctx, &group).unwrap();
        let report: RuleReport =
            serde_json::from_str(&run_line(&ctx, "harava rule list --json").unwrap()).unwrap();
        let expected: RuleReport = serde_json::from_value(example("rules")).unwrap();
        assert_eq!(report, expected);
        let text = run_line(&ctx, "harava rule list").unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 6, "{text}");
        assert_eq!(lines[0], "Standing rules:");
        assert!(
            lines[1].contains("keep    /home/user/tmp  unknown, large_unknown"),
            "{text}"
        );
        assert_eq!(lines[2], "Keep decisions:");
        assert!(lines[3].contains("6f1c2a9e0b7d4e35  always"), "{text}");
        assert!(lines[3].ends_with("myapp-cache"), "{text}");
        assert!(
            lines[4].contains("until 2026-12-03 12:00  /home/user/tmp/myapp-data"),
            "{text}"
        );
        assert_eq!(
            lines[5],
            "  2ea8624bb49adc60  always                  2 items in ~/tmp"
        );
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
        assert_eq!(
            empty,
            PendingReport::new(None, &Config::default(), &ctx.paths)
        );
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
            lines[1],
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
        let _other_run = RunLock::acquire(&ctx.paths).unwrap();
        let error = run_line(&ctx, "harava config set mode dry-run").unwrap_err();
        assert!(error.to_string().contains("another harava run is active"));
    }

    /// The plan of the example in docs/status.md, and an image entry for
    /// each list of names. The image with no names is dangling.
    fn plan_with_images(images: &[&[&str]]) -> Plan {
        let pending: PendingReport = serde_json::from_value(example("pending")).unwrap();
        let mut entries: Vec<PlanEntry> = pending.entries.into_iter().map(|e| e.entry).collect();
        for (index, names) in images.iter().enumerate() {
            let mut entry = entries[0].clone();
            entry.subject.id = ItemId::from(format!("image{index}").as_str());
            entry.action = model::Action::PodmanImageRm {
                id: image_id(index),
                names: names.iter().map(|name| name.to_string()).collect(),
                repo_digests: Vec::new(),
            };
            entries.push(entry);
        }
        Plan {
            created: pending.created.unwrap(),
            entries,
        }
    }

    fn image_id(index: usize) -> String {
        format!("{index}{}", "a".repeat(63))
    }

    fn pending_ids(paths: &Paths) -> Option<Vec<String>> {
        state::load_pending(paths).unwrap().map(|plan| {
            plan.entries
                .iter()
                .map(|entry| entry.subject.id.to_string())
                .collect()
        })
    }

    #[test]
    fn config_set_removes_the_kept_images_from_the_pending_plan() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let reclaimable = || {
            build_status(&ctx, &Config::default(), EXAMPLE_SPACE)
                .unwrap()
                .reclaimable_bytes
        };
        let before = reclaimable();
        let plan = plan_with_images(&[&["docker.io/library/ubuntu:26.04"], &[]]);
        let image_bytes = plan.entries[2].subject.bytes;
        state::save_pending(&ctx.paths, &plan).unwrap();

        run_line(&ctx, r#"harava config set keep_images ["fedora:44"]"#).unwrap();
        assert_eq!(
            state::load_pending(&ctx.paths).unwrap(),
            Some(plan),
            "a rule that keeps no image of the plan does not change it"
        );

        assert_eq!(reclaimable(), before);

        run_line(&ctx, r#"harava config set keep_images ["ubuntu:26.04"]"#).unwrap();
        assert_eq!(pending_ids(&ctx.paths).unwrap()[2..], ["image1".to_owned()]);
        assert_eq!(reclaimable(), before - image_bytes);

        let line = format!(r#"harava config set keep_images ["{}"]"#, image_id(1));
        run_line(&ctx, &line).unwrap();
        assert_eq!(
            pending_ids(&ctx.paths).unwrap().len(),
            2,
            "the ID keeps the dangling image"
        );
    }

    #[test]
    fn config_set_removes_the_pending_plan_when_the_plan_has_only_kept_images() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let mut plan = plan_with_images(&[&["docker.io/library/ubuntu:26.04"]]);
        plan.entries.drain(..2);
        state::save_pending(&ctx.paths, &plan).unwrap();
        run_line(&ctx, r#"harava config set keep_images ["ubuntu"]"#).unwrap();
        assert_eq!(pending_ids(&ctx.paths), None);
    }

    #[test]
    fn root_add_and_remove_change_one_root_and_refuse_tool_storage() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        for dir in ["src/new", ".cache/go-build", "go/pkg/mod"] {
            fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        assert_eq!(
            run_line(&ctx, "harava root add ~/src/new").unwrap(),
            "Added the root ~/src/new with the policy suggest-only.\n"
        );
        let config = Config::load(&ctx.paths).unwrap();
        assert_eq!(config.roots.len(), 2);
        assert_eq!(config.roots[0], Config::default().roots[0]);
        assert_eq!(config.roots[1].path, "~/src/new");
        assert_eq!(config.roots[1].policy, Policy::SuggestOnly);

        let absolute = home.path().join("src/./new/");
        for (line, message) in [
            (
                format!("harava root add {}", absolute.display()),
                "is a root already",
            ),
            (
                "harava root add ~/.cache".into(),
                "contains ~/.cache/go-build",
            ),
            ("harava root add ~/go".into(), "contains ~/go/pkg/mod"),
            (
                "harava root add ~/.cache/go-build".into(),
                "is in ~/.cache/go-build",
            ),
            ("harava root add ~/missing".into(), "is not a directory"),
            ("harava root add src/new".into(), "not an absolute path"),
            ("harava root add ~/src/../src/new".into(), "'..'"),
        ] {
            let error = run_line(&ctx, &line).unwrap_err();
            assert!(error.to_string().contains(message), "{line}: {error}");
        }
        assert_eq!(Config::load(&ctx.paths).unwrap().roots.len(), 2);

        let output = run_line(
            &ctx,
            &format!(
                "harava root remove {}",
                home.path().join("src/new").display()
            ),
        )
        .unwrap();
        assert_eq!(
            output,
            "Removed the root ~/src/new. harava does not examine it any more.\n"
        );
        assert_eq!(
            Config::load(&ctx.paths).unwrap().roots,
            Config::default().roots
        );
        let error = run_line(&ctx, "harava root remove ~/src/new").unwrap_err();
        assert!(error.to_string().contains("is not a root"), "{error}");

        run_line(&ctx, "harava root add ~/src/new/ --policy build-output").unwrap();
        let config = Config::load(&ctx.paths).unwrap();
        assert_eq!(config.roots[1].policy, Policy::BuildOutput);
        run_line(&ctx, "harava root remove ~/src/new").unwrap();
        run_line(&ctx, "harava root remove ~/tmp").unwrap();
        assert!(Config::load(&ctx.paths).unwrap().roots.is_empty());
    }

    #[test]
    fn approve_needs_a_pending_plan_and_its_id() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        let error = run_line(&ctx, "harava approve --plan 0123456789abcdef").unwrap_err();
        assert!(error.to_string().contains("no pending plan"), "{error}");
        write_example_state(&ctx.paths);
        let error = run_line(&ctx, "harava approve --plan 0123456789abcdef").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("the pending plan is 8fd055ce95870d21, not 0123456789abcdef"),
            "{error}"
        );
        assert!(ctx.paths.pending_file().exists());
    }

    /// Runs a command with these arguments. An argument can have spaces.
    fn run_args(ctx: &Context, args: &[&str]) -> anyhow::Result<String> {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from(std::iter::once("harava").chain(args.to_vec()))?;
        let mut out = Vec::new();
        run(ctx, &cli.command, &mut out)?;
        Ok(String::from_utf8(out)?)
    }

    /// The plan of the example in docs/status.md, and a tree entry in
    /// `/home/user/tmp` for each `(ID, name)`.
    fn plan_with_trees(trees: &[(&str, &str)]) -> Plan {
        let mut plan = plan_with_images(&[]);
        for (id, name) in trees {
            let mut entry = plan.entries[1].clone();
            let path = PathBuf::from(format!("/home/user/tmp/{name}"));
            entry.subject.id = ItemId::from(*id);
            entry.subject.name = (*name).to_owned();
            entry.subject.path = Some(path.clone());
            entry.action = model::Action::RemoveTree {
                path,
                root: "/home/user/tmp".into(),
            };
            plan.entries.push(entry);
        }
        plan
    }

    #[test]
    fn keep_of_a_plan_entry_writes_the_decision_and_leaves_the_plan() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let before = state::load_pending(&ctx.paths).unwrap().unwrap();
        let status = || build_status(&ctx, &Config::default(), EXAMPLE_SPACE).unwrap();
        assert_eq!(status().reclaimable_bytes, before.bytes());

        let output = run_line(&ctx, "harava keep 0d9c8b7a6f5e4d3c").unwrap();
        assert_eq!(output, "Kept /home/user/tmp/tmpk2j4h1x9.\n");
        let keeps = state::load_keeps(&ctx.paths, ctx.now).unwrap();
        assert_eq!(keeps.len(), 1);
        assert_eq!(keeps[0].id.as_str(), "0d9c8b7a6f5e4d3c");
        assert_eq!(
            keeps[0].path.as_deref(),
            Some(Path::new("/home/user/tmp/tmpk2j4h1x9"))
        );
        assert_eq!((keeps[0].until, keeps[0].members.len()), (None, 0));
        let rest = state::load_pending(&ctx.paths)
            .unwrap()
            .expect("one entry stays");
        assert_eq!(pending_ids(&ctx.paths).unwrap(), ["5b4a39281706f5e4"]);
        assert_ne!(rest.id(), before.id());
        assert_eq!(rest.created, before.created);
        assert_eq!(status().reclaimable_bytes, rest.bytes());

        let output = run_line(&ctx, "harava keep 5b4a39281706f5e4 --days 7").unwrap();
        assert_eq!(
            output,
            "Kept /home/user/.cache/go-build until 2026-12-03 12:00.\n"
        );
        assert_eq!(pending_ids(&ctx.paths), None, "no entry stays");
        assert_eq!(status().reclaimable_bytes, 0);
        let keeps = state::load_keeps(&ctx.paths, ctx.now).unwrap();
        assert_eq!(keeps[1].until, Some(time("2026-12-03T12:00:00Z")));
    }

    #[test]
    fn keep_of_a_nested_entry_also_takes_its_parent_out_of_the_plan() {
        for group in [false, true] {
            let home = TempDir::new().unwrap();
            let ctx = context(&home);
            write_example_state(&ctx.paths);
            let plan = plan_with_trees(&[
                ("7c1e5a3b9d2f4068", "feature-x"),
                ("8d2f6b4c0e3a5179", "feature-x/target"),
                ("9e0a1b2c3d4e5f60", "feature-xy"),
                ("a1b2c3d4e5f60718", "feature"),
            ]);
            state::save_pending(&ctx.paths, &plan).unwrap();
            let reclaimable = || {
                build_status(&ctx, &Config::default(), EXAMPLE_SPACE)
                    .unwrap()
                    .reclaimable_bytes
            };
            let before = reclaimable();
            let args: &[&str] = if group {
                &["keep", "--group", "target", "8d2f6b4c0e3a5179"]
            } else {
                &["keep", "8d2f6b4c0e3a5179"]
            };
            run_args(&ctx, args).unwrap();
            assert_eq!(
                pending_ids(&ctx.paths).unwrap(),
                [
                    "5b4a39281706f5e4",
                    "0d9c8b7a6f5e4d3c",
                    "9e0a1b2c3d4e5f60",
                    "a1b2c3d4e5f60718"
                ],
                "group: {group}"
            );
            let dropped = plan.entries[2].subject.bytes + plan.entries[3].subject.bytes;
            assert_eq!(reclaimable(), before - dropped, "group: {group}");
            assert_eq!(state::load_keeps(&ctx.paths, ctx.now).unwrap().len(), 1);
        }
    }

    #[test]
    fn keep_works_with_a_plan_and_no_last_scan() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        fs::remove_file(ctx.paths.suggestions_file()).unwrap();
        run_line(&ctx, "harava keep 0d9c8b7a6f5e4d3c").unwrap();
        assert_eq!(pending_ids(&ctx.paths).unwrap(), ["5b4a39281706f5e4"]);
        let error = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081").unwrap_err();
        assert!(
            error.to_string().contains("no entry of the pending plan"),
            "{error}"
        );
        let error = run_line(&ctx, "harava keep --standing 3240e10a2d591cd1").unwrap_err();
        assert!(error.to_string().contains("run harava scan"), "{error}");
        assert_eq!(state::load_keeps(&ctx.paths, ctx.now).unwrap().len(), 1);
    }

    #[test]
    fn an_id_in_the_plan_and_in_the_suggestions_gets_one_decision() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let plan = plan_with_trees(&[("1a2b3c4d5e6f7081", "myapp-data")]);
        state::save_pending(&ctx.paths, &plan).unwrap();
        let output = run_line(&ctx, "harava keep 1a2b3c4d5e6f7081 1a2b3c4d5e6f7081").unwrap();
        assert_eq!(output, "Kept /home/user/tmp/myapp-data.\n");
        assert_eq!(state::load_keeps(&ctx.paths, ctx.now).unwrap().len(), 1);
        assert_eq!(
            pending_ids(&ctx.paths).unwrap(),
            ["5b4a39281706f5e4", "0d9c8b7a6f5e4d3c"]
        );
    }

    #[test]
    fn keep_group_writes_one_decision_with_the_members_and_unkeep_cancels_it() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let plan = plan_with_trees(&[
            ("8d2f6b4c0e3a5179", "tmpbbbbbbbb"),
            ("7c1e5a3b9d2f4068", "tmpaaaaaaaa"),
        ]);
        state::save_pending(&ctx.paths, &plan).unwrap();
        let saved = fs::read(ctx.paths.pending_file()).unwrap();
        let name = "2 items in ~/tmp";

        // A suggestion, a group of suggestions and an unknown ID.
        for id in ["1a2b3c4d5e6f7081", "3240e10a2d591cd1", "ffffffffffffffff"] {
            let args = ["keep", "--group", name, "7c1e5a3b9d2f4068", id];
            let error = run_args(&ctx, &args).unwrap_err();
            let expected = format!("{id} is not an entry of the pending plan");
            assert!(error.to_string().contains(&expected), "{error}");
        }
        assert!(!ctx.paths.keep_file().exists());
        assert_eq!(fs::read(ctx.paths.pending_file()).unwrap(), saved);

        let args = [
            "keep",
            "--group",
            name,
            "8d2f6b4c0e3a5179",
            "7c1e5a3b9d2f4068",
        ];
        assert_eq!(run_args(&ctx, &args).unwrap(), "Kept 2 items in ~/tmp.\n");
        let members = vec![
            ItemId::from("7c1e5a3b9d2f4068"),
            ItemId::from("8d2f6b4c0e3a5179"),
        ];
        let group = ItemId::for_members(&members);
        assert_eq!(
            state::load_keeps(&ctx.paths, ctx.now).unwrap(),
            [KeepDecision {
                id: group.clone(),
                name: name.to_owned(),
                path: Some(PathBuf::from("/home/user/tmp")),
                until: None,
                created: ctx.now,
                members: members.clone(),
            }]
        );
        assert_eq!(
            pending_ids(&ctx.paths).unwrap(),
            ["5b4a39281706f5e4", "0d9c8b7a6f5e4d3c"]
        );

        let report: Value =
            serde_json::from_str(&run_line(&ctx, "harava rule list --json").unwrap()).unwrap();
        assert_eq!(
            report["keeps"][0]["members"],
            serde_json::json!(["7c1e5a3b9d2f4068", "8d2f6b4c0e3a5179"])
        );
        let text = run_line(&ctx, "harava rule list").unwrap();
        assert!(
            text.ends_with(&format!("  {group}  always                  {name}\n")),
            "{text}"
        );

        let output = run_line(&ctx, &format!("harava unkeep {group}")).unwrap();
        assert_eq!(output, format!("Cancelled the keep decision for {name}.\n"));
        assert_eq!(state::load_keeps(&ctx.paths, ctx.now).unwrap(), []);
    }

    #[test]
    fn a_group_in_two_directories_has_no_path_and_a_group_needs_a_plan() {
        let home = TempDir::new().unwrap();
        let ctx = context(&home);
        write_example_state(&ctx.paths);
        let args = [
            "keep",
            "--group",
            "two",
            "0d9c8b7a6f5e4d3c",
            "5b4a39281706f5e4",
        ];
        run_args(&ctx, &args).unwrap();
        let keeps = state::load_keeps(&ctx.paths, ctx.now).unwrap();
        assert_eq!((keeps.len(), keeps[0].path.as_deref()), (1, None));
        assert_eq!(pending_ids(&ctx.paths), None);
        let error = run_args(&ctx, &args).unwrap_err();
        assert!(error.to_string().contains("no pending plan"), "{error}");
        let error = run_args(&ctx, &["keep", "--group", " ", "0d9c8b7a6f5e4d3c"]).unwrap_err();
        assert!(
            error.to_string().contains("--group needs a name"),
            "{error}"
        );
    }
}
