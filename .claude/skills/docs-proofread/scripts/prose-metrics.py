#!/usr/bin/env python3
"""Measure the prose of Myrmic book pages against the human-written baseline.

Usage (from anywhere in the repo):
  prose-metrics.py profile
      Print the per-group profile of the baseline pages (words per sentence,
      paragraph, list item, and CLI option entry; words per page).
  prose-metrics.py compare [--base REF]
      For each book page changed since the merge base with REF (default
      origin/master; the working tree is included), compare it with its
      baseline version and flag added text that runs long or carries phrases
      a proofreader should look at.

Only prose is measured: frontmatter, fenced code, HTML comments, tables and
headings are skipped, and an inline code span counts as one word.
Needs: python3, git.
"""

import argparse
import re
import statistics
import subprocess
import sys

DEFAULT_BASELINE = "ed0bb85"
BOOK = "doc/chapters/"

GROUPS = [
    ("cli-index", re.compile(r"^doc/chapters/10_reference/02_myrmic-cli\.md$")),
    ("cli", re.compile(r"^doc/chapters/10_reference/02_myrmic-cli/")),
    ("configuration", re.compile(r"^doc/chapters/10_reference/01_configuration")),
    ("sdk-reference", re.compile(r"^doc/chapters/10_reference/03_myrmic-sdk")),
    ("signal-layer-reference", re.compile(r"^doc/chapters/10_reference/04_signal-layer")),
    ("quickstart", re.compile(r"^doc/chapters/01_quickstart")),
    ("tutorials", re.compile(r"^doc/chapters/04_tutorials")),
    ("guides", re.compile(r"^doc/chapters/05_guides")),
    ("concepts", re.compile(r"^doc/chapters/0[67]_")),
]

# Phrases worth a proofreader's look in added text. Each is a hint, not a verdict.
FLAGS = [
    ("changelog", re.compile(
        r"\b(no longer|used to|previously|anymore|newly|as of|"
        r"this (?:branch|change|pull request|PR|release)|"
        r"(?:has|have) been (?:changed|added|removed|renamed)|instead of the old)\b"
        r"|\bnow\b", re.I)),
    ("internal-detail", re.compile(
        r"`[^`\n]*(?:::|\.rs\b|\bsrc/|\bsorg[-_]|\bswarm[-_][a-z]|"
        r"\b[A-Z][A-Z0-9]*_[A-Z0-9_]*(?:DURATION|TIMEOUT|LIMIT|SIZE|MAX|MIN)\b|\w+\(\))[^`\n]*`")),
    ("filler", re.compile(
        r"\b(simply|easily|obviously|of course|please|note that|it is worth noting|"
        r"in order to|basically|actually|really|very|seamless(?:ly)?|robust|leverage|"
        r"utili[sz]e|delve|streamline)\b", re.I)),
    ("dash", re.compile("[—–]")),
]


def git(*args, check=True):
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if check and result.returncode != 0:
        sys.exit(f"git {' '.join(args)}: {result.stderr.strip()}")
    return result


def group_of(path):
    for name, pattern in GROUPS:
        if pattern.search(path):
            return name
    return "other"


def strip_to_prose(text):
    """Return the prose lines of a markdown page, with code spans and links reduced."""
    text = text.replace("\r\n", "\n")
    if text.startswith("---\n"):
        end = text.find("\n---\n", 4)
        if end != -1:
            text = text[end + 5:]
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    lines, in_fence = [], False
    for line in text.split("\n"):
        if re.match(r"^\s*(```|~~~)", line):
            in_fence = not in_fence
            lines.append("")
            continue
        if in_fence or line.lstrip().startswith("|") or re.match(r"^\s*#", line):
            lines.append("")
            continue
        lines.append(line)
    return lines


def reduce_inline(line):
    line = re.sub(r"`[^`]*`", "CODE", line)
    line = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", line)
    line = re.sub(r"[*_]{1,2}", "", line)
    return line


def words(text):
    return len(re.findall(r"[A-Za-z0-9][\w'./:-]*", text))


def sentences(text):
    text = re.sub(r"\b(e\.g|i\.e|etc|vs)\.", r"\1", text)
    return [s for s in re.split(r"(?<=[.!?])\s+(?=[A-Z`(])", text.strip()) if words(s) > 0]


def blocks(lines):
    """Split prose lines into paragraphs and list items (as (kind, text) pairs)."""
    out, current, kind = [], [], None
    def flush():
        nonlocal current, kind
        if current:
            out.append((kind, " ".join(current)))
        current, kind = [], None
    for line in lines:
        stripped = line.strip()
        item = re.match(r"^(?:[-*+]|\d+\.)\s+(.*)", stripped)
        if not stripped:
            flush()
        elif item:
            flush()
            kind, current = "item", [reduce_inline(item.group(1))]
        else:
            if kind is None:
                kind = "para"
            current.append(reduce_inline(stripped))
    flush()
    return out


OPTION_LINE = re.compile(r"^(`-[^`]*`)(\s*(/|,)\s*`[^`]*`)*\s*$")


def option_entries(text):
    """CLI pages: map each option line in '## Options' to its description word count."""
    entries, current, name, in_options, in_fence = {}, [], None, False, False
    for line in text.replace("\r\n", "\n").split("\n"):
        if re.match(r"^\s*(```|~~~)", line):
            in_fence = not in_fence
        if in_fence:
            continue
        if line.startswith("## "):
            if name:
                entries[name] = " ".join(current)
            name, current = None, []
            in_options = line.strip().lower() == "## options"
            continue
        if not in_options:
            continue
        if OPTION_LINE.match(line.strip()):
            if name:
                entries[name] = " ".join(current)
            name, current = line.strip(), []
        elif name is not None and line.strip():
            current.append(reduce_inline(line.strip()))
    if name:
        entries[name] = " ".join(current)
    return entries


def measure(text, path):
    lines = strip_to_prose(text)
    bs = blocks(lines)
    prose = " ".join(t for _, t in bs)
    m = {
        "page": words(prose),
        "sentence": [words(s) for _, t in bs for s in sentences(t)],
        "para": [words(t) for k, t in bs if k == "para"],
        "item": [words(t) for k, t in bs if k == "item"],
    }
    if group_of(path) == "cli":
        m["option"] = [words(d) for d in option_entries(text).values() if d]
    return m


def stats(values):
    if not values:
        return None
    values = sorted(values)
    p90 = values[min(len(values) - 1, int(round(0.9 * (len(values) - 1))))]
    return {"median": statistics.median(values), "p90": p90, "n": len(values)}


def show(ref, path):
    result = git("show", f"{ref}:{path}", check=False)
    return result.stdout if result.returncode == 0 else None


def baseline_profile(baseline):
    paths = [p for p in git("ls-tree", "-r", "--name-only", baseline, BOOK).stdout.split()
             if p.endswith((".md", ".mdx"))]
    groups = {}
    for path in paths:
        text = show(baseline, path)
        if text is None or "<!-- Generated by" in text:
            continue
        g = groups.setdefault(group_of(path), {"page": [], "sentence": [], "para": [], "item": [], "option": []})
        m = measure(text, path)
        g["page"].append(m["page"])
        for key in ("sentence", "para", "item", "option"):
            g[key].extend(m.get(key, []))
    return {name: {k: stats(v) for k, v in g.items()} for name, g in groups.items()}


def fmt(s):
    return "-" if not s else f"{s['median']:g} / {s['p90']:g} (n={s['n']})"


def cmd_profile(args):
    profile = baseline_profile(DEFAULT_BASELINE)
    sha = git("rev-parse", "--short", DEFAULT_BASELINE).stdout.strip()
    print(f"Baseline {sha}: median / 90th percentile, in words. Generated pages excluded.\n")
    print("| Group | Page | Sentence | Paragraph | List item | CLI option entry |")
    print("| --- | --- | --- | --- | --- | --- |")
    for name in sorted(profile):
        p = profile[name]
        print(f"| {name} | {fmt(p['page'])} | {fmt(p['sentence'])} | {fmt(p['para'])} | "
              f"{fmt(p['item'])} | {fmt(p['option'])} |")


def added_lines(base, path):
    diff = git("diff", "-U0", "--no-color", base, "--", path, check=False).stdout
    if not diff and show(base, path) is None:
        try:
            return [(i + 1, l) for i, l in enumerate(open(path, encoding="utf-8").read().split("\n"))]
        except OSError:
            return []
    out, line_no = [], 0
    for line in diff.split("\n"):
        hunk = re.match(r"^@@ -\d+(?:,\d+)? \+(\d+)", line)
        if hunk:
            line_no = int(hunk.group(1))
            continue
        if line.startswith("+") and not line.startswith("+++"):
            out.append((line_no, line[1:]))
            line_no += 1
    return out


def cmd_compare(args):
    profile = baseline_profile(DEFAULT_BASELINE)
    merge_base = git("merge-base", args.base, "HEAD").stdout.strip()
    changed = set(git("diff", "--name-only", "--no-renames", merge_base, "--", BOOK).stdout.split())
    changed |= set(git("ls-files", "--others", "--exclude-standard", "--", BOOK).stdout.split())
    changed = sorted(p for p in changed if p.endswith((".md", ".mdx")))
    if not changed:
        print("No book pages changed.")
        return
    print(f"Book pages changed since {args.base} (merge base {merge_base[:7]}), "
          f"measured against baseline {DEFAULT_BASELINE}.\n")
    print("| Page | Group | Words at baseline | Words now | Change |")
    print("| --- | --- | --- | --- | --- |")
    current = {}
    for path in changed:
        try:
            current[path] = open(path, encoding="utf-8").read()
        except OSError:
            current[path] = None
        base_text = show(DEFAULT_BASELINE, path)
        before = measure(base_text, path)["page"] if base_text else None
        now = measure(current[path], path)["page"] if current[path] else 0
        change = "new page" if before is None else f"{(now - before) / max(before, 1):+.0%}"
        print(f"| {path.removeprefix(BOOK)} | {group_of(path)} | {before if before is not None else '-'} | {now} | {change} |")

    print("\n## Added text to look at\n")
    findings = 0
    for path in changed:
        text = current[path]
        if text is None or "<!-- Generated by" in text:
            continue
        group = profile.get(group_of(path), {})
        limit = (group.get("sentence") or {}).get("p90", 30)
        opt_limit = (group.get("option") or {}).get("p90")
        rel = path.removeprefix(BOOK)
        in_fence = False
        for line_no, line in added_lines(merge_base, path):
            if re.match(r"^\s*(```|~~~)", line):
                in_fence = not in_fence
                continue
            if in_fence or not line.strip() or line.lstrip().startswith(("|", "#", "<!--")):
                continue
            prose = reduce_inline(line)
            for s in sentences(prose):
                n = words(s)
                if n > limit:
                    findings += 1
                    print(f"- `{rel}:{line_no}` long sentence: {n} words (baseline 90th percentile {limit:g}): "
                          f"\"{s[:140]}{'...' if len(s) > 140 else ''}\"")
            for name, pattern in FLAGS:
                for m in pattern.finditer(line):
                    findings += 1
                    print(f"- `{rel}:{line_no}` {name}: `{m.group(0)}`")
        if opt_limit and group_of(path) == "cli":
            base_entries = option_entries(show(merge_base, path) or "")
            for name, desc in option_entries(text).items():
                if base_entries.get(name) != desc and words(desc) > opt_limit:
                    findings += 1
                    before = base_entries.get(name)
                    was = "new entry" if before is None else f"was {words(before)} words"
                    print(f"- `{rel}` option {name}: {words(desc)} words, {was} "
                          f"(baseline 90th percentile {opt_limit:g})")
        findings += append_only(rel, show(merge_base, path) or "", text)
    if not findings:
        print("Nothing flagged.")


STOPWORDS = {"the", "and", "with", "that", "this", "from", "when", "into", "its", "are", "for",
             "not", "one", "any", "has", "have", "was", "will", "can", "all", "but", "each", "code"}


def sections(text):
    """Map each `##`/`###` heading (or the page top) to the set of prose sentences under it."""
    out, current = {}, "(top of page)"
    for line in strip_to_prose_keep_headings(text):
        heading = re.match(r"^#{2,3}\s+(.*)", line)
        if heading:
            current = heading.group(1).strip()
            continue
        out.setdefault(current, []).append(line)
    return {h: {s.strip() for _, t in blocks(ls) for s in sentences(t)} for h, ls in out.items()}


def strip_to_prose_keep_headings(text):
    """Like strip_to_prose, but keeps `##`/`###` headings so sections can be split."""
    text = text.replace("\r\n", "\n")
    if text.startswith("---\n"):
        end = text.find("\n---\n", 4)
        if end != -1:
            text = text[end + 5:]
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    out, in_fence = [], False
    for line in text.split("\n"):
        if re.match(r"^\s*(```|~~~)", line):
            in_fence = not in_fence
            out.append("")
        elif in_fence or line.lstrip().startswith("|") or re.match(r"^#\s", line):
            out.append("")
        else:
            out.append(line)
    return out


def subject_terms(sentence):
    code = set(re.findall(r"`([^`]+)`", sentence))
    plain = {w.lower() for w in re.findall(r"[A-Za-z][A-Za-z-]{3,}", re.sub(r"`[^`]*`", "", sentence))}
    return code | {w for w in plain if w not in STOPWORDS}


def append_only(rel, before, after):
    """Flag sections that only gained sentences sharing a subject with sentences already there."""
    old, new, flagged = sections(before), sections(after), 0
    for heading, sents in new.items():
        prior = old.get(heading, set())
        added, removed = sents - prior, prior - sents
        if len(added) < 1 or removed or not prior:
            continue
        overlaps = []
        for a in added:
            terms = subject_terms(a)
            for p in prior:
                shared = terms & subject_terms(p)
                if len(shared) >= 3:
                    overlaps.append((a, p, shared))
                    break
        if overlaps:
            flagged += 1
            a, p, shared = overlaps[0]
            print(f"- `{rel}` append-only in \"{heading}\": {len(added)} sentence(s) added, none "
                  f"removed, and new text shares a subject with existing text "
                  f"({', '.join(sorted(shared)[:5])}). Merge instead of appending? "
                  f"New: \"{a[:90]}\" Existing: \"{p[:90]}\"")
    return flagged


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("profile")
    c = sub.add_parser("compare")
    c.add_argument("--base", default="origin/master")
    args = parser.parse_args()
    root = git("rev-parse", "--show-toplevel").stdout.strip()
    import os
    os.chdir(root)
    {"profile": cmd_profile, "compare": cmd_compare}[args.command](args)


if __name__ == "__main__":
    main()
