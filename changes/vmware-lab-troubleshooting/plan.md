# Document Saltation VMware rebuild troubleshooting

## Summary

Record Saltation-specific service and playbook failures observed during the Windows VMware lab rebuild so operators can diagnose them on the next rollout.

## Files and components that change

Update `infra/lab/README.md` in place, consolidating repeated guidance within its existing text budget.

## Order of work

Check the observed failures against the lab playbooks and record their symptoms, recovery steps, and acceptance checks.

## Expected byproducts and cleanup

Local verification logs stay in the ignored evidence directory.

## Tests and proof

Resolve documentation links, check whitespace and policy, and run the repository's documentation verification route.

## Risks and mitigations

Record the limits of the direct Bronze fixture, the unresolved MapReduce failure, and broker shutdown separately from the checks that passed. Keep the document free of live addresses and credentials.

## Rollback or recovery

Revert the documentation change.

## Open questions

Kafka stop failures and the MapReduce ApplicationMaster failure need separate runtime investigation.
