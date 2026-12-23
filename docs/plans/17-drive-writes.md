# 17 Speed: writing less to every drive

What the code review and the drive trials of 22 and 23 December 2026 found, checked again on 23 December, so the work can go on from this page alone.
Waste means everything a drive receives beyond the new data. What is built is marked in [17-drive-writes-build.md](17-drive-writes-build.md).

## Rules for every fix

1. No check, second read, flush or saved record that protects a user's files is removed or weakened. It may only be made cheaper.
2. Every file is flushed before it takes its real name.
3. Each fix names the protection its lines give today and the test that shows it stays, with a cut at every step.
4. Each group of fixes is measured before and after with the `writes` timing runs ([TESTING.md](../../TESTING.md)).
5. Backups stay byte for byte.

## The balance between checking and wear (proposed, not approved)

What the drive makers say:

- **Flash (SSD, USB stick):** writing wears it, reading hardly does. Western Digital: reads "do not meaningfully affect" the part of a cell that wears out
  ([white paper](https://documents.westerndigital.com/content/dam/doc-library/en_us/assets/public/western-digital/collateral/white-paper/white-paper-ssd-endurance-and-hdd-workloads.pdf)).
  Very many reads of one block can still make a drive move its data.
- **Small scattered writes wear flash far more than long ones.** One industrial 32 GB stick is rated for 3,216 TB of long writes but 184 TB of small ones, 17 times less
  ([Swissbit U-500](https://www.swissbit.com/data/U-500/U-500_fact_sheet.pdf)). No rating was found for an ordinary stick.
- **Hard disks:** makers count reads and writes together ([Seagate](https://www.seagate.com/support/kb/annualized-workload-rate-005902en)), so reading has a limit too, but a high one.

So the two goals rarely fight: **check by reading, write each thing once.**

| When | What is checked | Cost | Today |
|---|---|---|---|
| Every file, every backup | Size and time on the phone after the copy, SHA-256 made as the bytes pass, flush before the real name, old version kept | About 1% more writing for photos and videos | yes, stays |
| A little at every backup | The new copies are read back from the drive itself, and a part of the older ones in turn, up to a time limit | Reading only | **no: new, needs the owner's go** |
| Before anything is deleted or put back | Full proof of the very files concerned | Reading only | yes, stays |
| When the user presses Verify | Everything | Reading only | yes, stays. The app may suggest it, never start it |

The second row fills a real gap. Today an older copy that goes bad on the drive, or a new one a poor stick stored wrongly, is noticed only when someone presses
Verify, restores or frees up space. Its time limit (about a minute to start with) is a guess to be tested, and the read must be shown to come from the drive and not from memory.

**A write budget for each job, kept by an automatic test.** The bytes the app asks Windows to write were the same in both runs of all 43 jobs, so a test holds them to a limit:
`each_kind_of_job_writes_no_more_than_its_budget` in `tests/it/disk.rs`, with smaller backups and the same limits.

| Job | Asked before the fixes | Budget |
|---|---|---|
| Nothing changed, 20,000 files with messages and apps | 7.68 MB | 0.01 MB |
| Photos and videos with a password | 2.00 times the data | 1.01 times |
| "Check file contents", nothing changed, File transfer | all the data once | 0.01 MB |
| One new photo of 3 MB, 20,000 files | 4.92 MB | as today: the photo and the list once |
| Photos and videos without a password; Verify | 1.00 times; nothing | as today |

**Where a check does cost writing, the check wins:** the flush of each file (F7, F8, made cheaper below), the saves of the signatures (F18, made cheaper below), the flush of a copy opened in another program (F12), and the list
saved before a file is replaced. These cost most with thousands of tiny files, and little with photos and videos.

## What the second check of the numbers changed

Both trial tables were built again from the raw runs and match. The code behind each finding was opened again, and the agreed fixes describe it correctly. These points
were unproven or gave a wrong picture:

1. **"119x" is about waste, not about the life of the drive.** The app itself on the USB stick, 60 MB of photos: 122.06 / 122.05 MB with a password, 60.84 / 60.82 MB
   without. Locking in memory halves the writing; it does not make it 119 times less.
2. **On a fast SSD, F1 gains only with big files over USB debugging.** A 300 MB video there made the SSD write 583.6 MB, but 300.6 MB in File transfer mode; photos cost 1.01 to
   1.02 times the data in both.
3. **F4 is now measured:** 20,000 files, nothing changed. Files only 0.14 / 0.12 MB, with messages 4.02 / 4.01 MB, with messages and apps 7.89 / 7.89 MB. The list is written four
   times. At 100,000 files that is about 38.4 MB, worked out from this.
4. **F6 is now measured, and matters on slow drives.** The drive received, on the stick and on the SSD: a 300 MB video 319.2 and 0.4 MB, 60 MB of photos 64.3 and 0.4 MB, 1,000 files
   of 8 KB 26.7 and 3.8 MB. Windows drops most of it on the SSD.
5. **F5 may gain almost nothing on an SSD.** The trial's stand-in for USB debugging wrote 108 to 110 MB, the app itself 94.8 to 100.4 MB, and the folder renamed once 94.4 to 94.5 MB. The third look below keeps it for sticks.
6. **All byte counts are what Windows sends to the drive.** What the drive then writes inside itself cannot be seen, and is worse for small writes.
7. **Not measured, still from the code:** F2 (300 changed folders, 578 MB) and the archive import. Few people replace files in 300 folders at once, so 578 MB is an extreme case.

For a healthy SSD none of this decides its life: 14 GB a year (F4, 100,000 files, a backup every day) is far below the hundreds of TB such drives are rated for. The gain is for USB sticks, memory
cards and old drives, and in time.

## Where 100 times less waste is possible

| Case | Verdict | Why |
|---|---|---|
| Photos and videos with a password | reachable | Trial, 60 MB on a USB stick: 60.96 MB of waste became 0.51 MB (119x), so half the writing in all. A 300 MB video over USB debugging makes the SSD write 583.6 MB today |
| Repeat backup, messages and apps unchanged | at least 56x less writing in all | Measured: 7.89 MB at 20,000 files, against 0.12 to 0.14 MB for files only |
| "Check file contents", nothing changed | reachable on a slow drive | Measured: every file is saved again, then deleted. 319.2 MB on the stick for a 300 MB video, 0.4 MB on the SSD |
| Photos and videos without a password | little left to gain | The drive writes 1.00 to 1.01 times the data. F31 may take part of the rest on a stick |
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
5. **Last:** F9, F11, F19, F33, F39, F41, F42. Agreed as safe, but they touch passwords, damaged records and the removal of old versions, and
   save almost nothing. They stay on the list, as every true finding does, one change at a time.

6. **From the third look:** F36, F8, F43 with F26, F52, F5, F24. Then F31 and F18, then those that save time or reading, each after its test.

The write budget test comes with group 2. The little check at every backup is a change of its own, after group 2.

How each is built, tested and undone, in 16 groups: [17-drive-writes-build.md](17-drive-writes-build.md).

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

## Third look: the same check for less (proposed, not reviewed yet)

The review left 24 findings as they are and dropped one (N4). The owner asked to look at each again: not "is it a check?" but "can the same check cost less?". Sixteen can, and seven of the last nine as well. These designs are
new: each needs the plan review and its own cut-off tests before it is built.

**Saves writing (7)**

| Id | How the check stays | Gain |
|---|---|---|
| F36 | Files that get another name here are fetched up to 200 at a time from one folder, each under its number in one staging folder, as `fetch` already can. Every file is still flushed and looked at again on the phone | Measured: the SSD received 35 MB before and 19 MB after, the stick 13.4 and 6.0 MB; 2 to 4 times faster. The review's "no extra bytes" was wrong |
| F8 | Unpack a batch, flush every file of it, and only then go on. The folder still takes its name after the last flush. Limit a batch by bytes too | Measured: 37 and 30 MB on the SSD, 2.5 times faster; 8.6 and 7.8 MB on the stick, about 2 times faster (8 threads; the app uses 1 on a stick, not tested) |
| F5 | A folder that is new in the backup is renamed once, never over an existing one; on any refusal, file by file as today. Its files are announced in the log first; links are checked; Windows first | Trial: 1.9 times less waste on the stick, little on the SSD |
| F24 | Plain renames, then one flush of each target folder before "Done". The photo is still flushed before its rename, and the backup still has it. That the folder flush covers the renames must be shown first | Measured: 62.3 and 58.3 MB on the SSD for 500 photos, nothing on the stick |
| F43 | App installers go to the phone as a stream, as adb itself does (`install-create`, `install-write ... -`, `install-commit`). The checksum is compared before the commit; when it is wrong, `install-abandon`. Older phones: as today | With a password: the whole size of the apps, once, no longer written to the computer |
| F26 | The helper goes the same way, straight from the app's memory: no file another program could change | One helper file for each install |
| F52 | Before an opened copy is shown again it is hashed and compared with the hash made when it was written, and the locked file must still be the same one. Never after the backup is locked again | One whole copy for each repeated click |

The adb steps are in [adb_install.cpp](https://raw.githubusercontent.com/LineageOS/android_packages_modules_adb/lineage-21.0/client/adb_install.cpp).

**Saves time or reading (9)**

| Id | How the check stays | First |
|---|---|---|
| F7 | One `syncfs` for a batch, through a folder opened before the first write, so an earlier error counts and a pulled drive is noticed; then one `fsync`, because on FAT `syncfs` does not tell the drive to empty its own memory. Kernels before 5.8: as today | A test on Linux |
| N4 | A job that only read flushes the folder that held its lock, not the whole drive | With F7 |
| F15 | The same listing, only of the folders the restore touches; a storage that does not answer still stops the restore | A phone test |
| F46 | The inbox folder is made once, and again after a failed batch | With F16 |
| F49 | The first look uses size and time; the full hash right before each delete stays | N6 first, then a phone test |
| F48 | A photo compared in full once is skipped while both files keep the same ID, size, time and change time. FAT and exFAT: as today | A test with changed files |
| F34 | A finished run notes in its record that nothing was left over; only runs without that note are searched | Measure the search |
| F17 | A plain photo's preview is read alone once the little check at every backup finds damage instead. Locked photos: as today | The little check |
| F10 | The marker is skipped only when a look first finds no file, list, leftover or old password file to change | Last: two tiny files on a rare press |

**The last nine: seven more have a way**

| Id | How the check stays | Gain |
|---|---|---|
| F31 | Bytes from the phone are gathered to 1 MB before they are written. They are hashed as they come, and the buffer is emptied before the flush, so a failed write still shows | Measured, 60 MB in pieces of 60,000 bytes: the stick received 62.37 MB before and 60.20 after (12 times less waste, 1,055 and 87 writes), the SSD 300.36 and 300.22 of 300 MB. The app wastes at most 0.84 MB there today, so the real gain is smaller. The pieces a phone sends must be looked at |
| F18 | The old signature of one list goes in the same save that adds the next list's new one; the last goes at the end of the job, also after an error. Between two lists both signatures are there, which is what a crash between today's two saves leaves too | Measured, 10 lists: a third less, 0.80 and 0.54 MB on the stick |
| F35 | When the direct way fails, it is tried once more on a new connection before adb.exe takes over. A copy adb.exe still makes is read once for its sum, as today | Fewer second reads, and with a password fewer plain copies. How often is not known |
| F32 | The adb this app downloaded is held open so that no program can change, delete or rename it, checked once after that, and let go before the app updates it. An adb of another program: as today, or it could not be updated while this app runs | Tried on a copy of adb: it starts, and every change is refused. Safer than today, which compares only the time. The time saved is nothing: 0.06 ms for each command |
| F59 | One line on the phone asks which app is the messages app and removes the helper only after a whole answer that does not name it; otherwise it closes the notice. No time is left between the question and the removal | Safer, and up to three phone commands fewer at the end of a restore. A phone test |
| F50 | Only the files just deleted or set aside are asked about, old names included, as `update_sums_before` already does for a backup. Other lines stay, so a file missing for another reason is still reported by Verify | No walk of the whole backup |
| F56 | A list read less than ten seconds ago is used again when the app changed nothing since. A page left open is older than that today | A few small looks |

**Needs the owner:** F12. The flush stays for a copy opened in another program: 300 MB looked at for ten seconds is 300 MB with it and 104 MB without, but it is what reports a failed write. A photo shown
in the app's own window would need no plain copy at all, which is also more private. That is a new screen, so it is a choice of its own. Videos: as today.

**Stays:** F44, the restore report. It is one small file for each restore, and leaving it out would lose the record.

So 62 of the 64 have a fix, one (F12) waits for a choice and one (F44) stays.

Measured on 23 December with made-up files, two rounds on each drive, every file read back and equal: 1,000 (SSD) and 200 (stick) renamed files of 8 KB, 2,000 and 400 unpacked files of 8 KB,
500 and 100 photos of 100 KB, one file of 300 and 60 MB, 10 lists. It is a stand-in, not the app.

## Small faults found on the way

- N6: "Free up space" can put a changed file back over a new one that appeared on the phone in between. `mv -n` and a look afterwards close it.
- N8 (Linux): the flush before "Free up space" deletes from the phone opens the drive only then, so it can miss an earlier failed write, and on FAT it does not empty the drive's own memory. Each copy was flushed
  on its own when it was made, so this is a second safeguard with a gap. The fix is the one of F7.
- N7: when Explorer does not start, the plain copy just made is forgotten until the app closes.

## Questions for the owner

- N1: should backups that changed nothing stop counting as versions? Advice: yes.
- F57: scroll places and open sections would start fresh at each start. Advice: fine.
- F12: a window in the app to look at a locked photo, so no plain copy is made? It is a new screen.
- The little check at every backup: build it? Advice: yes, after group 2.
- "Carry on where it stopped" for big files, after these fixes.
