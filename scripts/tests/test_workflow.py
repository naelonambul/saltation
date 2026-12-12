import json
import os
import re
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github/workflows/repository.yml"


def job_block(text: str, name: str) -> str | None:
    match = re.search(rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  \S|\Z)", text)
    return match.group(1) if match else None


class WorkflowInvariants(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text()
        on = cls.text.split("\non:", 1)[1].split("\npermissions:", 1)[0]
        cls.triggers = on
        jobs = cls.text.split("\njobs:\n", 1)[1]
        cls.jobs = re.findall(r"(?m)^  ([a-z0-9-]+):\n", jobs)

    def test_guardrails_run_directly_and_scan_pr_body(self):
        block = job_block(self.text, "guardrails")
        for command in (
            "docker compose -f infra/compose/compose.yml --env-file infra/compose/.env.example --profile local --profile tools config -q",
            "scripts/dev/check-classic-compose.sh",
            "python3 scripts/ops/check_compose_budget.py static --classic",
        ):
            step = ("      - if: steps.verification-route.outputs.run_compose_preflight == 'true'\n"
                    f"        timeout-minutes: 2\n        run: {command}\n")
            self.assertIn(step, block)
            block = block.replace(step, "", 1)
        self.assertNotRegex(block, r"(?m)^\s+(?:-\s+)?(?:if|needs|continue-on-error):")
        self.assertNotIn("|| true", block)
        self.assertNotIn("--files-from", block)
        self.assertIn("PR_BODY: $" + "{{ github.event.pull_request.body }}", block)
        self.assertIn("""run: printf '%s\\n' "$PR_BODY" > /tmp/pr-body.md""", block)
        for command in (
            "python3 scripts/policy.py",
            'python3 scripts/comment_ratchet.py --base "$BASE"',
            "python3 scripts/ops/check_policy_rules.py --pr-body /tmp/pr-body.md",
        ):
            self.assertIn(f"      - run: {command}\n", block)

    def test_discovery_requires_a_completed_nonempty_run(self):
        block = job_block(self.text, "guardrails")
        step = re.search(r"(?m)^      - name: Run repository tests\n        run: \|\n((?:          .+\n)+)", block)
        script = textwrap.dedent(step.group(1))
        self.assertIn("python3 -m unittest discover -s scripts/tests -p 'test_*.py'", script)
        for body, passes in (("pass", True), ("self.fail()", False), ("os._exit(0)", False), (None, False)):
            with self.subTest(body=body), tempfile.TemporaryDirectory() as tmp:
                tests = Path(tmp) / "scripts/tests"
                tests.mkdir(parents=True)
                if body is not None:
                    (tests / "test_probe.py").write_text(
                        "import os, unittest\nclass Probe(unittest.TestCase):\n"
                        f"    def test_one(self):\n        {body}\n"
                    )
                result = subprocess.run(["bash", "-e", "-c", script], cwd=tmp, capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, passes, result.stdout + result.stderr)
                if body == "os._exit(0)":
                    self.assertIn("unittest ended without a successful, nonempty summary", result.stderr)

    def test_cargo_build_jobs_policy(self):
        for job in ("rust-bank", "rust-generator", "rust-loadtest"):
            self.assertRegex(job_block(self.text, job), r'(?m)^      CARGO_BUILD_JOBS: "2"$')
        weekly = (ROOT / ".github/workflows/weekly-fresh.yml").read_text()
        for block in (job_block(self.text, "oracle"), weekly):
            self.assertRegex(block, r'(?m)^      CARGO_BUILD_JOBS: "1"$')

    def test_no_path_filters(self):
        self.assertNotRegex(self.triggers, r"paths(-ignore)?:")
        self.assertNotRegex(self.triggers, r"branches-ignore:")

    def test_pull_request_types_include_edited(self):
        types = re.search(r"types:\s*\[([^\]]*)\]", self.triggers).group(1)
        self.assertTrue({"opened", "reopened", "synchronize", "edited"} <= {t.strip() for t in types.split(",")})

    def test_actions_are_pinned_to_commit_shas(self):
        for wf in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = wf.read_text()
            uses = re.findall(r"uses:\s*(\S+)", text)
            self.assertTrue(uses, wf.name)
            for ref in uses:
                self.assertRegex(ref, r"@[0-9a-f]{40}$", f"{wf.name}: {ref}")

    def test_all_workflows_disable_checkout_credential_persistence_and_read_only_permissions(self):
        for wf in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = wf.read_text()
            checkouts = text.count("uses: actions/checkout@")
            self.assertEqual(
                checkouts,
                len(re.findall(r"persist-credentials:\s*false\b", text)),
                f"{wf.name}: every checkout must set persist-credentials: false",
            )
            self.assertRegex(
                text,
                r"(?m)^permissions:\n  contents: read\b",
                f"{wf.name}: top-level permissions must be contents: read",
            )

    def test_weekly_fresh_restricts_dispatch_to_main_and_runs_browser_dates(self):
        weekly = (ROOT / ".github/workflows/weekly-fresh.yml").read_text()
        self.assertIn('if [ "$GITHUB_REF" != "refs/heads/main" ]; then', weekly)
        self.assertEqual(re.findall(r"run: (scripts/dev/it-oracle.sh [^\n]+)", weekly),
                         ["scripts/dev/it-oracle.sh all-with-browser-dates --fresh"])

    def test_qualification_security(self):
        weekly = WORKFLOW.with_name("weekly-qualification.yml").read_text()
        self.assertIn("\npermissions:\n  contents: read\n\n", weekly)
        self.assertNotRegex(weekly, r"(?m)(?:^|\s)[&*][\w-]+")
        self.assertIn('      CARGO_BUILD_JOBS: "1"', job_block(weekly, "oracle-qualification"))
        checkout = re.search(r"uses: (actions/checkout@[0-9a-f]{40}) ", WORKFLOW.with_name("weekly-fresh.yml").read_text())[1]
        for job in ("oracle-qualification", "pipelines-spark"):
            block = job_block(weekly, job)
            self.assertEqual(re.findall(r"uses: (\S+)", block), [checkout])
            self.assertIn("          persist-credentials: false", block)
            guard = 'if [ "$GITHUB_REF" != "refs/heads/main" ]; then'
            self.assertLess(block.index(guard), block.index("exit 1"))
            self.assertLess(block.index("exit 1"), block.index("uses:"))

    def test_checkout_history_for_routing(self):
        for job in ("guardrails", "oracle"):
            block = job_block(self.text, job)
            self.assertGreater(block.count("uses: actions/checkout@"), 0)
            self.assertEqual(block.count("uses: actions/checkout@"), block.count("fetch-depth: 0"))
        for job in ("rust-bank", "rust-generator", "rust-loadtest", "web", "python"):
            self.assertNotIn("fetch-depth:", job_block(self.text, job))

    def test_concurrency_cancels_superseded_runs(self):
        self.assertRegex(self.text, r"(?m)^concurrency:\n(?:  .*\n)*  cancel-in-progress: true")

    def test_no_job_is_skipped_by_condition(self):
        job_ifs = re.findall(r"(?m)^    if: (.*)$", self.text)
        self.assertEqual(job_ifs, ["always()"], "a job-level if: turns not-applicable into a provider skip; only the summary may use always()")

    def test_summary_needs_every_job_and_requires_success(self):
        needs = re.search(r"(?m)^  summary:\n(?:    .*\n)*?    needs: \[([^\]]*)\]", self.text).group(1)
        self.assertEqual({n.strip() for n in needs.split(",")}, set(self.jobs) - {"summary"})
        rules = json.loads((ROOT / ".github/main-protection.json").read_text())["rules"]
        checks = next(rule for rule in rules if rule["type"] == "required_status_checks")
        self.assertIn("summary", {check["context"] for check in checks["parameters"]["required_status_checks"]})
        block = job_block(self.text, "summary")
        script = textwrap.dedent(block.split("        run: |\n", 1)[1])
        success = {job: {"result": "success"} for job in self.jobs if job != "summary"}
        cases = [(0, success), (1, {})]
        cases += [(1, {**success, "oracle": {"result": result}}) for result in ("skipped", "cancelled", "failure")]
        for expected, results in cases:
            with self.subTest(results=results):
                result = subprocess.run(
                    ["bash", "-e", "-c", script], env={**os.environ, "NEEDS": json.dumps(results)},
                    capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_trusted_documentation_dispatch_keeps_oracle_off_self_hosted_runner(self):
        guardrails = job_block(self.text, "guardrails")
        oracle = job_block(self.text, "oracle")
        self.assertIn("id: verification-route", guardrails)
        self.assertIn("steps.verification-route.outputs.mode", guardrails)
        for group in ("rust_bank", "rust_generator", "rust_loadtest", "web", "python", "oracle", "compose_preflight"):
            self.assertIn("run_" + group + ": ${{ steps.verification-route.outputs.run_" + group + " }}", guardrails)
        selector = guardrails.index("id: verification-route")
        for command in (
            "python3 scripts/policy.py", "python3 scripts/comment_ratchet.py",
            "python3 -m unittest discover", "python3 scripts/ops/check_policy_rules.py",
        ):
            self.assertLess(selector, guardrails.index(command), command)
        self.assertIn("needs: [guardrails, identity]", oracle)
        docs_only = "needs.guardrails.outputs.run_oracle != 'true'"
        self.assertIn(docs_only + """ && '["ubuntu-latest"]' || '["self-hosted","macOS","ARM64","saltation-oracle"]'""", oracle)
        self.assertIn(docs_only + " && 'not-applicable' || 'full'", oracle)
        self.assertIn("github.event.pull_request.base.sha || github.event.before", self.text)
        self.assertIn("github.event.pull_request.head.sha || github.sha", self.text)
        trust = next(line.strip() for line in self.text.splitlines() if line.startswith("  ROUTE_TRUSTED:"))
        self.assertEqual(trust, "ROUTE_TRUSTED: $" + "{{ (github.event_name == 'pull_request' && github.base_ref == 'main') || (github.event_name == 'push' && github.ref == 'refs/heads/main') }}")
        for required in ('env["ROUTE_TRUSTED"] == "true"', 'base + ":scripts/oracle_pr_route.py"',
                         '["--format", "route-v3"]', 'docs-only-v2', 'mode = "full"', 'if groups["oracle"]'):
            self.assertIn(required, guardrails)
        select_script = re.search(
            r"(?m)^      - name: Select verification mode\n(?:        [^\n]*\n)*?        run: \|\n((?:          .*\n)+)",
            guardrails,
        ).group(1)
        confirm_script = re.search(
            r"(?m)^      - name: Confirm Oracle routing decision\n(?:        [^\n]*\n)*?        run: \|\n((?:          .*\n)+)",
            oracle,
        ).group(1)
        self.assertEqual(select_script, confirm_script)
        self.assertNotRegex(self.text, r"(?m)^\s+run:\s+[&*]")
        self.assertIn("if: env.ORACLE_MODE == 'not-applicable'", oracle)
        self.assertEqual(
            re.findall(r"(?m)^      - if: env\.ORACLE_MODE == 'full'\n(?:        timeout-minutes: \d+\n)?        run: (.+)$", oracle),
            [
                "scripts/dev/it-oracle.sh all-with-browser-dates",
            ],
        )

    def test_native_checks_run_only_for_full_verification(self):
        expected = {
            "rust-bank": ["scripts/dev/ci-rust.sh gate"],
            "rust-generator": ["scripts/dev/ci-generator.sh gate"],
            "rust-loadtest": ["scripts/dev/ci-loadtest.sh gate"],
            "web": ["scripts/dev/ci-web.sh gate"],
            "python": ["python3 -m unittest -v " + " ".join(
                f"scripts/ops/test_{name}.py"
                for name in ("retention", "event_contracts", "security_negative", "compose_budget", "policy_rules")
            )] + [f"scripts/dev/ci-{tool}.sh gate" for tool in ("pipelines", "ml")],
        }
        for group, label in (("rust-bank", "Rust"), ("rust-generator", "Rust"), ("rust-loadtest", "Rust"), ("web", "Web"), ("python", "Python")):
            with self.subTest(group=group):
                block = job_block(self.text, group)
                self.assertIn("needs: guardrails", block)
                self.assertNotIn("continue-on-error", block)
                self.assertRegex(
                    block,
                    rf"if: needs\.guardrails\.outputs\.run_{group.replace('-', '_')} == 'false'\s+"
                    rf"run: echo '{label} checks are not applicable'",
                )
                checks = re.findall(
                    rf"(?m)^      - if: needs\.guardrails\.outputs\.run_{group.replace('-', '_')} == 'true'\n        run: (.+)$",
                    block,
                )
                self.assertEqual(checks, expected[group])

    def test_identity_job_compares_the_author_with_the_variable(self):
        self.assertIn("identity", self.jobs)
        self.assertIn("AGENT_LOGIN: ${{ vars.AGENT_LOGIN }}", self.text)
        self.assertIn("PR_AUTHOR: ${{ github.event.pull_request.user.login }}", self.text)
        self.assertIn('[ "$PR_AUTHOR" != "$AGENT_LOGIN" ]', self.text)


def block(lines, marker):
    if lines.count(marker) != 1:
        raise ValueError(f"Expected one workflow block for {marker!r}")
    start = lines.index(marker) + 1
    indent = len(marker) - len(marker.lstrip())
    body = []
    for line in lines[start:]:
        if line.strip() and len(line) - len(line.lstrip()) <= indent:
            break
        body.append(line)
    return body


def job_lines(workflow, job):
    return block(block(workflow.splitlines(), "jobs:"), f"  {job}:")


def step_lines(job, marker):
    return block(block(job, "    steps:"), "      - " + marker)


def run_block(job, marker):
    step = step_lines(job_lines(WORKFLOW.read_text(), job), marker)
    return textwrap.dedent("\n".join(block(step, "        run: |")))


class WorkflowSummaryTests(unittest.TestCase):
    def test_all_dependencies_must_succeed(self):
        for needs, clean in (
            ({"guardrails": {"result": "success"}}, True),
            ({"guardrails": {"result": "success"}, "product": {"result": "success"}}, True),
            ({"guardrails": {"result": "failure"}}, False),
            ({"guardrails": {"result": "cancelled"}}, False),
            ({"guardrails": {"result": "skipped"}}, False),
            ({"guardrails": {"result": "success"}, "product": {"result": "failure"}}, False),
            ({}, False),
        ):
            with self.subTest(needs=needs):
                result = subprocess.run(
                    ["bash", "-e", "-o", "pipefail", "-c", run_block("summary", "env:")],
                    env=os.environ | {"NEEDS": json.dumps(needs)}, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 0 if clean else 1, result.stdout + result.stderr)
                self.assertEqual(result.stderr, "")
                for job, value in needs.items():
                    self.assertIn(f"{job}: {value['result']}", result.stdout)

    def test_malformed_summary_input_fails_closed(self):
        for needs in ("not-json", '{"guardrails": {}}'):
            with self.subTest(needs=needs):
                result = subprocess.run(
                    ["bash", "-e", "-o", "pipefail", "-c", run_block("summary", "env:")],
                    env=os.environ | {"NEEDS": needs}, capture_output=True, text=True,
                )
                self.assertNotEqual(result.returncode, 0)

    def assert_summary_wiring(self, workflow):
        summary = job_lines(workflow, "summary")
        self.assertIn("    if: always()", summary)
        dependencies = re.search(r"(?m)^    needs: *\[([^\]\n]+)\]$", "\n".join(summary))
        self.assertIsNotNone(dependencies, "summary must declare its dependencies")
        self.assertIn("guardrails", {name.strip() for name in dependencies[1].split(",")})
        step = step_lines(summary, "env:")
        self.assertIn("          NEEDS: ${{ toJSON(needs) }}", block(["        env:", *step], "        env:"))

    def test_summary_wiring(self):
        self.assert_summary_wiring(WORKFLOW.read_text())

    def test_invalid_summary_wiring(self):
        for original, replacement in (("if: always()", "# if: always()"), ("toJSON(needs)", "toJSON(github)")):
            with self.subTest(original=original), self.assertRaises(AssertionError):
                self.assert_summary_wiring(WORKFLOW.read_text().replace(original, replacement))

    def test_host_contract(self):
        data = json.loads((ROOT / ".github/main-protection.json").read_text())
        self.assertEqual(data["enforcement"], "active")
        self.assertEqual(data["target"], "branch")
        self.assertEqual(data["conditions"]["ref_name"], {"include": ["~DEFAULT_BRANCH"], "exclude": []})
        rules = {rule["type"]: rule.get("parameters", {}) for rule in data["rules"]}
        checks = rules["required_status_checks"]
        self.assertTrue(checks["strict_required_status_checks_policy"])
        self.assertIn("summary", {entry["context"] for entry in checks["required_status_checks"]})
        self.assertGreaterEqual(rules["pull_request"]["required_approving_review_count"], 1)
        self.assertTrue(rules["pull_request"]["require_last_push_approval"])
        self.assertEqual(data["bypass_actors"], [])

    def test_copy_managed_inventory_covers_template_surfaces(self):
        inventory = set((ROOT / ".agents/skills/template-upgrade/references/owned-files.txt").read_text().splitlines())
        expected = {
            "scripts/policy.py", "scripts/comment_ratchet.py",
            "scripts/tests/test_comments.py", "scripts/tests/test_text_policy.py", "scripts/tests/test_workflow.py",
            ".agents/skills/template-upgrade/references/migrations.md",
            ".agents/skills/template-upgrade/references/owned-files.txt",
        }
        for name in ("change-execution", "repository-quality", "sdlc-artifacts", "template-upgrade", "verification-map"):
            expected.update({f".agents/skills/{name}/SKILL.md", f".claude/skills/{name}"})
        self.assertTrue(expected.issubset(inventory), sorted(expected - inventory))
        self.assertTrue({"AGENTS.md", "intent.md", "spec.md", "scripts/text-policy.json", ".github/workflows/repository.yml"}.isdisjoint(inventory))


class WorkflowBaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        self.git("init", "-q")
        (self.root / "file").write_text("baseline\n")
        self.git("add", ".")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "baseline")
        self.base = self.git("rev-parse", "HEAD")
        self.env_file = self.root / "environment"

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, text=True).strip()

    def resolve(self, event, push="", pr="", clean=True, expected=None):
        result = subprocess.run(
            ["bash", "-e", "-o", "pipefail", "-c", run_block("guardrails", "name: Resolve comparison base")],
            cwd=self.root, capture_output=True, text=True,
            env=self.env | {"EVENT": event, "PUSH_BASE": push, "PR_BASE": pr, "GITHUB_ENV": str(self.env_file)},
        )
        self.assertEqual(result.returncode, 0 if clean else 1, result.stdout + result.stderr)
        if clean:
            self.assertEqual(self.env_file.read_text(), f"BASE={expected}\n")
        else:
            self.assertIn("Unavailable comparison base", result.stderr)
            self.assertFalse(self.env_file.exists())

    def test_comparison_base_bindings(self):
        step = step_lines(job_lines(WORKFLOW.read_text(), "guardrails"), "name: Resolve comparison base")
        env = block(step, "        env:")
        self.assertIn("          EVENT: ${{ github.event_name }}", env)
        self.assertIn("          PR_BASE: ${{ github.event.pull_request.base.sha }}", env)
        self.assertIn("          PUSH_BASE: ${{ github.event.before }}", env)

    def test_pull_request_uses_pr_base(self):
        self.resolve("pull_request", push="unavailable", pr=self.base, expected=self.base)

    def test_push_uses_previous_commit(self):
        self.resolve("push", push=self.base, pr="unavailable", expected=self.base)

    def test_initial_push_uses_empty_tree(self):
        self.resolve("push", push="0" * 40, expected="4b825dc642cb6eb9a060e54bf8d69288fbee4904")

    def test_missing_base_fails_closed(self):
        self.resolve("pull_request", push=self.base, clean=False)

    def test_unavailable_base_fails_closed(self):
        self.resolve("push", push="unavailable-base", clean=False)


if __name__ == "__main__":
    unittest.main()
