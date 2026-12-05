from __future__ import annotations

import argparse
import hashlib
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


def active_text(path: str) -> bool:
    parts = PurePosixPath(path).parts
    return path.endswith(".md") and not (len(parts) >= 3 and parts[0] == "changes" and parts[1] != "_template")


def safe_relative(value: object) -> bool:
    return isinstance(value, str) and bool(value) and not value.startswith("/") and not re.match(r"^[A-Za-z]:", value) and "\\" not in value and all(part not in ("", ".", "..") for part in value.split("/"))


def config_problems(data: object) -> list[str]:
    required = {"schema", "active_max_bytes", "limits", "forbidden_components", "forbidden_suffixes"}
    if not isinstance(data, dict) or not required <= set(data) or set(data) - required - {"history_integrity"}:
        return ["text-policy: expected schema, active_max_bytes, limits, forbidden_components, forbidden_suffixes"]
    found = []
    if data.get("history_integrity", "status") not in ("status", "strict"):
        found.append("text-policy: history_integrity must be status or strict")
    if type(data["schema"]) is not int or data["schema"] != 1:
        found.append("text-policy: schema must be integer 1")
    if type(data["active_max_bytes"]) is not int or data["active_max_bytes"] < 1:
        found.append("text-policy: active_max_bytes must be a positive integer")
    if not isinstance(data["limits"], dict) or not data["limits"]:
        found.append("text-policy: limits must be a nonempty path-to-byte-limit object")
    else:
        for path, limit in data["limits"].items():
            if not safe_relative(path) or not active_text(path) or type(limit) is not int or limit < 1:
                found.append(f"text-policy: invalid limit {path!r}")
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
    for angle, bare in re.findall(r"\[[^\]]*\]\((?:<([^<>\n]*)>|([^\s)]+))(?:\s+[^)]*)?\)", text):
        target = angle or bare
        if re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target) or target.startswith("#"):
            continue
        path = unquote(target.split("#", 1)[0])
        resolved = (root / rel).parent.joinpath(path).resolve()
        if not resolved.is_relative_to(root.resolve()) or not resolved.exists():
            findings.append(f"{rel}: broken or escaping link {target!r}")
    return findings


def history_findings(root: Path, paths: list[str]) -> list[str]:
    findings = []
    for rel in paths:
        if not re.fullmatch(r"changes/[^/]+/change\.json", rel) or rel.startswith("changes/_template/"):
            continue
        try:
            data = json.loads((root / rel).read_text(encoding="utf-8"))
            approvals = data.get("approvals", []) if isinstance(data, dict) else None
            if not isinstance(approvals, list):
                raise ValueError("approvals must be a list")
            for claim in approvals:
                if not isinstance(claim, dict):
                    raise ValueError("approval must be an object")
                artifact = claim.get("artifact")
                if artifact not in ("intent.md", "spec.md", "plan.md"):
                    raise ValueError("approval artifact is outside the chain")
                expected = claim.get("sha256")
                if expected is None:
                    continue
                payload = (root / rel).parent.joinpath(artifact).read_bytes()
                if expected != "sha256:" + hashlib.sha256(payload).hexdigest():
                    findings.append(f"{rel}: approval-bound {artifact} changed; use a new change or obtain a fresh approval")
        except (OSError, ValueError, TypeError) as exc:
            findings.append(f"{rel}: cannot validate approval-bound bytes: {exc}")
    return findings


def host_findings(data: object) -> list[str]:
    if not isinstance(data, dict) or set(data) != {"ruleset", "repository", "agent_login"}:
        return ["host snapshot requires ruleset, repository and agent_login"]
    ruleset, repository = data["ruleset"], data["repository"]
    if not isinstance(ruleset, dict) or not isinstance(repository, dict):
        return ["host ruleset and repository must be objects"]
    findings = []
    if ruleset.get("enforcement") != "active" or ruleset.get("bypass_actors") != []:
        findings.append("host: require active enforcement with no bypass actors")
    if ruleset.get("target") != "branch":
        findings.append("host: ruleset target must be branch")
    conditions = ruleset.get("conditions", {}).get("ref_name", {}) if isinstance(ruleset.get("conditions"), dict) else {}
    if not isinstance(conditions, dict) or conditions.get("include") != ["~DEFAULT_BRANCH"] or conditions.get("exclude") != []:
        findings.append("host: require the default branch with no exclusions")
    rules = ruleset.get("rules", [])
    if not isinstance(rules, list) or not all(isinstance(r, dict) and isinstance(r.get("type"), str) for r in rules):
        return findings + ["host: rules must be objects with a type"]
    by_type = {r["type"]: r for r in rules}
    if len(by_type) != len(rules):
        findings.append("host: duplicate rule types")
    for name in ("deletion", "non_fast_forward", "pull_request", "required_status_checks"):
        if name not in by_type:
            findings.append(f"host: missing {name}")
    pr = by_type.get("pull_request", {}).get("parameters", {})
    if not isinstance(pr, dict):
        pr = {}
    if type(pr.get("required_approving_review_count")) is not int or pr["required_approving_review_count"] < 1:
        findings.append("host: at least one owner review is required; a trust-stage change is an owner decision")
    for field in ("dismiss_stale_reviews_on_push", "require_last_push_approval"):
        if pr.get(field) is not True:
            findings.append(f"host: {field} must be true")
    if pr.get("allowed_merge_methods") != ["squash"]:
        findings.append("host: pull requests must use squash merge")
    checks = by_type.get("required_status_checks", {}).get("parameters", {})
    if not isinstance(checks, dict):
        checks = {}
    if checks.get("strict_required_status_checks_policy") is not True:
        findings.append("host: status checks must require an up-to-date branch")
    required = checks.get("required_status_checks", [])
    if not isinstance(required, list) or not any(isinstance(c, dict) and c.get("context") == "summary" and c.get("integration_id") == 15368 for c in required):
        findings.append("host: require the summary check from the supplied Actions integration")
    for key, expected in (("allow_squash_merge", True), ("allow_merge_commit", False), ("allow_rebase_merge", False)):
        if repository.get(key) is not expected:
            findings.append(f"host: {key} must be {expected}")
    if not isinstance(data["agent_login"], str) or not data["agent_login"].strip():
        findings.append("host: AGENT_LOGIN must name the separately provisioned agent identity")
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
    active = {p for p in paths if active_text(p)}
    limits = data["limits"]
    forbidden_components = set(data["forbidden_components"])
    require_claude_adapters = ".claude" not in forbidden_components
    findings = [f"{p}: active prose has no byte budget; encode the rule or register an explicit budget" for p in sorted(active - limits.keys())]
    findings += [f"{p}: budget names a missing active file" for p in sorted(limits.keys() - active)]
    total = 0
    for rel in sorted(active):
        path = root / rel
        if path.is_symlink() or not path.is_file():
            findings.append(f"{rel}: active prose must be a regular file")
            continue
        raw = path.read_bytes()
        total += len(raw)
        if rel in limits and len(raw) > limits[rel]:
            findings.append(f"{rel}: {len(raw)} bytes exceeds {limits[rel]}; move enforceable rules into checks")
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
            if require_claude_adapters:
                adapter = root / ".claude/skills" / name
                if not adapter.is_symlink() or os.readlink(adapter) != f"../../.agents/skills/{name}" or not adapter.joinpath("SKILL.md").is_file():
                    findings.append(f"{rel}: missing or broken canonical skill adapter")
    if total > data["active_max_bytes"]:
        findings.append(f"active prose: {total} bytes exceeds {data['active_max_bytes']}")
    for rel in paths:
        parts = PurePosixPath(rel).parts
        if forbidden_components.intersection(parts) or any(rel.endswith(s) for s in data["forbidden_suffixes"]):
            findings.append(f"{rel}: forbidden file path must not be tracked")
        if any((p == ".env" or p.startswith(".env.")) and not p.endswith(".example") for p in parts):
            findings.append(f"{rel}: environment secrets must not be tracked")
    for rel in paths:
        if re.fullmatch(r"changes/[^/]+/review\.json", rel):
            try:
                if __package__:
                    from .contracts import review
                else:
                    from contracts import review
                review(json.loads((root / rel).read_text(encoding="utf-8")))
            except (OSError, ValueError, TypeError, KeyError) as exc:
                findings.append(f"{rel}: invalid structured review: {exc}")
    mode = data.get("history_integrity", "status")
    if mode == "strict":
        findings += history_findings(root, paths)
    return {"ok": not findings, "active_bytes": total, "active_files": len(active), "history_integrity": mode, "findings": findings}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Check tracked prose budgets, adapters, links and generated files; history_integrity=status preserves repo.py lifecycle semantics, strict additionally freezes approval-bound bytes. Optionally validate an offline host snapshot.")
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--host-snapshot", type=Path)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    result = check(args.root)
    if args.host_snapshot:
        try:
            result["findings"] += host_findings(json.loads(args.host_snapshot.read_text(encoding="utf-8")))
        except (OSError, ValueError) as exc:
            result["findings"].append(f"host snapshot unavailable: {exc}")
        result["ok"] = not result["findings"]
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"text-policy: {'PASS' if result['ok'] else 'FAIL'}; active prose {result['active_bytes']} bytes")
        for finding in result["findings"]:
            print(finding)
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
