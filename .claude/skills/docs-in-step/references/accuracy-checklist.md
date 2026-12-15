# Accuracy checklist

Check each item against the code, not against the old page text or the clap help comment alone.
Help comments drift too: the `telemetry` help in `args.rs` described two subcommands when the
command had seven.

The examples are errors reported in the CLI reference during a review of the pages against the
code in late 2026. Some may already be fixed; they are here because they show what kind of
mistake each check catches.

## Arguments and options (clap)

| Check | Where to look | Real example of getting it wrong |
| --- | --- | --- |
| Every positional argument is on the page | Fields without `long`/`short` in the args struct | `runtimes list` takes an optional `NAME`; the page's synopsis was `[OPTIONS]` only |
| Required vs optional | `Option<T>` or `default_value` makes it optional; a bare `T` is required | `telemetry set-filter` documented `FILTER` as optional; it is required |
| Every named option is on the page | `#[clap(long)]` / `#[arg(long)]` fields, **including flattened structs** | `build` lacked `-n/--name` and `--features` (from the shared `FeatureArgs`) |
| Default value | `default_value`, `default_value_t`, or what the code does with `None` | Write the value the code uses, in the form the user types (`2.5s`, `8080`) |
| Value format | The field's type or `value_parser` (`humantime::Duration`, `u16`, a `ValueEnum`) | `set-db-retention` did not say which duration formats it accepts |
| Conflicts and requirements | `conflicts_with`, `requires`, `ArgGroup` | `new --driver`/`--step` conflict with `--firmware`/`--pipeline`; the page did not say |
| Aliases, at the right level | `alias`/`visible_alias` on the variant; check which enum the variant is in | The index listed `class`, `nodes`, `info` at the wrong command level |
| Environment variables | `env = "..."` on an arg, and `std::env::var` in the handler | `CARGO` was documented as choosing the cargo binary; it only affects metadata probes |
| Where a flag goes | Options in `Ctx` (`swarm/myrmic-cli/src/args.rs`): with `global = true` they work before or after the subcommand; without it they must come before it. Test it with the built binary | The gateway page says `--connect` is "a global flag, so it goes before `gateway`", but it is `global = true`, so `myrmic gateway --connect ENDPOINT` also works |
| Repeatable flags | `Vec<T>`, `ArgAction::Count`, `ArgAction::Append` | Say "May be repeated" when it can be |
| Hidden options | `hide = true` | Do not document hidden options unless the page already does |

## Behaviour (the handler)

| Check | Where to look | Real example of getting it wrong |
| --- | --- | --- |
| What happens on failure | `bail!`, `?`, error types, exit codes | A deploy step was described as JSON-encoding a file it reads as raw bytes (`--init-file` vs `--init`) |
| Silent no-ops | Branches that return `Ok(())` without output | `telemetry debug` printed nothing when retention was not set; the page gave no prerequisite |
| Empty results that look like success | What is printed when nothing matches | `telemetry traces` printing `[]` means no data, not success |
| Destructive effects | Deletes, overwrites, `--force` | `classes add --force` with a hash registered elsewhere deletes the other class and its binaries; no warning on the page |
| When an interactive prompt appears | TTY checks (`is_terminal`), flags that skip it | `delete` documented a prompt "when ambiguous"; it appears whenever stdin and stderr are terminals and no action flag is set |
| Persistence | What survives a runtime restart | Tag changes and CLI-set retention do not survive a restart |
| Truncated identifiers | Display code that shortens IDs | `tags` shows a unique prefix of an ID; replication needs the full ID |
| Removed or renamed things | Fields, enum variants, aliases, constants, and messages that the diff deletes; the old name or value | When the Signal Layer scaffolds moved from `myrmic new` to `myrmic signal-layer`, the old commands had to go from the CLI reference, the tutorials, and the guides, not only the new command added |
| Two commands described as different | Shared handler functions | `delete` and `cells teardown` do the same thing; the page said they differ |

## Output

- Column names and status words are quoted exactly as printed, and each is defined on the page.
- Example output on a page is real output, captured from a run, in a `text` block.

## Text the CLI prints

If you change a message the CLI prints, search the book for the old text
(`grep -rn "<old text>" doc/`): pages quote messages so that a reader holding an error can find
the page.
