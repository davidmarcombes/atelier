use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use viewer::{Config, DEFAULT_PORT, LiveMode};

/// Local web UI for the atelier workshop (ledger, issues).
#[derive(Debug, Parser)]
#[command(name = "atelier-view", version)]
struct Args {
    /// Repository to show (any directory inside it). Default: current directory.
    #[arg(long, value_name = "PATH")]
    repo: Option<PathBuf>,
    /// Port on 127.0.0.1.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// Poll for changes every N seconds instead of watching files.
    #[arg(long, value_name = "SECS")]
    poll: Option<u64>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let repo = match args.repo {
        Some(r) => r,
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("atelier-view: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let live = args.poll.map_or(LiveMode::Watch, |s| {
        LiveMode::Poll(Duration::from_secs(s.max(1)))
    });
    let config = Config {
        repo,
        port: args.port,
        git_bug: None,
        live,
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("atelier-view: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(viewer::run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("atelier-view: {e}");
            ExitCode::FAILURE
        }
    }
}
