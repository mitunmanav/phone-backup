# Audit verdicts, 8 December 2026

Two outside audits of the `version-2` branch were checked, one finding at a time, against the
code as it is now (commit 2f220e8), not the older commit they were written against (e9fd61d).

- **Neon**: `phone_backup_v2_audit_report.md`, 186 findings (S1-01 to S7-25).
- **Codex**: `phone-backup-version-2-audit.md`, 39 findings (PB-001 to PB-039).

The audits themselves stay in Downloads; they are not part of the repository.

Status: findings only. Nothing here is fixed yet.

## Verdict words

- **Real**: the code does what the audit says.
- **Partly**: some of the claim is true; the impact or trigger is smaller than stated.
- **Not real**: the code does not do this, or nothing can reach it.
- **Fixed**: already fixed since the audited commit.

## Overall

About 225 findings in total. Roughly:

- 5 already fixed (S1-10, S1-22, S4-01, S6-01, S7-10).
- About 32 not real: wrong reading of the code, or of Android or egui behaviour.
- 1 not checked: S7-24, an information note on `Cargo.lock`. Parts of S4-11, S6-18, S7-15 and
  S7-23 were also left unchecked; the rest of each was checked.
- The S7 checker read the least code (6 lookups), so its verdicts are the least firm.
- The rest are real or partly real. Most are rare edge cases or hardening, not bugs users meet.

Both audits rate severity high. Neon's "critical" label in particular is often given to things
that need a deliberately tampered backup or malware already on the phone.

## Worth fixing, in order

### A. Can lose or damage the user's data

| # | ID | What happens |
|---|---|---|
| 1 | PB-002 | The duplicate finder parks a file it could not put back under a `.phone-backup-<pid>-<n>.part` name. The next backup's staging cleanup deletes any such file from another process. That parked file can be the only copy. |
| 2 | S5-01 | History pruning by age judges each run on its own date. If the PC clock ever went backwards, or a `run.json` is damaged, a middle run is deleted and older snapshots then restore wrong files. |
| 3 | S5-10 | Calendar export hides every exception row (`original_id`). A single occurrence of a repeating event that was moved or edited disappears from `calendar.ics`. |
| 4 | S4-03 | Restoring a password-protected backup keeps every batch's decrypted copy in the temp folder until the whole restore ends. A big restore can fill the PC drive. |
| 5 | S6-02 | Closing the window (X or Alt+F4) is not stopped while the one-time recovery key is on screen or a password change runs. The key shown is lost; a new one can be made. |
| 6 | S6-14 | In a two-phone backup, unlocking the locked phone's backup while the other phone is still copying does nothing: the retry is silently dropped. |
| 7 | S6-04 | "Transfer anyway" after the space warning uses whichever phone is selected now, not the one that was checked. Only matters if phones change while the warning is open. |
| 8 | S5-16 | Stopping a merge midway saves checksums but not `renamed.tsv`, so files copied so far lose their real phone names. |
| 9 | S3-12 | File-transfer (MTP) backups never check free space on the PC. |
| 10 | S5-22 | If `calendar.json` cannot be read, the export rebuilds `calendar.ics` from `calendar.txt`, bringing back deleted and cancelled events. |
| 11 | S5-19 | Photos with no date (time 0 or before 1970) get a new "(2)" copy on every photo export. |
| 12 | S1-05 | Setting a password ignores folders it could not read when checking for sealed files. Rare, but can leave sealed files under a key that no longer exists. |
| 13 | S3-05, PB-016, PB-017 | A split app whose second piece fails to save is left half old, half new. Restore then refuses that app as damaged, so it fails safe; the old version is in history. |
| 14 | S3-06 | When converting a plain copy to a sealed one, the old copy goes to history before the new one is in place; a failure leaves it only in history. |
| 15 | PB-023 | History treats any error reading a file's details as "no file", so the old copy is not kept. |
| 16 | PB-032 | Photo export treats any error reading a file's details as "name is free", and can then replace a file there. |

### B. Says the wrong thing or checks less than it says

| ID | What happens |
|---|---|
| PB-027, S4-17 | A restore whose phone listing fails or is cut short treats the phone as empty: the preview promises too much and space needed is overstated. Nothing is overwritten. |
| PB-028 | "Check after restore" falls back to a size-only check on phones without `sha256sum`, without saying so. |
| PB-009, PB-010 | The quick check skips a file with the same size and time; "Check file contents" compares against the stored checksum, not the PC copy, so a corrupted PC copy is not caught until Verify. |
| S4-14 | Unplugging the phone mid-restore makes the app try every remaining batch before saying so. |
| S4-10 | Picking the `files` subfolder to restore shows "none saved" for contacts and messages and writes the report inside `files/`. |
| S4-18 | A failed gallery rescan on Android 10 and later gives no hint to restart the phone. |
| S3-14 | Pressing Stop leaves the newest files without checksums until the next backup. Verify flags them meanwhile. |
| S6-11 | A failed "Save printable page" for the recovery key shows no error. |
| S6-09 | "Protect only personal data" and "New recovery key" act at once, with no confirmation. |
| S1-20 | Pause does not pause a Lock or Unlock job. |
| S6-17 | Escape on a dialog also leaves the Read, Help, Privacy or License page behind it. |
| S2-31, S7-05 | Store users who lack adb are told to move the app to the Desktop, which does not apply to them. |
| S1-07 | A rename blocked for a moment by antivirus throws away a fully copied file, which is copied again next run. |
| S1-09 | A backup kept in an on-demand OneDrive folder can have files rejected as links. |
| S2-17 | Phones in offline or recovery state show as no phone. |

### C. Hardening: needs a tampered backup or a bad app on the phone

All real in the code; none can happen to a user by accident.

| ID | What happens |
|---|---|
| S1-01 | `encryption.json` is not signed: someone who can edit the backup folder can switch it to protect personal data only, and later backups write photos unencrypted. |
| S2-01 | The helper trusts attachment file names from the backup, so `../` reaches other files the helper can read. |
| S2-02, S2-03 | The helper listens on a fixed local port; another app on the phone could take it and block or flood the PC side. The PC reads the first answer without a size limit. |
| S2-04 | The adb download is checked by HTTPS only: no hash or signature check. |
| S4-02 | With `checksums.sha256` deleted, app restore installs APKs without any check, and the folder name is trusted as the package name. |
| S5-03 | Opening an untrusted zip reads its marker file with no size limit. |
| S3-09 | A tampered `checksums.sha256` naming `CON` or `NUL` can hang Verify. |
| S3-02, PB-014 | A phone file named with the listing marker makes that storage's backup fail every time. |
| S3-01 | A nonsense file time from the phone (far future) can crash the app. |
| PB-003, S4-08 | The restore's pending list is trusted for clean-up; it can only remove folders named like the restore's own, so the reach is tiny. |
| PB-005, S5-11 | The phone "free space" tool's temporary name could collide within the same second. |
| PB-001, S4-09 | Restore checks then moves, with a microsecond window; the code already says Android allows nothing safer without root. |
| PB-004 | The free-space tool checks the PC copy, then deletes on the phone without holding the PC copy. |

### D. Build, website and test hygiene

S7-03 (keystore not removed when the companion build fails), S7-04 (`download.js` sets links
without checking them), S7-14 (`e2e-seed.sh` reports success with empty IDs), S7-06 and S7-15
(fuzz and test gaps), S7-17 (Dependabot skips `companion/`, `fuzz/`, the site), S7-22
(`overflow-checks` off in release). All low urgency.

## Every finding

### Neon S1: disk, encryption

| ID | Verdict | Note |
|---|---|---|
| S1-01 | Real | Lock metadata unsigned; see C. |
| S1-02 | Not real | Writers use the open file; `adb pull` goes to its own folder. |
| S1-03 | Partly | `encryption.json` then `.bak`; a failed second write reports an error after the change was saved. |
| S1-04 | Partly | Latent: the one caller removes the other copy itself. |
| S1-05 | Real | Rare; see A12. |
| S1-06 | Partly | No folder sync after rename; matters only on FAT/exFAT after power loss. |
| S1-07 | Partly | See B. |
| S1-08 | Partly | A stale sweep does exist; the temp name is predictable but per-user. |
| S1-09 | Partly | See B. |
| S1-10 | Fixed | Phone files ending `.pbenc` are renamed on backup. |
| S1-11 | Partly | Only the Recycle Bin call has the 260-character limit. |
| S1-12 | Real | `"CON .txt"` passes; very unlikely phone name. |
| S1-13 | Partly | `atomic_write` temp files left by a crash are never swept. |
| S1-14 | Partly | Recursion depth is capped by Windows path length. |
| S1-15 | Partly | Special files do not exist on Windows. |
| S1-16 | Not real | Only in-memory slices reach it. |
| S1-17 | Partly | Memory hygiene only. |
| S1-18 | Partly | Hardening; the UI requires 8 characters. |
| S1-19 | Partly | Practically impossible on NTFS. |
| S1-20 | Partly | Pause ignored by Lock/Unlock; see B. |
| S1-21 | Not real | Runs once at start. |
| S1-22 | Fixed | `build.rs` fails in CI without the helper. |
| S1-23 | Partly | Negligible. |
| S1-24 | Partly | Needs a stopped and resumed lock plus damage. |

### Neon S2: phone, adb, helper

| ID | Verdict | Note |
|---|---|---|
| S2-01 | Real | See C. |
| S2-02 | Real | See C. |
| S2-03 | Real | See C. |
| S2-04 | Real | See C. |
| S2-05 | Partly | Only with the opt-in `PB_LOG`. |
| S2-06 | Not real | Nothing sends JSON nulls. |
| S2-07 | Partly | stdin not nulled; a child not killed on one error path. |
| S2-08 | Partly | Lost answer if Android kills the helper during the role dialog; unlikely. |
| S2-09 | Not real | Android reuses the address by default. |
| S2-10 | Partly | No `onTimeout`; needs hours of service time. |
| S2-11 | Not real | Debug signing is for test builds; release supplies the key. |
| S2-12 | Not real | Only hex and constants reach the JSON text. |
| S2-13 | Not real | Only literal arguments and app-made paths. |
| S2-14 | Partly | `push` still ignores its result. |
| S2-15 | Not real | The peer is the authenticated helper. |
| S2-16 | Not real | Volume names are IDs without spaces. |
| S2-17 | Partly | See B. |
| S2-18 | Partly | Minor. |
| S2-19 | Not real | The PC never sends such columns. |
| S2-20 | Not real | Inputs are the user's own backup. |
| S2-21 | Partly | An MMS arriving during a messages restore is lost; documented. |
| S2-22 | Partly | Mostly fixed in 8a63c14. |
| S2-23 | Partly | `curl` and `tar` have no time limit. |
| S2-24 | Not real | Windows spawn does not search the current folder. |
| S2-25 | Partly | A slow batch is reported, not silently wrong. |
| S2-26 | Partly | Gives the right answer anyway. |
| S2-27 | Partly | Secondary users rare. |
| S2-28 | Not real | Intended. |
| S2-29 | Real | Slow on huge MMS stores; not a bug. |
| S2-30 | Not real | No pre-release versions. |
| S2-31 | Partly | Store text; see B. |

### Neon S3: backup engine

| ID | Verdict | Note |
|---|---|---|
| S3-01 | Real | See C. Pre-1980 times are already handled. |
| S3-02 | Real | See C. |
| S3-03 | Partly | A file inside a folder whose name has a line break is missed. |
| S3-04 | Partly | A failed `pm path` for one piece still counts the app list complete. |
| S3-05 | Real | See A13. |
| S3-06 | Partly | See A14. |
| S3-07 | Real | File and folder can get the same cleaned name; very rare. |
| S3-08 | Real | MTP names with line breaks break `renamed.txt`; rare. |
| S3-09 | Real | See C. |
| S3-10 | Real | MMS attachment named `*.pbenc`; extremely rare. |
| S3-11 | Partly | Rare empty attachment. |
| S3-12 | Partly | No free-space check is real (A9); the 4 GB claim is wrong. |
| S3-13 | Partly | One extra re-copy near a daylight-saving change. |
| S3-14 | Real | See B. |
| S3-15 | Partly | Theoretical. |
| S3-16 | Partly | Needs an edited file. |
| S3-17 | Not real | The app needs toybox, not BusyBox. |
| S3-18 | Partly | Minor. |
| S3-19 | Partly | Very rare. |
| S3-20 | Not real | toybox prints two spaces. |
| S3-21 | Partly | Report wording blames the phone for a PC disk failure. |
| S3-22 | Partly | Minor. |
| S3-23 | Partly | Theoretical. |
| S3-24 | Real | Same as PB-017. |
| S3-25 | Partly | Volume IDs are unique. |
| S3-26 | Real | Trivial. |
| S3-27 | Partly | Diagnostics adb call has no time limit. |

### Neon S4: restore and transfer

| ID | Verdict | Note |
|---|---|---|
| S4-01 | Fixed | c0bae15. |
| S4-02 | Real | See C. |
| S4-03 | Real | See A4. |
| S4-04 | Partly | Only bad copies linger on the phone. |
| S4-05 | Not real | Phones are de-duplicated by ID. |
| S4-06 | Partly | The helper always writes `allDay`. |
| S4-07 | Partly | Linux only. |
| S4-08 | Not real | Only folders named like the restore's own. |
| S4-09 | Partly | Practically unreachable. |
| S4-10 | Partly | See B. |
| S4-11 | Partly | Reasons are no longer swallowed. |
| S4-12 | Real | Read-only file with a long path fails to restore; rare. |
| S4-13 | Not real | Deliberate and reported. |
| S4-14 | Real | See B. |
| S4-15 | Partly | Needs case-only twins. |
| S4-16 | Not real | Real file sizes. |
| S4-17 | Partly | See B. |
| S4-18 | Partly | See B. |
| S4-19 | Partly | Only drives the quit warning. |
| S4-20 | Partly | The error text warns. |
| S4-21 | Not real | IDs are always strings. |
| S4-22 | Partly | Rare. |
| S4-23 | Partly | Rare. |
| S4-24 | Partly | Minor. |
| S4-25 | Partly | Not silent: counted as failed. |
| S4-26 | Not real | Sums are lowercased. |
| S4-27 | Partly | Cosmetic. |
| S4-28 | Not real | Batch folders keep the scratch folder fresh. |
| S4-29 | Partly | Only a hint is lost. |
| S4-30 | Not real | Design choice, reported. |
| S4-31 | Real | Info only. |
| S4-32 | Not real | Already the current user. |

### Neon S5: library, history, archives, export, tools

| ID | Verdict | Note |
|---|---|---|
| S5-01 | Real | See A2. |
| S5-02 | Partly | Only an in-place time change before the rename leaks into history. |
| S5-03 | Real | See C. |
| S5-04 | Partly | A plain and sealed twin make an archive that will not open; uncommon. |
| S5-05 | Partly | Small crash window. |
| S5-06 | Partly | Text-only comparison. |
| S5-07 | Partly | Deliberate. |
| S5-08 | Partly | Main formula starters are covered. |
| S5-09 | Real | Message text can fake a row; rare. |
| S5-10 | Real | See A3. |
| S5-11 | Partly | See C. |
| S5-12 | Partly | By design; writes a separate file. |
| S5-13 | Not real | The app writes simple vCard 3.0 itself. |
| S5-14 | Partly | Needs a crafted zip. |
| S5-15 | Real | Trivial (after 2038). |
| S5-16 | Real | See A8. |
| S5-17 | Partly | Minor. |
| S5-18 | Partly | Late Exif in HEIC falls back to file time. |
| S5-19 | Real | See A11. |
| S5-20 | Real | Strict importers may reject `EXDATE`. |
| S5-21 | Real | Old dates can be an hour off. |
| S5-22 | Real | See A10. |
| S5-23 | Real | Fails safe; files stay on the phone. |
| S5-24 | Partly | Minor. |
| S5-25 | Real | Hard-linked twins counted as waste; rare. |
| S5-26 | Real | Case-only rename fails. |
| S5-27 | Real | Trivial. |
| S5-28 | Partly | Not exploitable. |

### Neon S6: desktop app

| ID | Verdict | Note |
|---|---|---|
| S6-01 | Fixed | c0bae15. |
| S6-02 | Partly | See A5. |
| S6-03 | Partly | Rare click race. |
| S6-04 | Real | See A7. |
| S6-05 | Partly | A panic in phone detection would stop it for good; unlikely. |
| S6-06 | Partly | New search with the same match count skips previews. |
| S6-07 | Partly | Memory hygiene. |
| S6-08 | Partly | Very rare. |
| S6-09 | Partly | See B. |
| S6-10 | Not real | Dialogs block the clicks. |
| S6-11 | Partly | See B. |
| S6-12 | Partly | Rare. |
| S6-13 | Partly | Time left jumps; cosmetic. |
| S6-14 | Real | See A6. |
| S6-15 | Mostly not real | Queue drained every frame. |
| S6-16 | Real | Negligible. |
| S6-17 | Real | See B. |
| S6-18 | Partly | Small UI edges. |
| S6-19 | Partly | Dead field; debug-only fixture. |

### Neon S7: build, packaging, website, tests

| ID | Verdict | Note |
|---|---|---|
| S7-01 | Partly | Low risk for a one-person repo. |
| S7-02 | Partly | Not realistic. |
| S7-03 | Partly | See D. |
| S7-04 | Partly | See D. |
| S7-05 | Partly | Store text; see B. |
| S7-06 | Partly | Three fuzz targets. |
| S7-07 | Mostly not real | Covered by unit tests. |
| S7-08 | Partly | Low. |
| S7-09 | Partly | Deliberate; unsigned exe, no SBOM. |
| S7-10 | Fixed | 8a63c14. |
| S7-11 | Partly | Developer script. |
| S7-12 | Partly | Minimal. |
| S7-13 | Partly | Manual runs only. |
| S7-14 | Partly | See D. |
| S7-15 | Partly | Not fully checked. |
| S7-16 | Partly | No happy-path tests in `tests/it/tools.rs`, but `heic.rs`, `dupes.rs` and `contacts.rs` have 30 unit tests covering the normal path. |
| S7-17 | Real | Low. |
| S7-18 | Real | Trivial. |
| S7-19 | Partly | Minor. |
| S7-20 | Partly | Cosmetic. |
| S7-21 | Partly | Static pages. |
| S7-22 | Partly | Hardening. |
| S7-23 | Real | Info. |
| S7-24 | Not checked | Info. |
| S7-25 | Real | Info. |

### Codex

| ID | Verdict | Note |
|---|---|---|
| PB-001 | Real | See C; the code already says nothing safer exists without root. |
| PB-002 | Real | See A1. |
| PB-003 | Partly | See C. |
| PB-004 | Partly | See C. |
| PB-005 | Partly | See C. |
| PB-006 | Partly | Only a backup folder shared by two PCs or users. |
| PB-007 | Partly | Same. |
| PB-008 | Partly | One window at a time defuses it. |
| PB-009 | Real | By design; see B. |
| PB-010 | Real | See B. |
| PB-011 | Partly | No source hash; very unlikely over adb. |
| PB-012 | Real | MTP limitation. |
| PB-013 | Partly | Users are warned. |
| PB-014 | Real | Same as S3-02. |
| PB-015 | Not real | Skipped files are named in the problems list. |
| PB-016 | Partly | See A13. |
| PB-017 | Real | Minor. |
| PB-018 | Partly | Only a hard crash. |
| PB-019 | Real | Needs an edited file. |
| PB-020 | Real | Very rare; same as S3-07. |
| PB-021 | Partly | Needs a planted junction. |
| PB-022 | Not real | New file gets a new inode. |
| PB-023 | Partly | See A15. |
| PB-024 | Partly | Low. |
| PB-025 | Partly | Inherent. |
| PB-026 | Partly | Callers return the stop error. |
| PB-027 | Real | See B. |
| PB-028 | Real | See B. |
| PB-029 | Real | Minor. |
| PB-030 | Partly | Rare. |
| PB-031 | Real | Low on NTFS. |
| PB-032 | Partly | See A16. |
| PB-033 | Partly | Low. |
| PB-034 | Partly | Retry skips what arrived. |
| PB-035 | Partly | Leftovers cleaned at the next job. |
| PB-036 | Partly | Unlikely. |
| PB-037 | Partly | Zip bombs are already blocked. |
| PB-038 | Partly | Theoretical on Windows. |
| PB-039 | Partly | Pruning needs "no errors", not "verified". |
