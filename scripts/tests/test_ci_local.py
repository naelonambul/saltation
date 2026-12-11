import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class LocalRouting(unittest.TestCase):
    def test_dry_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            def git(*args):
                subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org", *args],
                               cwd=root, check=True, capture_output=True)

            def plan():
                return subprocess.check_output(["scripts/dev/ci-local.sh", "--dry-run"], cwd=root, text=True)

            git("init", "-b", "main")
            for name in ("scripts/dev/ci-local.sh", "scripts/oracle_pr_route.py"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(ROOT / name, root / name)
            (root / ".gitignore").write_text("__pycache__/\n")
            git("add", ".")
            git("commit", "-qm", "baseline")
            git("checkout", "-qb", "change")
            (root / "docs").mkdir()
            (root / "docs/example.md").touch()
            self.assertNotIn(".sh gate", plan())
            git("add", ".")
            git("commit", "-qm", "documentation")
            self.assertIn("Oracle PR requirement: none", plan())
            (root / "web").mkdir()
            (root / "web/example.js").touch()
            git("add", ".")
            for state in ("staged", "clean", "unstaged"):
                if state == "clean":
                    git("commit", "-qm", "web")
                if state == "unstaged":
                    (root / "web/example.js").write_text("42")
                output = plan()
                self.assertIn("all-with-browser-dates", output)
                self.assertEqual([line for line in output.splitlines() if line.endswith(" gate")],
                                 ["scripts/dev/ci-web.sh gate"])
            git("restore", "web/example.js")
            (root / "docs/example.md").write_text("work in progress")
            self.assertIn("all-with-browser-dates", plan())
            (root / "unknown").touch()
            self.assertEqual(plan().count(".sh gate"), 6)
