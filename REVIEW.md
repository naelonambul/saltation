# Review Policy

Review correctness, approved intent, security and privacy, and whether the evidence proves the required behavior. Report architectural complexity only when it creates a concrete defect risk or future cost. Do not repeat findings already enforced by a working check.

An invalid comment exception or an unjustified `none` gate is Important, regardless of diff size. Judge the reason's truth, not its wording. Do not invent findings to fill a quota.

## Performance and resource claims

For performance claims, judge workload representativeness and compare baseline and candidate under equivalent conditions, including errors and output consistency. A benchmark number alone does not establish improvement.

Self-review is useful but is not the owner's gate. Prefer a fresh context or different model for independent review. Record accepted risks and disputed findings without pretending a local record proves human identity.

Keep measured Oracle Database performance figures out of tracked files, PR descriptions and comments. Store raw measurements in ignored `.evidence/`.
