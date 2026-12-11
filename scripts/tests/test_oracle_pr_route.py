from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
WORKFLOW = SCRIPTS.parent / ".github/workflows/repository.yml"
sys.path.insert(0, str(SCRIPTS))
from oracle_pr_route import classify, classify_local


class OraclePrRoute(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "git"
        self.root.mkdir()
        self.output = Path(directory.name) / "outputs"
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "fixture@example.test")
        self.git("config", "user.name", "Git Fixture")
        self.write("README.md", "base\n")
        self.write("docs/old.md", "original guide\n")
        self.write("bank/src/main.rs", "existing code\n")
        self.commit()
        self.git("switch", "-qc", "pr")

    def git(self, *args):
        return subprocess.run(
            ["git", *args], cwd=self.root, check=True, capture_output=True, text=True,
        ).stdout.strip()

    def write(self, path, content="changed\n"):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(content)
        return file

    def commit(self, allow_empty=False):
        self.git("add", "-A")
        args = ["commit", "-qm", "fixture"]
        if allow_empty:
            args.append("--allow-empty")
        self.git(*args)
        return self.git("rev-parse", "HEAD")

    def install_classifier(self):
        self.write("scripts/oracle_pr_route.py", (SCRIPTS / "oracle_pr_route.py").read_text())

    def candidate(self, *, allow_empty=False, extra=None, restore=None, classifier_on_base=False):
        head = self.commit(allow_empty)
        self.git("switch", "-q", "main")
        self.write("docs/base-branch.md", "base branch moved\n")
        if classifier_on_base:
            self.install_classifier()
        base = self.commit()
        self.git("merge", "--no-ff", "--no-commit", head)
        if extra:
            self.write(extra)
        if restore:
            self.git("restore", "--source=main", "--staged", "--worktree", restore)
        candidate = self.commit()
        return base, head, candidate

    def decide(self, commits, *, event="pull_request"):
        return classify(self.root, event, *commits)

    def test_guide_ignores_unrelated_base_movement(self):
        self.write("docs/guides/agent.md")
        mode, reason = self.decide(self.candidate())
        self.assertEqual(mode, "docs-only")
        self.assertIn("docs/guides/agent.md", reason)
        self.assertNotIn("docs/base-branch.md", reason)

    def write_csv_docs(self):
        for name in ("mydata-dictionary-typed", "mydata-dictionary-untyped", "open-banking-api-v1-and-v3.3.6"):
            self.write(f"docs/{name}.csv", "\ufeffname,description\nfield,필드\n")

    def test_csv_and_supported_nested_formats_are_documentation(self):
        self.write_csv_docs()
        nested = ("guide.md", "guide.rst", "guide.adoc", "notes.txt", "fields.tsv",
                  "reference.PDF", "reference.docx", "reference.XLSX", "reference.pptx")
        for name in nested:
            self.write(f"docs/guides/nested/{name}")
        mode, reason = self.decide(self.candidate())
        self.assertEqual(mode, "docs-only")
        self.assertEqual(reason.count(".csv"), 3)
        for name in nested:
            self.assertIn(f"docs/guides/nested/{name}", reason)

    def test_csv_mixed_with_code_requires_full(self):
        self.write_csv_docs()
        self.write("bank/src/main.rs")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_local_clean_committed_csv(self):
        self.write_csv_docs()
        self.commit()
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "docs-only")
        self.write("scratch.txt")
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "full")

    def test_local_committed_mixed_change(self):
        self.write_csv_docs()
        self.write("bank/src/main.rs")
        self.commit()
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "full")

    def test_main_single_commit_csv(self):
        self.git("switch", "-q", "main")
        previous = self.git("rev-parse", "HEAD")
        self.write_csv_docs()
        tip = self.commit()
        self.assertEqual(self.decide((previous, tip, tip), event="push")[0], "docs-only")

    def test_main_rejects_mixed_non_linear_and_former_packet_paths(self):
        changes = {
            "mixed": ("bank/src/main.rs",),
            "former packet": ("changes/other/change.json",),
            "unknown type": ("docs/assets/script.svg",),
        }
        self.git("switch", "-q", "main")
        base = self.git("rev-parse", "HEAD")
        for case, paths in changes.items():
            with self.subTest(case=case):
                self.git("reset", "--hard", base)
                self.write_csv_docs()
                for path in paths:
                    self.write(path)
                tip = self.commit()
                self.assertEqual(self.decide((base, tip, tip), event="push")[0], "full")
        self.git("reset", "--hard", base)
        self.write("docs/first.csv")
        self.commit()
        self.write("docs/second.csv")
        tip = self.commit()
        self.assertEqual(self.decide((base, tip, tip), event="push")[0], "full")

    def test_document_rename_under_docs(self):
        self.git("mv", "docs/old.md", "docs/new.md")
        mode, reason = self.decide(self.candidate())
        self.assertEqual(mode, "docs-only")
        self.assertIn("docs/old.md", reason)
        self.assertIn("docs/new.md", reason)

    def test_code_renamed_into_docs_requires_oci(self):
        self.git("mv", "bank/src/main.rs", "docs/sample.md")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_deleted_code_with_doc_requires_oci(self):
        self.git("rm", "bank/src/main.rs")
        self.write("docs/README.md")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_any_unapproved_path_in_a_mixed_pr_requires_oci(self):
        for path in (
            "bank/src/main.rs", ".github/workflows/repository.yml", "checks.json",
            "intent.md", "AGENTS.md", "docs/script.sh", "unmapped.txt",
            "README.md", "README.ko.md", "docsish/reference.csv", "docs/no-extension",
            "docs/assets/figure.png", "docs/reference.md.exe",
            "changes/other/plan.md", "changes/other/review.md", "changes/docs-guide/spec.md",
        ):
            with self.subTest(path=path):
                self.write("docs/README.md")
                file = self.root / path
                old = file.read_bytes() if file.exists() else None
                self.write(path)
                tip = self.git("rev-parse", "HEAD")
                base = self.git("rev-parse", "main")
                self.assertEqual(self.decide(self.candidate())[0], "full")
                self.git("reset", "--hard", base)
                self.git("switch", "-q", "pr")
                self.git("reset", "--hard", tip)
                if old is not None:
                    self.assertEqual(file.read_bytes(), old)

    def test_packet_only_requires_oci(self):
        self.write("changes/docs-guide/plan.md")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_executable_doc_requires_oci(self):
        self.write("docs/old.md").chmod(0o755)
        self.git("update-index", "--chmod=+x", "docs/old.md")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_symlink_in_docs_requires_oci(self):
        (self.root / "docs/new.md").symlink_to("../bank/src/main.rs")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_change_present_only_in_merge_candidate_requires_oci(self):
        self.write("docs/README.md")
        self.assertEqual(self.decide(self.candidate(extra="bank/src/main.rs"))[0], "full")

    def test_change_present_only_in_pr_head_requires_oci(self):
        self.write("docs/README.md")
        self.write("bank/src/main.rs")
        mode, reason = self.decide(self.candidate(restore="bank/src/main.rs"))
        self.assertEqual(mode, "full")
        self.assertIn("bank/src/main.rs", reason)

    def test_empty_comparison_requires_oci(self):
        self.assertEqual(self.decide(self.candidate(allow_empty=True))[0], "full")

    def test_non_pr_missing_and_mismatching_identities_require_oci(self):
        self.write("docs/README.md")
        base, head, candidate = self.candidate()
        for commits, event in (
            ((base, head, candidate), "push"),
            ((base, head, candidate), "schedule"),
            (("", head, candidate), "pull_request"),
            (("f" * 40, head, candidate), "pull_request"),
            ((head, base, candidate), "pull_request"),
            ((base, head, head), "pull_request"),
        ):
            with self.subTest(commits=commits, event=event):
                self.assertEqual(self.decide(commits, event=event)[0], "full")

    def test_git_error_requires_oci(self):
        self.write("docs/README.md")
        commits = self.candidate()
        (self.root / ".git").rename(self.root / "git-backup")
        self.assertEqual(self.decide(commits)[0], "full")

    def route_v3(self, *args):
        output = subprocess.check_output([sys.executable, str(SCRIPTS / "oracle_pr_route.py"),
                                          "--format", "route-v3", *args], cwd=self.root)
        return json.loads(output)

    def test_component_routes(self):
        keys = set("rust_bank rust_generator rust_loadtest web python oracle compose_preflight".split())
        cases = {
            "docs/file.md": "", "bank/crates/saltation-ids/file": "rust_bank python",
            "bank/file": "rust_bank python compose_preflight oracle", "generator/file": "rust_generator compose_preflight oracle",
            "loadtest/file": "rust_loadtest", "web/file": "web oracle", "pipelines/file": "python compose_preflight",
            "ml/file": "python rust_bank", "infra/file": "compose_preflight oracle python",
            "pipelines/file loadtest/file": "python compose_preflight rust_loadtest",
            "bank/file generator/file loadtest/file web/file ml/file": " ".join(keys),
            "bank/src/main.rs": "rust_bank python compose_preflight oracle",
            "web/bad\tname": " ".join(keys),
        }
        for path in ("contracts/file", "scripts/oracle_pr_route.py", ".github/workflows/repository.yml",
                     "unknown/file", "docs/executable.md", "web/link", ""):
            cases[path] = " ".join(keys)
        for paths, expected in cases.items():
            with self.subTest(paths=paths):
                self.git("switch", "-qC", "pr", "main")
                for path in paths.split(" ") if paths else ():
                    file = self.write(path)
                    if path in ("docs/executable.md", "bank/src/main.rs"):
                        file.chmod(0o755)
                    if path == "web/link":
                        file.unlink()
                        file.symlink_to("missing")
                base, head, candidate = self.candidate(allow_empty=True)
                def decide(event, base_sha):
                    return self.route_v3("--event", event, "--base", base_sha, "--head", head, "--candidate", candidate)
                result = decide("pull_request", base)
                enabled = set(expected.split())
                self.assertEqual(result["groups"], {k: k in enabled for k in keys})
                self.assertEqual(result["mode"], "full" if enabled == keys else "component" if enabled else "docs-only")
                if paths == "docs/file.md":
                    self.assertEqual(decide("push", base)["mode"], "full")
                    self.assertEqual(decide("pull_request", head)["mode"], "full")
                    self.write("dirty")
                    self.assertEqual(self.route_v3("--local-change", "test")["mode"], "full")
                    (self.root / "dirty").unlink()
                self.git("checkout", "--detach", head)
                push = self.route_v3("--event", "push", "--base", self.git("rev-parse", "HEAD^"),
                                     "--head", head, "--candidate", head)
                self.assertEqual(push["groups"], result["groups"])
                self.assertEqual(push["mode"], result["mode"])
                self.git("switch", "main")
                self.git("reset", "--hard", base + "^")

    def run_routing_step(self, name, commits, *, event="pull_request", trusted=True):
        base, head, candidate = commits
        output = self.output
        output.unlink(missing_ok=True)
        step = re.search(
            rf"(?m)^      - name: {re.escape(name)}\n(?:        [^\n]*\n)*?        run: \|\n((?:          .*\n)+)",
            WORKFLOW.read_text(),
        ).group(1)
        script = textwrap.dedent(step)
        env = {
            **os.environ,
            "GITHUB_EVENT_NAME": event,
            "GITHUB_SHA": candidate,
            "ROUTE_BASE_SHA": base,
            "ROUTE_HEAD_SHA": head,
            "ROUTE_TRUSTED": str(trusted).lower(),
            "GITHUB_OUTPUT": str(output),
            "ORACLE_MODE": "not-applicable" if name.startswith("Confirm") else "",
        }
        return subprocess.run(["bash", "-e", "-c", script], cwd=self.root, env=env, capture_output=True, text=True)

    def guardrails_workflow_decision(self, commits, event="pull_request", trusted=True):
        result = self.run_routing_step("Select verification mode", commits, event=event, trusted=trusted)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = self.output.read_text().splitlines()
        mode = lines[0]
        keys = "rust_bank rust_generator rust_loadtest web python oracle compose_preflight".split()
        enabled = keys if mode == "mode=full" else ["rust_bank", "python", "oracle", "compose_preflight"] if mode == "mode=component" else []
        self.assertEqual(lines[1:], [f"run_{k}={str(k in enabled).lower()}" for k in keys])
        return mode + "\n"

    def test_oracle_confirmation_fails_when_the_base_rejects_docs_only(self):
        self.write("docs/README.md")
        self.write("bank/src/main.rs")
        commits = self.candidate(classifier_on_base=True)
        result = self.run_routing_step("Confirm Oracle routing decision", commits)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Oracle verification required", result.stderr)
        self.assertNotIn("not applicable", result.stdout)

    def test_base_protocol_negotiation(self):
        legacy = """import argparse
parser = argparse.ArgumentParser()
for name in ("event", "base", "head", "candidate"):
    parser.add_argument("--" + name)
parser.parse_args()
print("docs-only-v2")
"""
        for program, mode in ((legacy, "docs-only"), ("print('docs-only-v2')", "full"),
                              ("print('{}')", "full"), ("raise SystemExit(2)", "full")):
            with self.subTest(program=program):
                self.git("switch", "-q", "main")
                self.write("scripts/oracle_pr_route.py", program)
                self.commit()
                self.git("switch", "-qC", "pr", "main")
                self.write("docs/file.md")
                commits = self.candidate()
                self.assertEqual(self.guardrails_workflow_decision(commits), f"mode={mode}\n")
                confirmation = self.run_routing_step("Confirm Oracle routing decision", commits)
                self.assertEqual(confirmation.returncode == 0, mode == "docs-only")
                self.write("docs/push.md")
                tip = self.commit()
                push = (commits[2], tip, tip)
                self.assertEqual(self.guardrails_workflow_decision(push, event="push"), f"mode={mode}\n")
                self.git("reset", "--hard", commits[0] + "^^")

    def test_pr_with_no_base_classifier_requires_oci(self):
        self.write("docs/README.md")
        self.assertEqual(self.guardrails_workflow_decision(self.candidate()), "mode=full\n")

    def test_guardrails_workflow_accepts_real_documentation_change(self):
        self.write_csv_docs()
        commits = self.candidate(classifier_on_base=True)
        output = self.guardrails_workflow_decision(commits)
        self.assertEqual(output, "mode=docs-only\n")

    def test_workflow_requires_component_for_mixed_change(self):
        self.write_csv_docs()
        self.write("bank/src/main.rs")
        commits = self.candidate(classifier_on_base=True)
        output = self.guardrails_workflow_decision(commits)
        self.assertEqual(output, "mode=component\n")

    def test_workflow_requires_full_for_untrusted_pr_base(self):
        self.write_csv_docs()
        commits = self.candidate(classifier_on_base=True)
        output = self.guardrails_workflow_decision(commits, trusted=False)
        self.assertEqual(output, "mode=full\n")

    def test_workflow_requires_full_for_older_classifier_protocol(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        self.write("scripts/oracle_pr_route.py", "print('docs-only-v1')\n")
        self.commit()
        self.git("switch", "-qC", "pr", "main")
        self.write("README.md")
        output = self.guardrails_workflow_decision(self.candidate())
        self.assertEqual(output, "mode=full\n")

    def test_guardrails_workflow_routes_main_push_only_when_trusted(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        before = self.commit()
        self.write_csv_docs()
        tip = self.commit()
        commits = (before, tip, tip)
        self.assertEqual(self.guardrails_workflow_decision(commits, event="push"), "mode=docs-only\n")
        self.write("bank/src/main.rs")
        second = self.commit()
        self.assertEqual(self.guardrails_workflow_decision((tip, second, second), event="push"), "mode=component\n")
        self.assertEqual(self.guardrails_workflow_decision((before, second, second), event="push"), "mode=full\n")
        self.git("checkout", "--detach", tip)
        output = self.guardrails_workflow_decision(commits, event="push", trusted=False)
        self.assertEqual(output, "mode=full\n")

    def test_guardrails_workflow_falls_back_for_failed_or_unexpected_classifier_output(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        for program in ("raise SystemExit(2)", "print('docs-only\\nextra')"):
            with self.subTest(program=program):
                self.write("scripts/oracle_pr_route.py", program)
                base = self.commit()
                self.write("docs/README.md", program)
                tip = self.commit()
                self.assertEqual(self.guardrails_workflow_decision((base, tip, tip), event="push"), "mode=full\n")

    def test_guardrails_workflow_does_not_execute_candidate_classifier(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        self.commit()
        self.git("switch", "-qC", "pr", "main")
        self.write("docs/README.md")
        self.write("bank/src/main.rs")
        self.write("scripts/oracle_pr_route.py", "print('docs-only-v2')\n")
        commits = self.candidate()
        self.assertEqual(self.guardrails_workflow_decision(commits), "mode=full\n")
