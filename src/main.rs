use std::io::Write;
use std::process::ExitCode;

use clap::Parser;
use harava::cli::Cli;
use harava::commands::{self, Context};
use harava::stop::StopFlag;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let stop = StopFlag::install_signals();
    let result = Context::from_env().and_then(|ctx| {
        let ctx = ctx.with_stop(stop);
        commands::run_with_io(
            &ctx,
            &cli.command,
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        )
    });
    match result {
        Ok(code) => code,
        Err(error) => {
            // `eprintln!` panics when standard error is closed.
            let _ = writeln!(std::io::stderr(), "harava: {error:#}");
            ExitCode::FAILURE
        }
    }
}
