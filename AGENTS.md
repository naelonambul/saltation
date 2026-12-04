# Saltation Agent Instructions

Hard rules are enforced by `scripts/repo.py`, `scripts/ops/check_policy_rules.py`, `scripts/tests/test_comments.py`, and CI. Only irreducible judgment calls live here.

## Authority & Safety

- Explicit human owner decisions are final. Never silently resolve a contradiction by overriding `intent.md` or `spec.md`; surface conflicts to the owner.
- Never self-approve change artifacts (`repo.py approve` is owner-only) and never weaken tests, lints, type checks, or security checks to make validation pass.
- Do not force-push, rewrite shared history, or push without explicit approval. Use the agent identity (`agent-git`/`agent-gh`), never owner credentials.
- Do not delete, overwrite, or re-ignore pre-existing local files without establishing their origin first.

## Saltation Invariants

- All `scripts/**/*.py` files must be comment-free and docstring-free (except `#!/usr/bin/env python3` on mode `100755`). Encode durable facts in names, assertions, tests, or checks.
- Keep Rust crate dependencies one-way (`app -> features -> shared`; no cross-feature imports in `bank/src/` or `bank/crates/{common,core,service}/src/`).
- Never commit measured Oracle Database performance numbers (OTN license). Raw captures stay in ignored `.evidence/`.
- Before reporting done, run affected unit tests, `python3 scripts/ops/check_policy_rules.py`, `python3 scripts/repo.py status --change <id>`, and `oracle_pr_route.py` + `repo.py verify` (`--full` unless `docs-only`). Report exact commands and results; `blocked` is never pass.
