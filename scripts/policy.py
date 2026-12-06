from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
POLICY = "scripts/text-policy.json"


def tracked_paths(root: Path) -> list[str]:
    result = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True)
    return sorted(set(result.stdout.decode().rstrip("\0").split("\0"))) if result.stdout else []


def safe_relative(value: object) -> bool:
    return isinstance(value, str) and bool(value) and not value.startswith("/") and not re.match(r"^[A-Za-z]:", value) and "\\" not in value and all(part not in ("", ".", "..") for part in value.split("/"))


def config_problems(data: object) -> list[str]:
    required = {"schema_version", "max_total_bytes", "allowed_markdown", "forbidden_components", "forbidden_suffixes"}
    if not isinstance(data, dict) or set(data) != required:
        return ["text-policy: expected " + ", ".join(sorted(required))]
    found = []
    if type(data["schema_version"]) is not int or data["schema_version"] != 2:
        found.append("text-policy: schema_version must be integer 2")
    if type(data["max_total_bytes"]) is not int or data["max_total_bytes"] < 1:
        found.append("text-policy: max_total_bytes must be a positive integer")
    allowed = data["allowed_markdown"]
    if not isinstance(allowed, list) or not all(safe_relative(p) and p.lower().endswith(".md") for p in allowed):
        found.append("text-policy: allowed_markdown must list relative Markdown paths")
    elif len(set(allowed)) != len(allowed):
        found.append("text-policy: duplicate allowed_markdown entries")
    for key in ("forbidden_components", "forbidden_suffixes"):
        if not isinstance(data[key], list) or not all(isinstance(v, str) and v and "/" not in v for v in data[key]):
            found.append(f"text-policy: {key} must be a list of nonempty names")
    return found


def markdown_links(root: Path, rel: str, text: str) -> list[str]:
    findings = []
    prose = []
    fence = None
    for line in text.splitlines(keepends=True):
        marker = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", line.rstrip("\n"))
        if fence:
            if marker and marker[1][0] == fence[0] and len(marker[1]) >= len(fence) and not marker[2].strip():
                fence = None
        elif marker:
            fence = marker[1]
        elif not line.startswith(("    ", "\t")):
            prose.append(line)
    text = re.sub(r"(?<!`)(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)", "", "".join(prose))
    destinations = re.findall(r"\[[^\]]*\]\((?:<([^<>\n]*)>|([^\s)]+))(?:\s+[^)]*)?\)", text)
    destinations += re.findall(r"^ {0,3}\[(?!\^)[^\]\n]+\]:[ \t]*(?:<([^<>\n]*)>|(\S+))", text, re.MULTILINE)
    for angle, bare in destinations:
        target = angle or bare
        if re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target) or target.startswith("#"):
            continue
        path = unquote(target.split("#", 1)[0])
        resolved = (root / rel).parent.joinpath(path).resolve()
        if not resolved.is_relative_to(root.resolve()) or not resolved.exists():
            findings.append(f"{rel}: broken or escaping link {target!r}")
    return findings


def check(root: Path) -> dict:
    root = root.resolve()
    try:
        data = json.loads((root / POLICY).read_text(encoding="utf-8"))
        findings = config_problems(data)
        if findings:
            return {"ok": False, "findings": findings, "active_bytes": 0}
        paths = tracked_paths(root)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        return {"ok": False, "findings": [f"policy unavailable: {exc}"], "active_bytes": 0}
    active = {p for p in paths if p.lower().endswith(".md")}
    allowed = set(data["allowed_markdown"])
    findings = [f"{p}: unlisted Markdown file" for p in sorted(active - allowed)]
    findings += [f"{p}: missing allowlisted Markdown file" for p in sorted(allowed - active)]
    total = 0
    for rel in sorted(active):
        path = root / rel
        if path.is_symlink() or not path.is_file():
            findings.append(f"{rel}: active prose must be a regular file")
            continue
        raw = path.read_bytes()
        total += len(raw)
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            findings.append(f"{rel}: prose must be UTF-8")
            continue
        if b"\r" in raw:
            findings.append(f"{rel}: prose must use LF line endings")
        findings += markdown_links(root, rel, text)
        if rel.startswith(".agents/skills/") and rel.endswith("/SKILL.md"):
            name = Path(rel).parent.name
            if not re.match(rf"\A---\nname: {re.escape(name)}\ndescription: [^\n]+\n---\n", text):
                findings.append(f"{rel}: skill frontmatter must match its directory name and have a description")
            adapter = root / ".claude/skills" / name
            if adapter.relative_to(root).as_posix() not in paths or not adapter.is_symlink() or os.readlink(adapter) != f"../../.agents/skills/{name}" or not adapter.joinpath("SKILL.md").is_file():
                findings.append(f"{rel}: missing or broken canonical skill adapter")
    if total > data["max_total_bytes"]:
        findings.append(f"active prose: {total} bytes exceeds {data['max_total_bytes']}")
    for rel in paths:
        parts = PurePosixPath(rel).parts
        if any(p in data["forbidden_components"] for p in parts) or any(rel.endswith(s) for s in data["forbidden_suffixes"]):
            findings.append(f"{rel}: generated or credential-like file must not be tracked")
        if any((p == ".env" or (p.startswith(".env.") and not p.endswith(".example"))) for p in parts):
            findings.append(f"{rel}: environment secrets must not be tracked")
    for rel in paths:
        if rel.startswith(".claude/skills/"):
            name = rel.removeprefix(".claude/skills/")
            if "/" in name or f".agents/skills/{name}/SKILL.md" not in active:
                findings.append(f"{rel}: orphaned or copied skill adapter")
    return {"ok": not findings, "active_bytes": total, "active_files": len(active), "findings": findings}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Check tracked Markdown, skill adapters and forbidden paths.")
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    result = check(args.root)
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"text-policy: {'PASS' if result['ok'] else 'FAIL'}; active prose {result['active_bytes']} bytes")
        for finding in result["findings"]:
            print(finding)
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
