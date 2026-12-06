# Repository Agent Instructions

Surface conflicts with the owner's decisions or approved intent, specification and plan; do not silently resolve them by changing the authority. Do not invent approval, identity, verification or platform-support claims.

Preserve pre-existing work and shared resources when ownership, current use or deletion impact is uncertain. Obtain the owner's decision before an irreversible action whose consequences are unclear.

Choose the smallest change and native toolchain that meet the approved need. Do not weaken an oracle to make a result pass. Judge whether the tests prove the intended behavior, not merely whether they are green.

Use independent review for material security, persistence, concurrency, public-interface or verification changes. The owner decides product ambiguity, acceptable residual risk and merge authorization; local checks cannot authenticate that decision.

Before implementation, present the intended change, affected files, verification and material risks to the owner. Proceed on agreement. Return to the owner if the scope or an approved decision materially changes.

For completion, report the route from `python3 scripts/oracle_pr_route.py --local-change <id>` and the verification results. Run the applicable native checks in the [repository workflow](.github/workflows/repository.yml). Follow the [Oracle OTN disclosure rule](REVIEW.md#performance-and-resource-claims).
