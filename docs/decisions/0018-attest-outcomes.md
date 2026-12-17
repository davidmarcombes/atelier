# 0018. Attest outcomes: pass, fail, skip, error

- Status: Accepted
- Date: 2026-12-17

## Context
With only pass and fail, a check that couldn't run (missing tool, crash, timeout) is indistinguishable from a candidate that failed it.

## Decision
`attest.outcome` is `pass` | `fail` | `skip` | `error`. `skip` means deliberately not run; `error` means the check itself broke and says nothing about the candidate. Finer detail goes in `meta`. Added to v1 in place (no events written yet).

## Consequences
`status` can tell green, red and unknown apart. Consumers must not treat `error` as `fail`.
