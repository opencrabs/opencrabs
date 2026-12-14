#!/usr/bin/env bash
# The local clippy gate, byte-slice ratchet included. Run this before pushing.
#
# This is the SAME single clippy compile that CI's lint leg runs
# (.github/workflows/ci.yml, "Clippy, with the byte-slice ratchet"):
#   -D warnings is still the hard gate for every other lint, and
#   clippy::string_slice is held at warn by --force-warn so the ratchet can
#   diff the site list against scripts/byte-slice-baseline.txt.
# A NEW slice site therefore fails here, locally, in the lint pass you already
# run — not only on CI. It is a drop-in superset of `clippy ... -D warnings`,
# not a second compile: the ratchet reads the site list out of the same run.
#
# Forge is the default front-end (#3438); we fall back to cargo where forge is
# not installed. A pre-set RATCHET_CLIPPY wins (that is how CI and the tests
# pick the front-end).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(dirname "$HERE")"
cd "$REPO"

# Vacuity guard, same as CI: on a fully restored cache clippy emits no
# diagnostics and the ratchet would pass without checking anything. Force our
# own crate to recompile; dependencies stay cached.
touch src/lib.rs

if [ -z "${RATCHET_CLIPPY:-}" ]; then
  if command -v forge >/dev/null 2>&1; then
    export RATCHET_CLIPPY=forge
  elif [ -x "$HOME/.forge/bin/forge" ]; then
    export PATH="$HOME/.forge/bin:$PATH"
    export RATCHET_CLIPPY=forge
  else
    export RATCHET_CLIPPY=cargo
  fi
fi

exec python3 scripts/check-byte-slice-ratchet.py "$@"