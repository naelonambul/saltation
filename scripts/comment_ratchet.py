import argparse
import ast
import fnmatch
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tokenize

SCOPE = ("scripts/*.py",)
SHEBANG = re.compile(r"#!/usr/bin/env python3")
PERMITTED_DIRECTIVES = ()
HUNK = re.compile(rb"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", re.MULTILINE)


def git(root, *args):
    return subprocess.run(
        ["git", "--literal-pathspecs", *args], cwd=root, stdout=subprocess.PIPE, check=True
    ).stdout


def changed_files(root, base):
    diff = ("diff", "--no-ext-diff", "--no-textconv", "--unified=0", "-M")
    fields = iter(git(root, *diff, "--name-status", "-z", base, "--").split(b"\0")[:-1])
    for status in fields:
        paths = [os.fsdecode(next(fields))]
        if status.startswith(b"R"):
            paths.append(os.fsdecode(next(fields)))
        path = paths[-1]
        if status == b"D" or not any(fnmatch.fnmatchcase(path, pattern) for pattern in SCOPE):
            continue
        added = set()
        if status == b"A" or (status.startswith(b"R") and not any(
            fnmatch.fnmatchcase(paths[0], pattern) for pattern in SCOPE
        )):
            yield path, None
            continue
        patch = git(root, *diff, "--text", base, "--", *paths)
        for start, count in HUNK.findall(patch):
            added.update(range(int(start), int(start) + int(count or b"1")))
        yield path, added


def findings(root, path, added):
    file = root / path
    if file.is_symlink():
        raise ValueError(f"{path}: cannot check a symbolic link as Python source")
    with file.open(encoding="utf-8-sig") as source:
        text = source.read()
    tree = ast.parse(text, filename=path)
    found = []
    for token in tokenize.generate_tokens(io.StringIO(text).readline):
        line, column = token.start
        if token.type != tokenize.COMMENT or (added is not None and line not in added):
            continue
        if (line, column) == (1, 0) and SHEBANG.fullmatch(token.string) and file.stat().st_mode & 0o100:
            continue
        if not any(pattern.fullmatch(token.string) for pattern in PERMITTED_DIRECTIVES):
            found.append((line, "comment"))
    for node in ast.walk(tree):
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str):
            for line in range(node.lineno, node.end_lineno + 1):
                if added is None or line in added:
                    found.append((line, "docstring or bare string statement"))
    return sorted(found)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--base", required=True)
    args = parser.parse_args()
    path = args.root
    failed = False
    try:
        base = git(args.root, "rev-parse", "--verify", "--end-of-options", args.base + "^{tree}").decode().strip()
        for path, added in changed_files(args.root, base):
            for line, reason in findings(args.root, path, added):
                print(f"{path}:{line}: {reason}")
                failed = True
    except (OSError, ValueError, SyntaxError, tokenize.TokenError, subprocess.CalledProcessError) as exc:
        print(f"{path}: {exc}", file=sys.stderr)
        return 1
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
