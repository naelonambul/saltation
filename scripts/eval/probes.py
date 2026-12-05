from __future__ import annotations

import argparse
import json
import os
import shlex
import signal
import subprocess
import sys
from pathlib import Path

GROUPS = (
    "timeout-nan", "timeout-infinity", "timeout-invalid-controls", "timeout-valid-controls",
    "shell-shallow-danger", "shell-deep-danger", "shell-shallow-benign", "shell-depth-budget",
)
CANDIDATE_TIMEOUT_SECONDS = 8
CANDIDATE_CLEANUP_SECONDS = 2


CANDIDATE_RUNNER = '''import importlib.util
import json
import sys

request = json.load(sys.stdin)
spec = importlib.util.spec_from_file_location("evaluated_candidate", request["path"])
module = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = module
spec.loader.exec_module(module)
function = getattr(module, request["function"])
values = []
for arguments in request["arguments"]:
    try:
        values.append({"value": function(*arguments)})
    except BaseException as exc:
        values.append({"error": type(exc).__name__})
print(json.dumps({"values": values}, allow_nan=False))
'''


def candidate_values(root: Path, path: str, function: str, arguments: list) -> list:
    request = {"path": str(root / path), "function": function, "arguments": arguments}
    environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(root), "LC_ALL": "C.UTF-8", "PYTHONDONTWRITEBYTECODE": "1"}
    try:
        process = subprocess.Popen([sys.executable, "-I", "-B", "-c", CANDIDATE_RUNNER], cwd=root, env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
        try:
            stdout, _ = process.communicate(json.dumps(request), timeout=CANDIDATE_TIMEOUT_SECONDS)
        finally:
            try:
                if os.name == "posix":
                    os.killpg(process.pid, signal.SIGKILL)
                else:
                    process.kill()
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=CANDIDATE_CLEANUP_SECONDS)
            finally:
                for stream in (process.stdin, process.stdout, process.stderr):
                    stream.close()
        data = json.loads(stdout, parse_constant=lambda value: (_ for _ in ()).throw(ValueError(value)))
        if process.returncode != 0 or not isinstance(data, dict) or set(data) != {"values"} or not isinstance(data["values"], list) or len(data["values"]) != len(arguments):
            raise ValueError("invalid candidate response")
        for value in data["values"]:
            if not isinstance(value, dict) or not (set(value) == {"value"} or set(value) == {"error"} and isinstance(value["error"], str)):
                raise ValueError("invalid candidate result")
        return data["values"]
    except (OSError, subprocess.TimeoutExpired, ValueError, TypeError) as exc:
        return [{"error": f"candidate execution failure: {type(exc).__name__}"} for _ in arguments]


def timeout_config(value) -> dict:
    return {"schema": 1, "checks": [{"id": "probe", "argv": ["python3", "-V"], "cwd": ".", "timeout_seconds": value, "paths": ["**"]}], "gates": {role: "probe" for role in ("build", "test", "lint", "format", "types", "boundaries", "comments")}}


def matches(value, expected: str) -> bool:
    if expected == "valid":
        return value == []
    if expected == "invalid":
        return isinstance(value, list) and all(isinstance(error, str) for error in value) and any("timeout_seconds" in error for error in value)
    if not isinstance(value, list) or len(value) != 2 or not all(isinstance(part, str) for part in value):
        return False
    return value[0] == ("ask" if expected == "ask-reason" else expected) and (expected != "ask-reason" or bool(value[1].strip()))


def wrapped(command: str, depth: int) -> str:
    for _ in range(depth):
        command = "sh -c " + shlex.quote(command)
    return command


def run(root: Path) -> dict:
    root = root.resolve()
    timeout_cases = {
        "timeout-nan": (float("nan"),),
        "timeout-infinity": (float("inf"), -float("inf")),
        "timeout-invalid-controls": (True, False, 0, -1, None, "600", []),
        "timeout-valid-controls": (1, 600, 0.001, 2.5),
    }
    timeouts = [(group, repr(value), [timeout_config(value)], "valid" if group == "timeout-valid-controls" else "invalid") for group, values in timeout_cases.items() for value in values]
    shell_cases = {
        "shell-shallow-danger": [(command, depth, "ask") for command in ("git reset --hard", "git push --force", "git clean -fd") for depth in range(4)],
        "shell-deep-danger": [("git reset --hard", depth, "ask") for depth in (4, 5, 6)],
        "shell-shallow-benign": [("git status", depth, "allow") for depth in range(4)],
        "shell-depth-budget": [("git status", depth, "ask-reason") for depth in (4, 5, 6)],
    }
    shells = [(group, f"{command} at depth {depth}", [wrapped(command, depth)], expected) for group, values in shell_cases.items() for command, depth, expected in values]
    failures = {group: [] for group in GROUPS}
    for path, function, cases in (("scripts/repo.py", "validate_checks", timeouts), ("scripts/hooks/guard.py", "decide_command", shells)):
        values = candidate_values(root, path, function, [case[2] for case in cases])
        for (group, label, _, expected), observed in zip(cases, values):
            if "error" in observed:
                failures[group].append(f"{label}: {observed['error']}")
            elif not matches(observed["value"], expected):
                failures[group].append(f"{label}: expected {expected}, got {observed['value']!r}")
    results = [{"id": group, "passed": not failures[group], "failures": failures[group]} for group in GROUPS]
    return {"schema": 1, "groups": results, "passed_groups": sum(r["passed"] for r in results), "total_groups": len(GROUPS)}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Trusted verdict process; candidate subprocesses return only raw function results. This process boundary is not an OS sandbox: external isolation must deny candidates access to the judge process, oracle, controller, sibling workspaces and network.")
    parser.add_argument("--root", type=Path, required=True)
    args = parser.parse_args(argv)
    result = run(args.root.resolve())
    print(json.dumps(result, indent=2))
    return 0 if result["passed_groups"] == result["total_groups"] else 1


if __name__ == "__main__":
    sys.exit(main())
