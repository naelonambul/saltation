#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import os
import posixpath
import re
import shlex
import subprocess
import sys
from pathlib import Path

USAGE = """Agent-neutral guard: decide allow / deny / ask for a file edit or a shell command.

    guard.py path <path> [--proposed FILE|-]   file edit about to happen
    guard.py command <string>                  shell command about to run
    guard.py claude                            Claude Code PreToolUse JSON on stdin

`path` and `command` print {"decision", "reason"} and exit 0 (allow), 2 (deny) or 3 (ask).
The guard adds friction and an audit trail; it is not authentication and not the
enforcement boundary. When it cannot evaluate, it allows and says why on stderr.
"""

ALLOW, DENY, ASK = "allow", "deny", "ask"
EXIT = {ALLOW: 0, DENY: 2, ASK: 3}


def decision(kind: str, reason: str = "") -> tuple[str, str]:
    return kind, reason


def git(root: Path | str, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)


def find_root(cwd: str) -> Path | None:
    try:
        proc = git(cwd, "rev-parse", "--show-toplevel")
    except OSError:
        return None
    if proc.returncode != 0 or not proc.stdout.strip():
        return None
    return Path(proc.stdout.strip()).resolve()


def baseline_ref(root: Path) -> str | None:
    branch = "main"
    try:
        config = json.loads((root / "checks.json").read_text())
        branch = config.get("baseline_branch", "main") or "main"
    except (OSError, ValueError, AttributeError):
        pass
    for ref in (f"refs/remotes/origin/{branch}", f"refs/heads/{branch}"):
        if git(root, "rev-parse", "--verify", "--quiet", ref + "^{commit}").stdout.strip():
            return ref
    return None


def is_merged(root: Path, change_id: str) -> bool:
    ref = baseline_ref(root)
    if ref is None or change_id == "_template":
        return False
    return git(root, "cat-file", "-e", f"{ref}:changes/{change_id}/change.json").returncode == 0


def relative_path(root: Path, path: str) -> str | None:
    root = root.resolve()
    raw = Path(path)
    absolute = raw if raw.is_absolute() else root / raw
    resolved = Path(os.path.realpath(absolute))
    try:
        rel = resolved.relative_to(root).as_posix()
    except ValueError:
        return None
    return posixpath.normpath(rel)


def approvals_of(text: str) -> object:
    data = json.loads(text)
    if not isinstance(data, dict):
        raise ValueError("not an object")
    return data.get("approvals", [])


def scope_of(text: str) -> list:
    scope = json.loads(text).get("write_scope", [])
    return sorted(scope, key=str) if isinstance(scope, list) else [scope]


def plan_approved(approvals: list) -> bool:
    return any(isinstance(claim, dict) and claim.get("artifact") == "plan.md" for claim in approvals)


def decide_path(root: Path, path: str, proposed: str | None) -> tuple[str, str]:
    rel = relative_path(root, path)
    if rel is None:
        return decision(ALLOW, "path is outside the repository")
    parts = rel.split("/")

    if rel in ("intent.md", "spec.md"):
        return decision(DENY, "root-baseline: edit the change-local copy; once approved it replaces the root whole, in the change's pull request")
    if parts[0] == "changes" and len(parts) >= 2 and is_merged(root, parts[1]):
        return decision(DENY, "merged-packet: the packet is merged on the baseline branch; record follow-up work as a new change")
    if len(parts) == 3 and parts[0] == "changes" and parts[2] == "change.json":
        approvals_reason = "change-approvals: approvals are recorded by repo.py approve, by the owner"
        if proposed is None:
            return decision(DENY, approvals_reason + " (no proposed content to compare)")
        try:
            current = approvals_of((root / rel).read_text())
        except (OSError, ValueError):
            current = []
        try:
            new = approvals_of(proposed)
        except ValueError:
            return decision(DENY, approvals_reason + " (proposed content is not valid JSON)")
        if new != current:
            return decision(DENY, approvals_reason)
        if plan_approved(current) and scope_of(proposed) != scope_of((root / rel).read_text()):
            return decision(DENY, "change-scope: write_scope is bound to the plan approval; the owner re-runs repo.py approve after it changes")
    return decision(ALLOW)


PACKET_FILE = re.compile(r"(?:^|/)change\.json$")
APPROVE = re.compile(r"repo\.py\s+approve\b")
SHELLS = {"sh", "bash", "zsh", "dash", "ksh"}
INERT_COMMANDS = {"echo", "printf"}
MCP_EDIT_TOOL = re.compile(r"mcp__.*(write|edit|replace|insert|create|delete|rename)")
MCP_PATH_KEYS = ("relative_path", "file_path", "path")


def strip_shell_comments(command: str) -> str:
    out: list[str] = []
    quote = None
    word_start = True
    i = 0
    while i < len(command):
        c = command[i]
        if c == "\\" and quote != "'":
            if command[i + 1 : i + 2] == "\n":
                i += 2
                continue
            out.append(command[i : i + 2])
            i += 2
            word_start = False
            continue
        if quote:
            quote = None if c == quote else quote
        elif c in "'\"":
            quote = c
        elif c == "#" and word_start:
            end = command.find("\n", i)
            if end < 0:
                break
            i = end
            continue
        out.append(" ; " if c == "\n" and not quote else c)
        word_start = quote is None and c in " \t\n;&|()"
        i += 1
    return "".join(out)


def tokenize(command: str) -> list[str]:
    try:
        lexer = shlex.shlex(strip_shell_comments(command), posix=True, punctuation_chars=True)
        lexer.whitespace_split = True
        lexer.commenters = ""
        return list(lexer)
    except ValueError:
        return command.split()


def is_operator(token: str) -> bool:
    return bool(token) and all(c in "();<>|&" for c in token)


def split_segments(tokens: list[str]) -> list[list[str]]:
    segments: list[list[str]] = [[]]
    skip = False
    for token in tokens:
        if skip:
            skip = False
            continue
        if is_operator(token):
            if ">" in token or "<" in token:
                skip = True
            else:
                segments.append([])
        else:
            segments[-1].append(token)
    return [s for s in segments if s]


def names_packet_file(token: str) -> bool:
    return bool(PACKET_FILE.search(token))


def operands(args: list[str]) -> list[str]:
    return [arg for arg in args if arg != "--" and not arg.startswith("-")]


def write_targets(tokens: list[str]) -> list[str]:
    out = []
    for i, token in enumerate(tokens):
        if is_operator(token) and ">" in token and "<" not in token and i + 1 < len(tokens) and not is_operator(tokens[i + 1]):
            out.append(tokens[i + 1])
    for segment in split_segments(tokens):
        cmd, args = posixpath.basename(segment[0]), segment[1:]
        values = operands(args)
        if cmd == "tee":
            out.extend(values)
        if cmd in ("sed", "perl") and any(a == "--in-place" or a.startswith("--in-place=") or (a.startswith("-") and not a.startswith("--") and "i" in a) for a in args):
            out.extend(values)
        if cmd in ("rm", "unlink", "touch", "truncate", "chmod", "chown"):
            out.extend(values)
        if cmd == "mv":
            out.extend(values)
        if cmd in ("cp", "mv", "install", "ln") and values:
            directory = next((a.split("=", 1)[1] for a in args if a.startswith("--target-directory=")), None)
            for index, arg in enumerate(args[:-1]):
                if arg in ("-t", "--target-directory"):
                    directory = args[index + 1]
            destination = directory or values[-1]
            out.append(destination)
            sources = [value for value in values if value != destination] if directory else values[:-1]
            out.extend(posixpath.join(destination, posixpath.basename(source)) for source in sources)
        if cmd == "dd":
            out.extend(a[3:] for a in args if a.startswith("of=") and len(a) > 3)
        if cmd in ("python", "python3") and "-c" in args:
            for arg in args:
                out.extend(re.findall(r"(?:[A-Za-z]:)?[^\s'\"]*(?:intent\.md|spec\.md|changes/[^\s'\"]+)", arg))
    return list(dict.fromkeys(out))


def packet_write(tokens: list[str]) -> bool:
    return any(names_packet_file(target) for target in write_targets(tokens))


def git_invocation(segment: list[str]) -> tuple[str, list[str]] | None:
    if posixpath.basename(segment[0]) in INERT_COMMANDS:
        return None
    for i, token in enumerate(segment):
        if posixpath.basename(token) != "git":
            continue
        rest = segment[i + 1 :]
        j = 0
        while j < len(rest) and rest[j].startswith("-"):
            j += 2 if rest[j] in ("-C", "-c", "--git-dir", "--work-tree", "--namespace") else 1
        if j < len(rest):
            return rest[j], rest[j + 1 :]
        return None
    return None


def short_flags(args: list[str]) -> str:
    return "".join(a[1:] for a in args if a.startswith("-") and not a.startswith("--"))


def git_rule(sub: str, args: list[str]) -> str | None:
    flags = short_flags(args)
    if sub == "push":
        if (
            any(a == "--force" or a.startswith("--force-") for a in args)
            or "f" in flags
            or any(len(a) > 1 and a.startswith("+") for a in args)
        ):
            return "force-push"
        if "--delete" in args or "d" in flags or any(len(a) > 1 and a.startswith(":") for a in args):
            return "push-delete"
    elif sub == "reset" and "--hard" in args:
        return "reset-hard"
    elif sub == "clean" and ("--force" in args or "f" in flags):
        return "clean-force"
    elif sub == "branch" and (
        "D" in flags or (("--delete" in args or "d" in flags) and ("--force" in args or "f" in flags))
    ):
        return "branch-delete"
    elif sub == "checkout" and ("--" in args or "." in args):
        return "checkout-discard"
    elif sub == "restore" and ("--worktree" in args or "W" in flags or not ("--staged" in args or "S" in flags)):
        return "restore-discard"
    elif sub == "rebase":
        return "rebase"
    elif sub == "commit" and "--amend" in args:
        return "commit-amend"
    elif sub == "filter-branch":
        return "filter-branch"
    return None


def shell_script(segment: list[str]) -> str | None:
    args = iter(segment[1:])
    for token in args:
        if token in ("-o", "-O", "+o", "+O"):
            next(args, None)
        elif token.startswith("--"):
            continue
        elif token.startswith("-") and len(token) > 1:
            if "c" in token:
                return next(args, None)
        else:
            return None
    return None


def decide_command(command: str, root: Path | None = None, cwd: str | None = None, depth: int = 0) -> tuple[str, str]:
    tokens = tokenize(command)
    segments = split_segments(tokens)
    for segment in segments:
        invocation = git_invocation(segment)
        if invocation:
            rule = git_rule(*invocation)
            if rule:
                return decision(ASK, f"{rule}: history rewrite or destructive git command; the human confirms")
        if APPROVE.search(" ".join(segment)) and any(a.endswith("repo.py") for a in segment):
            return decision(ASK, "approve: approvals are recorded by the owner; the human confirms")
    locations = [Path(cwd or root)] if root is not None else [None]
    if root is not None:
        for segment in segments:
            if posixpath.basename(segment[0]) == "cd" and len(segment) == 2:
                locations = list(dict.fromkeys(locations + [Path(segment[1]) if Path(segment[1]).is_absolute() else base / segment[1] for base in locations]))
                if len(locations) > 8:
                    return decision(ASK, "shell-cwd: possible working directories exceed the inspection budget; the human confirms")
        for target in write_targets(tokens):
            for location in locations:
                candidate = str(Path(target) if Path(target).is_absolute() else location / target)
                kind, reason = decide_path(root, candidate, None)
                if kind == DENY:
                    return decision(ASK, f"protected-write: {reason}; the human confirms")
    elif packet_write(tokens):
        return decision(ASK, "packet-write: shell write to change.json; the human confirms")
    for segment in segments:
        if posixpath.basename(segment[0]) in SHELLS:
            script = shell_script(segment)
            if script:
                if depth >= 3:
                    return decision(ASK, "shell-depth: nested shell exceeds the inspection budget; the human confirms")
                for location in locations:
                    nested = decide_command(script, root, str(location) if location is not None else cwd, depth + 1)
                    if nested[0] != ALLOW:
                        return nested
    return decision(ALLOW)


def apply_edit(text: str, old: str, new: str, replace_all: bool) -> str:
    return text.replace(old, new) if replace_all else text.replace(old, new, 1)


def read_current(root: Path, file_path: str) -> str | None:
    raw = Path(file_path)
    target = raw if raw.is_absolute() else root / raw
    try:
        return target.read_text()
    except (OSError, UnicodeDecodeError):
        return None


def claude_decision(payload: dict) -> tuple[str, str]:
    tool = payload.get("tool_name")
    tool_input = payload.get("tool_input")
    mcp_edit = isinstance(tool, str) and MCP_EDIT_TOOL.match(tool) is not None
    if not (mcp_edit or tool in ("Edit", "Write", "MultiEdit", "Bash")) or not isinstance(tool_input, dict):
        return decision(ALLOW)
    cwd = payload.get("cwd") if isinstance(payload.get("cwd"), str) and payload.get("cwd") else os.getcwd()
    root = find_root(cwd)
    if root is None:
        print("guard: no git repository found; allowing", file=sys.stderr)
        return decision(ALLOW, "no repository")

    if tool == "Bash":
        command = tool_input.get("command")
        return decide_command(command, root, cwd) if isinstance(command, str) else decision(ALLOW)
    if mcp_edit:
        paths = [tool_input[k] for k in MCP_PATH_KEYS if isinstance(tool_input.get(k), str) and tool_input[k]]
        return decide_path(root, paths[0], None) if paths else decision(ALLOW)

    file_path = tool_input.get("file_path")
    if not isinstance(file_path, str) or not file_path:
        return decision(ALLOW)
    if tool == "Write":
        proposed = tool_input.get("content")
        if not isinstance(proposed, str):
            return decision(ALLOW)
    elif tool == "Edit":
        current = read_current(root, file_path)
        new = tool_input.get("new_string", "")
        if current is None:
            proposed = new
        else:
            proposed = apply_edit(current, tool_input.get("old_string", ""), new, bool(tool_input.get("replace_all")))
    else:
        proposed = read_current(root, file_path) or ""
        for edit in tool_input.get("edits") or []:
            proposed = apply_edit(proposed, edit.get("old_string", ""), edit.get("new_string", ""), bool(edit.get("replace_all")))
    return decide_path(root, file_path, proposed)


def run_claude() -> int:
    try:
        payload = json.loads(sys.stdin.read())
        if not isinstance(payload, dict):
            raise ValueError("not an object")
    except ValueError:
        print("guard: unreadable hook input; allowing", file=sys.stderr)
        return 0
    try:
        kind, reason = claude_decision(payload)
    except Exception as exc:
        print(f"guard: cannot evaluate ({type(exc).__name__}: {exc}); allowing", file=sys.stderr)
        return 0
    if kind == DENY:
        print(reason, file=sys.stderr)
        return 2
    if kind == ASK:
        print(
            json.dumps(
                {
                    "hookSpecificOutput": {
                        "hookEventName": "PreToolUse",
                        "permissionDecision": "ask",
                        "permissionDecisionReason": reason,
                    }
                }
            )
        )
    return 0


def rules_data() -> dict:
    return {
        "schema": 1,
        "decisions": EXIT,
        "paths": ["root-baseline", "merged-packet", "change-approvals", "change-scope"],
        "commands": ["force-push", "push-delete", "reset-hard", "clean-force", "branch-delete", "checkout-discard", "restore-discard", "rebase", "commit-amend", "filter-branch", "approve", "protected-write", "packet-write", "shell-depth", "shell-cwd"],
    }


def emit(result: tuple[str, str]) -> int:
    kind, reason = result
    print(json.dumps({"decision": kind, "reason": reason}))
    return EXIT[kind]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=USAGE, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="mode", required=True)
    p_path = sub.add_parser("path", help="decide a file edit")
    p_path.add_argument("path")
    p_path.add_argument("--proposed", metavar="FILE|-", help="full content after the edit; '-' reads stdin")
    p_command = sub.add_parser("command", help="decide a shell command")
    p_command.add_argument("command")
    sub.add_parser("claude", help="Claude Code PreToolUse hook on stdin")
    sub.add_parser("rules", help="print the executable guard rule identifiers")
    args = parser.parse_args(argv)

    if args.mode == "claude":
        return run_claude()
    if args.mode == "rules":
        print(json.dumps(rules_data(), indent=2))
        return 0

    root = find_root(os.getcwd())
    if root is None:
        print("guard: no git repository found; allowing", file=sys.stderr)
        return emit(decision(ALLOW, "no repository"))
    if args.mode == "command":
        return emit(decide_command(args.command, root, os.getcwd()))

    proposed = None
    if args.proposed == "-":
        proposed = sys.stdin.read()
    elif args.proposed is not None:
        try:
            proposed = Path(args.proposed).read_text()
        except (OSError, UnicodeDecodeError) as exc:
            print(f"guard: cannot read proposed content: {exc}", file=sys.stderr)
    return emit(decide_path(root, args.path, proposed))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
