# 17 Speed: writing less to every drive

What the code review and the two drive trials of 22 and 23 December 2026 found, so the work can go on from this page alone.
Waste means everything a drive receives beyond the new data. **No fix below is built or approved yet.**

## Rules for every fix

1. No check, second read, flush or saved record that protects a user's files is removed or weakened. It may only be made cheaper.
2. Every file is flushed before it takes its real name.
3. Each fix names the protection its lines give today and the test that shows it stays, with a cut at every step.
4. Each group of fixes is measured before and after with the `writes` timing runs ([TESTING.md](../../TESTING.md)).
5. Backups stay byte for byte.

## Where 100 times less waste is possible

| Case | Verdict | Why |
|---|---|---|
| Photos and videos with a password | reachable | Trial, 60 MB on a USB stick: 60.96 MB of waste became 0.51 MB (119x). A 300 MB video in the app today makes the SSD write 583.6 MB |
| Repeat backup, messages and apps unchanged | likely, not measured | About 38.8 MB of list writes at 100,000 files, worked out from the code |
| "Check file contents", nothing changed | likely, not measured | Every file is saved again, then deleted |
| Photos and videos without a password | nothing left to gain | The drive writes 1.00 to 1.01 times the data |
| One new photo in a big backup | not with today's list | `checksums.sha256` is written whole each time: 1.92 MB at 20,000 files |
| Tiny files, kept as normal files | not reachable | Windows alone, with no safety steps, wastes only 2.5 to 2.7x less than a USB debugging backup |
| Tiny files in one ZIP or pack file | 50x and more, at a price | See the second trial |

## First trial: ways of saving

Made-up files, two rounds on each drive, a stand-in for the encryption. Two values are round 1 / round 2.

| Case | SSD (NTFS) | USB stick (FAT32) |
|---|---|---|
| Locked in memory and saved once, against a plain copy first | 1.3x / 1.3x | 119x / 119x |
| The same at a slow phone's pace | 67x / 103x | 104x / 104x |
| Tiny files in one pack file, against File transfer today | 173x / 164x | 217x / 218x |
| Duplicate photos as hard links | 801x / 801x | not possible on FAT32 |

With no pause, Windows often drops the plain copy on a fast SSD before writing it, so the SSD gains little there.

## Second trial: shared flushes and a ZIP

Tiny files of 8,000 bytes: 40 MB on the SSD, 8 MB on the stick. Every file was read back and compared.

| Way | SSD waste, MB | Stick waste, MB | Seconds on the SSD |
|---|---|---|---|
| Written plainly by Windows, no safety steps (reference only) | 26.95 / 27.15 | 10.48 / 9.83 | 3.30 / 1.21 |
| File transfer today | 127.14 / 127.08 | 29.73 / 29.72 | 12.63 / 11.52 |
| USB debugging today | 69.80 / 69.28 | 26.47 / 26.47 | 7.38 / 6.33 |
| As USB debugging, the finished folder renamed once | 54.47 / 54.38 | 13.98 / 13.98 | 6.75 / 5.86 |
| One shared full flush for a folder | 68.89 / 67.48 | 26.47 / 26.47 | 3.15 / 2.26 |
| The same, the folder renamed once | 58.92 / 54.38 | 13.98 / 13.98 | 2.51 / 1.66 |
| A light flush for all, then a full flush for each file | 73.99 / 69.17 | 30.57 / 30.56 | 7.14 / 5.40 |
| The same, the folder renamed once | 59.88 / 54.44 | 18.07 / 18.08 | 5.20 / 5.09 |
| One stored ZIP for a folder | 1.37 / 1.40 | 0.53 / 0.52 | 0.13 / 0.11 |

- A shared flush saves time, not writing. Microsoft's pages for
  [NtFlushBuffersFileEx](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntflushbuffersfileex) and
  [FlushFileBuffers](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers) do not promise that a full flush of
  one file also covers other files sent with `FLUSH_FLAGS_NO_SYNC`. Not used.
- One changed file in a ZIP writes the whole ZIP again: 8.21 MB against 0.08 MB for a normal file on the SSD (1,000 files in a ZIP), 1.69
  against 0.05 MB on the stick (200 files). Restore, Verify and history would also have to learn the ZIP. Advice: not now.
- Not tested: a real power cut, a spinning hard disk, an exFAT drive, damage inside a ZIP, any fix in the app itself.

## Proposed order

1. **Protect first:** N5 with F57 and F58, N3 with N2, N1, F13, F54.
2. **The big savings:** F1 with F21, then F4, then F6.
3. **Wait for proof:** F2 and F3 (the agreed safe parts miss most of the saving), F14 and F16 (need a phone).
4. **Small and harmless, later:** F20, F22, F23, F25, F27, F28, F29, F30, F37, F38, F40, F45, F47, F51, F53, F55.
5. **The owner decides:** F9, F11, F19, F33, F39, F41, F42. Agreed as safe, but they touch passwords, damaged records and the removal of
   old versions, and save almost nothing. Advice: skip.

Before any code: a build plan, one review of it by a second reader, then the owner's go.

## Agreed fixes and their conditions

| Id | What happens today | Agreed fix |
|---|---|---|
| F1 | A protected file is written plain, then locked | A sealing writer in `src/store.rs` that holds one chunk back, ends only after a whole transfer and makes both hashes. Copies adb.exe writes itself stay as now |
| F2 | The checksum list is written whole for each compared file that differs | Batch replaced files inside one folder only. Sums already go once per folder for files sure to change |
| F3 | File transfer flushes the run log once per file | One log write for the replaced files of a folder, downloaded and flushed first. New files: not agreed |
| F4 | Sums of `data/` files and app pieces are dropped and saved on every run | Drop them just before the first real change. A failed drop stops the change; a file without a sum still gets one; removals keep their own drop |
| F6 | "Check file contents" saves unchanged files | Hash the download without saving it; download again only when it differs. Keep Stop, the length check and the look at the phone's file afterwards |
| F9 | The password file is saved when nothing changed | Write only the copy that differs, so a damaged second copy is still repaired; on a failed write put back only what this save changed |
| F11 | A file kept under both names is read up to four times | Return the listed sum when the listed file is the kept one |
| F13 | The USB debugging room check leaves out the locked copy | Add the size of the largest protected file, not of all of them |
| F14 | The helper app is installed again for every restore | Only for users who keep it: compare the installed file's SHA-256 with the carried one and check every permission |
| F16 | Locked picture-message attachments are written plain on the computer | Send them as a stream; remove from the phone whatever did not end well, and leave its message out |
| F19 | Signatures are rewritten once per run in loops | Once at the end, on an error too |
| F20 | The tar test runs at every job | Remember a finished test, forget it at every disconnect; give the test folder a name of its own |
| F21 | A protected import saves run records twice | Seal while unpacking, in the staging folder. The order of proving the mark goes to the plan review |
| F22 | Text exports are saved when nothing changed | Skip when the bytes are the same; for the calendar allow only a valid older `DTSTAMP` |
| F23 | Merged contacts are saved when nothing changed | Skip only when the wanted form is there with the same text and the other form is not |
| F25 | The tools folder is write-tested at every look | Remember the answer, test again when a write fails |
| F27 | "Get adb" downloads before it checks the folder | Check first too; the later check stays |
| F28 | "Get adb" unpacks everything on Windows | Unpack the three needed files |
| F29 | The download list goes through a file on Linux | Read it from curl's output |
| F30 | An odd streamed file is written, deleted, written again | Test its first block before making the file |
| F33 | The app reads its own lists more than once | Pass them on; just before a save look at the list's size and time, and read it again when they changed |
| F37 | A locked JPG gets its time twice | Set it only when it differs |
| F38 | One failed save drops the rest of a batch of photos | Save the rest, go on only after an error of that one file, check Stop between saves |
| F39 | Pruning walks every file of every run | Read the records only |
| F40 | A merge saves `renamed.txt` unchanged | Skip when nothing changed |
| F41 | A damaged run record is copied aside | Make a hard link under a staging name and rename it over, else copy |
| F42 | A restore walks the backup twice | One walk that also cleans, plus the places it skips |
| F45 | Scratch folders are made before they are needed | Sweep as today, make the folders when needed |
| F47 | A restore that sends nothing saves its pending list | Skip when unchanged |
| F51 | A double click copies a locked file out twice | A second click during the first copy does nothing |
| F53 | Play again restarts a copy from the phone | Let the running copy go on when phone and file are the same |
| F54 | The Read page copies a file out without checking free room | Use the same check as the picker |
| F55 | A failed copy leaves an empty folder | Remove it at once |
| F57, N5 | eframe empties the settings file before writing it, every 30 seconds while in use, so a crash can lose every setting | The app's own file saved with `write_whole`; read the old one once, telling missing from unreadable; never start quietly with another backup folder; stop saving egui's memory |
| F58 | Settings nobody reads are saved | Stop saving them |
| N1 | A finished backup that changed nothing counts as a version and can push out a real one | Count only real versions, keep the newest real one, remove a run's folder only when it is truly empty |
| N2 | A second job writes a lock file for nothing | Read the lock first, then count up |
| N3 | If the lock file is deleted from outside, one job can remove the lock while another works | Add to the count, never set it back to one |

## Stays as it is

F5 (rename a new folder once: 1.3x on the SSD, 1.9x on the stick; needs proof on each file system), F7 (one `syncfs` for a batch on Linux: not tested), F8
(flush of each unpacked file), F10 (unfinished marker), F12 and F43 (flush of temporary plain copies), F15 (full listing of the phone before a restore), F17 (thumbnails), F18 (two saves
of the signatures), F24 (write-through rename of exports), F26 (helper file written for each install), F31 (unbuffered writes), F32 (adb checked at every command), F34 (search for
leftovers in history), F35 (second read of adb's own copies), F36 (renamed files one by one), F44 (restore report), F46 (inbox folder), F48 (full compare of exported photos), F49 (second hash before a
photo leaves the phone), F50 (walk after a duplicate is deleted), F52 (attachment copied out again), F56 (list of backups read again), F59 (last question before the
uninstall). Dropped: N4, the final flush after a job that only read, as a pulled drive could keep an old lock.

## Two small faults found on the way

- N6: "Free up space" can put a changed file back over a new one that appeared on the phone in between. `mv -n` and a look afterwards close it.
- N7: when Explorer does not start, the plain copy just made is forgotten until the app closes.

## Questions for the owner

- N1: should backups that changed nothing stop counting as versions? Advice: yes.
- F57: scroll places and open sections would start fresh at each start. Advice: fine.
- Group 5 above: skip those seven, or build them all?
- "Carry on where it stopped" for big files, after these fixes.
