//! A gate command for the tests (crates/gates/tests/run.rs and atelier's
//! end-to-end test). Not shipped. `fake_gate <mode> [arg]`:
//!
//! - `pass`: print a line, exit 0;
//! - `fail <code>`: print a line, exit `<code>`;
//! - `sleep <secs>`: sleep, then exit 0;
//! - `spawn-sleep <marker>`: start a child that writes `<marker>` after 3 s,
//!   then sleep 60 s (a timeout must kill both);
//! - `print <bytes>`: print that many bytes;
//! - `env <VAR>`: print `VAR=<value>` or `VAR unset`;
//! - `cat <path>`: print a file.

use std::io::Write as _;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    match arg(0).as_str() {
        "pass" => println!("fake gate: ok"),
        "fail" => {
            println!("fake gate: failing");
            eprintln!("fake gate: error on stderr");
            std::process::exit(arg(1).parse().unwrap_or(1));
        }
        "sleep" => std::thread::sleep(Duration::from_secs(arg(1).parse().unwrap_or(1))),
        "spawn-sleep" => {
            let me = std::env::current_exe().unwrap_or_default();
            let _child = std::process::Command::new(me)
                .args(["touch-later", &arg(1)])
                .spawn();
            println!("fake gate: spawned a child");
            std::thread::sleep(Duration::from_secs(60));
        }
        "touch-later" => {
            std::thread::sleep(Duration::from_secs(3));
            let _ = std::fs::write(arg(1), "still alive\n");
        }
        "print" => {
            let n: usize = arg(1).parse().unwrap_or(0);
            let line =
                b"0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz\n";
            let mut out = std::io::stdout().lock();
            let mut left = n;
            while left > 0 {
                let k = left.min(line.len());
                let _ = out.write_all(&line[..k]);
                left -= k;
            }
        }
        "env" => {
            let name = arg(1);
            match std::env::var(&name) {
                Ok(v) => println!("{name}={v}"),
                Err(_) => println!("{name} unset"),
            }
        }
        "cat" => {
            let text = std::fs::read_to_string(arg(1)).unwrap_or_else(|e| format!("cat: {e}\n"));
            print!("{text}");
        }
        other => {
            eprintln!("fake_gate: unknown mode {other:?}");
            std::process::exit(2);
        }
    }
}
