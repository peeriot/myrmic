#!/usr/bin/env bash
#
# Check stale-mentions.py against real merges whose stale pages are known.
#
# Each case replays a merge from the repository's history: the code range of the
# merge, and the book as it was before the merge. The pages the merge's authors had
# to fix must be flagged, and pages that only look similar must not be.
#
# Usage: doc/tools/tests/stale-mentions-cases.sh
# Needs: bash, git, python3, and the merges below in the local history.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
TOOL="$REPO_ROOT/doc/tools/stale-mentions.py"
cd "$REPO_ROOT" || exit 2

failures=0
checks=0
ok()   { checks=$((checks + 1)); printf '  ok    %s\n' "$1"; }
fail() { checks=$((checks + 1)); failures=$((failures + 1)); printf '  FAIL  %s\n' "$1"; }

# run <base> <head> <docs-rev>: prints the flagged page paths, one per line
run() {
    timeout 60 python3 "$TOOL" --base "$1" --head "$2" --docs-rev "$3" |
        sed -n 's|^  \(doc/chapters/[^:]*\):[0-9]*:.*|\1|p' | sort -u
}

flags()     { grep -qxF "doc/chapters/$2" <<<"$1" && ok "$3 flags $2" || fail "$3 does not flag $2"; }
not_flags() { grep -qxF "doc/chapters/$2" <<<"$1" && fail "$3 flags $2 by mistake" || ok "$3 leaves $2 alone"; }

for rev in ed0bb85 452b40a; do
    if ! git cat-file -e "$rev^{commit}" 2>/dev/null; then
        printf 'merge %s is not in the local history; fetch origin/master first\n' "$rev" >&2
        exit 2
    fi
done

printf '\n--== Tap limit raised from 16 to 32 (ed0bb85) ==--\n\n'
out="$(run ed0bb85^1 ed0bb85 ed0bb85^1)"
flags "$out" 10_reference/03_myrmic-sdk/07_signal-io/01_signal-taps.md "MAX_TAPS"
flags "$out" 10_reference/04_signal-layer/01_pipeline-file.md "MAX_TAPS"
not_flags "$out" 08_guarantees.md "MAX_TAPS"
not_flags "$out" 11_security.md "MAX_TAPS"

printf '\n--== `cell` alias removed from `spec` (452b40a) ==--\n\n'
out="$(run 452b40a^1 452b40a 452b40a^1)"
flags "$out" 10_reference/01_configuration/02_cell-and-application-configuration.md "alias cell"
not_flags "$out" 10_reference/02_myrmic-cli.md "alias cell"

printf '\n%d checks, %d failures\n' "$checks" "$failures"
[ "$failures" -eq 0 ] || exit 1
