import shlex
import unittest

from scripts import repo
from scripts.hooks import guard


class FiniteTimeout(unittest.TestCase):
    def validate(self, value):
        return repo.validate_checks({"schema": 1, "checks": [{"id": "test", "argv": ["python3", "-V"], "cwd": ".", "timeout_seconds": value, "paths": ["**"]}]})

    def test_nonfinite_timeouts_are_rejected(self):
        for value in (float("nan"), float("inf"), -float("inf")):
            with self.subTest(value=value):
                self.assertTrue(self.validate(value))

    def test_boolean_zero_negative_and_non_numeric_are_rejected(self):
        for value in (True, False, 0, -1, "10", None, []):
            with self.subTest(value=value):
                self.assertTrue(self.validate(value))

    def test_positive_integer_and_fractional_timeouts_remain_valid(self):
        for value in (1, 600, 0.01, 2.5):
            with self.subTest(value=value):
                self.assertEqual(self.validate(value), [])


class ShellDepth(unittest.TestCase):
    def wrapped(self, command, depth):
        for _ in range(depth):
            command = "sh -c " + shlex.quote(command)
        return command

    def test_destructive_commands_never_become_allow_at_the_depth_limit(self):
        for depth in range(1, 7):
            with self.subTest(depth=depth):
                self.assertEqual(guard.decide_command(self.wrapped("git reset --hard", depth))[0], guard.ASK)

    def test_shallow_benign_commands_remain_allowed(self):
        for depth in range(4):
            self.assertEqual(guard.decide_command(self.wrapped("git status", depth))[0], guard.ALLOW)

    def test_unknown_deep_shells_ask_instead_of_claiming_safety(self):
        kind, reason = guard.decide_command(self.wrapped("git status", 4))
        self.assertEqual(kind, guard.ASK)
        self.assertIn("shell-depth", reason)
