# Document the OCI Stage 11 E2E and Bronze reconciliation

## Summary

Record the OCI ARM64 Compose run with three Iggy replicas and three RustFS nodes, and the later run that verified every Bronze event. Both runs used Saltation revision `9c150a0`.

## Files and components that change

- `docs/stage11-oci-3node-e2e.md` records the topology, functional results, operational findings, and evidence paths.
- The packet's `report-draft.md` contains the exact proposed report for review.

## Order of work

1. After plan approval, move the reviewed draft to `docs/stage11-oci-3node-e2e.md`. Run `git diff --check` and compare the reported counts, snapshot IDs, and outcomes to the recorded evidence.
2. Review the documentation under `REVIEW.md`, record the review in this packet, and run `python3 scripts/repo.py status --change docs-oci-bronze-reconciliation` and `python3 scripts/repo.py verify --change docs-oci-bronze-reconciliation --full` for the final commit.

## Expected byproducts and cleanup

The temporary draft moves into `docs/` after approval. Keep the original OCI evidence under `.evidence/oci/` and repository verification under `.evidence/`. The cited run files are local evidence and remain outside version control. No new deployment or OCI mutation is required for the report.

## Tests and proof

Check the E2E results against `.evidence/oci/sal-3node-20261129084643/replicated-end-to-end.json` and the final reconciliation against `.evidence/oci/sal-bronze-20261129093419/comparison.json`. Compare the saved MongoDB ID set, Iggy payload hashes, and Bronze JSON hashes. Review the run logs for the final exit codes and the connector recovery.

## Risks and mitigations

Keep the two workloads and their counts distinct. Describe the Sail workers as in-process workers in one container. Report OCI resource limits and functional results. Keep Oracle performance data, credentials, host identifiers, and raw event contents out of the document.

## Rollback or recovery

Revert the documentation commit if correction is needed.
