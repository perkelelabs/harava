//! The bodies of the CLI commands.
//!
//! Owner: the commands area. Each command is one function that writes its
//! output to `out`, so that tests can read it. The commands that change state
//! (`scan`, `clean`, `approve`, `remove`, `keep`, `unkeep`, `rule`, `pause`,
//! `resume`) take the lock in `state` first.

use std::io::Write;

use anyhow::bail;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::cli::{
    ApproveArgs, CleanArgs, Command, ConfigCommand, HistoryArgs, JsonArgs, KeepArgs, PauseArgs,
    RemoveArgs, RuleCommand, UnkeepArgs,
};
use crate::config::Config;
use crate::fsops::MountTable;
use crate::paths::Paths;
use crate::run::Runner;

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

pub fn pending(_ctx: &Context, _args: &JsonArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("pending")
}

pub fn approve(_ctx: &Context, _args: &ApproveArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("approve")
}

pub fn remove(_ctx: &Context, _args: &RemoveArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("remove")
}

pub fn keep(_ctx: &Context, _args: &KeepArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("keep")
}

pub fn unkeep(_ctx: &Context, _args: &UnkeepArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("unkeep")
}

pub fn rule(_ctx: &Context, _command: &RuleCommand, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("rule")
}

pub fn pause(_ctx: &Context, _args: &PauseArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("pause")
}

pub fn resume(_ctx: &Context, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("resume")
}

pub fn status(_ctx: &Context, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("status")
}

pub fn history(_ctx: &Context, _args: &HistoryArgs, _out: &mut dyn Write) -> anyhow::Result<()> {
    not_implemented("history")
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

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
