# Testing

Five commands, one per level. Each is a shortcut for `cargo test` with the right options,
defined in `.cargo/config.toml`.

| Command | Runs | Needs | When |
|---|---|---|---|
| `cargo quick` | unit tests inside `src/` (library and window program) | nothing; seconds | after every change |
| `cargo medium` | quick, plus the scenario tests in `tests/it/` and the layout check | nothing; real temp folders and a fake phone; about 40 seconds on a Windows PC after a change | before every commit |
| `cargo full` | everything, ignored tests too, every failure listed; skips `on_phone::`, `speed::` and the manual sound test | internet for the `online` tests | before a release; the Release workflow runs the same tests |
| `cargo phone` | only the `on_phone::` tests, one at a time | a phone or emulator you can wipe, `PB_E2E_SERIAL` set | before a release, by hand; Release runs them on emulators too and publishes nothing if one fails |
| `cargo speed` | only the `speed::` timing runs, in a release build, one at a time so they do not slow each other; each prints its numbers | a quiet computer | when a change may be slow |

GitHub runs `cargo phone` too, on every push to any branch (except Dependabot's) that changes
more than `docs/`, the site check's files or `README.md` (but `docs/e2e-seed.sh` still counts),
and every Monday and by hand: the "Phone tests" workflow (`.github/workflows/phone.yml`) on
Android emulators with API 34 and API 23 (Android 6), each with a small SD card. It seeds them
with `docs/e2e-seed.sh` and skips the MTP test (no USB file transfer on an emulator), the pending
picture message test (needs a tap on the phone), and the line-break filename test.

Also before a commit: `cargo fmt --all` and `cargo clippy --all-targets -- -D warnings`. On
Linux, the Windows code is checked with
`cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.

## Running one test

Give part of its name after `--`:

```sh
cargo quick -- quotes_shell_paths
cargo medium -- restore::a_version_restore
cargo test --test it -- tools::            # every scenario of one feature
```

One phone test, by its full path (`cargo phone` itself runs them all):

```sh
PB_E2E_SERIAL=emulator-5554 cargo test -- --ignored --exact backup::adb::tests::on_phone::history_keeps_every_version
```

Add `--nocapture` after `--` to see what the test prints.

One timing run (`cargo speed` itself runs them all):

```sh
cargo test --release --lib -- --ignored --nocapture disk::staging::tests::speed::
```

While trying ideas out, `cargo try-speed` runs one of the library's timing runs in a build that
takes about 20 seconds after a change, not 4 minutes:

```sh
cargo try-speed checksums::tests::speed::sums
```

It leaves out whole-program optimization, so the app's own code can take up to 1.5 times as long:
compare its numbers only with each other. Numbers to keep come from `cargo speed`.

## Timing runs

`cargo speed` runs every `mod speed` test. Each prints a line that starts with its short name,
which `docs/plans/17-speed.md` uses in its Targets table:

| Name | What | In |
|---|---|---|
| `sha` | SHA-256 of a 1 GiB file, one thread | `src/backup/checksums.rs` |
| `sums` | `write_sums` and `load_sums` with 200,000 lines | `src/backup/checksums.rs` |
| `verify` | hashing 50,000 new small files, then Verify of them | `src/backup/checksums.rs` |
| `runjson` | a `run.json` of 200,000 files read, saved and read; peak memory | `src/library/history.rs` |
| `runs` | `runs` and `versions` over 20 versions; peak memory | `src/library/history.rs` |
| `walk` | `disk::walk` of 50,000 files | `src/disk/walk.rs` |
| `links` | `no_link_below`, per call | `src/disk/mod.rs` |
| `small` | 4 KiB files written safely (`write_whole`) and plainly | `src/disk/staging.rs` |
| `psync` | flushing fresh 4 KiB files on 1, 4, 8 and 16 threads | `src/disk/staging.rs` |
| `floor` | the least a small file costs, step by step (made, written, flushed, closed, renamed; read back), in two folder layouts on 1 and 16 threads | `src/disk/staging.rs` |
| `poll` | the wait the adb command runners add over `Command::output` | `src/phone/adb.rs` |
| `parnone` | `par_map_on` of an empty list, per call | `src/job.rs` |
| `send` | 1 GiB sent over an adb sync connection to a local listener | `src/phone/wire.rs` |
| `courier` | one frame of the courier walking, drawn when he asks | `src/app/ui/courier.rs` |
| `helper` | 100,000 text messages from the helper saved as text and JSON, and a restore's requests | `src/phone/helper.rs` |
| `ready` | what a backup reads and writes on this computer around the copy, on a backup of 100,000 files and 50 past runs | `src/backup/adb.rs` |

Each writes its files in a fresh folder, so Defender looks at new files the same way each run.
Run it three times and take the middle number. `runjson` and `runs` start a process of their
own, so the peak memory they print is theirs alone.

### Timing the window

`measure-window.ps1` starts the window program, samples it from Windows' own performance
counters, then stops that one process by its ID. It runs six cases three times each and prints
the middle numbers: the release build idle with the graphics engine it chooses (DX12) and with
its fallback, OpenGL (`WGPU_BACKEND=gl`); the debug build idle; and the debug build showing a
backup running (`PB_FIXTURE="many busy frames"`) with each engine, and minimized. In the debug
build the word `frames` prints a line for each frame drawn, from which it counts redraws a
second. Close the app first, keep the screen on and unlocked (a locked or covered window draws
less), and build both programs:

```powershell
cargo build --release
cargo build
powershell -ExecutionPolicy Bypass -File measure-window.ps1
```

It takes about fifteen minutes. Leave the computer alone meanwhile, or the numbers include what
else ran.

## Test builds

`cargo test` optimises only the crates named under `[profile.test.package]` in `Cargo.toml`: the
ones the tests lean on. The window's crates are built plainly, so a build from nothing takes
under two minutes on 4 cores, not five. When a new dependency makes tests slow, add it there.

On GitHub, a branch finds no built crates: GitHub lets it read only its own and `main`'s, and
`main`'s are deleted after a week without a run. So its checks build everything, each time. Two
things keep that short: the list above, and on Windows two jobs side by side, "Windows tests"
(the library and the scenarios, built without the window) and "Windows window tests".

## Where each kind of test goes

| Kind | Where | Marked |
|---|---|---|
| Unit (quick): one function or one file | `#[cfg(test)] mod tests` at the end of the file it tests | nothing |
| Scenario (medium): several parts on real folders, with the fake phone | `tests/it/<feature>.rs`, one file per feature folder of `src/`, listed in `tests/it/main.rs` | nothing |
| Needs a real phone or emulator | `mod on_phone` inside the file's `mod tests` | `#[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]`, plus a numbered step in `docs/PHONE-CHECKLIST.md` |
| Needs the internet | `mod online` inside `mod tests` | `#[ignore = "needs internet"]` |
| Big files (over 4 GB) | `mod big` inside `mod tests` | `#[ignore = "big files: run with cargo full"]` |
| Timing run | `mod speed` | `#[ignore = "timing run"]` |
| Property (a rule tried on made-up inputs) | `proptest!` in the file's `mod tests`, 1,000 cases; the same test in `mod many`, 100,000 | nothing; `#[ignore = "100,000 cases: run with cargo full"]` in `mod many` |
| Windows only | in the normal `mod tests` | `#[cfg(windows)]`; runs in quick on Windows, and in Windows CI |

The layout check (`tests/it/layout.rs`, part of medium) fails when a feature has no scenario
file, an ignored test gives no reason, or a phone test is outside `on_phone`. Its message says
what to fix.

## Property tests

Seven rules every backup rests on are tried on thousands of made-up inputs each
([proptest](https://docs.rs/proptest)), because hand-picked examples kept missing names and
checksums that went wrong:

| Rule | In |
|---|---|
| A path accepted from a backup stays inside it and keeps its name on Windows | `src/disk/path.rs` |
| Every phone file gets its own Windows name and keeps it at the next backup | `src/backup/names.rs` |
| Saved checksums read back, and no line leads outside the backup | `src/backup/checksums.rs` |
| A sealed file opens as it was, and not at all with one byte changed or missing | `src/password/crypt.rs` |
| A restore remembers all its own temporary folders and names no others | `src/restore/publish.rs` |
| Pruning takes only the oldest versions and changes none it keeps | `src/library/history.rs` |
| An archive opens strictly inside its folder or not at all | `src/library/archive.rs` |

`src/disk/odd.rs` makes the names: letters that differ only in case, device names, this app's
own endings, marks Windows refuses. On Windows, two names are one file when Windows' own table
of capital letters says so.

When one fails, it prints the smallest input that breaks the rule and saves its seed in
`proptest-regressions/`, which every later run tries first. Commit that file, and also write the
input as a named test of its own beside the property: a seed means something else once the way
inputs are made changes.

## Fuzzing

Seventeen fuzz targets in `fuzz/fuzz_targets/` feed random input to the code that reads what a
phone answers or what a backup holds. None may crash or hang, whatever comes in. CI builds them
all on every push; the "Fuzz" workflow builds them once, then runs each for ten minutes every
Monday, and by hand for as long as asked. They need Linux and nightly Rust to run;
`cargo check --manifest-path fuzz/Cargo.toml --bins` checks them on any computer.

A run starts from the inputs earlier runs kept (the `fuzz-corpus-<target>` file of the last run,
for 90 days) and from `fuzz/seeds/<target>/`, small real files for formats random input would
hardly ever hit on. The archives there have the password `password`.

`fuzz/Cargo.lock` keeps the versions of `Cargo.lock`, so the parsers are fuzzed as they ship. The
layout check fails when the two differ and says how to bring them in step.

To add a target: a `#[cfg(feature = "fuzzing")]` function beside the code it tries, a file in
`fuzz/fuzz_targets/`, a `[[bin]]` in `fuzz/Cargo.toml` and its name in `fuzz.yml`. The layout
check fails when one is missing. A crash it finds gets its own named test beside the code.

## Line coverage

Each CI run shows how many of the library's lines the tests reach: open the run on GitHub, and it is
under "Linux coverage" on the Summary page, with the files that have the most lines no test reaches. It
is there to show where tests are missing. It is a report only: no run fails because of it.

It comes from the Linux coverage job, so the window program (`src/app/`) and code only Windows compiles are
not in it, and lines that only a phone test reaches count as not reached. The tests' own lines are
left out (`.github/coverage.awk`), as nearly all of them run and would raise the figure.

## Cutting a job off at every step

Four jobs that must never lose a file are run once for each step they have, each time with that
step going wrong, so no step is left out because nobody thought of it:

| Job | What goes wrong | In |
|---|---|---|
| Backup | the cable is pulled, or Stop is pressed, at each pull | `tests/it/backup.rs` |
| Restore | the cable is pulled at each push, or before each shell line, or another app saves a file before each one | `tests/it/restore.rs` |
| Turning a password on or off, and recording older versions | each write, sync, move or delete on this computer fails, alone or with all after it | `src/password/protect.rs`, `src/library/history.rs` |
| Free up space | the cable is pulled, or another app saves a photo, before each shell line; the phone switches off after each command of a delete | `tests/it/tools.rs` |

After each cut the test checks that nothing is lost or half there, then runs the job again and
checks that it finishes. The loop ends at the first run that was not cut, so a step added to a
job later is tried too.

Steps on this computer are counted in `src/disk/staging.rs`: `disk::cut_off(n, after, || job())`
makes step number `n` fail. It is there only in this crate's own unit tests, never in the app and
not in `tests/it/`, so a test that uses it sits beside the code it tests. A job that deletes or
moves files with `disk::delete` and `disk::rename_patiently` has those steps counted.

### Killing the app at every step

A step that fails still gives the job an error, and the job tidies up after itself. A crash or Task
Manager does not. So two small jobs are also killed at each of their steps: the test runs the job
in a process of its own (`disk::Killable`), which ends at step number `n` with nothing tidied.
Then the test starts again on what is left, once for each of the two things the user may do next:

| Job | What the user does next | In |
|---|---|---|
| Turning a password on or off | finishes the change, or undoes it | `src/password/protect.rs` |
| Restore | restores to the same phone, or to another phone first | `src/restore/publish.rs` |

Right after the kill every copy of a file must open and hold what it held, the password must open
the backup, no file on the phone may be replaced or half there, and every folder left on the phone
must be on the backup's list. After the next job the change must be whole, with nothing left over.
For the restore, the phone is a folder on this computer, so it outlives the killed app, and each
thing done to it counts as a step too (`disk::cut_here`).

This plays out an app that dies, not a power cut that loses what Windows had not yet written to the
drive.

## The fake phone

`tests/it/common/fake_phone.rs` holds `FakePhone`, a phone made of files in memory. It
implements `phone_backup::phone::Device`, the trait the library uses for every phone, so a
scenario passes `&phone` where the app passes an `AdbDevice`.

```rust
let phone = FakePhone::new();
phone.put("/sdcard/DCIM/a.jpg", "photo");                 // dated TIME
phone.put_at("/sdcard/DCIM/a.jpg", "edited", TIME + 60);  // changed later
phone.add_app("com.example", &[("base.apk", "installer")]);
phone.unplug_after_pulls(1);   // or stop_after_pulls(1), or unplug() now
phone.unplug_after_pushes(1);  // the next push but one copies half; plug_in() reconnects
phone.stop_after_pulls(1); phone.clear_stop();  // Stop, then the user starts the next job
phone.unplug_after_lines(2);   // gone before the third shell line from now
phone.save_after_lines(2, "/sdcard/DCIM/a.jpg", "new");  // another app saves before that line
phone.switch_off_after_delete_commands(4);  // off midway through Free up space's deletes
phone.save_during_push("/sdcard/DCIM/a.jpg", "new");  // another app saves while a push runs
phone.break_pushes();          // pushes copy half; stick(path): rm cannot remove it; mend()
phone.push_only();             // no direct way: files go by push, through plain copies if sealed
phone.fail_direct_sends();     // the direct way fails for each file sent, so each goes by push
phone.break_pull("/sdcard/DCIM/a.jpg");    // pulls of that file copy half, until mend()
phone.save_during_pull("/sdcard/DCIM/a.jpg", "new", TIME + 60);  // changes while it is pulled
phone.change_before_stream("/sdcard/DCIM/a.jpg", "new");  // changes as a tar stream starts
phone.cut_answers("ls /storage");  // answers to lines starting so lose their last line
phone.cut_answers("stat -f"); phone.cut_answers("df -k");  // free space not said
phone.cut_answers_to("mv ");   // answers to lines holding this lose their last line
phone.read_only("/storage/1234-AB");  // nothing can be made or saved there
phone.set_android_id("b2");    // another phone with the same model and serial number
let root = back_up(&phone, dest.path());                  // common.rs: files only
```

It answers the shell lines backup, restore and Free up space send (listing, `stat`,
free space by `stat -f` and `df -k`, `sha256sum`, the delete line, `rm`, `pm list packages`,
...), and records what the job did:
`pulls()`, `pushed()`, `files_pushed_from_disk()`, `installed()`, `shell_lines()`, `file(path)`,
`time(path)`, `paths()`.
A line it does not know prints nothing. A restore sends files to it the direct way (`Device::send`),
as to a phone through the adb server, unless `push_only` or `fail_direct_sends` says otherwise.
A backup pulls from it as from a phone the adb server reaches: each copy with its checksum,
and a folder's small files in one `tar` stream, split by the app's own code (`streams()` counts
them). A phone set up to cut, stop, break or change a pull copies each file alone.

`FakePhone::with_helper()` also runs the helper app: `tests/it/common/fake_helper.rs` answers
on this computer the way `companion/` answers on a phone (same lines, same fields, same
rules for what an insert keeps), and picture-message parts are read with `content query` as on
a phone. Add personal data with `add_contact`, `add_call`, `add_event`, `add_text` and
`add_picture_message`; read it back with `contacts()`, `calls()`, `events()`, `texts()` and
`picture_messages()`. A plain `FakePhone::new()` has no helper, so scenarios without personal
data pick `common::files_only()`.

The transcripts in `tests/it/data/helper-protocol/` hold the fake and the helper to the same
protocol: `helper_protocol` in `tests/it/phone.rs` replays each one against the fake, and the
helper's JVM test `TranscriptTest` replays the same files against its `Protocol.kt`. A change to
what the helper says fails one of them until the transcripts, the fake and `companion/` agree,
so change all three in the same commit (see the README beside the transcripts).

Unit tests inside `src/` cannot reach `tests/it/`; a file that needs a phone there keeps a tiny
stand-in of its own (see `backup/pull.rs` and `tools/free.rs`).

## Rules for every test

- A bug fix starts with a test that fails because of the bug; the fix then makes it pass.
- One behaviour per test. The name says it in plain words, as a snake_case sentence:
  `a_restore_never_replaces_a_file_already_on_the_phone`.
- Arrange, act, assert, with a blank line between; no comments that repeat the code.
- Folders come from `tempfile::tempdir()` (`common::folder()` in scenarios), so they are
  removed even when the test fails.
- No sleeps, no real phone, no internet outside the marked groups.
- It can fail: name the wrong edit to our own code that it alone would catch. Not worth a test:
  what the compiler already proves, what a library does, exact words or constants copied from the
  code, a helper of the tests, and a removed feature that is still gone.
- A test listed in [docs/good-tests.md](docs/good-tests.md) has caught a real mistake. It stays.
- Outside `on_phone`, no test sets the global Stop or Pause flag: tests run side by side. The
  fake phone's `stop_after_pulls` stands in for Stop.
- A password test calls `password::forget(root)` at the end.

## Linux build

The Linux version is still being built. On Linux, `./build-helper.sh` builds the phone helper and
then the release program with it inside, as `build-helper.ps1` does on Windows: it makes
`target/release/phone-backup`. It needs the same Java and Android SDK, from Android Studio for
Linux. Checking the Windows code from Linux (see the start of this file) also needs the MinGW
compiler for the program's icon: `sudo apt install gcc-mingw-w64-x86-64` on Ubuntu or Debian.

## Store package

To check the Microsoft Store package on Windows (needs the Windows SDK, and the Android SDK for
the phone helper):

```powershell
$env:PB_REQUIRE_HELPER = 1
powershell -ExecutionPolicy Bypass -File build-helper.ps1
powershell -ExecutionPolicy Bypass -File packaging\msix\build.ps1
```

`build-helper.ps1` builds the phone helper and then the release exe with it inside;
`PB_REQUIRE_HELPER` stops the build if the helper is missing, so the package never lacks it. This makes `dist\PhoneBackup-<version>-x64.msix`. Then, in an administrator PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File packaging\msix\test-install.ps1
```

It signs a copy with a throwaway certificate, installs it, checks the app starts from the
package, and removes the app and the certificate again. Add `-Keep` to try the app from the
Start menu before it is removed.
