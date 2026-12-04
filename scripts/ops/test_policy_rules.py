from __future__ import annotations

import json
import subprocess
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

    def test_rust_boundary_rejects_sibling_braced_super_and_flat_feature_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            feat_dir = root / "bank" / "crates" / "service" / "src" / "features"
            (feat_dir / "pension").mkdir(parents=True)
            (feat_dir / "pension" / "mod.rs").write_text("pub fn contribute() {}\n")
            (feat_dir / "savings").mkdir(parents=True)
            (feat_dir / "savings" / "mod.rs").write_text(
                "use crate::features::{pension};\n"
                "use super::pension::contribute;\n"
            )
            (feat_dir / "loans.rs").write_text("use crate::features::pension::contribute;\n")
            findings = policy.check_rust_boundaries(root)
            self.assertEqual(len(findings), 3)

    def test_rust_boundary_ignores_comments_and_strings_and_allows_same_feature(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "bank" / "crates" / "core" / "src" / "features" / "daily_close" / "job.rs"
            target.parent.mkdir(parents=True)
            target.write_text(
                "// crate::features::outbox_relay::flush\n"
                'const NOTE: &str = "crate::features::outbox_relay::flush";\n'
                "use crate::features::daily_close::helper;\n"
                "use crate::shared::clock::now;\n"
            )
            self.assertEqual(policy.check_rust_boundaries(root), [])

    def test_gate_excuse_rejects_all_forbidden_phrases_with_whitespace_normalization(self):
        phrases = (
            "for  now",
            "later",
            "not  set up yet",
            "too slow",
            "workaround",
            "do not remove",
            "todo",
            "temporary",
            "hack",
        )
        for phrase in phrases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "checks.json").write_text(json.dumps({
                    "gates": {
                        "types": {"none": phrase},
                        "format": {"none": "covered by rust-clippy; bilateral check"},
                    }
                }))
                findings = policy.check_excuses(root)
                self.assertEqual(len(findings), 1, phrase)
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

    def test_oracle_disclosure_patterns_independently_and_ignores_untracked(self):
        cases = (
            ("a_time.md", "A-Time: 14ms\n", 1),
            ("plan_table.md", "| Id | Operation | A-Time | Buffers |\n", 1),
            ("consistent_gets.md", "12,345 consistent gets\n", 1),
            ("wait_event.md", "db file sequential read: 42\n", 1),
            ("tps_claim.md", "Oracle achieved 1200 tps on load\n", 1),
            ("non_oracle.md", "Buffers: 2 in ring queue; Oracle integration passed.\n", 0),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for name, content, expected in cases:
                (root / name).write_text(content)
                self.assertEqual(len(policy.check_oracle_disclosure(root, [name])), expected, name)
            (root / "untracked.md").write_text("Oracle achieved 9999 tps\n")
            (root / "tracked.md").write_text("Oracle integration passed.\n")
            subprocess.run(["git", "add", "tracked.md"], cwd=root, check=True)
            self.assertEqual(policy.check_oracle_disclosure(root), [])

    def test_tracked_hygiene_propagates_git_failure_and_filters_patterns(self):
        with tempfile.TemporaryDirectory() as tmp:
            findings = policy.check_tracked_hygiene(Path(tmp))
            self.assertEqual(len(findings), 1)
            self.assertIn("git ls-files failed", findings[0])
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
