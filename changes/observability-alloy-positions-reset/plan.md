# Plan — `observability-alloy-positions-reset`

## Problem

On repeated `it-oracle.sh` runs within the same calendar day (such as the post-merge `main` push run `47256037974` following PR #120), `reset_schema()` deletes `/var/log/saltation/app*.log` and `/var/log/saltation/core/app*.log` while leaving Alloy's persisted byte offsets in `${project}_alloydata` (`/var/lib/alloy/data/loki.source.file.*/positions.yml`). When `bank-core` restarts and writes the same-sized startup log (702 bytes) into a recreated `app.YYYY-MM-DD.log`, Alloy seeks directly to the stale offset (`Offset: 702`) without detecting truncation and ships zero lines to Loki, causing `observability: bank-core logs not found in Loki`.

## Scope

- `scripts/dev/it-oracle.sh`
- `changes/observability-alloy-positions-reset/**`

## Implementation

1. In `scripts/dev/it-oracle.sh` (`reset_schema`), immediately after pruning `/var/log/saltation/app*.log` and `/var/log/saltation/core/app*.log` from `${project}_applogs`, also remove `/var/lib/alloy/data/loki.source.file.*/positions.yml` from `${project}_alloydata` (if the volume exists).

## Constraints

- Zero new code comments (`comment-ratchet`).
- No changes to compose volumes, budgets, or product code.

## Verification

- `python3 scripts/repo.py status --change observability-alloy-positions-reset`
- `python3 scripts/oracle_pr_route.py --local-change observability-alloy-positions-reset`
- `python3 scripts/repo.py verify --change observability-alloy-positions-reset --full` (26/26 checks, plus back-to-back `observability` repeatability check)
- Independent read-only review recorded in `changes/observability-alloy-positions-reset/review.md`.
