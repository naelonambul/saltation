from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

SHA = re.compile(r"[0-9a-f]{40}")
DOCUMENT_EXTENSIONS = {".md", ".rst", ".adoc", ".txt", ".csv", ".tsv", ".pdf", ".docx", ".xlsx", ".pptx"}
LOCAL_ID = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?")
REGULAR_CHANGES = {
    (b"A", b"000000", b"100644"),
    (b"M", b"100644", b"100644"),
    (b"D", b"100644", b"000000"),
}


def git(root: Path, *args: str) -> bytes:
    return subprocess.run(["git", *args], cwd=root, capture_output=True, check=True).stdout


def is_document(path: str) -> bool:
    return (
        path.isprintable()
        and path.startswith("docs/")
        and PurePosixPath(path).suffix.lower() in DOCUMENT_EXTENSIONS
    )


def documented_paths(root: Path, start: str, end: str) -> list[str]:
    raw = git(
        root, "diff", "--raw", "-z", "--no-renames", "--no-ext-diff",
        "--ignore-submodules=none", "--no-relative", start, end, "--",
    )
    fields = raw.split(b"\0")
    if fields[-1] or len(fields) % 2 != 1:
        raise ValueError("unexpected Git diff format")

    paths = []
    for header, filename in zip(fields[0:-1:2], fields[1:-1:2]):
        old_mode, new_mode, _, _, status = header[1:].split()
        path = filename.decode()
        if not header.startswith(b":") or (status, old_mode, new_mode) not in REGULAR_CHANGES:
            raise ValueError(f"file mode or change type requires product checks: {ascii(path)}")
        if not is_document(path):
            raise ValueError(f"path requires product checks: {ascii(path)}")
        paths.append(path)

    if not paths:
        raise ValueError("comparison contains no documentation change")
    return paths


def docs_decision(paths: list[str] | set[str]) -> tuple[str, str]:
    return "docs-only", ", ".join(ascii(path) for path in sorted(paths))


def classify(root: Path, event: str, base: str, head: str, candidate: str) -> tuple[str, str]:
    if event not in ("pull_request", "push"):
        return "full", "event is neither a pull request nor a main push"
    try:
        if not all(SHA.fullmatch(sha) for sha in (base, head, candidate)) or base == candidate:
            raise ValueError("missing or invalid event commits")
        if git(root, "rev-parse", "HEAD").decode().strip() != candidate:
            raise ValueError("checkout differs from the event candidate")
        parents = git(root, "rev-list", "--parents", "-1", candidate).decode().split()
        if event == "push":
            if head != candidate or parents != [candidate, base]:
                raise ValueError("main update is not one commit on the previous tip")
            return docs_decision(documented_paths(root, base, candidate))
        if base == head or parents != [candidate, base, head]:
            raise ValueError("candidate parents differ from the event base and head")
        merge_base = git(root, "merge-base", "--all", base, head).decode().strip()
        if not SHA.fullmatch(merge_base):
            raise ValueError("comparison has no unique merge base")
        paths = set(documented_paths(root, merge_base, head))
        paths.update(documented_paths(root, base, candidate))
    except (subprocess.CalledProcessError, OSError):
        return "full", "unable to read the Git comparison"
    except ValueError as exc:
        return "full", str(exc)

    return docs_decision(paths)


def classify_local(root: Path, change: str) -> tuple[str, str]:
    try:
        if not LOCAL_ID.fullmatch(change):
            raise ValueError("invalid change ID")
        if git(root, "status", "--porcelain", "--untracked-files=all"):
            raise ValueError("local comparison requires a clean worktree")
        refs = git(root, "for-each-ref", "--format=%(refname)", "refs/remotes/origin/main", "refs/heads/main").decode().splitlines()
        baseline = next((ref for ref in ("refs/remotes/origin/main", "refs/heads/main") if ref in refs), None)
        if baseline is None:
            raise ValueError("local baseline is unavailable")
        base = git(root, "merge-base", "--all", baseline, "HEAD").decode().strip()
        if not SHA.fullmatch(base):
            raise ValueError("local comparison has no unique merge base")
        return docs_decision(documented_paths(root, base, "HEAD"))
    except (subprocess.CalledProcessError, OSError):
        return "full", "unable to read the local Git comparison"
    except ValueError as exc:
        return "full", str(exc)


def main() -> None:
    parser = argparse.ArgumentParser(description="Classify an exact repository change for verification.")
    parser.add_argument("--local-change")
    for field in ("event", "base", "head", "candidate"):
        parser.add_argument(f"--{field}")
    args = parser.parse_args()
    event_args = (args.event, args.base, args.head, args.candidate)
    if args.local_change is not None:
        if any(value is not None for value in event_args):
            parser.error("--local-change cannot be combined with event arguments")
        mode, reason = classify_local(Path.cwd(), args.local_change)
    else:
        if any(value is None for value in event_args):
            parser.error("event, base, head and candidate arguments are required")
        mode, reason = classify(Path.cwd(), *event_args)
        print(f"Routing commits: base={ascii(args.base)} head={ascii(args.head)} "
              f"candidate={ascii(args.candidate)}", file=sys.stderr)
    print(f"Verification routing: {mode}. {reason}", file=sys.stderr)
    print("docs-only-v2" if args.local_change is None and mode == "docs-only" else mode)


if __name__ == "__main__":
    main()
