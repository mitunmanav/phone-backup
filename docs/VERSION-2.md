# Version 2

`main` is the released app, version 1.0.4. Every change after it lives on the `version-2`
branch, gathered in one place so it can be finished, tested on real phones and released
together as 2.0.0.

Nothing on this branch is released. The Release workflow only runs on `main`.

## What is on this branch

Each line is one commit, oldest first.

| # | Change | Came from | State |
|---|---|---|---|
| 1 | Update mtp-rs to 0.38.1 | Dependabot PR #134 | Done |
| 2 | Issue forms and a code of conduct | branch `repo/issue-forms-and-conduct` | Done |
| 3 | Time left counted by bytes | PR #132 | Done |
| 4 | MTP copies a file again when the phone copy is newer | PR #130 | Done |
| 5 | Safety fixes: never lose, half-write or overwrite a file | PR #143, tickets #135-#142, #144 | Partly done, see below |
| 6 | Reports and merged contacts saved with the safe writer | PR #133 | Done |
| 7 | Personal data restore: contacts, calls, calendar, messages | PR #90, issue #114 | Built, not tested on a phone |
| 8 | Complete phone move: personal data in Transfer | PR #91, issue #115 | Built, not tested on a phone |
| 9 | Backup history: keep replaced copies, restore any version | PR #107, issue #116 | Built, not tested on a phone |
| 10 | Password-protected backups and one-file archives | PR #108, issue #117 | Built, not tested on a phone |
| 11 | Version 2.0.0, this page | | |

Left out, because `main` already has it: PR #131 (checksums on four threads) and PR #110
(README refresh; the README was rewritten on `main` since).

## Safety tickets

Spec and acceptance tests: [plans/00-safety-fixes.md](plans/00-safety-fixes.md).

| Ticket | What | State |
|---|---|---|
| #135 | Free up space checks the backup again before deleting from the phone | Code done, needs a phone test |
| #136 | Writes are staged and synced, so a crash keeps the last good copy | Local writes done; phone-side restore staging not started |
| #137 | Stable file and storage identity across runs | Started |
| #138 | Complete verification and command results | Not started |
| #139 | Transfer and app installer consistency | Started |
| #140 | Validate backup paths and folder identity | Started |
| #141 | Export and window lifecycle | Not started |
| #142 | Release gate: Windows CI, emulator and real phone tests | Not started |
| #144 | Clearer module boundaries | Not started |

## Before 2.0.0 is released

1. Finish the P0 and P1 safety tickets (#135-#140).
2. Windows CI green: `cargo fmt`, `cargo clippy -D warnings`, `cargo test`, release build.
3. Test on a real phone, with data you do not mind losing: back up, restore, phone to
   phone, Version, Lock and unlock, Free up space. `docs/e2e-seed.sh` fills a test phone.
4. Merge `version-2` into `main`. The Release workflow then publishes 2.0.0.

## Checked on this branch

On Linux: formatting and Clippy clean, 126 tests pass. Three tests fail on Linux and on
`main` alike (`renames_and_deletes_backups`, `sorts_photos_by_month_without_touching_the_backup`,
`writes_calendar`); they expect Windows. Windows CI has not run on this branch yet.

## Next groups

After 2.0.0, the order in [plans/README.md](plans/README.md) goes on: WhatsApp (07), more
data types (05), finer choices (06), then the phone manager and the rest.
