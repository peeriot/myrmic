# Proofread checklist

What to look for in new or changed book text, most important first. The examples are real text
from pilot runs of the docs-in-step skill, with the edit a proofreader should ask for.

Check text the change added or rewrote, and the statements around it that it touches (section
0a). Untouched human-written text is the standard. Text the pull request's own author wrote by hand
counts as human-written: removing or moving it is at most a **consider**, unless it is wrong.

## 0. Removals

When the code change removes or renames something (a flag, key, command, alias, default, or
behaviour), search the book for the old name or value. Any mention left is a **must** finding:
the reader would try something that no longer exists. A removal should make pages shorter; do not
flag the shrinkage, and do not ask for text announcing the removal. A short note on a removed
input is right only where readers would plausibly still try it, and it says what to use instead.

## 0a. Integrated, not appended

Read the whole section around each change, not only the added lines. A new sentence or bullet
that repeats or qualifies an existing one (the same subject: the same command, option, request,
or value) is a **must**: give the merged statement that says it once. A pilot run left this in a
list of how the gateway API path works:

> **Written:** - a GET opens a stream, whose first message hands back a session token, and sets a
> cookie that ties the token to the browser
> [two unchanged bullets]
> - a GET that carries the token and cookie the same way stays on that session; any other GET opens a new one
>
> A browser's `EventSource` cannot set the header. When it reconnects by itself, it gets a new
> session, and replies sent to the old one are lost.
>
> **Ask for:** rewrite the first bullet: "a GET opens a stream on a new session: its first message
> hands back the session token, and it sets a cookie that ties the token to the browser. A GET with
> the token in `X-Gateway-Session` and the cookie re-attaches to its session instead", delete the
> added bullet, and start the paragraph "A browser's `EventSource` cannot set the header, so its
> automatic reconnect opens a new session". Three statements of one rule become one.

You may propose edits to existing text in two cases only: the code change made it wrong or
incomplete, or new text repeats it. For every statement rewritten this way, list the facts the old
version stated and check each one is still there or was removed by the code change; a lost fact is
a **must**.

## 1. The smallest correct edit

Measure an edit in facts, not lines. A code change usually changes one fact; the best doc change
updates the statement that holds that fact and stops. Flag a change that rewrites statements the
code change did not make wrong or incomplete, even when the rewrite is accurate: it costs the
reviewer time, loses the author's voice, and grows the page. Updating a statement the change made
incomplete is not a rewrite; appending a correction next to it is the error (section 0a).

> **Written:** For advanced usage, specifies the location of the runtime PID file. An existing file
> is used as the PID file directly. Any other path is taken as a directory holding `<NAME>.pid`,
> and is created if it does not exist.
>
> Defaults to `$XDG_RUNTIME_DIR/myrmic/` when that directory exists, otherwise
> `<tempdir>/myrmic-<user>/`. When `$XDG_RUNTIME_DIR` is set but is not a directory, the command
> says so and names the directory it uses instead.
>
> **Ask for:** keep the human-written first paragraph as it was, and change only "when set" to
> "when that directory exists". Drop the last sentence: it describes a message the reader sees
> anyway. (68 words, down to about 40.)

## 2. Only what the reader acts on

Keep a fact if the reader would do something differently because of it: choose a value, expect an
error, avoid data loss. Cut facts that only explain how the code gets there.

Cut, typically:

- Case-by-case lists of which inputs a rule applies to, when one rule covers them.
- Retry intervals, log messages, internal timers, and orderings the reader cannot change.
- Reasons that belong to the implementation ("because the orchestrator ...").

> **Written:** The deploy request waits `15s` by default, or `5m` when the deployment includes a
> cell class built for an embedded platform, because a first deployment to a board transfers the
> module into its flash. This covers a crate or workspace built with an embedded `--platform`, an
> app spec class with an embedded `platforms` entry, and a `.nest` bundle that carries an
> AOT-compiled artifact; a `.wasm` binary keeps `15s`.
>
> **Ask for:** Defaults to `15s`, or `5m` when the deployment includes a cell built for an embedded
> board, since the first deploy copies the module into the board's flash.

> **Written:** If the broker cannot be reached or the connection drops, the bridge keeps retrying,
> waiting 1 second after the first failure and doubling the wait after each further one, up to 30
> seconds. Each failed attempt is logged as a warning. Once reconnected into a fresh broker
> session, the bridge subscribes to its ingress topics again, and drops any egress messages still
> queued from before the outage, logging how many.
>
> **Ask for:** If the broker connection drops, the bridge reconnects by itself, waiting up to 30
> seconds between attempts, and subscribes to its ingress topics again. Egress messages queued
> during the outage are dropped.
>
> (The dropped messages stay: a reader must know about them. The backoff steps and the logging go.)

## 2a. What not to cut

The target is the level of detail people chose for the human-written pages, not the minimum. A
test against a merge with human-written docs showed a proofreader cutting four facts the authors
had written on purpose. Keep a fact that **saves the reader a surprise**, even if it reads as
detail:

- **An input that is refused and that someone would plausibly try**, with the hint the software
  gives. The authors wrote: "no other key is accepted: in particular `cell:` is rejected with a
  hint to use `build:`."
- **A matching rule that differs from what a reader would guess.** The authors kept the full MQTT
  wildcard rules: "`#` matches the rest, including nothing (`site/#` receives `site` as well as
  `site/x/y`). Topics starting with `$` only match a filter whose first level is spelled out."
- **A reason that tells the reader what to do.** "A bundle built by an older `myrmic` carries no
  instance settings and is refused; rebuild it with `myrmic build`." The reason explains why
  rebuilding fixes it.
- **What an output contains when the reader will rely on it.** "The bundle carries the wasm and any
  AOT artifact of every class."

When you are unsure whether a fact is a surprise-saver or detail, look at the human-written text
on the same page and the pages it links to: if they explain similar things at a similar depth,
leave it. Make such a cut a **consider**, never a **must** or **should**.

## 3. Internal detail leaking in

The reader uses the CLI, the SDK, and configuration files. They do not read the source. Flag:

- Source paths (`swarm/...`, `src/...`), file names ending in `.rs`, crate names (`sorg-client`,
  `swarm-gateway`), module paths with `::` (except public SDK items on SDK pages).
- Internal constants and functions (`DEFAULT_QUERY_DURATION`, `apply_swarm_locator()`).
- Internal components by their code name ("the orchestrator's event loop", "the sorg").
  Use the book's term: the Self-Organization Layer, the runtime, the gateway.
- Issue numbers, pull requests, branch names, commit hashes.

## 4. Changelog language in reference text

A page describes how Myrmic works today. It is not a release note. Flag "now", "no longer",
"used to", "previously", "newly", "was changed", "this branch". Rewrite in the present tense, as if
it had always been so: "a `.nest` built by an older myrmic is now refused" becomes "a `.nest` built
by an older myrmic is refused". (Tutorials may use "now" for the next step: "Now run ...". That is
fine.)

## 5. A reader new to Myrmic

Read the new text as a developer who has done the quickstart and knows Rust and a terminal, but
has not read the architecture chapters. Flag:

- A Myrmic term used before it is introduced on the page and not linked (SRI, AOT, node lease,
  scope, mount). Link the first use to its page or the Glossary, or say it plainly.
- A sentence that needs the reader to hold three conditions at once. Split it, or keep the common
  case and link the rest.
- A paragraph the reader must read twice to know what to do.
- Text that assumes they read another page first, without linking it.

Simpler is better: when a precise sentence and a plain one are both true, prefer the plain one,
and link to the page that has the precision.

## 6. The page's own voice

The new text should read like the human-written text around it. Check against the baseline
version of the page (`references/baseline.md`), the Writing style guide
(`doc/chapters/14_contribution/01_writing-style-guide.md`), and the page layout in
`.claude/skills/docs-in-step/references/style.md`:

- Option entries: the same shape and length as the page's other entries.
- The guide's terms, spelling, and capitalisation (section 13 and section 5), even where older
  text on the page differs. Do not flag the older text; it is converted in a change of its own.
- The same sentence rhythm: CLI pages are short and plain (a median sentence of 8 words, nine in
  ten under 20); guides and tutorials run longer.
- No new section headings, notes, or warnings for something one sentence covers.

## 7. Repetition

A fact stated on the page already, or on a page this one links to, should not be stated again.
Flag the second statement and suggest a link. Watch for new text that repeats the option above it,
or a Description paragraph that repeats the Options section.

## Words and mechanics

- Filler and hype: simply, easily, just (as "merely"), obviously, please, note that, in order to,
  basically, very, seamless, robust, leverage.
- No em or en dashes or arrows in new text (the CLI pages use a spaced hyphen as a separator).
- Each new sentence under the page group's 90th percentile, unless it lists values the reader
  needs.
