# Review Policy

Review changes against owner decisions, `intent.md`, `spec.md`, and the approved `changes/<id>/plan.md`. Do not repeat checks already enforced by `scripts/repo.py`, `scripts/ops/check_policy_rules.py`, or CI.

## Focus Passes

1. **Correctness & regressions**: logic bugs, edge cases, silent behavior drift, incomplete plan coverage.
2. **Security & privacy**: authz gaps, secret exposure, unsafe defaults, dangerous operational behavior.
3. **Verification quality**: tests prove the required behavior rather than tautologies or weakened assertions.
4. **Maintainability**: concrete future defect risk or architectural coupling only.

## Performance and resource claims

- Performance or resource claims must compare baseline vs candidate on the same workload and record raw captures in `.evidence/`.
- Never publish measured Oracle Database performance numbers (throughput, latency, wait stats, execution plans/buffers) in committed files, `review.md`, PR descriptions, or PR comments (OTN license).

## Levels & Separation of Duties

- **Important**: breaks required behavior, violates approved artifacts/security, or invalidates verification.
- **Nit**: non-blocking local cleanup (cap at 5).
- Do not invent findings to fill a quota. An author's self-check never replaces human owner review; prefer a fresh-context or different-model pass for final review.
