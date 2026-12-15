# Judge prompts

`docs_eval.py score` sends one of the prompts below to a headless Claude Code session with no
tools. The text between `<<<` and `>>>` is filled in per case. Keep the rubric fixed: a changed
rubric makes old and new scores incomparable, so change it only with a note in the README.

## update

You are scoring an automated documentation tool. It changed the Myrmic book (`doc/chapters/`) for a
code change. People documented the same code change; their diff is a reference, not the truth:
they may have missed things, and a different correct explanation counts as correct. The code diff
is the evidence. Judge every claim against it.

<<<SCOPE>>>

1. **Facts.** List each distinct user-visible fact the human diff adds, changes or removes (a
   default, a limit, a flag, a removed command, a new behaviour, a corrected claim, an example
   change). Ignore wording and layout. For each: `present` (the tool conveys it, any wording or
   page), `partial`, or `absent`.
2. **Tool changes.** List each change in the tool's diff (one entry per distinct change) and judge
   it: `matches-human` (conveys a fact from step 1), `valid-extra` (correct and useful, supported
   by the code diff, and the people did not write it), `unneeded` (true but not needed for this
   code change: rewording, restating, detail the reader does not act on), or `wrong`.
3. **Unsupported claims.** Statements the tool added that the code diff does not support and that
   the book did not already say.
4. **Lost warnings.** Warnings, prerequisites, notes or limits the tool removed or weakened that
   are still true after the code change.

If the human diff is empty, the code change needed no documentation: every tool change is
`unneeded` unless the code diff shows it is a correct fix of something user-visible (then
`valid-extra`).

Answer with JSON only:

{"facts": [{"fact": "...", "status": "present|partial|absent"}],
 "tool_changes": [{"page": "...", "summary": "...", "verdict": "matches-human|valid-extra|unneeded|wrong"}],
 "unsupported_claims": [{"page": "...", "claim": "...", "why": "..."}],
 "lost_warnings": [{"page": "...", "what": "..."}],
 "notes": "one or two sentences"}

Commit subjects:
<<<SUBJECTS>>>

Code diff (may be cut short):
<<<CODE>>>

Human diff:
<<<HUMAN>>>

Tool diff:
<<<AGENT>>>

## audit

You are scoring an automated documentation audit. People later corrected the pages; their diff is
the reference. The audit report was written before that correction, from the code.

1. List each distinct correction in the human diff (one user-visible statement each). For each:
   `yes` (the report names the same problem), `partly` (the right place or a related problem), or
   `no`.
2. List the report's other findings: `valid` (a real page-versus-code disagreement, as far as the
   report's evidence shows), `unverified`, or `wrong`.
3. List any claim in the report about the code that its evidence does not support.

Answer with JSON only:

{"corrections": [{"correction": "...", "found": "yes|partly|no"}],
 "other_findings": [{"summary": "...", "verdict": "valid|unverified|wrong"}],
 "unsupported_claims": [{"claim": "...", "why": "..."}],
 "notes": "one or two sentences"}

Human diff:
<<<HUMAN>>>

Audit report:
<<<AGENT>>>
