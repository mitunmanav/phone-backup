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

Phone to phone (Transfer) and the whole Tools page ship as beta: a Beta tag in the page list and
a line with a Report a problem link under their headings (`BETA_PAGES` in
`src/app/ui/shell.rs`). Back up, Restore and Settings are not beta.

Done on this branch:

- Phone tests run on Android 14 and Android 6 emulators on every push to `version-2`.
- The scenario tests run the helper app on the fake phone: contacts, calls, calendar, texts
  and picture messages restore once, restored files keep their dates (plain and locked), a
  restore cut by an unplug finishes next time, and 2,000 files back up and restore in full.
- The bug form asks which part went wrong, with the two beta parts marked.
- README, website, FAQ ("What does beta mean?") and the Store listing text
  (`packaging/msix/listing.md`) say which parts are beta.
- Hand-written release notes in `release-notes/2.0.0.md`; the Release workflow uses them.

Left, in order:

1. Pick the app's name, then make the Store account and reserve the name.
2. MSIX prompt 6 with the Store's values: package identity, Store link, privacy page.
3. Every check green on `version-2`, emulator phone tests included.
4. The 14-step short run in [PHONE-CHECKLIST.md](PHONE-CHECKLIST.md) on a real phone, with the
   CI test build and the Store package.
5. Put `version-2` onto `main` as a fast-forward. The Release workflow then publishes 2.0.0.
6. Submit the Store package from the Release run.

## Fix batches 8 to 11

Each line is one commit on this branch.

Batch 8, archives and merging:

- Saving as an archive keeps the old checksum of a plain file that changed since its backup.
- An archive with a file named to land outside its folder is refused.
- Opening an archive says how many files its checksums list that it does not hold.
- An archive entry bigger than its stated size stops the unpack as a damaged archive.
- Opening a protected archive says when its recovery key could not be made.
- Merging reads the target's file again even when both backups list the same checksum.

Batch 9, exports and tools:

- Photo export tests make sure a damaged backup is a problem, never "no photos".
- Exporting photos again compares contents before calling a photo already exported.
- The duplicate search says how many files it could not read.
- HEIC to JPG skips photos too large to convert safely and names them.
- HEIC to JPG says how many JPGs were saved without the photo's date and location.

Batch 10, CI and releases:

- CI runs on every push to `version-2`, and its test build names its commit.
- CI runs the library and scenario tests on Linux too.
- Workflows pin every action to a commit and keep no token on disk.
- Releases carry build proof that anyone can check with `gh attestation verify`.
- CI checks dependencies for security advisories; a manual workflow fuzzes the phone-answer
  parsers.
- Phone tests run on Android emulators by hand and every week (and, since the 2.0.0 release
  work, on every push to `version-2`).

Batch 11, file checks:

- New setting, off by default: Check file contents (Choose files, under Checking). A backup
  also copies a file that changed without a new size or date. File transfer mode downloads
  each such file again and keeps it only if it changed.
- WhatsApp's copies of sent media and the phone's own trash are now backed up.
- New setting, on by default: Check files before restoring (Restore tab). A file that changed
  on this computer since the backup is not put back, and the result says to run Verify.
- New setting, on by default: Check restored files on the phone (Restore tab). The phone
  hashes each copy, and one that arrived damaged is removed and counted as not copied.
  A phone without `sha256sum` is checked by size only, and the result says so.

Both restore settings apply to Transfer too. All three are saved with the other settings.
Real-phone steps for batch 11 are 67 to 73 in [PHONE-CHECKLIST.md](PHONE-CHECKLIST.md).

## Checked on this branch

On Linux: formatting and Clippy clean, 126 tests pass. Three tests fail on Linux and on
`main` alike (`renames_and_deletes_backups`, `sorts_photos_by_month_without_touching_the_backup`,
`writes_calendar`); they expect Windows. Windows CI has not run on this branch yet.

## Next groups

After 2.0.0, the order in [plans/README.md](plans/README.md) goes on: WhatsApp (07), more
data types (05), finer choices (06), then the phone manager and the rest.
