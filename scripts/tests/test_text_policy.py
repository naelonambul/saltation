import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "policy.py"


class TextPolicyTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.git("init", "-q")
        self.document = self.root / "README.md"
        self.document.write_text("[Guide](guide.txt)\n", encoding="utf-8")
        (self.root / "guide.txt").write_text("Guide\n", encoding="utf-8")
        self.skill = self.root / ".agents/skills/sample/SKILL.md"
        self.skill.parent.mkdir(parents=True)
        self.skill.write_text("---\nname: sample\ndescription: A sample skill\n---\n", encoding="utf-8")
        self.adapter = self.root / ".claude/skills/sample"
        self.adapter.parent.mkdir(parents=True)
        self.adapter.symlink_to("../../.agents/skills/sample")
        self.config = self.root / "scripts/text-policy.json"
        self.config.parent.mkdir()
        self.inventory = self.root / "scripts/owned-files.txt"
        self.inventory.write_text("scripts/owned-files.txt\n", encoding="utf-8")
        self.config.write_text(json.dumps({
            "schema_version": 3,
            "allowed_markdown": ["README.md", ".agents/skills/sample/SKILL.md"],
            "max_total_bytes": 256,
            "forbidden_components": [".cache"],
            "forbidden_suffixes": [".key"],
            "owned_inventory": "scripts/owned-files.txt",
        }), encoding="utf-8")
        self.git("add", ".")

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def check(self, clean=True, finding=None):
        result = subprocess.run([sys.executable, str(SCRIPT), "--root", str(self.root), "--json"],
                                capture_output=True, text=True)
        self.assertEqual(result.stderr, "", result.stderr)
        self.assertEqual(result.returncode, 0 if clean else 1, result.stdout)
        data = json.loads(result.stdout)
        self.assertEqual(data["ok"], clean, data)
        if clean:
            self.assertEqual(data["findings"], [], data)
        else:
            self.assertTrue(data["findings"], data)
        if finding:
            self.assertTrue(any(finding in item for item in data["findings"]), data)
        return data

    def test_valid(self):
        result = self.check()
        self.assertEqual(result["active_files"], 2)
        self.assertEqual(result["active_bytes"], self.document.stat().st_size + self.skill.stat().st_size)

    def test_unlisted(self):
        path = self.root / "changes/example/plan.MD"
        path.parent.mkdir(parents=True)
        path.write_text("Plan\n")
        self.git("add", ".")
        self.check(False, "changes/example/plan.MD: unlisted Markdown file")

    def test_missing(self):
        self.git("rm", "-qf", "README.md")
        self.check(False, "README.md: missing allowlisted Markdown file")

    def test_aggregate_overflow(self):
        self.document.write_text("x" * 230 + "\n")
        self.check(False, "exceeds 256")

    def test_growth(self):
        self.document.write_text("x" * 180 + "\n")
        self.check()

    def test_exact_byte_limit(self):
        self.document.write_text("x" * (256 - self.skill.stat().st_size))
        self.assertEqual(self.check()["active_bytes"], 256)
        with self.document.open("a") as stream:
            stream.write("x")
        self.check(False, "257 bytes exceeds 256")

    def test_invalid_text(self):
        for data, finding in ((b"bad\xff\n", "prose must be UTF-8"), (b"text\r\n", "prose must use LF")):
            with self.subTest(data=data):
                self.document.write_bytes(data)
                self.check(False, finding)

    def test_links(self):
        for target in ("missing.txt", "../outside.txt"):
            with self.subTest(target=target):
                self.document.write_text(f"[Guide]({target})\n")
                self.check(False, "broken or escaping link")

    def test_reference_link(self):
        self.document.write_text("[Guide][g]\n\n[g]: missing.txt\n")
        self.check(False, "broken or escaping link 'missing.txt'")

    def test_footnote(self):
        self.document.write_text("Note[^1]\n\n[^1]: Explanation\n")
        self.check()

    def test_untracked_local_link(self):
        (self.root / "local.txt").write_text("Local only\n")
        self.document.write_text("[Guide](local.txt)\n")
        self.check(False, "untracked local link 'local.txt'")
        self.git("add", "local.txt")
        self.check()

    def test_untracked_symlinks_to_tracked_targets(self):
        (self.root / "alias.txt").symlink_to("guide.txt")
        (self.root / "alias").symlink_to(".agents/skills/sample", target_is_directory=True)
        (self.root / "tracked").symlink_to("alias.txt")
        self.git("add", "tracked")
        for target in ("alias.txt", "alias", "alias/SKILL.md", "tracked"):
            with self.subTest(target=target):
                self.document.write_text(f"[Guide]({target})\n")
                self.check(False, f"untracked local link '{target}'")

    def test_tracked_directory_and_adapter_links(self):
        for target in (".agents/skills", ".", ".claude/skills/sample/SKILL.md", "guide.txt?raw=1#details"):
            with self.subTest(target=target):
                self.document.write_text(f"[Guide]({target})\n")
                self.check()

    def test_untracked_directory_link(self):
        (self.root / "empty").mkdir()
        self.document.write_text("[Guide](empty)\n")
        self.check(False, "untracked local link 'empty'")

    def test_code_examples_and_external_links(self):
        self.document.write_text("`[inline](missing)`\n```md\n[fenced](missing)\n```\n    [indented](missing)\n[remote](https://example.invalid)\n[anchor](#missing)\n")
        self.check()

    def test_invalid_link_no_traceback(self):
        self.document.write_text("[Guide](%00)\n")
        self.check(False, "invalid or inaccessible link '%00'")

    def test_escaping_link_symlink(self):
        (self.root / "outside").symlink_to(self.root.parent, target_is_directory=True)
        self.git("add", "outside")
        self.document.write_text("[Guide](outside)\n")
        self.check(False, "broken or escaping link 'outside'")

    def test_frontmatter(self):
        for text in ("---\nname: wrong\ndescription: Example\n---\n", "---\nname: sample\ndescription:    \n---\n"):
            with self.subTest(text=text):
                self.skill.write_text(text)
                self.check(False, "skill frontmatter must match")

    def test_broken_adapter(self):
        self.adapter.unlink()
        self.adapter.symlink_to("missing")
        self.check(False, "missing or broken canonical skill adapter")

    def test_copied_adapter(self):
        self.adapter.unlink()
        self.adapter.mkdir()
        (self.adapter / "SKILL.md").write_bytes(self.skill.read_bytes())
        self.check(False, "missing or broken canonical skill adapter")

    def test_orphan_adapter(self):
        (self.adapter.parent / "orphan").symlink_to("../../.agents/skills/sample")
        self.git("add", ".")
        self.check(False, "orphaned or copied skill adapter")

    def test_index_adapter_must_be_symlink(self):
        self.adapter.unlink()
        self.adapter.write_text("../../.agents/skills/sample")
        self.git("add", ".claude/skills/sample")
        self.adapter.unlink()
        self.adapter.symlink_to("../../.agents/skills/sample")
        self.check(False, "index mode must be 120000")

    def test_index_markdown_must_be_regular(self):
        original = self.document.read_bytes()
        self.document.unlink()
        self.document.symlink_to("guide.txt")
        self.git("add", "README.md")
        self.document.unlink()
        self.document.write_bytes(original)
        self.check(False, "README.md: must be a tracked regular file")

    def test_missing_worktree_markdown(self):
        self.document.unlink()
        self.check(False, "README.md: must be a tracked regular file")

    def test_escaping_markdown_parent(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        outside = Path(temp.name)
        (outside / "SKILL.md").write_bytes(self.skill.read_bytes())
        self.skill.unlink()
        self.skill.parent.rmdir()
        self.skill.parent.symlink_to(outside, target_is_directory=True)
        self.check(False, ".agents/skills/sample/SKILL.md: must be a tracked regular file inside the repository")

    def test_unresolved_index_conflict(self):
        blob = self.git("hash-object", "README.md")
        records = f"0 {'0' * 40}\tREADME.md\n100644 {blob} 2\tREADME.md\n100644 {blob} 3\tREADME.md\n"
        subprocess.run(["git", "update-index", "--index-info"], input=records, text=True, cwd=self.root, check=True)
        self.check(False, "README.md: unresolved index conflict")

    def test_forbidden_paths(self):
        for name, finding in ((".env", "environment secrets"), (".env.test", "environment secrets"), ("private.key", "credential-like"), (".cache/data", "generated or credential-like")):
            with self.subTest(name=name):
                path = self.root / name
                path.parent.mkdir(exist_ok=True)
                path.touch()
                self.git("add", "-f", name)
                self.check(False, finding)
                self.git("rm", "-qf", name)

    def test_env_example(self):
        for name in (".env.example", ".env.test.example"):
            (self.root / name).touch()
            self.git("add", "-f", name)
        self.check()

    def test_invalid_config(self):
        original = json.loads(self.config.read_text())
        for key, value, finding in (
            ("schema_version", 2, "schema_version must be integer 3"),
            ("schema_version", True, "schema_version must be integer 3"),
            ("max_total_bytes", True, "max_total_bytes must be a positive integer"),
            ("max_total_bytes", 0, "max_total_bytes must be a positive integer"),
            ("allowed_markdown", ["README.md", "README.md"], "duplicate allowed_markdown"),
            ("allowed_markdown", ["../README.md"], "relative Markdown paths"),
            ("allowed_markdown", "README.md", "relative Markdown paths"),
            ("owned_inventory", "../inventory.txt", "safe relative path"),
            ("owned_inventory", "/inventory.txt", "safe relative path"),
            ("owned_inventory", "C:\\inventory.txt", "safe relative path"),
            ("owned_inventory", "bad\x00name", "safe relative path"),
            ("forbidden_components", "cache", "list of nonempty names"),
        ):
            with self.subTest(key=key, value=value):
                self.config.write_text(json.dumps(original | {key: value}))
                self.check(False, finding)

    def test_unknown_config_key(self):
        data = json.loads(self.config.read_text())
        data["unexpected"] = True
        self.config.write_text(json.dumps(data))
        self.check(False, "text-policy: expected")

    def test_invalid_config_encoding_and_json(self):
        for raw in (b"{", b"\xff"):
            with self.subTest(raw=raw):
                self.config.write_bytes(raw)
                self.check(False, "policy unavailable")

    def test_inventory_validation(self):
        for text, finding in (
            ("scripts/owned-files.txt\n../outside\n", "unsafe copy-managed path"),
            ("scripts/owned-files.txt\nmissing.py\n", "untracked copy-managed path 'missing.py'"),
            ("scripts/owned-files.txt\nscripts/owned-files.txt\n", "duplicate copy-managed entries"),
            ("guide.txt\n", "copy-managed inventory must list itself"),
            ("scripts/owned-files.txt\n\n", "unsafe copy-managed path ''"),
        ):
            with self.subTest(text=text):
                self.inventory.write_text(text)
                self.check(False, finding)

    def test_inventory_missing_or_not_regular(self):
        self.inventory.unlink()
        self.check(False, "copy-managed inventory unavailable")
        self.inventory.symlink_to("../guide.txt")
        self.git("add", "scripts/owned-files.txt")
        self.check(False, "copy-managed inventory unavailable")

    def test_inventory_escaping_symlink(self):
        (self.root / "outside").symlink_to(self.root.parent, target_is_directory=True)
        self.git("add", "outside")
        self.inventory.write_text("scripts/owned-files.txt\noutside\n")
        self.check(False, "unsafe or unavailable copy-managed symlink")

    def test_inventory_missing_worktree_file(self):
        self.inventory.write_text("scripts/owned-files.txt\nguide.txt\n")
        (self.root / "guide.txt").unlink()
        self.check(False, "guide.txt: must be a tracked regular file")

    def test_inventory_preserves_adopter_ownership(self):
        (self.root / "product.py").write_text("product = True\n")
        self.git("add", "product.py")
        self.check()
