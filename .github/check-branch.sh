#!/usr/bin/env bash
# Fails when branch $1 has a name outside the branch system in CONTRIBUTING.md (Branches and
# releases): main, development, dev/X.Y.Z, claude/... or dependabot/.... Tested by
# check-scripts-test.sh.
set -euo pipefail

if [[ "$1" =~ ^(main|development|dev/[0-9]+\.[0-9]+\.[0-9]+|claude/.+|dependabot/.+)$ ]]; then
  echo "Branch $1 is one of the known kinds."
else
  echo "::error::Branch $1 is not main, development, dev/X.Y.Z, claude/... or dependabot/.... Rename it; see Branches and releases in CONTRIBUTING.md."
  exit 1
fi
