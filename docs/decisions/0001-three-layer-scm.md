# 0001. Three-layer source control: trial, ledger, code store

- Status: Accepted
- Date: 2026-12-17

## Context
AI agents produce many throwaway attempts. Git history should hold only deliberate states, but we still want to remember what was tried, how, and why something was kept.

## Decision
Three layers: (1) a **trial layer** of jj workspaces colocated with git, where agents thrash and roll back cheaply; (2) a **factory ledger** (`ledger` CLI) recording facts about candidates; (3) the **code store**, git driven via jj, where only clean, intentionally promoted states land. `ledger` is the first crate.

## Consequences
Agents need jj discipline (`agents/jj.md`). Provenance lives outside commit history, so `ledger why` is the way to answer "where did this come from". All three layers share one git object store.
