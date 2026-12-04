from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from scripts.ops import check_policy_rules as policy

ROOT = Path(__file__).resolve().parents[2]


class PolicyRulesTests(unittest.TestCase):
    def test_live_repo_passes_all_policy_checks(self):
        self.assertEqual(policy.check_all(ROOT), [])

    def test_rust_boundary_rejects_shared_to_features(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "bank" / "crates" / "core" / "src" / "shared" / "ledger" / "mod.rs"
            target.parent.mkdir(parents=True)
            target.write_text("use crate::features::daily_close::run;\n")
            findings = policy.check_rust_boundaries(root)
            self.assertEqual(len(findings), 1)
            self.assertIn("shared must not depend on features", findings[0])

    def test_rust_boundary_rejects_feature_to_sibling_feature(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "bank" / "crates" / "service" / "src" / "features" / "savings" / "mod.rs"
            target.parent.mkdir(parents=True)
            target.write_text("use crate::features::pension::contribute;\n")
            findings = policy.check_rust_boundaries(root)
            self.assertEqual(len(findings), 1)
            self.assertIn("sibling features", findings[0])

    def test_rust_boundary_allows_same_feature_and_shared(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "bank" / "crates" / "core" / "src" / "features" / "daily_close" / "job.rs"
            target.parent.mkdir(parents=True)
            target.write_text(
                "use crate::features::daily_close::helper;\n"
                "use crate::shared::clock::now;\n"
            )
            self.assertEqual(policy.check_rust_boundaries(root), [])

    def test_gate_excuse_rejects_later_and_allows_valid_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "checks.json").write_text(json.dumps({
                "gates": {
                    "types": {"none": "not set up yet"},
                    "format": {"none": "covered by rust-clippy"},
                }
            }))
            findings = policy.check_excuses(root)
            self.assertEqual(len(findings), 1)
            self.assertIn("gates.types.none", findings[0])

    def test_comment_exception_excuse_rejects_workaround(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "comment-exceptions.json").write_text(json.dumps({
                "schema": 1,
                "exceptions": [
                    {
                        "path": "a.py",
                        "text": "# hack",
                        "category": "external-constraint",
                        "reason": "workaround for now until refactor",
                        "evidence": "none",
                    }
                ],
            }))
            findings = policy.check_excuses(root)
            self.assertEqual(len(findings), 1)
            self.assertIn("comment-excuse", findings[0])

    def test_oracle_disclosure_catches_raw_metrics_and_allows_outcome_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "bad.md").write_text("Oracle achieved 1200 tps and A-Time: 14ms.\n")
            (root / "good.md").write_text("Oracle integration passed; raw timings kept in .evidence/.\n")
            findings = policy.check_oracle_disclosure(root, ["bad.md", "good.md"])
            self.assertEqual(len(findings), 1)
            self.assertIn("bad.md:1", findings[0])

    def test_tracked_hygiene_catches_caches_and_secrets_and_allows_env_example(self):
        findings = policy.check_tracked_hygiene(
            ROOT,
            [
                "infra/compose/.env.example",
                "infra/compose/.env",
                ".evidence/run1/evidence.json",
                "scripts/__pycache__/repo.cpython-314.pyc",
                "certs/prod.pem",
            ],
        )
        self.assertEqual(len(findings), 4)
        self.assertTrue(all(".env.example" not in f for f in findings))

    def test_agent_text_budget_rejects_oversized_agents_md(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "AGENTS.md").write_text("x" * 2049)
            (root / "REVIEW.md").write_text("ok\n")
            findings = policy.check_agent_text_budget(root)
            self.assertEqual(len(findings), 1)
            self.assertIn("AGENTS.md", findings[0])


if __name__ == "__main__":
    unittest.main()
