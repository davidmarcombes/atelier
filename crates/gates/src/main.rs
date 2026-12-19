use std::process::ExitCode;

use clap::Parser;
use gates::cli::{Cli, finish};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = cli.format.resolve();
    // Progress goes to stderr, so stdout holds only the result document.
    let code = finish(cli.run(&|line| eprintln!("gates: {line}")), format);
    ExitCode::from(code)
}
