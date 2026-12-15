#!/usr/bin/env python3
"""Read, check, and match the `covers:` frontmatter of the book pages.

A book page lists the repository paths it documents in its frontmatter:

    ---
    covers:
      - swarm/myrmic-cli/src/cmd/gateway.rs     # args
      - swarm/myrmic-cli/templates/new/         # a directory ends with /
    ---

That list is what lets a pull request that changes code find the pages it has to change
with it. This module is the only code that reads the list, so the docs-coverage gate
(.ci/verify/docs-coverage), the docs-in-step skill and any other caller agree on what a
page covers. Stdlib only.

Matching: a path is covered by a page when one of the page's entries equals the path, or
the entry ends with `/` and the path starts with it. `cmd/cells/` covers
`cmd/cells/status.rs`; it does not cover `cmd/cells.rs`.

Frontmatter rules (blocking):
  vacuous           no pages at all, or a required directory with no pages in it, which
                    would switch the other rules off without a word
  malformed-covers  a `covers:` value that is neither a `- path` list nor `[]`, an empty
                    entry, an indented line in the list that is not an entry, a second key
  missing-covers    a page under a required directory, or its index page, with no
                    `covers:` key (`covers: []` is allowed)
  missing-path      an entry that is not in the tree, a `/` entry that is not a directory,
                    a directory written without the `/` (it would cover nothing), or a
                    path that is not plain and relative to the repository root
  duplicate         the same entry twice on one page
  bad-status        `status:` that is not stub, partial or complete
  bad-verified      `verified:` that is not `<YYYY-MM-DD> <7 to 40 hex digit revision>`

Change rules:
  stale (blocking)  a changed path outside doc/ is covered by a page that did not change
                    and is not acknowledged. The pages are the union of the mappings at the
                    base and at the head, so removing an entry, renaming a page or moving
                    the covered file does not drop the obligation. A page whose only change
                    is its `covers:` list did not change. A line
                    `Docs: no change <page> (<reason>)` in the pull request description
                    acknowledges one page; `Docs: none (<reason>)` waives every stale
                    failure. Both need a non-empty reason, which a reviewer must judge.
  new (report)      an added non-test file under swarm/myrmic-cli/src/ that no page covers

It does not catch: a page that changed but still says the wrong thing, code that changes
behaviour through a file no page lists, or a stale page whose `covers:` list is missing the
path. It reads the pull request description as data only.

Usage (normally through .ci/verify/docs-coverage, which gathers the git data):
  covers.py map      [--root R] [--pages-dir D] [--paths-file F] [PATH...]
  covers.py covers   [--root R] [--pages-dir D]
  covers.py validate [--root R] [--pages-dir D] [--required DIR...]
  covers.py coverage [--root R] [--pages-dir D]
  covers.py check    --base-root B --changed F --added F --page-status F [--untracked F] ...
The description is read from the DOCS_PR_BODY environment variable.

Exit: 0 pass, 1 a blocking failure, 2 usage or input error.
"""

import argparse
import datetime
import os
import re
import sys

PAGE_SUFFIXES = (".md", ".mdx")
DEFAULT_PAGES_DIR = "doc/chapters"
DEFAULT_REQUIRED = [
    "doc/chapters/10_reference/01_configuration",
    "doc/chapters/10_reference/02_myrmic-cli",
    "doc/chapters/10_reference/03_myrmic-sdk",
    "doc/chapters/10_reference/04_signal-layer",
    "doc/chapters/06_concepts",
    "doc/chapters/07_architecture",
]
DEFAULT_NEW_SCOPE = "swarm/myrmic-cli/src/"
DEFAULT_COVERAGE_SCOPE = "swarm/myrmic-cli/src/cmd/"
STATUS_VALUES = ("stub", "partial", "complete")
NO_PAGE = "(no page)"

RULE_ORDER = [
    "vacuous", "malformed-covers", "missing-covers", "missing-path", "duplicate",
    "bad-status", "bad-verified", "stale", "new",
]

_ITEM = re.compile(r"^[ \t]*-(?:[ \t]+(.*))?$")
_BLANK_OR_COMMENT = re.compile(r"^[ \t]*(?:#.*)?$")
_TOP_KEY = re.compile(r"^([A-Za-z_][A-Za-z0-9_-]*):(?:[ \t]+(.*))?$")
_VERIFIED = re.compile(r"^(\d{4}-\d{2}-\d{2}) ([0-9a-f]{7,40})$")
_WAIVER = re.compile(r"^Docs: none \((.+)\)\s*$")
_ACK = re.compile(r"^Docs: no change `?([^\s`]+)`? \((.+)\)\s*$")
_CONTROL = re.compile(r"[\x00-\x1f\x7f]")


class InputError(Exception):
    """A missing or unreadable input: exit 2, not a failure of the rules."""


# --- parsing ----------------------------------------------------------------


class Page:
    def __init__(self, path):
        self.path = path
        self.has_covers = False
        self.entries = []      # (line number, entry)
        self.problems = []     # (rule, line number, message)


def _lines(text):
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    lines = [line[:-1] if line.endswith("\r") else line for line in lines]
    if lines and lines[0].startswith("﻿"):
        lines[0] = lines[0][1:]
    return lines


def _strip_comment(value):
    if value.startswith("#"):
        return ""
    return re.sub(r"[ \t]+#.*$", "", value).strip()


def _unquote(value):
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return value


def _frontmatter_bounds(lines):
    """(first, end) indexes of the frontmatter lines, or None when the page has none."""
    if not lines or lines[0] != "---":
        return None
    for i in range(1, len(lines)):
        if lines[i] in ("---", "..."):
            return 1, i
    return 1, len(lines)


def parse_page(path, text):
    """Parse one page's frontmatter. Only a page that opens with `---` has frontmatter."""
    page = Page(path)
    lines = _lines(text)
    bounds = _frontmatter_bounds(lines)
    if bounds is not None:
        first, end = bounds
        if end == len(lines):
            page.problems.append(("malformed-covers", 1, "the frontmatter is never closed"))
        _parse_frontmatter(page, lines, first, end)
    return page


def _parse_frontmatter(page, lines, first, end):
    in_covers = False
    for i in range(first, end):
        line, number = lines[i], i + 1
        if in_covers:
            item = _ITEM.match(line)
            if item:
                entry = _unquote(_strip_comment(item.group(1) or ""))
                if entry:
                    page.entries.append((number, entry))
                else:
                    page.problems.append(("malformed-covers", number, "an empty covers: entry"))
                continue
            if _BLANK_OR_COMMENT.match(line):
                continue
            if line[:1] in (" ", "\t"):
                page.problems.append(
                    ("malformed-covers", number, "a line in covers: that is not a `- path` entry"))
                continue
            in_covers = False
        key = _TOP_KEY.match(line)
        if not key:
            continue
        name, value = key.group(1), _strip_comment(key.group(2) or "")
        if name == "covers":
            if page.has_covers:
                page.problems.append(("malformed-covers", number, "a second covers: key"))
            page.has_covers = True
            if value == "":
                in_covers = True
            elif not re.fullmatch(r"\[\s*\]", value):
                page.problems.append(
                    ("malformed-covers", number, "covers: must be a list of `- path` lines, or []"))
        elif name == "status":
            if _unquote(value) not in STATUS_VALUES:
                page.problems.append(
                    ("bad-status", number,
                     f"status: {_show(value)} is not one of {', '.join(STATUS_VALUES)}"))
        elif name == "verified":
            if not _valid_verified(_unquote(value)):
                page.problems.append(
                    ("bad-verified", number,
                     f"verified: {_show(value)} is not `<YYYY-MM-DD> <7 to 40 hex digit revision>`"))


def _valid_verified(value):
    match = _VERIFIED.match(value)
    if not match:
        return False
    try:
        datetime.date.fromisoformat(match.group(1))
    except ValueError:
        return False
    return True


def _content_key(text):
    """A page's text with its covers: list removed, for telling a real edit from a list edit.

    Line endings and blank lines before the body are normalised, and a frontmatter block left
    with nothing but blank lines and comments counts as no frontmatter, so adding `covers:` to
    a page that had no frontmatter is not an edit either.
    """
    lines = _lines(text)
    bounds = _frontmatter_bounds(lines)
    if bounds is None:
        return ((), _without_leading_blanks(lines))
    first, end = bounds
    kept, in_covers = [], False
    for line in lines[first:end]:
        if in_covers:
            if _ITEM.match(line) or _BLANK_OR_COMMENT.match(line) or line[:1] in (" ", "\t"):
                continue
            in_covers = False
        key = _TOP_KEY.match(line)
        if key and key.group(1) == "covers":
            in_covers = True
            continue
        kept.append(line)
    if all(_BLANK_OR_COMMENT.match(line) for line in kept):
        kept = []
    return (tuple(kept), _without_leading_blanks(lines[end + 1:]))


def _without_leading_blanks(lines):
    start = 0
    while start < len(lines) and not lines[start].strip():
        start += 1
    return tuple(lines[start:])


def _show(value):
    """Text from a page or a pull request description, made safe to print on one line."""
    value = _CONTROL.sub("?", value)
    return value if len(value) <= 200 else value[:200] + "..."


# --- loading ----------------------------------------------------------------


def _read(path):
    with open(path, encoding="utf-8", errors="replace", newline="") as handle:
        return handle.read()


def _norm_dir(path):
    path = path.strip()
    while path.startswith("./"):
        path = path[2:]
    return path.rstrip("/")


def list_pages(root, pages_dir):
    """Every .md and .mdx page under pages_dir, as root-relative paths, sorted."""
    top = os.path.join(root, pages_dir)
    pages = []
    for directory, subdirs, files in os.walk(top):
        subdirs.sort()
        for name in files:
            if name.endswith(PAGE_SUFFIXES):
                full = os.path.join(directory, name)
                pages.append(os.path.relpath(full, root).replace(os.sep, "/"))
    return sorted(pages)


def load_pages(root, pages_dir, missing_ok=False):
    """{page path: Page} for the pages under pages_dir."""
    if not os.path.isdir(os.path.join(root, pages_dir)):
        if missing_ok:
            return {}
        raise InputError(f"no pages directory at {os.path.join(root, pages_dir)}")
    return {p: parse_page(p, _read(os.path.join(root, p))) for p in list_pages(root, pages_dir)}


def mapping(pages):
    """{page: [entry, ...]} in page order, the form the matching functions take."""
    return {path: [entry for _, entry in page.entries] for path, page in sorted(pages.items())}


def read_list(path):
    """Non-empty lines of a file, or [] for no file."""
    if path is None:
        return []
    try:
        text = _read(path)
    except OSError as error:
        raise InputError(f"cannot read {path}: {error.strerror}") from error
    return [line.rstrip("\r") for line in text.split("\n") if line.strip()]


# --- matching ---------------------------------------------------------------


def covers(entry, path):
    """Whether one covers: entry covers one path. The one matching rule."""
    return path == entry or (entry.endswith("/") and path.startswith(entry))


def pages_for(path, page_map):
    return [page for page, entries in page_map.items() if any(covers(e, path) for e in entries)]


def map_rows(paths, page_map):
    """`path<TAB>page` rows, and `path<TAB>(no page)` for a path no page covers."""
    rows = []
    for path in sorted(set(p for p in paths if p)):
        pages = pages_for(path, page_map)
        rows.extend(f"{path}\t{page}" for page in pages)
        if not pages:
            rows.append(f"{path}\t{NO_PAGE}")
    return rows


def union(*maps):
    merged = {}
    for page_map in maps:
        for page, entries in page_map.items():
            target = merged.setdefault(page, [])
            target.extend(e for e in entries if e not in target)
    return dict(sorted(merged.items()))


def is_test(path):
    name = path.rsplit("/", 1)[-1]
    return "/tests/" in "/" + path or name == "tests.rs" or name.endswith("_tests.rs")


# --- findings ---------------------------------------------------------------


class Finding:
    def __init__(self, rule, message, blocking=True):
        self.rule, self.message, self.blocking = rule, message, blocking

    def __repr__(self):
        return f"{'FAIL' if self.blocking else 'note'} {self.rule}: {self.message}"


def validate(root, pages, required_dirs):
    """The frontmatter rules, over the pages as they are in the tree at root."""
    findings = []
    required_dirs = [_norm_dir(d) for d in required_dirs]

    if not pages:
        findings.append(Finding("vacuous", "no pages found, so every rule would pass"))
    required = []
    for directory in required_dirs:
        under = [p for p in pages if p.startswith(directory + "/")]
        if not under:
            findings.append(Finding(
                "vacuous", f"{directory} has no pages; a renamed directory switches the rule off"))
        index = [directory + suffix for suffix in PAGE_SUFFIXES if directory + suffix in pages]
        required.extend(index + under)

    for path in sorted(set(required)):
        if not pages[path].has_covers:
            findings.append(Finding("missing-covers", f"{path} has no covers: key"))

    for path, page in pages.items():
        for rule, number, message in page.problems:
            findings.append(Finding(rule, f"{path}:{number}: {message}"))
        seen = {}
        for number, entry in page.entries:
            if entry in seen:
                findings.append(Finding(
                    "duplicate", f"{path}:{number}: {entry} is already listed on line {seen[entry]}"))
                continue
            seen[entry] = number
            problem = _path_problem(root, entry)
            if problem:
                findings.append(Finding("missing-path", f"{path}:{number}: {entry} {problem}"))
    return findings


def _path_problem(root, entry):
    plain = entry.rstrip("/")
    if (entry.startswith(("/", "./", "../")) or "//" in plain or "\\" in entry
            or any(part in (".", "..") for part in plain.split("/"))):
        return "is not a plain path relative to the repository root"
    full = os.path.join(root, plain)
    if entry.endswith("/"):
        return None if os.path.isdir(full) else "is not a directory"
    if not os.path.exists(full):
        return "does not exist"
    if os.path.isdir(full):
        return "is a directory; end it with / so it covers the files under it"
    return None


def pr_waiver(body):
    """The reason in a `Docs: none (<reason>)` line, or None."""
    for line in (body or "").splitlines():
        match = _WAIVER.match(line)
        if match and match.group(1).strip():
            return match.group(1).strip()
    return None


def pr_acknowledgements(body):
    """{page: reason} from `Docs: no change <page> (<reason>)` lines."""
    acks = {}
    for line in (body or "").splitlines():
        match = _ACK.match(line)
        if match and match.group(2).strip():
            acks.setdefault(match.group(1), match.group(2).strip())
    return acks


def evaluate(changed, added, pr_body, base_map, head_map, changed_pages):
    """The change rules. Pure: every input is passed in, nothing is read.

    changed, added   paths the pull request changed / added (added ones count as changed)
    pr_body          the pull request description, as data
    base_map         {page: [entry]} at the merge base, page names already moved to their
                     head names where the page was renamed
    head_map         {page: [entry]} at the head
    changed_pages    pages whose text changed beyond their covers: list
    """
    findings = []
    page_map = union(base_map, head_map)
    changed_pages = set(changed_pages)
    waiver = pr_waiver(pr_body)
    acks = pr_acknowledgements(pr_body)

    obligations = {}
    for path in sorted(set(changed) | set(added)):
        if path.startswith("doc/"):
            continue
        for page in pages_for(path, page_map):
            obligations.setdefault(page, []).append(path)

    stale = 0
    for page, paths in sorted(obligations.items()):
        if page in changed_pages:
            continue
        listed = ", ".join(paths)
        if page in acks:
            findings.append(Finding(
                "stale", f"{page} did not change for {listed}; acknowledged: "
                         f"{_show(acks[page])} (a reviewer must judge the reason)", blocking=False))
        elif waiver:
            stale += 1
            findings.append(Finding(
                "stale", f"{page} did not change, but covers {listed}", blocking=False))
        else:
            findings.append(Finding(
                "stale", f"{page} did not change, but covers {listed}, which did"))
    if waiver:
        findings.append(Finding(
            "stale", f"{'waived' if stale else 'nothing to waive'}: the description says "
                     f"`Docs: none ({_show(waiver)})`; a reviewer must judge the reason",
            blocking=False))

    for path in sorted(set(added)):
        if path.startswith(DEFAULT_NEW_SCOPE) and not is_test(path) and not pages_for(path, page_map):
            findings.append(Finding(
                "new", f"{path} is new and no page covers it", blocking=False))
    return findings


def page_changes(name_status, untracked, base_root, head_root, pages_dir):
    """(changed pages, {old name: new name}) from `git diff -M --name-status` lines.

    A page counts as changed when its text, less its covers: list, differs between base and
    head. A page that is new or deleted counts as changed; a rename with no other edit does not.
    """
    prefix = _norm_dir(pages_dir) + "/"

    def is_page(path):
        return path.startswith(prefix) and path.endswith(PAGE_SUFFIXES)

    def text(root, path):
        full = os.path.join(root, path)
        return _read(full) if os.path.isfile(full) else None

    changed, renames = set(), {}
    for line in name_status:
        parts = line.split("\t")
        status = parts[0][:1]
        if status in ("R", "C") and len(parts) == 3:
            old, new = parts[1], parts[2]
            if not is_page(new):
                continue
            if status == "R":
                renames[old] = new
            before, after = text(base_root, old), text(head_root, new)
        elif len(parts) == 2:
            new = parts[1]
            if not is_page(new):
                continue
            before, after = text(base_root, new), text(head_root, new)
        else:
            continue
        if before is None or after is None or _content_key(before) != _content_key(after):
            changed.add(new)
    changed.update(p for p in untracked if is_page(p))
    return changed, renames


def rename_pages(page_map, renames):
    return union({renames.get(page, page): entries for page, entries in page_map.items()})


# --- output -----------------------------------------------------------------


OK_TEXT = {
    "vacuous": "{pages} pages, {required} of them required to declare covers:",
    "malformed-covers": "every covers: list parses",
    "missing-covers": "every required page declares covers:",
    "missing-path": "every one of the {entries} covers: entries is in the tree",
    "duplicate": "no page lists an entry twice",
    "bad-status": "every status: is stub, partial or complete",
    "bad-verified": "every verified: is a date and a revision",
    "stale": "every page covering a changed path changed with it",
    "new": "no new file under {scope} is left without a page",
}


def report(findings, rules, facts):
    """Print `ok` / `FAIL  rule:` / `note  rule:` lines and the count; return the failures."""
    for rule in RULE_ORDER:
        if rule not in rules:
            continue
        mine = [f for f in findings if f.rule == rule]
        if not mine:
            print(f"  ok    {rule}: {OK_TEXT[rule].format(**facts)}")
        for finding in mine:
            label = "FAIL" if finding.blocking else "note"
            print(f"  {label}  {rule}: {finding.message}")
    failures = sum(1 for f in findings if f.blocking)
    if any(f.rule == "stale" and f.blocking for f in findings):
        print("\n  Change each page above, or add a line to the pull request description:\n"
              "    Docs: no change <page> (<why the page is still right>)   for one page\n"
              "    Docs: none (<why no page needs to change>)              for the whole change")
    print(f"\n{failures} failures")
    return failures


def _facts(pages, required_dirs):
    required = 0
    for directory in (_norm_dir(d) for d in required_dirs):
        required += sum(1 for p in pages if p.startswith(directory + "/")
                        or p in (directory + s for s in PAGE_SUFFIXES))
    entries = sum(len(page.entries) for page in pages.values())
    return {"pages": len(pages), "required": required, "entries": entries, "scope": DEFAULT_NEW_SCOPE}


FRONTMATTER_RULES = {"vacuous", "malformed-covers", "missing-covers", "missing-path",
                     "duplicate", "bad-status", "bad-verified"}


def cmd_map(args):
    pages = load_pages(args.root, args.pages_dir)
    paths = list(args.paths) + read_list(args.paths_file)
    for row in map_rows(paths, mapping(pages)):
        print(row)
    return 0


def cmd_covers(args):
    for page, entries in mapping(load_pages(args.root, args.pages_dir)).items():
        for entry in entries:
            print(f"{page}\t{entry}")
    return 0


def cmd_validate(args):
    pages = load_pages(args.root, args.pages_dir)
    print("\n\n--== Docs Coverage: Frontmatter ==--\n")
    findings = validate(args.root, pages, args.required)
    failures = report(findings, FRONTMATTER_RULES, _facts(pages, args.required))
    return 1 if failures else 0


def cmd_coverage(args):
    pages = load_pages(args.root, args.pages_dir)
    page_map = mapping(pages)
    scope = DEFAULT_COVERAGE_SCOPE
    files = []
    for directory, subdirs, names in os.walk(os.path.join(args.root, scope)):
        subdirs.sort()
        for name in names:
            path = os.path.relpath(os.path.join(directory, name), args.root).replace(os.sep, "/")
            if not is_test(path) and not name.startswith("."):
                files.append(path)
    files.sort()
    if not files:
        raise InputError(f"no files under {scope}")
    uncovered = [p for p in files if not pages_for(p, page_map)]
    covered = len(files) - len(uncovered)
    print(f"files: {covered} of {len(files)} non-test files under {scope} are covered by a page "
          f"({100 * covered / len(files):.0f}%)")
    for path in uncovered:
        print(f"  uncovered  {path}")
    return 0


def cmd_check(args):
    pages = load_pages(args.root, args.pages_dir)
    base_pages = load_pages(args.base_root, args.pages_dir, missing_ok=True)
    changed = read_list(args.changed)
    added = read_list(args.added)
    untracked = read_list(args.untracked)
    changed_pages, renames = page_changes(
        read_list(args.page_status), untracked, args.base_root, args.root, args.pages_dir)
    base_map = rename_pages(mapping(base_pages), renames)

    print("\n\n--== Docs Coverage ==--\n")
    if args.base_label:
        print(f"changes: {len(set(changed) | set(added))} paths ({len(set(added))} added) "
              f"since {args.base_label}; {len(changed_pages)} pages changed\n")

    findings = validate(args.root, pages, args.required)
    findings += evaluate(
        changed, added, os.environ.get("DOCS_PR_BODY", ""), base_map, mapping(pages),
        changed_pages)
    failures = report(findings, FRONTMATTER_RULES | {"stale", "new"}, _facts(pages, args.required))
    return 1 if failures else 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Read, check and match the covers: frontmatter of the book pages.")
    sub = parser.add_subparsers(dest="command", required=True)

    def common(p):
        p.add_argument("--root", default=".", help="the tree the paths are relative to")
        p.add_argument("--pages-dir", default=DEFAULT_PAGES_DIR)
        return p

    def required(p):
        p.add_argument("--required", action="append", default=None, metavar="DIR",
                       help="a directory whose pages, and its index page, must declare covers: "
                            f"(repeatable; default: the reference, concepts and architecture chapters)")

    p = common(sub.add_parser("map", help="path<TAB>page for each path"))
    p.add_argument("--paths-file")
    p.add_argument("paths", nargs="*")
    p.set_defaults(run=cmd_map)

    p = common(sub.add_parser("covers", help="page<TAB>entry for every entry"))
    p.set_defaults(run=cmd_covers)

    p = common(sub.add_parser("validate", help="the frontmatter rules only"))
    required(p)
    p.set_defaults(run=cmd_validate)

    p = common(sub.add_parser("coverage", help="the share of CLI source files with a page"))
    p.set_defaults(run=cmd_coverage)

    p = common(sub.add_parser("check", help="the frontmatter and change rules"))
    required(p)
    p.add_argument("--base-root", required=True, help="the pages as they are at the merge base")
    p.add_argument("--changed", required=True, help="changed paths, one per line")
    p.add_argument("--added", required=True, help="added paths, one per line")
    p.add_argument("--page-status", required=True,
                   help="`git diff -M --name-status` lines for the pages")
    p.add_argument("--untracked", help="untracked paths, one per line")
    p.add_argument("--base-label", help="what the changes are measured from, for the log")
    p.set_defaults(run=cmd_check)

    args = parser.parse_args(argv)
    if getattr(args, "required", "absent") is None:
        args.required = list(DEFAULT_REQUIRED)
    try:
        return args.run(args)
    except InputError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
