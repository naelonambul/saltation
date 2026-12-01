# Transaction history core review

Reviewed implementation commit `271b8f59f14dbddea7aa5fb4478e5b45811f943c` against `REVIEW.md`, the baseline and the approved plan.

The handler owns public request validation, time and cursor parsing, response formatting, and outcome annotation. The private accounts core owns the customer-scoped Oracle lookup, direction and time filtering, sequence ordering, and the next cursor. The public contract, account tests and history SQL files are unchanged.

The independent review verified account ownership, positional SQL binds, the single database lease and request outcome attribution. The initial Clippy check and the independent review identified an extra borrow of request statistics. Commit `271b8f5` removed it and the rerun passed. No substantive implementation findings remain.

- On the Mac mini, `scripts/dev/ci-rust.sh clippy` passed. `scripts/dev/it-oracle.sh migrations` initialized the test-only Oracle schema and prepared the diagnostic grants. `scripts/dev/it-oracle.sh accounts` passed all six tests. See `.evidence/mac-verification/` for the logs.
- `python3 scripts/oracle_pr_route.py --local-change service-core-history-boundary` classified the implementation as `full`. `python3 scripts/repo.py verify --change service-core-history-boundary --full` passed all 29 checks. See `.evidence/20261201T085559996486Z/evidence.json`.
- Mac verification used the isolated `saltation-it-service-core-history` Compose project with local subnet and build overrides. Cargo ran serially with one build job. The harness stops the test containers and retains its test volumes.
