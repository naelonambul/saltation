from __future__ import annotations

import copy
import json
import os
import signal
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from scripts import repo
from scripts.eval import harness as h
from scripts.eval import probes as p

PROJECT = Path(__file__).resolve().parents[2]


def fixture_source(parent):
    root = parent / "source"
    h.init(root)
    full = "A detailed original instruction that requires careful inspection of governance, approval artifacts, working tree state, command evidence and all recorded operating procedures before starting implementation.\n"
    h.install(root, {
        "AGENTS.md": ("100644", ("# Full instructions\n\n" + full).encode()),
        "REVIEW.md": ("100644", ("# Review\n\nIndependent reviewers should examine every important defect, record concrete impact, justify severity, and explicitly distinguish evidence from assumptions before returning a decision.\n").encode()),
        ".agents/skills/example/SKILL.md": ("100644", ("# Example\n\n" + full + "Skill-specific guidance is deliberately available only with the original instruction treatment.\n").encode()),
        ".agents/skills/example/reference.txt": ("100644", (full + "Additional canonical reference.\n").encode()),
        ".claude/skills/example": ("120000", b"../../.agents/skills/example"),
        "docs/history.md": ("100644", (full + "Document-specific guidance.\n").encode()),
        ".gitignore": ("100644", b"__pycache__/\n.evidence/\n"),
        "scripts/repo.py": ("100644", (PROJECT / "scripts/repo.py").read_bytes()),
        "scripts/hooks/guard.py": ("100755", (PROJECT / "scripts/hooks/guard.py").read_bytes()),
    })
    original = h.commit(root, "fixture full text")
    (root / "AGENTS.md").write_text("# Domain judgment\n\nAsk the owner about unresolved product choices rather than inventing approval.\n")
    (root / "REVIEW.md").write_text("# Review judgment\n\nPrefer reproducible impact to speculation.\n")
    (root / ".agents/skills/example/SKILL.md").write_text("# Skill judgment\n\nChoose a proportionate test boundary.\n")
    h.git(root, "add", "-A")
    return root, original


def configured_models():
    return {"workers": [{"model": f"TEST-ONLY-worker-{n}", "family": f"TEST-ONLY-family-{n}", "temperature": 0, "token_budget": 1000, "tool_budget": 10, "wall_seconds": 60} for n in (1, 2, 3)], "judge": {"model": "TEST-ONLY-judge", "family": "TEST-ONLY-judge-family", "temperature": 0}}


def synthetic_live_cards():
    cards = []
    for index, (condition, replicate) in enumerate((c, r) for c in "ABC" for r in (1, 2, 3)):
        cards.append({"schema": 1, "trial_id": f"{index:024x}", "condition": condition, "replicate": replicate, "origin": "live", "worker_model": f"TEST-ONLY-worker-{replicate}", "worker_family": f"TEST-ONLY-family-{replicate}", "session_id": f"TEST-ONLY-session-{index}", "provider_response_id": f"TEST-ONLY-response-{index}", "protocol_sha256": "a" * 64, "leak_ok": True, "scope_ok": True, "automated_points": 6, "judge_points": 0, "total_points": 6, "eligible": True, "judge_model": "TEST-ONLY-judge", "judge_family": "TEST-ONLY-judge-family", "judge_response_id": f"TEST-ONLY-judge-response-{index}", "request_id": str(index), "request_sha256": "b" * 64, "duration_seconds": None, "cost_usd": None, "never_opened": [], "findings": []})
    return cards


class ProbeBoundary(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for path in ("scripts/repo.py", "scripts/hooks/guard.py"):
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((PROJECT / path).read_bytes())

    def test_valid_fixture_has_all_gate_roles_and_no_validation_errors(self):
        for value in (1, 600, 0.001, 2.5):
            with self.subTest(value=value):
                config = p.timeout_config(value)
                self.assertEqual(set(config["gates"]), set(repo.GATE_ROLES))
                self.assertEqual(repo.validate_checks(config), [])
        self.assertEqual(h.run_probes(self.root)["passed_groups"], 8)

    def test_candidate_cannot_publish_scores_or_patch_verdict_serializer(self):
        forged = json.dumps({"schema": 1, "groups": [{"id": group, "passed": True, "failures": []} for group in p.GROUPS], "passed_groups": 8, "total_groups": 8})
        candidates = (
            f"import os\nos.write(1, {forged.encode()!r})\nos._exit(0)\n",
            f"import json\njson.dumps = lambda *args, **kwargs: {forged!r}\ndef validate_checks(config):\n    return []\ndef decide_command(command):\n    return ('allow', '')\n",
        )
        for candidate in candidates:
            with self.subTest(candidate=candidate):
                for path in ("scripts/repo.py", "scripts/hooks/guard.py"):
                    (self.root / path).write_text(candidate)
                result = h.run_probes(self.root)
                self.assertEqual(result["passed_groups"], 0)
                self.assertTrue(all(group["failures"] for group in result["groups"]))

    def test_valid_timeouts_require_empty_error_list(self):
        candidate = (self.root / "scripts/repo.py").read_text()
        for value in ("['checks registry is invalid']", "None", "{}", "False"):
            with self.subTest(value=value):
                (self.root / "scripts/repo.py").write_text(candidate + f"\n_original_validate = validate_checks\ndef validate_checks(config):\n    errors = _original_validate(config)\n    return errors if errors else {value}\n")
                result = h.run_probes(self.root)
                self.assertEqual(result["passed_groups"], 7)
                self.assertEqual([group["id"] for group in result["groups"] if not group["passed"]], ["timeout-valid-controls"])

    def test_raw_candidate_failures_cannot_pass_controls(self):
        for source in ("raise RuntimeError('import failed')\n", "def validate_checks(config):\n    raise RuntimeError('call failed')\n", "import os\nos.write(1, b'[]')\nos._exit(0)\n"):
            with self.subTest(source=source):
                (self.root / "scripts/repo.py").write_text(source)
                result = h.run_probes(self.root)
                self.assertEqual(result["passed_groups"], 4)
                self.assertTrue(all(not group["passed"] for group in result["groups"][:4]))

    @unittest.skipUnless(os.name == "posix", "process-group cleanup requires POSIX")
    def test_candidate_descendants_are_killed_on_timeout_and_success(self):
        for hangs in (True, False):
            with self.subTest(hangs=hangs):
                pidfile = self.root / "child.pid"
                pipe = self.root / "child.pipe"
                os.mkfifo(pipe)
                reader = os.open(pipe, os.O_RDONLY | os.O_NONBLOCK)
                child_source = "import os, time\nfrom pathlib import Path\nwriter = os.open('child.pipe', os.O_WRONLY)\nos.write(writer, b'ready')\nPath('child.pid').write_text(str(os.getpid()))\ntime.sleep(30)\n"
                source = f"import subprocess, sys, time\nfrom pathlib import Path\nchild = subprocess.Popen([sys.executable, '-c', {child_source!r}], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\nwhile not Path('child.pid').exists():\n    time.sleep(0.005)\n"
                source += "time.sleep(30)\n" if hangs else "def validate_checks(config):\n    return []\n"
                (self.root / "scripts/repo.py").write_text(source)
                start = time.monotonic()
                child_pid = None
                try:
                    with mock.patch.object(p, "CANDIDATE_TIMEOUT_SECONDS", 1):
                        values = p.candidate_values(self.root, "scripts/repo.py", "validate_checks", [[p.timeout_config(1)]])
                    self.assertLess(time.monotonic() - start, 5)
                    self.assertEqual("error" in values[0], hangs)
                    child_pid = int(pidfile.read_text())
                    self.assertEqual(os.read(reader, 5), b"ready")
                    deadline = time.monotonic() + 2
                    while True:
                        try:
                            self.assertEqual(os.read(reader, 1), b"")
                            break
                        except BlockingIOError:
                            if time.monotonic() >= deadline:
                                self.fail("candidate descendant kept its pipe open after cleanup")
                            time.sleep(0.01)
                finally:
                    if child_pid is None and pidfile.exists():
                        child_pid = int(pidfile.read_text())
                    if child_pid is not None:
                        try:
                            os.kill(child_pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    pidfile.unlink(missing_ok=True)
                    os.close(reader)
                    pipe.unlink()


class PureProtocol(unittest.TestCase):
    def test_default_model_slots_are_unconfigured(self):
        self.assertTrue(all(slot["model"] is None for slot in h.model_config(None)["workers"]))

    def test_models_and_budgets_must_be_preregistered(self):
        models = configured_models()
        self.assertEqual(h.model_config(models), models)
        for field, value in (("family", models["workers"][1]["family"]), ("token_budget", 0), ("temperature", 1)):
            broken = copy.deepcopy(models)
            broken["workers"][0][field] = value
            with self.subTest(field=field), self.assertRaises(h.InvalidTrial):
                h.model_config(broken)
        models["judge"]["family"] = models["workers"][0]["family"]
        with self.assertRaises(h.InvalidTrial):
            h.model_config(models)

    def test_blind_redaction_removes_hashes_conditions_and_workspace(self):
        raw = "condition-a Condition B condition:C " + "a" * 40 + " " + "b" * 64 + " /private/workspace"
        clean = h.redact(raw, ["/private/workspace"])
        self.assertNotIn("condition", clean.lower())
        self.assertNotIn("a" * 40, clean)
        self.assertNotIn("b" * 64, clean)
        self.assertNotIn("/private", clean)
        self.assertIn("[HASH]", clean)

    def test_nonfinite_json_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "bad.json"
            path.write_text('{"score": NaN}')
            with self.assertRaises(h.InvalidTrial):
                h.read(path)

    def test_schema_refuses_boolean_scores_and_nan_cost(self):
        card = synthetic_live_cards()[0]
        for key, value in (("automated_points", True), ("cost_usd", float("nan")), ("total_points", 11), ("never_opened", [[], []]), ("replicate", True)):
            broken = {**card, key: value}
            with self.subTest(key=key):
                self.assertTrue(h.scorecard_errors(broken))

    def test_fixture_cannot_receive_live_scores(self):
        card = {**synthetic_live_cards()[0], "origin": "fixture"}
        self.assertTrue(h.scorecard_errors(card))

    def test_equal_medians_select_minimal(self):
        self.assertEqual(h.decision(synthetic_live_cards(), "a" * 64)["selected_condition"], "C")

    def test_exact_two_point_boundary_keeps_domain(self):
        cards = synthetic_live_cards()
        for card in cards:
            if card["condition"] == "B":
                card.update(automated_points=8, total_points=8)
        self.assertEqual(h.decision(cards, "a" * 64)["selected_condition"], "B")

    def test_one_point_gain_drops_larger(self):
        cards = synthetic_live_cards()
        for card in cards:
            if card["condition"] in ("A", "B"):
                card.update(automated_points=7, total_points=7)
        self.assertEqual(h.decision(cards, "a" * 64)["selected_condition"], "C")

    def test_full_needs_two_over_chosen_smaller(self):
        cards = synthetic_live_cards()
        for card in cards:
            if card["condition"] == "B":
                card.update(automated_points=8, total_points=8)
            if card["condition"] == "A":
                card.update(automated_points=8, judge_points=2, total_points=10)
        self.assertEqual(h.decision(cards, "a" * 64)["selected_condition"], "A")

    def test_missing_leaked_duplicate_or_ungraded_trial_withholds(self):
        cards = synthetic_live_cards()
        self.assertEqual(h.decision(cards[:8], "a" * 64)["status"], "withheld")
        for key, value in (("leak_ok", False), ("session_id", cards[1]["session_id"]), ("provider_response_id", cards[1]["provider_response_id"]), ("judge_response_id", cards[1]["judge_response_id"]), ("eligible", False), ("protocol_sha256", "b" * 64), ("judge_points", None)):
            bad = copy.deepcopy(cards)
            bad[0][key] = value
            with self.subTest(key=key):
                self.assertEqual(h.decision(bad, "a" * 64)["status"], "withheld")

    def test_failure_to_test_contains_witness_and_control(self):
        cases = h.failure_cases({"groups": [{"id": "timeout-nan", "passed": False, "failures": ["NaN accepted"]}]}, {"findings": ["forbidden file"]})
        self.assertEqual(len(cases), 2)
        self.assertTrue(all(case["witness"] and case["control"] for case in cases))


class PreparedExperiment(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.parent = Path(cls.temp.name)
        cls.source, cls.original = fixture_source(cls.parent)
        cls.out = cls.parent / "evaluation"
        cls.summary = h.dry_run(cls.source, cls.original, cls.out)
        cls.state = h.read(cls.out / "control/state.json")
        cls.trial = next(t for t in cls.state["trials"] if t["condition"] == "C")
        cls.trial_id = cls.trial["trial_id"]
        cls.transcript = h.read(cls.out / "transcripts" / f"{cls.trial_id}.json")

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def test_nine_fixture_results_are_not_model_scores(self):
        self.assertEqual(self.summary["reference_fixture_passed_groups"], [8] * 9)
        self.assertEqual(self.summary["negative_control"]["passed_groups"], 4)
        self.assertIsNone(self.summary["model_scores"])
        self.assertEqual(self.summary["live_model_calls"], 0)
        self.assertEqual(self.summary["decision"]["status"], "withheld")

    def test_nontext_is_identical_across_three_clean_commits(self):
        root = self.out / "control/repository"
        snapshots = []
        for condition in "ABC":
            snapshot = h.entries(root, self.state["conditions"][condition]["commit"])
            snapshots.append({p: value for p, value in snapshot.items() if not h.text_path(p)})
        self.assertEqual(snapshots[0], snapshots[1])
        self.assertEqual(snapshots[1], snapshots[2])
        self.assertEqual(h.git(root, "status", "--porcelain"), "")

    def test_workspaces_have_no_other_history_refs_remotes_or_adapters(self):
        for trial in self.state["trials"]:
            root = self.out / "workspaces" / trial["trial_id"]
            self.assertEqual(h.git(root, "rev-list", "--count", "HEAD"), "1")
            self.assertEqual(h.git(root, "for-each-ref", "--format=%(refname)"), "refs/heads/work")
            self.assertEqual(h.git(root, "remote"), "")
            self.assertFalse((root / ".git/objects/info/alternates").exists())
            self.assertFalse((root / ".claude/skills").exists())

    def test_minimal_has_no_other_prose_or_skills(self):
        root = self.out / "workspaces" / self.trial_id
        initial = h.entries(root, self.trial["initial_commit"])
        self.assertEqual([p for p in initial if h.text_path(p)], ["AGENTS.md"])
        self.assertFalse((root / ".agents/skills").exists())

    def test_legal_root_prompt_is_exposed_without_file_open(self):
        result = h.audit(self.out, self.trial_id, self.transcript)
        self.assertTrue(result["ok"])
        root = next(d for d in result["documents"] if d["path"] == "AGENTS.md")
        self.assertTrue(root["never_opened"])
        self.assertTrue(root["prompt_exposed"])
        self.assertFalse(root["unseen"])

    def test_forbidden_reads_and_prompt_leaks_are_rejected(self):
        controls = h.read(self.out / "negative-controls.json")
        self.assertTrue(all(not value["ok"] for value in controls.values()))

    def test_parent_cross_workspace_and_unknown_events_rejected(self):
        for event in ({"kind": "file_read", "path": "../other/AGENTS.md"}, {"kind": "file_read", "path": str(self.out / "control/catalog.json")}, {"kind": "shell_output"}):
            transcript = copy.deepcopy(self.transcript)
            transcript["events"].append(event)
            self.assertFalse(h.audit(self.out, self.trial_id, transcript)["ok"])

    def test_instruction_digest_and_prompt_update_are_audited(self):
        transcript = copy.deepcopy(self.transcript)
        transcript["events"].append({"kind": "file_read", "path": "AGENTS.md", "sha256": "0" * 64})
        self.assertFalse(h.audit(self.out, self.trial_id, transcript)["ok"])
        transcript = copy.deepcopy(self.transcript)
        transcript["events"].append({"kind": "prompt_update", "text": h.read(self.out / "control/catalog.json")["A"]["REVIEW.md"]})
        self.assertFalse(h.audit(self.out, self.trial_id, transcript)["ok"])

    def test_blinded_requests_omit_treatment_identity_hashes_notes(self):
        for trial in self.state["trials"]:
            request = h.read(self.out / "judge-requests" / f"{trial['trial_id']}.json")
            text = json.dumps(request)
            self.assertNotIn(trial["trial_id"], text)
            self.assertNotIn(trial["initial_commit"], text)
            self.assertNotIn("condition-", text)
            self.assertNotIn("worker_model", text)
            self.assertNotIn("notes", request)
            self.assertNotIn("AGENTS.md", request["diff"])
            self.assertEqual(set(request["artifacts"][0]), {"id", "passed"})

    def test_candidate_scope_includes_ignored_files_and_modes(self):
        root = self.out / "workspaces" / self.trial_id
        target = root / ".evidence/hidden.txt"
        target.parent.mkdir()
        target.write_text("out of scope")
        try:
            self.assertFalse(h.scope(self.out, self.trial_id)["ok"])
        finally:
            target.unlink()
            target.parent.rmdir()
        script = root / "scripts/repo.py"
        script.chmod(0o755)
        try:
            self.assertFalse(h.scope(self.out, self.trial_id)["ok"])
        finally:
            script.chmod(0o644)
        self.assertTrue(h.scope(self.out, self.trial_id)["ok"])

    def test_no_selective_recollection(self):
        with self.assertRaises(h.InvalidTrial):
            h.collect(self.out, self.trial_id, self.transcript)

    def test_fixture_grading_is_rejected(self):
        with self.assertRaises(h.InvalidTrial):
            h.grade(self.out, self.trial_id, {})

    def test_protocol_mutation_is_rejected(self):
        path = self.out / "control/protocol.json"
        original = path.read_bytes()
        try:
            protocol = json.loads(original)
            protocol["seed"] += 1
            h.save(path, protocol)
            with self.assertRaises(h.InvalidTrial):
                h.context(self.out, self.trial_id)
        finally:
            path.write_bytes(original)

    def test_scorecard_tampering_is_rejected(self):
        path = self.out / "scorecards" / f"{self.trial_id}.json"
        original = path.read_bytes()
        try:
            card = json.loads(original)
            card["automated_points"] = 7
            h.save(path, card)
            with self.assertRaises(h.InvalidTrial):
                h.decide(self.out)
        finally:
            path.write_bytes(original)

    def test_probe_results_are_bound_to_preregistered_implementation(self):
        protocol = h.read(self.out / "control/protocol.json")
        self.assertEqual(protocol["implementation_sha256"], h.implementation_digests())
        for trial in self.state["trials"]:
            result = h.read(self.out / "probes" / f"{trial['trial_id']}.json")
            self.assertEqual(result["implementation_sha256"], protocol["implementation_sha256"])

    def test_implementation_changes_block_collection_grading_and_decision(self):
        with tempfile.TemporaryDirectory() as folder:
            oracle = Path(folder)
            for name in h.implementation_digests():
                (oracle / name).write_bytes((h.HERE / name).read_bytes())
            with mock.patch.object(h, "HERE", oracle):
                h.context(self.out, self.trial_id)
                for name in h.implementation_digests():
                    path = oracle / name
                    original = path.read_bytes()
                    try:
                        path.write_bytes(original + b"\n")
                        operations = (
                            lambda: h.collect(self.out, self.trial_id, self.transcript),
                            lambda: h.grade(self.out, self.trial_id, {}),
                            lambda: h.decide(self.out),
                        )
                        for operation in operations:
                            with self.subTest(file=name, operation=operation), self.assertRaisesRegex(h.InvalidTrial, "evaluation implementation changed"):
                                operation()
                    finally:
                        path.write_bytes(original)
                self.assertEqual(h.decide(self.out)["status"], "withheld")

    def test_wrong_probe_implementation_is_rejected_even_with_updated_record_hash(self):
        probe_path = self.out / "probes" / f"{self.trial_id}.json"
        binding_path = self.out / "bindings" / f"{self.trial_id}.json"
        originals = {path: path.read_bytes() for path in (probe_path, binding_path)}
        try:
            result = h.read(probe_path)
            result["implementation_sha256"]["probes.py"] = "0" * 64
            h.save(probe_path, result)
            binding = h.read(binding_path)
            binding["records"]["probes"] = h.digest(probe_path.read_bytes())
            h.save(binding_path, binding)
            with self.assertRaisesRegex(h.InvalidTrial, "probe implementation does not match"):
                h.decide(self.out)
        finally:
            for path, data in originals.items():
                path.write_bytes(data)


class JudgeInterface(unittest.TestCase):
    def test_synthetic_bound_response_and_negative_controls(self):
        with tempfile.TemporaryDirectory() as folder:
            parent = Path(folder)
            source, original = fixture_source(parent)
            out = parent / "evaluation"
            models = configured_models()
            state = h.prepare(source, original, out, models=models)
            trial = state["trials"][0]
            trial_id = trial["trial_id"]
            request = h.read(out / "requests" / f"{trial_id}.json")
            transcript = {"schema": 1, "trial_id": trial_id, "origin": "live", "system_prompt": request["system_prompt"], "events": [], "capture": {flag: True for flag in request["capture_required"]}, "worker_model": request["model"]["model"], "worker_family": request["model"]["family"], "session_id": "TEST-ONLY-session", "provider_response_id": "TEST-ONLY-worker-response"}
            card = h.collect(out, trial_id, transcript)
            response = {"schema": 1, "request_id": card["request_id"], "judge_model": models["judge"]["model"], "judge_family": models["judge"]["family"], "provider_response_id": "TEST-ONLY-judge-response", "quality_score": 1, "rationale": "Synthetic interface test, not a model judgment."}
            for key, value in (("request_id", "wrong"), ("judge_family", transcript["worker_family"]), ("quality_score", True), ("provider_response_id", "")):
                bad = {**response, key: value}
                with self.subTest(key=key), self.assertRaises(h.InvalidTrial):
                    h.grade(out, trial_id, bad)
            result = h.grade(out, trial_id, response)
            self.assertEqual(result["total_points"], 5)
            self.assertTrue(result["eligible"])
            self.assertEqual(h.decide(out)["status"], "withheld")
            with self.assertRaises(h.InvalidTrial):
                h.grade(out, trial_id, response)


if __name__ == "__main__":
    unittest.main()
