# Documentation tools

Tools that keep the book in `doc/chapters/` in step with the code. Run them from the repository
root. They need `python3`; the generator also needs PyYAML.

## Before you submit a pull request: `docs-check`

```bash
doc/tools/docs-check                      # against origin/master
doc/tools/docs-check --base origin/<branch>
```

Runs every check below on your branch. It only reads: it fails if a check changed the working
tree. It exits non-zero only for blocking problems: a covered page that did not change with its
code, a generated page out of date, a Vale error, or a misspelling. Prose is checked only on the
lines your branch adds (`lint-changed-lines.py`), so problems already in the book never block a
pull request. Everything else is a report to read. CI runs the same command
(`.github/workflows/docs.yml`).

Vale and typos are optional locally; the script says when it skipped them. Install the versions
pinned in `.github/workflows/docs.yml`. Vale's rules are in `.vale/styles/Myrmic/`, the typos
configuration in `_typos.toml`.

Vale's rules check the parts of the [Writing style guide](../chapters/14_contribution/01_writing-style-guide.md)
a script can check; its section 19 lists which rule checks what. Only `Myrmic.Inclusive` is an
error. The others (spelling, dashes, arrows, hype, filler, working notes, lexicon forms) are
warnings: they are printed for the author and the reviewer and do not fail the check. A passage
that has to quote a word the rules flag, such as the guide's own lists, is wrapped in
`<!-- vale off -->` and `<!-- vale on -->`.

## Draft documentation locally

In an existing Codex or Claude Code session, ask the agent to read
`.claude/skills/docs-in-step/SKILL.md` and bring the docs up to date for your branch. Give it the
base ref if the branch targets something other than `origin/master`. It maps the changed code to
pages, searches for other affected examples and guides, regenerates reference pages where needed,
and checks the resulting patch. The deterministic checks and generators run locally without a
model. GitHub Actions has a separate, optional hosted drafting workflow.

## Book pages and the code they cover

Pages declare the source files they document in a `covers:` frontmatter block. `covers.py` is the
only code that reads it: the CI check, the docs-in-step skill and the replay harness all use it.

```bash
.ci/verify/docs-coverage                  # fail if covered code changed without its pages
.ci/verify/docs-coverage --map swarm/myrmic-cli/src/cmd/gateway.rs   # which pages cover a path
.ci/verify/docs-coverage --validate       # frontmatter rules only
.ci/verify/docs-coverage --coverage       # share of CLI source files some page covers
python3 doc/tools/tests/test_covers.py    # the check's tests
```

Every page that covers a changed file must change too, or the pull request description says why it
does not, one line per page: `Docs: no change <page> (<reason>)`. A pull request with no
user-visible change says `Docs: none (<reason>)` instead. The reference, concepts and architecture
chapters must have `covers:` (`covers: []` for a page that documents no single file).

Pages may also carry `status:` (`stub`, `partial` or `complete`) and `verified: <date> <revision>`.
Set `partial` only where a report or an audit shows a gap, and `verified:` only after an audit
against that revision.

## Generated pages: `gen-signal-layer-reference.py`

Regenerates the driver and step reference pages from the module descriptors:

```bash
python3 doc/tools/gen-signal-layer-reference.py           # rewrite the pages
python3 doc/tools/gen-signal-layer-reference.py --check   # fail if they are out of date
```

It reads every `signal-modules/{drivers,steps}/*/descriptor.yaml` and writes
`doc/chapters/10_reference/04_signal-layer/03_drivers.md` and `04_steps.md`.

Both pages carry a generated-file banner. Edit the descriptors, then re-run this; do not edit the
pages by hand. Adding a driver or a step needs no change here.

## Reports

These never fail by themselves (`--strict` makes findings an error).

- `stale-mentions.py --base <ref>`: values, aliases and constants that the branch removed from the
  code but the book still mentions. Run it before writing docs to see where to look, and after, to
  confirm a removal left nothing behind. `--hints` adds pages that quote the output of a changed
  command.
- `check-doc-names.py --base <ref>`: every code name added to the book (flags, commands, Rust
  paths, types, configuration keys, repository paths) exists in the code.
- `cli-reference-drift.py`: commands and options the CLI defines but the CLI reference pages do not
  list, and the reverse.

`check-doc-names.py` and `cli-reference-drift.py` read the CLI's command tree from clap, written as
JSON by an ignored test for one revision; they refuse a tree from another revision:

```bash
MYRMIC_CLI_JSON=target/docs-tools/myrmic-cli.json MYRMIC_CLI_REV=$(git rev-parse HEAD) \
  CARGO_TARGET_DIR=target/docs-tools CARGO_BUILD_JOBS=4 \
  cargo test -p myrmic-cli --bin myrmic dump_cli_json -- --ignored
```

Their tests: `bash doc/tools/tests/stale-mentions-cases.sh` and
`bash doc/tools/tests/check-doc-names-cases.sh`.

## Working through documentation issues: `docs-epic.py`

Runs the docs-in-step skill's issue mode on each open issue of an epic, one local branch per
issue. Issue mode reads the issue and its comments, classifies it (a doc fix, waiting on code, a
suspected bug, already fixed, and so on), checks every claim against the code, fixes the pages,
and writes a report with its evidence and open questions.

```bash
python3 doc/tools/docs-epic.py list <owner>/<repo>#<epic>             # what would run; changes nothing
python3 doc/tools/docs-epic.py run <owner>/<repo>#<epic> --dry-run    # write the inputs, run nothing
python3 doc/tools/docs-epic.py run peeriot/myrmic#<issue>             # one issue
python3 doc/tools/docs-epic.py summary target/docs-epic/<run>         # the table of a run
```

Only issues in this checkout's own repository run; add others with `--repo <name>`. It only
reads from GitHub and never pushes. A change is committed on its local branch
(`docs-issue/<repo>-<number>`) only when it touches `doc/` alone, contains no private reference
(issue numbers, private repository names, internal ticket or requirement identifiers, the
assignee's name), and passes `docs-check`. Issues assigned to someone run too and are flagged, so
the branch can be offered to the assignee. Branches start from `HEAD` by default, which must
contain issue mode. With `--myrmic-bin <CLI built at the base>`, issue mode may observe cheap claims
with throwaway runtimes that listen on `127.0.0.1` only
(`.claude/skills/docs-in-step/scripts/observe.sh`). Runs spend API credit; the summary shows the
cost per issue. A cheap first pass on Sonnet only classifies each issue; an issue it is
confident needs no page change (already fixed, waiting on code, work in progress, ...) stops there. Rename a branch before you push it: its name carries the issue number.

## Models

The writing (docs-in-step's update, branch and issue modes) runs on the session's model: Claude
Code keeps the session model when it loads a skill itself. The mechanical steps run in subagents
whose files pick Sonnet:

| Step | Runs in | Model |
| --- | --- | --- |
| Writing the change | the session | the session's model |
| Proofreading | `docs-proofreader` agent | `sonnet` (agent file) |
| Finding every statement of a fact | `docs-searcher` agent | `sonnet` (agent file) |
| Issue triage in `docs-epic.py` | a first headless pass | `--triage-model`, default `sonnet` |
| The `docs-eval` judge | a headless call | pinned: `$DOCS_EVAL_JUDGE_MODEL`, default `claude-opus-5-5` |
| The docs agent in CI | `claude-code-action` | `DOCS_AGENT_MODEL` repository variable, default `opus` |

`/docs-proofread` typed by hand also runs on Sonnet (the skill's `model:` applies when you invoke
it). The agent files lose their choice if `CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1` is set: then every
subagent runs on `CLAUDE_CODE_SUBAGENT_MODEL`. Headless runs fall back to Sonnet when the main
model is overloaded (`--fallback-model`). Before moving another step to a smaller model, compare
both with `docs-eval` (`DOCS_EVAL_MODEL`, and `model_usage` in each score).

## Measuring the doc pipeline: `docs-eval/`

Replays past pull requests with their docs removed, lets the docs-in-step skill write them again,
and scores the result against what people wrote. Use it when changing the skills. See
`docs-eval/README.md`.
