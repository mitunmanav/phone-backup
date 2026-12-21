# 18 Backup screen and waiting

**Release:** 2.1.2 · **Branch:** `dev/2.1.2`, or a `claude/...` branch · **Depends on:** nothing · **Size:** medium

## Why

A tester on a Samsung A14 tried 2.1.1 after reporting the contacts hang in issue #161. The
contacts step itself now takes a couple of minutes, so that fix held. What went wrong this time:

- With everything picked, the backup sat at its reading step for a long time with no progress.
- With only Contacts picked, it spent about five minutes doing something with no progress, then
  backed up contacts and calendar, still with no progress.
- The PC said a helper app goes on the phone, and he waited for a prompt on the phone that never
  came.
- He asked for the phone to be kept awake during a backup, which the app already tries to do.

Checking the code and every screen (debug build, `PB_FIXTURE`) found 24 issues. Most are about
what the screen says and what the app does silently before copying. The copy engine itself is
not at fault.

## The 24 issues

| # | Issue | Where | Step |
|---|---|---|---|
| 1 | The Contacts tile also backs up calls, texts, picture messages and calendar; only the small grey line "Texts, calls, more" says so | `backup_tab.rs:17`, `adb.rs` `QUERIES` | 6 |
| 2 | Backup has one switch for all personal data; restore already picks each kind (`Pick.personal`) | `backup/mod.rs` `Pick` | 6 |
| 3 | On connect, the app lists every file on the phone to show sizes, whatever is picked | `backup_tab.rs` `measure`, `adb.rs` `read_sizes` | 3 |
| 4 | That listing is not stopped when a backup starts, so both read the phone at once; each of its commands may run 5 minutes | `jobs.rs` `later`, `adb.rs` `MEASURE_MOST` | 3 |
| 5 | A contacts-only backup still walks the whole backup folder on the PC, reads the checksum file and every past run record | `adb.rs` `adb_backup_run` | 2 |
| 6 | The screen says only "Starting…" during that PC reading | `jobs.rs` `begin` | 4 |
| 7 | A full backup lists the phone a second time, after the connect-time listing | `adb.rs` `plan_storage` | 3 |
| 8 | No count while the phone's file list is read | `backup/listing.rs` | 4 |
| 9 | Saving contacts, calls, messages and calendar shows one line of text, no progress | `adb.rs` `save_personal` | 5 |
| 10 | Personal data is read last; by then the phone may have locked, and the helper asks for an unlocked phone. Whether a lock breaks it is not proven | `adb.rs` `adb_backup_run` | 7 |
| 11 | Keep-awake ("Stay awake while charging") works only while the phone charges, and fails silently | `phone/awake.rs`, `jobs.rs` | 8 |
| 12 | File transfer backups get no keep-awake at all | `jobs.rs` | 8 |
| 13 | The helper's keep-screen-on notice is used by restore and transfer, not backup | `restore/takeover.rs`, `NoticeActivity.kt` | 8 |
| 14 | The helper card's headline "Tap Install on your phone" promises a prompt most phones never show | `phone/helper.rs` `INSTALLING`, `backup_tab.rs` | 9 |
| 15 | "Check file contents" (re-reads every file) sits at the bottom of the choose window, and the main page never shows it is on | `backup_tab.rs` | 10 |
| 16 | The button says "Choose folders…", the window says "Choose files to back up" | `backup_tab.rs` | 10 |
| 17 | A folder's size counts only ticked types, so with none ticked every folder shows 0 KB | `backup/mod.rs` `tally` | 10 |
| 18 | Unticking every folder silently keeps "Files not in a folder" ticked, and every tile says "None found" | `backup_tab.rs` | 10 |
| 19 | The bottom bar says "About 0 KB" with Contacts picked | `backup_tab.rs` | 11 |
| 20 | Photos, Videos, Music, Documents and Other files can be picked in two places: the tiles and the choose window | `backup_tab.rs` | 11 |
| 21 | The line under the tiles, "Only files not in a folder. No files.", does not read for a normal user | `backup/mod.rs` | 11 |
| 22 | "Back up now" stays on with nothing to copy, with no word on what will happen | `backup_tab.rs` | 11 |
| 23 | Older versions are removed after each backup with no message (usually quick) | `jobs.rs`, `library/prune.rs` | 4 |
| 24 | The time the app takes to get ready has never been measured on a big real backup | — | 1 |

## Design

- **Measure before speeding up.** Step 1 times each part of getting ready. Steps 2 and 3 remove
  work that is never needed whatever the numbers say; anything further waits for the numbers.
- **Read only what was picked.** No phone listing when photos, files and apps are all off. No
  walk of the whole backup folder when only personal data is picked: only `data/` is read.
- **One reading of the phone at a time.** Starting any job ends the connect-time listing
  (its adb process is killed); its sizes are read again after the job, as today. Reusing the
  connect-time listing for the backup is left out: a listing from minutes ago could miss new
  files, and safety comes first.
- **Never silent.** Every step longer than a moment says what it is doing, with a count when it
  has one: "Checking the backup on this computer… 12,400 files", "Reading the file list on
  A14… 8,200 files found", "Saving contacts (1 of 4)…", "Saving picture messages: 120 of 800",
  "Removing older versions…".
- **Personal data split in four:** Contacts, Call history, Messages (texts and picture
  messages) and Calendar, matching restore's `PERSONAL`. `Pick.personal` is used for backup
  too and saved in the settings; old settings with personal data on load as all four on. A kind
  left out keeps its last copy in the backup and is never counted as gone. The helper goes on
  the phone only when one of the four is picked.
- **Personal data first** (step 7): read while the user is at the phone, before the long file
  copy. Owner's go needed before this step: it changes the order of a backup.
- **Keep-awake that tells the truth.** Before a backup, the app reads whether the phone is
  charging (`dumpsys battery`). Not charging, on Wi-Fi or in File transfer mode, the page says
  so: "Your phone may lock during the backup. Plug it into a charger, or set the screen timeout
  to its longest." Whether to also keep the screen on with the helper's notice during a backup
  (works without charging, but puts the helper on the phone for every backup) is the owner's
  choice in step 8.
- **One place for each choice.** Types live on the tiles; the window keeps folders, single
  files, size and checking, and is called the same as its button. Options that slow a backup
  show on the main page while they are on.

## Phases

The steps are built in four phases, each in its own session, one after another:

1. **Waiting and reading:** steps 1, 2, 3, 4 and 5 (issues 3 to 9, 23, 24).
2. **Personal data, helper and keep-awake:** steps 6, 8 (the honest parts only) and 9 (issues
   1, 2, 11, 12, 14).
3. **Choose window and bottom bar:** steps 10 and 11 (issues 15 to 22).
4. **Personal data first and the real phone:** step 7 if the owner approves it (issues 10, 13),
   and step 12: the phone checklist and release notes.

## Steps

Each step is one commit that passes `cargo fmt`, `cargo clippy -D warnings` and `cargo medium`,
and leaves the app usable.

1. **Measure getting ready** (issue 24). A `speed::` test times each part of the start of a
   backup on a made-up backup of 100,000 files and 50 past runs: the folder walk, the checksum
   file, the run records, the end-of-run checksum save and the removal of older versions. The
   phone checklist gets a manual step: time connect-to-copy on a real phone with a big backup.
   Done when the numbers are written in this plan.
2. **Contacts-only skips the PC walk** (issue 5). With photos, files and apps all off, the
   backup reads only `data/` and the checksum lines under it. A scenario test counts the walks
   (`disk::count_walk`) and proves files outside `data/` are neither read nor marked gone.
3. **One phone reading at a time** (issues 3, 4, 7). No connect-time listing while photos, files
   and apps are all off. Starting any job ends a running listing. A scenario test with the fake
   phone proves no listing runs beside a backup.
4. **Say what getting ready is doing** (issues 6, 8, 23). Status lines with counts for the
   folder walk, the phone listing (lines counted as they arrive) and removing older versions.
   Tests on the messages a backup of the fake phone sends.
5. **Progress while saving personal data** (issue 9). "Saving contacts (1 of 4)…" and a
   progress bar over the kinds; picture message attachments counted one by one. Tests on the
   messages.
6. **Split personal data in four** (issues 1, 2). Four tiles: Contacts, Call history, Messages,
   Calendar. `Pick.personal` for backup, saved in the settings, old settings migrated. Scenario
   tests: only the picked kinds are read and written; a kind left out keeps its last copy; no
   kind picked means no helper.
7. **Personal data first** (issue 10). After the owner's go. Personal data is saved before the
   file listing and copy; checksums stay right whatever order, proven by the existing checksum
   scenario tests plus one for this order. Built: the checksums of `data/` are saved as soon as
   personal data is, so a backup with both picked saves the checksum file once more, about
   0.15 s on the made-up backup of Step 1 numbers.
8. **Keep-awake that tells the truth** (issues 11, 12, 13). Charging read before the backup and
   every few minutes; a warning on the page when the phone may lock; `stay_awake` failing is
   shown, not dropped. The owner chooses whether the helper's notice also keeps the screen on
   during a backup. Tests with the fake phone for charging, not charging and a setting the phone
   refused.
9. **Helper message that matches the phone** (issue 14). Headline "Installing the helper app";
   body "Most phones show nothing. If yours asks, tap Install." Same words in the status line.
   UI text test.
10. **Choose window cleanup** (issues 15, 16, 17, 18). Button and window share one name.
    "Check file contents" shows on the main page while on ("Checking every file: slower").
    Folder rows show the folder's whole size. Unticking the last folder says what happens
    instead of keeping a hidden tick. UI text tests, and a `PB_FIXTURE` screenshot of the window.
11. **Tiles and bottom bar say what will happen** (issues 19, 20, 21, 22). Type ticks leave the
    window. The line under the tiles is plain ("All folders", "Only DCIM and Download").
    The bottom bar names what will be backed up ("Contacts and calendar", "About 3.2 GB and
    contacts"). With nothing picked, "Back up now" is off and says why. UI text tests and
    screenshots.
12. **Real phone and release notes.** Phone checklist steps for the new messages and warnings
    (each marked auto or manual), a run recorded in `docs/checklist-runs/`, and release notes
    in plain words.

## Step 1 numbers

`cargo test --release --lib -- --ignored --nocapture backup::adb::tests::speed::` (`ready`),
three runs on the owner's Windows PC (NVMe drive, files just written so partly cached), middle
number of each part, on a made-up backup of 100,000 files and 50 past runs:

| Part | Time |
|---|---|
| Walk of the backup folder (`Disk::read_and_clean`) | 0.18 s |
| Checksum file read (`load_sum_file`) | 0.10 s |
| Run records read at the start (`Recorder::start`, which reads the checksum file again too) | 0.12 s |
| Run records read at the end to note what is gone (`gone_from`, `Recorder::gone`) | 0.07 s |
| Checksum file saved at the end (`write_sums`) | 0.15 s |
| Removing the 10 oldest versions (`prune`) | 0.34 s |

Together under one second. On a slow or spinning drive, or with Defender reading each file for
the first time, these could take ten times longer, still far short of the minutes the tester
waited. So the waits are on the phone's side: the connect-time listing, each of whose commands
may run five minutes (`MEASURE_MOST`) and which read the phone beside the backup (step 3), the
backup's own listing (step 4) and saving personal data (step 5). No slow part outside steps 2
to 4 showed. Checklist step 119 times connect-to-copy on a real phone.

## Not in this group

- Reusing the connect-time listing for the backup (see Design).
- Changing the copy engine or the temporary-copy safety: they are not the cause.
