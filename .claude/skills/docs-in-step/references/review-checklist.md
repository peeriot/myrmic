# Review checklist

For the author before asking for review, and for the reviewer, human or review bot. A pull request
that changes code under a path some book page lists in `covers:` gets these checks.

## Coverage

- Did a user-facing change land without touching the page that covers it?
- If the change removes or renames a flag, key, command, alias, or value, is every mention of the
  old one gone, including examples, quoted output, tutorials, and the index?
- If the PR says `Docs: none (<reason>)`, does the reason hold? "Internal refactor, no behaviour
  change" holds only if no flag, default, message, output, or behaviour changed. Escalate a reason
  that does not match the diff.
- If a covered file moved, was renamed, or was deleted, was `covers:` updated?
- Is each new `covers:` entry honest: does the page describe that file? A page that lists a file
  it never talks about makes the gate fire on unrelated changes, and people learn to ignore it.
- Does a new command page appear in the index (`doc/chapters/10_reference/02_myrmic-cli.md`)?

## Accuracy

- Is every new or changed default, alias, requirement, and behaviour confirmed in the code? Spot
  check at least one against the source.
- Does the synopsis match `myrmic <command> --help`?
- Do the examples run as written?
- Is anything guessed, planned, or unconfirmed presented as current behaviour?
- What does the change imply for users that no page says yet? (If health events name a source by
  its id, renaming a source breaks the cells that read it.) Agents miss these most often.

## Integrate, don't append

- Does each changed statement follow from the code change? Statements changed for style alone
  belong in a separate pull request.
- Is each fact stated once in its section? A new sentence that repeats or qualifies an existing
  one should have been merged into it, and a rewritten statement must keep every fact that is
  still true.
- Does new text follow the Writing style guide (spelling, lexicon terms and their capitals,
  punctuation) and the page's layout (`style.md`): option format, the fixed `-v`/`-h` text?

## Words and mechanics

- Terms as in the guide's lexicon (section 13), capitalised in their defined sense.
- No hype or minimisers ("simply", "easy", "just" meaning "merely").
- Commands, flags, and values in code format; `bash` blocks without `$`; descriptive link text;
  relative links.
- No internal labels, private repository names, internal hosts, or working notes (`TODO`, `TBD`,
  `FIXME`).
