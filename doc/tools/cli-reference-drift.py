#!/usr/bin/env python3
"""Compare the myrmic CLI with its reference pages, both ways.

The CLI reference (doc/chapters/10_reference/02_myrmic-cli/) is written by hand, so it drifts
from the clap definitions: a new flag never reaches its page, or a page keeps a flag that was
removed. This script reads the clap command tree as JSON, written at a known revision by the
`dump_cli_json` test in swarm/myrmic-cli/src/args.rs, maps each command to the page whose title is
`# myrmic <command ...>`, and reports:

- commands with no page, and pages with no command;
- options and positional arguments in the help that the page never mentions;
- options a page documents (an entry in its Options section) that the help does not have.

Global options (-v/--verbose, --timeout, --connect, --multicast-group, -h/--help, -V/--version)
may be documented on a page or left to the CLI index, so their absence is not reported.

It does not catch: wrong descriptions, wrong defaults, wrong value formats, or hidden options
(clap `hide = true`); those need a reader or the docs-in-step skill's accuracy checklist.

Write the command tree for the current revision first (its own target directory, so other builds
cannot replace it with one from another revision):

  MYRMIC_CLI_JSON=$PWD/target/docs-tools/myrmic-cli.json MYRMIC_CLI_REV=$(git rev-parse HEAD) \
  CARGO_TARGET_DIR=$PWD/target/docs-tools cargo test -p myrmic-cli --bin myrmic dump_cli_json -- --ignored

Usage:
  cli-reference-drift.py [--json PATH]

A command tree from another revision than HEAD is refused.
Exit codes: 0 when it only reports, 2 on usage or tool errors.
Needs: python3, git, and the command tree JSON.
"""

import argparse
import json
import os
import re
import subprocess
import sys

PAGES = "doc/chapters/10_reference/02_myrmic-cli"
INDEX = "doc/chapters/10_reference/02_myrmic-cli.md"
GLOBAL_OPTIONS = {"--verbose", "--timeout", "--connect", "--multicast-group", "--help", "--version",
                  "-v", "-h", "-V"}


DEFAULT_JSON = "target/docs-tools/myrmic-cli.json"


def json_tree(root_node):
    """{command path tuple: {"options", "shorts", "known", "arguments", "aliases"}} for every command."""
    tree, queue = {}, [((), root_node)]
    while queue:
        path, node = queue.pop(0)
        options, shorts, known, arguments = set(), set(), set(), []
        for arg in node.get("args", []):
            longs = [arg.get("long")] + (arg.get("aliases") or [])
            if arg.get("positional"):
                names = arg.get("value_names") or [arg["id"].upper()]
                if not arg.get("hide"):
                    arguments.append(names[0])
                continue
            for long in filter(None, longs):
                known.add(f"--{long}")
            if arg.get("short"):
                known.add(f"-{arg['short']}")
            if arg.get("hide"):
                continue
            if arg.get("long"):
                options.add(f"--{arg['long']}")
            if arg.get("short"):
                shorts.add(f"-{arg['short']}")
        tree[path] = {"options": options, "shorts": shorts, "known": known, "arguments": arguments,
                      "aliases": node.get("aliases", [])}
        for sub in node.get("subcommands", []):
            if not sub.get("hide"):
                queue.append((path + (sub["name"],), sub))
    return tree


def page_commands(root):
    """{command path tuple: page path} from `# myrmic <command ...>` titles."""
    out = {}
    for dirpath, _, files in os.walk(os.path.join(root, PAGES)):
        for f in sorted(files):
            if not f.endswith(".md"):
                continue
            path = os.path.join(dirpath, f)
            text = open(path, encoding="utf-8").read()
            m = re.search(r"^#\s+myrmic\s+(.+?)\s*$", text, re.M)
            if m:
                out[tuple(m.group(1).split())] = os.path.relpath(path, root)
    return out


OPTION_LINE = re.compile(r"^(`-[^`]*`)(\s*(/|,)\s*`[^`]*`)*\s*(-.*)?$")


def documented_options(text):
    """Options a page defines: option entry lines in its Options section, with line numbers."""
    out, in_options, in_fence = [], False, False
    for no, line in enumerate(text.splitlines(), 1):
        if re.match(r"^\s*(```|~~~)", line):
            in_fence = not in_fence
        if in_fence:
            continue
        if line.startswith("## "):
            in_options = line.strip().lower() == "## options"
            continue
        if in_options and OPTION_LINE.match(line.strip()):
            for flag in re.findall(r"(?<![\w-])(--[a-z0-9][a-z0-9-]*|-[A-Za-z0-9])(?![\w-])", line):
                out.append((no, flag))
    return out


def resolve(path, tree, alias_map):
    """Map a page's command path, which may use aliases, to the help tree path."""
    resolved = []
    for word in path:
        key = tuple(resolved)
        resolved.append(alias_map.get(key, {}).get(word, word))
    return tuple(resolved)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter,
                                     epilog="See the module docstring for what it does and does not catch.")
    parser.add_argument("--json", dest="json_path", default=DEFAULT_JSON, help="clap command tree JSON")
    args = parser.parse_args()

    root = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True).stdout.strip()
    if not root:
        print("cli-reference-drift: not inside a git repository", file=sys.stderr)
        return 2
    head = subprocess.run(["git", "-C", root, "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    path = args.json_path if os.path.isabs(args.json_path) else os.path.join(root, args.json_path)
    if not os.path.exists(path):
        print(f"cli-reference-drift: no command tree at {path}; write it with the dump_cli_json test "
              f"(see --help)", file=sys.stderr)
        return 2
    try:
        root_node = json.load(open(path, encoding="utf-8"))
    except (OSError, ValueError) as err:
        print(f"cli-reference-drift: {path}: {err}", file=sys.stderr)
        return 2
    rev = str(root_node.get("rev", "unknown"))
    if rev != head:
        print(f"cli-reference-drift: the command tree is from {rev[:7]}, but HEAD is {head[:7]}; "
              f"rewrite it with the dump_cli_json test", file=sys.stderr)
        return 2
    tree = json_tree(root_node)

    alias_map = {}
    for path, info in tree.items():
        if path:
            for alias in info["aliases"]:
                alias_map.setdefault(path[:-1], {})[alias] = path[-1]
    globals_ = GLOBAL_OPTIONS | tree[()]["known"]
    pages = {resolve(p, tree, alias_map): page for p, page in page_commands(root).items()}
    index_text = open(os.path.join(root, INDEX), encoding="utf-8").read()

    # A command group whose own help has subcommands and nothing of its own to document
    # (no arguments, no options beyond the global ones) does not need a page.
    def needs_page(path):
        info = tree[path]
        has_subcommands = any(p[:-1] == path for p in tree if p)
        own = info["options"] - globals_
        return path != () and (not has_subcommands or own or info["arguments"])

    # A group's bare form ("myrmic cells [OPTIONS] ...") is often documented in the synopsis of
    # one of its subcommand pages; that counts as its page.
    synopsis_forms = set()
    for page in pages.values():
        text = open(os.path.join(root, page), encoding="utf-8").read()
        m = re.search(r"^## Synopsis\s*\n```[^\n]*\n(.*?)```", text, re.M | re.S)
        for line in (m.group(1).splitlines() if m else []):
            words = []
            for word in line.split()[1:]:
                if not re.fullmatch(r"[a-z][a-z0-9-]*", word):
                    break
                words.append(word)
            synopsis_forms.add(resolve(tuple(words), tree, alias_map))

    result = {"commands_without_page": [], "pages_without_command": [], "pages": {}}
    for path in sorted(tree):
        if needs_page(path) and path not in pages and path not in synopsis_forms:
            result["commands_without_page"].append(" ".join(path))
    for path, page in sorted(pages.items()):
        if path not in tree:
            result["pages_without_command"].append({"page": page, "command": " ".join(path)})
            continue
        info = tree[path]
        text = open(os.path.join(root, page), encoding="utf-8").read()
        mentioned = set(re.findall(r"(?<![\w-])(--[a-z0-9][a-z0-9-]*)", text))
        findings = []
        for opt in sorted(info["options"] - globals_):
            if opt not in mentioned:
                findings.append({"kind": "missing-option", "token": opt,
                                 "why": "in the CLI, not on the page"})
        for arg in info["arguments"]:
            core = arg.rstrip(".")
            if not re.search(r"(?<![\w-])" + re.escape(core) + r"(?![\w-])", text):
                findings.append({"kind": "missing-argument", "token": core,
                                 "why": "positional argument in the CLI, not on the page"})
        known = info["known"] | globals_
        for no, flag in documented_options(text):
            if flag not in known:
                findings.append({"kind": "unknown-option", "token": flag, "line": no,
                                 "why": "documented on the page, not in the CLI"})
        for alias in info["aliases"]:
            if f"`{alias}`" not in text and not re.search(r"`[^`]*\b" + re.escape(alias) + r"\b[^`]*`", index_text):
                findings.append({"kind": "missing-alias", "token": alias,
                                 "why": "alias in the CLI, on neither the page nor the index"})
        if findings:
            result["pages"][page] = {"command": " ".join(path), "findings": findings}

    n_pages = sum(len(v["findings"]) for v in result["pages"].values())
    print(f"cli-reference-drift: command tree from {rev[:7]}: {len(tree) - 1} commands, "
          f"{len(pages)} command pages")
    if result["commands_without_page"]:
        print(f"\nCommands with no reference page ({len(result['commands_without_page'])}):")
        for c in result["commands_without_page"]:
            print(f"  myrmic {c}")
    if result["pages_without_command"]:
        print(f"\nPages for commands the CLI does not have ({len(result['pages_without_command'])}):")
        for p in result["pages_without_command"]:
            print(f"  {p['page']}: myrmic {p['command']}")
    if result["pages"]:
        print(f"\nPages that disagree with the CLI ({n_pages} findings):")
        for page, v in sorted(result["pages"].items()):
            for f in v["findings"]:
                where = f"{page}:{f['line']}" if "line" in f else page
                print(f"  {where}: {f['token']} ({f['why']}; check the clap definition of `myrmic {v['command']}`)")
    total = len(result["commands_without_page"]) + len(result["pages_without_command"]) + n_pages
    print(f"\n{total} finding(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
