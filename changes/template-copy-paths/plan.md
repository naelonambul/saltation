# Recognize the next template ownership paths

Add scripts/contracts.py, scripts/policy.py and scripts/eval/ to the template copy group used by the base status verifier. Exercise acceptance of the new paths and rejection of unrelated paths. Retain the current template commit and ownership manifest. If the regression test changes a pinned file, record the carried path and recompute the digest for the existing pin.

Run the native control-plane suite and both base and candidate status commands before merge. After this prerequisite lands, update PR 130 onto the new main and verify its complete target manifest using the trusted base command.
