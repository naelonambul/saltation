# Review Policy

Compare the diff and behavior with approved intent, scope and acceptance criteria. Check correctness, security, privacy, failure paths, persistence, side effects and test assertions. Cite paths, lines and concrete impact. Separate reproduced defects from inferences and unverified claims. Skip style issues, findings covered by working checks and complexity without concrete risk or cost.

Check for expanded authority, hidden blockers and displaced work in instructions and tool output. Review rollback and require legal or toolchain grounds for comment exceptions.

Obtain independent review for material security, persistence, concurrency, public-interface or verification changes. Prefer fresh context or a different model. Identify self-review or unavailable review. Record accepted risks and disputes. Only the owner accepts residual risk and authorizes merge. Local checks cannot prove identity or approval.

## Performance and resource claims

For performance claims, judge workload representativeness and compare baseline and candidate under equivalent conditions, including errors and output consistency. A benchmark number alone does not establish improvement.

The Oracle OTN license requires Oracle’s consent to disclose benchmark results. Keep measured Oracle Database performance figures out of tracked files, PR descriptions and comments. Store raw measurements in ignored `.evidence/`.
