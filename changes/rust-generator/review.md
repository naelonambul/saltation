# Review

Reviewed implementation commit `520e9ddc90f670d915e99fc3a3663fa0a4c284f8` against the approved specification, plan and repository review policy.

## Verification

- The full repository suite passed all 28 checks. See `.evidence/20261130T010358879085Z/evidence.json`.
- The pinned Python baseline passed 309 tests. Native Rust tests, ARM64 Docker lint and tests, and the standalone MongoDB boundary suite passed. The architecture and OpenAPI checks cover the runtime imports and Bank client.
- Mac mini used the same Bank, Oracle and MongoDB images, reset synthetic state between the two scenario runs, and recorded zero generator CPU and memory limits. Both Bank verifiers passed. All 60 operations and 65 truth labels matched, including deterministic inputs and terminal results. Generator resource samples are in `.evidence/benchmarks/rust-generator/mac-baseline-contracts/scenario-generator-resources.json`.
- The Mac mini Rust candidate passed independent Bank verification for B/C recovery, cards, behavior, scenarios and the Stage 6 lifecycle. The candidate ran as UID/GID 10001 through the opt-in Compose override.
- OCI ran the same ARM64 manifest `sha256:89df512db19149f9ebf77e6635ae7e7e51271a8801d6450078a0da0793856646` with a dedicated Compose project. Both hosts completed the seven-day representative backfill and 150-second live window. The reconciliation on each host contains 351 dispatches and 391 labels. Both rejected an incorrect exited owner and recovered with the recorded owner. The OCI Bank verifier passed all four checks. See `.evidence/benchmarks/rust-generator/mac-baseline-contracts/oci-lifecycle/comparison.json`.

## Findings and disposition

- A lost lease acknowledgement could leave the lease and the run document with different owners. The Rust journal records predecessor owners and retries the update against a rediscovered fenced owner. The isolated MongoDB test exercises the delayed predecessor case.
- A late live wave could reach Bank during KST settlement. Dispatch uses the latest observed clock and a settlement rejection keeps the prepared operation and request identity for resume. The maintenance and boundary tests cover this behavior.
- Saved integration settings could take precedence over an explicit fixture setting. Integration startup now preserves the invocation's maintenance window. The scenario comparison used zero minutes because the independent verifier logs in at the final midnight clock.
- The proof reader needed asynchronous input and BSON number conversion for the Rust summary. The Mac comparison pinned the Bank manifest and exercised the corrected reader with real MongoDB.
- The OCI Docker archive import retained the image content under a tag. Pulling it from a task-owned loopback registry verified the exact manifest digest. OCI setup recovered after the staged bind mounts were made readable to the container users, and the independent Bank verifier passed on the initialized fixture.
- The first full run found formatting failures in the Python proof harnesses. Ruff formatted the harnesses, and the reviewed revision passed the complete registered suite.

- The initial PR showed a failing GitGuardian status with no finding details in the agent view. The frozen seed tests now compare canonical SHA-256 fingerprints and keep synthetic credentials out of the fixtures. The seed, CLI and workload parity suites passed after this change.

## Conclusion

The opt-in Rust candidate satisfies the approved Mac mini and OCI verification plan and is ready for owner review. Replacement of the Python delivery requires the full N-4, N-7 and N-8 acceptance workload.
