# Node.js in {{ project }}

- Node and npm versions come from `mise.toml`. Use npm, not another package
  manager.
- Add a dependency with `npm install <pkg>` (`--save-dev` for tools), and say
  why in your report. Commit `package-lock.json` with it.
- Scripts live in `package.json` (`lint`, `test`, and `build` if needed). The
  gates run `npm run lint --if-present` and `npm test`.
- For TypeScript, keep `tsc --noEmit` clean; avoid `any`.
- `npm init -y` writes a placeholder `test` script that always fails. Replace
  it with a real test command early.
