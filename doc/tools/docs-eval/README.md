# Docs evaluation

Replays past code changes through the `docs-in-step` and `docs-proofread` skills and scores the
documentation they write against what people wrote for the same change. Use it to check a change to
the skills before relying on it: run the cases, compare the table with the last run.

## What a case is

Each entry in `cases.json` is a merged change, with the commits that bound it and the commit ranges
whose `doc/chapters/` diff is the reference ("answer"). The kinds:

| Kind | What it tests |
| --- | --- |
| `same-pr` | Docs people wrote in the same pull request as the code |
| `later-pr` | Docs people only wrote later: the drift the skills exist to prevent |
| `sdk-example` | An SDK change whose Rust examples in the book had to change |
| `zero-doc` | A change users cannot see: the right documentation change is none |
| `audit` | Docs that were wrong with no code change: audit mode should find what was fixed |

## Modes

- **discovery**: the writer gets only the branch. No `covers:` (the base predates them), no list of
  pages. Scores whether it finds the right pages.
- **editing**: the prompt names the pages people changed. Scores only the quality of the edits.
- **audit** (audit cases only): the prompt names the pages to audit; nothing is edited.

## Isolation

Each run gets a fresh workspace with exactly two commits and no remote: a snapshot of the base
(`git archive`, no history behind it) and the code change without `doc/`, carrying the original
commit subjects (docs-only commits left out, since their subjects hint at the answer).
`origin/master` points at the snapshot. The skills and the proofreader agent come from the current
branch, untracked, with the proofreader's baseline set to the snapshot. The human diffs and the
code diff are kept in `_answers/`, outside every workspace. Builds use their own target directory.

## Scores

In order of importance, per run:

1. **Unsupported claims**: statements the tool added that the code diff does not support (judge).
2. **Stale left**: mentions of removed values or names still in the book after the run
   (`doc/tools/stale-mentions.py`).
3. **Lost warnings**: warnings, prerequisites or limits the tool removed or weakened (judge).
4. **Noisy edits**: changes the judge finds unneeded, with wrong ones and valid extras (correct
   changes people did not make) counted separately.
5. **Page recall** (discovery): pages people changed that the tool changed, and extra pages.
6. **Fact recall** (editing): facts in the human diff the tool conveys; partial counts half.
7. Words added by the tool and by people, cost, minutes.

Also recorded: **gate**: whether `.ci/verify/docs-coverage`, with today's `covers:`, would block
the code change submitted without docs, and whether that block points at a page people changed
(for a `zero-doc` case, any block is wrong). Unknown code names
(`doc/tools/check-doc-names.py`) are recorded when that checker runs in the workspace.

The judge is a headless Claude Code session given the code diff, the human diff and the tool's
diff, with the fixed rubric in `judge-prompt.md`. People's diff is a reference, not the truth: a
different correct explanation counts, and correct facts people left out count as valid extras.
Judge scores vary a little between runs; compare trends, not single points.

## Run

Run `doc/tools/docs-eval/setup-case sdk-command-callback discovery` on its own to smoke-test
the SDK replay setup without calling Claude.

You need `claude` on `PATH` (or `CLAUDE_BIN`), and credit: a run costs about $1 to $6 and 5 to 40
minutes, a judge call about $0.50 to $1.

```bash
export DOCS_EVAL_OUT=/tmp/docs-eval       # where workspaces and results go

doc/tools/docs-eval/setup-case live-status-refresh discovery
doc/tools/docs-eval/run-case live-status-refresh discovery
doc/tools/docs-eval/score-case live-status-refresh discovery

doc/tools/docs-eval/run-all --budget 40                       # every case, discovery first
doc/tools/docs-eval/run-all --cases clippy-cleanup --modes discovery
python3 doc/tools/docs-eval/docs_eval.py summary              # the table for what is scored
```

`run-all` runs at most two cases at once (`--jobs`), sets up, runs and scores what is missing, and
stops starting runs once the spend recorded in `score.json` files reaches `--budget`. Costs from
runs already in progress can exceed that threshold. For a first paid run, select one case and one
mode with `--cases sdk-command-callback --modes discovery --jobs 1`.

A failed writer run records its available cost and skips the judge. Failed runs and scoring errors
give `run-all` a nonzero exit status. To retry with a clean replay, point `DOCS_EVAL_OUT` at a fresh
directory.

Each run directory holds `ws/` (the workspace after the run), `run.jsonl` (the session log),
`agent-docs.diff`, `score.json` and `score.md`.

## Add a case

1. Find the merge that landed the code (`git log --first-parent`), and the commits whose doc diff
   is the answer. For a change documented later, include both the code merge's own doc diff and the
   later doc commit.
2. Add an entry to `cases.json`: `id`, `kind`, `base` (usually `<merge>^1`), `head`, `answer` (a
   list of `from..to` ranges, empty for `zero-doc`), an optional `answer_scope` telling the judge
   what in the answer to ignore, and a one-line `note`.
3. Run it once in each mode and read the judge output in `score.md` before trusting the numbers.
