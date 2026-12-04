# Plan — `agent-context-pruning`

## Goal

Convert mechanically enforceable agent-facing rules into executable CI checks (`scripts/ops/check_policy_rules.py` + `ops-policy-rules` in `checks.json`) and prune unstructured agent prose that failed the cross-checked 3×3 blinded ablation evaluations (Condition A vs B vs C), shrinking always/frequently loaded core agent prose by ~93% (`AGENTS.md` + `REVIEW.md` kept concise under an enforced byte-budget ratchet; unused template skills and `docs/agent-surfaces.md` removed).

## Scope

Allowed write scope:
- `AGENTS.md`
- `REVIEW.md`
- `checks.json`
- `scripts/ops/check_policy_rules.py`
- `scripts/ops/test_policy_rules.py`
- `.agents/skills/**`
- `.claude/skills/**`
- `docs/agent-surfaces.md`
- `changes/agent-context-pruning/**`

## Implementation Steps

1. **Add executable policy checks (`scripts/ops/check_policy_rules.py` + `scripts/ops/test_policy_rules.py`)**:
   - Comment-free and docstring-free (passing `scripts/tests/test_comments.py` and `comment-ratchet`).
   - Enforce five checks:
     1. `check_rust_boundaries`: one-way vertical-slice imports (`shared` never imports `features`; `features/<x>` never imports sibling `features/<y>`) across all four Rust source roots (`bank/src`, `bank/crates/common/src`, `bank/crates/core/src`, `bank/crates/service/src`).
     2. `check_excuses`: reject forbidden excuse phrases (`for now`, `later`, `not set up yet`, `too slow`, `workaround`, `do not remove`, `todo`, `temporary`, `hack`) in `checks.json` `gates.*.none` reasons and `comment-exceptions.json`.
     3. `check_oracle_disclosure`: block raw measured Oracle benchmark metrics (`A-Time`, `Buffers`, `consistent gets`, `db file sequential/scattered read`, or `Oracle ... achieved/measured/p95/p99 ... tps/qps/ms`) in committed `.md` files.
     4. `check_tracked_hygiene`: forbid tracked `.evidence/`, `__pycache__/`, `.pytest_cache/`, `.DS_Store`, `node_modules/`, `target/`, `*.pem`, `*.key`, and `.env` (allowing `.env.example`).
     5. `check_agent_text_budget`: enforce hard byte ceilings (`AGENTS.md <= 2048 B`, `REVIEW.md <= 1536 B`).
   - Register `ops-policy-rules` in `checks.json` (`group: "python"`, covering `bank/src/**`, `bank/crates/**`, `checks.json`, `comment-exceptions.json`, `scripts/ops/check_policy_rules.py`, `scripts/ops/test_policy_rules.py`, `docs/**`, `changes/**`, `AGENTS.md`, `REVIEW.md`).

2. **Shrink root instructions and prune dead skills/prose**:
   - Shrink `AGENTS.md` (6,052 B → ~1,450 B) and `REVIEW.md` (4,390 B → ~1,011 B) to irreducible judgment calls and pointers to executable checks (`repo.py`, `check_policy_rules.py`, `test_comments.py`, CI).
   - Delete the 5 template skill markdown trees under `.agents/skills/` (`sdlc-artifacts`, `repository-quality`, `change-execution`, `verification-map`, `template-upgrade` prose/references), their 5 `.claude/skills/*` symlinks, and `docs/agent-surfaces.md`, while retaining the machine-readable adopter manifest `.agents/skills/template-upgrade/references/owned-files.txt` and updating `checks.json`'s `template.digest` / `template.carried` so `scripts/tests/test_upgrade.py` and all 329 control-plane tests continue to pass without weakening any test.

## Constraints

- Zero new comments or docstrings in `scripts/**/*.py`.
- Zero weakening of existing control-plane, ops, Rust, Web, or Oracle tests.
- Root `intent.md` and `spec.md` are left untouched in this packet (their minor stale Python-generator references can be addressed in a separate baseline change if desired).

## Expected byproducts and cleanup

- Local verification writes untracked evidence directories under `.evidence/<timestamp>/` (never committed).
- Colima is started only for full Docker/Oracle verification and stopped immediately afterward.

## Verification

- `python3 scripts/repo.py status --change agent-context-pruning`
- `python3 scripts/oracle_pr_route.py --local-change agent-context-pruning` (expected: `full`)
- `python3 scripts/repo.py verify --change agent-context-pruning --full` (27/27 checks passing, including the new `ops-policy-rules` check, all 329 `control-plane` tests, `comment-ratchet`, and `oracle-integration`)
- Independent read-only review (`gpt-6.2-astra --effort low`) recorded in `changes/agent-context-pruning/review.md`.
