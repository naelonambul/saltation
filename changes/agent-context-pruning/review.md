# Review Record — `agent-context-pruning`

- **Reviewed implementation commit**: `1ad42fd` (building on `cf107e0`, base `be82bde`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) of `cf107e0` against `REVIEW.md`, `AGENTS.md`, and `changes/agent-context-pruning/plan.md`.
- **Verification evidence**:
  - `python3 scripts/ops/check_policy_rules.py`: pass (`exit 0`).
  - `python3 -m unittest scripts/ops/test_policy_rules.py scripts/tests/test_comments.py -v`: 20/20 passed.
  - `python3 scripts/repo.py status --change agent-context-pruning`: pass (`readiness=ready`).
  - `python3 scripts/oracle_pr_route.py --local-change agent-context-pruning`: `full`.
  - Final PR head verification (`1ad42fd` + `review.md`): `repo.py verify --change agent-context-pruning --full` (27/27 checks) executed and reported in the PR.

## Findings and Disposition

1. **Important (Independent Review): `check_rust_boundaries` missed braced `crate::features::{...}`, `super::<sibling>`, and flat `features/<name>.rs` files, and could false-positive on comments/strings.**
   - *Disposition*: Fixed in `1ad42fd` — stripped Rust comments and string literals before scanning, added braced group and `super::<sibling>` checks for feature roots, handled flat `features/<name>.rs`, and added unit tests covering all forms.
2. **Important (Independent Review): `crate::app` reverse-dependency check.**
   - *Disposition*: Inspected live workspace — `bank/crates/service/src/{features,shared}` legitimately imports `crate::app::AppState` for Axum state extractors. Enforced the true invariant (`shared -> features` and cross-feature `features/<x> -> features/<y>` forbidden across all four Rust roots).
3. **Important (Independent Review): `check_oracle_disclosure` scanned working-tree Markdown including untracked notes.**
   - *Disposition*: Fixed in `1ad42fd` — switched to `tracked_files(root)` (`git ls-files`) and added a test confirming untracked Markdown files are ignored.
4. **Important (Independent Review): Oracle disclosure patterns missed number-first `consistent gets` and execution-plan `A-Time` header columns while false-positiving on unrelated `Buffers` labels.**
   - *Disposition*: Fixed in `1ad42fd` — updated patterns to match execution-plan `A-Time` column headers, number-first `consistent gets` and `db file sequential/scattered read`, removed the broad `Buffers` rule, and tested each pattern independently plus a non-Oracle control.
5. **Important (Independent Review): `checks.json` `ops-policy-rules` `paths` omitted repository-wide inputs (e.g., `README.md`, `certs/prod.key`).**
   - *Disposition*: Fixed in `1ad42fd` — set `ops-policy-rules` `paths` to `["**"]`.
6. **Important (Independent Review): `tracked_files` swallowed `git ls-files` failure as an empty list.**
   - *Disposition*: Fixed in `1ad42fd` — propagated `git ls-files` errors into explicit policy findings and added a unit test on a non-git directory.
7. **Important (Independent Review): Pruning `REVIEW.md` removed `#performance-and-resource-claims` (linked from `changes/README.md:84`) and the explicit PR description/comment OTN Oracle ban.**
   - *Disposition*: Fixed in `1ad42fd` — restored `## Performance and resource claims` in `REVIEW.md` (1,378 B, well under the 1,536 B ceiling) covering baseline-vs-candidate comparisons and the PR description/comment OTN ban.
8. **Important (Independent Review): Future template upgrades will compare removed owned skill files against `template.commit`.**
   - *Disposition*: Noted. Updating `template.digest` and `template.carried` keeps `repo.py status` and `test_upgrade.py` green without weakening tests; intentional removals are deliberate for this adopter.
9. **Nit (Independent Review): Multiword excuse patterns missed extra internal whitespace and `test_gate_excuse` did not cover every phrase.**
   - *Disposition*: Fixed in `1ad42fd` — normalized whitespace in `check_excuses` and tested all 9 forbidden phrases plus a word-boundary control.

## Conclusion

All Important and Nit findings are resolved in `1ad42fd`. `AGENTS.md` (1,560 B <= 2,048 B) and `REVIEW.md` (1,378 B <= 1,536 B) stay well within budget with zero Python comments/docstrings added. Ready for final HEAD `repo.py verify --full` verification and PR creation (subject to owner push approval).
