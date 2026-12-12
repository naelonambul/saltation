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
REGULAR_MODES = {"100644", "100755"}


def tracked_entries(root: Path) -> dict[str, str]:
    result = subprocess.run(["git", "ls-files", "--stage", "-z"], cwd=root, capture_output=True, check=True)
    entries = {}
    for record in result.stdout.split(b"\0"):
        if not record:
            continue
        metadata, path = record.split(b"\t", 1)
        mode, _, stage = metadata.decode("ascii").split()
        rel = os.fsdecode(path)
        if stage != "0":
            raise ValueError(f"{rel}: unresolved index conflict")
        entries[rel] = mode
    return entries


def safe_relative(value: object) -> bool:
    return (
        isinstance(value, str) and bool(value) and not value.startswith("/")
        and not re.match(r"^[A-Za-z]:", value) and "\\" not in value
        and not any(ord(char) < 32 or ord(char) == 127 for char in value)
        and all(part not in ("", ".", "..") for part in value.split("/"))
    )


def config_problems(data: object) -> list[str]:
    required = {"schema_version", "max_total_bytes", "allowed_markdown", "forbidden_components", "forbidden_suffixes", "owned_inventory"}
    if not isinstance(data, dict) or set(data) != required:
        return ["text-policy: expected " + ", ".join(sorted(required))]
    found = []
    if type(data["schema_version"]) is not int or data["schema_version"] != 3:
        found.append("text-policy: schema_version must be integer 3")
    if type(data["max_total_bytes"]) is not int or data["max_total_bytes"] < 1:
        found.append("text-policy: max_total_bytes must be a positive integer")
    allowed = data["allowed_markdown"]
    if not isinstance(allowed, list) or not all(safe_relative(p) and p.lower().endswith(".md") for p in allowed):
        found.append("text-policy: allowed_markdown must list relative Markdown paths")
    elif len(set(allowed)) != len(allowed):
        found.append("text-policy: duplicate allowed_markdown entries")
    if not safe_relative(data["owned_inventory"]):
        found.append("text-policy: owned_inventory must be a safe relative path")
    for key in ("forbidden_components", "forbidden_suffixes"):
        if not isinstance(data[key], list) or not all(isinstance(v, str) and v and "/" not in v and "\\" not in v for v in data[key]):
            found.append(f"text-policy: {key} must be a list of nonempty names")
    return found


def regular_file(root: Path, rel: str, entries: dict[str, str]) -> Path:
    path = root / rel
    if entries.get(rel) not in REGULAR_MODES or path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(root):
        raise ValueError(f"{rel}: must be a tracked regular file inside the repository")
    return path


def inventory_problems(root: Path, rel: str, entries: dict[str, str]) -> list[str]:
    try:
        items = regular_file(root, rel, entries).read_text(encoding="utf-8").splitlines()
    except (OSError, ValueError, RuntimeError) as exc:
        return [f"copy-managed inventory unavailable: {exc}"]
    found = []
    if rel not in items:
        found.append(f"{rel}: copy-managed inventory must list itself")
    if len(items) != len(set(items)):
        found.append(f"{rel}: duplicate copy-managed entries")
    for item in items:
        if not safe_relative(item):
            found.append(f"{rel}: unsafe copy-managed path {item!r}")
        elif item not in entries:
            found.append(f"{rel}: untracked copy-managed path {item!r}")
        else:
            try:
                path = root / item
                if entries[item] == "120000":
                    if not path.is_symlink() or not path.resolve().is_relative_to(root) or not path.exists():
                        raise ValueError(f"{item}: unsafe or unavailable copy-managed symlink")
                else:
                    regular_file(root, item, entries)
            except (OSError, ValueError, RuntimeError) as exc:
                found.append(str(exc))
    return found


def tracked_link_path(root: Path, original: Path, entries: dict[str, str]) -> bool:
    current = root
    pending = list(reversed(original.relative_to(root).parts))
    while pending:
        part = pending.pop()
        if part == "..":
            current = current.parent
            continue
        component = current / part
        if not component.is_symlink():
            current = component
            continue
        if entries.get(component.relative_to(root).as_posix()) != "120000":
            return False
        target = component.readlink()
        if target.is_absolute():
            current = root
            target = target.relative_to(root)
        pending.extend(reversed(target.parts))
    return True


def markdown_links(root: Path, rel: str, text: str, entries: dict[str, str]) -> list[str]:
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
        if re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target) or target.startswith(("#", "//")):
            continue
        path = unquote(target.split("#", 1)[0].split("?", 1)[0])
        try:
            original = (root / rel).parent.joinpath(path)
            resolved = original.resolve()
            if not resolved.is_relative_to(root) or not resolved.exists():
                findings.append(f"{rel}: broken or escaping link {target!r}")
                continue
            dest = resolved.relative_to(root).as_posix()
            directory = resolved.is_dir() and any(dest == "." or p.startswith(dest + "/") for p in entries)
            if (dest not in entries and not directory) or not tracked_link_path(root, original, entries):
                findings.append(f"{rel}: untracked local link {target!r}")
        except (OSError, ValueError, RuntimeError):
            findings.append(f"{rel}: invalid or inaccessible link {target!r}")
    return findings


def check(root: Path) -> dict:
    root = root.resolve()
    try:
        entries = tracked_entries(root)
        data = json.loads(regular_file(root, POLICY, entries).read_text(encoding="utf-8"))
        findings = config_problems(data)
        if findings:
            return {"ok": False, "findings": findings, "active_bytes": 0}
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        return {"ok": False, "findings": [f"policy unavailable: {exc}"], "active_bytes": 0}
    paths = set(entries)
    active = {p for p in paths if p.lower().endswith(".md")}
    allowed = set(data["allowed_markdown"])
    findings = [f"{p}: unlisted Markdown file" for p in sorted(active - allowed)]
    findings += [f"{p}: missing allowlisted Markdown file" for p in sorted(allowed - active)]
    findings += inventory_problems(root, data["owned_inventory"], entries)
    total = 0
    for rel in sorted(active):
        try:
            raw = regular_file(root, rel, entries).read_bytes()
        except (OSError, ValueError, RuntimeError) as exc:
            findings.append(str(exc))
            continue
        total += len(raw)
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            findings.append(f"{rel}: prose must be UTF-8")
            continue
        if b"\r" in raw:
            findings.append(f"{rel}: prose must use LF line endings")
        findings += markdown_links(root, rel, text, entries)
        if rel.startswith(".agents/skills/") and rel.endswith("/SKILL.md"):
            name = Path(rel).parent.name
            if not re.match(rf"\A---\nname: {re.escape(name)}\ndescription: [^\s\n][^\n]*\n---\n", text):
                findings.append(f"{rel}: skill frontmatter must match its directory name and have a description")
            adapter_rel = f".claude/skills/{name}"
            adapter = root / adapter_rel
            try:
                valid = (
                    entries.get(adapter_rel) == "120000" and adapter.is_symlink()
                    and os.readlink(adapter) == f"../../.agents/skills/{name}"
                    and adapter.resolve() == (root / rel).parent.resolve()
                    and adapter.joinpath("SKILL.md").is_file()
                )
            except (OSError, ValueError, RuntimeError):
                valid = False
            if not valid:
                findings.append(f"{rel}: missing or broken canonical skill adapter (index mode must be 120000)")
    if total > data["max_total_bytes"]:
        findings.append(f"active prose: {total} bytes exceeds {data['max_total_bytes']}")
    for rel in sorted(paths):
        parts = PurePosixPath(rel).parts
        if any(p in data["forbidden_components"] for p in parts) or any(rel.endswith(s) for s in data["forbidden_suffixes"]):
            findings.append(f"{rel}: generated or credential-like file must not be tracked")
        if any((p == ".env" or (p.startswith(".env.") and not p.endswith(".example"))) for p in parts):
            findings.append(f"{rel}: environment secrets must not be tracked")
        if rel.startswith(".claude/skills/"):
            name = rel.removeprefix(".claude/skills/")
            if "/" in name or f".agents/skills/{name}/SKILL.md" not in active:
                findings.append(f"{rel}: orphaned or copied skill adapter")
    return {"ok": not findings, "active_bytes": total, "active_files": len(active), "findings": findings}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Check tracked Markdown, skill adapters, upgrade inventory and forbidden paths.")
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
