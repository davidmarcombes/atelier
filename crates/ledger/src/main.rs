use std::process::ExitCode;

use clap::Parser;
use cliout::Format;
use ledger::cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = cli.format.resolve();
    match cli.run() {
        Ok(out) => {
            match format {
                Format::Json => println!("{}", out.json),
                Format::Human => {
                    for w in &out.warnings {
                        eprintln!("ledger: warning: {}", w.message);
                    }
                    if !out.human.is_empty() {
                        println!("{}", out.human);
                    }
                }
                Format::Compact => {
                    for w in &out.warnings {
                        eprintln!("{}", cliout::warning_line(w.class, &w.message));
                    }
                    print!("{}", out.compact);
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            match format {
                Format::Json => println!(
                    "{}",
                    serde_json::json!({ "error": { "kind": err.kind(), "message": err.to_string() } })
                ),
                Format::Human => eprintln!("ledger: {err}"),
                Format::Compact => {
                    eprintln!("{}", cliout::error_line(err.kind(), &err.to_string()));
                }
            }
            ExitCode::FAILURE
        }
    }
}
