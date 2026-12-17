use std::process::ExitCode;

use clap::Parser;
use ledger::cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if cli.json {
                println!("{}", serde_json::json!({ "error": format!("{err:#}") }));
            } else {
                eprintln!("ledger: {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> anyhow::Result<()> {
    let out = cli.run()?;
    if cli.json {
        println!("{}", out.json);
    } else if !out.human.is_empty() {
        println!("{}", out.human);
    }
    Ok(())
}
