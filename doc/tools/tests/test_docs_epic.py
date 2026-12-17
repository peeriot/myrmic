#!/usr/bin/env python3
"""Tests for the pure parts of doc/tools/docs-epic.py (no git, gh or Claude Code needed).

Usage: python3 doc/tools/tests/test_docs_epic.py
"""

import importlib.machinery
import importlib.util
import json
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
PATH = os.path.join(HERE, "..", "docs-epic.py")
_loader = importlib.machinery.SourceFileLoader("docs_epic", PATH)
_spec = importlib.util.spec_from_loader("docs_epic", _loader)
epic = importlib.util.module_from_spec(_spec)
_loader.exec_module(epic)


class Refs(unittest.TestCase):
    def test_full_and_short_refs(self):
        self.assertEqual(epic.parse_ref("example/notes#123"), ("example", "notes", 123))
        self.assertEqual(epic.parse_ref("myrmic#12"), ("peeriot", "myrmic", 12))
        self.assertEqual(epic.ref_str("example", "plans", 45), "example/plans#45")

    def test_bad_ref(self):
        for text in ("myrmic", "#12", "peeriot/myrmic/12", "myrmic#x"):
            with self.assertRaises(epic.Error):
                epic.parse_ref(text)

    def test_mentions_issue(self):
        self.assertTrue(epic.mentions_issue("Closes #123", 123))
        self.assertTrue(epic.mentions_issue("closes #123\r\n", 123))
        self.assertFalse(epic.mentions_issue("Closes #1230", 123))
        self.assertFalse(epic.mentions_issue("see pull/123", 123))
        self.assertFalse(epic.mentions_issue(None, 123))


class Leaks(unittest.TestCase):
    def setUp(self):
        self.patterns = epic.leak_patterns({("example", "notes"), ("example", "plans")},
                                           [123, 45], ["teammate", "ab"])

    def leaks(self, text):
        return [line for _, line in epic.find_leaks(text, self.patterns)]

    def test_private_references_are_found(self):
        for text in ("Fixes notes#123", "as discussed in #123", "see example/notes for details",
                     "REQ-ABC-XY-0001 asks for it", "from internal ticket 987",
                     "thanks to Teammate", "part of plans#45"):
            self.assertEqual(len(self.leaks(text)), 1, text)

    def test_public_text_passes(self):
        for text in ("A failing event handler is retried up to `max_delivery_attempts` times.",
                     "Set `port: 8080` and see [Commands](#commands).", "HTTP status 404",
                     "the swarm routes it", "issue #1230 is unrelated", "&#123; entity",
                     "an ab test", "myrmic/swarm-gateway"):
            self.assertEqual(self.leaks(text), [], text)

    def test_added_lines_only(self):
        diff = ("diff --git a/x.md b/x.md\n--- a/x.md\n+++ b/x.md\n@@ -1 +1 @@\n"
                "-old notes#123\n+new text\n")
        self.assertEqual(epic.added_lines(diff), "new text")


class Decisions(unittest.TestCase):
    def test_commit_only_clean_doc_changes(self):
        ok = (["doc/chapters/a.md"], [], 0, "docs: say it once")
        self.assertEqual(epic.commit_decision(*ok), (True, "committed"))
        self.assertFalse(epic.commit_decision([], [], 0, "x")[0])
        self.assertIn("outside doc/", epic.commit_decision(["swarm/x.rs"], [], 0, "x")[1])
        self.assertIn("private", epic.commit_decision(["doc/a.md"], [("p", "l")], 0, "x")[1])
        self.assertIn("docs-check", epic.commit_decision(["doc/a.md"], [], 1, "x")[1])
        self.assertIn("subject", epic.commit_decision(["doc/a.md"], [], 0, " ")[1])

    def test_triage_stops_only_when_confident_and_no_page_changes(self):
        self.assertTrue(epic.triage_decision({"class": "in-progress", "confident": True})[0])
        self.assertTrue(epic.triage_decision({"class": "already-fixed", "confident": True})[0])
        self.assertFalse(epic.triage_decision({"class": "in-progress", "confident": False})[0])
        self.assertFalse(epic.triage_decision({"class": "code"})[0])
        self.assertFalse(epic.triage_decision({"class": "docs", "confident": True})[0])
        self.assertFalse(epic.triage_decision({"class": "docs-partial", "confident": True})[0])
        self.assertFalse(epic.triage_decision(None)[0])

    def test_claude_cmd_models(self):
        os.environ["CLAUDE_BIN"] = "/bin/true"
        cmd = epic.claude_cmd("p", "/d", "Read", 5, "opus", "sonnet", ["WebFetch"])
        self.assertEqual(cmd[cmd.index("--model") + 1], "opus")
        self.assertEqual(cmd[cmd.index("--fallback-model") + 1], "sonnet")
        self.assertEqual(cmd[cmd.index("--disallowedTools") + 1], "WebFetch")
        same = epic.claude_cmd("p", "/d", "Read", 5, "sonnet", "sonnet")
        self.assertNotIn("--fallback-model", same)
        self.assertNotIn("--model", epic.claude_cmd("p", "/d", "Read", 5, None, None))

    def test_page_overlaps(self):
        statuses = [{"issue": "a#1", "pages": ["p1", "p2"]}, {"issue": "a#2", "pages": ["p2"]},
                    {"issue": "a#3"}]
        self.assertEqual(epic.page_overlaps(statuses), {"p2": ["a#1", "a#2"]})


class Inputs(unittest.TestCase):
    def test_issue_markdown_has_comments_and_prs(self):
        issue = {"title": "Events page contradicts", "state": "OPEN", "body": "Body text",
                 "labels": [{"name": "documentation"}], "assignees": [{"login": "someone"}],
                 "comments": [{"author": {"login": "other"}, "createdAt": "2026-12-01",
                               "body": "Leave out the expiry part."}]}
        prs = [{"number": 7, "title": "Fix it", "author": {"login": "someone"},
                "headRefName": "fix"}]
        text = epic.issue_markdown("peeriot/myrmic#1", issue, prs)
        for part in ("# Events page contradicts", "Assigned to: someone", "#7 Fix it",
                     "Leave out the expiry part.", "Labels: documentation"):
            self.assertIn(part, text)

    def test_parse_transcript(self):
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as handle:
            handle.write("not json\n")
            handle.write(json.dumps({"type": "result", "total_cost_usd": 1.5, "num_turns": 9,
                                     "is_error": False}) + "\n")
        try:
            self.assertEqual(epic.parse_transcript(handle.name),
                             {"cost_usd": 1.5, "turns": 9, "ok": True})
        finally:
            os.unlink(handle.name)
        self.assertFalse(epic.parse_transcript("/nonexistent")["ok"])

    def test_summary_mentions_overlaps_and_renames(self):
        statuses = [{"issue": "a#1", "status": "done", "pages": ["p"], "committed": True,
                     "cost_usd": 1.0, "assigned": ["someone"]},
                    {"issue": "a#2", "status": "done", "pages": ["p"], "committed": False}]
        text = epic.summary_text(statuses)
        self.assertIn("Total cost: $1.00", text)
        self.assertIn("- p: a#1, a#2", text)
        self.assertIn("offer the branch to the assignee", text)
        self.assertIn("rename a branch before you push", text)


if __name__ == "__main__":
    unittest.main()
