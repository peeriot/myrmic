#!/usr/bin/env bash
#
# Check check-doc-names.py against a fixture page of real and invented names.
#
# Real names from this repository must pass; plausible invented ones must be reported.
#
# Usage: doc/tools/tests/check-doc-names-cases.sh
# Needs: bash, git, python3.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
TOOL="$REPO_ROOT/doc/tools/check-doc-names.py"

failures=0
checks=0
ok()   { checks=$((checks + 1)); printf '  ok    %s\n' "$1"; }
fail() { checks=$((checks + 1)); failures=$((failures + 1)); printf '  FAIL  %s\n' "$1"; }

TMP="$(mktemp -d -t check-doc-names-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/fixture.md" <<'EOF'
# Fixture

Real: `myrmic_sdk::tap::Tap`, `myrmic_sdk::signal_layer::DriverHealth`, `DriverHealth`,
`Tap::resolve`, `--session-inactivity`, `init_timeout_secs`, `myrmic_sdk::Message`,
`swarm/myrmic-cli/src/args.rs`, `--reset`.

Invented: `--max-sessions`, `myrmic_sdk::tap::Taps`, `MadeUpType`, `made_up_key_name`,
`swarm/no/such/file.rs`.

```rust
use myrmic_sdk::tap::Tap;
use myrmic_sdk::tap::NoSuchThing;
```
EOF

out="$(cd "$REPO_ROOT" && timeout 60 python3 "$TOOL" --files "$TMP/fixture.md")"
status=$?
[ "$status" -eq 0 ] && ok "reports without failing (exit 0)" || fail "exit $status without --strict"

printf '\n--== Real names pass ==--\n\n'
for name in 'myrmic_sdk::tap::Tap' 'myrmic_sdk::signal_layer::DriverHealth' 'DriverHealth' \
            'Tap::resolve' '--session-inactivity' 'init_timeout_secs' 'myrmic_sdk::Message' \
            'swarm/myrmic-cli/src/args.rs' '--reset'; do
    grep -qF "\`$name\`" <<<"$out" && fail "$name reported, but it exists" || ok "$name"
done

printf '\n--== Invented names are reported ==--\n\n'
for name in '--max-sessions' 'myrmic_sdk::tap::Taps' 'MadeUpType' 'made_up_key_name' \
            'swarm/no/such/file.rs' 'myrmic_sdk::tap::NoSuchThing'; do
    grep -qF "\`$name\`" <<<"$out" && ok "$name" || fail "$name not reported"
done

(cd "$REPO_ROOT" && timeout 60 python3 "$TOOL" --files "$TMP/fixture.md" --strict >/dev/null)
[ $? -eq 1 ] && ok "--strict exits 1 on an invented name" || fail "--strict did not exit 1"

printf '\n%d checks, %d failures\n' "$checks" "$failures"
[ "$failures" -eq 0 ] || exit 1
