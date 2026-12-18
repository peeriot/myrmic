# Lexicon for the CLI reference

The lexicon is section 13 of the **Writing style guide**,
`doc/chapters/14_contribution/01_writing-style-guide.md`: which word names which thing, the words
not to use, and the pairs that differ by meaning ("fails" and "crashes", "durable" and
"replicated"). Read it there; it is not repeated here. Terms are capitalised in their defined sense
(Cell, Node, Swarm, Command, Event, Application). In code, commands, and printed output, use the
case the software uses.

This file adds only what is specific to the CLI pages.

## Older forms you will meet

The CLI pages were written before the guide. Counts are occurrences across the 33 CLI pages,
measured on 11 December 2026. Recognise these forms; do not copy them into new text (see `style.md`,
"Older text on these pages").

| On the page today | Count | In new text |
| --- | --- | --- |
| cell, cell class (lower case) | 215, 15 | Cell, Cell Class |
| node, swarm (lower case) | 68, 36 | Node, Swarm |
| runtime, runtime instance, for a running Myrmic process | 98, 10 | Node; keep "runtime" in the `myrmic runtimes` command names |
| handler (lower case) | 14 | Handler |
| application suite | 14 | Application |
| app spec, application spec | 7, 5 | application specification |
| wasm, in prose | 24 | WebAssembly on first use, then Wasm |
| Signal Layer (capitalised) | 13 | signal layer |

## Command names stay as the CLI prints them

`myrmic runtimes`, `myrmic database`, and `myrmic cells` are command names. In code format they keep
their words, even where the lexicon prefers another word in prose.

## Aliases

On the CLI pages, `delete` and `teardown` are aliases of the same operation. Do not describe them
as different.

## Status words the CLI prints

Quote these exactly, in code format, as the CLI prints them: `running`, `stale`, `unreadable`
(`runtimes list`); `wasm`, `bridge`, `N/A` (`cells status` kind column); `never`, `on-error`,
`always` (restart policies). A new status word gets defined on the page of the command that prints
it.
