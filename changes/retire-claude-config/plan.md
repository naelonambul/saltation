# Implementation Plan

## Summary

Saltation has ended its use of Claude Code. Remove the shared project configuration and Claude-specific skill links from the checkout and from Git.

## Files and components that change

Remove the tracked `.claude/settings.json` and five links under `.claude/skills/`. Update the template ownership manifest and pin in `checks.json`. Update the test tied to the shipped settings in `scripts/tests/test_guard.py`.

## Order of work

1. Confirm that `.claude/` contains only the expected tracked files in this checkout, remove them, and confirm the directory is gone.
2. Remove the obsolete link entries from the template ownership manifest. Record the intentional test change in `template.carried` and rebind the digest to the resulting tracked copy group. Keep the canonical `.agents/` skills and optional guard interfaces for downstream repositories.
3. Remove the test that reads the shipped Claude settings. Retain the guard executable check, input handling tests, and status tests for repositories that still ship a Claude adapter. The current baseline's documentation already describes the guard independently of a checked-in Claude configuration.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| `/Users/ckh/repos/saltation-retire-claude-config` | Change author | Retain through approval and verification | Remove after the change is integrated and the worktree is clean | Removing a dirty worktree could lose local changes |
| `.evidence/<run>/` | Verification author | Retain as local evidence | Repository evidence retention | Removing it loses verification provenance |

## Tests and proof

Confirm that Git tracks no `.claude/` paths and that no `.claude/` directory exists in the change worktree. Run the guard and template upgrade tests, the repository policy checker, and `repo.py status --change retire-claude-config`. Run `oracle_pr_route.py --local-change retire-claude-config` on the clean candidate and run the corresponding `repo.py verify` command. Use `--full` unless the route reports `docs-only`.

## Risks and mitigations

The skill links are template-owned on the current baseline. Keep the ownership consistency test enabled and verify the updated pin. Confirm the real checkout and the Git index separately because Git ignores empty directories.

## Rollback or recovery

Revert the change as a unit to restore the settings, links, template metadata, and settings test together.

## Open questions

None.
