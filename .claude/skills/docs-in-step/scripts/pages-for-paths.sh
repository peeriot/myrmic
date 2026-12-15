#!/usr/bin/env bash
#
# Map changed paths to the book pages whose `covers:` frontmatter lists them.
#
# A thin wrapper around the coverage gate, so the skill and CI use one parser
# and one matching rule (doc/tools/covers.py).
#
# Usage:
#   pages-for-paths.sh [<base>]        changed paths since the merge base with <base>
#                                      (default origin/master), working tree included
#   pages-for-paths.sh --paths <p>...  the given paths
#   pages-for-paths.sh --covers        every page<TAB>entry row
#
# Output: one `<path><TAB><page>` row per match, and `<path><TAB>(no page)` for a
# path no page covers.

set -uo pipefail

repo_root="$(git rev-parse --show-toplevel)" || exit 2
gate="$repo_root/.ci/verify/docs-coverage"

case "${1:-}" in
    --covers) exec "$gate" --covers ;;
    --paths) shift; exec "$gate" --map "$@" ;;
    *) DOCS_BASE="${1:-origin/master}" exec "$gate" --map ;;
esac
