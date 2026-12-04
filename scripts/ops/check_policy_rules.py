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
    re.compile(r"\|\s*A-Time\s*\|", re.IGNORECASE),
    re.compile(r"\b(?:consistent gets\s*[:=|]\s*\d+|\d[\d,]*\s+consistent gets)\b", re.IGNORECASE),
    re.compile(
        r"\b(?:db file (?:sequential|scattered) read\s*[:=|]\s*\d+|\d[\d,]*\s+db file (?:sequential|scattered) read)\b",
        re.IGNORECASE,
    ),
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

RUST_STRIP_RE = re.compile(
    r"//[^\n]*|/\*.*?\*/|r#*\".*?\"#*|\".*?(?<!\\)\"",
    re.DOTALL,
)
RUST_FEATURES_SINGLE_RE = re.compile(r"\bcrate::features::([a-zA-Z0-9_]+)\b")
RUST_FEATURES_GROUP_RE = re.compile(r"\bcrate::features::\{([^}]+)\}")
RUST_SUPER_SINGLE_RE = re.compile(r"\bsuper::([a-zA-Z0-9_]+)\b")
RUST_SUPER_GROUP_RE = re.compile(r"\bsuper::\{([^}]+)\}")

AGENT_TEXT_BUDGETS = {
    "AGENTS.md": 2048,
    "REVIEW.md": 1536,
}


def strip_rust_comments_and_strings(text: str) -> str:
    return RUST_STRIP_RE.sub(" ", text)


def _group_modules(group_body: str) -> list[str]:
    mods: list[str] = []
    for item in group_body.split(","):
        head = item.strip().split("::", 1)[0].split(" as ", 1)[0].strip()
        if head and head not in ("self", "*"):
            mods.append(head)
    return mods


def _feature_owner(rel_parts: list[str]) -> str | None:
    if len(rel_parts) == 2 and rel_parts[1] != "mod.rs":
        return Path(rel_parts[1]).stem
    if len(rel_parts) >= 3:
        return rel_parts[1]
    return None


def _known_feature_names(features_dir: Path) -> set[str]:
    names: set[str] = set()
    for child in features_dir.iterdir():
        if child.is_dir():
            names.add(child.name)
        elif child.is_file() and child.suffix == ".rs" and child.name != "mod.rs":
            names.add(child.stem)
    return names


def check_rust_boundaries(root: Path) -> list[str]:
    findings: list[str] = []
    for rel_root in RUST_SRC_ROOTS:
        src_root = root / rel_root
        if not src_root.is_dir():
            continue
        features_dir = src_root / "features"
        known_features = _known_feature_names(features_dir) if features_dir.is_dir() else set()
        for area in ("shared", "features"):
            base = src_root / area
            if not base.is_dir():
                continue
            for rs_file in sorted(base.rglob("*.rs")):
                rel = rs_file.relative_to(src_root).as_posix()
                rel_parts = rel.split("/")
                cleaned = strip_rust_comments_and_strings(rs_file.read_text(errors="replace"))
                targets = list(RUST_FEATURES_SINGLE_RE.findall(cleaned))
                for body in RUST_FEATURES_GROUP_RE.findall(cleaned):
                    targets.extend(_group_modules(body))
                if area == "shared":
                    for target_mod in targets:
                        findings.append(
                            f"boundary: {rel_root}/{rel} imports crate::features::{target_mod}; "
                            "shared must not depend on features"
                        )
                    continue
                owner = _feature_owner(rel_parts)
                if owner is None:
                    continue
                if len(rel_parts) == 2 or (len(rel_parts) == 3 and rel_parts[2] == "mod.rs"):
                    super_targets = list(RUST_SUPER_SINGLE_RE.findall(cleaned))
                    for body in RUST_SUPER_GROUP_RE.findall(cleaned):
                        super_targets.extend(_group_modules(body))
                    for target_mod in super_targets:
                        if target_mod in known_features and target_mod != owner:
                            targets.append(target_mod)
                for target_mod in targets:
                    if target_mod != owner:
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
                    reason = " ".join(value["none"].split())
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
            reason = " ".join(str(entry.get("reason", "")).split())
            for pat in FORBIDDEN_EXCUSE_PATTERNS:
                if pat.search(reason):
                    findings.append(
                        f"comment-excuse: comment-exceptions.json[{idx}] uses forbidden excuse {pat.pattern!r}; "
                        "fix the code and remove the comment instead"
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
        raise RuntimeError(f"git ls-files failed with exit code {proc.returncode}: {proc.stderr.strip()}")
    return [p for p in proc.stdout.split("\0") if p]


def check_oracle_disclosure(root: Path, paths: list[str] | None = None) -> list[str]:
    findings: list[str] = []
    try:
        file_list = paths if paths is not None else tracked_files(root)
    except RuntimeError as exc:
        return [f"oracle-disclosure: {exc}"]
    candidates = sorted(p for p in file_list if p.endswith(".md") and not p.startswith(".evidence/"))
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


def check_tracked_hygiene(root: Path, files: list[str] | None = None) -> list[str]:
    findings: list[str] = []
    try:
        file_list = files if files is not None else tracked_files(root)
    except RuntimeError as exc:
        return [f"tracked-hygiene: {exc}"]
    for rel in file_list:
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
