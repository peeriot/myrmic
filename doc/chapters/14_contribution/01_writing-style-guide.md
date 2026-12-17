---
title: Writing style guide
description: How Peeriot writes about Myrmic, for the book, the CLI and API documentation, messages the software prints, and contributions.
sidebar_label: Writing style guide
---

# Writing style guide

This is the single reference for how Peeriot writes. It covers everything a user, an integrator, a
contributor, or a colleague reads: this book, API and CLI documentation, messages the software
prints, Edgevance screens, security documents for integrators, release notes, READMEs, commit
messages, pull requests, and internal records. Each rule gives its reason, because a rule without
one gets ignored or argued about.

Section 20 records the decisions behind the guide's main choices. How a pull request keeps the book
in step with the code is described in
[Keeping the docs in step with the code](../14_contribution.md#keeping-the-docs-in-step-with-the-code).

## 1. Scope and precedence

| Text | Where it lives | Main readers |
| --- | --- | --- |
| The Myrmic book | `doc/chapters/` in this repository, published at book.myrmic.dev | Developers, evaluators, AI coding assistants |
| API reference | Rustdoc comments in the SDK, published at docs.myrmic.dev | Developers |
| CLI help and reference | Clap definitions in `swarm/myrmic-cli` | Developers, operators |
| Messages the software prints | CLI output and errors, error types, log messages | Developers, operators |
| Edgevance screens | The Edgevance Studio interface | Operators, customers |
| Integrator security documents | Peeriot's security documentation for integrators | Integrators, auditors |
| Release notes, READMEs | The repositories and release pages | Everyone above |
| Commits, pull requests, issues | GitHub | Contributors, reviewers |
| Internal records | ADRs, design spaces, briefs, posts | Colleagues |

Where a template exists (for example Peeriot's templates for design records and integrator
documents), the template decides the structure and this guide decides the prose.

Where this guide and an older page disagree, this guide wins. New and changed text follows this
guide from the start. Older text is converted in changes of its own, a chapter at a time, so that a
pull request that documents a code change stays small enough to review.

Text has two kinds of reader. A person skims a rendered page for an answer. An AI assistant reads the
raw markdown, quotes the first paragraph, and matches the user's words against the page's words. Most
rules here serve both. Where they differ, the rule says so.

## 2. Principles

These six apply to everything. The rest of the guide applies them.

1. **The reader's question comes first.** Write for one reader with one question, and answer it. A
   page that tries to serve every reader serves none.
2. **The plain answer comes first.** The first paragraph says what the thing is and how to use it.
   Detail follows. The first paragraph is what a skimming reader takes away and what an agent quotes.
3. **Say only what is confirmed.** Every claim about the software is checked against the code or a
   test. If something is not known, leave it out and say the page is partial. A wrong page is worse
   than a missing one, because the reader acts on it.
4. **One word per thing.** Each concept has one name, used everywhere, listed in the lexicon
   (section 13). A reader assumes two words mean two things.
5. **One home per fact.** A limit, a default, or a guarantee is stated on one page; every other page
   links to it. A copied fact gets updated in one place and not the other.
6. **Write so it can be checked.** A step names its visible result; a claim names the version it was
   verified in. Text that can be checked stays true, because someone notices when it stops being true.

## 3. Voice and tone

- Address the reader as "you". In the book, refer to the project as "Myrmic", not "we": the reader
  cares what the software does, not who wrote it. Release notes and posts may use "we".
- Use active voice and the present tense. "The Node stores the State", not "The State will be stored
  by the Node". Active voice names who does what; the present tense describes how the software works
  now.
- Be direct and calm. No hype, no marketing language, no exclamation marks. A developer reading the
  docs is deciding whether to trust the software, and enthusiasm reads as a sales pitch.
- Do not tell the reader something is simple, easy, or obvious. If it is, they will see that; if it is
  not for them, the word tells them they are slow.
- Be explicit. When "this" or "it" could point to two things, repeat the noun.
- Prefer clarity over completeness, and one clear way over several options. Mention alternatives only
  when the reader needs to choose.

## 4. Words

### Plain words

<!-- vale off -->

Use the short common word: "use" not "utilise", "start" not "initiate", "help" not "facilitate",
"about" not "approximately", "so" not "therefore", "show" not "demonstrate". Many readers are not
native English speakers, and many read through a translation tool.

<!-- vale on -->

### Words to avoid

<!-- vale off -->

| Avoid | Why | Instead |
| --- | --- | --- |
| simply, just, easy, easily, obviously, of course | Condescending when it is not easy for the reader | Leave the word out |
| please | Instructions are not favours; it adds length | "Run..." |
| e.g., i.e., etc., viz. | Often misread; poorly handled by translation tools | "for example", "that is", or finish the list |
| blazing, seamless, powerful, cutting-edge, world-class | Marketing; claims nothing checkable | State the measured property |
| robust, leverage, utilise, delve, streamline, harness | Inflated words; also typical of machine-written text | A plain word, or a specific claim |
| whitelist, blacklist, master/slave (for components), sanity check, dummy | Exclusionary or vague | allowlist, denylist, primary/replica, quick check, placeholder |

<!-- vale on -->

"Master" as the name of a git branch is a name, not a description, and stays where it is the
branch's actual name.

### Abbreviations

Spell a term out on first use on each page, with the abbreviation in brackets: "Stable Resource Name
(SRN)". Do not abbreviate what you mention only once. Do not invent abbreviations.

### Inclusive language

Use gender-neutral language: "they" for a person whose gender is unknown, "the operator" not "he".
Do not use idioms that only work in one culture. Do not name individual people in product
documentation; name the role.

### Names

<!-- vale off -->

| Name | What it is | Notes |
| --- | --- | --- |
| Peeriot | The company | Not "PeerIoT" or "peeriot" in prose |
| Myrmic | The open-source runtime for distributed edge applications | Always capitalised in prose; `myrmic` in code and commands |
| Edgevance, Edgevance Studio | The commercial product and its interface | |
| Wasm, WebAssembly | The binary format Cells are built in | "WebAssembly" on first use on a page, "Wasm" after; not "WASM". `wasm` only as a file extension or identifier |
| Rust, Zenoh, MQTT, ESP32-C6 | Third-party names | Spell them as their owners do |

<!-- vale on -->

## 5. Spelling, grammar, and punctuation

### Spelling

Use British English spelling, with -ise endings: behaviour, colour, organisation, initialise,
analyse, cancelled, modelling, labelled, catalogue, judgement, centre, defence, licence (noun) and
license (verb), practice (noun) and practise (verb). Words with no separate British form, such as
"program" for software and "disk", stay as they are. Code, identifiers, file names, and quoted output
keep their own spelling, even where it is American: a function called `initialize` keeps its name.

The reason: our readers are global, and most English-speaking countries outside North America
(Australia, New Zealand, India, Singapore, South Africa, Ireland, and the UK) spell closer to British
than to American. The -ise endings are what those countries use in practice. Any single standard is
better than the current mix.

### Grammar

- Use the serial comma: "Commands, Events, and Command Responses". It removes ambiguity in lists
  of technical terms.
- Avoid contractions in product documentation ("do not", "cannot"). They are harder for non-native
  readers and translation tools. Contractions are fine in posts and release notes.
- Keep sentences short. One idea per sentence; split a sentence that needs a second "which".
- Use "that" for a restriction and "which" (after a comma) for an aside.

### Punctuation

- Dashes: do not use em dashes or en dashes. Use a comma, a colon, brackets, or two sentences.
  For a range, write "1 to 28" or "10 to 20 seconds". A hyphen joins compound words only
  ("best-effort delivery", "read-only").
- Arrows: do not use arrows (`→`) in prose. A flow of more than two steps is a diagram (section
  10); a flow of two is a sentence.
- Quotation marks: use straight quotes. Put punctuation outside the quotation marks unless it is
  part of what is quoted, so a quoted command or value is never altered.
- Colons: use a colon to introduce a list or an explanation. Do not capitalise the word after it
  unless it starts a full sentence that stands alone.
- Full stops: headings, titles, table headers, and buttons take none. List items that are full
  sentences take one; fragments do not. Keep one style within a list.
- Exclamation marks: none, except in code.
- Typed characters only: no typographic symbols people do not type (arrows, curly quotes,
  ellipsis characters, non-breaking tricks). They break search, copy-and-paste, and agents.

## 6. Capitalisation

- **Headings and titles** use sentence case: "Deploy an application", not "Deploy An Application".
  Proper nouns keep their capitals.
- **Defined terms.** A term defined in the lexicon (section 13) is capitalised when it is used in its
  defined sense: Cell, Node, Swarm, Mailbox, Handler, Command, Event, Message, State, Application,
  Capability. "A node" can be anything on a network; "a Node" is a Myrmic Node. The capital tells the
  reader, and an agent, that the word carries the lexicon meaning. In code, commands, and printed
  output, use the case the software uses.
- **Interface labels** are written exactly as the interface shows them, so the reader can match the
  page to the screen.
- **After a colon**, lowercase unless a full sentence follows.

## 7. Numbers, units, dates, and versions

- **Numbers.** Write numerals for all quantities and measurements ("3 Nodes", "45 seconds"). Spell out
  a number only at the start of a sentence, or rewrite the sentence. Use commas for thousands
  ("1,390").
- **Units.** In prose, put a space between the number and the unit and use SI symbols: "45 s",
  "500 ms", "3 MB". Use binary units (KiB, MiB) when the software counts in them. In configuration and
  code, write values exactly as the parser accepts them, in code format: `retention: 500ms`.
- **Dates.** Use ISO 8601 in technical text, tables, and file names: 2026-12-09. In running prose, write
  "9 December 2026": day, month, year with no commas, which no reader can misread. Never write
  numeric dates such as 12/09/2026.
- **Times.** Use the 24-hour clock with a time zone: 17:00 CET, 16:00 UTC.
- **Durations and windows.** State them in full: "the last 30 days", "1 to 28 November". Never an
  abbreviation such as MTD or "30d" in prose.
- **Versions.** Write "Myrmic 0.5.0" or "version 0.5.0", without a leading "v" in prose. A claim that
  depends on a version names it (section 12).
- **Percentages.** Write "6%". Give the count a percentage is based on when it is not obvious.

## 8. Code, commands, and configuration

### Inline code

Put these in code format: commands, flags, file names, paths, configuration keys and values,
identifiers, types, functions, crate names, environment variables, status values the software
prints, and literal input. Do not use code format for emphasis or for product names in prose
("Myrmic", not `myrmic`, unless you mean the command).

### Code blocks

- Every code block names its language: `rust`, `bash`, `yaml`, `toml`, `json`, `text`. It drives
  highlighting, and it tells an agent what it is reading.
- Shell blocks show the command without a prompt (`myrmic runtimes list`, not `$ myrmic runtimes
  list`), so it can be copied and run. Show output in a separate `text` block, introduced by a
  sentence.
- Examples are complete and run as written. A Rust example compiles; a command works on a fresh
  install in the stated environment. A runnable example gets a technical review before it merges.
  Where possible, examples are tested (doctests, tutorial checks in CI).
- Placeholders are lowercase in angle brackets, `<name>`, and the sentence before the block says
  what to substitute. CLI synopses keep the form clap prints (`[OPTIONS] [PATH]`).
- Name the file a configuration block belongs in, in the sentence before it.
- Keep lines short enough to read without scrolling sideways. Break long commands with `\`.

### Commands in prose

Write the full command the reader types: "run `myrmic runtimes list`", not "list the runtimes".
Name the command group when you refer to a family: "the `myrmic cells` commands".

## 9. Links and references

- Link text says where the link goes: "see [Tracked delivery](...)", not "click [here](...)". Screen
  readers list links out of context, and agents use the link text to decide whether to follow it.
- In the book, link to other pages with relative links to the markdown source
  (`../06_concepts.md`), so the links work in the repository, the published site, and the plain-text
  copies.
- Link to the home of a fact rather than restating it (principle 5). Link to the generated reference
  rather than copying from it.
- Link only to public, stable targets. Never link to a private repository, an internal host, an
  internal tracker or a personal drive in public text.
- Link the first mention of a defined term on a page to its lexicon entry when the reader may not
  know it. Do not link every mention.
- Use plain markdown links. Wiki-style links (`[[page]]`) render only in some editors.

## 10. Page structure

### One question per page

A page answers one thing a reader wants to know or do, named the way they would ask for it. Things
a reader asks about in one sitting can share a page. When two things answer different questions,
they get different pages, so someone helping a user can link to the answer rather than to a section
of it.

### Order

1. The title says what the page answers.
2. The first paragraph gives the plain answer: what this is and how to use it.
3. The body gives the detail: conditions, limits, configuration, failure behaviour, edge cases.
4. The end links to the reference and to related pages.

Someone who only needs the plain answer should not have to scroll.

### Frontmatter

Every book page starts with frontmatter that has at least a `title` and a one-sentence
`description`. The description is written for a reader deciding whether this is the right page,
because search results and agent indexes show it.

Reference, concept, and architecture pages also list the source files they document in `covers:`,
and may mark themselves `status: partial` with the reason. See
[Keeping the docs in step with the code](../14_contribution.md#keeping-the-docs-in-step-with-the-code).

### Headings

- One H1 per page: the title. Sections use H2, subsections H3. Do not go deeper; split the page.
- Headings are sentence case, with no full stop.
- A heading names its content. Task headings start with a verb ("Deploy an application"); concept
  headings are nouns ("Tracked delivery").

### Paragraphs and lists

- Keep paragraphs short: one idea each.
- Use a numbered list for steps that happen in order, and a bulleted list for items in no order.
- Do not nest lists more than one level. A list that needs a second level becomes sections.
- Do not open every bullet with a bold keyword. Use bold for a term being defined, sparingly.
- A list written as prose ("The first... The second... The third...") becomes a real list.

### Steps

Each step is one action, and it says what the reader should see when it worked: "Run `myrmic
runtimes list`; the runtime shows as `running`." A reader can check their progress against it, and a
test can assert it. A step with no visible result is a claim nobody can check.

### Tables

Use a table to compare items across the same attributes. Every table has a header row. Keep cells
short; a cell that needs a paragraph means the content should not be a table.

### Notes and warnings

Use a blockquote starting with a bold label ("> **Note:**", "> **Warning:**") for something the reader
must not miss. Use them rarely: a page full of warnings has none. Do not use site-specific
admonition syntax, because it does not survive in the plain-text copy an agent reads.

### Diagrams and images

- Draw diagrams as text, in Graphviz (already used for the signal-layer diagrams). A text diagram
  stays true as long as the flow does, shows up in a diff, and can be read by an agent.
- Where a diagram is kept in a drawing tool, the page also describes it fully in text.
- Do not use screenshots of a terminal; show the output as text. Use screenshots of Edgevance only
  where text cannot do the job, and note the version they show.
- Every image has alt text that says what the image shows, not that it is an image.

### Plain markdown

Write plain markdown (CommonMark): headings, lists, tables, links, code, blockquotes. Avoid anything
that renders only on the site, so the plain-text copy is as complete as the HTML. The book's overview
page uses MDX for its navigation cards; every other page stays plain markdown.

## 11. Page types

The book has four kinds of page. Each owes the reader something different.

### Tutorial

Takes a newcomer from nothing to a working result.

- States at the start what the reader will build, what they need, and roughly what it involves.
- Every step works as written and shows its visible result.
- Explains only what the reader needs to continue, and links to concepts for the rest.
- Ends with what was built and where to go next.

### Guide

Answers one task for a reader who knows the basics.

- The title is the task: "Back up a database".
- Starts with the shortest path to done, then the variations.
- States prerequisites (permissions, versions, configuration) before the first step.

### Concept

Explains how something works and why.

- Describes behaviour Myrmic has today. Anything planned is marked as planned and links to the
  Roadmap.
- Promises nothing that is not verified (section 12). Behaviour guarantees live on the Guarantees page
  and concept pages link to them.
- Uses a diagram where a flow or structure is involved.

### Reference

Lists every option, field, or command, completely.

- Is generated from source wherever possible: the CLI reference from the clap definitions, the API
  reference from rustdoc, the signal-layer reference from module descriptors, the host interface from
  the SDK. A generated page carries a banner and is never edited by hand; fix the source.
- Hand-written reference follows the same layout for every entry: name, synopsis, description,
  options, examples.
- Is complete rather than readable. Explanation belongs in guides and concepts.

### Two special pages

- **Guarantees** states what Myrmic promises today and what is coming, topic by topic. It is the
  home of every behaviour guarantee. Every "today" entry is verified (section 12).
- **Roadmap** describes direction without dates. A public date is a promise the reader plans around.

## 12. Claims, guarantees, and security

### Confirmed claims only

Every statement about how the software behaves is checked against the code or a test before it is
published. If part of a topic is not yet known, publish only what is grounded and mark the page as
partial (in its frontmatter, `status: partial`), or do not publish it. Never publish a guess, a
placeholder such as `TBD`, or a note to yourself; open an issue for the gap instead.

### Version-stamped claims

A claim about measured behaviour names the version it was measured in: "In 0.5.0, commands sent
during a 45-second partition were delivered exactly once after it healed." The reader can then judge
whether it still applies.

### Today and coming

Keep what works now apart from what is planned. A sentence about future behaviour says so plainly
("planned", "coming") and never uses the present tense. Do not attach dates to future behaviour in
public text.

### Security writing

- State what a security mechanism does and what it does not do. The limits matter as much as the
  protection.
- Do not call the software "secure", "hardened", or "production-ready" without saying against what,
  as verified how, in which version.
- Do not publish details of an unfixed vulnerability. Follow the vulnerability disclosure process.
- Integrator security documents describe the product as shipped and name the version they apply to.

### What never appears in public text

<!-- vale off -->

- Names of private repositories, internal hosts, internal trackers, and internal channels.
- Internal requirement, specification, or design labels (such as `SR-9` or `FEAT-2026-...`); state the
  property instead. The reader cannot look the label up. CI rejects these in this repository.
- Customer names, unless the customer has agreed in writing.
- Names of individual colleagues in product documentation.
- Working notes: `TODO`, `FIXME`, `TBD`, `XXX`, placeholder text.

<!-- vale on -->

## 13. Lexicon

The lexicon fixes which word names which thing, across the book, the API docs, the CLI, and Edgevance.
The [Glossary](../12_glossary.md) gives longer definitions of the same terms; where the two disagree,
the Glossary is corrected. When a word here and a word on a page disagree, the page changes.

### Core terms

<!-- vale off -->

| Use | Do not use | Meaning |
| --- | --- | --- |
| Cell | actor, service, microservice | A message-driven, stateful Wasm module: the smallest unit of compute, state, and identity |
| Cell Class | template, type | The blueprint, tied to a Wasm binary, from which Cells are instantiated |
| Cell Instance | replica, copy | A running Cell created from a Cell Class, with its own SRI and State |
| Node | device, host, instance | A device or operating-system process running Myrmic. A device can run a Node; it is not one |
| Swarm | cluster, mesh, network | The set of Nodes that can reach each other. "Network" is the transport underneath |
| Message | packet, payload (for the whole message) | The unit of communication between Cells: a Command, an Event, or a Command Response |
| Command | request, call, RPC | A directed Message asking one specific Cell to do something. It may be rejected |
| Event | notification, broadcast | A Message recording a fact that already happened, observable by many Cells |
| Command Response | reply, answer | The reply to a Command, carrying a result, a failure, or an acknowledgement |
| Mailbox | queue, inbox | The per-Cell queue of inbound Messages |
| Handler | callback, listener | A function in a Cell that runs in response to an initialisation, a Command, an Event, or a timer |
| State | data, storage (for a Cell's own data) | The private, persistent data a Cell owns |
| store (key-value store, table store, time-series store, semantic store, blob store) | database (for these) | The storage interfaces a Cell uses. Not capitalised: they are kinds, not one thing |
| Application | app, application suite | A named group of Cells deployed and torn down together |
| application specification | app spec, manifest | The YAML file that declares an Application |
| bundle | package, archive | The built `.nest` file that deploys an Application without building |
| Capability | feature, service (for this) | A function or resource a Node provides, such as hardware access. Reserved for this meaning |
| SRN | name, address | Stable Resource Name: the readable name given to a Cell |
| SRI | ID, address | Stable Resource Identifier: the identity used to address a Cell, derived from its SRN |
| Data Layer | database layer, persistence layer | The shared persistence layer behind State and Mailboxes |
| Self-Organisation Layer (SOL) | control plane, orchestrator | Discovery, placement, routing, health, and failover across Nodes |
| signal layer | I/O layer, hardware layer | The part of Myrmic that reads from and drives hardware through pipelines of drivers and steps |
| module | plugin, extension | A signal-layer driver or step. Also the Wasm module a Cell is built from; say which when both could apply |

<!-- vale on -->

### Words that differ by meaning

Some pairs look interchangeable and are not. Using the wrong one tells the reader the wrong behaviour.

| Word | Means | Not the same as |
| --- | --- | --- |
| fails | A Handler returns an error. The Command is redelivered | crashes |
| crashes | A Handler traps or panics. The Cell's incarnation ends and its restart policy decides what follows | fails |
| tracked delivery | A Message pursued until it reaches the destination Cell's Mailbox | best-effort delivery |
| best-effort delivery | A Message tried once, which may never arrive, without notifying the sender | tracked delivery |
| Command | Directed at one Cell, may be rejected | Event |
| Event | A fact already true, observed by any number of Cells | Command |
| durable | Survives a restart of the process on the same Node | replicated |
| replicated | Held on more than one Node | durable |

### Runtime

"Runtime" has three meanings in our material, so in prose it is restricted:

- in the one-line description of Myrmic ("a runtime for distributed edge applications");
- in the names of the `myrmic runtimes` commands, as the CLI prints them;
- as "Wasm runtime", meaning the engine that executes Cells.

Everywhere else, a running instance of Myrmic is a Node.

### Adding or changing a term

A new concept gets a lexicon entry before it appears in public text: the word to use, the words not
to use, its meaning, and the date it was decided. An entry is a product decision, made by
Peeriot's product team, and the date lets people see when a word changed. A changed term is changed
everywhere, including the software's output.

## 14. Text the software shows

The book quotes the software's messages exactly, so a reader holding an error can find the page that
explains it. Messages therefore follow fixed shapes, and use lexicon words.

### CLI help text

- The first line of a command's or flag's doc comment is its short help. It starts with a verb in the
  imperative and says what the command does: "Deploy Cells, Applications, or bridges to the Swarm."
- The longer description says what the command does in the reader's terms, what each form of the
  argument means, and what happens on failure.
- The CLI reference is generated from this text, so it is written to the same standard as the book.

### CLI messages

| Kind | Shape | Example of the shape |
| --- | --- | --- |
| Error | What went wrong, naming the thing, then how to fix it | Runtime "edge-1" is not running. Start it with `myrmic runtimes start edge-1`. |
| Warning | What may go wrong, and what to do about it | The bundle was built by an older myrmic. Rebuild it with `myrmic build`. |
| Empty result | What would appear here, then one action | No runtimes found. Start one with `myrmic runtimes start`. |
| Success | What changed, in the past tense, naming the thing | Deployed Application "greenhouse" (4 Cells). |
| Nothing happened | Say so first | Nothing was deployed. |
| Destructive confirmation | What happens, and whether it can be undone | This deletes the Cell's State on every Node. It cannot be undone. |
| Status | One word, always the same word, defined on the command's reference page | `running`, `stale`, `unreadable` |

The examples show the shape, not current output. Messages are full sentences and address the reader
as "you" when they address anyone.

### Error types

Error types follow the Rust convention: the `Display` text is a lowercase phrase with no trailing
full stop ("connection to the router closed"), because it is composed into chains such as
"failed to deploy: connection to the router closed". The CLI turns the chain into a message of the
shape above.

### Log messages

- Start with a lowercase verb or noun phrase, with no trailing full stop.
- Name the subject by its identifier: the SRN, the Node name, the file path.
- Put variable values in fields, not only in the text, so logs can be filtered.
- Use the log level for severity; do not write "ERROR:" into the text.

### Edgevance screens

- Labels and headings use sentence case, written in full. Where a design shows capitals, the
  capitals come from styling, so screen readers, copy-and-paste, and translation get the real words.
- A button says what it does, with its object: "Deploy Application", "Delete Cell". Not "OK",
  "Submit" or a bare "Confirm".
- A status is a word; colour or an icon supports it and never replaces it.
- An error says what went wrong and how to fix it. An empty view says what will appear and offers one
  action; a view that failed to load says so and offers a retry, and never shows zero.
- A figure names what it counts and the time window, with its unit next to it.
- A destructive confirmation says what happens, who is affected, and whether it can be undone.

## 15. Code documentation

Rustdoc comments become the API reference, and the SDK is what users code against, so its comments
are public documentation.

- Every public item has a doc comment. The first line is one sentence summarising what the item does,
  starting with a verb in the third person: "Sends a Command to the Cell with the given SRI."
- Then detail, in this order where it applies: behaviour, `# Errors` (each error and when it
  occurs), `# Panics`, `# Safety` (for `unsafe`), `# Examples`.
- Examples are doctests that compile and run. An example that cannot run is marked and says why.
- Link to other items with intra-doc links (`[`Metadata`]`), so links are checked when the docs
  build.
- Each crate has crate-level documentation saying what the crate is for and where to start.
- Internal comments explain why, not what. They follow the spelling and punctuation rules, and they
  never contain internal labels, because the repository is public.

## 16. Other kinds of writing

### READMEs

A README says what the thing is, who it is for, how to start, and where the full documentation
is, in that order. It links to the book instead of copying from it.

### Release notes

- Start with what the reader must do: breaking changes first, each with its migration steps.
- Then new features, then fixes. Describe each in terms of what the user can now do or no longer
  hits, not in terms of internal changes.
- Link each item to the book page that documents it, and to public issues only.
- Name the version and the release date.

### Commit messages

- The subject is imperative and says what the commit does: "Fix mailbox retry on reconnect". No full
  stop, about 50 characters, at most 72.
- The body, after a blank line, says why: the problem, and anything a reviewer or a future reader
  needs to know.

### Pull requests

- The title follows the commit subject rules.
- The description says what changed for users, why, and how it was tested.
- It names the book pages the change updates, or says in one line why no documentation change is
  needed: `Docs: none (internal refactor, no behaviour change)`.

### Issues

- The title states the problem or the request, not the solution.
- A bug report gives the version, the steps to reproduce, what happened, and what was expected.

### Integrator security documents

Security documents for integrators follow their templates for structure and this guide for prose. Before they go
to integrators, they use plain markdown links and contain nothing from section 12's list of what never
appears in public text.

### Internal records

ADRs, design spaces, feature briefs, and other process artifacts follow their templates. Stakeholder
requirement wording is preserved verbatim. Otherwise this guide applies: plain answer first, one word
per thing, only confirmed claims, decisions stated as decisions with their date and their owner.

### Posts and messages to colleagues

Put the point or the request in the first line. Say what you need, from whom, by when. Write the
substance in the message rather than asking for a call, so there is a record.

## 17. Writing with an AI agent

Much of our text is drafted with an AI agent. The rules are the same; the author is responsible
for every word, whoever drafted it.

### Before the draft

Point the agent at this guide and the lexicon. In this repository, the `docs-in-step` and
`docs-proofread` skills for Claude Code (in `.claude/skills/`) apply this guide, so an agent that
uses them writes and checks to it.

### Checking the draft

- Check every claim against the code or a test, as with any draft. Agents state wrong things
  confidently.
- Check every term against the lexicon. Agents vary words for style; we do not.
- Then remove machine-writing habits (below). This runs after the page is accurate and before review.

### Machine-writing habits

<!-- vale off -->

Agent drafts carry recognisable habits, and readers trust a page less when they notice them. Remove
these.

| Family | Habits |
| --- | --- |
| Word choice | delve, leverage, utilise, robust (outside its technical sense), streamline, harness, seamless; grand nouns such as landscape, tapestry, ecosystem, paradigm; "serves as" or "stands as" for "is"; adverbs that add weight without meaning: fundamentally, deeply, truly |
| Sentence shapes | "It's not X, it's Y"; "Not X. Not Y. Just Z."; "The result? ..."; several sentences in a row with the same opening; groups of three stacked on groups of three; openers such as "It's worth noting", "Importantly", "Interestingly"; tacked-on significance ("highlighting its importance"); "from X to Y" where X and Y are not on a real scale |
| Paragraphs | Strings of one-line paragraphs for effect; lists written as prose |
| Tone | "Here's the thing"; "Think of it as..."; "Imagine a world where..."; "Let's break this down"; telling the reader something is clear instead of showing it; claims beyond the evidence; unnamed experts; invented concept names presented as established terms |
| Formatting | Dashes; a bold keyword opening every bullet; arrows and other characters people do not type; headings on every short section |
| Composition | A summary at the start, middle, and end; one point restated several ways; one metaphor stretched over the whole text; "In summary"; "Despite these challenges..." paragraphs that dismiss the challenges |

<!-- vale on -->

### How to rewrite

- Rewrite from the ideas, not the sentences. Swapping words keeps the same shape. Find the point and
  write it the way someone who knows the subject would explain it to this reader.
- Vary sentence and paragraph length. Prefer a concrete specific to an abstract claim.
- Expect the result to be shorter.
- Keep every fact, figure, citation, and technical term. The rewrite changes voice, not content.
- If the text is mostly clean, fix the few habits and stop. Over-editing clean text creates new
  problems.

## 18. Review checklist

For authors before asking for review, and for reviewers, human or bot.

**Accuracy**
- Is every claim checked against the code or a test, and version-stamped where it is a measurement?
- Is anything unconfirmed, planned, or guessed presented as current behaviour?
- Did a user-facing change update its page, or say why not?

**Structure**
- Does the page answer one question, with the plain answer in the first paragraph?
- Does every step say what the reader should see?
- Is each fact stated once, with links elsewhere?
- Is reference material generated or linked rather than copied?

**Words**
<!-- vale off -->

- Is every term used in its lexicon sense, with the lexicon's capitalisation?
- Are there banned words, hype, or "simply" and its relatives?
- Does it read as written by a person who knows the subject?

<!-- vale on -->

**Mechanics**
- British spelling, sentence-case headings, no em dashes or arrows, serial comma?
- Code formatted, code blocks labelled, examples runnable, placeholders explained?
- Links descriptive, relative within the book, public only?
- Nothing from the list of what never appears in public text?

## 19. How the rules are enforced

Rules a script can check are checked when a pull request is opened, so they do not depend on memory.
Everything else is checked in review against section 18. Until a check exists, the reviewer applies
the rule. Run the same checks on your branch with `doc/tools/docs-check`; `doc/tools/README.md`
describes each one.

| Rule | How it is enforced |
| --- | --- |
| A code change updates the pages that cover it, or says why not | CI, blocking (docs coverage) |
| Generated reference matches its source | CI, blocking (Signal Layer pages, host interface) |
| No internal labels in public text | CI, blocking (`spec-labels`) |
| No spelling mistakes | CI, blocking (typos) |
| Inclusive words (allowlist, denylist, quick check) | CI, blocking (Vale `Myrmic.Inclusive`) |
| British spelling outside code | CI, reported (Vale `Myrmic.Spelling`) |
| No em dashes, en dashes, or arrows in prose | CI, reported (Vale `Myrmic.Dashes`, `Myrmic.Arrows`) |
| No working notes (`TODO`, `FIXME`, `TBD`, `XXX`, placeholder text) | CI, reported (Vale `Myrmic.WorkingNotes`) |
| No hype or filler words | CI, reported (Vale `Myrmic.Hype`, `Myrmic.Filler`) |
| Lexicon "do not use" forms | CI, reported, for a few forms (Vale `Myrmic.Lexicon`); review for the rest |
| No private repository names, internal hosts | Review |
| Frontmatter has `title` and `description` | Review |
| Everything else | Review, using section 18 |

"Blocking" fails the check. "Reported" prints the finding for the author and the reviewer to act on.

How the checks work:

<!-- vale off -->

- They look only at the lines a pull request adds, so existing text never blocks a change.
- The failure message is the fix: "'app spec': use 'application specification'", not "style
  violation".
- A legitimate exception (a third-party name, a quoted error from a dependency) is listed with a
  comment saying why.
- Words that are right in one sentence and wrong in the next ("fails") are left to review, because a
  noisy check gets worked around.

<!-- vale on -->

Today the checks scan the book. Rustdoc comments and CLI help text are checked in review.

## 20. Decisions

These choices were confirmed on 9 December 2026. The reason for each is in the section named.

<!-- vale off -->

| Decision | Decided | Section |
| --- | --- | --- |
| Spelling standard | British English, with -ise endings | 5 |
| Capitalising defined terms | Capitalise lexicon terms in their defined sense | 6 |
| Node or runtime | Node in prose; "runtime" only in the three restricted uses | 13 |
| Application naming | Application, application specification, bundle; not "application suite" or "app spec" | 13 |
| Date format | ISO 8601 in technical text; "9 December 2026" in prose | 7 |
| Owner of the lexicon | Peeriot's product team, with engineering raising new terms | 13 |
| Home of this guide | This page, in the Contributing chapter, with `CONTRIBUTING.md` linking to it | 1 |

<!-- vale on -->

A change to any of these is a change to this guide: a pull request to this page, approved by
Peeriot, and recorded here with its date.
