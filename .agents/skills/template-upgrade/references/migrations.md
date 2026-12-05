# Template migrations

## scripts-comment-free

Move product Python outside `scripts/` when it needs a different comment policy. Retain required legal and toolchain directives through the product's own tokenizer-based gate.

## codebase-rules-gate

Resolve `checks-missing`, `gates-undecided` and `comment-exceptions-invalid` by choosing meaningful product gates and comment exceptions; do not disguise missing tooling with an unjustified `none`.

## template-upgrade

Resolve `template-drift` by preserving or explicitly carrying adopter changes rather than silently overwriting them.

## agent-text-audit

New owned files include policy checks, structured contracts and the offline evaluation controller. Merge `checks.json`, `scripts/text-policy.json`, the workflow and the declarative host ruleset; regenerate the target's owned-file manifest before pinning. Delete only the obsolete reference files reported by the upgrade command, not adopter-local files in the same directories.

Budget adopter-specific prose explicitly; do not overwrite local budgets. The policy gate bounds active prose and detects broken adapters and tracked byproducts. history_integrity=status keeps existing lifecycle rules; strict additionally freezes approval-bound bytes and requires an owner decision. Existing historical Markdown reviews remain valid; structured reviews are an optional checked interface, not a new mandatory closure gate. Host settings and independent model evaluation remain owner-operated.
