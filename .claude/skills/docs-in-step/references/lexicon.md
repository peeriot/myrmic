# Lexicon for the CLI reference

The words the CLI pages use for Myrmic's concepts, and how they are written. Use one word per
thing: a reader assumes two words mean two things.

The book's Glossary (`doc/chapters/12_glossary.md`) defines the terms. The Glossary capitalises
them (Cell, Node, Swarm); the CLI pages write them in lower case. On CLI pages, **write them in
lower case**, matching the page. The draft *Peeriot writing style guide* wants the capitalised
form everywhere; that change belongs to a separate, whole-chapter edit (see `style.md`,
Divergences).

Counts are occurrences across the 33 CLI pages (singular and plural), measured on 11 December 2026. Capitalised forms are rare and mostly start a sentence.

## Core terms

| Write | On CLI pages | Do not write | Meaning |
| --- | --- | --- | --- |
| cell | lower case (215) | actor, service, microservice | A message-driven, stateful Wasm module; the smallest unit of compute, state, and identity |
| cell class | lower case (15) | template, type | The blueprint, tied to a Wasm binary, from which cells are created |
| cell instance | lower case | replica, copy | A running cell created from a cell class, with its own SRI and state |
| node | lower case (68) | device, host (for a Myrmic node) | A device or operating-system process running Myrmic |
| swarm | lower case (36) | cluster, mesh | The set of nodes that can reach each other. "Network" is the transport underneath |
| runtime, runtime instance | lower case (98, 10) | daemon, server | A Myrmic process started with `myrmic runtimes start`. The style guide wants "Node" in prose; the CLI command names keep "runtime" |
| command | lower case | request, call, RPC | A directed message to one cell; may be rejected |
| event | lower case | notification, broadcast | A message recording a fact that already happened |
| handler | lower case (14) | callback, listener | A function in a cell that runs for an init, a command, an event, or a timer |
| mailbox | lower case | queue, inbox | The per-cell queue of inbound messages |
| SRN | as is | name (when the SRN is meant) | Stable Resource Name, such as `application/worker` |
| SRI | as is | ID (alone), address | Stable Resource Identifier, a UUID derived from the SRN |
| Signal Layer | capitalised (13) | signal layer (on CLI pages), I/O layer | The part of Myrmic that reads and drives hardware through drivers and steps |
| bundle | lower case (13) | package, archive | The built `.nest` file |
| application suite | lower case (14) | | A group of cells deployed together. The style guide replaces it with "Application"; keep "application suite" on CLI pages until the chapter is converted |
| app spec | lower case (7) | manifest | The YAML file that declares an application suite. "application spec" also appears (5); keep the page's form |
| wasm | lower case in prose (24) | WASM | The binary format. The style guide wants "Wasm" (and "WebAssembly" on first use); keep "wasm" on CLI pages for now |
| store (key-value store, blob store) | lower case | database (for these) | The storage interfaces a cell uses. `myrmic database` is the command name and stays |

## Words that differ by meaning

Using the wrong one tells the reader the wrong behaviour.

| Word | Means | Not the same as |
| --- | --- | --- |
| fails | A handler returns an error; the command is redelivered | crashes |
| crashes | A handler traps or panics; the cell's incarnation ends and its restart policy decides | fails |
| command | Directed at one cell, may be rejected | event |
| event | A fact already true, seen by any number of cells | command |
| delete / teardown | On the CLI pages these are aliases of the same operation; do not describe them as different | |
| durable | Survives a restart of the process on the same node | replicated |
| replicated | Held on more than one node | durable |

## Status words the CLI prints

Quote these exactly, in code format, as the CLI prints them: `running`, `stale`, `unreadable`
(`runtimes list`); `wasm`, `bridge`, `N/A` (`cells status` kind column); `never`, `on-error`,
`always` (restart policies). A new status word gets defined on the page of the command that prints
it.

## Words to leave out

simply, easy, easily, obviously, of course, please, seamless, powerful, robust (outside its
technical sense), leverage, utilise/utilize, delve, streamline. "just" is fine when it means
"only" ("shows just those nodes"); leave it out when it minimises ("as easy as just uploading").
