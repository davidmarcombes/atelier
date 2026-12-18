use std::process::ExitCode;

use clap::Parser;
use cliout::Format;
use issues::cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = cli.format.resolve();
    match cli.run() {
        Ok(out) => {
            match format {
                Format::Json => println!("{}", out.json),
                Format::Human if !out.human.is_empty() => println!("{}", out.human),
                Format::Human => {}
                Format::Compact => print!("{}", out.compact),
            }
            ExitCode::from(out.exit)
        }
        Err(err) => {
            match format {
                Format::Json => {
                    let doc = serde_json::json!({
                        "error": { "kind": err.kind(), "message": err.to_string(), "exit": err.exit_code() }
                    });
                    println!("{doc}");
                }
                Format::Human => eprintln!("issues: {err}"),
                Format::Compact => {
                    eprintln!("{}", cliout::error_line(err.kind(), &err.to_string()));
                }
            }
            ExitCode::from(err.exit_code())
        }
    }
}
