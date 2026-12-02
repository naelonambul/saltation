# Review — `unified-single-port-ingress`

## Verdict

**APPROVE** — Independent read-only review by `gpt-6.2-astra` (`--effort low`) on reviewed implementation commit `8fb5e6f105eeef5f4b28da80b4bac545992fa4fd` (`origin/main` `5210cf46732ec6b02cc859295df50f79f715c121`..`8fb5e6f105eeef5f4b28da80b4bac545992fa4fd`).

## Verification Evidence

- Command: `python3 scripts/repo.py verify --change unified-single-port-ingress --full`
- Reviewed commit: `8fb5e6f105eeef5f4b28da80b4bac545992fa4fd`
- Result: **29 / 29 passed** (`0 failed`, `0 blocked`, `0 not-run`)
- Evidence path: `.evidence/20261202T084846203216Z/evidence.json`
- Status gate: `python3 scripts/repo.py status --change unified-single-port-ingress` (`status: ok`, `readiness=ready`)

## Review History

1. **Initial review on `010d322`** (`gpt-6.2-astra --effort low`, read-only): `REQUEST_CHANGES` with 4 blocking findings:
   - Python generator `seed` command skipped `bank.preflight()` -> fixed in `f4f4c91` (`generator/saltation_gen/cli.py`, `generator/tests/test_atm.py`, `generator/tests/test_stage2.py`).
   - CORS layer wrapped `request_log` and `internal_guard`, allowing unauthenticated `OPTIONS /internal/v1/**` to bypass `403` and logging -> fixed in `f4f4c91` (`bank/src/app.rs`, `bank/tests/listeners.rs`).
   - Classic qualification scripts still targeted `:8081` and omitted `X-Internal-Token` -> fixed in `f4f4c91` (`scripts/dev/it-classic-transfer.sh`, `scripts/dev/classic-proof.sh`).
   - Idempotent retry of `POST /internal/v1/seed/atm_terminals` with the same explicit credential on an active terminal failed instead of succeeding as a no-op -> fixed in `f4f4c91` (`bank/src/features/internal/sql/insert_atm_terminal.sql`, `bank/tests/atm.rs`) while preserving revocation rejection and cross-terminal conflict rejection.
2. **Follow-up review on `f4f4c91`** (`gpt-6.2-astra --effort low`, read-only): `REQUEST_CHANGES` with 2 findings in `scripts/dev/it-classic-transfer.sh`:
   - Called undefined `env_value` instead of existing `setting` helper -> fixed in `8fb5e6f`.
   - Wrote raw token values into `operator.env` before Bash sourcing -> fixed in `8fb5e6f` using Bash `printf %q` serialization and backslash/quote escaping for `curl --config -`.
3. **Final review on `8fb5e6f`** (`gpt-6.2-astra --effort low`, read-only): **APPROVE** — zero remaining findings.

## Scope and Policy Checks

- Promoted root `spec.md` matches approved `changes/unified-single-port-ingress/spec.md` byte-for-byte.
- All 84 changed paths stay within `write_scope` in `changes/unified-single-port-ingress/change.json`.
- `control-plane` and `comment-ratchet` pass with zero regressions and no generated metadata or credentials committed.
