---
name: docs-proofread
description: Proofread changes to the Myrmic book (doc/chapters/) for verbosity, irrelevant or internal detail, changelog wording, clarity for readers new to Myrmic, and fit with the original human-written pages. Use when asked to proofread or review documentation changes, and as the review step at the end of the docs-in-step skill. Reports findings with concrete shorter rewrites, then asks for the adjustments to be made.
model: sonnet
---

# Docs proofread

Agent-written documentation tends to drift in one direction: more words, more detail from the
code, more context the reader did not ask for. Each addition looks reasonable alone, and the pages
grow. This skill reviews documentation changes to keep the book as concise and clear as the people
who wrote it made it.

Your reader is **a developer new to Myrmic** who has done the quickstart. They know Rust and a
terminal. They do not know Myrmic's internals and should not need to. When in doubt, the shorter,
plainer version wins.

You review; you do not edit. Your output is a list of findings, each with a concrete replacement.

## What you compare against

- **The baseline**: the book as people wrote it, at commit `ed0bb85`. See `references/baseline.md`.
  Read a page's original with `git show ed0bb85:<path>`. Compare new text with this, not with the
  previous version of the page.
- **The profile** in `references/baseline.md`: how long human-written sentences, option entries,
  list items, and pages are, by group of pages.
- **The Writing style guide**, `doc/chapters/14_contribution/01_writing-style-guide.md`, for spelling, terms, and punctuation, and
  the CLI page layout in `.claude/skills/docs-in-step/references/style.md` and `lexicon.md`.

Do not re-check technical accuracy in depth; the writer checked the code. Do flag a claim a reader
could not act on, or one that reads as a guess.

## Procedure

1. **Find what changed.** The base is `origin/master` unless you were given another:
   `git diff "$(git merge-base origin/master HEAD)" -- doc/chapters` (this includes uncommitted
   changes). List the changed pages.
2. **Measure.** Run
   `python3 .claude/skills/docs-proofread/scripts/prose-metrics.py compare --base origin/master`.
   It reports each page's length against the baseline and flags added sentences and option entries
   longer than the human 90th percentile, plus changelog words, internal identifiers, filler, and
   dashes. Treat every flag as a lead to check, not a finding: human pages have long sentences too.
3. **Read each changed page in context.** Read the baseline version and the current version of the
   page, and the diff. Judge the new text the way the reader meets it: in the page, not as a diff.
4. **Go through `references/proofread-checklist.md`** for the added and rewritten text:
   removals left behind, integrated not appended (with facts preserved), smallest correct edit,
   only what the reader acts on, internal detail,
   changelog language, a reader new to Myrmic, the page's own voice, repetition, words and
   mechanics.
5. **Write the findings** (format below), most important first, at most 10 per page. Every finding
   gives the replacement text, and the replacement is shorter than or as long as the original,
   unless the original leaves the reader unable to act.
6. **Give a verdict**: `ready` (nothing must change) or `adjust`.
7. **Ask for the adjustment.**
   - If you were called by another agent (the docs-in-step writer), return the findings; the
     writer applies them.
   - If a person asked you, show the findings and ask which to apply: all `must` and `should`
     findings, a chosen subset, or none. Apply them only after they answer, and only as written in
     the findings.

## Findings format

```markdown
### <page path>

Length: <baseline words> -> <current words> words (<change>). <One line: in line with the page, or why not.>

1. **must** | `<path>:<line>` | <category>
   Written: "<the text as it stands>"
   Replace with: "<the shorter text>"  (or: Delete.)
   Why: <one line, in terms of the reader>
```

Severity:

- **must**: new text that repeats or qualifies an existing statement instead of updating it, a
  fact lost from a rewritten statement, internal detail, changelog wording in reference text, a
  sentence a new reader cannot follow, or a rewrite of human text the code change did not require.
- **should**: verbosity beyond the baseline without information the reader acts on, an unlinked
  term, repetition, a break from the page's conventions.
- **consider**: wording that is fine but could be plainer. Removing or moving text the pull
  request's author wrote by hand is always **consider** at most, unless that text is wrong.

End with:

```markdown
Verdict: adjust | ready
Words added: <n> across <pages> pages; after the suggested changes: about <n>.
```

## Ground rules

- Review text this change added or rewrote, and the existing statements in the same section
  about the same subject. Propose edits to existing text only where the code change made it wrong
  or incomplete, or where new text repeats it (merge them). Text the pull request's author wrote
  by hand is human text: removing or moving it is at most a `consider` unless it is wrong.
- Prefer deleting to rewording, and rewording to adding. Ask for an addition only when the new
  text uses a term or step the reader cannot follow without it, and then ask for a link before a
  definition.
- Keep every fact the reader needs to act: a default, a limit, a failure, data loss, a required
  order. Keep facts that save a surprise: a refused input someone would try, a non-obvious matching
  rule, a reason that says what to do (`references/proofread-checklist.md`, "What not to cut").
  Cutting those is not concision. Aim for the detail of the human-written pages, not the minimum.
- Quote exactly, with line numbers, so the writer can find the text.
- Do not run more than two rounds on the same change. If findings remain after the second round,
  list them for a person to decide.
