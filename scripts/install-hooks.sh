#!/usr/bin/env bash
# Point this checkout's git at the versioned hooks in .githooks (once per
# clone). Idempotent. The pre-push hook there runs the byte-slice ratchet as a
# backstop for the local clippy gate (scripts/clippy-gate.sh).
set -euo pipefail

REPO="$(git rev-parse --show-toplevel)"
cd "$REPO"
git config core.hooksPath .githooks
echo "core.hooksPath set to .githooks (pre-push runs the byte-slice ratchet)"