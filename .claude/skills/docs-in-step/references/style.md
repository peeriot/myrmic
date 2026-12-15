# House style of the CLI reference

This describes how the CLI reference pages (`doc/chapters/10_reference/02_myrmic-cli/`) are written
today. New text on these pages matches it, so an edit does not stand out from the page around it.

Where the pages disagree with each other, one convention is chosen below and the outliers are named.
Do not fix the outliers as a side effect of another change; fix them in a change of their own.

The *Peeriot writing style guide* (a draft, not yet adopted) sets different rules on several
points. Until it is adopted, these pages keep their own conventions. The differences are listed at
the end of this file so they can be decided in one place.

## Voice

- **Name lines and example lead-ins are imperative**: "Send a command to a deployed cell",
  "Deploy a cell under a specific name:".
- **Option descriptions are third-person present, or a noun phrase**: "Sets the runtime instance
  name. Defaults to `default`.", "TCP port to bind the gateway on. Defaults to `8080`."
- **Description sections** open by restating the Name line as a sentence, then explain in plain
  present tense. "You" is used sparingly, where the reader has to act: "Use this if you started
  your runtime with a custom `--pid-path`."
- **State the default at the end of the option**, as its own sentence: "Defaults to `2.5s`."
- No hype, no "simply", "easy", "just" (as a minimiser), "obviously", "please".

Do:

> `--once`
>
> Print the listing once and exit instead of refreshing until interrupted.

Don't:

> `--once`
>
> Simply pass this flag if you just want a quick one-off listing!

## Spelling and punctuation

- **American spelling**: behavior, initialize, organize, color. (The style guide prefers British;
  see Divergences.) Code and quoted output keep their own spelling either way.
- **Separator**: the Name line and argument lists use a spaced hyphen ` - `. Do not introduce em
  dashes; three pages have them (`14_tags.md`, `01_new.md`, and `06_cells/01_status.md`, where
  `—` is a literal value the CLI prints, which is correct there).
- **Serial comma**: used ("`running`, `stale`, or `unreadable`").
- **Abbreviations** such as "e.g." appear in option text ("e.g. `500ms`, `2.5s`, `1m`"). Keep them
  where they are; in new text prefer "for example".

## Code and commands

- Commands, flags, paths, values, environment variables, and status words the CLI prints go in code
  format: `--pid-path`, `running`, `$XDG_RUNTIME_DIR`.
- Synopsis blocks are fenced with **no language tag** and keep clap's form, with upper-case
  argument names: `myrmic runtimes list [OPTIONS] [NAME]`. Optional arguments in `[...]`, repeated
  ones with `...`. (`01_new.md` uses `<PATH>`; keep it there, use `[...]` elsewhere.)
- Example blocks are `bash`, with **no `$` prompt**, one command per block, so they copy and run.
- Output shown on a page goes in a `text` block, introduced by a sentence.
- Example names: `my-cell`, `my-cell-name`, `my-tag-1`, `my-bucket`, `my-runtime`.

## Option entries

Each option is a code-span line, a blank line, then the description paragraph:

```markdown
`--interval DURATION`

Time between refreshes while live, e.g. `500ms`, `2.5s`, `1m`. Defaults to `2.5s`.
```

- A flag with a short form joins both with ` / `. Pages differ on the order: 8 entries write the
  long form first (`` `--tag TAG` / `-t TAG` ``), 4 the short form first
  (`` `-p` / `--port PORT` ``). For a new option, **follow the order the page already uses**; on a
  page with no short flags yet, use long form first, with the value on both
  (`` `--lines N` / `-n N` ``).
- Value names are upper case and bare: `PATH`, `DURATION`, `ADDRESS:PORT`. (`01_new.md` writes
  `-n`, `--name <NAME>` with a comma and angle brackets; that page is the outlier.)
- An alias of a flag goes in the description: "(alias: `--srn`)".
- New options go **after the command's own options and before the global ones**
  (`--connect`, `--multicast-group`, `-v` / `--verbose`, `-h`, `--help`), in the order clap
  defines them.
- The closing pair is fixed text. Use it exactly:

  ```markdown
  `-v` / `--verbose`

  Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

  `-h`, `--help`

  Prints help information.
  ```

  ("Prints", not "Print"; `01_new.md` and `16_signal-layer/01_new.md` are the outliers, and
  `05_deploy.md` squeezes `-v` onto one line.)

## Arguments in the Description

Positional arguments are listed in the Description as a bulleted list, upper case in code format,
then a spaced hyphen, then "required." or "optional.", then what it does:

```markdown
- `SRI/SRN` - required. Identifies the target cell, either by its SRI (UUID) or by its SRN name.
- `PAYLOAD` - optional. Specifies data to pass to the command.
```

A page with a single optional argument may say it in a sentence instead: "If no `SRI/SRN` is
provided, all deployed cells are listed." Follow what the page already does.

## Examples

A numbered list. Each item is a lead-in sentence ending in a colon, then a `bash` block:

````markdown
1. Inspect a specific cell:

```bash
myrmic cells status my-cell
```
````

Number examples consecutively (`13_database/01_export.md` and `02_import.md` skip numbers). Add an
example only when the change adds something a reader would want to copy; a new boolean flag usually
needs none.

## Headings

- Page title: `# myrmic <command> <subcommand>`, lower case, no backticks.
- Sections: `## Name`, `## Synopsis`, `## Description`, `## Options`, `## Examples`, and where
  needed `## Output`, `## See also`, or a topic section such as `## Payload Encoding`.
- Sentence case for new headings ("See also", not "See Also"). Existing title-case headings such as
  "Payload Encoding" stay until changed on purpose.
- No blank line between a `##` heading and its content is the common form; `10_gateway.md` puts one.
  Follow the page.

## Links

- Relative links to the markdown source, with the number prefixes:
  `[runtime configuration](../01_configuration/01_runtime-configuration.md#gateway)`.
- Another command is linked in code format: ``[`myrmic telemetry traces`](12_telemetry/02_traces.md)``.
- Link text says where the link goes; never "here".

## Notes and warnings

A blockquote with a bold label, used rarely:

```markdown
> **Warning:** Re-registering a hash with `--force` deletes the class that held it, with all its binaries.
```

`> **Note:**` for something the reader must not miss that is not a risk. No `:::note` admonitions:
they do not survive in the plain-text copy.

## Divergences from the Peeriot writing style guide

The draft guide and these pages disagree on the points below. Until the guide is adopted and the
pages are converted in a change of their own, **these pages keep their own convention**.

| Topic | CLI pages today | Peeriot writing style guide |
| --- | --- | --- |
| Spelling | American (behavior, initialize) | British, -ise (behaviour, initialise) |
| Defined terms | lower case: cell, node, swarm, application | Capitalised in the defined sense: Cell, Node, Swarm, Application. The book's own Glossary already capitalises |
| Runtime | "runtime" for a running Myrmic process, throughout | "Node" in prose; "runtime" only in three restricted uses |
| Application | "application suite", "app spec" appear | "Application", "application specification", "bundle" |
| Dashes | spaced hyphen ` - ` as a separator; a few em dashes | no em or en dashes; comma, colon, or brackets |
| Abbreviations | "e.g." in option text | "for example" |
| Frontmatter | none on command pages; `sidebar_label` on the index | `title` and `description` on every page |
| Global flags | repeated on each page (`-v`, `-h`, and on some pages `--connect`, `--multicast-group`) | "One home per fact": state once, link elsewhere |
| Heading case | mixed ("Payload Encoding", "See Also") | sentence case |
| Contractions | occasional ("can't", "it's") | none in product docs |

Rules both agree on, which apply now: active voice, present tense, no hype, no "simply"/"easy",
code format for commands and values, `bash` blocks without a prompt, descriptive link text, relative
links, plain markdown, no internal labels or working notes (`TODO`, `TBD`, `FIXME`), and only
confirmed claims.
