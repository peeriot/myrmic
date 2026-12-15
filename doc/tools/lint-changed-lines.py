#!/usr/bin/env python3
"""Lint only the book lines a change adds, so old problems do not block a pull request.

Finds the pages under doc/chapters/ that differ from the merge base of --base and HEAD
(working tree and untracked pages included), runs Vale and typos on those pages, and keeps
only the findings on added lines. Findings on lines the change did not touch are counted as
pre-existing and dropped.

Exit status: 1 if a kept finding is a Vale error or a typo, 0 otherwise, 2 on a usage or
tool failure. Vale warnings and suggestions on added lines are printed but do not fail.

    python3 doc/tools/lint-changed-lines.py --base origin/master

Needs git, vale and typos on PATH. Run from anywhere in the repository;
the repository's .vale.ini and _typos.toml are used.
"""

import argparse
import json
import os
import re
import subprocess
import sys

BOOK = "doc/chapters"
EXTENSIONS = (".md", ".mdx")
HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")


def run(cmd, cwd, check=True):
    try:
        proc = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    except FileNotFoundError:
        sys.exit(f"lint-changed-lines: command not found: {cmd[0]}")
    if check and proc.returncode != 0:
        sys.exit(f"lint-changed-lines: {' '.join(cmd)} failed:\n{proc.stderr.strip()}")
    return proc


def is_page(path):
    return path.startswith(BOOK + "/") and path.endswith(EXTENSIONS)


def added_lines(root, base):
    """Map each changed page to the set of line numbers it adds relative to base."""
    diff = run(
        ["git", "diff", "--no-color", "--no-ext-diff", "-U0", "-M", "--diff-filter=AMR",
         base, "--", BOOK],
        root,
    ).stdout
    added = {}
    path = None
    for line in diff.splitlines():
        if line.startswith("+++ "):
            target = line[4:]
            path = target[2:] if target.startswith("b/") else None
            if path is not None and not is_page(path):
                path = None
            if path is not None:
                added.setdefault(path, set())
            continue
        match = HUNK.match(line)
        if match and path is not None:
            start = int(match.group(1))
            count = 1 if match.group(2) is None else int(match.group(2))
            added[path].update(range(start, start + count))

    untracked = run(
        ["git", "ls-files", "--others", "--exclude-standard", "-z", "--", BOOK], root
    ).stdout
    for path in filter(None, untracked.split("\0")):
        if is_page(path):
            with open(os.path.join(root, path), "rb") as handle:
                count = len(handle.read().splitlines())
            added[path] = set(range(1, count + 1))

    return {path: lines for path, lines in added.items() if lines}


def vale_findings(root, vale, files):
    proc = run([vale, "--no-exit", "--output=JSON", *files], root, check=False)
    if proc.returncode != 0:
        sys.exit(f"lint-changed-lines: vale failed:\n{proc.stderr.strip() or proc.stdout.strip()}")
    report = json.loads(proc.stdout or "{}")
    for path, alerts in report.items():
        rel = os.path.relpath(os.path.join(root, path), root)
        for alert in alerts:
            yield {
                "path": rel,
                "line": alert["Line"],
                "column": alert["Span"][0],
                "level": alert["Severity"],
                "rule": alert["Check"],
                "message": alert["Message"],
            }


def typos_findings(root, typos, files):
    proc = run([typos, "--format", "json", "--force-exclude", *files], root, check=False)
    if proc.returncode not in (0, 2):
        sys.exit(f"lint-changed-lines: typos failed:\n{proc.stderr.strip()}")
    for line in proc.stdout.splitlines():
        item = json.loads(line)
        if item.get("type") != "typo":
            continue
        rel = os.path.relpath(os.path.join(root, item["path"]), root)
        corrections = item.get("corrections") or []
        yield {
            "path": rel,
            # A misspelt file name has no line; it counts as added only if line 1 is.
            "line": item.get("line_num") or 1,
            "column": (item.get("byte_offset") or 0) + 1,
            "level": "error",
            "rule": "typos",
            "message": f"`{item['typo']}` should be " + ", ".join(f"`{c}`" for c in corrections),
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--base", required=True,
                        help="branch or commit to compare with, such as origin/master")
    args = parser.parse_args()

    root = run(["git", "rev-parse", "--show-toplevel"], os.getcwd()).stdout.strip()
    base = run(["git", "merge-base", args.base, "HEAD"], root).stdout.strip()

    added = added_lines(root, base)
    if not added:
        print("lint-changed-lines: no book pages changed.")
        return 0
    files = sorted(added)

    kept, dropped = [], 0
    for finding in [*vale_findings(root, "vale", files), *typos_findings(root, "typos", files)]:
        if finding["line"] in added.get(finding["path"], ()):
            kept.append(finding)
        else:
            dropped += 1

    kept.sort(key=lambda f: (f["path"], f["line"], f["column"]))
    for f in kept:
        print(f"{f['path']}:{f['line']}:{f['column']}: {f['level']}: [{f['rule']}] {f['message']}")

    failing = sum(1 for f in kept if f["level"] == "error")
    print(
        f"lint-changed-lines: {len(files)} page(s) checked, {len(kept)} finding(s) on added lines "
        f"({failing} failing), {dropped} pre-existing finding(s) on untouched lines dropped."
    )
    return 1 if failing else 0


if __name__ == "__main__":
    sys.exit(main())
