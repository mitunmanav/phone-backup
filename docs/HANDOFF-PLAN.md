# Version 2: hand-off plan

This page is for whoever continues version 2, person or Claude Code, starting cold. Read it
top to bottom once. It says where the work stands, the rules, and exactly how to do the four
steps that are left. Nothing here needs a question answered first.

Read next, in this order: `CONTRIBUTING.md` (code map), `src/lib.rs`, `.cargo/config.toml`,
`tests/it/main.rs`, `docs/VERSION-2.md`, `docs/plans/00-safety-fixes.md`.

## Rules (the owner's, they always apply)

- Work only on the `version-2` branch. Never touch, push to or merge into `main`. Make no other
  branches on GitHub (they can not be deleted from the cloud).
- Every commit is authored and committed as the owner, with the identity already in git config.
  No `Co-authored-by` lines, no AI tool names in any commit, PR or file.
- No new features. Version 2 is "make what exists right, fast and well tested". Ideas from
  GitHub issues wait for a later version.
- Tests read as if a careful person wrote them by hand: one behaviour per test, the name says
  the behaviour in plain words, no filler comments, no sleeps, no tests that restate the code.
- Plan first, build after the owner says "build".
- Dependabot pull requests are never merged (a repo rule blocks them). Close them and make the
  same update as the owner's own commit.

## Where things stand

### Layout

The repo is one library crate plus the window program, as the Rust Book (ch. 11, "Test
Organization") and the Cargo Book ("Cargo Targets") recommend.

| Part | Path | What it holds |
|---|---|---|
| Library | `src/lib.rs` | Lists every module. Needs no window. |
| Window program | `src/app/` | `main.rs`, `jobs.rs` (starts jobs), `events.rs` (job messages), `lifecycle.rs` (close, crash clean-up), `prefs.rs` (settings), `sound.rs`, `ui/` (one file per screen) |
| Jobs | `src/job.rs` | `Msg`, Stop and Pause, `par_map`, keep awake |
| Wording | `src/words.rs` | sizes, counts, "were", "or" lists |
| Disk | `src/disk/` | `Staged` (safe write), `walk` (safe folder walk), `write_whole`, free space, safe names, Recycle Bin |
| Phone | `src/phone/` | adb (`adb.rs`), phone detection (`devices.rs`), Wi-Fi and QR (`wifi.rs`), adb download and updates (`setup.rs`), the Android helper (`helper.rs`) |
| Backup | `src/backup/` | adb engine (`adb.rs`), pulling (`pull.rs`), file names (`names.rs`), files already saved (`local.rs`), personal data (`data.rs`), MTP (`mtp.rs`), checksums, reports |
| Restore | `src/restore/` | files, apps, personal data, phone to phone (`transfer.rs`), pure logic (`items.rs`), temp copies (`scratch.rs`) |
| Library of backups | `src/library/` | list (`mod.rs`), rename/delete/merge (`manage.rs`), versions (`history.rs`), one-file archives (`archive.rs`) |
| Passwords | `src/password/` | sealing (`crypt.rs`), `encryption.json` and keys (`lock.rs`), turning protection on and off (`protect.rs`) |
| Files in a backup | `src/store.rs` | read and write a file whether sealed or plain |
| Exports | `src/export/` | one file per kind: `calendar`, `format`, `photos`, `read`, `text`, `time` |
| Tools page jobs | `src/tools/` | `contacts` (merge), `dupes`, `free` (Free up space), `heic` |
| Android helper | `companion/` | Kotlin app the PC talks to for contacts, messages, calls, calendar |

Each folder's `mod.rs` re-exports its public API by name (no `*` globs), so one look at
`mod.rs` shows what a part offers.

### Shared building blocks

- `disk::Staged`: write a new copy under a reserved name (`.phone-backup-*.part`) beside the
  destination; `commit()` syncs and renames it into place; dropping it removes the copy. Use it
  whenever a half-written file must never appear under a real name.
- `disk::walk(root, skip_dir)`: the one folder walk. Never follows links or junctions, reports
  folders it could not read (`Walk::errors`), skips only this app's staging names.
- `disk::is_staging(name)`: true only for this app's own unfinished copies. A phone file named
  `x.part` or `.hidden` is a real file and is backed up like any other.
- Fakes already in the code: `backup::pull::tests::FakePhone` (implements `pull::Source`),
  `tools::free::Shell` with test stand-ins, and fake helper servers in `phone/helper.rs` tests.

### Test levels today

Defined in `.cargo/config.toml`:

| Command | Runs | Needs |
|---|---|---|
| `cargo quick` | unit tests inside `src/` (`--lib --bins`) | nothing, seconds |
| `cargo medium` | quick + scenario tests in `tests/it/` | nothing, real temp folders |
| `cargo full` | everything, ignored tests too, all failures listed; skips `on_phone::` and `speed::` | internet for `online` tests |
| `cargo phone` | only `on_phone::` tests, one at a time | a phone or emulator you can wipe; set `PB_E2E_SERIAL` |
| `cargo speed` | timing runs | best with `--release` |

`cargo phone` also runs in GitHub Actions: the "Phone tests" workflow (`.github/workflows/phone.yml`),
by hand and every Monday, on emulators with API 34 and API 23 (Android 6). It seeds them with
`docs/e2e-seed.sh` and skips the MTP test. USB, MTP, Windows and anything that needs a tap on
the phone stay on `docs/PHONE-CHECKLIST.md`.

Conventions already used in the code:

- Unit tests: `#[cfg(test)] mod tests` at the end of the file they test.
- Phone tests: `mod on_phone` inside `mod tests`, each `#[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]`.
- Internet tests: `mod online`, `#[ignore = "needs internet"]`.
- Timing runs: `mod speed`, `#[ignore = "timing run"]`.
- Scenario tests: one binary, `tests/it/main.rs`, one file per feature (`backup.rs`, `restore.rs`,
  `library.rs`, `export.rs`, `disk.rs`), shared setup in `tests/it/common.rs`.
- Every temp folder is `tempfile::tempdir()`; no test flips the global Stop flag.

Result on Linux at hand-off: 453 tests pass, 0 fail (369 library unit tests, 59 window app unit tests,
25 scenario tests); 15 are ignored on purpose (phone, internet, timing). fmt and Clippy with
`-D warnings` are clean on Linux and for the Windows target. Windows CI (GitHub Actions) is
green on `cbda133`, the last code commit: formatting, Clippy, tests, the helper app build, the
release build and the test build artifact
(https://github.com/mitunmanav/phone-backup/actions/runs/46874142894, artifact kept until
16 Dec 2026).

## Edge cases fixed in this round

About 130 problems were found by reading every area against the safety plan; nearly all are
fixed, each with a test where one can run without a phone. Commit messages on `version-2`
after `f26e939` say what each fix does for the user.

- **Backup:** Stop or an unplug never leaves half files or wrong checksums (pull into a staging
  folder, rename only whole files, old copy to history first); stable file names across runs
  (`backup/names.rs`); unreadable checksum or rename lists stop the backup instead of being
  overwritten; a cut-short phone listing fails instead of "success"; adb commands have
  deadlines; MTP picks the phone not a camera and treats an unplug as a failure; daylight-saving
  and FAT time rounding; long names and names like `CONIN$` on Windows; QR password from a real
  random source.
- **Restore:** personal data read through the store, so protected backups restore; the helper
  must prove it is ours before the PC trusts a port; no fake "message added" when the helper is
  not the default SMS app; outbox messages never re-sent; links never followed; files with no
  checksum in a checksummed backup are left out and named; one bad name skips one file only.
- **Passwords and library:** lock file saved synced with a backup copy; removing a password
  reaches hidden files; converting never deletes the original before the new copy is on disk;
  Argon2 settings from disk are bounded; archives include hidden files, keep exact times,
  refuse zip-slip, unpack into a staging folder; merge keeps app restores working.
- **Exports and tools:** Free up space checks and deletes each phone file in one phone command;
  exports are real copies, never hard links; HEIC to JPG writes whole, sealed files; merged
  contacts keep different people apart; calendar handles DURATION and EXDATE; UTC dates right on
  every system; a damaged sealed data file fails the export instead of exporting nothing.
- **Window app:** recovery key dialog can not be closed until the key is saved; closing during
  a tool asks first; jobs and tools can not run together; stale messages from an old job are
  dropped; one phone failing does not stop the others; slow work (password checks, scans,
  diagnostics) moved off the window thread; settings checked when loaded.

### Left open (each is small or needs a phone or an owner decision)

- **Two MTP phones at once** (`src/backup/mtp.rs`, `first_phone`): the first phone is used; a
  choice in the app would need a new control, so it waits.
- **Backup walks the folder twice** (`src/backup/local.rs`): `disk::walk`'s `Found` has no
  modified time, so `backup::local::Disk` keeps its own walk. Add `modified` to `Found`, then use
  `walk` there.
- **Personal data result is saved or not saved** (`backup::Summary.data`): "partly saved" needs
  the app to show a third state.
- **SD card renames over MTP** are not recorded: MTP gives no phone path for them. Names still
  stay stable.
- **MTP checksums** are not dropped before a file is replaced; a crash mid-download can leave the
  old sum beside the new copy until the next backup fixes it (`src/backup/mtp.rs`).
- **Split APK sets** (`src/restore/apps.rs`): to drop an app whose splits did not all copy, the
  backup must record each run's APK set first.
- **Phone-to-phone scope** is kept in a process-wide map in `src/restore/transfer.rs`; carrying
  it from the check to the move in `src/app/jobs.rs` is cleaner.
- **Calendar times in a named time zone, and one-off exceptions** (`src/export/calendar.rs`):
  needs a time-zone crate (owner decision) or the helper sending UTC start times.
- **Low-battery warning** is not refreshed during a backup (`src/app/ui/backup_tab.rs`).
- **`build.rs`** doc comment still names `src/backup/helper.rs` (now `src/phone/helper.rs`).

## Step 1: three test levels, done properly

Approved plan: quick = unit tests in each file, seconds, after every change. Medium = feature
tests in `tests/it/` using a fake phone, before a laptop build. Full = slow, Windows-only and
big-file tests, marked so quick and medium skip them, run in CI before a release. One short
command per level. Tests grouped by feature, so removing a feature removes its tests. Plus a
short checklist for a real phone, done by hand.

### 1a. A fake phone for medium tests (the device seam)

Today each part has its own small fake (`pull::Source`, `free::Shell`, helper test servers).
Medium tests need one fake phone the whole library can be driven with.

1. Add `src/phone/device.rs` with a public trait, the only way library code talks to a phone:
   ```rust
   pub trait Device: Send + Sync {
       fn serial(&self) -> &str;
       /// One shell line; Err when it could not run or the phone is gone.
       fn shell(&self, line: &str) -> Result<String, String>;
       fn pull(&self, remotes: &[&str], to: &Path);
       fn push(&self, locals: &[&Path], to: &str) -> Result<(), String>;
       fn install(&self, apks: &[&Path]) -> Result<(), String>;
       fn connected(&self) -> bool;
       /// Why the job must end now: Stop pressed or phone gone.
       fn interrupted(&self) -> Option<&'static str>;
   }
   ```
   and `pub struct AdbDevice { serial }` implementing it with today's `phone::adb` code.
2. Fold `pull::Source` and `free::Shell` into `Device` (same methods). Change the entry points
   in `backup::adb`, `restore::files`, `restore::apps`, `tools::free` to take `&dyn Device`;
   the app builds an `AdbDevice` from the serial. Keep the change mechanical: no behaviour edits.
3. Add `tests/it/common/fake_phone.rs` (turn `common.rs` into `common/mod.rs` first):
   `FakePhone` holds a map of phone paths to bytes, answers the `find`/`stat` listing line the
   backup sends, can be told to "unplug after N pulls" or "stop after N pulls", and records
   what was pushed and installed. Move the unit-test `FakePhone` in `backup/pull.rs` to reuse it
   where possible (unit tests may keep a tiny in-file fake).
4. Write medium scenarios per feature with it, in that feature's file:
   - `tests/it/backup.rs`: first backup of a fake phone; second backup copies only changed files
     and moves the old copy to history; unplug mid-backup keeps the old copies and checksums
     right; a protected backup seals every file.
   - `tests/it/restore.rs`: restore pushes exactly the backed-up files; files without a checksum
     are left out; a version restore pushes that version.
   - `tests/it/tools.rs` (new): Free up space deletes only files whose checksum matches, and
     keeps a file changed on the phone.
   Done when: `cargo medium` runs these with no phone, in under a minute, on Linux and Windows.

### 1b. Full level

1. Big-file tests in `mod big` with `#[ignore = "big files: run with cargo full"]`: a file over
   4 GB through `Staged`, sealing, `archive` (zip64) and checksums, made sparse with
   `File::set_len` so it costs no disk.
2. Windows-only tests stay `#[cfg(windows)]` inside the normal modules (they run in quick on
   Windows). List them in TESTING.md.
3. Change the `full` alias only if a new group needs skipping; `big::` stays included.
   Done when: `cargo full` passes on Windows without a phone.

### 1c. Real-phone checklist

Write `docs/PHONE-CHECKLIST.md`: numbered steps for a phone with data you can lose, each with
what to look for. Use `docs/e2e-seed.sh` to fill it. Start from the list in "Only a real phone
or Windows can confirm" at the end of this page. Also say how to run `cargo phone` against an
emulator (`PB_E2E_SERIAL=emulator-5554`).

### 1d. TESTING.md

One page in the repo root: the five commands and what each runs, where each kind of test goes,
the naming and marking rules above, and how to run one test (`cargo quick -- name`).

Done for step 1 when: the fake phone exists, each feature file in `tests/it/` has scenarios
using it, `cargo full` passes on Windows, TESTING.md and PHONE-CHECKLIST.md exist.

## Step 2: adding or removing a feature without breaking the layout

### Rule

A feature is one folder under `src/` (for example `src/backup/`) with:
- `mod.rs`: a `//!` line saying what the feature does, then the public API re-exported by name.
- its unit tests in each file's `#[cfg(test)] mod tests`;
- one scenario file `tests/it/<feature>.rs` (medium);
- phone tests in `mod on_phone`, slow ones in `mod big`/`mod speed`, internet ones in `mod online`;
- its screen, if any, as one file in `src/app/ui/`.
Shared code that more than one feature needs goes in `disk`, `job`, `words`, `store` or `phone`,
never copied.

Registration: one line in `src/lib.rs` (`pub mod <feature>;`) and one line in
`tests/it/main.rs` (`mod <feature>;`), plus a row in the CONTRIBUTING.md code map. The layout
check below fails if any of the three is missing or left behind.

### Files to make

1. `docs/ADDING-A-FEATURE.md`: the rule above as numbered steps for adding, and for removing
   (delete the folder, the two `mod` lines, the code map row, the screen file and its line in
   `src/app/ui.rs`; run `cargo medium`). Include a short worked example with a made-up name.
2. `templates/feature/`: a copy-ready skeleton, not compiled (nothing references it):
   - `mod.rs`: doc line, one `pub fn` placeholder that returns `Result<_, String>`, explicit
     re-export list, `#[cfg(test)] mod tests` with one example test and an empty `mod on_phone`.
   - `it.rs`: the `tests/it/<feature>.rs` starter using `common::folder()`.
   - `README.md` in the folder: "copy to src/<name>/, rename, register in the two places".
3. `tests/it/layout.rs` (runs in medium, so CI runs it on every push), checks:
   - every `pub mod x;` in `src/lib.rs` is either a folder `src/x/` with `mod.rs`, or one of the
     shared single files (`job.rs`, `words.rs`, `store.rs`);
   - every feature folder has `tests/it/x.rs` and a `mod x;` line in `tests/it/main.rs`, and the
     reverse (no test file for a removed feature);
   - every feature `mod.rs` starts with `//!` and has no `pub use ...::*`;
   - every feature appears in the CONTRIBUTING.md code map;
   - no `.rs` file sits directly in `src/` except `lib.rs` and the shared files;
   - every `#[ignore]` has a reason string, and phone tests sit in `on_phone`.
   Read files with `std::fs` from `env!("CARGO_MANIFEST_DIR")`. Each check is its own test with
   a message that says exactly what to fix.

Done for step 2 when: the guide and template exist, `cargo medium` runs the layout check, and
deleting a `tests/it/x.rs` file on purpose makes it fail with a clear message.

## Step 3: docs and CI

1. `.github/workflows/ci.yml`: replace `cargo test --locked` with
   `cargo test --locked --no-fail-fast` (today one failing binary hides the others' results).
   Keep the rest as is. It runs on every push to `version-2`, on pull requests and by hand (`workflow_dispatch`).
2. `.github/workflows/release.yml` (edit on `version-2` only; it reaches `main` with the 2.0.0
   merge): add `cargo full` after the existing tests, so slow and big-file tests run before a
   release.
3. `docs/VERSION-2.md`: add this round as one row in the table; update the safety tickets table
   (#135-#141 and #144: mostly done in code, see "Left open"; phone tests still needed); replace "Checked on
   this branch" with the new counts and the Windows CI result.
4. `CONTRIBUTING.md`: Development setup lists the five test commands; link TESTING.md and
   ADDING-A-FEATURE.md; check the code map against `src/` (new files: `backup/pull.rs`,
   `backup/names.rs`, `backup/local.rs`, `restore/items.rs`, `restore/scratch.rs`, `export/`,
   `tools/`, `app/events.rs`, `app/lifecycle.rs`, `app/prefs.rs`).
5. Old paths: `build.rs` doc comment says `src/backup/helper.rs` (now `src/phone/helper.rs`);
   `docs/plans/*.md` mention old paths. Fix the comment; plans may stay as history.
6. Delete this page's "Left open" items as they are done; delete the page when version 2 ships.

Done for step 3 when: Windows CI is green on `version-2` and the docs match the code.

## Step 4: report with a test build link

1. Push `version-2`. CI starts by itself for every push to it; `gh run list --branch version-2`
   shows the run for the pushed commit. A newer push cancels an older run still going.
2. When the run is green, its page has the artifact `PhoneBackup-test-build-<commit>` (kept 14 days):
   `PhoneBackup-test-windows-x64.exe` and `PhoneBackupHelper-test.apk`. The helper is signed
   with the debug key, so the app replaces a released helper when it connects.
3. The report says, in plain words: what was fixed, the new layout in one line, the five test
   commands, the phone checklist, and the artifact link from the run page.

## Commands to check on Windows

```powershell
# once
rustup update stable
# Java 21 for the helper app (only if you build it locally)
companion\gradlew.bat -p companion assembleRelease

cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo quick
cargo medium
cargo full
cargo build --locked --release     # target\release\phone-backup.exe

# with a phone or emulator you can wipe
$env:PB_E2E_SERIAL = "emulator-5554"
cargo phone
```

On Linux (cloud), Windows-only code is compiled with
`cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`
(needs `rustup target add x86_64-pc-windows-gnu` and the mingw-w64 gcc and binutils packages).

## Only a real phone or Windows can confirm

Make these the core of `docs/PHONE-CHECKLIST.md`. Use a phone or emulator you can wipe.

- **Backup:** files arrive whole through `.phone-backup-pulling.part` and it is gone afterwards
  (also an old `.pulling` folder); the phone listing on Android 12 and later with folders the
  phone refuses; a failing app list is reported; MTP picks the phone, not a camera; unplug
  during an MTP backup; adb answers slowly while its server starts; FAT or exFAT drive times
  and the daylight-saving hour; QR pairing; a locked phone shows why sizes could not be read.
- **Restore and phone to phone:** the helper proves itself; adding messages is refused until it
  is the default SMS app, and a refusal of that role; calendar events with no end; batched
  sealed files keep their dates; apps install without replacing one already there; Pause for
  over a minute.
- **Tools and exports:** Free up space on Android 6 or older (line length) and with a file
  changed on the phone between check and delete; unplug while it deletes; HEIC to JPG on real
  HEIC photos keeps Exif; scrcpy found on PATH.
- **Passwords and saved backups:** read-only files when a password is turned on or off; deleting
  to the Recycle Bin; archives open in 7-Zip and Explorer with the right times.
- **Window:** close during a zip, HEIC or duplicate search (and "Close anyway"); temp copies
  cleaned after a crash; the PC stays awake during a long tool; Wi-Fi with a late answer and an
  IPv6 address; two phones, one failing; sizes read again 30 seconds after Stop; a big locked
  video from the Read page; very long and network (UNC) folders; diagnostics with a hung adb;
  the unlock dialog when an export or tool finds the backup locked.
- **All phone tests at once:** `cargo phone` against an emulator.
