#!/usr/bin/env python3
"""Tests for doc/tools/covers.py and the .ci/verify/docs-coverage wrapper around it.

Every rule is shown to go RED on a fixture built for it, and to stay GREEN on the fixture
next to it. A rule that has never been seen to fail is an assumption, not a check.

Usage: python3 -m unittest discover -s doc/tools/tests -p 'test_covers.py'
       python3 doc/tools/tests/test_covers.py
Needs: python3 (stdlib only); bash and git for the wrapper cases, which skip without them.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
sys.path.insert(0, os.path.join(REPO_ROOT, "doc", "tools"))
sys.dont_write_bytecode = True  # no __pycache__ left in doc/tools

import covers  # noqa: E402

COVERS_PY = os.path.join(REPO_ROOT, "doc", "tools", "covers.py")
GATE = os.path.join(REPO_ROOT, ".ci", "verify", "docs-coverage")

CLI = "doc/chapters/10_reference/02_myrmic-cli"
SRC = "swarm/myrmic-cli/src"
LIVE = f"{SRC}/live.rs"
STATUS_PAGE = f"{CLI}/01_status.md"
NETWORK_PAGE = f"{CLI}/02_network.md"


def page(*entries, title="myrmic thing", extra="", empty=False):
    covers_block = "covers: []\n" if empty else "covers:\n" + "".join(
        f"  - {e}\n" for e in entries)
    return f"---\n{extra}{covers_block}---\n\n# {title}\n\nBody.\n"


def blocking(findings, rule=None):
    return [f for f in findings if f.blocking and (rule is None or f.rule == rule)]


def notes(findings, rule):
    return [f for f in findings if not f.blocking and f.rule == rule]


class Tree:
    """A throwaway repository tree with the given files."""

    def __init__(self, files):
        self.root = tempfile.mkdtemp(prefix="covers-test-")
        for path, text in files.items():
            self.write(path, text)

    def write(self, path, text):
        full = os.path.join(self.root, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8", newline="") as handle:
            handle.write(text)

    def pages(self):
        return covers.load_pages(self.root, "doc/chapters")

    def validate(self, required=(CLI,)):
        return covers.validate(self.root, self.pages(), list(required))

    def cleanup(self):
        shutil.rmtree(self.root, ignore_errors=True)


CODE = {
    f"{SRC}/args.rs": "",
    f"{SRC}/live.rs": "",
    f"{SRC}/cmd/cells.rs": "",
    f"{SRC}/cmd/cells/status.rs": "",
    f"{SRC}/cmd/network.rs": "",
}


def base_tree(**overrides):
    files = dict(CODE)
    files.update({
        f"{CLI}.md": page(f"{SRC}/args.rs", title="Myrmic CLI", extra="sidebar_label: Myrmic CLI\n"),
        STATUS_PAGE: page(f"{SRC}/cmd/cells/", LIVE, title="myrmic cells status"),
        NETWORK_PAGE: page(f"{SRC}/cmd/network.rs", LIVE, title="myrmic network status"),
        "doc/chapters/20_guide.md": "# A guide\n\nNo frontmatter, and not required to have one.\n",
    })
    files.update(overrides)
    return Tree(files)


# --- frontmatter --------------------------------------------------------------


class Frontmatter(unittest.TestCase):
    def setUp(self):
        self.trees = []

    def tearDown(self):
        for tree in self.trees:
            tree.cleanup()

    def tree(self, **overrides):
        tree = base_tree(**overrides)
        self.trees.append(tree)
        return tree

    def test_fixture_passes(self):
        self.assertEqual(blocking(self.tree().validate()), [])

    def test_missing_path(self):
        findings = self.tree(**{STATUS_PAGE: page(f"{SRC}/gone.rs")}).validate()
        self.assertEqual([f.rule for f in blocking(findings)], ["missing-path"])
        self.assertIn("gone.rs does not exist", findings[0].message)

    def test_directory_entry_that_is_a_file(self):
        findings = self.tree(**{STATUS_PAGE: page(f"{SRC}/cmd/cells.rs/")}).validate()
        self.assertIn("is not a directory", blocking(findings, "missing-path")[0].message)

    def test_directory_without_slash(self):
        findings = self.tree(**{STATUS_PAGE: page(f"{SRC}/cmd/cells")}).validate()
        self.assertIn("end it with /", blocking(findings, "missing-path")[0].message)

    def test_path_outside_the_tree(self):
        findings = self.tree(**{STATUS_PAGE: page(f"../{SRC}/live.rs")}).validate()
        self.assertIn("not a plain path", blocking(findings, "missing-path")[0].message)

    def test_duplicate(self):
        findings = self.tree(**{STATUS_PAGE: page(LIVE, f"{SRC}/args.rs", LIVE)}).validate()
        self.assertEqual([f.rule for f in blocking(findings)], ["duplicate"])

    def test_missing_covers_on_a_page(self):
        findings = self.tree(**{STATUS_PAGE: "# myrmic cells status\n"}).validate()
        self.assertEqual([f.rule for f in blocking(findings)], ["missing-covers"])

    def test_missing_covers_on_the_index(self):
        findings = self.tree(**{f"{CLI}.md": "---\nsidebar_label: CLI\n---\n# Myrmic CLI\n"}).validate()
        self.assertEqual([f.message for f in blocking(findings)], [f"{CLI}.md has no covers: key"])

    def test_empty_covers_list_passes(self):
        tree = self.tree(**{STATUS_PAGE: page(empty=True)})
        self.assertEqual(blocking(tree.validate()), [])
        self.assertTrue(tree.pages()[STATUS_PAGE].has_covers)

    def test_required_directory_with_no_pages(self):
        findings = self.tree().validate(required=(CLI, "doc/chapters/renamed"))
        self.assertEqual([f.rule for f in blocking(findings)], ["vacuous"])

    def test_malformed_covers_value(self):
        findings = self.tree(**{STATUS_PAGE: f"---\ncovers: {LIVE}\n---\n# x\n"}).validate()
        self.assertEqual([f.rule for f in blocking(findings)], ["malformed-covers"])

    def test_mdx_frontmatter(self):
        mdx = f"{CLI}/03_overview.mdx"
        text = ("---\nhide_table_of_contents: true\ncovers:\n"
                f"  - {LIVE}  # live view\n---\n\nimport X from 'y';\n\n# myrmic overview\n")
        tree = self.tree(**{mdx: text})
        self.assertEqual(covers.mapping(tree.pages())[mdx], [LIVE])
        self.assertEqual(blocking(tree.validate()), [])
        no_covers = self.tree(**{mdx: "---\nhide_table_of_contents: true\n---\n# x\n"})
        self.assertEqual([f.rule for f in blocking(no_covers.validate())], ["missing-covers"])

    def test_crlf_page(self):
        text = page(f"{SRC}/cmd/network.rs", LIVE, title="myrmic network status",
                    extra="sidebar_label: Network\n").replace("\n", "\r\n")
        tree = self.tree(**{NETWORK_PAGE: text})
        self.assertEqual(blocking(tree.validate()), [])
        parsed = tree.pages()[NETWORK_PAGE]
        self.assertEqual([e for _, e in parsed.entries], [f"{SRC}/cmd/network.rs", LIVE])

    def test_comments_and_keys_before_covers(self):
        text = ("---\nsidebar_label: X\n# a comment\ncovers:\n  # a comment in the list\n"
                f"  - {LIVE}   # why\n  - \"{SRC}/args.rs\"\ndescription: after\n---\n# x\n")
        parsed = covers.parse_page("p.md", text)
        self.assertEqual([e for _, e in parsed.entries], [LIVE, f"{SRC}/args.rs"])
        self.assertEqual(parsed.problems, [])

    def test_frontmatter_only_at_the_top(self):
        parsed = covers.parse_page("p.md", f"# x\n\n---\ncovers:\n  - {LIVE}\n---\n")
        self.assertFalse(parsed.has_covers)

    def test_status_values(self):
        for value in covers.STATUS_VALUES:
            parsed = covers.parse_page("p.md", f"---\nstatus: {value}\ncovers: []\n---\n")
            self.assertEqual(parsed.problems, [], value)
        for value in ("done", "Complete", "", "stub partial"):
            tree = self.tree(**{STATUS_PAGE: page(LIVE, extra=f"status: {value}\n")})
            self.assertEqual([f.rule for f in blocking(tree.validate())], ["bad-status"], value)

    def test_verified_values(self):
        for value in ("2026-12-11 3c30166", "2026-02-28 " + "a" * 40, "'2026-12-11 3c30166'"):
            parsed = covers.parse_page("p.md", f"---\nverified: {value}\ncovers: []\n---\n")
            self.assertEqual(parsed.problems, [], value)
        for value in ("2026-12-11", "3c30166", "2026-02-30 3c30166", "2026-12-11 3c3016",
                      "2026-12-11 " + "a" * 41, "2026-12-11 HEAD", "11/12/2026 3c30166",
                      "2026-12-11  3c30166"):
            tree = self.tree(**{STATUS_PAGE: page(LIVE, extra=f"verified: {value}\n")})
            self.assertEqual([f.rule for f in blocking(tree.validate())], ["bad-verified"], value)


# --- matching -----------------------------------------------------------------


class Matching(unittest.TestCase):
    def test_directory_entry_does_not_cover_the_sibling_file(self):
        self.assertFalse(covers.covers(f"{SRC}/cmd/cells/", f"{SRC}/cmd/cells.rs"))

    def test_directory_entry_covers_a_file_under_it(self):
        self.assertTrue(covers.covers(f"{SRC}/cmd/cells/", f"{SRC}/cmd/cells/status.rs"))
        self.assertTrue(covers.covers(f"{SRC}/cmd/cells/", f"{SRC}/cmd/cells/classes/add.rs"))

    def test_file_entry_covers_only_itself(self):
        self.assertTrue(covers.covers(LIVE, LIVE))
        self.assertFalse(covers.covers(f"{SRC}/cmd/cells", f"{SRC}/cmd/cells/status.rs"))
        self.assertFalse(covers.covers(f"{SRC}/live", LIVE))

    def test_map_rows(self):
        page_map = {"a.md": [f"{SRC}/cmd/cells/"], "b.md": [f"{SRC}/cmd/cells.rs", LIVE]}
        self.assertEqual(covers.map_rows([f"{SRC}/cmd/cells.rs", "x.rs", f"{SRC}/cmd/cells/s.rs"],
                                         page_map),
                         [f"{SRC}/cmd/cells.rs\tb.md", f"{SRC}/cmd/cells/s.rs\ta.md", "x.rs\t(no page)"])


# --- the change rules ------------------------------------------------------------


HEAD_MAP = {
    STATUS_PAGE: [f"{SRC}/cmd/cells/", LIVE],
    NETWORK_PAGE: [f"{SRC}/cmd/network.rs", LIVE],
    f"{CLI}.md": [f"{SRC}/args.rs"],
}


def run(changed, changed_pages=(), body="", added=(), base_map=None, head_map=None, **kw):
    return covers.evaluate(list(changed), list(added), body,
                           base_map if base_map is not None else {},
                           head_map if head_map is not None else HEAD_MAP,
                           set(changed_pages), **kw)


class Changes(unittest.TestCase):
    def test_stale_fires(self):
        findings = run([f"{SRC}/cmd/network.rs"])
        self.assertEqual([f.rule for f in blocking(findings)], ["stale"])
        self.assertIn(NETWORK_PAGE, findings[0].message)
        self.assertIn(f"{SRC}/cmd/network.rs", findings[0].message)

    def test_page_touched_passes(self):
        self.assertEqual(blocking(run([f"{SRC}/cmd/network.rs"], [NETWORK_PAGE])), [])

    def test_two_pages_one_touched_fails(self):
        findings = run([LIVE], [STATUS_PAGE])
        self.assertEqual(len(blocking(findings)), 1)
        self.assertIn(NETWORK_PAGE, findings[0].message)

    def test_two_pages_other_acknowledged_passes(self):
        body = f"Fixes the live view.\r\n\r\nDocs: no change {NETWORK_PAGE} (the view it shows is the same)\r\n"
        findings = run([LIVE], [STATUS_PAGE], body)
        self.assertEqual(blocking(findings), [])
        self.assertIn("the view it shows is the same", notes(findings, "stale")[0].message)

    def test_acknowledgement_needs_a_reason(self):
        for body in (f"Docs: no change {NETWORK_PAGE} ()", f"Docs: no change {NETWORK_PAGE}",
                     f"Docs: no change {STATUS_PAGE} (wrong page)"):
            self.assertEqual(len(blocking(run([LIVE], [STATUS_PAGE], body))), 1, body)

    def test_docs_none_waives(self):
        findings = run([LIVE], body="Docs: none (a refactor with no visible effect)")
        self.assertEqual(blocking(findings), [])
        messages = [f.message for f in notes(findings, "stale")]
        self.assertTrue(any(STATUS_PAGE in m for m in messages))
        self.assertTrue(any("a reviewer must judge" in m for m in messages))

    def test_docs_none_with_no_reason_does_not_waive(self):
        for body in ("Docs: none ()", "Docs: none (   )", "Docs: none", "docs: none (x)",
                     "  Docs: none (x)"):
            self.assertEqual(len(blocking(run([LIVE], body=body))), 2, body)

    def test_cells_directory_does_not_cover_cells_rs(self):
        self.assertEqual(blocking(run([f"{SRC}/cmd/cells.rs"])), [])

    def test_directory_covers_file_under_it(self):
        findings = run([f"{SRC}/cmd/cells/status.rs"])
        self.assertEqual([f.message.split()[0] for f in blocking(findings)], [STATUS_PAGE])

    def test_changes_under_doc_are_not_obligations(self):
        head = dict(HEAD_MAP, **{STATUS_PAGE: ["doc/tools/covers.py"]})
        self.assertEqual(blocking(run(["doc/tools/covers.py"], head_map=head)), [])

    def test_entry_removed_at_head_still_stale(self):
        base = {NETWORK_PAGE: [f"{SRC}/cmd/network.rs", LIVE]}
        head = dict(HEAD_MAP, **{NETWORK_PAGE: [f"{SRC}/cmd/network.rs"]})
        findings = run([LIVE], [STATUS_PAGE], base_map=base, head_map=head)
        self.assertEqual(len(blocking(findings)), 1)
        self.assertIn(NETWORK_PAGE, findings[0].message)

    def test_covered_file_moved(self):
        moved = f"{SRC}/view/live.rs"
        base = {STATUS_PAGE: [LIVE]}
        head = {STATUS_PAGE: [moved]}
        findings = run([LIVE, moved], added=[moved], base_map=base, head_map=head)
        self.assertEqual(len(blocking(findings)), 1)
        self.assertIn(LIVE, findings[0].message)
        self.assertIn(moved, findings[0].message)

    def test_new_uncovered_file_is_reported_and_passes(self):
        new = f"{SRC}/cmd/brand_new.rs"
        test_files = [f"{SRC}/cmd/brand_new_tests.rs", f"{SRC}/tests.rs", f"{SRC}/tests/it.rs"]
        # cells/new.rs is under a covered directory, so it is the status page's to describe.
        findings = run([], [STATUS_PAGE],
                       added=[new, f"{SRC}/cmd/cells/new.rs", "other/x.rs"] + test_files)
        self.assertEqual(blocking(findings), [])
        self.assertEqual([f.message for f in notes(findings, "new")],
                         [f"{new} is new and no page covers it"])


class PageChanges(unittest.TestCase):
    def setUp(self):
        self.base = Tree({})
        self.head = Tree({})

    def tearDown(self):
        self.base.cleanup()
        self.head.cleanup()

    def changes(self, name_status, untracked=()):
        return covers.page_changes(name_status, list(untracked), self.base.root, self.head.root,
                                   "doc/chapters")

    def test_covers_only_edit_is_not_a_change(self):
        self.base.write(NETWORK_PAGE, "# myrmic network status\n\nBody.\n")
        self.head.write(NETWORK_PAGE, page(LIVE, title="myrmic network status"))
        changed, _ = self.changes([f"M\t{NETWORK_PAGE}"])
        self.assertEqual(changed, set())

    def test_body_edit_is_a_change(self):
        self.base.write(NETWORK_PAGE, page(LIVE, title="myrmic network status"))
        self.head.write(NETWORK_PAGE, page(title="myrmic network status").replace("Body", "New"))
        self.assertEqual(self.changes([f"M\t{NETWORK_PAGE}"])[0], {NETWORK_PAGE})

    def test_page_renamed_without_an_edit_is_stale(self):
        renamed = f"{CLI}/09_network.md"
        text = page(LIVE, title="myrmic network status")
        self.base.write(NETWORK_PAGE, text)
        self.head.write(renamed, text)
        changed, renames = self.changes([f"R100\t{NETWORK_PAGE}\t{renamed}"])
        self.assertEqual((changed, renames), (set(), {NETWORK_PAGE: renamed}))
        base_map = covers.rename_pages({NETWORK_PAGE: [LIVE]}, renames)
        findings = run([LIVE], changed, base_map=base_map, head_map={renamed: []})
        self.assertEqual(len(blocking(findings)), 1)
        self.assertIn(renamed, findings[0].message)

    def test_page_renamed_with_an_edit_passes(self):
        renamed = f"{CLI}/09_network.md"
        self.base.write(NETWORK_PAGE, page(LIVE, title="myrmic network status"))
        self.head.write(renamed, page(LIVE, title="myrmic network status").replace("Body", "New"))
        changed, renames = self.changes([f"R087\t{NETWORK_PAGE}\t{renamed}"])
        base_map = covers.rename_pages({NETWORK_PAGE: [LIVE]}, renames)
        self.assertEqual(blocking(run([LIVE], changed, base_map=base_map,
                                      head_map={renamed: [LIVE]})), [])

    def test_new_and_untracked_pages_are_changes(self):
        self.head.write(STATUS_PAGE, page(LIVE))
        self.assertEqual(self.changes([f"A\t{STATUS_PAGE}"])[0], {STATUS_PAGE})
        self.assertEqual(self.changes([], [STATUS_PAGE, "swarm/x.rs"])[0], {STATUS_PAGE})


# --- the command lines ---------------------------------------------------------


def _have(tool):
    return shutil.which(tool) is not None


class CommandLine(unittest.TestCase):
    def setUp(self):
        self.tree = base_tree()
        self.work = tempfile.mkdtemp(prefix="covers-work-")

    def tearDown(self):
        self.tree.cleanup()
        shutil.rmtree(self.work, ignore_errors=True)

    def covers_py(self, *args, body=""):
        env = dict(os.environ, DOCS_PR_BODY=body)
        return subprocess.run([sys.executable, COVERS_PY, *args], env=env, text=True,
                              capture_output=True, timeout=30)

    def list_file(self, name, lines):
        path = os.path.join(self.work, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write("".join(line + "\n" for line in lines))
        return path

    def check(self, changed, body="", changed_pages=()):
        return self.covers_py(
            "check", "--root", self.tree.root, "--base-root", self.tree.root,
            "--changed", self.list_file("changed", changed), "--added", self.list_file("added", []),
            "--page-status", self.list_file("status", [f"M\t{p}" for p in changed_pages]),
            "--required", CLI, body=body)

    def test_map_output(self):
        result = self.covers_py("map", "--root", self.tree.root, f"{SRC}/cmd/network.rs",
                                f"{SRC}/cmd/cells.rs")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{SRC}/cmd/cells.rs\t(no page)\n"
                                        f"{SRC}/cmd/network.rs\t{NETWORK_PAGE}\n")

    def test_check_fails_with_the_rule_name(self):
        result = self.check([f"{SRC}/cmd/network.rs"])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"FAIL  stale: {NETWORK_PAGE} did not change", result.stdout)

    def test_pr_body_is_inert(self):
        marker = os.path.join(self.work, "pwned")
        body = (f"Docs: none ($(touch {marker}1) `touch {marker}2`)\n"
                f"$(touch {marker}3)\n`touch {marker}4`\n; touch {marker}5\n"
                f"Docs: no change {NETWORK_PAGE} ($(touch {marker}6))\n")
        result = self.check([LIVE], body=body)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"$(touch {marker}6)", result.stdout)
        self.assertIn(f"`touch {marker}2`", result.stdout)
        self.assertEqual([n for n in os.listdir(self.work) if n.startswith("pwned")], [])

    def test_coverage(self):
        result = self.covers_py("coverage", "--root", self.tree.root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("files: 2 of 3 non-test files under swarm/myrmic-cli/src/cmd/", result.stdout)
        self.assertIn(f"uncovered  {SRC}/cmd/cells.rs", result.stdout)

    def test_missing_input_is_exit_2(self):
        result = self.covers_py("map", "--root", os.path.join(self.work, "nowhere"), "x")
        self.assertEqual(result.returncode, 2)

    @unittest.skipUnless(_have("bash"), "needs bash")
    def test_real_repository_passes_validate(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("DOCS_")}
        result = subprocess.run([GATE, "--validate"], env=env, text=True, capture_output=True,
                                timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("0 failures", result.stdout)


@unittest.skipUnless(_have("bash") and _have("git") and _have("tar"), "needs bash, git and tar")
class Wrapper(unittest.TestCase):
    """The bash wrapper against a real git history: merge base, working tree, renames."""

    def setUp(self):
        self.tree = base_tree()
        self.git("init", "-q", "-b", "main")
        self.commit("base")
        self.git("checkout", "-q", "-b", "topic")

    def tearDown(self):
        self.tree.cleanup()

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                        "-c", "commit.gpgsign=false", *args],
                       cwd=self.tree.root, check=True, capture_output=True, timeout=30)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def gate(self, *args, body=""):
        env = {k: v for k, v in os.environ.items() if not k.startswith("DOCS_")}
        env.update(DOCS_ROOT=self.tree.root, DOCS_BASE="main", DOCS_PR_BODY=body, DOCS_REQUIRED_DIRS=CLI)
        return subprocess.run([GATE, *args], env=env, text=True, capture_output=True, timeout=30)

    def test_clean_branch_passes(self):
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_uncommitted_code_change_is_stale(self):
        self.tree.write(f"{SRC}/cmd/network.rs", "// changed\n")
        result = self.gate()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"FAIL  stale: {NETWORK_PAGE} did not change", result.stdout)

    def test_page_edit_passes_and_covers_edit_does_not(self):
        self.tree.write(f"{SRC}/cmd/network.rs", "// changed\n")
        self.tree.write(NETWORK_PAGE, page(f"{SRC}/cmd/network.rs", title="myrmic network status"))
        self.commit("drop live.rs from the network page")
        result = self.gate()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.tree.write(NETWORK_PAGE, page(f"{SRC}/cmd/network.rs", title="myrmic network status")
                        .replace("Body", "Changed body"))
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_pure_page_rename_is_stale(self):
        renamed = f"{CLI}/09_network.md"
        self.git("mv", NETWORK_PAGE, renamed)
        self.tree.write(f"{SRC}/cmd/network.rs", "// changed\n")
        self.commit("move the page")
        result = self.gate()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"FAIL  stale: {renamed} did not change", result.stdout)

    def test_waiver_and_map(self):
        self.tree.write(f"{SRC}/cmd/network.rs", "// changed\n")
        result = self.gate(body="Docs: none (a comment)")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        result = self.gate("--map")
        self.assertEqual(result.stdout, f"{SRC}/cmd/network.rs\t{NETWORK_PAGE}\n")

    def test_new_file_reported(self):
        self.tree.write(f"{SRC}/cmd/fresh.rs", "")
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(f"note  new: {SRC}/cmd/fresh.rs is new", result.stdout)

    def test_usage_errors(self):
        self.assertEqual(self.gate("--bogus").returncode, 2)
        self.assertEqual(self.gate("--validate", "extra").returncode, 2)
        env_base = self.gate()
        self.assertEqual(env_base.returncode, 0)
        env = {k: v for k, v in os.environ.items() if not k.startswith("DOCS_")}
        env.update(DOCS_ROOT=self.tree.root, DOCS_BASE="no-such-branch", DOCS_REQUIRED_DIRS=CLI)
        result = subprocess.run([GATE], env=env, text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
