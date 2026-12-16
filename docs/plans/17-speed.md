# 17 Speed

**Branch:** the `dev/X.Y.Z` branch of its release, or a `claude/...` branch · **Depends on:** nothing · **Size:** large

## Why

The owner's goal: make the app itself up to 100 times faster and lighter, and transfers up
to 25 times faster, without giving up anything it does or any check it makes. These are
stretch targets. Each phase is built, then measured, and the next phase is chosen from the
numbers, not from this page.

The starting numbers come from the performance audit of `dev/2.1.1` at commit `35cac7d`
(the audit file and the GPU runs of 2026-12-14, on a Core Ultra 9 laptop with an NVMe drive
and Defender on). Transfer speed over a real cable was not measured yet: phase 0 does that.

## What must not change

Every phase keeps all of these. A change that needs to break one is dropped, not argued for.

- Every file is flushed to the drive before it takes its real name.
- Every file is checked by SHA-256; `checksums.sha256` keeps its format and still works
  with `sha256sum -c`.
- The backup stays a plain folder of plain files. No packs, no chunks, no database.
- Link checks, staging names, crash recovery and the "all together or not at all" rules for
  app installers stay.
- Sealed backups keep their format byte for byte; old sealed files still open.
- The helper app is removed after each job, as now.
- Android 6 and every way in (USB, Wi-Fi, MTP) keep working. A faster way that an old
  phone lacks falls back to today's way on that phone.
- Nothing is taken out of the window: same screens, same animations, same look.
- Windows Defender is never turned off or told to skip a folder.

## Targets

"Now" is measured unless it says otherwise. "Stretch" is the goal. "Known floor" is the best
a measurement already showed is possible, where there is one.

| What | Now | Stretch | Known floor | Measured by | After phase 8 |
|---|---|---|---|---|---|
| Computer work per small file in a backup | 3.7 to 4.0 ms | 0.04 ms (100×) | flush alone 0.37 ms on 4 threads; not tried with more | `restore::speed` 20,000-file test | not changed by phase 8 |
| 20,000 small files, fake phone: backup | 74.5 to 79.3 s | under 1 s | not known | same | not changed by phase 8 |
| 20,000 small files, fake phone: restore | 55.9 to 60.1 s | under 1 s | not known | same | not changed by phase 8 |
| Real phone, small files (files a second) | not measured | 25× phase 0 | not known | phone run, phase 0 | not changed by phase 8 |
| Real phone, big files (MB/s) | not measured | 25× phase 0, or the cable's limit | the cable | phone run, phase 0 | not changed by phase 8 |
| Wait added to each adb command | +6.5 to +54 ms | 0 | 0 (no command at all, phase 3) | `poll` speed test | not changed by phase 8 |
| Idle memory (private) | 313 MB | 3 MB (100×) | 82 MB (OpenGL) | Task Manager / script | not changed by phase 8 |
| GPU memory at idle | 400 MB | 4 MB | 160 MB (OpenGL) | GPU counters | not changed by phase 8 |
| Idle CPU, no phone | 0.84 % of a core | 0.01 % | 0.27 % (OpenGL) | 60 s of process time | not changed by phase 8 |
| GPU while a backup runs | 8.8 % | 0.1 % | not known | GPU counters | not changed by phase 8 |
| Verify, 50,000 small files | 6.3 s | 0.06 s | 2.0 s (hashing alone, files cached) | speed test | 4.8 s against 6.2 s for the old code in the same run (1.3×); 3.5 s when the computer was less busy |
| Version record of 200,000 files | 0.97 s, 375 MB peak | 10 ms, 4 MB | not known | speed test | not changed by phase 8 |
| MTP checksum writes per backup | one per changed folder (334 ms each at 200,000 lines) | one per backup | one per backup | counting test | not changed by phase 8 |
| Phone-size reading on a big phone | fails, then rescans every 30 s | once | once | counting test | not changed by phase 8 |
| Start to window | 29 to 445 ms | 5 ms | not known | script | not changed by phase 8 |
| Sealing 20,000 files of 4 KiB (password on) | 11.3 s (563 µs a file), measured in phase 8 | not set | not known | `crypt::speed` small-file test | 0.11 s (5.6 µs a file, 100×); opening 18.4 to 5.1 µs a file |
| Sealing one 256 MB file | 1,117 MB/s seal, 716 MB/s open, measured in phase 8 | not set | not known | `crypt::speed` 256 MB test | 1,737 MB/s seal, 900 MB/s open |
| Password on, then off, 5,000 small files | 19.5 s on, 17.6 s off, measured in phase 8 | not set | not known | `protect::speed` test | 9.3 s on, 8.9 s off (2×) |
| Verify of 20,000 copies kept in history | 3.95 s, measured in phase 8 | not set | not known | `history::speed` test | 1.95 s (2×) |
| HEIC to JPG, 200 photos | 0.66 s with the repo's tiny sample, measured in phase 8 | not set | not known | `heic::speed` test | 0.66 s: no change with a tiny photo, where saving the JPG is the time; real phone photos not measured |

Phase 8 numbers come from one run of the old code (2.1.1 at `abba181`) and the new code side by side,
on the same laptop, while other work was running on it. Both builds sat on the same drive: a copy of
the old code built under the temp folder ran up to 25 times slower on file writes, so the numbers
in the phase 8 commit messages for the password, Verify, history and HEIC steps, which were measured
against that copy, overstate the gain. The numbers above are the fair ones.

### Phase 9 (build and tests)

Phase 9 changes no number in the table above: it is about building and testing the app. Its own
numbers, from one run before (`e339922`) and one after, each from an empty build folder on the same
drive as the repo, on the same laptop while other work ran on it:

| What | Before phase 9 | After phase 9 | Measured by |
|---|---|---|---|
| Crates the library needs, without the window | 326 (the window crates came with it) | 142 (2.3× fewer) | `cargo tree -e normal --no-default-features` |
| Crates the app needs | 326 | 325 (no tokio) | `cargo tree -e normal` |
| Crates the fuzz targets build | 329 | 145 | `cargo tree` on `fuzz/Cargo.toml` |
| Checking the fuzz targets, from empty | 80.7 s | 42.3 s (1.9×) | `cargo check --manifest-path fuzz/Cargo.toml --bins` |
| Building the app, from empty | 360.7 s | 241.5 s | `cargo build` |
| Building the app after one edit | 9.3 s | 7.1 s | `cargo build` after touching `src/password/lock.rs` |
| Building the tests after the app | 69.7 s | 53.5 s | `cargo medium --no-run` |
| Running `cargo medium` | 70.5 s and 71.4 s | 73.9 s and 68.0 s | `cargo medium`, twice |
| Scenario tests in `tests/it/` | about 21 s | about 15 s | `cargo medium`'s second part, in the runs made while building the phase |
| Helper APK | not measured | not measured | no Android tools on this laptop: compare the APK in a CI test build before and after |

Only the crate counts, the fuzz check and the scenario tests come from a change made in this
phase. The app build drops only tokio, so most of its gain is the laptop being less busy in the
second run. `cargo medium` as a whole did not get faster: the library's own unit tests take most
of its time, and they already used cheap passwords. The cheap passwords (F-35) save time in the
scenario and window tests only. The window crates (F-34) leave the fuzz targets and the Linux CI
jobs, not the Windows build, which still builds the window. The Fuzz workflow (F-36) now builds
cargo-fuzz and the targets once instead of in each of its 16 jobs. That and the helper (F-38) can
only be checked on GitHub: a Fuzz run started by hand, and the phone workflow on Android 6 and 14.
The MTP calls without tokio (F-37) need one backup in File transfer mode on a real phone.

## Where the big multiples can come from

Small cuts add up to 2 or 3 times at most. These are the changes that can each give 10 times
or more, so the plan is built around them:

1. **No process per command.** Today every `pull`, `stat`, `shell` and `get-state` starts
   `adb.exe` (36 ms measured) and is noticed up to 50 ms late. The app can talk to the adb
   server that is already running, over its local port, the way `adb.exe` itself does. Then a
   command costs a message on an open connection instead of a new program.
2. **Bytes pass through the app once.** Today `adb pull` writes a file, then the app opens it
   again to hash it, and Defender scans it on that second open (about 1 ms a file measured).
   If the app receives the bytes itself, it hashes them as it writes them and never opens the
   file again.
3. **Many small files in one stream.** Today each file is its own request. Where the phone has
   `tar`, it can send a whole folder of small files as one stream, which the app splits into
   files as they arrive. Each file is still written, flushed, checked and named as today.
4. **Flushes side by side.** Each file is still flushed, but many at once, on as many threads
   as the drive rewards (measured: 4 threads halve the time on NVMe; more not yet tried).
5. **The phone transfer, the hashing and the disk work overlap** instead of taking turns.
6. **Write records as they grow, not whole.** Version records and MTP checksum changes go to a
   small journal file as they happen; the full files are written once, at the end.
7. **Wait for events, not on timers.** The phone list, the size reading and the window redraw
   only when something changed.

## Phases

Each phase is one fix group, built in its own chat (one group per chat), and ends with a
measurement against the table above. The next phase is chosen from those numbers.

### Phase 0: measure first

- Fix the `cargo speed` alias so `--release` reaches cargo, not the test program.
- Add the audit's timing cases as `mod speed` tests, ignored by default: `sha`, `sums`,
  `runjson`, `runs`, `walk`, `links`, `verify`, `small`, `psync`, `poll`.
- Add a script that measures idle CPU, memory, GPU load and GPU memory from Windows' own
  counters (the one used on 2026-12-14).
- Phone run with `PB_LOG=1`: 10,000 small files, 20 videos of about 1 GB, 1,000 picture
  messages; backup and restore; record files a second, MB/s, command counts and time spent
  in each step. Over USB, on one real phone and the Android 6 and 14 emulators.

Done when every "Now" in the table has a number.

### Phase 1: the quick fixes (audit Group A, plus F-12, F-26, F-27)

F-01 (phone-size reading), F-03 (wake when a command ends), F-12 (keeps search), F-13,
F-16, F-18, F-20, F-26 (temp cleanup off the window thread), F-27 (search index off the
window thread).

### Phase 2: the disk path

- Flush each batch's files on several threads, then rename them one by one (F-02). Measure 4,
  8 and 16 threads on NVMe, a USB drive and a hard drive, and pick per drive type.
- Sealed files hashed while sealed, not read again (F-06).
- One walk at the start (F-25); no per-file rename inside an unpack folder (F-39).
- Start the next batch's transfer while this batch is placed (F-02, second part).

### Phase 3: a transfer engine inside the app

- Talk to the running adb server on its local port: device list, shell, `sync` for pull,
  push and stat. `adb.exe` stays for starting the server, pairing and app installs, and as the
  fallback whenever the direct way fails.
- Pulled bytes go straight into the staging file and the hasher together; no second open.
- Keep one connection open for a whole job instead of one per command.
- Try 2 to 4 connections at once to the same phone; keep it only if the phone run is faster.
- On phones that offer it (Android 11 and later), try compressed transfers for files that
  are not already compressed; media stays uncompressed.

### Phase 4: small files in one stream

- Where the phone has `tar`, send folders of small files as one stream and split it on the
  computer. Size and time come with each file, so the check after the transfer stays.
- Phones without `tar`, and big files, keep the phase 3 way.
- Restore the same way in the other direction where the phone can unpack.

### Phase 5: records and checksums

- Version records read as typed data, not a JSON tree (F-09), and written as a journal while
  the backup runs; the full record is written once at the end.
- MTP: checksum changes and renamed files kept in memory and in a journal; the checksum file
  written once (F-07, F-08).
- Restore reads the checksum file once (F-18).

### Phase 6: the window

- Phone list from adb's own device-change messages and Windows' device-change messages; no
  2-second polling (F-17).
- Choose the graphics engine from measurements of memory and GPU load together (OpenGL saves
  250 MB but doubled GPU load while animating), and drop the engines not used (F-11, F-23).
- Redraw the animation only when a pixel changes. It is pixel art placed on whole pixels, so
  most of the 60 frames a second draw the same picture; the look stays exactly the same.
- Load only the fonts and glyphs in use.

### Phase 7: restore and personal data

- Push through the phase 3 engine.
- Picture-message senders read by the helper app, not one phone program per message (F-04).
- Time the helper's inserts on a phone; try batched inserts only if the numbers show a gain,
  keeping "one bad item fails alone".
- F-30, F-31, F-32.

### Phase 8: verify and tools

- Link checks remembered per folder within one Verify (F-10); history copies checked on
  several threads (F-24).
- HEIC conversion and password changes on several threads (F-15, F-28); smaller crypto
  buffers (F-29).

### Phase 9: build and tests

F-34 (window crates out of the library build), F-35 (cheap passwords in tests), F-36
(fuzz build cache), F-37 (no tokio), F-38 (smaller helper app).

## Steps

Each phase is split into steps when its chat starts. Each step is one commit that builds,
passes `cargo fmt`, `cargo clippy -D warnings` and `cargo medium`, and leaves the app usable.
Each phase ends with the measurements of phase 0, written into the table above as a new
column.

## Tests

- Every existing test passes, including the crash-at-every-step tests and the phone tests.
- New counting tests, which do not depend on time: commands started per 1,000 files, opens per
  file, checksum-file writes per MTP backup, redraws per second while idle.
- Timing tests stay ignored by default, as TESTING.md says.

## Risks and open questions

- The adb server's protocol is documented by AOSP but is not a stable public interface; the
  fallback to `adb.exe` must cover every failure.
- `tar` on the phone: which Android versions have it, and whether it reads every file `adb
  pull` can read. To check on the Android 6 and 14 emulators.
- Defender may also scan a new file when it is closed after writing; then phase 3 saves less
  than the 1 ms a file measured for the second open.
- Several connections at once may be slower on some phones; it stays only where it is faster.
- The stretch targets may not be reached; each phase reports what it reached.

## Not in this group

- Anything in "What must not change".
- Replacing SHA-256, packing files into archives inside the backup, or block-level
  deduplication: they change the backup folder.
- Rewriting the window in another toolkit.
