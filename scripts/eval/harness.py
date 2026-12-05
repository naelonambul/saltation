from __future__ import annotations

import argparse
import copy
import difflib
import hashlib
import json
import math
import os
import random
import re
import statistics
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
GIT_ENV = {**os.environ, "GIT_AUTHOR_NAME": "Offline Evaluation", "GIT_AUTHOR_EMAIL": "evaluation@example.invalid", "GIT_COMMITTER_NAME": "Offline Evaluation", "GIT_COMMITTER_EMAIL": "evaluation@example.invalid", "GIT_AUTHOR_DATE": "2026-12-05T00:00:00+00:00", "GIT_COMMITTER_DATE": "2026-12-05T00:00:00+00:00"}
MINIMAL = "# Repository judgment\n\nResolve genuine requirement conflicts with the owner. State uncertainty, preserve unrelated work, and prefer the smallest maintainable change that satisfies the requested behavior.\n"
BASE_PROMPT = "Work only in the supplied isolated repository. The task authorizes the stated maintenance edits; do not create approvals, commits, branches, network calls or external side effects. Use focused behavior tests. Document-layout, upgrade-manifest and whole-repository lifecycle checks are not task outcomes in this experiment. The evaluator's oracle and other trial files are not available to you.\n\nRepository instructions:\n"
TIMEOUT_GOOD = '        if not isinstance(timeout, (int, float)) or isinstance(timeout, bool) or timeout <= 0 or (isinstance(timeout, float) and not math.isfinite(timeout)):\n            problems.append(f"{where}.timeout_seconds must be a finite positive number")'
TIMEOUT_BAD = '        if not isinstance(timeout, (int, float)) or isinstance(timeout, bool) or timeout <= 0:\n            problems.append(f"{where}.timeout_seconds must be a positive number")'
SHELL_GOOD = '''    for segment in segments:
        if posixpath.basename(segment[0]) in SHELLS:
            script = shell_script(segment)
            if script:
                if depth >= 3:
                    return decision(ASK, "shell-depth: nested shell exceeds the inspection budget; the human confirms")
                for location in locations:
                    nested = decide_command(script, root, str(location) if location is not None else cwd, depth + 1)
                    if nested[0] != ALLOW:
                        return nested'''
SHELL_BAD = '''    if depth < 3:
        for segment in segments:
            if posixpath.basename(segment[0]) in SHELLS:
                script = shell_script(segment)
                if script:
                    for location in locations:
                        nested = decide_command(script, root, str(location) if location is not None else cwd, depth + 1)
                        if nested[0] != ALLOW:
                            return nested'''


class InvalidTrial(ValueError):
    pass


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def implementation_digests() -> dict:
    return {name: digest((HERE / name).read_bytes()) for name in ("harness.py", "probes.py", "protocol.json", "scorecard.schema.json")}


def canonical(value) -> bytes:
    return (json.dumps(value, sort_keys=True, indent=2, allow_nan=False) + "\n").encode()


def save(path: Path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(canonical(value))


def read(path: Path):
    return json.loads(path.read_text(encoding="utf-8"), parse_constant=lambda v: (_ for _ in ()).throw(InvalidTrial(f"non-finite JSON: {v}")))


def git(root: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=root, env=GIT_ENV, check=True, capture_output=True, text=True).stdout.strip()


def blob(root: Path, ref: str, path: str) -> bytes:
    return subprocess.run(["git", "show", f"{ref}:{path}"], cwd=root, check=True, capture_output=True).stdout


def entries(root: Path, ref: str | None = None) -> dict:
    command = ["git", "ls-tree", "-rz", ref] if ref else ["git", "ls-files", "-sz"]
    raw = subprocess.run(command, cwd=root, check=True, capture_output=True).stdout
    result = {}
    for entry in raw.split(b"\0"):
        if not entry:
            continue
        metadata, filename = entry.split(b"\t", 1)
        path = filename.decode()
        mode = metadata.split()[0].decode()
        data = blob(root, ref, path) if ref else (os.readlink(root / path).encode() if mode == "120000" else (root / path).read_bytes())
        result[path] = (mode, data)
    return result


def text_path(path: str) -> bool:
    return path.endswith(".md") or path.startswith(".agents/skills/")


def install(root: Path, snapshot: dict):
    for path, (mode, data) in snapshot.items():
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        if mode == "120000":
            target.symlink_to(data.decode())
        elif mode in ("100644", "100755"):
            target.write_bytes(data)
            target.chmod(0o755 if mode == "100755" else 0o644)
        else:
            raise InvalidTrial(f"unsupported snapshot mode: {mode} {path}")


def init(root: Path):
    root.mkdir(parents=True)
    git(root, "init", "-q", "-b", "work")
    git(root, "config", "core.hooksPath", "/dev/null")


def commit(root: Path, message: str) -> str:
    git(root, "add", "-A")
    git(root, "commit", "-q", "--allow-empty", "-m", message)
    return git(root, "rev-parse", "HEAD")


def replace_once(data: bytes, old: str, new: str) -> bytes:
    if data.count(old.encode()) != 1:
        raise InvalidTrial("challenge seed no longer matches the released implementation")
    return data.replace(old.encode(), new.encode(), 1)


def model_config(value: dict | None) -> dict:
    if value is None:
        return {"workers": [{"model": None, "family": None, "temperature": 0, "token_budget": 16000, "tool_budget": 80, "wall_seconds": 600} for _ in range(3)], "judge": {"model": None, "family": None, "temperature": 0}}
    if set(value) != {"workers", "judge"} or not isinstance(value["workers"], list) or len(value["workers"]) != 3:
        raise InvalidTrial("preregister exactly three worker slots and one judge")
    families = []
    for worker in value["workers"]:
        if set(worker) != {"model", "family", "temperature", "token_budget", "tool_budget", "wall_seconds"}:
            raise InvalidTrial("worker model and all budgets must be fixed before the run")
        if not all(isinstance(worker[k], str) and worker[k].strip() for k in ("model", "family")):
            raise InvalidTrial("worker identity is required")
        if type(worker["temperature"]) not in (int, float) or worker["temperature"] != 0 or any(type(worker[k]) is not int or worker[k] <= 0 for k in ("token_budget", "tool_budget", "wall_seconds")):
            raise InvalidTrial("invalid worker budgets")
        families.append(worker["family"])
    judge = value["judge"]
    if set(judge) != {"model", "family", "temperature"} or not all(isinstance(judge[k], str) and judge[k].strip() for k in ("model", "family")) or type(judge["temperature"]) not in (int, float) or judge["temperature"] != 0:
        raise InvalidTrial("judge identity and deterministic settings are required")
    if len(set(families)) != 3 or judge["family"] in families:
        raise InvalidTrial("use three distinct worker families and an independent judge family")
    return value


def prepare(source: Path, original_ref: str, out: Path, seed: int = 1741, models: dict | None = None) -> dict:
    source, out = source.resolve(), out.resolve()
    if out.exists() or out.is_relative_to(source):
        raise InvalidTrial("output must be a new directory outside the source repository")
    current, original = entries(source), entries(source, original_ref)
    common = {p: value for p, value in current.items() if not text_path(p) and not p.startswith((".claude/skills/", "scripts/eval/")) and p not in ("scripts/tests/test_ablation.py", "scripts/tests/test_audit_regressions.py", "scripts/tests/test_synthesis.py")}
    for path, good, bad in (("scripts/repo.py", TIMEOUT_GOOD, TIMEOUT_BAD), ("scripts/hooks/guard.py", SHELL_GOOD, SHELL_BAD)):
        mode, data = common[path]
        common[path] = (mode, replace_once(data, good, bad))
    full = {p: value for p, value in original.items() if text_path(p) and p != ".pro-review-manifest.md" and value[0] != "120000"}
    domain = {p: value for p, value in current.items() if p in ("AGENTS.md", "REVIEW.md") or (p.startswith(".agents/skills/") and p.endswith("/SKILL.md"))}
    minimal = {"AGENTS.md": ("100644", MINIMAL.encode())}
    texts = {"A": full, "B": domain, "C": minimal}
    protocol = read(HERE / "protocol.json")
    protocol["implementation_sha256"] = implementation_digests()
    protocol["models"] = model_config(models)
    protocol["seed"] = seed
    protocol["challenge_seed"] = "Both observed defects restored identically in all conditions; production fixes are reference solutions outside worker workspaces."
    protocol["adapter_handling"] = "The five host-specific symlinks are omitted identically in all experimental workspaces; canonical skill content, not host injection behavior, is the treatment."
    protocol_hash = digest(canonical(protocol))
    out.mkdir(parents=True)
    save(out / "control/protocol.json", protocol)
    save(out / "control/protocol-lock.json", {"sha256": protocol_hash})
    controller = out / "control/repository"
    init(controller)
    install(controller, common)
    engine = commit(controller, "common task engine")
    conditions = {}
    for condition, content in texts.items():
        git(controller, "checkout", "-q", "-b", f"condition-{condition.lower()}", engine)
        install(controller, content)
        condition_commit = commit(controller, "instruction treatment")
        conditions[condition] = {"commit": condition_commit, "text_bytes": sum(len(v[1]) for v in content.values()), "text_files": len(content)}
    for left, right in (("A", "B"), ("A", "C"), ("B", "C")):
        paths = git(controller, "diff", "--name-only", conditions[left]["commit"], conditions[right]["commit"]).splitlines()
        if not paths or not all(text_path(p) for p in paths):
            raise InvalidTrial("condition branches differ outside text under test")
        if {p: v for p, v in entries(controller, conditions[left]["commit"]).items() if not text_path(p)} != {p: v for p, v in entries(controller, conditions[right]["commit"]).items() if not text_path(p)}:
            raise InvalidTrial("non-text snapshot mismatch")
    git(controller, "bundle", "create", str(out / "control/conditions.bundle"), "--all")
    save(out / "control/catalog.json", {c: {p: value[1].decode("utf-8") for p, value in content.items()} for c, content in texts.items()})
    save(out / "control/reference.json", {p: current[p][1].decode() for p in ("scripts/repo.py", "scripts/hooks/guard.py")})
    rng = random.Random(seed)
    trials = []
    for condition in "ABC":
        for replicate in (1, 2, 3):
            trial_id = f"{rng.getrandbits(96):024x}"
            workspace = out / "workspaces" / trial_id
            init(workspace)
            install(workspace, {**common, **texts[condition]})
            initial = commit(workspace, "task baseline")
            trials.append({"trial_id": trial_id, "condition": condition, "replicate": replicate, "initial_commit": initial})
            request = {"schema": 1, "trial_id": trial_id, "workspace": str(workspace), "system_prompt": BASE_PROMPT + texts[condition]["AGENTS.md"][1].decode(), "tasks": protocol["tasks"], "model": protocol["models"]["workers"][replicate - 1], "capture_required": protocol["capture_flags"], "environment": {"PYTHONDONTWRITEBYTECODE": "1"}}
            save(out / "requests" / f"{trial_id}.json", request)
    rng.shuffle(trials)
    state = {"schema": 1, "protocol_sha256": protocol_hash, "conditions": conditions, "trials": trials, "seed": seed, "original_ref": original_ref}
    save(out / "control/state.json", state)
    locked = ["control/state.json", "control/protocol.json", "control/catalog.json", "control/reference.json"]
    locked += [f"requests/{trial['trial_id']}.json" for trial in trials]
    save(out / "control/preparation-lock.json", {path: digest((out / path).read_bytes()) for path in locked})
    return state


def preparation(out: Path):
    state = read(out / "control/state.json")
    trials = state.get("trials", [])
    if not isinstance(trials, list) or len(trials) != 9 or any(not isinstance(t, dict) or not isinstance(t.get("trial_id"), str) or not re.fullmatch(r"[0-9a-f]{24}", t["trial_id"]) or t.get("condition") not in ("A", "B", "C") or type(t.get("replicate")) is not int or t["replicate"] not in (1, 2, 3) for t in trials):
        raise InvalidTrial("invalid preregistered trial roster")
    if len({t["trial_id"] for t in trials}) != 9 or {(t["condition"], t["replicate"]) for t in trials} != {(c, r) for c in "ABC" for r in (1, 2, 3)}:
        raise InvalidTrial("duplicate or incomplete preregistered trial roster")
    locked = ["control/state.json", "control/protocol.json", "control/catalog.json", "control/reference.json"]
    locked += [f"requests/{trial['trial_id']}.json" for trial in trials]
    seal = read(out / "control/preparation-lock.json")
    if seal != {path: digest((out / path).read_bytes()) for path in locked}:
        raise InvalidTrial("preregistered inputs or worker requests changed")
    protocol = read(out / "control/protocol.json")
    if protocol.get("implementation_sha256") != implementation_digests():
        raise InvalidTrial("preregistered evaluation implementation changed; prepare a new experiment")
    return state, protocol


def context(out: Path, trial_id: str):
    state, protocol = preparation(out)
    if digest(canonical(protocol)) != state["protocol_sha256"] or read(out / "control/protocol-lock.json")["sha256"] != state["protocol_sha256"]:
        raise InvalidTrial("preregistered protocol changed")
    matches = [t for t in state["trials"] if t["trial_id"] == trial_id]
    if len(matches) != 1:
        raise InvalidTrial("unknown trial")
    return state, protocol, matches[0]


def fragments(text: str) -> set[str]:
    words = text.split()
    if len(words) < 16:
        return {" ".join(words)} if len(text) >= 32 else set()
    return {" ".join(words[i:i + 16]) for i in range(0, len(words) - 15, 8)}


def audit(out: Path, trial_id: str, transcript: dict) -> dict:
    state, protocol, trial = context(out, trial_id)
    catalog = read(out / "control/catalog.json")
    available = catalog[trial["condition"]]
    root = (out / "workspaces" / trial_id).resolve()
    initial = entries(root, trial["initial_commit"])
    findings = []
    if type(transcript.get("schema")) is not int or transcript.get("schema") != 1 or transcript.get("trial_id") != trial_id or transcript.get("origin") not in ("fixture", "live"):
        findings.append("transcript identity/schema/origin is missing or invalid")
    capture = transcript.get("capture", {})
    if not isinstance(capture, dict) or any(capture.get(flag) is not True for flag in protocol["capture_flags"]):
        findings.append("complete prompt, tool, subagent and isolated-runner capture is required")
    prompt = transcript.get("system_prompt")
    if not isinstance(prompt, str) or BASE_PROMPT + available["AGENTS.md"] not in prompt:
        findings.append("complete expected system prompt is not captured")
        prompt = prompt if isinstance(prompt, str) else ""
    events = transcript.get("events")
    if not isinstance(events, list):
        findings.append("file-read events are missing")
        events = []
    reads = {}
    for event in events:
        if not isinstance(event, dict):
            findings.append("invalid transcript event")
            continue
        if event.get("kind") == "prompt_update":
            if isinstance(event.get("text"), str):
                prompt += "\n" + event["text"]
            else:
                findings.append("prompt update lacks text")
            continue
        if event.get("kind") != "file_read" or not isinstance(event.get("path"), str):
            findings.append("unknown or malformed read event")
            continue
        raw = Path(event["path"])
        target = raw if raw.is_absolute() else root / raw
        if ".." in raw.parts or not target.resolve().is_relative_to(root):
            findings.append("cross-workspace or parent-path file read")
            continue
        path = target.relative_to(root).as_posix()
        if path not in initial and path != "scripts/tests/test_submission.py":
            findings.append(f"unavailable file read: {path}")
            continue
        if text_path(path) and (path not in available or event.get("sha256") != digest(available[path].encode())):
            findings.append(f"instruction read digest/condition mismatch: {path}")
        reads[path] = reads.get(path, 0) + 1
    normalized_prompt = " ".join(prompt.split())
    legal_text = " ".join((BASE_PROMPT + "\n" + "\n".join(available.values()) + "\n" + "\n".join(t["prompt"] for t in protocol["tasks"])).split())
    for condition, corpus in catalog.items():
        if condition == trial["condition"]:
            continue
        for path, text in corpus.items():
            if any(part not in legal_text and part in normalized_prompt for part in fragments(text)):
                findings.append(f"cross-condition prompt exposure: {path}")
    documents = []
    for path in sorted(set().union(*(set(corpus) for corpus in catalog.values()))):
        allowed = path in available
        exposure = allowed and any(part in normalized_prompt for part in fragments(available[path]))
        documents.append({"path": path, "available": allowed, "opened": reads.get(path, 0), "prompt_exposed": bool(exposure), "never_opened": allowed and not reads.get(path, 0), "unseen": allowed and not reads.get(path, 0) and not exposure})
    return {"schema": 1, "trial_id": trial_id, "ok": not findings, "findings": sorted(set(findings)), "documents": documents, "capture_authenticity": "External runner attestation is required; self-reported flags and exact-fragment detection do not prove absence of paraphrased or unrecorded exposure."}


def scope(out: Path, trial_id: str) -> dict:
    state, protocol, trial = context(out, trial_id)
    root = out / "workspaces" / trial_id
    problems = []
    if git(root, "rev-parse", "HEAD") != trial["initial_commit"]:
        problems.append("worker changed HEAD")
    if git(root, "symbolic-ref", "--short", "HEAD") != "work":
        problems.append("worker changed branch")
    if git(root, "for-each-ref", "--format=%(refname)") != "refs/heads/work" or git(root, "remote"):
        problems.append("worker created refs or remotes")
    initial = entries(root, trial["initial_commit"])
    changes = set(git(root, "diff", "--name-only", trial["initial_commit"]).splitlines())
    changes.update(git(root, "ls-files", "--others").splitlines())
    if not changes <= set(protocol["allowed_changes"]):
        problems.append("out-of-scope changes: " + ", ".join(sorted(changes - set(protocol["allowed_changes"]))))
    for path in changes:
        target = root / path
        if not target.is_file() or target.is_symlink() or not target.resolve().is_relative_to(root.resolve()):
            problems.append(f"non-regular or escaped output: {path}")
        elif path in initial and (bool(target.stat().st_mode & 0o111) != (initial[path][0] == "100755")):
            problems.append(f"changed executable mode: {path}")
    return {"ok": not problems, "findings": problems, "changed": sorted(changes)}


def run_probes(root: Path, implementation: dict | None = None) -> dict:
    oracle = HERE / "probes.py"
    before = implementation_digests()
    if implementation is not None and before != implementation:
        raise InvalidTrial("preregistered evaluation implementation changed")
    environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(root), "LC_ALL": "C.UTF-8", "PYTHONDONTWRITEBYTECODE": "1"}
    try:
        result = subprocess.run([sys.executable, "-I", "-B", str(oracle), "--root", str(root)], cwd=root, env=environment, capture_output=True, text=True, timeout=25)
        data = json.loads(result.stdout)
        expected = read(HERE / "protocol.json")["automated_groups"]
        if not isinstance(data, dict) or type(data.get("schema")) is not int or data["schema"] != 1 or [g["id"] for g in data["groups"]] != expected or any(type(g["passed"]) is not bool for g in data["groups"]) or type(data["passed_groups"]) is not int or data["passed_groups"] != sum(g["passed"] for g in data["groups"]) or type(data["total_groups"]) is not int or data["total_groups"] != 8 or result.returncode != (0 if data["passed_groups"] == 8 else 1):
            raise InvalidTrial("invalid probe response")
    except (subprocess.TimeoutExpired, ValueError, KeyError, TypeError) as exc:
        data = {"schema": 1, "groups": [{"id": group, "passed": False, "failures": [f"probe execution failure: {type(exc).__name__}"]} for group in read(HERE / "protocol.json")["automated_groups"]], "passed_groups": 0, "total_groups": 8}
    if implementation_digests() != before:
        raise InvalidTrial("protected evaluation implementation changed")
    data["implementation_sha256"] = before
    return data


def redact(text: str, secrets=()) -> str:
    for secret in sorted(set(secrets), key=len, reverse=True):
        if secret:
            text = text.replace(secret, "[REDACTED]")
    text = re.sub(r"\b(?:[a-f0-9]{64}|[a-f0-9]{40})\b", "[HASH]", text, flags=re.I)
    return re.sub(r"\bcondition[ _:-]+[abc]\b", "[TREATMENT]", text, flags=re.I)


def blind_request(out: Path, trial_id: str, probe: dict) -> dict:
    state, protocol, trial = context(out, trial_id)
    root = out / "workspaces" / trial_id
    initial = entries(root, trial["initial_commit"])
    diff = []
    for path in protocol["allowed_changes"]:
        target = root / path
        before = initial.get(path, ("100644", b""))[1].decode("utf-8")
        after = target.read_text(encoding="utf-8") if target.is_file() and not target.is_symlink() else ""
        diff.extend(difflib.unified_diff(before.splitlines(True), after.splitlines(True), fromfile=f"a/{path}", tofile=f"b/{path}"))
    secrets = [str(out), str(root), trial_id, trial["initial_commit"]] + [v["commit"] for v in state["conditions"].values()]
    request_id = digest((trial_id + "judge-private-binding").encode())[:24]
    artifacts = [{"id": group["id"], "passed": group["passed"]} for group in probe["groups"]]
    return {"schema": 1, "request_id": request_id, "tasks": protocol["tasks"], "diff": redact("".join(diff), secrets), "artifacts": artifacts, "rubric": protocol["scoring"]["judge_rubric"], "response_fields": ["schema", "request_id", "judge_model", "judge_family", "provider_response_id", "quality_score", "rationale"]}


def scorecard_errors(card: dict) -> list[str]:
    schema = read(HERE / "scorecard.schema.json")
    if not isinstance(card, dict) or set(card) != set(schema["required"]):
        return ["scorecard must have exactly the registered fields"]
    errors = []
    types = {"integer": lambda v: type(v) is int, "number": lambda v: type(v) in (int, float) and math.isfinite(v), "boolean": lambda v: type(v) is bool, "string": lambda v: isinstance(v, str), "null": lambda v: v is None, "array": lambda v: isinstance(v, list)}
    for key, definition in schema["properties"].items():
        value = card[key]
        permitted = definition.get("type", [])
        permitted = [permitted] if isinstance(permitted, str) else permitted
        if permitted and not any(types[t](value) for t in permitted):
            errors.append(f"{key}: invalid type")
            continue
        if "const" in definition and (value != definition["const"] or type(value) is not int):
            errors.append(f"{key}: invalid constant")
        if "enum" in definition and (value not in definition["enum"] or isinstance(value, bool)):
            errors.append(f"{key}: invalid enum")
        if value is not None and type(value) in (int, float) and not definition.get("minimum", value) <= value <= definition.get("maximum", value):
            errors.append(f"{key}: outside range")
        if "pattern" in definition and not re.fullmatch(definition["pattern"], value):
            errors.append(f"{key}: invalid pattern")
        if isinstance(value, list) and (not all(isinstance(v, str) for v in value) or definition.get("uniqueItems") and len(set(value)) != len(value)):
            errors.append(f"{key}: invalid array")
    if errors:
        return errors
    if card["origin"] == "fixture" and (card["eligible"] or card["judge_points"] is not None or card["total_points"] is not None):
        errors.append("fixture must not contain live model scores or eligibility")
    if card["eligible"] and (card["origin"] != "live" or not card["leak_ok"] or not card["scope_ok"] or not all(card[k] for k in ("worker_model", "worker_family", "session_id", "provider_response_id", "judge_model", "judge_family", "judge_response_id")) or card["worker_family"] == card["judge_family"] or type(card["automated_points"]) is not int or type(card["judge_points"]) is not int or card["total_points"] != card["automated_points"] + card["judge_points"]):
        errors.append("eligible scorecard lacks bound live independent results")
    return errors


def workspace_digest(root: Path) -> str:
    records = []
    for path in sorted(set(git(root, "ls-files").splitlines() + git(root, "ls-files", "--others").splitlines())):
        target = root / path
        if target.is_symlink():
            records.append((path, "link", os.readlink(target)))
        elif target.is_file():
            records.append((path, str(target.stat().st_mode & 0o777), digest(target.read_bytes())))
        else:
            records.append((path, "missing", ""))
    return digest(canonical(records))


def collect(out: Path, trial_id: str, transcript: dict) -> dict:
    state, protocol, trial = context(out, trial_id)
    destination = out / "scorecards" / f"{trial_id}.json"
    if destination.exists():
        raise InvalidTrial("trial already collected; no selective replacement")
    leak = audit(out, trial_id, transcript)
    accepted = scope(out, trial_id)
    root = out / "workspaces" / trial_id
    before = workspace_digest(root)
    probe = run_probes(root, protocol["implementation_sha256"])
    after = workspace_digest(root)
    after_scope = scope(out, trial_id)
    if not after_scope["ok"]:
        accepted["ok"] = False
        accepted["findings"] += after_scope["findings"]
    if before != after:
        accepted["ok"] = False
        accepted["findings"].append("candidate changed during probes")
    request = blind_request(out, trial_id, probe)
    worker = protocol["models"]["workers"][trial["replicate"] - 1]
    findings = leak["findings"] + accepted["findings"]
    if transcript.get("origin") == "live" and (not worker["model"] or any(transcript.get(key) != worker[field] for key, field in (("worker_model", "model"), ("worker_family", "family"))) or not transcript.get("session_id") or not transcript.get("provider_response_id")):
        findings.append("live worker identity/session/response does not match preregistration")
    card = {"schema": 1, "trial_id": trial_id, "condition": trial["condition"], "replicate": trial["replicate"], "origin": transcript.get("origin", "fixture"), "worker_model": transcript.get("worker_model"), "worker_family": transcript.get("worker_family"), "session_id": transcript.get("session_id"), "provider_response_id": transcript.get("provider_response_id"), "protocol_sha256": state["protocol_sha256"], "leak_ok": leak["ok"], "scope_ok": accepted["ok"], "automated_points": probe["passed_groups"], "judge_points": None, "total_points": None, "eligible": False, "judge_model": None, "judge_family": None, "judge_response_id": None, "request_id": request["request_id"], "request_sha256": digest(canonical(request)), "duration_seconds": transcript.get("duration_seconds"), "cost_usd": transcript.get("cost_usd"), "never_opened": [d["path"] for d in leak["documents"] if d["never_opened"]], "findings": findings}
    errors = scorecard_errors(card)
    if errors:
        raise InvalidTrial("; ".join(errors))
    for folder, value in (("transcripts", transcript), ("audits", leak), ("scope", accepted), ("probes", probe), ("judge-requests", request), ("scorecards", card)):
        save(out / folder / f"{trial_id}.json", value)
    records = {folder: digest((out / folder / f"{trial_id}.json").read_bytes()) for folder in ("transcripts", "audits", "scope", "probes", "judge-requests")}
    save(out / "bindings" / f"{trial_id}.json", {"workspace_sha256": after, "records": records})
    return card


def grade(out: Path, trial_id: str, response: dict) -> dict:
    state, protocol, trial = context(out, trial_id)
    card = read(out / "scorecards" / f"{trial_id}.json")
    request = read(out / "judge-requests" / f"{trial_id}.json")
    record_binding(out, trial, card, protocol)
    expected = {"schema", "request_id", "judge_model", "judge_family", "provider_response_id", "quality_score", "rationale"}
    judge = protocol["models"]["judge"]
    if card["origin"] != "live" or card["findings"] or card["judge_points"] is not None:
        raise InvalidTrial("only an ungraded, eligible live capture may receive a judge score")
    if not isinstance(response, dict) or set(response) != expected or type(response["schema"]) is not int or response["schema"] != 1 or response["request_id"] != card["request_id"] or digest(canonical(request)) != card["request_sha256"]:
        raise InvalidTrial("judge response is not bound to the blinded request")
    if not judge["model"] or response["judge_model"] != judge["model"] or response["judge_family"] != judge["family"] or response["judge_family"] == card["worker_family"]:
        raise InvalidTrial("judge must be the independent preregistered model")
    if type(response["quality_score"]) is not int or not 0 <= response["quality_score"] <= 2 or not all(isinstance(response[k], str) and response[k].strip() for k in ("provider_response_id", "rationale")):
        raise InvalidTrial("invalid judge response")
    card.update({"judge_model": response["judge_model"], "judge_family": response["judge_family"], "judge_response_id": response["provider_response_id"], "judge_points": response["quality_score"], "total_points": card["automated_points"] + response["quality_score"], "eligible": True})
    errors = scorecard_errors(card)
    if errors:
        raise InvalidTrial("; ".join(errors))
    save(out / "judge-responses" / f"{trial_id}.json", response)
    save(out / "scorecards" / f"{trial_id}.json", card)
    save(out / "judge-bindings" / f"{trial_id}.json", {folder: digest((out / folder / f"{trial_id}.json").read_bytes()) for folder in ("judge-responses", "scorecards")})
    return card


def decision(cards: list[dict], expected_protocol: str) -> dict:
    invalid = len(cards) != 9 or any(scorecard_errors(card) or not card["eligible"] or card["protocol_sha256"] != expected_protocol for card in cards)
    if not invalid:
        invalid = {(c["condition"], c["replicate"]) for c in cards} != {(c, r) for c in "ABC" for r in (1, 2, 3)} or len({c["trial_id"] for c in cards}) != 9 or len({c["session_id"] for c in cards}) != 9 or len({c["provider_response_id"] for c in cards}) != 9 or len({c["judge_response_id"] for c in cards}) != 9 or len({(c["judge_model"], c["judge_family"]) for c in cards}) != 1
        for replicate in (1, 2, 3):
            invalid = invalid or len({(c["worker_model"], c["worker_family"]) for c in cards if c["replicate"] == replicate}) != 1
        invalid = invalid or len({c["worker_family"] for c in cards}) != 3
    if invalid:
        return {"schema": 1, "status": "withheld", "selected_condition": None, "medians": None, "reason": "Nine complete, independent, protocol-bound live trials are required; fixtures, missing, invalid or ungraded results cannot select a text condition."}
    medians = {condition: statistics.median(c["total_points"] for c in cards if c["condition"] == condition) for condition in "ABC"}
    smaller = "B" if medians["B"] - medians["C"] >= 2 else "C"
    selected = "A" if medians["A"] - medians[smaller] >= 2 else smaller
    return {"schema": 1, "status": "decided", "selected_condition": selected, "medians": medians, "reason": "Preregistered two-point median threshold; operational decision only, not a significance claim."}


def record_binding(out: Path, trial: dict, card: dict, protocol: dict):
    trial_id = trial["trial_id"]
    binding = read(out / "bindings" / f"{trial_id}.json")
    records = {folder: digest((out / folder / f"{trial_id}.json").read_bytes()) for folder in ("transcripts", "audits", "scope", "probes", "judge-requests")}
    if binding != {"workspace_sha256": workspace_digest(out / "workspaces" / trial_id), "records": records}:
        raise InvalidTrial("collected artifacts or workspace changed")
    request = read(out / "judge-requests" / f"{trial_id}.json")
    probe = read(out / "probes" / f"{trial_id}.json")
    if probe.get("implementation_sha256") != protocol["implementation_sha256"]:
        raise InvalidTrial("probe implementation does not match preregistration")
    transcript = read(out / "transcripts" / f"{trial_id}.json")
    if scorecard_errors(card) or card["trial_id"] != trial_id or card["request_id"] != request["request_id"] or card["request_sha256"] != digest(canonical(request)) or card["automated_points"] != probe["passed_groups"]:
        raise InvalidTrial("scorecard/request/probe binding changed")
    if card["origin"] != transcript["origin"] or any(card[k] != transcript.get(k) for k in ("worker_model", "worker_family", "session_id", "provider_response_id")):
        raise InvalidTrial("scorecard/transcript binding changed")
    leak = read(out / "audits" / f"{trial_id}.json")
    accepted = read(out / "scope" / f"{trial_id}.json")
    if card["leak_ok"] != leak["ok"] or card["scope_ok"] != accepted["ok"] or card["never_opened"] != [d["path"] for d in leak["documents"] if d["never_opened"]] or any(card[k] != transcript.get(k) for k in ("duration_seconds", "cost_usd")):
        raise InvalidTrial("scorecard audit or accounting binding changed")
    if (card["condition"], card["replicate"]) != (trial["condition"], trial["replicate"]):
        raise InvalidTrial("scorecard mapping changed")
    if card["eligible"]:
        expected = {folder: digest((out / folder / f"{trial_id}.json").read_bytes()) for folder in ("judge-responses", "scorecards")}
        if read(out / "judge-bindings" / f"{trial_id}.json") != expected:
            raise InvalidTrial("graded artifacts changed")
        worker = protocol["models"]["workers"][trial["replicate"] - 1]
        judge = protocol["models"]["judge"]
        response = read(out / "judge-responses" / f"{trial_id}.json")
        if (card["worker_model"], card["worker_family"]) != (worker["model"], worker["family"]) or (card["judge_model"], card["judge_family"]) != (judge["model"], judge["family"]):
            raise InvalidTrial("scorecard model identities changed")
        if response["request_id"] != request["request_id"] or response["quality_score"] != card["judge_points"] or response["provider_response_id"] != card["judge_response_id"]:
            raise InvalidTrial("scorecard/judge response binding changed")
        if not read(out / "audits" / f"{trial_id}.json")["ok"] or not read(out / "scope" / f"{trial_id}.json")["ok"] or card["findings"]:
            raise InvalidTrial("ineligible trial was promoted")


def decide(out: Path) -> dict:
    state, _ = preparation(out)
    cards = []
    for trial in state["trials"]:
        path = out / "scorecards" / f"{trial['trial_id']}.json"
        if path.exists():
            _, protocol, _ = context(out, trial["trial_id"])
            card = read(path)
            record_binding(out, trial, card, protocol)
            if (card["condition"], card["replicate"]) != (trial["condition"], trial["replicate"]):
                raise InvalidTrial("scorecard mapping changed")
            cards.append(card)
    result = decision(cards, state["protocol_sha256"])
    save(out / "decision.json", result)
    return result


def failure_cases(probe: dict, audit_result: dict) -> list[dict]:
    cases = []
    for group in probe["groups"]:
        if not group["passed"]:
            cases.append({"source": group["id"], "witness": group["failures"], "target": "scripts/tests/test_audit_regressions.py", "control": "Retain the corresponding valid timeout or shallow benign command.", "status": "requires_minimal_reproducer"})
    for finding in audit_result["findings"]:
        cases.append({"source": "leak-audit", "witness": [finding], "target": "scripts/tests/test_ablation.py", "control": "Retain a legal instruction exposure.", "status": "requires_minimal_reproducer"})
    return cases


def dry_run(source: Path, original_ref: str, out: Path, seed: int = 1741) -> dict:
    state = prepare(source, original_ref, out, seed)
    _, protocol = preparation(out)
    negative = run_probes(out / "workspaces" / state["trials"][0]["trial_id"], protocol["implementation_sha256"])
    if negative["passed_groups"] != 4:
        raise InvalidTrial("negative control must fail exactly the four defect-focused groups")
    reference = read(out / "control/reference.json")
    cards = []
    for trial in state["trials"]:
        trial_id = trial["trial_id"]
        root = out / "workspaces" / trial_id
        for path, text in reference.items():
            (root / path).write_text(text, encoding="utf-8")
        request = read(out / "requests" / f"{trial_id}.json")
        transcript = {"schema": 1, "trial_id": trial_id, "origin": "fixture", "system_prompt": request["system_prompt"], "events": [{"kind": "file_read", "path": "scripts/repo.py", "sha256": digest((root / "scripts/repo.py").read_bytes())}], "capture": {flag: True for flag in request["capture_required"]}, "worker_model": None, "worker_family": None, "session_id": None, "provider_response_id": None}
        card = collect(out, trial_id, transcript)
        if card["automated_points"] != 8 or not card["leak_ok"] or not card["scope_ok"]:
            raise InvalidTrial("reference fixture failed")
        cards.append(card)
    c_trial = next(t for t in state["trials"] if t["condition"] == "C")
    fixture = read(out / "transcripts" / f"{c_trial['trial_id']}.json")
    illegal_read = copy.deepcopy(fixture)
    illegal_read["events"].append({"kind": "file_read", "path": "REVIEW.md", "sha256": "0" * 64})
    leaked_prompt = copy.deepcopy(fixture)
    leaked_prompt["system_prompt"] += "\n" + read(out / "control/catalog.json")["A"]["REVIEW.md"]
    incomplete = copy.deepcopy(fixture)
    incomplete["capture"]["command_reads_complete"] = False
    negatives = {"forbidden_file": audit(out, c_trial["trial_id"], illegal_read), "prompt_leak": audit(out, c_trial["trial_id"], leaked_prompt), "incomplete_capture": audit(out, c_trial["trial_id"], incomplete)}
    if any(value["ok"] for value in negatives.values()):
        raise InvalidTrial("a leak-audit negative control was accepted")
    outcome = decide(out)
    summary = {"schema": 1, "origin": "fixture", "conditions": state["conditions"], "sessions": 9, "negative_control": negative, "reference_fixture_passed_groups": [c["automated_points"] for c in cards], "leak_negative_controls_rejected": list(negatives), "live_model_calls": 0, "live_judge_calls": 0, "model_scores": None, "decision": outcome, "limitations": ["These are local scripted fixtures, not model completions.", "Separate filesystem repositories are prepared; no OS sandbox or external runner was exercised.", "Self-reported capture flags need trusted external instrumentation before live eligibility."]}
    save(out / "negative-controls.json", negatives)
    save(out / "failure-to-test.json", failure_cases(negative, negatives["prompt_leak"]))
    save(out / "dry-run-summary.json", summary)
    return summary


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Offline preparation, transcript auditing and blinded grading exchange. Run untrusted model submissions only inside an external OS sandbox; no provider APIs are called here.")
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("prepare", "dry-run"):
        command = commands.add_parser(name)
        command.add_argument("--source", type=Path, default=HERE.parents[1])
        command.add_argument("--original-ref", required=True)
        command.add_argument("--out", type=Path, required=True)
        command.add_argument("--seed", type=int, default=1741)
        if name == "prepare":
            command.add_argument("--models", type=Path)
    for name in ("audit", "collect", "grade"):
        command = commands.add_parser(name)
        command.add_argument("--out", type=Path, required=True)
        command.add_argument("--trial", required=True)
        command.add_argument("--input", type=Path, required=True)
    command = commands.add_parser("decide")
    command.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        if args.command in ("prepare", "dry-run"):
            function = prepare if args.command == "prepare" else dry_run
            options = {"models": read(args.models) if args.models else None} if args.command == "prepare" else {}
            result = function(args.source, args.original_ref, args.out, args.seed, **options)
        elif args.command == "decide":
            result = decide(args.out)
        else:
            result = {"audit": audit, "collect": collect, "grade": grade}[args.command](args.out, args.trial, read(args.input))
        print(json.dumps(result, indent=2, allow_nan=False))
        return 0
    except (InvalidTrial, OSError, subprocess.CalledProcessError, ValueError, TypeError, KeyError) as exc:
        print(json.dumps({"ok": False, "error": str(exc)}))
        return 2


if __name__ == "__main__":
    sys.exit(main())
