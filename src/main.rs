use std::io::Write;
use std::process::ExitCode;

use clap::Parser;
use harava::cli::Cli;
use harava::commands::{self, Context};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = Context::from_env()
        .and_then(|ctx| commands::run(&ctx, &cli.command, &mut std::io::stdout().lock()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // `eprintln!` panics when standard error is closed.
            let _ = writeln!(std::io::stderr(), "harava: {error:#}");
            ExitCode::FAILURE
        }
    }
}
