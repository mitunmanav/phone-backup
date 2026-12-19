# Plan 00: Trust and hardening before new features

Status: draft for review. Nothing here is built yet.

Goal: Phone Backup never loses a file, never harms the phone, starts fast, and looks and reads
like a finished product. This plan comes before groups 01 to 16, because every later group
builds on the backup folder and the copy engine.

The rule for every item: a change is done only when a test proves it, on Windows, with
`cargo fmt`, `cargo clippy -D warnings` and `cargo test` passing. Data-loss fixes also need
the emulator end-to-end tests (`PB_E2E_SERIAL`) to pass.

## What was checked

Read in full: `src/backup.rs`, `src/backup/adb.rs`, `restore.rs`, `checksums.rs`, `mtp.rs`,
`merge.rs`, `report.rs`, most of `helper.rs`, `src/jobs.rs`, `src/tools.rs`, the export and
read paths of `src/export.rs`, app start-up in `src/main.rs`, `src/ui/docs.rs`,
`settings.rs`, the result panels of `backup_tab.rs` and `restore_tab.rs`, and the Android
helper's manifest and service. Skimmed: the rest of the UI (`picker.rs`, `read_page.rs`,
`transfer_tab.rs`, `wifi.rs`, `device.rs`, `courier.rs`, `widgets.rs`). Phase 4 reads
those in full before changing them.

The code is already careful: stop and unplug are checked, adb is never trusted blindly,
checksums are written safely, panics in jobs are caught, exports guard against spreadsheet
formulas and HTML injection, and the helper only listens on the phone's own loopback with a
token. The problems below are the ones that remain.

## Already in the app (do not rebuild)

| Asked for | What exists now | What is missing |
|---|---|---|
| Privacy policy | Privacy page in Settings (`src/ui/docs.rs:103`); FAQ privacy section on the website | A stand-alone privacy page on the website, linked from the app, README and release notes |
| User agreement | License page in Settings: GPL-3.0, no warranty, adb under Google's terms with a tick box before download | Nothing that needs a click-through. See "Not doing" below |
| Setup screen | First-run intro of several steps: what the app does, adb, USB debugging, backup folder (`intro_page`) | Checks on the chosen folder; a test connection; a clear "you are ready" end state |
| Guidance | Help page with steps per phone brand; connect help; result panels that say what to do | Guidance at the moment of failure for the common errors, and a troubleshooting page |
| Documentation | README, website guide and FAQ, CONTRIBUTING, SECURITY, plans | A "how backups are stored" page, a restore-without-the-app page, and an architecture page for contributors |
| Animations | Page fades, the courier and cable, respects Windows "Animation effects" | A small, consistent set of transitions (see phase 5); nothing that costs CPU while idle |

## Not doing, and why

- **A click-through user agreement (EULA).** The GPL lets anyone run the program without
  accepting anything. A click-wrap adds friction and no legal protection the license does
  not already give. The License page and a one-line notice on the last setup step are
  enough.
- **"Remove all edge cases" as a promise.** No program can promise that. Instead: a written
  list of every known edge case with a test for each (phase 6), and every data-loss path
  closed by design (phase 1), so an unknown case can at worst fail loudly, never quietly
  lose data.
- **Animation for its own sake.** Each animation must explain something (a change of page, a
  job's progress, a result arriving) and stop when the app is idle.
- **Anything already ruled out in README's Not planned list**: telemetry, accounts, cloud, starting with
  Windows, reminder pop-ups.

---

## Phase 1: Never lose data (highest priority)

Each item names the code, how the loss happens, and the fix.

### 1.1 A changed file on the phone overwrites the good copy in the backup

- Where: `pull` in `src/backup/adb.rs:1112-1124` (renames the new copy over the old one) and
  `mtp_backup` in `src/backup/mtp.rs` (renames the download over the old file).
- How it loses data: if a photo on the phone becomes damaged, cut short, or encrypted by
  malware, the next backup sees a different size or time and replaces the only good copy.
- Fix: before replacing a file, move the old copy into a dated history folder inside the
  backup (`.history/<date>/<same path>`), then put the new one in place. Group 03 (Backup
  history, draft PR #107) is this feature; land its storage part first, as the minimum,
  and its restore-from-history UI later.
- Test: a file whose contents change between two backups leaves both versions on disk, and
  `checksums.sha256` matches the current one.

### 1.2 Contacts, messages, calls and calendar are replaced by the phone's current state

- Where: the data step in `adb_backup_run`, `src/backup/adb.rs:808-858`.
- How it loses data: a message or contact deleted on the phone disappears from the backup
  at the next run. A phone that signs out of its Google account can return far fewer
  contacts, and that smaller list replaces the full one.
- Fix:
  1. Keep the previous `data/` files in `.history/<date>/data/` (same mechanism as 1.1).
  2. If a new list is much smaller than the old one (for example under half), keep the old
     file, save the new one beside it, and say so in the result panel and report.
- Test: a backup with fewer messages than the last one keeps the old `sms.txt` and
  reports it.

### 1.3 Data files are written in place, not safely

- Where: `save` closure in `src/backup/adb.rs:838-844`, `fs::write` of `renamed.txt`
  (`adb.rs:733`, `merge.rs:510`), `report.txt`, `restore-report.txt`, `contacts-merged.vcf`.
- How it loses data: power cut or crash during the write leaves an empty or half file where
  the last good copy was.
- Fix: one helper, `write_safely(path, bytes)`, that writes `<name>.part`, flushes it to disk,
  then renames over the target. `update_sums` already does this; reuse the same pattern
  everywhere a backup file is written.
- Test: a forced failure while writing keeps the old file whole (same style as the existing
  checksum test).

### 1.4 New files are pulled straight to their final name

- Where: the folder batches in `pull`, `src/backup/adb.rs:1059-1097`.
- How it loses data: a cut cable, Stop, a crash or a power cut leaves a partial file under the
  real name. The next backup copies it again, but until then a restore, export, or the Free
  up space tool could use the broken file.
- Fix: pull each batch into a staging folder on the same drive (`<backup>/.pulling/<n>/`),
  check each file's size, then rename into place. Clean any `.pulling` folder left by a
  crash when the next backup starts.
- Test: stopping mid-batch leaves no partial file under a real name (extend
  `e2e_stop_disconnect_and_duplicate`).

### 1.5 The free-space check is skipped on a first backup

- Where: `free_space(dest)` in `src/backup/adb.rs:743`. `free_space` fails for a folder that
  does not exist yet, so the check returns nothing and is skipped. MTP backups have no
  free-space check at all.
- Fix: use `free_on(dest)` (already in `backup.rs:323`), and add the same check to MTP once
  its walk knows the total.
- Test: unit test that a not-yet-created folder still gets a free-space answer.

### 1.6 Restore can overwrite or delete a file already on the phone

- Where: `restore_files`, `src/backup/restore.rs:334-349` and `476-489`.
- How it harms the phone: "nothing on the phone is replaced" depends on one `find` listing.
  If that listing comes back incomplete without the phone being unplugged (adb hiccup, a
  slow phone, `find` cut short), `adb push` writes over existing files, and the cleanup step
  then runs `rm -f` on any of those whose size does not match.
- Fix:
  1. Refuse to continue when a storage's listing is empty but the phone reports used space.
  2. Right before each push batch, check those exact paths with `stat` and drop any that now
     exist.
  3. Only remove a broken copy if it was confirmed absent immediately before its push.
- Test: emulator test where a file appears on the phone after the listing; it must be left
  untouched.

### 1.7 "Free up phone space" trusts an old checksum for the PC copy

- Where: `chosen_on_phone` in `src/tools.rs:363-381` reads the stored sum; the PC file itself
  is never re-read before the phone copy is deleted.
- How it loses data: if the PC copy was damaged or edited after the backup, the phone's
  original is still deleted and no good copy remains.
- Fix: re-hash the PC file right before deleting; delete on the phone only when the fresh
  hash, the stored hash and the phone's hash all agree. Refuse when the backup folder's
  drive is missing or read-only.
- Test: change one PC copy after backup; that phone file must stay.

### 1.8 Files skipped without telling the user

- Where: `listing` in `adb.rs:586-600` drops unreadable folders (stderr ignored) and names
  with a newline; `is_junk` skips WhatsApp "Sent" media and some caches.
- Risk: WhatsApp "Sent" images can be the only copy once the originals are deleted.
- Fix: count everything skipped and why, and write it in `report.txt` ("Skipped: 3 folders the
  phone would not let us read, 120 WhatsApp sent copies"). Make WhatsApp "Sent" a choice in
  the Choose dialog, default on, since space is cheaper than a lost photo.
- Test: unit test that the report lists skipped counts.

### 1.9 Two copies of the app writing the same backup

- How it loses data: two windows (or the app and a second user) back up into the same folder
  and overwrite each other's checksums and data files.
- Fix: a lock file in each backup folder while a job runs, and a single-instance check at
  start (bring the existing window forward instead).
- Test: a second job on a locked folder is refused with a clear message.

### 1.10 Smaller data-safety items

| Item | Where | Fix |
|---|---|---|
| Duplicate-copy delete is permanent | `delete_copies`, `tools.rs:71` | Move to Recycle Bin like `delete_backup` |
| A phone that does not answer `getprop ro.serialno` over Wi-Fi gets a new folder | `phone_id`, `adb.rs:539` | Fall back to the USB serial seen before, or ask once; never start a silent second full copy |
| MTP backups write no `renamed.txt` | `mtp.rs` | Write it, so restore uses the real phone names |
| MTP compares size only | `mtp.rs:234` | PR #130 fixes this; merge it |
| Files over 4 GB on a FAT32 backup drive fail one by one | folder choice | Detect FAT32 when the folder is chosen and warn |
| Backup folder on OneDrive or another synced folder | folder choice | Warn: files may be moved to the cloud and removed from this PC |
| Backup folder chosen inside another backup, or inside the app's folder | folder choice | Refuse with a reason |
| `report.txt` and `restore-report.txt` are overwritten every run | `report.rs` | Keep the last 10 in `.history/reports/` |

---

## Phase 2: Security

| # | Issue | Where | Fix |
|---|---|---|---|
| 2.1 | Helper token and Wi-Fi QR password come from `RandomState` hashing, which is not documented as a secure random source | `token()`, `helper.rs`; `qr_code()`, `adb.rs:358` | Use Windows' `BCryptGenRandom` through `windows-sys` (already a dependency; only a feature flag is added) |
| 2.2 | The helper APK is written to `%TEMP%` and then installed with every permission granted (`-g`); another program running as the same user could swap the file in between | `start_with`, `helper.rs` | Write to a fresh private folder, open it with no write sharing, check its SHA-256 against the bundled bytes just before `adb install` |
| 2.3 | The helper may stay on the phone with SMS and contacts permissions if the PC crashes and the user never runs a backup again | `Installed::drop`, `helper.rs` | Remove any leftover helper whenever a phone is first seen; the helper also stops and offers to uninstall itself after an idle time |
| 2.4 | Downloaded adb has no check beyond HTTPS | `get_adb_into`, `adb.rs:239` | Check that `adb.exe` carries a valid Authenticode signature from Google before moving it into place |
| 2.5 | Diagnostics include phone serial numbers | `diagnostics`, `report.rs:261` | Replace serials with "phone 1", "phone 2" |
| 2.6 | The debug log (`PB_LOG`) records full file paths | `log_adb`, `adb.rs:504` | Keep it opt-in; say in the log's first line that it holds file names |
| 2.7 | Releases are not code-signed | `release.yml` | Apply to SignPath's free plan for open-source projects; meanwhile add GitHub artifact attestation (free) and show how to check SHA256SUMS on the download page |
| 2.8 | Backups are not encrypted | whole backup folder | Group 04 (draft PR #108). Keep the warning on the setup and Privacy pages until it lands |
| 2.9 | No written threat model | docs | Add `docs/security-model.md`: what the app trusts (the phone, adb, the PC user) and what it does not |

---

## Phase 3: Start-up time and speed

Measure first, then change. No guessing.

### 3.1 Measure

- Add a timing line (only when `PB_LOG` is set) from process start to the first frame.
- Record cold start (after a reboot) and warm start on the release build, three runs each.
- Target: first frame under 400 ms warm on an ordinary laptop.

### 3.2 Likely costs, to confirm by measuring

| Suspect | Where | Change if confirmed |
|---|---|---|
| Fonts: the variable Segoe UI file is read once and loaded as two faces, plus the icon font | `App::new`, `main.rs:309-344` | Share one copy of the bytes; load the semibold face only when first drawn |
| PNG logo decoded at start | `logo_pixels`, `widgets.rs:509` | Decode at build time to raw pixels |
| No release profile | `Cargo.toml` | Add `[profile.release]` with `lto = "thin"`, `codegen-units = 1`, `strip = true`. Smaller exe (now 21 MB), usually faster start |
| First `adb devices` starts the adb server | phone poll thread, `main.rs:385` | Already off the UI thread; confirm the window does not wait for it |

### 3.3 Idle cost

- The phone poll runs every 2 seconds: `adb devices`, then a shell per phone, then MTP
  listing, then `pnputil` when no phone is found. `pnputil` is slow and runs most often when
  nothing is plugged in.
- Change: run `pnputil` only after a USB change or every 15 seconds, and slow the whole poll
  to every 5 seconds when the window is minimised or not focused.

### 3.4 Copy speed

- Merge the open speed PRs: #131 (checksums on several threads), #132 (time left by bytes),
  #130 (MTP modified time).
- Changed files copy one by one (`pull`, "shortcut" comment at `adb.rs:1051`). With the
  staging folder from 1.4, changed files can go in batches too. This was parked as
  "batch-changed-files" for lack of a phone; do it with the emulator.

---

## Phase 4: Setup, guidance and documentation

### 4.1 Setup screen (extend the existing intro, do not replace it)

Steps stay short. Each step shows a tick when done.

1. **Welcome**: what the app does in one sentence; "free, open source, works offline".
2. **Backup folder**: chosen with live checks: free space, drive format (FAT32 warning),
   synced folder warning, external drive note ("unplugging it ends the backup").
3. **Connect**: live status of the phone, the USB debugging steps for the brand, and a
   "Test connection" result. adb download with Google's terms, as now.
4. **Ready**: a summary of the choices, one line "Backups are plain files, not encrypted.
   Privacy and license are in Settings", and "Back up now".

### 4.2 Guidance at the point of failure

For each common error, the message names the cause and one action, with a link to the
matching help section. The list to cover, from the code's own messages: phone unplugged,
not authorised, no adb, disk full, phone storage full, helper refused, "Install via USB"
off, MTP busy (another app has the phone open), cable only charging.

### 4.3 Documents to add

| Document | Where | Content |
|---|---|---|
| Privacy policy | `docs/privacy.html` (website) and README link | Same facts as the in-app page, plus the website itself (no cookies, no analytics), plus contact for questions |
| Terms of use | `docs/terms.html` | Plain summary of the GPL and no warranty; links to the full license |
| How backups are stored | `docs/backup-format.md` | Folder layout, `checksums.sha256`, `renamed.txt`, `.history`, how to check with `sha256sum -c` |
| Restore without the app | guide section | How to copy files back by hand and import `contacts.vcf` and `.ics`, so users are never locked in |
| Troubleshooting | guide section | One entry per error from 4.2 |
| Architecture | `docs/architecture.md` | Modules, threads, the job model, how stop and pause work, for contributors |
| Security model | `docs/security-model.md` | From 2.9 |

---

## Phase 5: Interface polish and motion

Read every UI file in full first (the skimmed ones listed above).

- **Consistency pass**: one spacing scale, one set of result panels, one style for
  confirmations; check every page at 360 px wide and at 120% zoom.
- **Keyboard and screen readers**: overlaps group 15; at least a visible focus ring on every
  control and Enter/Esc on every dialog.
- **Motion**, all switched off with Windows' "Animation effects":
  - page change: existing fade, plus a short slide (150 ms);
  - result panel: fade and rise when a job ends;
  - progress: smooth the bar between updates instead of jumping;
  - success: a single tick animation on the hero when a backup finishes cleanly.
  - Rule: no repaint while idle; `request_repaint_after` only while something moves.
- **Empty and error states**: every list (backups, phones, duplicates, messages) has a
  friendly empty state that says what to do next.

---

## Phase 6: Proving it works

### 6.1 Edge-case list

Keep `docs/edge-cases.md`: each case, what the app does, and the test that proves it. Start
from the 1.0 plan's E1 to E11 and add every item in phases 1 and 2.

### 6.2 Tests to add

- Unit tests for every fix above.
- Emulator end-to-end in CI: GitHub's Ubuntu runners can run an Android emulator, but the
  app is Windows-only. Option: run the Windows build's engine tests against an emulator on a
  Windows runner with nested virtualisation, if available; otherwise keep the emulator run
  as a manual release checklist step. Decide after a trial.
- A "torture" folder on the emulator: 10,000 files, long paths, odd names, a 5 GB file,
  zero-byte files, files that change during the backup.
- Fault injection: kill adb mid-batch, fill the disk mid-batch, unplug mid-restore.

### 6.3 Release checklist

A short `docs/release-checklist.md`: fmt, clippy, tests, emulator e2e, start-up time
measured, a real phone backup and restore, SHA256SUMS checked.

---

## Order of work and pull requests

Each line is one pull request, small enough to review and roll back alone.

| # | Pull request | Phase | Needs |
|---|---|---|---|
| 1 | Merge #130, #131, #132 (already open) | 3 | CI green |
| 2 | Safe writes for every backup file (1.3) | 1 | none |
| 3 | Staging folder for new files (1.4) | 1 | 2 |
| 4 | Free-space fix for first backup and MTP (1.5) | 1 | none |
| 5 | Keep replaced files and data in `.history` (1.1, 1.2) | 1 | 2, agree with draft #107 |
| 6 | Restore never touches an existing phone file (1.6) | 1 | emulator |
| 7 | Free up space re-hashes the PC copy (1.7) | 1 | none |
| 8 | Report what was skipped; WhatsApp Sent as a choice (1.8) | 1 | none |
| 9 | Folder lock and single instance (1.9) | 1 | none |
| 10 | Smaller data-safety items (1.10) | 1 | none |
| 11 | Secure random, helper file check, leftover helper removal (2.1-2.3) | 2 | none |
| 12 | adb signature check, diagnostics redaction (2.4-2.6) | 2 | none |
| 13 | Start-up measurement, release profile, font and poll changes (3.1-3.3) | 3 | none |
| 14 | Batch copy of changed files (3.4) | 3 | 3, emulator |
| 15 | Setup screen checks and ready step (4.1) | 4 | 10 |
| 16 | Error guidance (4.2) | 4 | none |
| 17 | Website privacy, terms, docs pages (4.3, 2.7 notes) | 4 | none |
| 18 | UI consistency and motion (5) | 5 | 15 |
| 19 | Edge-case list, torture tests, release checklist (6) | 6 | ongoing |
| 20 | Code signing (2.7) | 2 | SignPath approval |

PRs 2 to 10 come first: they are the "backup is the top priority" promise. Draft PRs #90,
#91, #107 and #108 touch the same files; decide before starting #5 whether #107 lands first
or is rebased on top.

## Open questions for Mitun

1. History in `.history` grows without limit. Keep everything, or the last N versions per
   file, or ask the user? (Suggest: keep everything; show its size; add a "clean old
   versions" tool.)
2. WhatsApp "Sent" media: copy by default (safer, more space) or skip by default (as now)?
3. Code signing needs an application to SignPath under the project's name. Go ahead?
4. Emulator tests in CI may need a paid or self-hosted Windows runner. Keep them manual
   for now?
