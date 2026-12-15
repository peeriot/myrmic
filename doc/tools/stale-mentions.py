#!/usr/bin/env python3
"""Find book pages that still mention something a code change removed.

When a change removes or renames a value, message, alias, or constant, every page that still
mentions the old one is probably out of date. This script lists those mentions so they can be
removed or updated in the same pull request. It only reports; a person or the docs-in-step skill
decides what to change.

It looks for things that disappear from the non-test Rust code between the base and the head:

- string literals (messages, values such as "2.5s", status words), searched in the book as text,
  or only inside backticks when the literal is a single word;
- aliases (`alias = "x"` in clap or serde attributes), flagged only on a book line that also names
  the field, variant, or command the alias belonged to;
- names (snake_case and CamelCase identifiers), searched only inside backticks;
- numeric constants whose value changes, flagged where the old number stands within a few words of
  a keyword from the constant's name ("MAX_TAPS 16 -> 32" finds "at most 16 taps").

A token is "removed" only if it no longer appears anywhere in the code at the head, not just in the
changed lines. A token found on more than six pages is listed as too common, not flagged.

With --hints it also lists pages that quote the output of a changed `myrmic` command. That is a
broad hint for an agent to read, not a finding: most such pages are still correct.

It does not catch: new behaviour with no removed token, changed wording that keeps the same
tokens, numbers that are computed rather than declared as constants, or mentions in pages that
paraphrase without using the token.

Usage:
  stale-mentions.py                                  changes since origin/master, working tree
  stale-mentions.py --base REF [--head REF]          a commit range (head defaults to working tree)
  stale-mentions.py --docs-rev REV                   search the book as of REV, not the working tree
  stale-mentions.py --hints --strict

Exit codes: 0 when it only reports, 1 with --strict and findings, 2 on usage or git errors.
Needs: python3, git.
"""

import argparse
import collections
import re
import subprocess
import sys

CODE_DIRS = ["swarm/", "sdk/", "embedded/", "signal-modules/"]
CODE_EXCLUDES = [":(exclude)**/tests/**", ":(exclude)**/*tests.rs", ":(exclude)**/tests.rs",
                 ":(exclude)**/*_test.rs", ":(exclude)**/benches/**", ":(exclude)**/examples/**"]
BOOK = "doc/chapters"
CONST_STOP = {"max", "min", "default", "limit", "count", "num", "number", "size", "len", "the",
              "auto", "total"}
PROXIMITY = 4  # words between an old constant value and a keyword from its name


class GitError(Exception):
    pass


def git(*args, check=True):
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if check and result.returncode not in (0, 1):
        raise GitError(f"git {' '.join(args)}: {result.stderr.strip()}")
    return result.stdout


def code_diff(base, head):
    args = ["diff", "-U3", "--no-color", "--no-renames", base] + ([head] if head else [])
    return git(*args, "--", *[d + "**.rs" for d in CODE_DIRS], *CODE_EXCLUDES)


def parse_diff(diff):
    """Return removed and added lines, each as (file, line_no, text), plus context lines by file."""
    removed, added = [], []
    old_lines = collections.defaultdict(dict)  # file -> old line number -> text (removed + context)
    path, old_no, new_no = None, 0, 0
    for line in diff.splitlines():
        if line.startswith("--- "):
            continue
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
            continue
        if line.startswith("diff --git"):
            m = re.match(r"diff --git a/(\S+) b/", line)
            path = m.group(1) if m else None
            continue
        hunk = re.match(r"^@@ -(\d+)(?:,\d+)? \+(\d+)", line)
        if hunk:
            old_no, new_no = int(hunk.group(1)), int(hunk.group(2))
            continue
        if path is None or not line:
            continue
        tag, text = line[0], line[1:]
        if tag == "-":
            removed.append((path, old_no, text))
            old_lines[path][old_no] = text
            old_no += 1
        elif tag == "+":
            added.append((path, new_no, text))
            new_no += 1
        elif tag == " ":
            old_lines[path][old_no] = text
            old_no += 1
            new_no += 1
    return removed, added, old_lines


def is_comment(text):
    return text.strip().startswith(("//", "/*", "*"))


def not_user_visible(text):
    return re.search(r"\b(assert\w*!|debug_assert\w*!|unreachable!|todo!|expect\(|#\[test\]|"
                     r"#\[cfg\(test\)\])", text) is not None


def literal_tokens(removed):
    """String literals and aliases on removed lines: {token: (kind, file, owner)}."""
    out = {}
    for path, _, text in removed:
        if is_comment(text):
            continue
        for alias in re.findall(r'alias\s*=\s*"([^"]+)"', text):
            out[("alias", alias, path)] = None
        if not_user_visible(text) or re.search(r"\balias\s*=", text):
            continue
        for lit in re.findall(r'"((?:[^"\\]|\\.)*)"', text):
            lit = re.sub(r"\{[^}]*\}", " ", lit)
            lit = re.sub(r"\s+", " ", lit).strip(" :.,;-")
            if len(lit) < 4 or not re.search(r"[A-Za-z]", lit):
                continue
            if re.fullmatch(r"[\w.]+::[\w:]+|[A-Za-z_][\w]*\.(rs|toml|json|yaml|yml)|https?://\S+", lit):
                continue
            out[("text", lit, path)] = None
    return list(out)


def replacements(removed, added):
    """Literal X replaced by Y on an otherwise identical line: {X: Y}."""
    added_by_file = collections.defaultdict(list)
    for path, _, text in added:
        added_by_file[path].append(text)
    out = {}
    for path, _, text in removed:
        lits = re.findall(r'"((?:[^"\\]|\\.)*)"', text)
        for lit in lits:
            shape = re.escape(text).replace(re.escape(f'"{lit}"'), r'"((?:[^"\\]|\\.)*)"', 1)
            for candidate in added_by_file.get(path, []):
                m = re.fullmatch(shape, candidate)
                if m and m.group(1) != lit:
                    out[lit] = m.group(1)
    return out


def alias_owner(old_lines, path, line_no):
    """The field, variant, or command an alias attribute on line_no belongs to."""
    lines = old_lines.get(path, {})
    for n in range(line_no, line_no + 8):
        text = lines.get(n)
        if text is None:
            continue
        m = re.match(r"\s*(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:", text)
        if m:
            return m.group(1)
        m = re.match(r"\s*([A-Z][A-Za-z0-9]*)\s*[({,]", text)
        if m:
            return m.group(1)
    return None


def name_tokens(removed):
    out = set()
    for _, _, text in removed:
        if is_comment(text):
            continue
        out |= set(re.findall(r"\b[a-z][a-z0-9]*_[a-z0-9_]{3,}\b", text))
        out |= set(re.findall(r"\b[A-Z][a-z0-9]+[A-Z][A-Za-z0-9]+\b", text))
    return out


def constants(lines):
    out = {}
    for path, _, text in lines:
        m = re.search(r"\bconst\s+([A-Z][A-Z0-9_]+)\s*:[^=]+=\s*([0-9][0-9_]*)\s*;", text)
        if m:
            out[m.group(1)] = (m.group(2).replace("_", ""), path)
    return out


def still_in_code(token, head, word=False):
    """True if the token appears in the code at the head outside comments."""
    args = ["grep", "-h", "-F"] + (["-w"] if word else []) + [token]
    if head:
        args.append(head)
    args += ["--", *[d + "**.rs" for d in CODE_DIRS], *CODE_EXCLUDES]
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if result.returncode > 1:
        raise GitError(result.stderr.strip())
    return any(not is_comment(line) for line in result.stdout.splitlines())


def grep_book(pattern, docs_rev):
    args = ["grep", "-n"] + ([] if docs_rev else ["--untracked"]) + ["-F", pattern]
    args += [docs_rev] if docs_rev else []
    out = git(*args, "--", BOOK)
    hits = collections.defaultdict(list)
    for line in out.splitlines():
        if docs_rev:
            _, path, no, text = line.split(":", 3)
        else:
            path, no, text = line.split(":", 2)
        if path.endswith((".md", ".mdx")):
            hits[path].append((int(no), text.strip()))
    return hits


def near(text, number, stems):
    words = re.findall(r"[A-Za-z][A-Za-z_-]*|\d+(?:[.,]\d+)?", text)
    num_at = [i for i, w in enumerate(words) if w == number]
    key_at = [i for i, w in enumerate(words) if any(w.lower().startswith(s) for s in stems)]
    return any(abs(i - j) <= PROXIMITY for i in num_at for j in key_at)


def page_title(path, docs_rev, cache={}):
    if path not in cache:
        text = git("show", f"{docs_rev}:{path}") if docs_rev else open(path, encoding="utf-8").read()
        m = re.search(r"^#\s+(.+)$", text, re.M)
        cache[path] = m.group(1).lower() if m else ""
    return cache[path]


def changed_commands(base, head):
    args = ["diff", "--name-only", base] + ([head] if head else []) + ["--", "swarm/myrmic-cli/src/cmd"]
    cmds = set()
    for f in git(*args).split():
        m = re.match(r"swarm/myrmic-cli/src/cmd/([a-z_]+)", f)
        if m and not re.search(r"tests?\.rs$|/tests/", f):
            cmds.add(m.group(1).replace("_", "-"))
    return sorted(cmds)


def book_pages(docs_rev):
    if docs_rev:
        return [p for p in git("ls-tree", "-r", "--name-only", docs_rev, BOOK).split() if p.endswith(".md")]
    return [p for p in git("ls-files", "-co", "--exclude-standard", BOOK).split() if p.endswith(".md")]


# A token on more pages than this is too common to flag.
MAX_PAGES = 6


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter,
                                     epilog="See the module docstring for what it does and does not catch.")
    parser.add_argument("--base", default="origin/master", help="base ref; its merge base with the head is used")
    parser.add_argument("--head", help="head ref (default: the working tree)")
    parser.add_argument("--docs-rev", help="search the book as of this revision (default: the working tree)")
    parser.add_argument("--hints", action="store_true", help="also list pages quoting output of a changed command")
    parser.add_argument("--strict", action="store_true", help="exit 1 when anything is flagged")
    args = parser.parse_args()

    try:
        import os
        os.chdir(git("rev-parse", "--show-toplevel").strip())
        base = git("merge-base", args.base, args.head or "HEAD").strip()
        if not base:
            print(f"stale-mentions: no merge base between {args.base} and {args.head or 'HEAD'}", file=sys.stderr)
            return 2
        removed, added, old_lines = parse_diff(code_diff(base, args.head))
        added_text = "\n".join(t for _, _, t in added)

        replaced = replacements(removed, added)
        findings = []  # (path, line, token, reason)
        too_common = []

        def record(token, reason, hits):
            if not hits:
                return
            if len(hits) > MAX_PAGES:
                too_common.append(f"{token} ({len(hits)} pages)")
                return
            for path, lines in hits.items():
                for no, text in lines[:2]:
                    findings.append((path, no, token, reason, text))

        for kind, token, path in literal_tokens(removed):
            if kind == "alias":
                if re.search(r'alias\s*=\s*"' + re.escape(token) + '"', added_text):
                    continue
                line_no = next((n for p, n, t in removed if p == path and f'"{token}"' in t), None)
                owner = alias_owner(old_lines, path, line_no) if line_no else None
                owner_forms = set()
                if owner:
                    owner_forms = {owner, owner.lower(), owner.replace("_", "-"),
                                   re.sub(r"(?<!^)(?=[A-Z])", "-", owner).lower()}
                cmd = re.match(r"swarm/myrmic-cli/src/cmd/([a-z_]+)", path)
                if cmd:
                    owner_forms.add(cmd.group(1).replace("_", "-"))
                hits = {}
                for page, lines in grep_book(f"`{token}`", args.docs_rev).items():
                    keep = []
                    for no, text in lines:
                        if "alias" not in text.lower():
                            continue
                        title = page_title(page, args.docs_rev)
                        if any(re.search(r"(?<![\w-])" + re.escape(f) + r"(?![\w-])", text, re.I) for f in owner_forms) \
                                or any(f in title for f in owner_forms if len(f) > 2):
                            keep.append((no, text))
                    if keep:
                        hits[page] = keep
                what = f"alias of `{owner}`" if owner else "alias"
                record(f"`{token}`", f"{what} removed in {path}", hits)
                continue
            if still_in_code(token, args.head):
                continue
            single_word = re.fullmatch(r"[\w.-]+", token) is not None
            pattern = f"`{token}`" if single_word else token
            hits = grep_book(pattern, args.docs_rev)
            new = replaced.get(token)
            reason = f"text removed from {path}"
            if new:
                # a line that already states the replacement has been updated
                stated = re.compile(r"(?<![\w.])" + re.escape(new) + r"(?![\w])")
                hits = {p: [(n, t) for n, t in ls if not stated.search(t)] for p, ls in hits.items()}
                hits = {p: ls for p, ls in hits.items() if ls}
                reason = f"replaced by \"{new}\" in {path}"
            record(f'"{token}"', reason, hits)

        for token in sorted(name_tokens(removed)):
            if re.search(r"\b" + re.escape(token) + r"\b", added_text) or still_in_code(token, args.head, word=True):
                continue
            hits = grep_book(f"`{token}", args.docs_rev)
            if "_" in token:
                for page, lines in grep_book(f"`--{token.replace('_', '-')}", args.docs_rev).items():
                    hits.setdefault(page, []).extend(lines)
            record(f"`{token}`", "name removed from the code", hits)

        old_c, new_c = constants(removed), constants(added)
        for name, (old, path) in sorted(old_c.items()):
            if name not in new_c or new_c[name][0] == old:
                continue
            stems = [w.rstrip("s") for w in name.lower().split("_") if w not in CONST_STOP and len(w) > 2]
            hits = {}
            for page, lines in grep_book(old, args.docs_rev).items():
                keep = [(no, text) for no, text in lines if near(text, old, stems)]
                if keep:
                    hits[page] = keep
            record(f"{name} {old}", f"constant changed to {new_c[name][0]} in {path}", hits)

        def rev(ref):
            return git("rev-parse", "--short", ref).strip()
        head_desc = f"{args.head} ({rev(args.head)})" if args.head else f"working tree on {rev('HEAD')}"
        docs_desc = f"{args.docs_rev} ({rev(args.docs_rev)})" if args.docs_rev else f"working tree on {rev('HEAD')}"
        print(f"stale-mentions: base {args.base} (merge base {base[:7]}), head {head_desc}, book {docs_desc}")
        if findings:
            print("\nStill in the book after the code removed or changed it. Update or remove each:")
            for path, no, token, reason, text in sorted(findings):
                print(f"  {path}:{no}: {token} ({reason})")
                print(f"      {text[:140]}")
        if too_common:
            print("\nToo common to list; search by hand if the change affects them:")
            print("  " + ", ".join(too_common))
        if args.hints:
            hint_lines = []
            for cmd in changed_commands(base, args.head):
                for page in book_pages(args.docs_rev):
                    text = git("show", f"{args.docs_rev}:{page}") if args.docs_rev else open(page, encoding="utf-8").read()
                    rx = (r"```(?:bash|sh|shell)?\n([^`]*?myrmic " + re.escape(cmd) +
                          r"\b[^`]*?)```\s*\n(?:[^`\n]*\n){0,3}```text")
                    for m in re.finditer(rx, text):
                        hint_lines.append(f"  {page}:{text[:m.start()].count(chr(10)) + 1}: quotes the output of `myrmic {cmd}`")
            if hint_lines:
                print("\nHints for the agent (not findings): pages quoting output of a changed command:")
                print("\n".join(sorted(set(hint_lines))))
        print(f"\n{len(findings)} mention(s) flagged.")
        return 1 if args.strict and findings else 0
    except GitError as err:
        print(f"stale-mentions: {err}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
