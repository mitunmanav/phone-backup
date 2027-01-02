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

"Now" is measured unless it says otherwise. "Phase 6" is the window measured after phase 6
(`measure-window.ps1`, medians of three runs; a dash where phase 6 changed nothing). "Limits"
is after the push for the stretch targets of 2026-12-16, which [17-speed-limits.md](17-speed-limits.md)
explains target by target (a dash where it changed nothing). "Stretch" is the goal. "Known
floor" is the best a measurement already showed is possible, where there is one.

| What | Now | Phase 6 | Limits | Stretch | Known floor | Measured by |
|---|---|---|---|---|---|---|
| Computer work per small file in a backup | 3.7 to 4.0 ms | — | 1.0 to 1.07 ms (fake adb server) | 0.04 ms (100×) | 0.38 ms with 8 folders at once, about 0.6 ms a folder at a time; closing a new file alone 0.09 ms on any number of threads (`floor`) | `restore::speed` 20,000-file test, `direct`, `floor` |
| 20,000 small files, fake phone: backup | 74.5 to 79.3 s | — | 34.9 to 35.7 s | under 1 s | about 7.6 s (20,000 × 0.38 ms) | same |
| 20,000 small files, fake phone: restore | 55.9 to 60.1 s | — | 52.7 to 53.8 s | under 1 s | about 7.6 s, as for a backup | same |
| Real phone, small files (files a second) | not measured | — | not measured: checklist step 112 | 25× version 2.1.1 | the phone's own cost per file (step 112) | phone run |
| Real phone, big files (MB/s) | not measured | — | not measured: checklist step 112 | 25× version 2.1.1, or the cable's limit | the cable: USB 2 about 38 MB/s | phone run |
| Wait added to each adb command | +6.5 to +54 ms | — | — | 0 | 0 (no command at all, phase 3) | `poll` speed test |
| Idle memory (private) | 313 MB | 176 MB (phase 5 build: 310 MB) | 120 MB | 3 MB (100×) | an empty window: 101 MB with DX12, 46 MB with OpenGL | Task Manager / script |
| GPU memory at idle | 400 MB | 158 MB committed, 157 MB shared (phase 5 build: 351 and 419 MB) | 101 MB committed | 4 MB | an empty window: 63 MB with DX12 | GPU counters |
| Idle CPU, no phone | 0.84 % of a core | 0.00 % in two runs of three, 0.08 % in one (phase 5 build: 0.27 %) | 0.09 % | 0.01 % | 0 % | 60 s of process time |
| GPU while a backup runs | 8.8 % | 7.3 % (phase 5 build: 10.2 %) | 7.4 % shown, 0 % minimized | 0.1 % | an empty window redrawn 60 times a second: 4.4 % | GPU counters |
| Verify, 50,000 small files | 6.3 s | — | 1.6 to 1.9 s | 0.06 s | about 0.9 s: opening, reading and closing each file (`floor`) | speed test |
| Version record of 200,000 files | 0.97 s, 375 MB peak | — | 0.17 to 0.22 s, 74 MB | 10 ms, 4 MB | the record is 16.4 MB and its paths alone over 4 MB | speed test |
| MTP checksum writes per backup | one per changed folder (334 ms each at 200,000 lines) | — | — | one per folder with replaced files, as now: `sha256sum -c` must pass after a crash (phase 5) | one per folder with replaced files, while the walk lists a folder only after copying the last | counting test |
| Phone-size reading on a big phone | fails, then rescans every 30 s | — | — | once | once | counting test |
| Start to window | 29 to 445 ms | 30 ms (phase 5 build: 30 ms), timed to a hidden helper window | 47 ms to the window the user sees | 5 ms | not known | script |

Phase 7 was built and measured on its own, from phase 6, without the limits work (`cargo speed`,
medians of three runs, and counting tests). Its numbers, for the rows it changed:

| What | Now | Phase 6 | Phase 7 | Stretch | Known floor | Measured by |
|---|---|---|---|---|---|---|
| 20,000 small files, fake phone: restore | 55.9 to 60.1 s | — | 4.3 s; 4.5 s by push alone, the way before phase 7 (phase 6 build: 52.2 s, and 4.5 s once the fake phone no longer looks at every file pushed before each push: see phase 7) | under 1 s | not known | `restore::speed` 20,000-file test |
| Protected backup, 5,000 small files, fake phone: restore | not measured | — | 2.9 s (through plain copies, the way before: 48.6 s) | under 1 s | not known | `restore::speed` 5,000-file test |
| Phone programs to read the senders of 1,000 picture messages | 1,003 (one a message, counted from the code) | — | 2 with the helper; 1,003 without it, as before | 2 | 2 | counting test |

Phase 8 was built and measured on its own, from 2.1.1 (`abba181`), without phases 1 to 7 and the
limits work. Its numbers, apart from the table above:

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
cargo-fuzz and the targets once instead of in each of its 17 jobs. That and the helper (F-38) can
only be checked on GitHub: a Fuzz run started by hand, and the phone workflow on Android 6 and 14.
The MTP calls without tokio (F-37) need one backup in File transfer mode on a real phone.

The build that holds phases 1 to 9 and the review's changes together has not been measured yet.

### Review leftovers

The speed changes the outside review of 2026-12-16 left open (its numbers are those of the
checked review, `17-speed-review.md`, not yet on this branch), built on `dev/2.1.1` at
`7a4ec84`. Each was measured with the build before and the build after side by
side in one session on the same laptop, from the D: drive, old and new alternating, medians.

| Change | Before | After | Kept |
|---|---|---|---|
| DX12 frame latency of 1 (eframe's default is 2) | GPU memory 101 MB idle, 93 MB while the courier walks | 82 MB idle, 74 MB while he walks; private memory, CPU, GPU load and 56.7 to 56.8 redraws a second unchanged | yes |
| 10: SHA-256 written as hex in one string, not one per byte | 1,568 ns a sum | 65 ns a sum (about 0.3 s per 200,000 files) | yes |
| 10: screen totals of the reader and the Free up space list | not measured | | no: a sum over a list already in memory, only while that page is shown; caching it adds state to keep right for no measurable gain |
| 10: one sample buffer per worker in the duplicates tool | not measured | | no: not plainly cheaper without a timing, and the review ties it to hard links, sealed files and short reads |
| 8: the courier's picture worked out once a frame (`courier`) | 6.7 µs a frame | 6.2 µs a frame | yes, though at 57 frames a second it is about 0.003 % of a core |
| 7: helper items turned into text once (`helper`, 100,000 messages) | 668 ms saved, 732 ms with 1 % hidden, 53 ms of restore requests | 505 ms, 601 ms, 33 ms | yes |
| 6: whole bookkeeping lists not copied (200,000 files) | copies held: adb jobs 43.8 MB, sums table 35.8 MB, kept list 47.9 MB | moved or borrowed: none | yes |
| 11: start of the window | see below | | no change |

Change 6 was measured with throwaway tests of the copies alone; the peak of a whole backup was
not, as there is no fake File transfer phone to back up from.

Change 11, a release build with timing lines, seven starts (medians; the first, cold start took
about twice as long):

| From main | ms |
|---|---|
| Windows starts the process, to `main` | 19 |
| Only one window (`OneWindow::claim`) | 10 |
| Window options, icon and graphics settings | 7 |
| The window and DX12 made, to `App::new` | about 270 |
| Fonts read | 9 |
| Fonts set | 7 |
| The rest of `App::new`, to the first frame's start | 11 |
| The first frame | 43 |

The graphics start is most of it, and has no small fix: a check for DX12 before the window
opened made it slower (phase 6). Reading the fonts while the graphics start, the review's idea,
saves 9 ms at most. Nothing was changed. The "start to window" of 30 to 47 ms in the tables above
is the time until Windows shows a window with the app's title: in three of the seven starts that
came about 40 ms after `main`, well before the first frame was drawn at about 330 ms, so it does
not time a window with anything drawn in it.

Not measured, for want of a phone: change 3b (a 512 KB stream limit on Wi-Fi), adb burst mode
and the File transfer listing in one request per folder. Checklist steps 115 to 117.

### Waits nobody asked for (2027-01-02)

Looked for time in which neither side works, not for slow code. Measured on a Linux virtual machine
(4 cores of a Xeon at 2.1 GHz, ext4 on a virtual drive counted as an internal SSD), a release build without
link-time optimization, old (`eac4445`) and new code taking turns in one session. Not measured on
Windows or with a phone.

| What | Before | After | Why |
|---|---|---|---|
| A 4 KB file copied alone, through Google's adb server 37.0.3 | 44 ms | 0.2 ms | acknowledged at once (below) |
| The same, 300 KB | 35 ms | 2.6 to 3.0 ms | same |
| The same, 3 MB | 48 to 50 ms | 22 to 25 ms | same; the rest is the pretend phone |
| 20,000 small files through the fake adb server (`direct`) | 4.6 to 4.9 s | 1.2 to 1.4 s | same; the fake server sends as the real one does, in more pieces than a phone may |
| Sums dropped in 100 folders of a 200,000-file backup (`mtpsums`) | 20.5 to 23.1 s | 4.1 to 4.2 s | the file is compared with what the run knows, not read line by line |
| Checksum file of 200,000 lines saved / read (`sums`) | 240 to 251 / 169 to 172 ms | 72 to 75 / 83 to 86 ms | names checked by bytes; lines already in order |
| Getting ready, 100,000 files (`ready`), all six steps | 590 to 605 ms | 280 to 282 ms | folders listed side by side on an internal SSD |
| Verify, 50,000 small files | 302 to 309 ms | 116 to 132 ms | no wait on a clock; one call to open a file |
| History check, 20,000 copies | 168 to 173 ms | 67 to 70 ms | no wait on a clock |
| Walk, 50,000 files | 71 to 73 ms | 29 to 30 ms | folders listed side by side on an internal SSD |

- **Delayed acknowledgements.** The adb server leaves Nagle's algorithm on for the connections it
  takes, so it holds a small packet back until the one before is acknowledged; the system
  holds the acknowledgement back for 40 ms (up to 200 ms on Windows). On a connection kept open for a
  whole job, each file copied alone waited that out: every file over 256 KB, and every file on a phone
  without a good `tar`. `src/phone/prompt.rs` acknowledges at once. The pretend phone behind the real
  server sent `STAT` and `DATA` in packets of their own; a phone that sends them together waits
  less. Step 112 of the checklist shows what a real phone gains.
- **A wait on a clock.** `par_map_on` slept up to 50 ms at a time to see whether its threads were done. It
  is now told when the last one is.
- **One call to open a file on Linux.** `openat2` refuses links on the way itself, in place of four calls
  that looked for them; where it does not work, the four calls are still made.

Left as they are, because what remains is the drive: 20,000 files at 0.06 to 0.07 ms each against 0.049 ms
for the bare file calls (`floor`), and the 20 MB checksum file written and flushed once per
folder with replaced files, which only another file format could avoid.

`twenty_thousand_files` also timed the fake phone again: it looked through all its files for each one
asked about. Without that the restore takes 0.9 s, not 9.8 s, with the same app code.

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

Built so far: the direct way for the device list, state, shell, exec, pull and push, with
adb.exe taking over any command that fails; pulled bytes hashed as written and flushed through
the same handle; one sync connection per job. Several connections are behind `PB_SYNC_LANES`
(1 to 4, off by default) until a phone run measures them (checklist step 109). Compressed
transfers are left out: adb compresses with Brotli, LZ4 or Zstd, and none of them is in
`Cargo.lock`, so they need a new dependency first.

### Phase 4: small files in one stream

- Where the phone has `tar`, send folders of small files as one stream and split it on the
  computer. Size and time come with each file, so the check after the transfer stays.
- Phones without `tar`, and big files, keep the phase 3 way.
- Restore the same way in the other direction where the phone can unpack.

Built so far: every Android from 6 on ships toybox `tar`, but up to Android 9 at least it
writes a file's header before it finds it cannot read the file, which puts the rest of the
stream out of place (the sources are cited in `src/phone/tar.rs`). So the app never goes by the
Android version: once a job it has the phone's `tar` make a small test archive (a file it may
not read, a name that is not ASCII, one over 100 bytes) and streams only where that archive is
exactly right. Then the files of a backup batch up to 256 KB each (at least 4 of them) come in
one `tar -cf -` over the adb server's `exec:` service, a few streams for a folder whose names
fill more than Android 6's command line. Each is split from the stream as it arrives into its
own staging file, hashed as it is written, timed, flushed and placed as before. A file missing
from the stream, cut short, with another size or time than the listing, a link, or whose data
begins like a header or a block of zeros is copied alone by the phase 3 way; a stream that
sends a name not asked for, a name that climbs out, a file twice, or breaks off is stopped
there, and the rest are copied alone too. The "changed while copying" check stays. Counting
test: 1,000 small files take 5 streams and the test instead of 1,000 copies. `cargo speed`
before and after: 20,000 files through the fake adb server 21.9 s then 21.4 s (1.10 then 1.07
ms a file). The fake server answers a request in microseconds, so that time is this
computer's own work (writing, hashing, flushing, renaming); what the stream saves is a round
trip over the cable for each file, which only a phone run measures. Phone runs:
checklist steps 110 and 111. Restoring the same way is left out: it would have the phone's
`tar` write straight into the target folders, with nothing like staging names or a check
before each file takes its place, and how the pending `tar` of Android 6 to 13 unpacks (names
that climb out, files already there, times, a stream cut short) cannot be shown without a
phone.

### Phase 5: records and checksums

- Version records read as typed data, not a JSON tree (F-09), and written as a journal while
  the backup runs; the full record is written once at the end.
- MTP: checksum changes and renamed files kept in memory and in a journal; the checksum file
  written once (F-07, F-08). F-07 gave way to "What must not change": see below.
- Restore reads the checksum file once (F-18).

Built so far: `run.json` and `run.log` are read straight into typed fields with serde (no JSON
tree), as leniently as before and written byte for byte as before. A backup reads only each
older run's number at its start and only the files gone from the phone at its end. While it
runs, `run.log` is the journal and `run.json` is written once at the end; only when the log
cannot be written is it saved every 30 s as before. File transfer keeps new names in memory and
in `renamed.txt.journal` and `card-names.txt.journal`, one synced write before each folder's
downloads; every reader applies them, and the lists are written whole once at the end. The
checksum file has no journal: `sha256sum -c` must pass on it after a crash too, so the lines of
copies about to be replaced must be gone from the file itself first. The walk lists a folder
only once the one before is copied, so it never knows the next folders' replacements, and the
file is still written once per folder that replaces files, as before (F-07 not done; the target
gives way to the rule). With "check contents" on, a copy the quick check calls the same keeps
its line until its download differs, so a folder in which nothing changed writes nothing (fix
plan 8.1). F-18 was done in phase 1 and still holds. `cargo speed` before and
after: version record of 200,000 files read, saved and read 885 ms and 353 MB then 295 ms and
74 MB; 20 versions listed 389 ms and 355 MB then 156 ms and 76 MB; a run of 200,000 files
recorded, start 311 ms then 17 ms, end 795 ms then 65 ms, peak 417 MB then 102 MB; 150,000 names
in 3,000 folders 94.5 s then 4.4 s; sums dropped in 100 folders of a 200,000-line checksum file
27.3 s then 26.6 s, unchanged: 100 writes, one a folder. The 30 s saves a long run no longer
makes are not in these numbers: the timing run lasts under 30 s.

### Phase 6: the window

- Phone list from adb's own device-change messages and Windows' device-change messages; no
  2-second polling (F-17).
- Choose the graphics engine from measurements of memory and GPU load together (OpenGL saves
  250 MB but doubled GPU load while animating), and drop the engines not used (F-11, F-23).
- Redraw the animation only when a pixel changes. It is pixel art placed on whole pixels, so
  most of the 60 frames a second draw the same picture; the look stays exactly the same.
- Load only the fonts and glyphs in use.

Built so far: the phone list follows the adb server's own news (`host:track-devices`) and
Windows' news of each device added, started or removed (`CM_Register_Notification`), in
`src/phone/track.rs`, and looks only then; a listed phone's battery is read every 20 s; while
the server cannot be followed the list is asked for every 2 s as before. The window draws with
DX12, and with OpenGL only where DX12 has no graphics card; Vulkan is no longer built; wgpu
sets GPU memory aside in small blocks. A check for DX12 before the window opened, to leave
OpenGL out, was tried and dropped: it made the window open 70 ms later (102 ms against 30 ms)
and saved only 4 to 12 MB. The courier is moved in fixed steps of 1/60 s and the window is
woken only for the next step that changes a pixel; a test shows the picture is the same at
every step. It saves little: he walks fast enough that nearly every step moves a pixel, 56.6
redraws a second against about 60, and fewer would change the look. The two weights of Segoe
UI share one copy of its 1.85 MB file; egui 0.37 already parses a font and draws a glyph only
when first needed, and looks up system fonts only for characters no loaded font has.

`measure-window.ps1`, phase 5 build then phase 6 build, medians of three runs, both built
without the helper app (release exe 23.7 MB then 22.6 MB):

| Case | Private memory | GPU memory committed | CPU, % of a core | GPU load | Start to window |
|---|---|---|---|---|---|
| Release, idle, DX12 (the default) | 310 → 176 MB | 351 → 158 MB | 0.27 → 0.00 % | 0 → 0 % | 30 → 30 ms |
| Release, idle, OpenGL | 83 → 82 MB | 160 → 160 MB | 0.17 → 0.00 % | 0 → 0 % | 30 → 30 ms |
| Debug, backup running, DX12 | 311 → 168 MB | 351 → 150 MB | 9.66 → 6.56 % | 10.2 → 7.3 % | |
| Debug, backup running, OpenGL | 59 → 57 MB | 137 → 137 MB | 9.78 → 8.54 % | 16.6 → 15.0 % | |
| Debug, backup running, minimized | 311 → 168 MB | 351 → 150 MB | 8.55 → 6.78 % | 9.5 → 7.3 % | |

DX12 stays the default: OpenGL uses about 95 MB less private memory, but the same GPU memory
and twice the GPU load while the courier walks, through backups that run for hours. A minimized
window still draws the courier (56.8 redraws a second): not looked into in this phase. (Wrong:
the script minimized a hidden helper window, not the app. Measured on the real window, a
minimized app draws nothing; see [17-speed-limits.md](17-speed-limits.md).)

### Phase 7: restore and personal data

- Push through the phase 3 engine.
- Picture-message senders read by the helper app, not one phone program per message (F-04).
- Time the helper's inserts on a phone; try batched inserts only if the numbers show a gain,
  keeping "one bad item fails alone".
- F-30, F-31, F-32.

Built so far: pushes already went the direct way since phase 3, but adb.exe can only send a file
as it is on disk, so a restore wrote a plain copy of every sealed file (and of every file whose
path is too long for adb.exe) to the temp folder first: written, flushed, renamed, read again,
deleted. A restore now sends each file on the job's sync connection straight from the backup
(`Device::send`), opened if sealed and hashed as it goes when the copy is checked on the phone;
a file the direct way fails for, and every file on a phone without it, goes by push through a
plain copy as before. The temp folder on the phone, the checks there and the move into place
are unchanged. Picture message senders (F-04) come from the helper's `list mms`, now with each
message's `_id`, written as `content query` would have printed them, so `mms.txt` is byte for
byte the same; only messages the helper did not give are read on the phone, by the old loop or
one over just those ids. F-30: an app installer that goes through a plain copy is checked
against its checksum as that copy is made, not read once before. F-31: a restore asks once,
before the first batch, whether the phone has `sha256sum`, and makes no sums for one that does
not. F-32: a request to the helper is one write on a socket with `TCP_NODELAY`. The helper's
inserts are timed in the `PB_LOG` log and by a phone test (checklist step 114); nothing was
batched, since no phone or emulator was at hand to measure on.

`cargo speed`, medians of three runs: 5,000 small files of a protected backup restored through
plain copies 48.6 s, sent from the backup as read 2.9 s. 20,000 plain small files restored 4.3 s,
and 4.5 s by push alone, the way before: no plain copies are made for plain files, so nothing
changed there. The phase 6 build took 52.2 s for that restore; nearly all of it was the fake
phone's own counting, which looked at every file pushed before each push to see whether plain
copies were left (O(n²) file lookups). It now follows only plain copies, and the phase 6 build
with that change restores the 20,000 files in 4.5 s, so the "Now" figure of 55.9 to 60.1 s was
mostly the test's cost too. Counting tests: 1,000 picture messages take 2 programs on the phone
with the helper (1,003 before); the files of a protected backup reach the phone with no plain
copy. Not measured, for want of a phone: files a second and MB/s on a real phone, what one
`content` start costs (checklist step 113), what `TCP_NODELAY` saves, and the helper's time per
insert (step 114), which decides whether batched inserts are tried.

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
