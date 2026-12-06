# Implementation Plan

## Summary
Refresh active documentation (`README.md`, `README.ko.md`, `spec.md`, `generator/README.md`, `loadtest/README.md`) to match the merged MLOps simplifications (`#137`, `#138`, `#139`):
- Single-process `bank` (`:8080` API, `:9100` metrics, in-process `bank-service -> CoreOps -> bank-core`, 5-package Cargo workspace including `saltation-ids`, no `:8082` RPC or `bank-core` container).
- Classic-only downstream stack (`classic.yml` + `security.yml`; `rust-platform.yml` / Iggy / RustFS / Lakekeeper / Sail retired).
- Simplified `generator/` (single-writer fresh-run model, `run-backfill` / `run-live` / `run-backfill-live`, retired Python comparison harness) and `loadtest/` (N-1..N-3 workloads + Oracle N-5 ledger reconciliation, retired Docker/cgroup host audit).
- Clarified `detect/` as planned Stage 12 scope while `bank/crates/saltation-ids` holds the implemented pure-Rust ONNX scorer & advisory correlator.

## Files and components that change
- `README.md`, `README.ko.md`, `spec.md`, `generator/README.md`, `loadtest/README.md`
- `changes/docs-post-simplification-refresh/{change.json,spec.md,plan.md}`

## Order of work
1. Update `README.md`, `README.ko.md`, `spec.md`, `generator/README.md`, and `loadtest/README.md`.
2. Fact-check CLI flags, env vars, listeners, and links against live source (`bank/src/main.rs`, `generator/src/app/cli.rs`, `loadtest/src/main.rs`, `scripts/dev/it-classic-transfer.sh`).
3. Verify `repo.py lint` (`text-policy: PASS`, 0 broken links) and `check_policy_rules.py`.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Local branch `docs/post-simplification-refresh` | repo owner | Until PR merge | Delete after squash merge to `main` | Low |

## Tests and proof
- `python3 scripts/repo.py lint` (`text-policy: PASS`, 0 broken links, active prose reduced to 349,125 bytes)
- `python3 scripts/ops/check_policy_rules.py` (PASS)
- Docs-only PR verification via GitHub Actions

## Risks and mitigations
- **Risk**: Drifting CLI flags or broken internal links.
  - **Mitigation**: Fact-checked every CLI subcommand, flag, and env var against live source (`generator/src/app/cli.rs`, `loadtest/src/main.rs`, `scripts/dev/it-classic-transfer.sh`) and verified 0 broken links with `repo.py lint`.

## Rollback or recovery
Docs-only PR; revert cleanly via `git revert`.

## Open questions
None.
