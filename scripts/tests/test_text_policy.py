import copy
import hashlib
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import policy

ROOT = Path(__file__).resolve().parents[2]


class TextPolicy(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.data = {"schema": 1, "active_max_bytes": 100, "limits": {"AGENTS.md": 100}, "forbidden_components": ["__pycache__", ".evidence"], "forbidden_suffixes": [".pyc", ".pem"]}
        self.paths = ["AGENTS.md"]
        self.write("AGENTS.md", "# Agent\n")

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def check(self):
        self.write(policy.POLICY, json.dumps(self.data))
        with patch.object(policy, "tracked_paths", return_value=self.paths):
            return policy.check(self.root)

    def test_small_valid_text_passes(self):
        self.assertTrue(self.check()["ok"])

    def test_budget_uses_utf8_bytes_not_character_count(self):
        self.write("AGENTS.md", "\u00e9" * 51)
        result = self.check()
        self.assertEqual(result["active_bytes"], 102)
        self.assertFalse(result["ok"])

    def test_aggregate_budget_cannot_be_evaded_by_small_files(self):
        self.data["active_max_bytes"] = 10
        self.data["limits"]["README.md"] = 100
        self.paths.append("README.md")
        self.write("README.md", "123456\n")
        self.assertTrue(any("active prose:" in p for p in self.check()["findings"]))

    def test_unregistered_prose_and_missing_budget_paths_fail(self):
        self.paths.append("new.md")
        self.write("new.md", "new")
        self.data["limits"]["missing.md"] = 30
        result = self.check()
        self.assertFalse(result["ok"])
        self.assertEqual(len(result["findings"]), 2)

    def test_bad_schema_and_limits_are_rejected(self):
        for key, value in (("schema", True), ("active_max_bytes", 0), ("limits", {"../outside.md": 1}), ("limits", {"AGENTS.md": True}), ("forbidden_components", "cache")):
            with self.subTest(key=key, value=value):
                data = copy.deepcopy(self.data)
                data[key] = value
                self.assertTrue(policy.config_problems(data))

    def test_generated_files_and_environment_secrets_are_rejected(self):
        self.paths += ["scripts/__pycache__/x.pyc", ".evidence/run/log", ".env.local", "private.pem", ".env.test.example"]
        findings = self.check()["findings"]
        self.assertEqual(len(findings), 4)
        self.assertFalse(any(".example" in p for p in findings))

    def test_markdown_links_are_confined_and_must_exist(self):
        self.write("AGENTS.md", "[bad](../outside.md) [missing](no.md) [web](https://example.invalid) [self](#top)")
        self.assertEqual(len(policy.markdown_links(self.root, "AGENTS.md", (self.root / "AGENTS.md").read_text())), 2)

    def test_lf_and_utf8_are_required(self):
        (self.root / "AGENTS.md").write_bytes(b"a\r\n")
        self.assertFalse(self.check()["ok"])
        (self.root / "AGENTS.md").write_bytes(b"\xff")
        self.assertFalse(self.check()["ok"])

    def test_angle_destinations_and_code_examples_are_valid(self):
        self.write("a file.md", "exists")
        text = '[valid](<a file.md>) [anchor](<AGENTS.md#top>)\n'
        text += '`[example](missing.md)` ``[example](missing.md) `code` ``\n'
        text += '```md\n[example](missing.md)\n```\n'
        text += '~~~md\n[example](missing.md)\n~~~\n'
        text += '    [example](missing.md)\n'
        self.assertEqual(policy.markdown_links(self.root, "AGENTS.md", text), [])
        text += '[bad](<missing.md>) [escape](<../outside.md>)\n'
        self.assertEqual(len(policy.markdown_links(self.root, "AGENTS.md", text)), 2)

    def test_skill_has_exact_metadata_and_a_real_adapter(self):
        name = ".agents/skills/example/SKILL.md"
        self.data["active_max_bytes"] = 500
        self.data["limits"][name] = 300
        self.paths.append(name)
        self.write(name, "---\nname: example\ndescription: Use for a domain judgment.\n---\n")
        self.assertFalse(self.check()["ok"])
        adapter = self.root / ".claude/skills/example"
        adapter.parent.mkdir(parents=True)
        adapter.symlink_to("../../.agents/skills/example")
        self.assertTrue(self.check()["ok"])
        adapter.unlink()
        adapter.write_text("../../.agents/skills/example")
        self.assertFalse(self.check()["ok"])

    def test_forbidden_claude_paths_require_no_skill_adapter(self):
        name = ".agents/skills/example/SKILL.md"
        self.data["active_max_bytes"] = 500
        self.data["limits"][name] = 300
        self.data["forbidden_components"].append(".claude")
        self.paths.append(name)
        self.write(name, "---\nname: example\ndescription: Use for a domain judgment.\n---\n")
        self.assertTrue(self.check()["ok"])

        self.paths.extend([".claude/settings.json", ".claude/skills/example"])
        self.assertEqual(self.check()["findings"], [
            ".claude/settings.json: forbidden file path must not be tracked",
            ".claude/skills/example: forbidden file path must not be tracked",
        ])

        self.write(name, "---\nname: wrong\ndescription: Use for a domain judgment.\n---\n")
        self.assertIn(f"{name}: skill frontmatter must match its directory name and have a description", self.check()["findings"])

    def test_approval_bound_history_cannot_be_silently_rewritten(self):
        self.write("changes/x/plan.md", "original\n")
        digest = "sha256:" + hashlib.sha256(b"original\n").hexdigest()
        self.write("changes/x/change.json", json.dumps({"approvals": [{"artifact": "plan.md", "sha256": digest}]}))
        paths = ["changes/x/change.json"]
        self.assertEqual(policy.history_findings(self.root, paths), [])
        self.write("changes/x/plan.md", "rewritten\n")
        self.assertTrue(policy.history_findings(self.root, paths))

    def test_malformed_history_is_a_finding_not_a_crash(self):
        for data in ([], {"approvals": ["bad"]}, {"approvals": [{"artifact": "../../secret"}]}):
            self.write("changes/x/change.json", json.dumps(data))
            self.assertTrue(policy.history_findings(self.root, ["changes/x/change.json"]))


class HostSnapshot(unittest.TestCase):
    def snapshot(self):
        return {"ruleset": json.loads((ROOT / ".github/main-protection.json").read_text()), "repository": {"allow_squash_merge": True, "allow_merge_commit": False, "allow_rebase_merge": False}, "agent_login": "fixture[bot]"}

    def test_supplied_declarative_ruleset_passes_offline_validation(self):
        self.assertEqual(policy.host_findings(self.snapshot()), [])

    def test_bypass_and_disabled_rules_fail(self):
        data = self.snapshot()
        data["ruleset"]["bypass_actors"] = [{"actor_id": 1}]
        data["ruleset"]["enforcement"] = "disabled"
        self.assertTrue(policy.host_findings(data))

    def test_missing_identity_wrong_merge_settings_and_no_owner_review_fail(self):
        data = self.snapshot()
        data["agent_login"] = ""
        data["repository"]["allow_rebase_merge"] = True
        next(r for r in data["ruleset"]["rules"] if r["type"] == "pull_request")["parameters"]["required_approving_review_count"] = 0
        self.assertEqual(len(policy.host_findings(data)), 3)

    def test_incomplete_snapshot_and_wrong_check_provider_fail(self):
        self.assertTrue(policy.host_findings({}))
        data = self.snapshot()
        next(r for r in data["ruleset"]["rules"] if r["type"] == "required_status_checks")["parameters"]["required_status_checks"][0]["integration_id"] = 1
        self.assertTrue(policy.host_findings(data))


class RepositoryPolicy(unittest.TestCase):
    def test_tracked_repository_passes_the_text_policy(self):
        result = policy.check(ROOT)
        self.assertTrue(result["ok"], result["findings"])

    def test_ci_runs_the_registered_policy_gate_directly(self):
        config = json.loads((ROOT / "checks.json").read_text())
        command = next(c["argv"] for c in config["checks"] if c["id"] == "text-policy")
        self.assertEqual(command, ["python3", "scripts/policy.py"])
        self.assertIn("run: " + " ".join(command), (ROOT / ".github/workflows/repository.yml").read_text())
