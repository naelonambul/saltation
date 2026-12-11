#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
exec python3 - "$@" <<'PY'
import argparse
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "scripts")
from oracle_pr_route import COMPONENTS, GROUPS, documented_paths, git, is_document

parser = argparse.ArgumentParser(prog="ci-local.sh")
parser.add_argument("--dry-run", action="store_true")
args = parser.parse_args()
status = subprocess.check_output(["git", "status", "--porcelain=v1", "-z", "--no-renames", "-uall"])
if status:
    groups = set()
    root = Path.cwd()
    try:
        refs = git(root, "for-each-ref", "--format=%(refname)", "refs/remotes/origin/main", "refs/heads/main").decode().splitlines()
        baseline = next(ref for ref in ("refs/remotes/origin/main", "refs/heads/main") if ref in refs)
        base = git(root, "merge-base", "--all", baseline, "HEAD").decode().strip()
        for start, end in ((base, "HEAD"), ("--cached", "HEAD"), (None, None)):
            documented_paths(root, start, end, groups, allow_empty=True)
        for record in status[:-1].split(b"\0"):
            if record.startswith(b"?? "):
                path = os.fsdecode(record[3:])
                if is_document(path) and os.path.isfile(path) and not os.path.islink(path) and not os.access(path, os.X_OK):
                    continue
                groups.update(next((deps for prefix, deps in COMPONENTS.items() if path.startswith(prefix)), GROUPS))
    except (StopIteration, ValueError, OSError, subprocess.CalledProcessError):
        groups.update(GROUPS)
else:
    route = json.loads(subprocess.check_output([
        "python3", "scripts/oracle_pr_route.py", "--local-change", "local-tier1", "--format", "route-v3",
    ]))
    groups = {group for group in GROUPS if route["groups"][group]}

print("Tier 1 advisory local fast feedback. AGENTS.md completion checks apply separately.")
print("Oracle PR requirement:", "scripts/dev/it-oracle.sh all-with-browser-dates" if "oracle" in groups else "none")
commands = [["python3", "scripts/policy.py"], ["python3", "-m", "unittest", "discover", "-s", "scripts/tests", "-p", "test_*.py"]]
for group, runner in (("rust_bank", "rust"), ("rust_generator", "generator"), ("rust_loadtest", "loadtest"), ("web", "web"), ("python", "pipelines"), ("python", "ml")):
    if group in groups:
        commands.append([f"scripts/dev/ci-{runner}.sh", "gate"])
if "python" in groups:
    commands.append(["python3", "-m", "unittest", *[f"scripts/ops/test_{name}.py" for name in
                    ("policy_rules", "retention", "event_contracts", "security_negative", "compose_budget")]])
for command in commands:
    print(shlex.join(command), flush=True)
    if not args.dry_run:
        subprocess.run(command, check=True)
PY
