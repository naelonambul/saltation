import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "comment_ratchet.py"


class CommentRatchetTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.git("init", "-q")
        self.file = self.root / "scripts/main.py"
        self.file.parent.mkdir()
        self.file.write_text("# existing\nx = 1\n", encoding="utf-8")
        self.git("add", ".")
        self.base = self.git("write-tree")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def check(self, clean=True, finding=None, base=None):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(self.root), "--base", base or self.base],
            capture_output=True, text=True,
        )
        output = result.stdout + result.stderr
        self.assertTrue(SCRIPT.is_file(), str(SCRIPT))
        self.assertEqual(result.returncode == 0, clean, output)
        if finding:
            self.assertIn(finding, output)

    def test_existing_comment_in_single_file(self):
        self.file.write_text("# existing\nx = 2\n")
        self.check()

    def test_inline_comment(self):
        self.file.write_text("# existing\nx = 2  # added\n")
        self.check(False, "scripts/main.py:2:")

    def test_multiline_docstring(self):
        self.file.write_text('"""first\nlast"""\n')
        self.git("add", ".")
        self.base = self.git("write-tree")
        self.file.write_text('"""first\nadded\nlast"""\n')
        self.check(False, "scripts/main.py:2:")

    def test_hash_in_literal(self):
        self.file.write_text('x = "#"\n')
        self.check()

    def test_executable_shebang(self):
        self.file.write_text("#!/usr/bin/env python3\nx = 1\n")
        os.chmod(self.file, 0o755)
        self.check()

    def test_new_nested_file(self):
        path = self.file.parent / "tests/new.py"
        path.parent.mkdir()
        path.write_text("x = 1\n")
        self.git("add", ".")
        self.check()
        path.write_text("x = 1\n# added\n")
        self.git("add", ".")
        self.check(False, "scripts/tests/new.py:2:")

    def test_rename_only(self):
        self.git("mv", "scripts/main.py", "scripts/renamed.py")
        self.check()

    def test_deletion(self):
        self.file.unlink()
        self.check()

    def test_invalid_base(self):
        self.check(False, base="unavailable-base")

    def test_rename_into_scope_checks_entire_file(self):
        outside = self.root / "outside.py"
        outside.write_text("# imported\nx = 1\n")
        self.git("add", "outside.py")
        self.base = self.git("write-tree")
        self.git("mv", "outside.py", "scripts/imported.py")
        self.check(False, "scripts/imported.py:1: comment")

    def test_rename_into_scope_without_comments(self):
        outside = self.root / "outside.py"
        outside.write_text("x = 1\n")
        self.git("add", "outside.py")
        self.base = self.git("write-tree")
        self.git("mv", "outside.py", "scripts/imported.py")
        self.check()

    def test_rename_with_added_comment(self):
        self.git("mv", "scripts/main.py", "scripts/renamed.py")
        (self.root / "scripts/renamed.py").write_text("# existing\nx = 1\n# added\n")
        self.check(False, "scripts/renamed.py:3: comment")

    def test_rename_out_of_scope(self):
        self.git("mv", "scripts/main.py", "outside.py")
        self.check()

    def test_literal_pathspec(self):
        path = self.file.parent / "[brackets].py"
        path.write_text("x = 1\n")
        self.git("add", ".")
        tree = self.git("write-tree")
        base = self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit-tree", tree, "-m", "baseline")
        path.write_text("x = 1\n# added\n")
        self.check(False, "scripts/[brackets].py:2: comment", base=base)

    def test_non_executable_shebang(self):
        self.file.write_text("#!/usr/bin/env python3\nx = 1\n")
        os.chmod(self.file, 0o644)
        self.check(False, "scripts/main.py:1: comment")

    def test_bare_string_statement(self):
        self.file.write_text('x = 1\n"added explanation"\n')
        self.check(False, "scripts/main.py:2: docstring or bare string statement")

    def test_unchanged_docstring(self):
        self.file.write_text('"""existing"""\nx = 1\n')
        self.git("add", ".")
        self.base = self.git("write-tree")
        self.file.write_text('"""existing"""\nx = 2\n')
        self.check()

    def test_invalid_syntax_fails_closed(self):
        self.file.write_text("x =\n")
        self.check(False, "invalid syntax")

    def test_symlink_source_fails_closed(self):
        self.file.unlink()
        self.file.symlink_to("../target.py")
        (self.root / "target.py").write_text("x = 1\n")
        self.git("add", ".")
        self.check(False, "cannot check a symbolic link as Python source")
