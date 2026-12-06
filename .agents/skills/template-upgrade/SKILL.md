---
name: template-upgrade
description: Decide how an adopter preserves local changes during a template upgrade.
---

1. Identify the adopted template base and intended target revision. Confirm an uncertain base with the owner. Include staged, unstaged and untracked adopter work in the inventory.
2. Compare base to target and base to adopter for each affected path. Use the target [copy-managed inventory](references/owned-files.txt) to identify files and symlinks to transfer. Preserve local drift through an explicit merge or an owner decision.
3. Present affected paths, verification and risks for owner agreement. Apply the [migration steps](references/migrations.md) in order. Record retained differences and verification evidence in the upgrade PR.
