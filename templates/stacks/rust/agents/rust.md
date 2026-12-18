# Rust in {{ project }}

- The toolchain is pinned in `rust-toolchain.toml`; rustup installs it on
  first use. Don't change it in passing.
- `cargo fmt` before running the gates. Default rustfmt settings.
- Clippy must be clean with `-D warnings`. Fix the code; an `#[allow]` needs a
  comment saying why, on the narrowest item.
- No `unwrap`/`expect` outside tests; propagate errors with `?`.
- Use `Path`/`PathBuf` and `join` for paths, never string concatenation.
- Add a dependency with `cargo add`, and say why in your report. Prefer what's
  already in `Cargo.toml`.
- Tests: unit tests next to the code (`#[cfg(test)] mod tests`), integration
  tests in `tests/`.
