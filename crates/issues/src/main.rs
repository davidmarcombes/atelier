use std::process::ExitCode;

use clap::Parser;
use issues::cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.run() {
        Ok(out) => {
            if cli.json {
                println!("{}", out.json);
            } else if !out.human.is_empty() {
                println!("{}", out.human);
            }
            ExitCode::from(out.exit)
        }
        Err(err) => {
            if cli.json {
                let doc = serde_json::json!({
                    "error": { "kind": err.kind(), "message": err.to_string(), "exit": err.exit_code() }
                });
                println!("{doc}");
            } else {
                eprintln!("issues: {err}");
            }
            ExitCode::from(err.exit_code())
        }
    }
}
