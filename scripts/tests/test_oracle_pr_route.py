from __future__ import annotations

import os
import re
import shlex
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
        self.body = Path(directory.name) / "body"
        self.body.write_text("Change-ID: docs-guide\n")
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
        for name in ("oracle_pr_route.py", "repo.py"):
            self.write(f"scripts/{name}", (SCRIPTS / name).read_text())

    def candidate(self, *, allow_empty=False, extra=None, classifier_on_base=False):
        head = self.commit(allow_empty)
        self.git("switch", "-q", "main")
        self.write("docs/base-branch.md", "base branch moved\n")
        if classifier_on_base:
            self.install_classifier()
        base = self.commit()
        self.git("merge", "--no-ff", "--no-commit", head)
        if extra:
            self.write(extra)
        candidate = self.commit()
        return base, head, candidate

    def decide(self, commits, *, event="pull_request"):
        return classify(self.root, event, *commits, self.body)

    def test_guide_and_active_packet(self):
        self.write("docs/guides/agent.md")
        self.write("changes/docs-guide/change.json", "{}\n")
        self.write("changes/docs-guide/plan.md")
        self.write("changes/docs-guide/review.md")
        mode, reason = self.decide(self.candidate())
        self.assertEqual(mode, "docs-only")
        self.assertIn("docs/guides/agent.md", reason)
        self.assertIn("changes/docs-guide/review.md", reason)
        self.assertNotIn("docs/base-branch.md", reason)

    def write_csv_packet(self):
        for name in ("mydata-dictionary-typed", "mydata-dictionary-untyped", "open-banking-api-v1-and-v3.3.6"):
            self.write(f"docs/{name}.csv", "\ufeffname,description\nfield,필드\n")
        for name in ("change.json", "plan.md", "review.md"):
            self.write(f"changes/docs-guide/{name}")

    def test_csv_packet_and_supported_nested_formats_are_documentation(self):
        self.write_csv_packet()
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
        self.write_csv_packet()
        self.write("bank/src/main.rs")
        self.assertEqual(self.decide(self.candidate())[0], "full")

    def test_local_clean_committed_csv_and_active_packet(self):
        self.write_csv_packet()
        self.commit()
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "docs-only")
        self.assertEqual(classify_local(self.root, "other")[0], "full")
        self.write("scratch.txt")
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "full")

    def test_local_committed_mixed_change(self):
        self.write_csv_packet()
        self.write("bank/src/main.rs")
        self.commit()
        self.assertEqual(classify_local(self.root, "docs-guide")[0], "full")

    def test_main_single_commit_csv_packet(self):
        self.git("switch", "-q", "main")
        previous = self.git("rev-parse", "HEAD")
        self.write_csv_packet()
        tip = self.commit()
        self.body.unlink()
        self.assertEqual(self.decide((previous, tip, tip), event="push")[0], "docs-only")

    def test_main_rejects_mixed_non_linear_and_multiple_packet_updates(self):
        changes = {
            "mixed": ("bank/src/main.rs",),
            "multiple packets": ("changes/other/change.json",),
            "unknown type": ("docs/assets/script.svg",),
        }
        self.git("switch", "-q", "main")
        base = self.git("rev-parse", "HEAD")
        for case, paths in changes.items():
            with self.subTest(case=case):
                self.git("reset", "--hard", base)
                self.write_csv_packet()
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

    def test_review_record_with_code_changes_requires_oci(self):
        self.write("docs/README.md")
        self.write("changes/docs-guide/review.md")
        self.write("bank/src/main.rs")
        self.assertEqual(self.decide(self.candidate())[0], "full")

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
        self.body.unlink()
        self.assertEqual(self.decide((base, head, candidate))[0], "full")

    def test_git_error_requires_oci(self):
        self.write("docs/README.md")
        commits = self.candidate()
        (self.root / ".git").rename(self.root / "git-backup")
        self.assertEqual(self.decide(commits)[0], "full")

    def status_workflow_decision(self, commits, event="pull_request", trusted=True):
        base, head, candidate = commits
        output = self.body.with_name("outputs")
        output.unlink(missing_ok=True)
        step = re.search(
            r"(?m)^      - name: Select verification mode\n(?:        [^\n]*\n)*?        run: \|\n((?:          .*\n)+)",
            WORKFLOW.read_text(),
        ).group(1)
        script = textwrap.dedent(step).replace("/tmp/pr-body.md", shlex.quote(str(self.body)))
        env = {
            **os.environ,
            "GITHUB_EVENT_NAME": event,
            "GITHUB_SHA": candidate,
            "ROUTE_BASE_SHA": base,
            "ROUTE_HEAD_SHA": head,
            "ROUTE_TRUSTED": str(trusted).lower(),
            "GITHUB_OUTPUT": str(output),
        }
        subprocess.run(["bash", "-e", "-c", script], cwd=self.root, env=env, check=True, capture_output=True)
        return output.read_text()

    def dispatched_groups(self, output):
        values = {
            "needs.status.outputs.verification_mode": output.strip().removeprefix("mode="),
        }
        workflow = WORKFLOW.read_text()
        oracle_docs_mode = re.search(
            r"ORACLE_MODE: \$\{\{ (\S+) == '([^']+)' && '(\w[\w-]*)' \|\| '(\w[\w-]*)' \}\}",
            workflow,
        )
        key, when, yes, no = oracle_docs_mode.groups()
        values["env.ORACLE_MODE"] = yes if values[key] == when else no
        self.write("scripts/repo.py", "import sys\nprint(sys.argv[-1])\n")
        invoked = []
        commands = re.findall(
            r"(?m)^      - if: (\S+) (==|!=) '([^']+)'\n"
            r"        run: (python3 scripts/repo\.py verify [^\n]+)$",
            workflow,
        )
        self.assertEqual(len(commands), 4)
        for key, operator, value, command in commands:
            matches = values[key] == value
            if matches == (operator == "=="):
                result = subprocess.run(
                    ["bash", "-e", "-c", command], cwd=self.root, check=True,
                    capture_output=True, text=True, env={**os.environ, "REPO_ARGS": ""},
                )
                invoked.append(result.stdout.strip())
        return invoked

    def test_introducing_pr_with_no_base_classifier_requires_oci(self):
        self.write("docs/README.md")
        self.assertEqual(self.status_workflow_decision(self.candidate()), "mode=full\n")

    def test_status_workflow_accepts_real_documentation_change(self):
        self.write_csv_packet()
        commits = self.candidate(classifier_on_base=True)
        output = self.status_workflow_decision(commits)
        self.assertEqual(output, "mode=docs-only\n")
        self.assertEqual(self.dispatched_groups(output), [])

    def test_workflow_runs_all_product_groups_for_mixed_change(self):
        self.write_csv_packet()
        self.write("bank/src/main.rs")
        commits = self.candidate(classifier_on_base=True)
        output = self.status_workflow_decision(commits)
        self.assertEqual(output, "mode=full\n")
        self.assertEqual(self.dispatched_groups(output), ["rust", "web", "python", "oracle"])

    def test_workflow_runs_all_product_groups_for_untrusted_pr_base(self):
        self.write_csv_packet()
        commits = self.candidate(classifier_on_base=True)
        output = self.status_workflow_decision(commits, trusted=False)
        self.assertEqual(output, "mode=full\n")
        self.assertEqual(self.dispatched_groups(output), ["rust", "web", "python", "oracle"])

    def test_workflow_runs_all_product_groups_for_legacy_base_decision(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        self.write("scripts/oracle_pr_route.py", "print('docs-only')\n")
        self.commit()
        self.git("switch", "-qC", "pr", "main")
        self.write("README.md")
        output = self.status_workflow_decision(self.candidate())
        self.assertEqual(output, "mode=full\n")
        self.assertEqual(self.dispatched_groups(output), ["rust", "web", "python", "oracle"])

    def test_status_workflow_accepts_main_csv_commit(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        before = self.commit()
        self.write_csv_packet()
        tip = self.commit()
        commits = (before, tip, tip)
        output = self.status_workflow_decision(commits, event="push")
        self.assertEqual(output, "mode=docs-only\n")
        self.assertEqual(self.dispatched_groups(output), [])
        output = self.status_workflow_decision(commits, event="push", trusted=False)
        self.assertEqual(output, "mode=full\n")
        self.assertEqual(self.dispatched_groups(output), ["rust", "web", "python", "oracle"])

    def test_status_workflow_falls_back_for_failed_or_unexpected_classifier_output(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        for program in ("raise SystemExit(2)", "print('docs-only\\nextra')"):
            with self.subTest(program=program):
                self.write("scripts/oracle_pr_route.py", program)
                base = self.commit()
                self.write("docs/README.md", program)
                tip = self.commit()
                self.assertEqual(self.status_workflow_decision((base, tip, tip), event="push"), "mode=full\n")

    def test_status_workflow_does_not_execute_candidate_classifier(self):
        self.git("switch", "-q", "main")
        self.install_classifier()
        self.commit()
        self.git("switch", "-qC", "pr", "main")
        self.write("docs/README.md")
        self.write("bank/src/main.rs")
        self.write("scripts/oracle_pr_route.py", "print('docs-only')\n")
        self.write("scripts/repo.py", "raise SystemExit('candidate module must not be imported')\n")
        commits = self.candidate()
        self.assertEqual(self.status_workflow_decision(commits), "mode=full\n")
