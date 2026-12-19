#!/usr/bin/env bash
# Checks every commit in the range given ($1, like main..HEAD). A commit passes when:
#   - the owner wrote it, told by the address in OWNER alone (GitHub's "Squash and merge" signs
#     with the profile's own name), and its message names no co-author or tool, Dependabot
#     aside: a squash of its commits names it as co-author; or
#   - Dependabot wrote it, and it changes nothing but dependency versions: lock files in full,
#     and in Cargo.toml, package.json, the helper's Gradle files and workflow `uses:` pins, only
#     numbers and commit hashes. Anything else from Dependabot is redone as the owner's commit.
# Any further arguments go to git rev-list with the range, such as ^origin/main to leave out
# commits already on main. Prints one error per problem and exits 1 if any commit fails. Tested by
# check-scripts-test.sh.
set -euo pipefail

: "${OWNER:?set OWNER to the name and email of the owner}"
DEPENDABOT='dependabot[bot] <49699333+dependabot[bot]@users.noreply.github.com>'
OWNER_ADDRESS="${OWNER##*<}"
OWNER_ADDRESS="${OWNER_ADDRESS%>}"
range="$1"
shift

# A line with every version number and hash taken out, so two lines that differ only in those
# read the same.
versionless() {
  sed -E 's/[0-9a-f]{32,}/#/g; s/[0-9]+([.][0-9A-Za-z-]+)*/0/g'
}

# The lines a commit removes from or adds to one file ($2 is - or +), without the file headers.
changed_lines() {
  git diff -U0 "$1~1" "$1" -- "$3" | grep -E "^[$2]" | grep -vE '^(---|\+\+\+) ' | cut -c2- || true
}

# Why Dependabot's commit $1 may not change file $2; nothing when it may.
not_a_version_bump() {
  case "$2" in
    Cargo.lock | */Cargo.lock | .github/site/package-lock.json) ;;
    Cargo.toml | */Cargo.toml | .github/site/package.json | companion/*.gradle.kts | .github/workflows/*.yml)
      if [ "$(changed_lines "$1" - "$2" | versionless | sort)" != "$(changed_lines "$1" + "$2" | versionless | sort)" ]; then
        echo "changes more than version numbers in $2"
      fi
      ;;
    *) echo "changes $2, which is not a dependency version file" ;;
  esac
}

bad=0
for c in $(git rev-list "$range" "$@"); do
  author="$(git log -1 --format='%an <%ae>' "$c")"
  if [ "$author" = "$DEPENDABOT" ]; then
    for f in $(git diff --name-only "$c~1" "$c"); do
      why="$(not_a_version_bump "$c" "$f")"
      if [ -n "$why" ]; then
        echo "::error::Commit $c is Dependabot's and $why. Redo the update as your own commit."
        bad=1
      fi
    done
  elif [ "$(git log -1 --format=%ae "$c")" != "$OWNER_ADDRESS" ]; then
    echo "::error::Commit $c is by $author, not $OWNER."
    bad=1
  fi
  if git log -1 --format=%B "$c" | grep -vxF "Co-authored-by: $DEPENDABOT" | grep -iqE '^co-authored-by:|noreply@anthropic\.com|generated (with|by) .*claude'; then
    echo "::error::Commit $c names a co-author or a tool in its message."
    bad=1
  fi
done
echo "Checked $(git rev-list --count "$range" "$@") commits in $range."
exit "$bad"
