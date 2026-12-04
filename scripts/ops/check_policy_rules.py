#!/usr/bin/env python3

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

FORBIDDEN_EXCUSE_PATTERNS = (
    re.compile(r"\bfor now\b", re.IGNORECASE),
    re.compile(r"\blater\b", re.IGNORECASE),
    re.compile(r"\bnot set up yet\b", re.IGNORECASE),
    re.compile(r"\btoo slow\b", re.IGNORECASE),
    re.compile(r"\bworkaround\b", re.IGNORECASE),
    re.compile(r"\bdo not remove\b", re.IGNORECASE),
    re.compile(r"\btodo\b", re.IGNORECASE),
    re.compile(r"\btemporary\b", re.IGNORECASE),
    re.compile(r"\bhack\b", re.IGNORECASE),
)

ORACLE_BENCHMARK_PATTERNS = (
    re.compile(r"\bA-Time\s*[:=|]\s*\d", re.IGNORECASE),
    re.compile(r"\bBuffers\s*[:=|]\s*\d", re.IGNORECASE),
    re.compile(r"\bconsistent gets\s*[:=|]\s*\d", re.IGNORECASE),
    re.compile(r"\bdb file (?:sequential|scattered) read\s*[:=|]\s*\d", re.IGNORECASE),
    re.compile(
        r"\bOracle\b[^\n]{0,40}\b(?:achieved|measured|sustained|reached|averaged|p95|p99)\b"
        r"[^\n]{0,20}\b\d+(?:\.\d+)?\s*(?:tps|qps|tx/s|ops/s|ms|us)\b",
        re.IGNORECASE,
    ),
)

FORBIDDEN_TRACKED_PATTERNS = (
    re.compile(r"(?:^|/)\.evidence(?:/|$)"),
    re.compile(r"(?:^|/)__pycache__(?:/|$)"),
    re.compile(r"(?:^|/)\.(?:pytest|mypy|ruff)_cache(?:/|$)"),
    re.compile(r"(?:^|/)\.DS_Store$"),
    re.compile(r"(?:^|/)node_modules(?:/|$)"),
    re.compile(r"(?:^|/)target(?:/|$)"),
    re.compile(r"\.(?:pem|key)$"),
    re.compile(r"(?:^|/)\.env$"),
)

RUST_SRC_ROOTS = (
    "bank/src",
    "bank/crates/common/src",
    "bank/crates/core/src",
    "bank/crates/service/src",
)

RUST_IMPORT_RE = re.compile(r"crate::(features|shared|app|core_rpc)::([a-zA-Z0-9_]+)")

AGENT_TEXT_BUDGETS = {
    "AGENTS.md": 2048,
    "REVIEW.md": 1536,
}


def check_rust_boundaries(root: Path) -> list[str]:
    findings: list[str] = []
    for rel_root in RUST_SRC_ROOTS:
        src_root = root / rel_root
        if not src_root.is_dir():
            continue
        for area in ("shared", "features"):
            base = src_root / area
            if not base.is_dir():
                continue
            for rs_file in sorted(base.rglob("*.rs")):
                rel = rs_file.relative_to(src_root).as_posix()
                text = rs_file.read_text(errors="replace")
                for match in RUST_IMPORT_RE.finditer(text):
                    target_area, target_mod = match.group(1), match.group(2)
                    if area == "shared" and target_area == "features":
                        findings.append(
                            f"boundary: {rel_root}/{rel} imports crate::features::{target_mod}; "
                            "shared must not depend on features"
                        )
                    elif area == "features":
                        parts = rel.split("/")
                        if len(parts) >= 3 and target_area == "features" and target_mod != parts[1]:
                            findings.append(
                                f"boundary: {rel_root}/{rel} imports crate::features::{target_mod}; "
                                f"features must not import sibling features; route shared state through {rel_root}/shared/"
                            )
    return findings


def check_excuses(root: Path) -> list[str]:
    findings: list[str] = []
    checks_path = root / "checks.json"
    if checks_path.is_file():
        data = json.loads(checks_path.read_text())
        gates = data.get("gates") or {}
        if isinstance(gates, dict):
            for role, value in sorted(gates.items()):
                if isinstance(value, dict) and isinstance(value.get("none"), str):
                    reason = value["none"]
                    for pat in FORBIDDEN_EXCUSE_PATTERNS:
                        if pat.search(reason):
                            findings.append(
                                f"gate-excuse: checks.json gates.{role}.none uses forbidden excuse {pat.pattern!r}"
                            )
                            break
    exc_path = root / "comment-exceptions.json"
    if exc_path.is_file():
        data = json.loads(exc_path.read_text())
        for idx, entry in enumerate(data.get("exceptions") or []):
            if not isinstance(entry, dict):
                continue
            reason = str(entry.get("reason", ""))
            for pat in FORBIDDEN_EXCUSE_PATTERNS:
                if pat.search(reason):
                    findings.append(
                        f"comment-excuse: comment-exceptions.json[{idx}] uses forbidden excuse {pat.pattern!r}; "
                        "fix the code and remove the comment instead"
                    )
                    break
    return findings


def check_oracle_disclosure(root: Path, paths: list[str] | None = None) -> list[str]:
    findings: list[str] = []
    if paths is None:
        candidates = sorted(
            p.relative_to(root).as_posix()
            for p in root.rglob("*.md")
            if ".git" not in p.parts and ".evidence" not in p.parts
        )
    else:
        candidates = [p for p in paths if p.endswith(".md")]
    for rel in candidates:
        full = root / rel
        if not full.is_file():
            continue
        for lineno, line in enumerate(full.read_text(errors="replace").splitlines(), 1):
            for pat in ORACLE_BENCHMARK_PATTERNS:
                if pat.search(line):
                    findings.append(
                        f"oracle-disclosure: {rel}:{lineno} contains measured Oracle benchmark data; "
                        "keep raw numbers in ignored .evidence/ only"
                    )
                    break
    return findings


def tracked_files(root: Path) -> list[str]:
    proc = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return []
    return [p for p in proc.stdout.split("\0") if p]


def check_tracked_hygiene(root: Path, files: list[str] | None = None) -> list[str]:
    findings: list[str] = []
    for rel in (files if files is not None else tracked_files(root)):
        for pat in FORBIDDEN_TRACKED_PATTERNS:
            if pat.search(rel):
                findings.append(
                    f"tracked-hygiene: {rel} matches forbidden tracked artifact/cache/secret pattern {pat.pattern!r}"
                )
                break
    return findings


def check_agent_text_budget(root: Path) -> list[str]:
    findings: list[str] = []
    for rel, max_bytes in sorted(AGENT_TEXT_BUDGETS.items()):
        path = root / rel
        if not path.is_file():
            continue
        size = path.stat().st_size
        if size > max_bytes:
            findings.append(
                f"agent-text-budget: {rel} is {size} bytes (budget {max_bytes}); "
                "move rules into executable checks/tests instead of adding prose"
            )
    return findings


def check_all(root: Path = ROOT) -> list[str]:
    return (
        check_rust_boundaries(root)
        + check_excuses(root)
        + check_oracle_disclosure(root)
        + check_tracked_hygiene(root)
        + check_agent_text_budget(root)
    )


def main() -> int:
    findings = check_all(ROOT)
    for item in findings:
        print(item, file=sys.stderr)
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
