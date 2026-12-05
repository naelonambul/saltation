import copy
import json
import os
import signal
import subprocess
import sys
import time
import unittest

from scripts import contracts
from scripts.tests.support import RepoCase


def brief():
    return {"schema": 1, "goal": "Return a literal result", "files": ["src/a.py"], "protected": {}, "read": ["src/a.py"], "verify": [{"argv": [sys.executable, "-c", "print('ok')"], "cwd": ".", "timeout_seconds": 10, "exit_code": 0, "stdout": "ok\n"}]}


class WorkerSchema(unittest.TestCase):
    def parse(self, data=None):
        return contracts.Worker.parse(data or brief(), ["src/**"])

    def test_valid_closed_brief_parses(self):
        self.assertEqual(self.parse().files, ("src/a.py",))

    def test_missing_fields_and_placeholders_fail(self):
        for edit in (lambda d: d.pop("verify"), lambda d: d.update(goal="<goal>"), lambda d: d.update(schema=True)):
            data = brief()
            edit(data)
            with self.assertRaises(contracts.InvalidContract):
                self.parse(data)

    def test_scope_escape_governance_edit_and_duplicates_fail(self):
        for files in (["../outside"], ["checks.json"], ["changes/x/plan.md"], ["src/a.py", "src/a.py"], ["other/x.py"], ["src/*.py"]):
            data = brief()
            data["files"] = files
            with self.subTest(files=files), self.assertRaises(contracts.InvalidContract):
                self.parse(data)

    def test_protected_cannot_overlap_files(self):
        data = brief()
        data["protected"] = {"src/a.py": "sha256:" + "0" * 64}
        with self.assertRaises(contracts.InvalidContract):
            self.parse(data)

    def test_verify_rejects_shell_string_nonfinite_and_boolean_timeout(self):
        for key, value in (("argv", "python3 -V"), ("timeout_seconds", float("nan")), ("timeout_seconds", float("inf")), ("timeout_seconds", True), ("exit_code", True), ("cwd", "../other")):
            data = brief()
            data["verify"][0][key] = value
            with self.subTest(key=key, value=value), self.assertRaises(contracts.InvalidContract):
                self.parse(data)

    def test_parallel_workers_must_be_disjoint(self):
        first = self.parse()
        data = brief()
        data["files"] = ["src/b.py"]
        self.assertTrue(contracts.disjoint([first, self.parse(data)]))
        self.assertFalse(contracts.disjoint([first, first]))


class WorkerAcceptance(RepoCase):
    def test_protected_snapshot_covers_bytes_and_mode(self):
        self.write("tests/oracle.py", "assert True\n")
        first = contracts.snapshot(self.root, "tests/oracle.py")
        (self.root / "tests/oracle.py").chmod(0o755)
        self.assertNotEqual(first, contracts.snapshot(self.root, "tests/oracle.py"))

    def test_undeclared_changes_and_protected_tampering_fail(self):
        self.write("src/a.py", "x = 1\n")
        self.write("tests/oracle.py", "assert True\n")
        base = self.commit("dispatch")
        data = brief()
        data["protected"] = {"tests/oracle.py": contracts.snapshot(self.root, "tests/oracle.py")}
        worker = contracts.Worker.parse(data, ["src/**"])
        self.write("src/a.py", "x = 2\n")
        self.assertEqual(contracts.audit_worker(self.root, worker, base), [])
        self.write("tests/oracle.py", "pass\n")
        findings = contracts.audit_worker(self.root, worker, base)
        self.assertEqual(len(findings), 2)

    def test_untracked_and_deleted_files_are_seen(self):
        self.write("src/a.py", "x = 1\n")
        base = self.commit("dispatch")
        (self.root / "src/a.py").unlink()
        self.write("extra.py", "x = 2\n")
        self.assertEqual(contracts.changed(self.root, base), {"src/a.py", "extra.py"})

    def test_worker_commit_and_branch_switch_are_not_accepted(self):
        base = self.git("rev-parse", "HEAD")
        worker = contracts.Worker.parse(brief(), ["src/**"])
        self.git("switch", "-q", "-c", "worker-branch")
        self.assertIn("worker changed branch", contracts.audit_worker(self.root, worker, base, "main"))
        self.commit("unauthorized commit")
        self.assertTrue(any("changed HEAD" in p for p in contracts.audit_worker(self.root, worker, base)))

    def test_symlink_escape_fails(self):
        (self.root / "escape").symlink_to(self.root.parent, target_is_directory=True)
        with self.assertRaises(contracts.InvalidContract):
            contracts.inside(self.root, "escape/outside")

    def test_exact_command_result_is_rerun_not_trusted(self):
        worker = contracts.Worker.parse(brief(), ["src/**"])
        self.assertTrue(contracts.execute(self.root, worker.verify)[0]["passed"])
        data = brief()
        data["verify"][0]["stdout"] = "invented\n"
        self.assertFalse(contracts.execute(self.root, contracts.Worker.parse(data, ["src/**"]).verify)[0]["passed"])

    def test_failed_or_timed_out_command_is_not_accepted(self):
        data = brief()
        data["verify"][0].update(argv=[sys.executable, "-c", "import time; time.sleep(10)"], timeout_seconds=0.02)
        self.assertFalse(contracts.execute(self.root, contracts.Worker.parse(data, ["src/**"]).verify)[0]["passed"])

    def test_timeout_prevents_descendant_side_effect_after_return(self):
        child = "\n".join((
            "import os, time",
            "from pathlib import Path",
            "Path('child-ready').write_text(str(os.getpid()))",
            "deadline = time.monotonic() + 2",
            "while not Path('release-child').exists() and time.monotonic() < deadline:",
            "    time.sleep(0.01)",
            "if Path('release-child').exists():",
            "    Path('child-effect').write_text('changed after verification')",
        ))
        parent = "\n".join((
            "import subprocess, sys, time",
            f"subprocess.Popen([sys.executable, '-c', {child!r}], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)",
            "time.sleep(2)",
        ))
        command = contracts.Command((sys.executable, "-c", parent), ".", 0.5, 0, "")
        try:
            result = contracts.execute(self.root, (command,))[0]
            self.assertFalse(result["passed"])
            self.assertIn("timed out", result["error"])
            self.assertTrue((self.root / "child-ready").is_file(), "descendant must start before timeout")
            self.write("release-child", "release")
            deadline = time.monotonic() + 0.3
            while time.monotonic() < deadline and not (self.root / "child-effect").exists():
                time.sleep(0.01)
            self.assertFalse((self.root / "child-effect").exists(), "descendant wrote after verifier returned")
        finally:
            ready = self.root / "child-ready"
            if ready.exists():
                try:
                    os.kill(int(ready.read_text()), signal.SIGKILL)
                except ProcessLookupError:
                    pass
        control = subprocess.run([sys.executable, "-c", child], cwd=self.root, capture_output=True, timeout=2)
        self.assertEqual(control.returncode, 0, control.stderr)
        self.assertEqual(self.read("child-effect"), "changed after verification")


    def test_verification_cannot_mutate_the_accepted_source(self):
        self.write("src/a.py", "x = 1\n")
        base = self.commit("dispatch")
        data = brief()
        data["verify"][0].update(argv=[sys.executable, "-c", "from pathlib import Path; Path('src/a.py').write_text('x = 9\\n'); print('ok')"])
        result = contracts.accept_worker(self.root, contracts.Worker.parse(data, ["src/**"]), base, "main", True)
        self.assertFalse(result["ok"])
        self.assertIn("worker or protected bytes changed during verification", result["findings"])

    def test_acceptance_requires_executed_exact_checks(self):
        self.write("src/a.py", "x = 1\n")
        base = self.commit("dispatch")
        worker = contracts.Worker.parse(brief(), ["src/**"])
        self.assertFalse(contracts.accept_worker(self.root, worker, base, "main", False)["ok"])
        self.assertTrue(contracts.accept_worker(self.root, worker, base, "main", True)["ok"])


class ReviewSchema(unittest.TestCase):
    def record(self):
        return {"schema": 1, "reviewed_commit": "0" * 40, "evidence": [".evidence/run/evidence.json"], "findings": [], "conclusion": "no-findings"}

    def finding(self):
        return {"severity": "Nit", "file": "src/a.py", "line": 1, "problem": "Duplicate name", "impact": "Confusing caller", "fix": "Rename it", "disposition": "fixed", "reason": "Updated caller"}

    def test_empty_findings_are_valid_without_a_quota(self):
        contracts.review(self.record())

    def test_six_nits_unknown_fields_and_inconsistent_conclusion_fail(self):
        data = self.record()
        data["findings"] = [self.finding() for _ in range(6)]
        data["conclusion"] = "findings"
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(data)
        data = self.record()
        data["notes"] = "unsupported"
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(data)
        data = self.record()
        data["conclusion"] = "findings"
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(data)

    def test_evidence_must_be_a_confined_repo_record(self):
        data = self.record()
        data["evidence"] = ["../evidence.json"]
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(data)


class ReviewEvidence(RepoCase):
    def setUp(self):
        super().setUp()
        self.write_checks([{"id": "proof", "argv": [sys.executable, "-c", "print('proof')"], "cwd": ".", "timeout_seconds": 10, "paths": ["**"]}])
        self.write(".gitignore", ".evidence/\n")
        self.revision = self.commit("reviewable")
        run = self.run_repo("verify", "--full", "--json")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.evidence = json.loads(run.stdout)
        self.rel = f".evidence/{self.evidence['run_id']}/evidence.json"
        self.record = {"schema": 1, "reviewed_commit": self.revision, "evidence": [self.rel], "findings": [], "conclusion": "no-findings"}

    def test_clean_commit_and_complete_native_evidence_validate(self):
        self.assertEqual(contracts.commit_digest(self.root, self.revision), self.evidence["source"]["tree_sha256"])
        contracts.review(self.record, self.root)

    def test_stale_log_or_partial_evidence_fails(self):
        log = self.evidence["checks"][0]["log"]
        self.write(log, "tampered\n")
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(self.record, self.root)

    def test_execution_settings_and_success_exit_must_match(self):
        for field, value in (("cwd", "wrong-directory"), ("cwd", None), ("timeout_seconds", 0.001), ("timeout_seconds", None), ("exit_code", 23), ("exit_code", None), ("exit_code", False), ("exit_code", 0.0)):
            evidence = copy.deepcopy(self.evidence)
            evidence["checks"][0][field] = value
            self.write(self.rel, json.dumps(evidence))
            with self.subTest(field=field, value=value), self.assertRaises(contracts.InvalidContract):
                contracts.review(self.record, self.root)
        self.write(self.rel, json.dumps(self.evidence))
        contracts.review(self.record, self.root)

    def test_wrong_commit_and_group_filtered_run_fail(self):
        self.evidence["complete"] = False
        self.write(self.rel, json.dumps(self.evidence))
        with self.assertRaises(contracts.InvalidContract):
            contracts.review(self.record, self.root)
