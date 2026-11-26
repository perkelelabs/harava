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
            eprintln!("harava: {error:#}");
            ExitCode::FAILURE
        }
    }
}
