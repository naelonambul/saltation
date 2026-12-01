# Show Bank in the Classic VMware diagram

## Summary

The VMware diagram omits the existing Rust Bank VM. Show it on the same Windows VMware host as a separate guest that publishes to the Classic Kafka brokers.

## Files and components that change

Update the VMware section of `docs/architecture/classic-deployment.md`. Add a `saltation-bank` node labeled Rust Bank and an edge labeled `Outbox relay publishes bank_events` to the Kafka group. State that the six Classic guests are the three Kafka and three HDFS/YARN VMs. Link the Bank VM inventory and retain the existing VMware rollout and physical SSD annotations.

## Order of work

1. Update the VMware figure and its caption. Compare the Bank node and Kafka connection against `infra/lab/vms.tfvars.example.json` and the x86 rollout's `classic-bank.yml`. Render the revised diagram and run `git diff --check`.
2. Run `python3 scripts/repo.py status --change classic-vmware-bank-diagram`. On clean commits, confirm `python3 scripts/oracle_pr_route.py --local-change classic-vmware-bank-diagram` returns `docs-only` and run `python3 scripts/repo.py verify --change classic-vmware-bank-diagram`.

## Expected byproducts and cleanup

Retain local verification evidence under `.evidence/`. Remove any temporary diagram render files after checking the output.

## Risks and mitigations

Keep Bank outside the six-VM Classic tier so the diagram preserves the Kafka and data VM counts.

## Rollback or recovery

Revert the documentation change.
