# Repository Agent Instructions

Surface conflicts with the owner's decisions or approved intent, specification and plan; do not silently resolve them by changing the authority. Do not invent approval, identity, verification or platform-support claims.

Preserve pre-existing work and shared resources when ownership, current use or deletion impact is uncertain. Obtain the owner's decision before an irreversible action whose consequences are unclear.

Choose the smallest change and native toolchain that meet the approved need. Do not weaken an oracle to make a result pass. Judge whether the tests prove the intended behavior, not merely whether they are green.

Use independent review for material security, persistence, concurrency, public-interface or verification changes. The owner decides product ambiguity, acceptable residual risk and merge authorization; local checks cannot authenticate that decision.

For completion, run `python3 scripts/oracle_pr_route.py --local-change <id>` and use `repo.py verify --full` unless the route is `docs-only`. Report the route and verification result.
