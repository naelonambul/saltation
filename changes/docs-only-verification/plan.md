# Proportional verification for documentation-only changes

## Summary

A change qualifies for documentation verification when every changed file is an approved documentation format under docs/ or belongs to the active change packet's administrative metadata. The local completion policy currently mandates the full suite, and GitHub currently exempts only Oracle for certain Markdown changes. Use the existing Git diff classifier to enforce both the directory and file format, keep the control-plane and repository gates, and run product checks for other changes.

## Files and components that change

- `scripts/oracle_pr_route.py` and its tests. Require both a path under docs/ at any depth and an extension from this list, matched case-insensitively: `.md`, `.rst`, `.adoc`, `.txt`, `.csv`, `.tsv`, `.pdf`, `.docx`, `.xlsx`, `.pptx`. Treat the active packet's change, plan and review files as administrative metadata and require at least one eligible documentation file. A root README, a file with an unlisted extension under docs/, or another path outside docs/ and the active metadata requires full verification. Keep the existing Git safeguards for symlinks, executable modes, invalid paths and malformed comparisons. Provide a local decision for a clean committed worktree and a trusted decision for an exact pull request targeting main or a single protected main update with the previous tip as its only parent. For main updates, discover at most one active packet from its newly added change.json, and check the other metadata paths against that packet.
- `.github/workflows/repository.yml` and `scripts/tests/test_workflow.py`. Feed that decision to the Rust, web, Python and Oracle jobs. Load the classifier and dependencies from the trusted prior base, verify the pull request comparison against both the author diff and the merge candidate, validate the status output, and fall back to full on missing or invalid evidence. Documentation-only jobs explicitly record that product checks do not apply and succeed without starting product checks or allocating a self-hosted Oracle runner. Keep the control-plane, status, identity and required summary gates.
- `AGENTS.md`, `changes/README.md`, the `sdlc-artifacts` and `repository-quality` skills, and `docs/host-setup.md`. For a clean, proven documentation-only change, use the existing routed `repo.py verify --change <id>` at both verification stages and accept complete evidence with inapplicable checks. Use `--full` when eligibility is absent. Explicit `--full` continues to run the whole suite. Record agent-surface probes in `docs/agent-surfaces.md`.
- `checks.json`. Keep template commit `f40b5e90172501f9d61f145ed43eda20b1a3a66e`. Record the two edited core skills and `changes/README.md` in `template.carried`, preserving all existing entries. Use the digest emitted by `repo.py upgrade` for the same template commit and new carried list. Keep the registered checks, routing paths and gates.

## Order of work

1. Update the classifier and exercise it with `python3 -m unittest scripts.tests.test_oracle_pr_route`. Cover the actual PR #92 paths, supported formats in nested docs/, uppercase extensions, unsupported or missing extensions inside docs/, supported extensions outside docs/, root READMEs, mixed changes, malformed or unavailable comparison data, and real Git fixtures for a clean local change and a main update.
2. Wire the GitHub jobs to the trusted decision and update workflow invariants. Verify with `python3 -m unittest scripts.tests.test_workflow` and execute the relevant workflow decision snippets in integration fixtures. Prove a docs-only event never invokes the product commands and a mixed or ambiguous change still invokes them. Confirm the summary requires the successful result of every job.
3. Update the local completion instructions and run the agent-surface probes in `docs/agent-surfaces.md`. Apply the template pin emitted by `repo.py upgrade` and confirm status reports no template drift. Drive a documentation-only fixture through the local classifier and `repo.py verify`; check that product checks are marked not applicable and the evidence is complete. Then prove that this change, which edits verification tooling, uses the full path. Run change status and the full suite, record the result in the review, and verify the final commit.
4. Keep the workflow edit in its own commit with the review and other approved work on top. Hand the owner the workflow commit SHA for the push described in `docs/host-setup.md`. Once that SHA is present on the remote, the agent pushes the verified tip and opens the PR.

## Expected byproducts and cleanup

Keep the isolated change worktree through PR review and retain local `.evidence/` records outside Git. Keep temporary Git fixtures, optional Compose overlays and agent CLI probe logs under test-owned temporary paths. Remove disposable test-only scratch resources after verification and retain logs referenced by the review.

## Risks and mitigations

A false docs-only classification could suppress product validation. Use exact Git objects and change modes, enforce the docs/ boundary and extension list, and keep full routing for missing, invalid, mixed or unsupported comparisons. Required GitHub checks emit a success outcome after a documentation-only decision. PR #92 already merged under the previous rules.

## Rollback or recovery

Revert this tooling change to restore the prior local verification requirement and CI routing.
