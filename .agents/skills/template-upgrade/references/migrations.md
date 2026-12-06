# Migrate to the Issue 64 workflow

1. Record the confirmed base and target revisions. Compare their tracked paths and contents with the adopter working tree, including local modifications. For each upstream deletion identify any product callers, local replacements or data to retain.
2. Read live and historical packets under `changes/`. Move current requirements into the root intent and specification, record material choices with dates, rationale and issue or PR links in DECISIONS.md, and carry open work, review evidence and rollback details into the corresponding PRs. Confirm the transfer before removing packets.
3. Extract product checks, prerequisites and failure conditions from `checks.json`. Implement them in adopter-owned CI and run them before retiring the old runner. Preserve product-specific tests and check requirements when merging the target workflow.
4. Apply target deletions individually after resolving local drift. Retire `scripts/repo.py`, `scripts/contracts.py`, their tests and support files, template-only `scripts/eval/`, hook code and obsolete docs. Remove only `guard.py` hook registrations from Claude settings and retain other hooks. Remove the settings file if empty. Retire the migrated packets and check configuration after confirming their consumers have moved.
5. Transfer the target [copy-managed files](owned-files.txt), preserving symlink targets and agreed adopter differences. Merge root instructions, root docs, PR template, Markdown attributes and host guidance with local requirements.
6. Merge the target schema version into `scripts/text-policy.json`. Replace per-file limits with an explicit allowlist of every tracked Markdown path, including adopter docs. Remove `history_integrity`, retain forbidden-path rules and set the aggregate ceiling to 65536 bytes. Resolve overflow with the owner. Review scoped Python paths and any permitted directive patterns against product needs.
7. Include intended additions and removals in the index. Inspect `git ls-files -s .claude/skills` for mode 120000 and confirm every adapter resolves to its canonical skill. Run the following from the adopter root with BASE set to the adopter commit immediately before migration.

   ```sh
   python3 scripts/policy.py
   python3 scripts/comment_ratchet.py --base "$BASE"
   python3 -m unittest discover -s scripts/tests -p 'test_*.py' -v
   ```

8. Run adopter product CI and confirm required checks include the fail-closed summary. Document local differences, results and rollback in the PR. Obtain independent review of verification changes and leave merge authorization to the owner.
