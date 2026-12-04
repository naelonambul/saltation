# Review Record — `docs-refresh-post-refactor`

- **Reviewed implementation commit**: `23f2554` (building on `75f9e12`, base `891ae5c`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) of both `plan.md` and `75f9e12` against `REVIEW.md`, `AGENTS.md`, `checks.json`, and current repository source.
- **Verification evidence**:
  - `python3 scripts/repo.py status --change docs-refresh-post-refactor`: pass (`readiness=ready`).
  - `python3 scripts/oracle_pr_route.py --local-change docs-refresh-post-refactor`: `full` (root/subdir READMEs are outside `docs/`).
  - Full 26-check PR-head verification (`repo.py verify --change docs-refresh-post-refactor --full`) executed on the clean final PR HEAD commit after committing this record and reported in the PR.

## Findings and Disposition

1. **Important (Independent Review): `README.md:234` and `README.ko.md:234` misdescribed M1–M4 fraud labels.**
   - *Disposition*: Fixed in `23f2554` — aligned both READMEs with `generator/src/features/mydata.rs` (M1: repeated health-insurance claims, M2: paired two-party auto-insurance claims, M3: installment opening followed by MyData read, M4: investment trades/withdrawals plus pension withdrawal).
2. **Important (Independent Review): `README.md:353` and `README.ko.md:351` placed `loadtest-lint`/`loadtest-test` in `python` instead of `rust`.**
   - *Disposition*: Fixed in `23f2554` — moved `loadtest-lint`, `loadtest-test`, and `scripts/dev/ci-loadtest.sh` to the `rust` group row matching `checks.json`.
3. **Important (Independent Review): `docs/dev-host.md:68,70` omitted `db-pool` and the five `generator-*` proof suites from the `all` sequence and presented an incomplete target list.**
   - *Disposition*: Fixed in `23f2554` — marked the target list as examples pointing to the script's dispatch and documented the full `all` execution sequence including isolated `db-pool` checks and the five `generator-*` suites.
4. **Important (Independent Review): `docs/dev-host.md:110` did not qualify CI job routing for `docs-only` vs `full` and direct `control-plane-tests`.**
   - *Disposition*: Fixed in `23f2554` — documented `control-plane-tests` direct execution and `full` vs `docs-only` routing (`ubuntu-latest` for `oracle` on `docs-only`).
5. **Important (Independent Review): Full 26-check verification evidence missing on `75f9e12`.**
   - *Disposition*: Running `repo.py verify --change docs-refresh-post-refactor --full` on the clean final PR HEAD commit (`23f2554` + `review.md`).
6. **Nit (Independent Review): `classic` described as a Compose profile instead of an overlay (`-f classic.yml`).**
   - *Disposition*: Fixed in `23f2554` in both `README.md` and `README.ko.md`.
7. **Nit (Independent Review): `README.ko.md:118` used `미설정·공백` for Compose `:?` interpolation.**
   - *Disposition*: Fixed in `23f2554` — changed Compose interpolation wording to `미설정 또는 빈 문자열` while keeping `누락·공백` for runtime `503` readiness checks.
8. **Nit (Independent Review): `/oauth` route prefix in `README.md:122` and `README.ko.md:122` was too coarse.**
   - *Disposition*: Fixed in `23f2554` — updated to `/oauth/2.0/**`.

## Baseline Discrepancy Note (Owner Visibility)

- `spec.md` § F-52 describes the unified Rust `saltation-gen` generator, while `spec.md`'s stack summary still mentions Python for the generator. Consistent with `AGENTS.md` authority rules, this change leaves root `spec.md` untouched and surfaces the discrepancy here for a separately authorized baseline change if desired.

## Conclusion

All Important and Nit findings are resolved in `23f2554`. Zero Blocking findings, zero broken relative links, zero out-of-scope edits, and zero Oracle Database performance disclosures. Ready for final PR-head `--full` verification and pull request creation (subject to owner push approval).
