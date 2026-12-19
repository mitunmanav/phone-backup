# 17 Speed: how far each target can go

Plan 17 set stretch targets: the app 100 times faster and lighter, phone transfers 25 times
faster. This page says, target by target, what was tried, what was reached, and why the rest
cannot be reached without breaking "What must not change" in [17-speed.md](17-speed.md). Every
number here was measured on the owner's laptop (Core Ultra 9, NVMe drive, Intel graphics,
Windows 11, Defender on) on 2026-12-16, unless it says otherwise. "Start" is the plan's first
measurement; "now" is after this work.

## Verdict

| Target | Start | Now | Best possible here | Verdict | Strongest proof |
|---|---|---|---|---|---|
| Work per small file in a backup | 3.7 to 4.0 ms | 1.0 to 1.07 ms | about 0.4 ms | not reachable (0.04 ms) | Closing a new file alone costs 0.09 ms and does not get faster on more threads; creating one 0.07 to 0.2 ms and renaming it 0.1 to 0.3 ms (`floor`) |
| 20,000 small files, fake phone: backup | 74.5 to 79.3 s | 34.9 to 35.7 s (unchanged today) | about 8 s | not reachable (1 s) | 20,000 × 0.38 ms, the cheapest a file can be written, flushed and renamed here |
| 20,000 small files, fake phone: restore | 55.9 to 60.1 s | 52.7 to 53.8 s (unchanged today) | about 8 s | not reachable (1 s) | same: each restored file is written, flushed and renamed too |
| Verify, 50,000 small files | 6.3 s | 1.6 to 1.9 s | about 0.9 s | partly: 3 to 4× | Opening, reading and closing a small file costs 0.017 ms on 16 threads: 0.85 s for 50,000 before any hashing |
| Version record of 200,000 files | 0.97 s, 375 MB | 0.17 to 0.22 s, 74 MB | about 0.1 s, about 40 MB (estimates: a faster reader, the file read in pieces) | partly: 5× time, 5× memory | The record is 16.4 MB of text and lists 200,000 paths; reading it twice and writing it once cannot take 10 ms, and its paths alone are more than 4 MB |
| Idle memory (private) | 313 MB | 120 MB | about 100 MB (DX12), 46 MB (OpenGL) | not reachable (3 MB) | An empty eframe window drawing nothing uses 101 MB with DX12, 46 MB with OpenGL; a bare Windows window 2 MB, but it draws nothing of the app |
| GPU memory at idle | 400 MB | 101 MB | about 60 MB | not reachable (4 MB) | An empty eframe window holds 59 to 63 MB of GPU memory with DX12 |
| Idle CPU | 0.84 % | 0.00 to 0.09 % | 0 % | reached | (phase 6) |
| GPU while a backup shows | 8.8 % | 7.4 % (8.1 % before today) | about 4.4 % | not reachable (0.1 %) | An empty window redrawn 60 times a second uses 4.4 % of this GPU; the courier and the files riding the cable need about 57 redraws a second |
| GPU while a backup runs minimized | 8.8 % (thought to draw) | 0 % | 0 % | reached | A minimized window is not drawn at all (the old measurement minimized the wrong window) |
| Start to window | 29 to 445 ms | 47 ms (30 ms before was a hidden window) | not known | not reached; floor not measured | The parts of the 47 ms were not timed today |
| Phone, small files a second | not measured | not measured | the phone's own file cost | needs a phone | Android's storage layer costs each file a lookup, which only a phone shows; step 112 |
| Phone, big files MB/s | not measured | not measured | the cable: about 35 to 40 MB/s on USB 2, more on USB 3 | needs a phone | USB 2 bulk transfers top out at 53 MB/s in theory, about 38 MB/s in practice |

In short: the app's idle CPU and its minimized window reached the target. Verify, version
records, memory and GPU memory came down a lot (2.6 to 5 times since the plan started, 1.3 to
4 times today alone), but none of them can reach 100 times: each target is below what Windows,
the drive, Defender or the graphics driver cost for nothing at all. Phone speed cannot be
judged without a phone; step 112 of the phone checklist measures it.

## What was done today

Each is its own commit on `claude/speed-100x-c7aedb`, checked with `cargo fmt`, `cargo clippy`
and `cargo medium`.

1. **Verify looks at each folder once.** It opened nine files for every file it checked: each
   folder on the way was looked at for a link before and after. Now each folder is looked at
   once per Verify, and once a file is open, the path Windows reached it by must be the one asked
   for, so a link swapped in later is still refused. Up to 16 threads on an internal SSD.
   Verify of 50,000 files: 6.7 to 7.9 s, now 1.6 to 1.9 s.
2. **A batch's folder is looked at for links once**, not once per file. 20,000 files through
   the fake adb server: 21.1 to 22.4 s, now 19.8 to 21.3 s, close to the noise.
3. **Paths read from version records are not copied.** Each was copied twice, and each part of
   it once more to check it. Record of 200,000 files read, saved and read: 260 to 278 ms, now
   165 to 222 ms; 20 versions listed for the Restore tab: 136 ms, now 87 ms.
4. **The window asks DX12 for a smaller texture table.** wgpu reserves room for a million
   textures at once unless told otherwise; the window holds a few hundred. Idle: 177 MB private
   and 159 MB GPU memory, now 120 MB and 101 MB.
5. **`measure-window.ps1` finds the window the user sees.** It took .NET's "main window", which
   for this app is a hidden helper window the graphics library opens first. So the phase 6
   "minimized" case never minimized the app, and "start to window" timed the helper window.

Tried and dropped, because they were not faster:

- Renaming each pulled copy through the handle it was written with (a Windows call that skips
  opening the file again by its name). It worked for all 20,000 files and saved nothing: the
  close it spared moved into the rename loop.
- GPU memory set aside in blocks of 1 to 4 MB instead of 8 to 64 MB: 4 MB less, not worth a
  setting that makes many textures cost more.
- Software drawing (WARP) for an idle window: 156 MB private, no better than the graphics card.

## Evidence per target

### Work per small file, and 20,000 files in under a second

What every backed-up file must do, by the rules: be created, written, flushed to the drive
before it takes its real name, closed, renamed into place, and hashed. The new timing run
`floor` (`src/disk/staging.rs`, `cargo speed`) does exactly that for 8,000 files of 4 KiB with
nothing of the app around it, one step for all files before the next:

| Layout, threads | Create + write | Flush | Close | Rename | All four |
|---|---|---|---|---|---|
| One folder at a time, staged apart, 1 thread | 0.18 to 0.24 ms | 0.97 ms | 0.095 ms | 0.29 ms | 1.6 ms |
| One folder at a time, 16 threads | 0.20 to 0.23 ms | 0.13 to 0.18 ms | 0.092 ms | 5.0 ms | 5.5 ms |
| 8 folders at once, staged beside, 16 threads | 0.09 ms | 0.13 ms | 0.091 ms | 0.11 ms | 0.42 ms |
| 8 folders at once, staged beside, 32 threads | 0.08 ms | 0.11 ms | 0.092 ms | 0.095 ms | 0.38 ms |

(per file; reading a file back whole costs 0.06 ms on 1 thread, 0.017 ms on 16)

What this shows:

- **Closing a new file costs about 0.09 ms whatever is done**, on 1 thread or 32, in one folder
  or eight. Something serializes it: Defender scans a file that was written when it is closed,
  and Microsoft documents that its normal real-time mode scans "synchronously while the file
  operation is being processed" ([Microsoft Learn: performance
  mode](https://learn.microsoft.com/en-us/defender-endpoint/microsoft-defender-endpoint-antivirus-performance-mode)).
  0.09 ms is already more than twice the 0.04 ms target, for one step out of five. Turning
  Defender off or excluding the backup folder is ruled out.
- **NTFS does one create or rename at a time in a folder.** Inside one folder, more threads do
  not help creates and make renames 17 times slower (0.29 ms to 5 ms). Across 8 folders at
  once both drop to about 0.1 ms. A backup's batches are one phone folder each, so the app
  works a folder at a time.
- **The flush is not the limit any more**: on 16 threads it is 0.13 ms a file, as the app
  already does (`flush_threads`). Microsoft documents that each flush writes the file's
  metadata too ([FlushFileBuffers](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers)).

So the cheapest a file can be stored here, keeping every rule, is about 0.38 ms, and only when
8 folders are worked on at once; a folder at a time it is about 0.6 ms. The app does 1.0 to
1.07 ms (it was 3.7 to 4.0 ms when the plan started). Where the rest goes, timed inside the
20,000-file run: renaming into place 0.75 ms a file (it runs while the next batch is being
created, and the two slow each other: a rename alone takes 0.29 ms, 0.53 ms while files are
created elsewhere), flushing 0.16 ms, the rest under 0.05 ms each. Creating, writing and
hashing the next batch (0.4 ms a file) happens at the same time.

**Best possible, and what it would take:** placing two to four folders' batches at once, each
staged beside its place, could bring the app near 0.4 to 0.5 ms a file, about twice as fast as
now. It is a real change to how a backup orders its records and errors (each batch tells its
version record before it places anything), so it was not rushed into this round. It cannot
reach 0.04 ms: closing alone costs more.

**20,000 files in under a second** would need 0.05 ms a file for everything, including the
phone. At the measured floor of 0.38 ms it is at least 7.6 s for 20,000 files on this computer;
the close alone is 1.8 s.

The `restore::speed` test (35 s to back up, 53 s to restore 20,000 files) did not change today.
Its fake phone is the scripted one in `tests/it`, which writes each pulled file whole the way
`adb.exe` does, so the app opens it again to flush and hash it; with the adb server the app now
writes and hashes each file itself, which `direct` times (1.07 ms a file). The restore path was
not worked on today: at 2.6 ms a file it is where the next look should go.

### Verify, 50,000 small files

Verify must read every file whole and hash it: that is what it is for, so "skip re-reading
what was just hashed" would make it check nothing. Reading a 4 KiB file whole costs 0.017 ms
on 16 threads (`floor`), 0.85 s for 50,000; SHA-256 of 4 KiB adds about 3 µs (1,377 MiB/s,
`sha`). Before today, Verify also opened eight more files per file to look for links, which is
where most of its 7 s went (`links`: 114 µs for one look along a path, twice a file). Now it
does 1.6 to 1.9 s; the floor is about 0.9 s. 0.06 s would be 1.2 µs a file, less than a tenth
of what Windows takes to open one.

### Version record of 200,000 files

The record of a run of 200,000 files is a 16.4 MB `run.json` (each file a `path` and a `size`,
as it has always been written). The timing run reads it, saves it and reads it again, as a
backup does. Now: read 68 to 89 ms, save 27 to 36 ms, 165 to 222 ms in all; peak 74 MB.

- **10 ms**: one read takes 68 to 89 ms here (about 200 MB/s). Even a reader ten times faster
  would need over 15 ms for the two reads, and writing 16 MB and flushing it takes several ms
  more. Only a smaller format could go near 10 ms, and older records must still open
  and the backup stay plain files that people can read.
- **4 MB**: the 200,000 paths alone are 6 MB of text, before any list holds them, and every
  caller (Restore, Verify, history) wants the whole list. Streaming the file in pieces could
  bring the peak from 74 MB to perhaps 40 MB; not done today.

Partly reached: 0.97 s and 375 MB at the plan's start, 0.17 to 0.22 s and 74 MB now.

### Idle memory, GPU memory, start to window

Measured with `measure-window.ps1` (fixed today) on the app and on a tiny test program built
for this: an eframe window that draws nothing, and a plain Windows window.

| Program, drawing with | Private memory | GPU memory | GPU load, 60 redraws a second |
|---|---|---|---|
| Plain Windows window (draws no app) | 2 MB | 0 MB | |
| Empty eframe window, DX12, as eframe comes | 160 MB | 124 MB | 4.4 % |
| Empty eframe window, DX12, small texture table | 101 MB | 63 MB | |
| Empty eframe window, OpenGL | 46 MB | 80 MB | 10.3 % |
| Empty eframe window, WARP (software) | 156 MB | 113 MB | 4.6 %, and 10 % of a CPU core |
| The app, DX12, before today | 177 MB | 159 MB | 8.1 % (backup showing) |
| The app, DX12, now | 120 MB | 101 MB | 7.4 % (backup showing) |
| The app, OpenGL | 82 MB | 160 MB | 15 % (backup showing) |

- **3 MB private, 4 MB GPU** is a window that draws nothing with the graphics card: only a
  plain Windows window gets there, and it shows none of the app. The window toolkit and its
  graphics engine cost 60 to 100 MB before the app adds anything; the app now adds about 19 MB
  private and 38 MB GPU memory on top (its fonts, pictures and a larger window). Rewriting the
  window in another toolkit is outside plan 17.
- **OpenGL** saves 38 MB of private memory but uses 60 MB more GPU memory and twice the GPU
  load while the courier walks; DX12 stays the default, as phase 6 decided.
- **Start to window** is 47 ms now, measured to the window the user sees (median of 7; the
  first start after a build is slower while Defender looks at the new program). Before today's
  fix the script timed a hidden helper window at 30 ms. How the 47 ms divide between starting
  the program, opening DX12 and drawing the first frame was not timed today, so its floor is
  not known yet.

### GPU while a backup runs

The busy screen redraws about 57 times a second: the courier walks, files ride the cable at
120 pixels a second, and the rope swings. Phase 6 already redraws only when a pixel changes;
fewer redraws would change the look, which plan 17 rules out. An empty eframe window redrawn
60 times a second already uses 4.4 % of this GPU (a full frame presented to Windows' desktop
compositor each time; Microsoft documents that each present hands the frame to the compositor,
[DXGI flip model](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model)).
The app uses 7.4 %. 0.1 % is not reachable while the animation shows. Minimized, the window
draws nothing: 0 %, 0 redraws.

Side finding, not fixed here: while the window is minimized eframe calls only the app's
`logic` step, and the app reads its job news in the drawing step. So, by reading the code, a
backup that ends while the window is minimized plays its sound and flashes the taskbar only
when the window is shown again. Not tested; a follow-up.

### Phone transfers (25 times)

Not measurable without the owner's phone: the fake adb server answers in microseconds, so the
tests above time this computer's own work only. What sets the limits on a phone:

- **The cable.** USB 2 high speed carries at most 53 MB/s of bulk data in theory and about
  38 MB/s in practice ([USB communications](https://en.wikipedia.org/wiki/USB_communications),
  [Microchip: high-speed USB](https://developerhelp.microchip.com/xwiki/bin/view/applications/usb/speeds-specs/high-speed/)).
  If version 2.1.1 already pulled big files at 25 MB/s on such a cable, no app can do 25 times
  better; only a USB 3 cable and port can raise this.
- **adb's file protocol.** Files come in chunks of at most 64 KiB, each with an 8-byte header
  ([AOSP sync protocol](https://android.googlesource.com/platform/packages/modules/adb/+/HEAD/docs/dev/sync.md)).
  The app already keeps one connection open per job and streams small files with `tar`.
- **The phone's own storage.** Since Android 11, `/sdcard` goes through a FUSE layer; AOSP
  says reads and writes through it can be slower than direct access, especially for
  many small files, and that passthrough (Android 12 kernels and later) brings it close to
  direct ([AOSP: FUSE passthrough](https://source.android.com/docs/core/storage/fuse-passthrough)).
  Each file still costs the phone a lookup that no app on the computer can avoid.

So the 25 times can only be judged against version 2.1.1 on the same phone and cable. Step 112
of [the phone checklist](../PHONE-CHECKLIST.md) is that run.

## The phone run (step 112) and what only it can show

1. On the phone: 10,000 small files (photos of 100 to 500 KB) in a few folders, 20 videos of
   about 1 GB, 1,000 picture messages. The same phone, cable and USB port for every run.
2. The cable's own limit: `adb pull` of one 1 GB video into an empty folder; time it. This is
   the most any app can do for big files.
3. The phone's own limit for small files: in `adb shell`, time `tar -cf - <folder> | wc -c` on a
   folder of 1,000 small files. This is the most any app can do per file on that phone.
4. Version 2.1.1 (the released app) backs up into an empty folder; then this build backs up
   into another empty folder, with `$env:PB_LOG = "1"`. Note for each: files a second for the
   small files, MB/s for the videos, total time. Verify both.
5. This build again with `$env:PB_SYNC_LANES = "2"` and `"4"` (step 109).
6. Restore a folder of 1,000 small files with each version, timed.

What only this shows: how far this build is from version 2.1.1 (the 25 times), how close it is
to the cable (step 2) and to the phone (step 3), and whether several connections help. If
this build is near steps 2 and 3, the phone and cable are the limit and no change on the
computer can go further.
