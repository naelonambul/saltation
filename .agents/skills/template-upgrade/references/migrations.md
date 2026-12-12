# Template migrations

Select steps from the confirmed adopter base. Pre-Issue 64 adopters complete the historical retirement steps below first, then follow the shared schema-3 installation and verification steps. Do not replay packet, hook or runner deletions on an adopter already using the simplified workflow.

## Shared installation and verification (schema 3 / GPT-6.3 Astra profile)

1. Compare the confirmed base, target and adopter, including staged, unstaged and untracked work. Preserve local product requirements, tests and review decisions. An explicit upgrade request covers its stated scope, not unresolved product choices, publication or merge.
2. Review the authority clarification in AGENTS.md and DECISIONS.md. Merge root instructions, templates, documentation, CI, host rules and `scripts/text-policy.json` with adopter requirements; do not replace them blindly or claim owner acceptance. Preserve the historical decision record.
3. Transfer the target [copy-managed inventory](owned-files.txt), including `scripts/tests/test_workflow.py`, after reconciling drift. Keep all five canonical skills and their `.claude/skills` symlinks. No skill rename or deletion is required for this migration.
4. Merge schema version 3 and `owned_inventory` into `scripts/text-policy.json`. Keep an explicit allowlist of every tracked Markdown path, forbidden-path rules and the 65536-byte ceiling. The inventory path must be tracked and list itself; its entries must be unique, safe, tracked and available. Keep adopter-owned product files out of automatic upstream copying. Local Markdown links (including any traversed symlinks) must resolve to tracked files or populated tracked directories, not local-only artifacts.
5. Reconcile `scripts/tests/test_workflow.py` with adopter CI if the adopter customizes `.github/workflows/repository.yml` or `.github/main-protection.json`; note that the workflow tests require Bash to execute the checked-in workflow shell blocks.
6. Stage only intended changes. Verify each adapter is mode 120000 with the canonical relative target; ZIP tools that flatten symlinks need explicit restoration before staging. Run the three commands below with BASE set to the adopter commit immediately before migration, then run adopter product checks. The workflow tests execute local workflow blocks, not GitHub itself; retain the fail-closed summary and review any host-specific differences explicitly.
7. Record exact results, local differences, unverified paths and rollback to the pre-upgrade state in the PR. Preserve unrelated work during rollback. Obtain independent review of verification changes; leave residual risk and merge authorization to the owner. No approval can be inferred from a passing script.

```sh
python3 scripts/policy.py
python3 scripts/comment_ratchet.py --base "$BASE"
python3 -m unittest discover -s scripts/tests -p 'test_*.py'
```

## Historical pre-step: Issue 64 retirement (pre-Issue 64 bases only)

1. Record the confirmed base and target revisions. Compare their tracked paths and contents with the adopter working tree, including local modifications. For each upstream deletion identify any product callers, local replacements or data to retain.
2. Read live and historical packets under `changes/`. Move current requirements into the root intent and specification, record material choices with dates, rationale and issue or PR links in DECISIONS.md, and carry open work, review evidence and rollback details into the corresponding PRs. Confirm the transfer before removing packets.
3. Extract product checks, prerequisites and failure conditions from `checks.json`. Implement them in adopter-owned CI and run them before retiring the old runner. Preserve product-specific tests and check requirements when merging the target workflow.
4. Apply target deletions individually after resolving local drift. Retire `scripts/repo.py`, `scripts/contracts.py`, their tests and support files, template-only `scripts/eval/`, hook code and obsolete docs. Remove only `guard.py` hook registrations from Claude settings and retain other hooks. Remove the settings file if empty. Retire the migrated packets and check configuration after confirming their consumers have moved.
5. Remove legacy `history_integrity` and per-file byte limits from `scripts/text-policy.json`, then continue with the shared schema-3 installation and verification steps above.
