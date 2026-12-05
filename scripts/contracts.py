from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import signal
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHA = re.compile(r"sha256:[0-9a-f]{64}\Z")
COMMIT = re.compile(r"[0-9a-f]{40}\Z")
PROTECTED_PREFIXES = ("changes/", ".github/", ".git/", ".claude/")
PROTECTED_FILES = {"intent.md", "spec.md", "checks.json", "AGENTS.md", "REVIEW.md"}


class InvalidContract(ValueError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise InvalidContract(message)


def path_name(value: object) -> str:
    require(isinstance(value, str) and bool(value), "path must be a nonempty string")
    require(not value.startswith("/") and "\\" not in value and not re.match(r"^[A-Za-z]:", value), "path must be relative POSIX")
    require(all(p not in ("", ".", "..", ".git") for p in value.split("/")), "path must not escape or access Git internals")
    require(not any(c in value for c in "*?\0\r\n"), "paths must be explicit, not patterns or control characters")
    return value


def inside(root: Path, name: str) -> Path:
    path = root / path_name(name)
    require(path.resolve().is_relative_to(root.resolve()), f"path escapes through a symlink: {name}")
    return path


def nonempty(value: object, field: str) -> str:
    require(isinstance(value, str) and bool(value.strip()), f"{field} must be nonempty text")
    require(not re.fullmatch(r"\s*<[^>]+>\s*", value), f"{field} still contains a placeholder")
    return value


@dataclass(frozen=True)
class Command:
    argv: tuple[str, ...]
    cwd: str
    timeout_seconds: float
    exit_code: int
    stdout: str

    @classmethod
    def parse(cls, data: object) -> Command:
        require(isinstance(data, dict) and set(data) == {"argv", "cwd", "timeout_seconds", "exit_code", "stdout"}, "VERIFY command has unknown or missing fields")
        argv = data["argv"]
        require(isinstance(argv, list) and bool(argv) and all(isinstance(a, str) and a and "\0" not in a for a in argv), "argv must be an argument array, never a shell string")
        cwd = data["cwd"]
        if cwd != ".":
            path_name(cwd)
        timeout = data["timeout_seconds"]
        require(type(timeout) in (int, float) and 0 < timeout <= 600 and math.isfinite(timeout), "VERIFY timeout must be finite and within (0, 600] seconds")
        require(type(data["exit_code"]) is int and 0 <= data["exit_code"] <= 255, "expected exit_code must be an integer from 0 through 255")
        require(isinstance(data["stdout"], str), "stdout must be a literal expected string")
        return cls(tuple(argv), cwd, timeout, data["exit_code"], data["stdout"])


@dataclass(frozen=True)
class Worker:
    goal: str
    files: tuple[str, ...]
    protected: dict[str, str]
    read: tuple[str, ...]
    verify: tuple[Command, ...]

    @classmethod
    def parse(cls, data: object, authorized_scope: list[str]) -> Worker:
        from importlib import import_module
        repo = import_module("scripts.repo") if __package__ else import_module("repo")
        require(isinstance(data, dict) and set(data) == {"schema", "goal", "files", "protected", "read", "verify"}, "worker contract has unknown or missing fields")
        require(type(data["schema"]) is int and data["schema"] == 1, "worker schema must be integer 1")
        goal = nonempty(data["goal"], "goal")
        require(isinstance(authorized_scope, list) and all(repo.scope_pattern_error(p) is None for p in authorized_scope), "authorized scope is invalid")
        files = data["files"]
        require(isinstance(files, list) and bool(files), "FILES must be a nonempty list")
        files = tuple(path_name(p) for p in files)
        require(len(files) == len(set(files)), "FILES contains duplicates")
        for name in files:
            require(name not in PROTECTED_FILES and not name.startswith(PROTECTED_PREFIXES), f"worker cannot edit governance path: {name}")
            require(repo.matches_any(name, authorized_scope), f"FILES exceeds the approved write_scope: {name}")
        protected = data["protected"]
        require(isinstance(protected, dict), "PROTECTED must bind each exact path to its pre-dispatch digest")
        for name, digest in protected.items():
            path_name(name)
            require(isinstance(digest, str) and SHA.fullmatch(digest) is not None, f"invalid protected digest: {name}")
        require(not set(files) & protected.keys(), "FILES overlaps PROTECTED")
        read = data["read"]
        require(isinstance(read, list), "READ must be a path list")
        read = tuple(path_name(p) for p in read)
        require(isinstance(data["verify"], list) and bool(data["verify"]), "VERIFY must contain an executable oracle")
        verify = tuple(Command.parse(c) for c in data["verify"])
        return cls(goal, files, dict(protected), read, verify)


def snapshot(root: Path, rel: str) -> str:
    path = inside(root, rel)
    if path.is_symlink():
        mode, payload = "120000", os.readlink(path).encode()
    elif path.is_file():
        mode, payload = ("100755" if os.access(path, os.X_OK) else "100644"), path.read_bytes()
    else:
        raise InvalidContract(f"protected file is missing or not a file: {rel}")
    return "sha256:" + hashlib.sha256(mode.encode() + b"\0" + payload).hexdigest()


def git(root: Path, *args: str) -> bytes:
    return subprocess.run(["git", *args], cwd=root, capture_output=True, check=True).stdout


def changed(root: Path, base: str) -> set[str]:
    require(COMMIT.fullmatch(base) is not None, "base must be a full commit SHA")
    values = git(root, "diff", "--no-ext-diff", "--no-renames", "--name-only", "-z", base, "--")
    values += git(root, "ls-files", "--others", "-z")
    return {v.decode() for v in values.split(b"\0") if v}


def audit_worker(root: Path, worker: Worker, base: str, branch: str | None = None) -> list[str]:
    findings = [f"worker changed undeclared path: {p}" for p in sorted(changed(root, base) - set(worker.files))]
    if git(root, "rev-parse", "HEAD").decode().strip() != base:
        findings.append("worker changed HEAD; only the coordinator may commit")
    current_branch = subprocess.run(["git", "symbolic-ref", "--quiet", "--short", "HEAD"], cwd=root, capture_output=True, text=True)
    if branch is not None and (current_branch.returncode or current_branch.stdout.strip() != branch):
        findings.append("worker changed branch")
    for rel in worker.files:
        try:
            target = inside(root, rel)
            require(not target.is_symlink() and (not target.exists() or target.is_file()), f"worker output must be a regular file: {rel}")
        except InvalidContract as exc:
            findings.append(str(exc))
    for rel, expected in worker.protected.items():
        try:
            if snapshot(root, rel) != expected:
                findings.append(f"protected file changed: {rel}")
        except InvalidContract as exc:
            findings.append(str(exc))
    return findings


def disjoint(workers: list[Worker]) -> bool:
    paths = [p for w in workers for p in w.files]
    return len(paths) == len(set(paths)) and not any(a != b and b.startswith(a + "/") for a in paths for b in paths)


def execute(root: Path, commands: tuple[Command, ...]) -> list[dict]:
    results = []
    for command in commands:
        cwd = root if command.cwd == "." else inside(root, command.cwd)
        try:
            with subprocess.Popen(command.argv, cwd=cwd, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True) as run:
                try:
                    stdout, stderr = run.communicate(timeout=command.timeout_seconds)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(run.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    run.wait()
                    raise
            ok = run.returncode == command.exit_code and stdout == command.stdout
            results.append({"argv": list(command.argv), "passed": ok, "exit_code": run.returncode, "stdout": stdout, "stderr": stderr})
        except (OSError, subprocess.SubprocessError) as exc:
            results.append({"argv": list(command.argv), "passed": False, "error": str(exc)})
    return results


def accept_worker(root: Path, worker: Worker, base: str, branch: str, execute_requested: bool) -> dict:
    findings = audit_worker(root, worker, base, branch)
    watched = set(worker.files) | set(worker.protected)
    before = {p: snapshot(root, p) if (root / p).is_file() or (root / p).is_symlink() else None for p in watched}
    runs = execute(root, worker.verify) if execute_requested and not findings else []
    if runs:
        findings += audit_worker(root, worker, base, branch)
        after = {p: snapshot(root, p) if (root / p).is_file() or (root / p).is_symlink() else None for p in watched}
        if before != after:
            findings.append("worker or protected bytes changed during verification")
    return {"ok": not findings and execute_requested and bool(runs) and all(r["passed"] for r in runs), "findings": sorted(set(findings)), "checks": runs, "complete": execute_requested and bool(runs)}


def commit_digest(root: Path, revision: str) -> str:
    require(COMMIT.fullmatch(revision) is not None, "reviewed_commit must be a full SHA")
    entries = []
    for record in git(root, "ls-tree", "-r", "-z", revision).split(b"\0"):
        if not record:
            continue
        meta, rel = record.split(b"\t", 1)
        mode, kind, oid = meta.decode().split()
        name = rel.decode()
        if name.startswith(".evidence/"):
            continue
        payload = oid.encode() if kind == "commit" else git(root, "cat-file", "blob", oid)
        digest = "sha256:" + hashlib.sha256(payload).hexdigest()
        entries.append((name, f"{mode} {name}\0{digest}\n".encode()))
    return "sha256:" + hashlib.sha256(b"".join(payload for _, payload in sorted(entries))).hexdigest()


def review(data: object, root: Path | None = None) -> None:
    require(isinstance(data, dict) and set(data) == {"schema", "reviewed_commit", "evidence", "findings", "conclusion"}, "review has unknown or missing fields")
    require(type(data["schema"]) is int and data["schema"] == 1, "review schema must be integer 1")
    revision = data["reviewed_commit"]
    require(isinstance(revision, str) and COMMIT.fullmatch(revision) is not None, "reviewed_commit must be a full SHA")
    require(isinstance(data["evidence"], list) and bool(data["evidence"]), "review requires verification evidence")
    for rel in data["evidence"]:
        path_name(rel)
        require(rel.startswith(".evidence/") and rel.endswith("/evidence.json"), "review evidence must be a repo.py evidence record")
    findings = data["findings"]
    require(isinstance(findings, list), "findings must be a list")
    nits = 0
    for finding in findings:
        require(isinstance(finding, dict) and set(finding) == {"severity", "file", "line", "problem", "impact", "fix", "disposition", "reason"}, "finding has unknown or missing fields")
        require(finding["severity"] in ("Important", "Nit"), "unknown finding severity")
        nits += finding["severity"] == "Nit"
        path_name(finding["file"])
        require(type(finding["line"]) is int and finding["line"] > 0, "finding line must be a positive integer")
        for field in ("problem", "impact", "reason"):
            nonempty(finding[field], field)
        require(isinstance(finding["fix"], str), "fix must be text, empty when no correction is known")
        require(finding["disposition"] in ("fixed", "accepted-risk", "dismissed"), "finding needs a final disposition")
    require(nits <= 5, "report at most five nits")
    require(data["conclusion"] == ("findings" if findings else "no-findings"), "conclusion disagrees with findings")
    if root is None:
        return
    expected_tree = commit_digest(root, revision)
    registry = json.loads(git(root, "show", f"{revision}:checks.json"))["checks"]
    expected_ids = {c["id"] for c in registry}
    for rel in data["evidence"]:
        evidence = json.loads(inside(root, rel).read_text(encoding="utf-8"))
        require(evidence.get("complete") is True and evidence.get("groups") == "all", "review evidence is incomplete or group-filtered")
        source = evidence.get("source", {})
        require(source.get("commit") == revision and source.get("dirty") is False and source.get("tree_sha256") == expected_tree, "review evidence does not bind the clean reviewed commit")
        checks = evidence.get("checks", [])
        require(isinstance(checks, list) and all(isinstance(c, dict) for c in checks), "evidence checks must be records")
        require(len(checks) == len(expected_ids) and {c.get("id") for c in checks} == expected_ids, "review evidence does not cover the registered checks exactly once")
        for check in checks:
            require(check.get("status") == "passed", "review requires a full passed run, not blocked, skipped or routed-out checks")
            expected = next(c for c in registry if c["id"] == check["id"])
            require(check.get("argv") == expected["argv"], "evidence check command differs from the reviewed registry")
            require(check.get("cwd") == expected["cwd"], "evidence check cwd differs from the reviewed registry")
            require(type(check.get("timeout_seconds")) in (int, float) and check["timeout_seconds"] == expected["timeout_seconds"], "evidence check timeout differs from the reviewed registry")
            require(type(check.get("exit_code")) is int and check["exit_code"] == 0, "passed evidence check requires exit_code 0")
            log = inside(root, check.get("log"))
            require(check.get("log_sha256") == "sha256:" + hashlib.sha256(log.read_bytes()).hexdigest(), "verification log is missing or changed")


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Validate structured review records or accept worker artifacts against an approved scope and protected-byte snapshots. VERIFY execution is opt-in and requires trusted commands.")
    parser.add_argument("kind", choices=("worker", "review"))
    parser.add_argument("record", type=Path)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--change")
    parser.add_argument("--base")
    parser.add_argument("--branch", help="branch captured by the coordinator before dispatch")
    parser.add_argument("--execute", action="store_true")
    args = parser.parse_args(argv)
    try:
        data = json.loads(args.record.read_text(encoding="utf-8"))
        if args.kind == "review":
            review(data, args.root)
            result = {"ok": True, "kind": "review"}
        else:
            require(args.change is not None and args.base is not None and args.branch is not None, "worker acceptance requires --change, --base and --branch")
            require(re.fullmatch(r"[a-z0-9][a-z0-9-]*", args.change) is not None, "invalid change id")
            run = subprocess.run([sys.executable, str(ROOT / "scripts/repo.py"), "status", "--change", args.change, "--json"], cwd=args.root, capture_output=True, text=True)
            require(run.returncode == 0, "parent change status does not pass")
            status = json.loads(run.stdout)
            selected = next((c for c in status["changes"] if c["id"] == args.change), None)
            require(selected is not None and selected["readiness"] == "ready", "parent change is not ready")
            packet = json.loads(inside(args.root, f"changes/{args.change}/change.json").read_text())
            worker = Worker.parse(data, packet["write_scope"])
            result = accept_worker(args.root, worker, args.base, args.branch, args.execute)
        print(json.dumps(result, indent=2))
        return 0 if result["ok"] else 1
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as exc:
        print(json.dumps({"ok": False, "error": str(exc)}))
        return 1


if __name__ == "__main__":
    sys.exit(main())
