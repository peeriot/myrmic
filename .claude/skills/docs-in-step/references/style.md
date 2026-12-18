# CLI reference page conventions

The prose rules for every page are in the **Writing style guide**,
`doc/chapters/14_contribution/01_writing-style-guide.md`: spelling (British, -ise), terms and their
capitals (section 13), punctuation, numbers, code formatting, and links. Read it before you write.
New and changed text follows it.

This file adds what the guide leaves to the page template: how the CLI reference pages
(`doc/chapters/10_reference/02_myrmic-cli/`) are laid out, so a new option or example has the same
shape as the ones around it. Where the pages disagree with each other, one convention is chosen
below and the outliers are named. Do not fix the outliers, or restyle sentences the change does not
otherwise touch, as a side effect of another change; that happens in a conversion change of its own
(see the end of this file).

## Voice

- **Name lines and example lead-ins are imperative**: "Send a Command to a deployed Cell",
  "Deploy a Cell under a specific name:".
- **Option descriptions are third-person present, or a noun phrase**: "Sets the runtime instance
  name. Defaults to `default`.", "TCP port to bind the gateway on. Defaults to `8080`."
- **Description sections** open by restating the Name line as a sentence, then explain in plain
  present tense. "You" is used sparingly, where the reader has to act: "Use this if you started
  the Node with a custom `--pid-path`."
- **State the default at the end of the option**, as its own sentence: "Defaults to `2.5s`."

Do:

> `--once`
>
> Print the listing once and exit instead of refreshing until interrupted.

Don't:

> `--once`
>
> Simply pass this flag if you just want a quick one-off listing!

## Separators

Spelling and punctuation follow the guide (section 5). One template convention is specific to these
pages:

- **Separator**: the Name line and argument lists use a spaced hyphen ` - `. Do not introduce em
  dashes; three pages have them (`14_tags.md`, `01_new.md`, and `06_cells/01_status.md`, where
  `—` is a literal value the CLI prints, which is correct there).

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

Time between refreshes while live, for example `500ms`, `2.5s`, or `1m`. Defaults to `2.5s`.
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
- `SRI/SRN` - required. Identifies the target Cell, either by its SRI (UUID) or by its SRN.
- `PAYLOAD` - optional. Specifies data to pass to the command.
```

A page with a single optional argument may say it in a sentence instead: "If no `SRI/SRN` is
provided, all deployed Cells are listed." Follow what the page already does.

## Examples

A numbered list. Each item is a lead-in sentence ending in a colon, then a `bash` block:

````markdown
1. Inspect a specific Cell:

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

## Older text on these pages

Most CLI pages were written before the guide was adopted, so you will meet older forms next to the
text you write. Write the guide's form in new and changed text; leave the older form in sentences the
change does not otherwise touch. A page converted as a whole is a change of its own, made by a
person, after which the proofreading baseline moves (`docs-proofread/references/baseline.md`).

| Topic | Older text on CLI pages | New text (the guide) |
| --- | --- | --- |
| Spelling | American (behavior, initialize) | British, -ise (behaviour, initialise) |
| Defined terms | lower case: cell, node, swarm, application | Capitalised in the defined sense: Cell, Node, Swarm, Application |
| Runtime | "runtime" for a running Myrmic process, throughout | "Node" in prose; "runtime" in the `myrmic runtimes` command names and as "Wasm runtime" |
| Application | "application suite", "app spec" | "Application", "application specification", "bundle" |
| Wasm | "wasm" in prose | "WebAssembly" on first use on a page, "Wasm" after |
| Dashes | a few em dashes | no em or en dashes; comma, colon, or brackets |
| Abbreviations | "e.g." in option text | "for example" |
| Heading case | mixed ("Payload Encoding", "See Also") | sentence case |
| Contractions | occasional ("can't", "it's") | none |

Two points of the guide wait for that conversion, because applying them to one entry would break the
page's layout: frontmatter with `title` and `description` on every command page, and stating the
global flags (`-v`, `-h`, `--connect`, `--multicast-group`) once instead of on every page. Until a
page is converted, keep its layout.
