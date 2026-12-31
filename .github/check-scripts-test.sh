#!/usr/bin/env bash
# Tests check-commits.sh and check-branch.sh on commits made in a throwaway repository. Run by CI
# before either check; locally: bash .github/check-scripts-test.sh
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
export OWNER="Owner <owner@example.com>"
dependabot=(-c user.name='dependabot[bot]' -c user.email='49699333+dependabot[bot]@users.noreply.github.com')
owner=(-c user.name=Owner -c user.email=owner@example.com)

failures=0
# expect pass|fail <description>: checks the newest commit alone.
expect() {
  if OWNER="$OWNER" bash "$here/check-commits.sh" HEAD~1..HEAD >/dev/null; then got=pass; else got=fail; fi
  if [ "$got" != "$1" ]; then
    echo "FAILED: $2: expected $1, got $got"
    failures=1
  fi
}
commit() { # commit <who> <message>
  local who="$1"
  shift
  if [ "$who" = dependabot ]; then git "${dependabot[@]}" commit -qam "$1"; else git "${owner[@]}" commit -qam "$1"; fi
}

mkdir -p .github/workflows companion src
printf '[dependencies]\nzeroize = "1.9.1"\n' >Cargo.toml
printf 'name = "zeroize"\nversion = "1.9.1"\n' >Cargo.lock
printf 'steps:\n  - uses: actions/upload-artifact@%s # v4.6.2\n  - uses: actions/checkout@%s # v5.0.0\n  - uses: org/tool1@%s # v1.0.0\n  - run: echo hi\n  timeout-minutes: 30\n' "$(printf 'a%.0s' {1..40})" "$(printf 'c%.0s' {1..40})" "$(printf 'd%.0s' {1..40})" >.github/workflows/ci.yml
printf 'plugins {\n    id("com.android.application") version "9.3.1"\n}\n' >companion/build.gradle.kts
printf 'fn main() {}\n' >src/main.rs
git add -A
git "${owner[@]}" commit -qm "Start"

printf 'fn main() { println!("x"); }\n' >src/main.rs
commit owner "Print x"
expect pass "the owner's commit"

printf 'fn main() {}\n' >src/main.rs
git "${owner[@]}" commit -qam "Undo" -m "Co-authored-by: Someone <s@example.com>"
expect fail "a commit naming a co-author"

printf 'fn main() { println!("y"); }\n' >src/main.rs
git -c user.name=Stranger -c user.email=s@example.com commit -qam "Print y"
expect fail "a stranger's commit"

# GitHub's "Squash and merge" signs with the account's profile name, which may be longer, and the
# private address the owner set. The address is the account's own; the name is not checked.
printf 'fn main() { println!("w"); }\n' >src/main.rs
git -c user.name="Owner Full Name" -c user.email=owner@example.com commit -qam "Version 2 (#2)"
expect pass "the owner's address under the profile's longer name"

printf 'fn main() { println!("v"); }\n' >src/main.rs
git -c user.name=Owner -c user.email=other@example.com commit -qam "Print v"
expect fail "the owner's name with another address"

# A squash of a branch that holds Dependabot's commits names Dependabot as co-author.
printf 'fn main() { println!("u"); }\n' >src/main.rs
git "${owner[@]}" commit -qam "Version 3 (#3)" -m "Co-authored-by: dependabot[bot] <49699333+dependabot[bot]@users.noreply.github.com>"
expect pass "a squash naming Dependabot as co-author"

sed -i 's/1\.9\.1/1.9.2/' Cargo.toml Cargo.lock
commit dependabot "Bump zeroize from 1.9.1 to 1.9.2"
expect pass "Dependabot bumping a crate"

printf 'name = "zeroize"\nversion = "1.9.2"\n\n[[package]]\nname = "new"\n' >Cargo.lock
commit dependabot "Bump zeroize's own dependencies"
expect pass "Dependabot adding a package to a lock file"

sed -i "s/@a\{40\} # v4.6.2/@$(printf 'b%.0s' {1..40}) # v7.0.2/" .github/workflows/ci.yml
commit dependabot "Bump actions/upload-artifact from 4.6.2 to 7.0.2"
expect pass "Dependabot moving an action's pin"

sed -i 's/timeout-minutes: 30/timeout-minutes: 60/' .github/workflows/ci.yml
commit dependabot "Raise workflow timeout"
expect fail "Dependabot changing a numeric workflow setting"

sed -i 's#org/tool1@#org/tool2@#' .github/workflows/ci.yml
commit dependabot "Move from org/tool1 to org/tool2"
expect fail "Dependabot changing an action's name"

{
  printf 'steps:\n  timeout-minutes: 30\n'
  for _ in $(seq 1 5000); do
    printf '  - uses: actions/cache@%s # v1.0.0\n' "$(printf 'e%.0s' {1..40})"
  done
} >.github/workflows/big.yml
git add .github/workflows/big.yml
commit owner "Add a big workflow"
sed -i "s/timeout-minutes: 30/timeout-minutes: 60/; s/@e\{40\}/@$(printf 'f%.0s' {1..40})/" .github/workflows/big.yml
commit dependabot "Raise timeout in a large workflow diff"
expect fail "Dependabot changing a workflow setting in a big diff"

real_git="$(command -v git)"
mkdir -p .git/fakebin
cat >.git/fakebin/git <<EOF
#!/usr/bin/env bash
for a in "\$@"; do
  if [ "\$a" = "-U0" ]; then echo "diff failed" >&2; exit 128; fi
done
exec "$real_git" "\$@"
EOF
chmod +x .git/fakebin/git
if PATH="$repo/.git/fakebin:$PATH" OWNER="$OWNER" bash "$here/check-commits.sh" HEAD~1..HEAD >/dev/null 2>&1; then
  echo "FAILED: a failed git diff was accepted instead of failing"
  failures=1
fi

sed -i 's/9\.3\.1/9.4.0/' companion/build.gradle.kts
commit dependabot "Bump com.android.application from 9.3.1 to 9.4.0"
expect pass "Dependabot bumping a Gradle plugin"

sed -i 's/echo hi/curl evil/' .github/workflows/ci.yml
commit dependabot "Bump something"
expect fail "Dependabot changing a workflow step"

printf '[dependencies]\nzeroize = "1.9.2"\nother = "1.0"\n' >Cargo.toml
commit dependabot "Bump something"
expect fail "Dependabot adding a dependency"

printf 'fn main() { println!("z"); }\n' >src/main.rs
sed -i 's/1\.9\.2/1.9.3/' Cargo.lock
commit dependabot "Bump zeroize from 1.9.2 to 1.9.3"
expect fail "Dependabot changing app code with a bump"

printf '[dependencies]\nother = "1.1"\nzeroize = "1.9.3"\n' >Cargo.toml
commit dependabot "Bump zeroize and other while swapping their lines"
expect fail "Dependabot swapping the order of dependency lines"

if OWNER="$OWNER" bash "$here/check-commits.sh" HEAD~1..no-such-revision >/dev/null 2>&1; then
  echo "FAILED: a bad range was accepted instead of failing"
  failures=1
fi

# A merge of main brings main's own commits in again, and the squash GitHub makes on main is
# signed with the account's own address. Left out when the caller names main (^main), they pass.
git checkout -q -b squashed
printf 'squashed\n' >notes.txt
git add notes.txt
git -c user.name=Stranger -c user.email=s@example.com commit -qm "Version 1 (#1)"
git checkout -q -
git "${owner[@]}" merge -q -s ours --no-edit squashed
if OWNER="$OWNER" bash "$here/check-commits.sh" HEAD~1..HEAD ^squashed >/dev/null; then :; else
  echo "FAILED: a commit already on main, left out, still failed the check"
  failures=1
fi
expect fail "a commit already on main, when main is not left out"

for name in main development dev/2.1.1 dev/10.0.12 claude/project-thread-abc dependabot/cargo/zeroize-1.9.2; do
  bash "$here/check-branch.sh" "$name" >/dev/null || { echo "FAILED: branch $name refused"; failures=1; }
done
for name in version-2 dev/next dev/2.1 feature/x claude/ mainline; do
  ! bash "$here/check-branch.sh" "$name" >/dev/null || { echo "FAILED: branch $name allowed"; failures=1; }
done

[ "$failures" = 0 ] && echo "The commit and branch checks pass their tests."
exit "$failures"
