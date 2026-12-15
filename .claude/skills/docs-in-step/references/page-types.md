# Page types in the CLI reference

The CLI reference has two kinds of page: a **command page** for each command, and the **index**
(`doc/chapters/10_reference/02_myrmic-cli.md`). Both are reference pages: complete rather than
readable. Explanations of how to use several commands together belong in a guide under
`doc/chapters/05_guides/`, linked from the command page.

Read the model pages named below before writing a new page; do not copy them into a new page
wholesale.

## Command page

**Model pages:**

- `doc/chapters/10_reference/02_myrmic-cli/08_send.md`: arguments, one option, a topic section
  (Payload Encoding), and numbered examples. The cleanest short page.
- `doc/chapters/10_reference/02_myrmic-cli/06_cells/01_status.md`: a live command with an Output
  section that defines every column and status word.
- `doc/chapters/10_reference/02_myrmic-cli/10_gateway.md`: a long Description with subsections,
  and global flags documented on the page.

**Template:**

````markdown
---
covers:
  - swarm/myrmic-cli/src/cmd/<group>/<command>.rs
---

# myrmic <group> <command>

## Name
`myrmic <group> <command>` - <Imperative summary, no full stop>

Aliases: `<alias>`

## Synopsis
```
myrmic <group> <command> [OPTIONS] [ARG]
```

## Description
<Restate the Name line as a sentence.> <What the command does, in the reader's terms.>

- `ARG` - optional. <What it selects.> <What happens when it is left out.>

<What happens on failure, if the reader would notice: an error, an empty result, a silent no-op.>

## Options
`--<flag> VALUE`

<What it does.> Defaults to `<value>`.

`-v` / `--verbose`

Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`

Prints help information.

## Examples
1. <Imperative lead-in>:

```bash
myrmic <group> <command>
```
````

Leave out the `Aliases:` line when the command has none. Add `## Output` when the command prints a
table or status words the reader has to interpret. Add `## See also` for closely related commands
or a guide.

**Where things come from:**

| Page part | Source |
| --- | --- |
| Name line | The first line of the command's doc comment (in the group enum or `args.rs`) |
| Aliases | `#[clap(alias = ...)]` / `visible_alias` on the enum variant |
| Synopsis | `myrmic <command> --help`, "Usage:" line |
| Arguments | Positional fields of the args struct |
| Options | Named fields (`#[clap(long)]`, `short`), plus flattened structs (`#[clap(flatten)]`) |
| Defaults | `default_value`, `default_value_t`, or the code that handles `None` |
| Description, failure behaviour | The command's `handle` function and what it calls |

## Index page

`doc/chapters/10_reference/02_myrmic-cli.md` lists every command, grouped under H3 headings
(Setup, Build, Runtime, Deploy & Manage, Interact, Telemetry, Database), one bullet each:

```markdown
- [`runtimes list`](02_myrmic-cli/04_runtimes/02_list.md) - List runtime instances.
```

The summary after the hyphen matches the command page's Name line. Aliases follow as
`Aliases: `a`, `b``. When a command is added, renamed, or gains an alias, the index changes in
the same pull request. The index also holds the environment variables table; a new environment
variable the CLI reads goes there, with the commands that use it.

## Worked example

A pilot run of this skill, given only the code task "add a `--routing-json JSON` option to
`myrmic gateway` that takes the routing configuration inline; it cannot be combined with
`--routing`". The code change added this field to `swarm/myrmic-cli/src/cmd/gateway.rs`:

```rust
#[clap(long, value_name = "JSON", value_parser = parse_routing_json, conflicts_with = "routing")]
pub routing_json: Option<swarm_gateway::RoutingConfig>,
```

`cmd/gateway.rs` is in the `covers:` of `10_gateway.md`, so that page changed, and only this:

```diff
 `--routing PATH`

-Path to the routing configuration as described above. Without it, every mount is refused unless `--anonymous` is set.
+Path to the routing configuration as described above. Without it or `--routing-json`, every mount is refused unless `--anonymous` is set.
+
+`--routing-json JSON`
+
+The routing configuration given inline as a JSON string, in the same format as the `--routing` file. Cannot be combined with `--routing`.
```

Why each line changed:

- The new option sits directly after `--routing`, in the order clap defines the fields, and before
  the global options.
- Its entry follows the page's format: code-span line with an upper-case value name, blank line,
  description.
- "Cannot be combined with `--routing`" comes from `conflicts_with`; the accuracy checklist asks
  for conflicts.
- The `--routing` sentence "Without it, every mount is refused" became wrong, so it was corrected.
  Nothing else on the page was touched.
