---
name: template-upgrade
description: Upgrade an adopted template while preserving local work, ownership and verification requirements.
---

1. Identify the adopted base and intended target revision. Confirm an uncertain base with the owner. Inventory staged, unstaged and untracked adopter work.
2. Compare base to target and base to adopter for each affected path. Use the target [copy-managed inventory](references/owned-files.txt) for files and symlinks to transfer, not as permission to overwrite drift. Merge local differences explicitly; treat root documents, configuration and CI as merge-managed.
3. Establish affected paths, verification and risks within the authorized scope; seek a decision only for unresolved choices. Apply the applicable [migration steps](references/migrations.md), not historical deletions already completed. Record retained differences, observed checks and rollback in the upgrade PR; preserve owner merge authority.
