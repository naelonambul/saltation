# Document the macOS Colima CI runner

## Summary

Bring the Oracle CI operating guide in line with the Mac ARM64 runner and record how to restore its runner-local Colima hooks.

## Files and components that change

- `docs/dev-host.md` describes registration, the hook settings, lifecycle checks, and how to verify a restart.
- `docs/host-setup.md` points weekly Oracle CI readers to the Mac runner section.

## Order of work

Compare both workflows and the active runner configuration, revise the guide within its text budget, and verify the change through the docs-only route.

## Expected byproducts and cleanup

Verification logs stay under the ignored `.evidence/` directory.

## Tests and proof

Check the internal anchors and workflow labels, run the text and operational policies, and run routed repository verification.

## Risks and mitigations

Use portable path placeholders and describe the checks that keep a busy shared Colima instance running. This plan covers documentation only.

## Rollback or recovery

Revert this documentation change.

## Open questions

None.
