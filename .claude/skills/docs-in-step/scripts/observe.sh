#!/usr/bin/env bash
#
# Start throwaway Myrmic runtimes that cannot reach any other swarm, so a doc
# claim can be observed instead of only read from the code. See
# references/observe.md for when to use it.
#
# Usage:
#   observe.sh up <dir> [N]         start N runtimes (1 to 3, default 1) and wait
#                                   until the CLI sees all of them
#   observe.sh cli <dir> <args>...  run `myrmic <args>` against them, 30 s limit
#   observe.sh down <dir>           stop and delete every runtime started in <dir>
#
# Isolation: multicast scouting off, listening on 127.0.0.1 only, an in-memory
# database (--tmp), PID files and logs in <dir>. The CLI reaches the runtimes
# with --connect, never by multicast. `up` refuses to continue, and stops what
# it started, if the CLI sees any node it did not start.
#
# MYRMIC_BIN names the CLI to use (default: myrmic on PATH). Use a build of the
# revision under review and quote the version `up` prints in the report.
#
# Exit: 0 ok, 1 the runtimes did not come up or were not isolated, 2 usage.

set -uo pipefail

BIN=${MYRMIC_BIN:-myrmic}
LIMIT=30

usage() { sed -n '/^# Usage:/,/^# Exit:/p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

[ $# -ge 2 ] || usage
cmd=$1
dir=$2
shift 2

endpoint_file="$dir/endpoint"
names_file="$dir/names"

free_port() {
    python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

cli() {
    timeout "$LIMIT" "$BIN" "$@" --connect "$(cat "$endpoint_file")"
}

down() {
    [ -f "$names_file" ] || { echo "observe: nothing started in $dir"; return 0; }
    mapfile -t names <"$names_file"
    timeout "$LIMIT" "$BIN" runtimes delete -y --pid-path "$dir/pids" "${names[@]}" >/dev/null 2>&1
    # A runtime that ignored the delete: end it by its own PID file, never by name.
    for pid_file in "$dir"/pids/*.pid; do
        [ -f "$pid_file" ] || continue
        pid=$(tr -dc '0-9' <"$pid_file")
        if [ -n "$pid" ] && grep -qa myrmic "/proc/$pid/cmdline" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null
        fi
        rm -f "$pid_file"
    done
    rm -f "$names_file" "$endpoint_file"
    echo "observe: stopped ${#names[@]} runtime(s)"
}

case "$cmd" in
    up)
        count=${1:-1}
        case "$count" in 1 | 2 | 3) ;; *) echo "observe: 1 to 3 runtimes" >&2; exit 2 ;; esac
        if [ -f "$names_file" ]; then
            echo "observe: runtimes already started in $dir; run 'down' first" >&2
            exit 2
        fi
        mkdir -p "$dir/pids" "$dir/logs" || exit 2
        echo "observe: $("$BIN" --version)"
        tag="observe-$$-$RANDOM"
        first=""
        : >"$names_file"
        for i in $(seq 1 "$count"); do
            port=$(free_port)
            name="$tag-$i"
            config="$dir/runtime-$i.yaml"
            {
                echo "zenoh:"
                echo "  scouting:"
                echo "    multicast:"
                echo "      enabled: false"
                echo "  listen:"
                echo "    endpoints: [\"tcp/127.0.0.1:$port\"]"
                if [ -n "$first" ]; then
                    echo "  connect:"
                    echo "    endpoints: [\"$first\"]"
                fi
            } >"$config"
            [ -n "$first" ] || { first="tcp/127.0.0.1:$port"; echo "$first" >"$endpoint_file"; }
            echo "$name" >>"$names_file"
            if ! timeout 60 "$BIN" runtimes start -d --tmp --pid-path "$dir/pids" --name "$name" \
                --tag "$tag" "$config" >"$dir/logs/start-$i.log" 2>&1; then
                echo "observe: runtime $i did not start; see $dir/logs/start-$i.log" >&2
                down
                exit 1
            fi
        done
        # Wait until the CLI sees exactly the runtimes started here, and nothing else.
        for _ in $(seq 1 15); do
            listing=$(cli network status --once 2>/dev/null)
            ours=$(printf '%s\n' "$listing" | grep -c -- "$tag-")
            seen=$(printf '%s\n' "$listing" | sed -n 's/^Discovered \([0-9][0-9]*\) node.*/\1/p')
            if [ "$ours" -ge "$count" ]; then
                if [ "${seen:-0}" -ne "$count" ]; then
                    echo "observe: the CLI sees nodes that were not started here; stopping" >&2
                    printf '%s\n' "$listing" >&2
                    down
                    exit 1
                fi
                echo "observe: $count runtime(s) up, isolated; CLI flag: --connect $first"
                exit 0
            fi
            sleep 1
        done
        echo "observe: the CLI did not see all $count runtime(s) within 15 s:" >&2
        printf '%s\n' "$listing" >&2
        down
        exit 1
        ;;
    cli)
        [ -f "$endpoint_file" ] || { echo "observe: run 'up' first" >&2; exit 2; }
        [ $# -ge 1 ] || usage
        cli "$@"
        ;;
    down)
        down
        ;;
    *)
        usage
        ;;
esac
