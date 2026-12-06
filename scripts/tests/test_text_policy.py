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
        self.document.write_text("[Guide](guide.txt)\n")
        (self.root / "guide.txt").write_text("Guide\n")
        self.skill = self.root / ".agents/skills/sample/SKILL.md"
        self.skill.parent.mkdir(parents=True)
        self.skill.write_text("---\nname: sample\ndescription: A sample skill\n---\n")
        self.adapter = self.root / ".claude/skills/sample"
        self.adapter.parent.mkdir(parents=True)
        self.adapter.symlink_to("../../.agents/skills/sample")
        self.config = self.root / "scripts/text-policy.json"
        self.config.parent.mkdir()
        self.config.write_text(json.dumps({
            "schema_version": 2,
            "allowed_markdown": ["README.md", ".agents/skills/sample/SKILL.md"],
            "max_total_bytes": 256,
            "forbidden_components": [".cache"],
            "forbidden_suffixes": [".key"],
        }))
        self.git("add", ".")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def check(self, clean=True):
        result = subprocess.run([sys.executable, str(SCRIPT), "--root", str(self.root)],
                                capture_output=True, text=True)
        self.assertNotIn("Traceback", result.stderr)
        self.assertEqual(result.returncode == 0, clean, result.stdout + result.stderr)

    def test_valid(self):
        self.check()

    def test_unlisted(self):
        path = self.root / "changes/example/plan.MD"
        path.parent.mkdir(parents=True)
        path.write_text("Plan\n")
        self.git("add", ".")
        self.check(False)

    def test_missing(self):
        self.git("rm", "-qf", "README.md")
        self.check(False)

    def test_aggregate_overflow(self):
        self.document.write_text("x" * 230 + "\n")
        self.check(False)

    def test_growth(self):
        self.document.write_text("x" * 180 + "\n")
        self.check()

    def test_invalid_text(self):
        for data in (b"bad\xff\n", b"text\r\n"):
            with self.subTest(data=data):
                self.document.write_bytes(data)
                self.check(False)

    def test_links(self):
        for target in ("missing.txt", "../outside.txt"):
            with self.subTest(target=target):
                self.document.write_text(f"[Guide]({target})\n")
                self.check(False)

    def test_reference_link(self):
        self.document.write_text("[Guide][g]\n\n[g]: missing.txt\n")
        self.check(False)

    def test_footnote(self):
        self.document.write_text("Note[^1]\n\n[^1]: Explanation\n")
        self.check()

    def test_frontmatter(self):
        self.skill.write_text("---\nname: wrong\ndescription: Example\n---\n")
        self.check(False)

    def test_broken_adapter(self):
        self.adapter.unlink()
        self.adapter.symlink_to("missing")
        self.check(False)

    def test_copied_adapter(self):
        self.adapter.unlink()
        self.adapter.mkdir()
        (self.adapter / "SKILL.md").write_bytes(self.skill.read_bytes())
        self.check(False)

    def test_orphan_adapter(self):
        (self.adapter.parent / "orphan").symlink_to("../../.agents/skills/sample")
        self.git("add", ".")
        self.check(False)

    def test_forbidden_paths(self):
        for name in (".env", "private.key", ".cache/data"):
            with self.subTest(name=name):
                path = self.root / name
                path.parent.mkdir(exist_ok=True)
                path.touch()
                self.git("add", "-f", name)
                self.check(False)
                self.git("rm", "-qf", name)

    def test_env_example(self):
        for name in (".env.example", ".env.test.example"):
            (self.root / name).touch()
            self.git("add", "-f", name)
        self.check()
