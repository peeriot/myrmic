# Observing a claim

Reading the code is the default. Run something only when it is cheap and settles a claim the code
leaves open: an error message assembled from several places, what a command prints, whether a
command to an unplaced cell is queued or refused.

## When it is cheap

All of these hold:

- A CLI build of the revision under review is available as `MYRMIC_BIN`. Do not build one
  yourself in issue mode; a build takes many minutes and much memory.
- It needs at most three runtimes, no embedded board, no container, and no network beyond
  `127.0.0.1`.
- The behaviour shows within 30 seconds.

Otherwise mark the claim `read`, and if it matters, list it under `questions` for a person to run.

## How

Use the script that ships with this skill. It starts runtimes that listen on `127.0.0.1` only,
with multicast discovery off and an in-memory database, and checks that the CLI sees no node it did
not start, so nothing joins a colleague's swarm on the same network.

```bash
OBS=<report directory>/observe
bash .claude/skills/docs-in-step/scripts/observe.sh up "$OBS" 1
bash .claude/skills/docs-in-step/scripts/observe.sh cli "$OBS" send no-such-cell some_command
bash .claude/skills/docs-in-step/scripts/observe.sh down "$OBS"
```

- Always run `down`, also after a failure. Never stop runtimes by name with `pkill`; `down` uses
  the PID files in the directory.
- Deploying a cell needs a built cell; only do it if one is already built for this revision.
- Record each observation in the claim: the command, what it printed (the relevant line), and the
  version `up` printed.
- An observation shows one run on one machine. Say "observed" for what you saw, and keep the
  claim in the book to what the code guarantees.
