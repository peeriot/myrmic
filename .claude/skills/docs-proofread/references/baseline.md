# Baseline: the human-written book

The proofreader measures new text against the book **as people wrote it**, not against the
previous version of a page. Comparing with the previous version would let every small addition
become the new normal, so pages would grow a little with each change.

## The baseline commit

| | |
| --- | --- |
| Commit | `ed0bb85ac868a9dbe1a651dcb26f62d5713280c3` (short `ed0bb85`) |
| Date | 10 December 2026 |
| What it is | `master` before any agent-written documentation; every page was written by a person |

Read a page as it was written:

```bash
git show ed0bb85:doc/chapters/10_reference/02_myrmic-cli/10_gateway.md
```

A page that did not exist at the baseline is compared with the profile of its group (below) and
with the model pages named in `.claude/skills/docs-in-step/references/page-types.md`.

## Moving the baseline

Move the baseline only when people have rewritten or reviewed pages on purpose, for example after
converting a chapter to the Peeriot writing style guide. Never move it to absorb agent-written
text. To move it:

1. Change the commit in this file and `DEFAULT_BASELINE` in `scripts/prose-metrics.py`.
2. Regenerate the profile below:
   `python3 .claude/skills/docs-proofread/scripts/prose-metrics.py profile`.
3. Say in the commit message who reviewed the pages and why the baseline moved.

## Profile

How long the human-written prose is, by group of pages. Counts are words; an inline code span
counts as one word. Generated pages are left out. "CLI option entry" is the description under one
option on a CLI command page.

Baseline ed0bb85: median / 90th percentile, in words. Generated pages excluded.

| Group | Page | Sentence | Paragraph | List item | CLI option entry |
| --- | --- | --- | --- | --- | --- |
| cli | 210.5 / 586 (n=32) | 8 / 20 (n=903) | 8 / 39 (n=451) | 8 / 17 (n=159) | 22.5 / 48 (n=134) |
| cli-index | 318 / 318 (n=1) | 6 / 10 (n=51) | 18 / 20 (n=3) | 8 / 11 (n=32) | - |
| concepts | 218.5 / 326 (n=14) | 9 / 16 (n=350) | 15 / 28 (n=161) | 7 / 12 (n=107) | - |
| configuration | 1373.5 / 1533 (n=4) | 9 / 23 (n=375) | 19 / 56 (n=57) | 17 / 49 (n=114) | - |
| guides | 966.5 / 1850 (n=24) | 13 / 27 (n=1617) | 27 / 59 (n=681) | 8 / 17 (n=263) | - |
| other | 423.5 / 1167 (n=24) | 10 / 23 (n=882) | 19 / 54 (n=293) | 8 / 20 (n=313) | - |
| quickstart | 1321 / 1414 (n=3) | 14 / 28 (n=261) | 24 / 56 (n=124) | 20 / 54 (n=25) | - |
| sdk-reference | 275 / 416 (n=35) | 11 / 21 (n=803) | 19 / 35 (n=384) | 10 / 17 (n=221) | - |
| signal-layer-reference | 407.5 / 499 (n=4) | 13 / 25 (n=100) | 27 / 46 (n=46) | 14.5 / 18 (n=10) | - |
| tutorials | 640 / 1141 (n=29) | 14 / 28 (n=1433) | 24 / 60 (n=599) | 24 / 41 (n=209) | - |

Read the 90th percentile as "a long one": nine in ten human-written items are no longer. New text
above it is not wrong, but it needs a reason. A CLI option entry over 48 words, or a sentence over
20 words on a CLI page, is usually explaining something the reader does not need.
