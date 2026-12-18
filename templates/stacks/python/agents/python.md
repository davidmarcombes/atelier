# Python in {{ project }}

- The project is managed with uv. Python, uv and ruff versions come from
  `mise.toml`.
- Run code and tools with `uv run …` so the project environment is used.
  Never `pip install` into it.
- Add a dependency with `uv add <pkg>` (`uv add --dev <pkg>` for tools), and
  say why in your report.
- Format and lint with `ruff format` and `ruff check --fix`. Type-check with
  `uv run --with mypy mypy .`.
- Type hints on every public function. No bare `except:`.
- Tests use pytest, in `tests/`. Run them with `uv run --with pytest pytest`.
