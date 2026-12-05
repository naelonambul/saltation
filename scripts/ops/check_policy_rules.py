#!/usr/bin/env python3

from __future__ import annotations

import argparse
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

AGENT_TEXT_BUDGETS = {
    "AGENTS.md": 2048,
    "REVIEW.md": 1536,
}


def rust_tokens(text: str) -> list[str]:
    tokens: list[str] = []
    i = 0
    while i < len(text):
        if text.startswith("//", i):
            end = text.find("\n", i)
            i = len(text) if end < 0 else end
        elif text.startswith("/*", i):
            depth = 1
            i += 2
            while i < len(text) and depth:
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
        elif match := re.match(r'(?:br|cr|r)(#*)"', text[i:]):
            end_marker = '"' + match[1]
            end = text.find(end_marker, i + match.end())
            i = len(text) if end < 0 else end + len(end_marker)
        elif match := re.match(r"(?:b)?'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'", text[i:]):
            i += match.end()
        elif text[i] == '"' or text.startswith(('b"', 'c"'), i):
            i += 1 if text[i] == '"' else 2
            while i < len(text):
                if text[i] == "\\":
                    i += 2
                elif text[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
        elif match := re.match(r"(?:r#)?[A-Za-z_][A-Za-z_0-9]*|::|[^\s]", text[i:]):
            tokens.append(match[0].removeprefix("r#"))
            i += match.end()
        else:
            i += 1
    return tokens


def rust_use_tree(tokens: list[str], start: int, prefix: tuple[str, ...] = ()) -> tuple[list[tuple[str, ...]], int]:
    paths: list[tuple[str, ...]] = []
    path = prefix
    i = start
    while i < len(tokens):
        token = tokens[i]
        if token == "{":
            i += 1
            while i < len(tokens) and tokens[i] != "}":
                children, end = rust_use_tree(tokens, i, path)
                paths.extend(children)
                i = max(i + 1, end)
                if i < len(tokens) and tokens[i] == ",":
                    i += 1
            return paths, i + 1
        if token in (",", "}", ";"):
            break
        if token == "as":
            i += 2
            break
        if token != "::":
            path += (token,)
        i += 1
    return [path], i


def rust_paths(tokens: list[str], module: list[str]) -> list[tuple[tuple[str, ...], list[str]]]:
    paths: list[tuple[tuple[str, ...], list[str]]] = []
    scopes: list[bool] = []
    current = module.copy()
    i = 0
    while i < len(tokens):
        if tokens[i] == "mod" and i + 2 < len(tokens) and tokens[i + 2] == "{":
            current.append(tokens[i + 1])
            scopes.append(True)
            i += 3
        elif tokens[i] == "{":
            scopes.append(False)
            i += 1
        elif tokens[i] == "}":
            if scopes and scopes.pop():
                current.pop()
            i += 1
        elif tokens[i] == "use":
            found, i = rust_use_tree(tokens, i + 1)
            paths.extend((path, current.copy()) for path in found)
        elif tokens[i] in ("crate", "super", "self") and i + 1 < len(tokens) and tokens[i + 1] == "::":
            path = [tokens[i]]
            i += 1
            while i + 1 < len(tokens) and tokens[i] == "::":
                path.append(tokens[i + 1])
                i += 2
            paths.append((tuple(path), current.copy()))
        else:
            i += 1
    return paths


def resolve_rust_path(path: tuple[str, ...], module: list[str]) -> list[str]:
    parts = list(path)
    if not parts:
        return []
    if parts[0] == "crate":
        return parts[1:]
    resolved = module.copy()
    if parts[0] == "self":
        parts.pop(0)
    elif parts[0] != "super":
        return []
    while parts and parts[0] == "super":
        parts.pop(0)
        if not resolved:
            return []
        resolved.pop()
    return resolved + parts


def _feature_owner(rel_parts: list[str]) -> str | None:
    if len(rel_parts) == 2 and rel_parts[1] != "mod.rs":
        return Path(rel_parts[1]).stem
    if len(rel_parts) >= 3:
        return rel_parts[1]
    return None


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
                rel_parts = rel.split("/")
                module = rel_parts[:-1]
                if rs_file.name != "mod.rs":
                    module = module + [rs_file.stem]
                owner = _feature_owner(rel_parts)
                for path, context in rust_paths(rust_tokens(rs_file.read_text(errors="replace")), module):
                    resolved = resolve_rust_path(path, context)
                    if not resolved or resolved[0] != "features":
                        continue
                    target = resolved[1] if len(resolved) > 1 else "*"
                    if target == "self":
                        target = "*"
                    if area == "features" and (owner is None or target == owner):
                        continue
                    reason = (
                        "shared must not depend on features" if area == "shared" else
                        f"features must not import sibling features; route shared state through {rel_root}/shared/"
                    )
                    findings.append(f"boundary: {rel_root}/{rel} imports crate::features::{target}; {reason}")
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


def check_oracle_disclosure(root: Path, paths: list[str] | None = None, pr_body: Path | None = None) -> list[str]:
    findings: list[str] = []
    try:
        file_list = paths if paths is not None else tracked_files(root)
    except RuntimeError as exc:
        return [f"oracle-disclosure: {exc}"]
    candidates = sorted(p for p in file_list if p.endswith(".md") and not p.startswith(".evidence/"))
    sources = [(rel, root / rel) for rel in candidates]
    if pr_body is not None:
        sources.append(("PR body", pr_body))
    for rel, full in sources:
        try:
            content = full.read_text(errors="replace")
        except OSError as exc:
            findings.append(f"oracle-disclosure: {rel}: {exc}")
            continue
        for lineno, line in enumerate(content.splitlines(), 1):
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


def check_all(root: Path = ROOT, paths: list[str] | None = None, pr_body: Path | None = None) -> list[str]:
    return (
        check_rust_boundaries(root)
        + check_excuses(root)
        + check_oracle_disclosure(root, paths, pr_body)
        + check_tracked_hygiene(root, paths)
        + check_agent_text_budget(root)
    )


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--oracle-disclosure-only", action="store_true")
    parser.add_argument("--pr-body", type=Path)
    parser.add_argument("--files-from", type=Path, help="UTF-8 newline- or NUL-delimited repository-relative file list; replaces git ls-files")
    args = parser.parse_args(argv)
    paths = None
    try:
        if args.files_from is not None:
            content = args.files_from.read_text()
            paths = [p for p in (content.split("\0") if "\0" in content else content.splitlines()) if p]
            for path in paths:
                if Path(path).is_absolute() or ".." in Path(path).parts or not (root / path).resolve().is_relative_to(root.resolve()):
                    raise ValueError(f"file list path escapes repository: {path}")
        findings = (
            check_oracle_disclosure(root, paths, args.pr_body) if args.oracle_disclosure_only
            else check_all(root, paths, args.pr_body)
        )
    except (OSError, ValueError) as exc:
        findings = [f"policy-input: {exc}"]
    for item in findings:
        print(item, file=sys.stderr)
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
