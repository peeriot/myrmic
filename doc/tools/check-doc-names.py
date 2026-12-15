#!/usr/bin/env python3
"""Check that code names written in the book exist in the code.

An agent or a person can write a plausible flag, type, or module path that does not exist. This
script takes the code names from text added to book pages (inline code spans, plus `use` lines
and `myrmic ...` lines in code blocks), works out what kind of name each one is, and checks it:

- `--flag`: a long option of the CLI. With the clap command tree (see --cli-json), the flag must
  exist on the command it is used with, or be global; without it, on any CLI command.
- `myrmic <command ...>`: the command path exists in the clap command tree (aliases count).
- Rust paths such as `myrmic_sdk::tap::Tap`: resolved module by module from the crate root,
  following `pub mod`, `pub use`, `pub use x as y`, and glob re-exports. `Type::member` is checked
  as a variant, method, or constant of a public type.
- CamelCase types: a type, trait, or variant in the code.
- snake_case keys: an identifier, a string literal (for example a serde rename), or a key in a
  YAML or JSON file in the repository.
- repository paths (`swarm/...`, `sdk/...`): exist.

Anything else (values, placeholders, environment variables, prose in backticks) is skipped and
counted. It does not check that a name is used correctly, only that it exists; it does not check
names inside code blocks other than `use` lines and `myrmic` command lines.

Usage:
  check-doc-names.py                      names on lines added since origin/master (working tree)
  check-doc-names.py --base REF           names added since the merge base with REF
  check-doc-names.py --files FILE ...     every name in arbitrary markdown files (for tests)
  check-doc-names.py --cli-json PATH      clap command tree from the `dump_cli_json` test
                                          (default: target/docs-tools/myrmic-cli.json)

Exit codes: 0 when it only reports, 1 with --strict and a name that does not exist, 2 on usage
or tool errors. Needs: python3, git.
"""

import argparse
import collections
import json
import os
import re
import subprocess
import sys

BOOK = "doc/chapters"
CODE_DIRS = ["swarm", "sdk", "embedded", "signal-modules", "tests", "examples"]
DEFAULT_CLI_JSON = "target/docs-tools/myrmic-cli.json"
EXTERNAL_ROOTS = {"std", "core", "alloc", "serde", "serde_json", "zenoh", "tokio", "anyhow",
                  "embedded_hal", "embedded_hal_async", "heapless", "postcard", "log", "tracing"}
ITEM = re.compile(r"\bpub(?:\([^)]*\))?\s+(?:async\s+|const\s+|unsafe\s+|extern\s+\"C\"\s+)*"
                  r"(struct|enum|fn|trait|type|const|static|union|mod)\s+([A-Za-z_][A-Za-z0-9_]*)")


def git(*args):
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if result.returncode not in (0, 1):
        sys.exit(f"check-doc-names: git {' '.join(args)}: {result.stderr.strip()}")
    return result.stdout


def strip_comments(text):
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("//"))


class CodeIndex:
    """Names found in the repository's Rust, YAML, and JSON files."""

    def __init__(self):
        files = git("ls-files", "--", *[f"{d}/*" for d in CODE_DIRS]).split()
        self.rust = [f for f in files if f.endswith(".rs")]
        self.idents, self.literals, self.items = set(), set(), collections.defaultdict(set)
        self.text = {}
        for f in self.rust:
            try:
                raw = open(f, encoding="utf-8").read()
            except (OSError, UnicodeDecodeError):
                continue
            code = strip_comments(raw)
            self.text[f] = code
            self.idents |= set(re.findall(r"\b[A-Za-z_][A-Za-z0-9_]*\b", code))
            self.literals |= set(re.findall(r'"([^"\\\n]{1,80})"', code))
            for kind, name in ITEM.findall(code):
                self.items[name].add((kind, f))
        self.keys = set()
        for f in files:
            if f.endswith((".yaml", ".yml")):
                self.keys |= set(re.findall(r"(?m)^\s*-?\s*([A-Za-z_][A-Za-z0-9_]*)\s*:", self._read(f)))
            elif f.endswith((".json", ".jsonnet", ".toml")):
                self.keys |= set(re.findall(r'"?([A-Za-z_][A-Za-z0-9_]*)"?\s*[:=]', self._read(f)))
        self.crates = self._crates()

    @staticmethod
    def _read(path):
        try:
            return open(path, encoding="utf-8").read()
        except (OSError, UnicodeDecodeError):
            return ""

    def _crates(self):
        """Crate name (with underscores) -> crate root file; includes renamed dependencies."""
        crates, renames = {}, {}
        for manifest in git("ls-files", "*Cargo.toml").split():
            text = self._read(manifest)
            m = re.search(r'(?ms)^\[package\].*?^name\s*=\s*"([^"]+)"', text)
            root = os.path.dirname(manifest)
            lib = next((os.path.join(root, f) for f in ("src/lib.rs", "src/main.rs")
                        if os.path.exists(os.path.join(root, f))), None)
            if m and lib:
                crates[m.group(1).replace("-", "_")] = lib
                crates.setdefault(os.path.basename(root).replace("-", "_"), lib)
            for alias, package in re.findall(r'(?m)^([A-Za-z0-9_-]+)\s*=\s*\{[^}\n]*package\s*=\s*"([^"]+)"', text):
                renames[alias.replace("-", "_")] = package.replace("-", "_")
        for alias, package in renames.items():
            if package in crates:
                crates.setdefault(alias, crates[package])
        return crates


class Resolver:
    """Resolve Rust paths through modules and re-exports, without compiling."""

    def __init__(self, index):
        self.index = index

    def module_file(self, parent_file, name):
        base = os.path.basename(parent_file)
        folder = os.path.dirname(parent_file)
        if base not in ("lib.rs", "main.rs", "mod.rs"):
            folder = os.path.join(folder, base[:-3])
        for candidate in (os.path.join(folder, f"{name}.rs"), os.path.join(folder, name, "mod.rs")):
            if os.path.exists(candidate):
                return candidate
        return None

    @staticmethod
    def expand_use(body):
        """'a::{b, c::d as e}' -> [(['a','b'], 'b'), (['a','c','d'], 'e')]"""
        body = re.sub(r"\s+as\s+", " as ", re.sub(r"\s+", " ", body)).strip()
        body = re.sub(r"\s*(::|,|\{|\})\s*", r"\1", body)
        out = []

        def walk(prefix, text):
            depth, start, parts = 0, 0, []
            for i, ch in enumerate(text):
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                elif ch == "," and depth == 0:
                    parts.append(text[start:i])
                    start = i + 1
            parts.append(text[start:])
            for part in filter(None, parts):
                m = re.match(r"^(.*?)::\{(.*)\}$", part)
                if m:
                    walk(prefix + m.group(1).split("::"), m.group(2))
                    continue
                if part.startswith("{") and part.endswith("}"):
                    walk(prefix, part[1:-1])
                    continue
                alias = None
                m = re.match(r"^(.*?) as ([A-Za-z_][A-Za-z0-9_]*)$", part)
                if m:
                    part, alias = m.group(1), m.group(2)
                part = part.strip()
                segs = prefix + [s for s in part.split("::") if s]
                if segs and segs[-1] == "self":
                    segs = segs[:-1]
                if segs:
                    out.append((segs, alias or segs[-1]))
        walk([], body)
        return out

    def resolve(self, segs, depth=0):
        """True if the path resolves to something public."""
        if depth > 12 or not segs:
            return False
        first = segs[0]
        if first in self.index.crates:
            return self.walk(self.index.crates[first], [self.index.crates[first]], segs[1:], depth)
        if first[:1].isupper():
            return self.member(first, segs[1:])
        return False

    def walk(self, crate_root, stack, segs, depth):
        current = stack[-1]
        if not segs:
            return True
        name, rest = segs[0], segs[1:]
        text = self.index.text.get(current) or strip_comments(self.index._read(current))
        # a module
        if re.search(r"\bmod\s+" + re.escape(name) + r"\s*;", text):
            child = self.module_file(current, name)
            if child:
                return self.walk(crate_root, stack + [child], rest, depth + 1)
        if re.search(r"\bpub(?:\([^)]*\))?\s+mod\s+" + re.escape(name) + r"\s*\{", text):
            return self.walk(crate_root, stack, rest, depth + 1) if rest else True
        # an item
        for kind, item in ITEM.findall(text):
            if item == name and kind != "mod":
                return True if not rest else self.member(name, rest)
        if not rest and len(stack) == 1 and name in self.exported_macros(crate_root):
            return True
        if not rest and re.search(r"#\[proc_macro_derive\(\s*" + re.escape(name) + r"\b", text):
            return True
        if re.search(r"macro_rules!\s*" + re.escape(name) + r"\b", text) and not rest:
            return True
        # a re-export
        for body in re.findall(r"\bpub(?:\([^)]*\))?\s+use\s+([^;]+);", text, flags=re.S):
            for path, alias in self.expand_use(body):
                if alias == "*":
                    target = path[:-1] if path[-1] == "*" else path
                    if self.resolve_from(crate_root, stack, target + [name] + rest, depth + 1):
                        return True
                elif alias == name:
                    if self.resolve_from(crate_root, stack, path + rest, depth + 1):
                        return True
        return False

    def exported_macros(self, crate_root, cache={}):
        if crate_root not in cache:
            folder = os.path.dirname(crate_root)
            names = set()
            for f, text in self.index.text.items():
                if f.startswith(folder + os.sep):
                    names |= set(re.findall(r"#\[macro_export\][^\n]*\n(?:\s*#\[[^\]]*\]\s*\n)*\s*macro_rules!\s*([A-Za-z_]\w*)", text))
            cache[crate_root] = names
        return cache[crate_root]

    def resolve_from(self, crate_root, stack, segs, depth):
        if not segs:
            return False
        head = segs[0]
        if head == "crate":
            return self.walk(crate_root, [crate_root], segs[1:], depth)
        if head == "self":
            return self.walk(crate_root, stack, segs[1:], depth)
        if head == "super":
            return self.walk(crate_root, stack[:-1] or [crate_root], segs[1:], depth)
        if head in self.index.crates and not self._local_module(stack[-1], head):
            return self.walk(self.index.crates[head], [self.index.crates[head]], segs[1:], depth)
        if head in EXTERNAL_ROOTS or (not self._local_module(stack[-1], head)
                                     and not self._local_item(stack[-1], head) and head[:1].islower()
                                     and self.walk(crate_root, stack, segs, depth) is False):
            # a re-export from std, core, alloc, or a crate outside this repository: trust it
            return True
        return self.walk(crate_root, stack, segs, depth)

    def _local_item(self, current, name):
        text = self.index.text.get(current, "")
        return any(item == name for _, item in ITEM.findall(text))

    def _local_module(self, current, name):
        text = self.index.text.get(current, "")
        return re.search(r"\bmod\s+" + re.escape(name) + r"\b", text) is not None

    def member(self, type_name, rest):
        if not rest:
            return type_name in self.index.items or type_name in self.index.idents
        member = rest[0]
        for f, text in self.index.text.items():
            if not re.search(r"\b(?:enum|struct|trait|impl(?:<[^>]*>)?(?:\s+[\w:<>, ]+\s+for)?)\s+"
                             + re.escape(type_name) + r"\b", text):
                continue
            if re.search(r"\bpub(?:\([^)]*\))?\s+(?:async\s+|const\s+|unsafe\s+)*(?:fn|const)\s+"
                         + re.escape(member) + r"\b", text):
                return True
            if re.search(r"(?m)^\s*" + re.escape(member) + r"\s*[,({=]", text):
                return True
        return False


class Cli:
    """The clap command tree written by the `dump_cli_json` test in swarm/myrmic-cli/src/args.rs."""

    def __init__(self, tree):
        self.tree = tree
        self.rev = tree.get("rev", "unknown")

    def find(self, words):
        """Walk command words from the root; returns (node chain, words used)."""
        node, chain, used = self.tree, [self.tree], 0
        i = 0
        while i < len(words):
            w = words[i]
            if w.startswith("-"):
                arg = self.arg(chain, w)
                if arg and arg.get("value_names") and "=" not in w and arg.get("long") != "verbose":
                    i += 1
                i += 1
                continue
            sub = next((s for s in node.get("subcommands", []) if w == s["name"] or w in s.get("aliases", [])), None)
            if not sub:
                break
            node = sub
            chain.append(node)
            i += 1
            used = i
        return chain, used

    @staticmethod
    def arg(chain, flag):
        name = flag.split("=")[0]
        if name in ("--help", "-h", "--version", "-V"):
            return {"long": name.lstrip("-"), "value_names": None}
        for depth, node in enumerate(reversed(chain)):
            for a in node.get("args", []):
                if depth and not a.get("global"):
                    continue
                longs = [a.get("long")] + (a.get("aliases") or [])
                if name.startswith("--") and name[2:] in longs:
                    return a
                if re.fullmatch(r"-[A-Za-z0-9]", name) and a.get("short") == name[1:]:
                    return a
        return None

    def all_longs(self):
        out, stack = set(), [self.tree]
        while stack:
            node = stack.pop()
            for a in node.get("args", []):
                out |= {f"--{l}" for l in [a.get("long")] + (a.get("aliases") or []) if l}
            stack.extend(node.get("subcommands", []))
        return out


def source_flags():
    """Long flags declared in the CLI source, for when no command tree is available."""
    out = set()
    for f in git("ls-files", "swarm/myrmic-cli/src/*.rs").split():
        text = strip_comments(open(f, encoding="utf-8").read())
        out |= {f"--{l}" for l in re.findall(r'\blong\s*=\s*"([^"]+)"', text)}
        out |= {f"--{l}" for l in re.findall(r'\balias\s*=\s*"([a-z][a-z0-9-]+)"', text)}
        for attr, field in re.findall(r"#\[(?:clap|arg)\(((?:(?!\)\]).)*)\)\]\s*(?:///[^\n]*\n\s*|#\[[^\n]*\]\s*)*"
                                      r"(?:pub(?:\([^)]*\))?\s+)?([a-z_][a-z0-9_]*)\s*:", text, flags=re.S):
            if re.search(r"(?<![\w=\"])long(?![\w=])", attr):
                out.add("--" + field.replace("_", "-"))
    return out


def page_lines(path, text):
    """[(line number, text, fence language or None)] for a markdown page."""
    out, lang = [], None
    for no, line in enumerate(text.splitlines(), 1):
        m = re.match(r"^\s*(```|~~~)\s*([\w+-]*)", line)
        if m:
            lang = None if lang is not None else (m.group(2) or "")
            continue
        out.append((no, line, lang))
    return out


def added_line_numbers(base):
    out = collections.defaultdict(set)
    diff = git("diff", "-U0", "--no-color", base, "--", BOOK)
    path = None
    for line in diff.splitlines():
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
        m = re.match(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))?", line)
        if m and path:
            start, count = int(m.group(1)), int(m.group(2) or "1")
            out[path].update(range(start, start + count))
    for path in git("ls-files", "--others", "--exclude-standard", "--", BOOK).split():
        out[path] = None  # whole new page
    return out


def tokens(lines, wanted):
    """Yield (line number, token, context) for code spans and code-block lines on wanted lines."""
    for no, line, lang in lines:
        if wanted is not None and no not in wanted:
            continue
        if lang is None:
            for span in re.findall(r"`([^`]+)`", line):
                yield no, span.strip(), "span"
        elif lang in ("rust", "rs"):
            m = re.match(r"^\s*(?:pub\s+)?use\s+([^;]+);", line)
            if m:
                for path, _ in Resolver.expand_use(m.group(1)):
                    yield no, "::".join(path), "rust-use"
        elif lang in ("bash", "sh", "shell", "console", ""):
            m = re.search(r"(?:^|\s|\$\s)(myrmic(?:\s+[^\s|;&>]+)+)", line)
            if m:
                yield no, m.group(1), "command"


def classify(token):
    t = token.strip().rstrip(".,;:")
    if t.startswith("myrmic ") or t == "myrmic":
        return "command", t
    if re.match(r"^--[a-z][a-z0-9-]*(?:[ =].*)?$", t):
        return "flag", t.split()[0].split("=")[0].split("[")[0]
    if "<" in t and ">" in t and "::" not in t:
        return None, t
    t = re.sub(r"<[^<>]*>", "", re.sub(r"<[^<>]*>", "", t))
    t = re.sub(r"\(.*\)$", "", t).rstrip("!")
    if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+", t):
        return "rust-path", t
    if re.fullmatch(r"(?:swarm|sdk|embedded|signal-modules|doc|tests|examples|\.ci|\.github)/[\w./-]*", t):
        return "repo-path", t
    if re.fullmatch(r"[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]*)+", t):
        return "type", t
    if re.fullmatch(r"[a-z][a-z0-9]*(?:_[a-z0-9]+)+", t):
        return "key", t
    return None, t


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter,
                                     epilog="See the module docstring for what it does and does not catch.")
    parser.add_argument("--base", default="origin/master", help="check names added since the merge base with REF")
    parser.add_argument("--files", nargs="+", metavar="FILE", help="check every name in these markdown files")
    parser.add_argument("--cli-json", default=DEFAULT_CLI_JSON, help="clap command tree JSON")
    parser.add_argument("--strict", action="store_true", help="exit 1 when a name does not exist")
    args = parser.parse_args()

    root = git("rev-parse", "--show-toplevel").strip()
    files_abs = [os.path.abspath(f) for f in args.files or []]
    os.chdir(root)
    head = git("rev-parse", "--short", "HEAD").strip()

    cli, cli_note = None, "no command tree; flags checked against the CLI source, commands not checked"
    if os.path.exists(args.cli_json):
        tree = json.load(open(args.cli_json, encoding="utf-8"))
        full_head = git("rev-parse", "HEAD").strip()
        if tree.get("rev") == full_head:
            cli = Cli(tree)
            cli_note = f"command tree from {str(tree.get('rev'))[:7]}"
        else:
            cli_note = (f"command tree in {args.cli_json} is from {str(tree.get('rev'))[:7]}, not HEAD "
                        f"{head}; ignored (rebuild it)")
    flags = (cli.all_longs() if cli else source_flags()) | {"--help", "--version"}

    if args.files:
        targets = {f: None for f in files_abs}
        scope = "every name in the given files"
    else:
        base = git("merge-base", args.base, "HEAD").strip()
        if not base:
            print(f"check-doc-names: no merge base between {args.base} and HEAD", file=sys.stderr)
            return 2
        targets = added_line_numbers(base)
        scope = f"names on lines added since {args.base} (merge base {base[:7]})"

    index = CodeIndex()
    book_defined = set()
    for page in git("ls-files", BOOK).split():
        if page.endswith(".md"):
            for _, line, lang in page_lines(page, open(page, encoding="utf-8").read()):
                if lang is not None:
                    book_defined |= set(re.findall(r"\b[A-Za-z_][A-Za-z0-9_]*\b", line))
    resolver = Resolver(index)
    checked, skipped, problems = 0, 0, []
    for path, wanted in sorted(targets.items()):
        try:
            text = open(path, encoding="utf-8").read()
        except OSError:
            continue
        shown = os.path.relpath(path, root) if os.path.isabs(path) and path.startswith(root + os.sep) else path
        for no, token, context in tokens(page_lines(path, text), wanted):
            kind, name = ("rust-path", token) if context == "rust-use" else classify(token)
            if kind == "rust-path":
                first = name.split("::")[0]
                if first not in index.crates and not first[:1].isupper():
                    kind = None  # a path in a crate outside this repository, or a relative path
                elif first[:1].isupper() and first not in index.items:
                    kind = None  # a member of a type from outside this repository
            if kind is None:
                skipped += 1
                continue
            checked += 1
            why = None
            if kind == "flag":
                if name not in flags:
                    why = "no CLI command has this option"
            elif kind == "command":
                words = name.split()[1:]
                if cli:
                    chain, used = cli.find(words)
                    cmd_words = [w for w in words if not w.startswith("-")]
                    if used == 0 and cmd_words and re.fullmatch(r"[a-z][a-z-]*", cmd_words[0]) \
                            and not words[0].startswith("-"):
                        why = f"`myrmic {cmd_words[0]}` is not a command"
                    else:
                        for w in words:
                            if w.startswith("-") and not w.startswith("---") and re.match(r"^--?[A-Za-z]", w) \
                                    and not cli.arg(chain, w):
                                why = f"`{w.split('=')[0]}` is not an option of `myrmic {' '.join(c['name'] for c in chain[1:])}`"
                                break
                else:
                    for w in words:
                        if w.startswith("--") and w.split("=")[0] not in flags:
                            why = f"no CLI command has option {w}"
                            break
            elif kind == "rust-path":
                if not resolver.resolve(name.split("::")):
                    why = "the path does not resolve to a public item"
            elif kind == "type":
                if name not in index.items and name not in index.idents and name not in book_defined:
                    why = "no type, trait, or variant has this name"
            elif kind == "key":
                if name not in index.idents and name not in index.literals and name not in index.keys \
                        and name not in book_defined:
                    why = "not an identifier, string, or config key in the code"
            elif kind == "repo-path":
                if not os.path.exists(name.rstrip("/")):
                    why = "no such file or directory in the repository"
            if why:
                problems.append((shown, no, token if context != "command" else name, kind, why))

    print(f"check-doc-names: {scope}; code at HEAD {head}; {cli_note}")
    if problems:
        print("\nNames that do not exist in the code. Check the spelling, or that the code really has them:")
        for path, no, token, kind, why in problems:
            print(f"  {path}:{no}: `{token}` ({kind}: {why})")
    print(f"\n{checked} name(s) checked, {len(problems)} not found, {skipped} skipped (not a recognisable code name).")
    return 1 if args.strict and problems else 0


if __name__ == "__main__":
    sys.exit(main())
