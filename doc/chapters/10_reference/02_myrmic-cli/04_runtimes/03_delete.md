# myrmic runtimes delete

## Name
`myrmic runtimes delete` - Stop one or more runtime instances

Aliases: `stop`, `remove`, `rm`

## Synopsis
```
myrmic runtimes delete [OPTIONS] [NAME]...
```

## Description
Stop one or more runtime instances by NAME and wait until their processes have exited.

Only runtimes on this machine, started by the same user, can be stopped: the command finds them through their PID files and sends them an operating-system signal. There is no way to stop a runtime on another machine from here - run the command on that machine.

If a runtime process is gone but its PID file remains, the stale file is removed and a warning is printed.

If a NAME does not exist or its runtime cannot be stopped, the command still stops the others, reports each failure, and exits with an error.

## Options
`--signal SIGNAL`

The signal sent to each runtime: `term` (SIGTERM, the default) or `kill` (SIGKILL).

With `term`, the runtime shuts down: it leaves the swarm and cleans up. With `kill`, it ends abruptly, as on a crash or power loss, which is useful for testing how the rest of the swarm copes. A killed runtime leaves its PID file behind; the command removes it once the process is gone.

`--pid-path PATH`

For advanced usage, specifies the location of runtime PID files. Use this if you started your runtime with a custom `--pid-path`.

Defaults to `$XDG_RUNTIME_DIR/myrmic/` when set, otherwise `<tempdir>/myrmic-<user>/`.

`-v` / `--verbose`

Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`

Prints help information.

## Examples
1. Stop multiple runtimes:

```bash
myrmic runtimes delete runtime-1 runtime-2
```

2. End a runtime abruptly, without a clean shutdown:

```bash
myrmic runtimes delete --signal kill runtime-1
```
