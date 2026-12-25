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
- Existing tests are fixed points: changing or deleting a line inside a
  `#[cfg(test)]` module or a `#[test]` function fails the `tests-touched`
  gate, like editing a file in `tests/`. Add new tests instead; if an
  existing one is wrong, say so in your report.
- Code that slices a `&str` by byte index (`&s[i..]`, `s[..n]`) panics when
  the index falls inside a multi-byte character. Prefer `char_indices`,
  `strip_prefix` or `s.get(..)`, and give such code a test with non-ASCII
  input (`é`, `日本`, an emoji), not ASCII only.
