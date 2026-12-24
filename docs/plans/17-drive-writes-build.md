# 17 Speed: the build plan for writing less to every drive

How the 62 fixes of [17-drive-writes.md](17-drive-writes.md) are built. That page says why each is worth it and what was measured; this one says what changes, what protects the user's files afterwards,
which test shows it, and how to undo it. A fix is built when its row says so. Two of the 64 findings are not here: F12 (a photo window in the app, a feature of its own) and F44 (the restore report, which stays).

## Rules

1. One fix, one commit, on `claude/storage-check`. A large fix has several commits, each of which works alone.
2. The test comes first and must fail for the right reason. Where files are saved, it cuts the job off at every step.
3. No check, second read, flush or saved record is removed or weakened. **A fix that turns out to need that is left out and reported**, not built in a weaker form.
4. Backups stay byte for byte. Backups, settings and locks of older versions keep working, and an older version of the app can still read a backup made by this one.
5. Before each commit: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo medium`. On the build computer the clipboard test
   `a_recovery_key_goes_on_the_clipboard_with_every_mark` failed before this work began and stops the groups after it, so `cargo test --no-fail-fast --bins --tests` runs too.
6. Groups are built one after another, never two at once: many touch the same files. Each group is reviewed before the next starts.
7. A fix marked **phone** or **Linux** is finished only after it passed there. Until then its line here says so.

## Undoing

- The tag `storage-fixes-start-2026-12-23` is the commit before the first fix. Each group starts with a tag `storage-fixes-group-<number>`.
- One fix is undone with `git revert <commit>`: it adds a commit and loses nothing. When a later fix stands on it, the later one is reverted first; "Needs" below names them.
- No fix changes how a backup is stored, except two that only add to it: F34 (one more field in a run's record) and the little check (where it got to). Both are ignored by older versions, so undoing never strands a backup.

## The groups

| Group | About | Fixes | Commits | Needs |
|---|---|---|---|---|
| 1 | Protect first | N5, F57, F58, N3, N2, N1, F13, F54 | 6 | - |
| 2 | Locked files written once | F1, F21 | 5 | 1 (F13) |
| 3 | Nothing changed, nothing written | F4, F6, write budget test | 3 | 2 |
| 4 | Many files, one save | F2, F3, F36, F31 | 4 | 2, 3 |
| 5 | Lists and renames | F18, F19, F8, F5, F24 | 5 | 2, 4 |
| 6 | Not saved again when equal | F22, F23, F40, F47 | 4 | - |
| 7 | Photos and odd files | F37, F38, F30 | 3 | 2 (F30) |
| 8 | Copies opened in other programs | F55, F51, F52, F53 | 4 | 1 (F54) |
| 9 | adb on the computer | F25, F27, F28, F29, F32 | 5 | - |
| 10 | Helper and apps, phone | F43, F26, F14, F59, F20 | 5 | 2 |
| 11 | Restore | F16, F46, F45, F42 | 3 | 10 (F43) |
| 12 | Asking the phone less, phone | F15, N6, F49, F35 | 4 | 11 |
| 13 | Reading less | F39, F33, F50, F56, F34, F48 | 6 | 3, 4 |
| 14 | Password | F9, F11, F41, F10 | 4 | 5 |
| 15 | Linux | F7, N4, N8 | 2 | 4 |
| 16 | The little check | the check, F17 | 2 | 13 |

## After every group, before the next one starts

1. **Review:** every commit is read again against its line here, with the question which protection its old lines gave and where that is now.
2. **Test:** all tests run again, not only those of the group.
3. **Measure:** the `writes` timing runs are done again on an SSD and a USB stick, two rounds, and compared with the numbers from before the group. A group that saves time or reading is measured for that instead. The result
   goes in the table below. A fix that does not gain what it promised is reported, and the owner decides whether it stays.
4. **Look for more:** what still writes or reads more than it needs, now that this group is in? Each idea goes in the list below with its reason and its risk. It is not built inside the group; the owner decides.

| Group | State | Measured after it |
|---|---|---|
| 1 | built and reviewed on 23 December 2026 | As before, as expected: this group protects. A backup with nothing new makes 3 writes in place of 5; with messages and apps 7.86 MB (7.89 before); 60 MB of locked photos on the stick 122.07 MB (122.06 before) |
| 2 | built and reviewed on 23 December 2026 | 60 MB of locked photos: the app asks for 60.01 MB in place of 120.01; the stick receives 61.65 MB in place of 122.07; the SSD 60.67 in place of about 60.95. Without a password as before. One thread locks big files at about 1,350 MB/s, 3 MB photos at 950 and files of 20 KB at 285, on a computer with AES and SHA instructions |
| 3 | built and reviewed on 23 December 2026 | SSD, 20,000 files with nothing changed: with messages 0.09 MB (4.0 before), with messages and apps 0.08 MB (7.9 before). "Check file contents" with nothing changed, stick: a 300 MB video 0.07 MB (319.2 before), 60 MB of photos 0.07 MB (64.3 before), 1,000 small files 0.08 MB (26.7 before); SSD: small files 0.5 to 0.7 MB (3.8 before), the rest 0.1 to 0.2 MB (0.4 before) |
| 4 | built and reviewed on 23 December 2026 | SSD, File transfer mode, groups 2 to 4 together: 5,000 files of 8 KB 91 MB (170 before), locked 92 MB (202 before); 100 photos of 3 MB 301.6 MB (303.7 before). Stick, 20 photos over USB debugging, in pieces of 64 KB as a phone sends them, with F31 at 4 MB: locked 61.03 MB (61.65 before group 4), open 60.88 MB (61.00 before group 4), see below |
| 5 | F18, F19, F8 and F5 built and reviewed on 23 December 2026; F24 left out, see below | Before and after, two rounds that agree. 1,000 files of 8 KB in 40 new folders over USB debugging: stick 28.8 MB (41.8 before), SSD 18.5 MB (20.8 before). The same unpacked from an archive: SSD 15.7 MB (20.5 before), stick as before (26.8), where files are flushed one at a time. Ten older versions removed, password: stick 0.27 MB (0.51 before), SSD 0.21 MB (0.46 before), 2 writes by the app in place of 22. One tiny new file, password: stick 0.289 MB (0.301 before) |
| 6 | built and reviewed on 23 December 2026 | Not measured in bytes: tests show that each file is not written at all when nothing in it changed. The gain is the size of those files, a small one |
| 7 | built and reviewed on 23 December 2026 | Not measured in bytes, as the gain is small and rare. Shown by tests: a stream with three odd files and a normal one makes 1 file in place of 4 (an odd file cost at most 512 KB); a sealed JPG is not opened a second time for its time; when the third of eight JPGs cannot be saved, 7 are saved in place of 2 |
| 8 | built and reviewed on 23 December 2026 | Not measured on a drive; what is spared is one plain copy, as large as the file, for each repeated click. Shown by tests: two clicks on one locked file and one on another make 2 copies in place of 3; a locked file opened again makes no second copy; a second click on a phone file no longer starts its copy again. An open that uses the old copy reads that copy and the locked file whole, so it is not faster |
| 9 | F25, F27, F28 and F29 built and reviewed on 23 December 2026; F32 left out, see below. F28 passed with Google's own zip on Windows on GitHub; the same download on **Linux** (F28, F29) has not run there yet, as it comes after the tests that failed on 24 December | Not measured in bytes; nothing here writes to the backup drive. Shown by tests: the tools folder is tried once in place of at every look; a folder that is there already is refused before the download of about 8 MB; only the three files that are kept are unpacked |
| 10 | F43, F26, F14, F59 and F20 built and reviewed on 24 December 2026; checklist steps 154 to 157 passed on Android 6 and 14 on GitHub, see "Where group 10 stands" | Not measured in bytes. Shown by tests: a locked installer is sent with no open copy on the computer; the helper is sent from memory; a helper the user keeps is not installed again by a restore; its end takes one command in place of up to five; two jobs of one connected phone test its `tar` once in place of twice |
| 11 | F45 and F16 with F46 built and reviewed on 24 December 2026; F42 left out, see below. Checklist step 158 passed on Android 6 and 14 on GitHub, and so did the tests of F45 on **Linux** | Not measured in bytes. Shown by tests: an app that needs no plain copy makes no folder in the temp folder; a locked picture message goes to the phone with no open copy on the computer; two batches of picture messages make the inbox once in place of twice |
| 12 | N6 and F35 built and reviewed on 24 December 2026; F49 and F15 left out, see below. The longer **phone** test of N6 and its tests for **Linux** passed on GitHub | Not measured in bytes. Shown by tests: a new file that appears just before the move back stays whole; a file that could not go back is named; a copy whose connection broke once comes the direct way, with no adb.exe |

**Settled in group 4:** F31 first gathered 1 MB, and open photos on the stick went from 60.88 to 61.55 MB. It was not only the test, whose made-up phone hands over a whole photo at once: measured again on the stick with pieces of 64 KB, two rounds
that agree to 0.02 MB, it wrote 61.00 MB without gathering, 61.55 with 1 MB and 60.88 with 4 MB (locked: 61.65, 61.71 and 61.03), in 1,250, 520 and 280 writes. So it gathers 4 MB now. Photos larger than 4 MB and videos were not measured this way.

**F24 is left out:** its condition was not met. Microsoft's FAT driver does nothing when a folder other than the top one is flushed, and nothing was found that settles it for NTFS or exFAT. Photo export stays as it was.

**F32 is left out:** it could not be made as safe as today. A held file cannot be written, and its folder cannot be renamed, but a junction higher up could be pointed elsewhere while the file was held, and the same path then gave another file. Today's look at the times
would likely notice that and check the signature again. Holding would also stop the user from replacing adb while the app runs. It spares no writing, only four small looks for each command.

**F42 is left out** (the owner, 24 December 2026): it spares only reading, and little of it. The second walk comes right after the first, when the computer usually still has the folder lists in memory: listing 37,842 files took 0.35 to 0.42 seconds on the SSD each time. A full USB stick was not measured.
For that, the cleaning would have to be split over the places the listing skips, and each is a chance to miss a leftover. A restore walks the backup twice, as before.

**F49 and F15 are left out** (the owner, 24 December 2026): neither spares any writing on the computer, and what they gain was never measured. With F49 the user would confirm a delete with "up to" a number of files in place of the exact one, and more changed files would be moved aside and back on the phone.
With F15 a restore would no longer see that the phone cannot list its whole storage, which today stops it before anything is copied. If a restore or "Free up space" feels slow, it is measured on a real phone first.

**Limits of group 5:** F5 is for files that are not kept locked, and for the first 200 files of a folder. F18: the old signature of the last list saved counts until the job ends, not only until the list is flushed. A first signing cut off while a password is set is not finished by the next job, so that loop still saves once for each version.

**Ideas found on the way** (not approved, not built):

- **Add to the checksum list, do not write it whole.** One new photo in a backup of 20,000 files writes the list of 1.92 MB again, a changed one writes it twice; at 100,000 files it is about 9.6 MB each time. New sums could go
  in a small journal beside the list, as the list of renamed files already has, and be merged now and then. Up to 100 times less waste for the everyday backup. Risk: an older app, or `sha256sum -c`, does not see the journal, so how
  and when it is merged needs a design of its own. After group 5.
- A stopped backup that only added files is not shown as a version but counts when old ones are removed, so it can push out a real one.
- A locked file reaches the drive in more pieces than an open one: 565 writes in place of 282 for 20 photos on the stick, for the same bytes. Built with F31 in group 4.
- Older than this work, seen on the way: on Linux, a protected archive with names too long for the drive is opened with "settings do not match", though they do. Everything is then locked, so it errs on the safe side.
- Older than this work, seen on the way: a file that had gone bad in a backup before it was saved as an archive by an older version gets a fresh sum on import, so the damage no longer shows.
- Older than this work, seen on the way, not tried: a made-up archive with a file `encryption.json` inside a `history` run could make that run's locked copies unreadable.
- An app update saves the checksum list twice before the end: for the installers, then for the app's list of pieces. Dropping both sums together would save one.
- Older than this work, **fixed on 23 December 2026** with the owner's yes, before group 5: a new picture of a picture message was deleted when its name differed from an older one's only in capitals (commit f19fcc5), and a
  USB debugging backup that broke off could take a photo out of the older versions when it was still open in a backup with a password (commit e4477aa).
- Older than this work, **fixed on 24 December 2026** with the owner's yes, after the first run on GitHub: an older picture of a picture message that could not be moved away stayed beside the new one for good. The next backup now moves it into history (commit 52dce5a).
- Seen in the same run and **fixed on 24 December 2026**: on FAT and exFAT drives under Linux, a new picture whose name differs from an older one's only in capitals kept the older name, while the lists had the new one (commit 985abc9). Tried on Windows with the way for Linux switched on;
  on such drives it still has to pass in the checks on GitHub. A picture that already has the older name is not renamed.
- The same run showed eight tests that FAT and exFAT drives cannot pass, as they date a file 1970 or make a link. They were corrected or left out there (commit 43b52d1).
- Older than this work, **fixed on 23 December 2026** with the owner's yes, before group 6: the other way round, with older copies still locked and new ones open, even a backup that ended well hid those photos from the older versions,
  in both ways of connecting (commit 7fc09fc).
- Left from that fault, waiting for the owner's answer: a backup it already hit is not repaired. Nothing is lost, but the oldest version does not show the photo, and once the password change is finished the version just before "Password change"
  shows the old photo in place of its own. `settle_both` in `src/password/protect.rs` could put the locked copy into the history of the run that wrongly noted the photo as added, when that run is still kept.
- Older than this work, seen on the way: when a run is cut off before its record is saved, a later password change drops the sums of the copies it kept. The photos stay right, but Verify counts them as not checked.
- Older than this work, seen on the way, not tried: a crash while a password is being set can leave older versions that count as changed for good.
- F5: the rename that refuses a taken name was not looked at with very long Windows paths; when it fails, the files go one by one as before.
- Older than this work, **fixed on 23 December 2026** with the owner's yes, before group 7: a copy that a crashed run left half written is known by the number of its process, and stayed for up to 24 hours when Windows had given that number to another
  program, or for good when the app itself got it. After a crash while a password was removed, that can be an open copy of a protected file. On Windows a copy created before the process with its number started now goes at the next cleanup
  (commit cb41714). It goes by the creation time, as a copy still in use can have the phone's old date as its modified time. Names this run is using are never removed. Not covered: Linux keeps the old rule, and so does a number used again within
  30 ms. Not tried on a real FAT32 or exFAT drive. That this fault made `a_password_turned_off_and_killed_at_any_step_can_be_finished_or_undone` fail once is likely, not shown. The tag `storage-fixes-group-7` is the commit before this fix.
- Older than this work, seen on the way, not tried: "Delete copies" (`delete_one` in `src/tools/dupes.rs`) moves a copy to a staging name before it compares it. After a crash in that moment the next cleanup deletes it. Something is lost only when that copy
  had changed since the search and so was no longer the same as the one that stays.
- After a JPG that cannot be saved, the conversion still ends with that batch of at most eight photos. When a folder has a JPG's name for good, each run so adds at most seven photos. It could go on with the later batches and name the failed one at the end. A choice for the owner; nothing is lost.
- Stop is asked between the saves of a batch since F38, so up to seven photos already converted are converted again the next time.
- A phone copy that fails or is cancelled leaves its empty folder until the list of files closes, as a locked file's copy did before F55. No bytes, only an empty folder.
- Since F25, an app folder that turns read-only while the app runs is noticed only by "Get adb" or after a restart. Until then adb is not searched in the tools folder under LocalAppData. No file of the user is touched by this.
- Older than this work, seen in group 10, not fixed: during a transfer with a safety backup, the backup's notice on the phone uses the key of the transfer's notice, so the end of that backup closes the transfer's notice before the
  restore is finished. No file is touched; the phone only stops showing that it is being changed.
- Older than this work, seen in group 10, not fixed: when the phone is unplugged just after the helper was installed, a restore still tries to open its notice. The cleanup afterwards is as always.
- Android 7.0 may say nothing after an app was installed well. The restore then counts it as refused, as adb itself does.
- `a_command_that_prints_too_much_is_ended` runs into its time limit when many test programs run side by side. It passes alone and with all tests of `phone::`.
- A run killed before its first log line leaves an empty history folder, listed as a run without a number.
- With the automatic zoom, resizing the window can save the settings once a second. The zoom need only be saved when it was set by hand.

## Group 1: protect first

| Fix | Change | What still protects | Test |
|---|---|---|---|
| N5, F57 **(built)** | `src/disk/settings.rs`, `src/app/main.rs`, `prefs.rs`: settings in a file of the app's own (`settings.json`, beside eframe's `app.ron`), saved with `write_whole` only when they changed. The theme and the zoom move into `Prefs`; `persist_egui_memory` off; the old eframe file is read once, marked as moved, and its `egui` key removed | An unreadable file is told apart from a missing one: the app says so and never picks another backup folder by itself | A cut at each step leaves the old or the new settings; old file carried over; unreadable file |
| F58 **(built)** | Settings no code reads are not in the new file, and are taken out of eframe's old one | An old file that has them still loads | Load an old file, save, look at the keys |
| N3, N2 **(built)** | `src/disk/lock.rs`: under `HELD`, read the lock first; when it is this run's, add to the count and write nothing. Lock file gone while the count is above zero: make it again and add to the count | The lock goes only with the last job | Delete the lock with two jobs, end one, lock still there; a second job makes no flush |
| N1 **(built)** | `src/library/history.rs`, `prune.rs`: a run that changed nothing saves no record; prune counts real versions only. Such runs of older versions are not counted either | The newest real version is always kept; a run's folder goes only when truly empty | Ten empty backups push nothing out |
| F13 **(built)** | `src/backup/adb.rs` `room_needed`: add the size of the largest protected file and what locking adds | The check gets stricter, never looser | Free room between one and two copies: refused before anything is copied |
| F54 **(built)** | `read_page.rs` uses the picker's `no_room` | A check is added | Too little room: a clear message, no file |

After F1 a file is no longer there twice, except when adb.exe copies it. F13 is then looked at again in group 2, and stays for that case.

## Group 2: locked files written once (F1, F21)

1. **A sealing writer in `src/store.rs` (built).** Bytes go in, locked bytes come out. It holds one chunk back, because the last chunk is marked in the file, and ends only on an explicit "finished". It gives both sums, of the plain
   and of the locked bytes. Dropped without that call, it leaves a file that does not open. Tests: same result as today's sealing for sizes 0, 1, one chunk less one, one chunk, one chunk more one, many; cut at every step.
2. **File transfer (built)** (`src/backup/mtp.rs` `download`): writes through it. Size and second look at the phone come before "finished". Its room check now counts one copy, not two.
3. **USB debugging, one file at a time (built)** (`src/phone/link.rs` `fetch_on`, `src/backup/pull.rs`): the final place, and so the key's place, is passed down. adb.exe's own copies: as today.
4. **USB debugging, the stream of small files (built)** (`src/phone/tar.rs` `land`): the same. The room check of USB debugging (F13) still counts the largest protected file twice, as adb.exe may have to copy any file.
5. **Importing a protected archive (built)** (`src/library/archive.rs`, F21 with it): read the mark first, lock each file as it is unpacked with the scope the mark claims, and hash the plain bytes on the way for the archive's own
   checks. The mark is proven at the end as today; when it is false, everything is locked before the folder takes its name. Run records are then saved once, with every file's old, short and final name known. Only a mark that proves false still costs a plain copy of what it left out, and a second save; the room check keeps counting for that.

What still protects: every locked file has a staging name until it is whole and flushed; size, time and sums are checked as today; damage found in an archive is still named. New: no plain copy on the drive at all, shown by a test that looks for one
during a protected backup. F13's extra room is then needed only for adb.exe's copies.

## Group 3: nothing changed, nothing written

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F4 **(built)** | `src/backup/data.rs`, `adb.rs`, `checksums.rs`: the sums of a group (personal data; app lists and old app pieces) are dropped in one save, just before the first real change in it, not at the start. `keep_data` says whether it wrote | The drop still comes before the change and a failed drop stops it. Both names of a file are dropped. A file with no sum still gets one. Attachments and removals are covered too | Second backup with messages and apps: no list write; cut between drop and change |
| F6 **(built)** | `src/backup/mtp.rs` `download`: with "Check file contents", hash without a file; when it differs, download again as a normal copy. The second download is compared too: when it is what the backup has after all, nothing is replaced | Stop, length and the look at the phone afterwards stay in both passes; the kept copy is still staged and flushed | Unchanged: no file made; changed: replaced, old one in history |
| Budget **(built)** | A normal test in `tests/it/disk.rs` holds each job to the bytes it may ask Windows to write (table in 17-drive-writes.md). Windows counts the writes of a whole process, so the test runs its jobs in a process of their own. Windows only, as the counter is | It fails when a later change writes more | Itself |

## Group 4: many files, one save

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F2, F3 **(built)** | `src/backup/mtp.rs` `Batch`: the files of **one folder** go in batches of at most 200 files and 64 MB: downloaded and staged, flushed, their sums dropped in one save, announced in one log write, then renamed one by one. Two commits: replaced files, then new files. The sums of files sure to change (another size or time) still go in one save for the whole folder, before its downloads: one save for each batch would be more | The order download, flush, drop, log, rename is today's. Stop, Pause, an unplug or a full drive: what came whole takes its place in that order. No batch goes over a folder's edge. New files are announced only when they lie flushed in staging, as USB debugging has always done, and not as new when the backup has them under their other name (open or locked) | Cut after every step and every rename: `sha256sum -c` passes, each version of the history shows what it showed before; count the saves |
| F36 **(built)** | `src/backup/pull.rs` `group`: renamed files of one folder go together, up to 200, each under its own number in staging | Same flush, second look and log order. Two names that clash never meet, as the number is the name | Clash in capitals only, a `:` in a name, a file that fails among 200 |
| F31 **(built)** | `src/store.rs` `Gather`: a 4 MB buffer before the file for every copy that comes from the phone (`link.rs`, `tar.rs`, `mtp.rs`), emptied before the flush. It grows with the file, so a small one takes little memory. Its error is the copy's error. Stop still works between pieces | Sums are made of the bytes as they come; size check and flush unchanged | A write that fails only when the buffer empties is reported; cut at each step |

A first backup of many tiny files in File transfer mode gains from the second commit of F3. The second reader did not agree to it; the reason (a line "added" for a file that never came) was
checked in `as_of_in` and changes no version. The commit is separate so that it can go alone. **If its test shows any version changing, it is left out.**

The tests showed one such case, in the code from before F3 as well: a photo whose older copy is still open in a backup with a password was announced as new, and when it never came the older versions lost it. It has a
commit of its own, before the one for new files; with it no version changes.

## Group 5: lists and renames

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F18 **(built)** | `src/password/lists.rs`: a list's old signature goes in the save that adds the next list's new one; the last goes when the job ends, on an error too | Until then both are there, as between today's two saves. After a crash the next job tidies up before it saves | Cut at each step: no list of the app counts as changed; at the end one signature each |
| F19 **(built)** | `prune.rs`, `protect.rs`: signatures saved once after the loop, on an error too | Leftover lines are tidied before a name is used again; a signing that was cut off is finished next time | Cut in the loop, then prune again |
| F8 **(built)** | `archive.rs`: unpacked files are flushed in batches (200 files or 64 MB) with `flush_all_open` and the drive's own number of threads | The folder takes its name only after every flush went well | `an_unpack_cut_off_at_any_step_leaves_no_backup_or_a_whole_one`, with a flush that fails in the middle |
| F5 **(built)** | `pull.rs`: a folder the backup does not have is renamed once. Windows only. Announced first; link checks stay; any refusal goes back to file by file | The rename never replaces. Leftover staging folders of dead runs only are cleaned | Folder appears meanwhile, link in the way, cut before and after the rename; NTFS, FAT32 and exFAT |
| F24 **(left out)** | `src/export/photos.rs`: plain renames that still refuse a taken name, then one flush of each target folder before "Done" | Each photo is flushed before its rename. **Only if a folder flush is shown to cover the renames; else it is left out** | Taken name refused; a failed folder flush is told to the user |

## Group 6: not saved again when equal

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F22 **(built)** | `src/export/mod.rs`: skip a text export whose file holds the same bytes. Calendar: only valid `DTSTAMP` values may differ | A link is never read as the file | Export twice, time unchanged; a broken stamp is written again |
| F23 **(built)** | `src/tools/contacts.rs`: skip only when the form the password asks for is there with the same text and the other form is not | One form only | `a_plain_copy_left_in_a_protected_backup_is_removed` |
| F40 **(built)** | `src/library/manage.rs`: `save_names` in place of `write_whole` | Same text, still saved whole | Merge without renamed files writes no list |
| F47 **(built)** | `src/restore/publish.rs`: compare the pending list before saving | A changed list is saved as today | Nothing sent: no save |

## Group 7: photos and odd files

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F37 **(built)** | `src/tools/heic.rs`: set the time only when it differs | The time is still looked at | `a_plain_jpg_left_in_a_protected_backup_is_sealed` |
| F38 **(built)** | `heic.rs`: after one photo cannot be saved, the others still are; Stop is asked between saves; any other kind of error, such as a full or unplugged drive, ends it at once. The job still ends after that batch of at most eight | The failed one is named | One failure in the middle of a batch |
| F30 **(built)** | `src/phone/tar.rs`: look at the first block before the file is made | An odd file is never kept; it is copied alone as today | No file is made for a file of zeros |

## Group 8: copies opened in other programs

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F55 **(built)** | `src/store.rs` `open_copy`: remove the empty folder after a failure | Only an empty folder goes | A failed copy leaves nothing |
| F51 **(built)** | `picker.rs`: a second click while the first copy is made does nothing | - | Two clicks, one copy |
| F52 **(built)** | `store.rs`: remember each copy with its sum and the locked file's random ID and size. Used again only when all three still fit, the backup is unlocked and was not locked since, and the locked file, read whole again, holds the same; else a new copy | A copy another program changed has another sum. A file damaged in place keeps its ID and size, so it is read again: added in the review (commit c84c29c) | Changed copy, changed backup file, locked again: each gives a new copy |
| F53 **(built)** | `picker.rs` `fetch`: the running copy goes on when phone and file are the same | Another phone or file ends it as today | Same file twice, another file, another phone |

## Group 9: adb on the computer

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F25 **(built)** | `src/disk/package.rs`: remember that the tools folder can be written; ask again after a failed write | Same question when it matters | Folder made read-only later |
| F27 **(built)** | `src/phone/setup.rs`: look at the target folder before the download too | The later look stays | Folder there: refused, nothing downloaded |
| F28 **(built)** | Unpack only the three needed files | The signature check is unchanged | A zip without one of them is refused |
| F29 **(built)** | Linux: read the list from curl's output, up to a size limit | Size and SHA-1 check of the zip unchanged | Existing list test |
| F32 **(left out)** | `src/phone/adb.rs`: the app's own adb and its DLLs are opened with `disk::hold`, **then** their signature is checked, and they stay held. Any other adb: as today | Nothing can swap them while held. If they cannot be held: as today | Held: a change is refused, adb starts; let go: it can be replaced |

## Group 10: helper and apps (phone)

1. **F43.** `src/phone/link.rs`: an install that sends each file as a stream (`install-create`, `install-write -S <size> <session> <name> -`, `install-commit`), as adb does. `src/restore/apps.rs` uses it for locked installers. The sum is compared
   before the commit; wrong sum, Stop, or an error sends `install-abandon`. A phone without this: today's way, with its flushed copy. The time of a file is set once.
2. **F26.** `src/phone/helper.rs`: the helper is sent the same way from the app's memory. Fallback: today's file with a name of its own.
3. **F14.** Only for users who keep the helper: use the one on the phone when its SHA-256 equals the carried one and it has every permission the job needs; else as today. The notice is closed whether or not the helper stays.
4. **F59.** One line on the phone asks for the messages app and, only after a whole answer that does not name the helper, removes it; else it closes the notice. A cut-off or empty answer keeps the helper.
5. **F20.** `src/phone/tar.rs`: remember a finished test for this connection, forget it at every disconnect; the test folder has a name of its own. A stopped test is never remembered.

Tests: the fake phone for every answer and every error, then the phone tests on Android 6 and 14, with a damaged installer that must not be installed.

**Where group 10 stands** (24 December 2026, before the push):

- **Built and reviewed:** F43 (d23ea07, 412ef2b, 84a0f7e and the phone tests 795060b), F26 (13ca437), F14 (8f96151), F59 (b5c0bd6) and F20 (8886e57, and the commit after 5a02357 for its last three points). All tests that run without a phone pass.
- **Run on phones:** checklist steps 154 to 157 passed on the Android 6 and 14 emulators on GitHub on 24 December 2026. The addition to step 20 is done by hand on a real phone and is still open. The branch that is pushed for it leaves out the mock-up commits fb5e38f and afd9c14.
- **The last three points of F20:** the phone's `tar` is asked about before each `tar` line, not once for a batch; the clean-up line removes only folders, never a plain file with the same name; and the test of a list that cannot be followed no longer depends on which thread is faster.
  The clean-up line was run by hand in bash and dash on Windows. Its own tests run only on Linux.
- **How F20 works:**
  - The result is kept in `Server` (`src/phone/wire.rs`), one for the whole app, for each phone, together with a connection from `Server::follow` that was opened **before** the test was sent. The adb server sends the whole device list on it at every change of
    a phone's state (`update_transports` in adb's `transport.cpp`), so a phone that was away always leaves a list without `<serial><tab>device`.
  - When the result is asked for, that connection is read without waiting (a non-blocking `peek`, then `next_list`). A list without this phone as `device`, the end of the connection or any error forgets the result, and the test runs again, also between two `tar` lines of one job. A change of another phone does not. No thread, no timer.
  - Kept: a test that ended and passed, and one that ended with an answer that is not empty and is wrong. A test that was stopped, late or cut off, an empty answer (the phone's storage may be full), a phone that left during its test, or a list that cannot be followed gives no result to keep: that job copies each file alone, and the next job tests again.
    An answer cut off in the middle while the phone stays connected looks like a wrong one, as `exec:` gives no exit code: that phone's small files are copied one by one until it is connected again.
  - The folder is `/data/local/tmp/pb-tar-probe.$$`. The line first removes folders left by tests that no longer run (no `/proc/<number>`), the old name without a number too. It touches only folders with exactly these names.
  - Tests: two jobs of one server test once; a phone gone or offline and back, the server ended, or a phone gone during the test: tested again; another phone, or one whose serial only starts the same, does not count; the line run by a real shell; on a phone, two jobs in turn and no folder left.
- **Settled in the review of F43:** the options equal those of `adb install-multiple`; an `install-create` that gives no answer leaves at most an empty session, which Android drops after some days; Stop while a commit waits may still let the phone install that app, as before.

## Group 11: restore

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F16, F46 | `src/restore/personal.rs`: attachments go as a stream with `Device::send`; the inbox is made once, and again after a failed batch. **Phone** | What did not end well is removed from the phone and its message left out. The size check on the phone stays | A send that breaks in the middle |
| F45 | `src/restore/scratch.rs`: sweep at the start as today, make folders at the first copy | The sweep stays at every restore | No copy needed: no folder |
| F42 **(left out)** | `src/restore/files.rs`: the one walk also cleans; then the places it skips are cleaned (top level, `history`, `apps`, `data`, missing cards) | Every place is still cleaned once | A leftover in each place is gone |

## Group 12: asking the phone less (phone)

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F15 **(left out)** | `src/restore/files.rs`: the same `find`, only of the folders the restore touches, after asking whether the storage answers at all | No answer or an error stops the restore as today. A folder that is not there counts as empty only when the phone says so. Names compared without capitals. Each batch still asks again | Broken storage, missing folder, unreadable folder, capitals |
| N6 **(built)** | `src/tools/free.rs`: put a changed file back with `mv -n`, then look. The test before it stays, as Android 6 and 7 take `-n` and ignore it. A file that could not go back is named to the user | A new file is not written over, but for the moment between the look and the rename inside `mv -n` itself, which Android's shell cannot close | A file that appears in between; a move back that fails |
| F49 **(left out)** | `free.rs` `match_on_phone`: the first look uses size and time from the phone; the hash right before each delete stays. The number shown before is then "up to" | Nothing is deleted without today's full proof. Needs N6 | Same size and time, other contents: stays on the phone |
| F35 **(built)** | `link.rs`: a direct copy from the phone whose connection broke is tried once more, whole, on a new connection before adb.exe; not when the phone answered with an error, this computer could not write the file (a full drive), or Stop was pressed | adb.exe's copies are still read for their sum | One break: direct; two: adb.exe; a refusal, a failed write, Stop: no second try |

## Group 13: reading less

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F39 | `prune.rs`, `history.rs`: read the records, not every file | Same error for a history that cannot be read | Count the walks |
| F33 | Lists already read are passed on. Right before a save the list's size and time are looked at, and it is read again when they changed | Damage made in between is still kept aside | List changed between read and save |
| F50 | `src/tools/dupes.rs`: only the deleted and set-aside files are asked about, old names included, by the drive's rule for capitals | A file missing for another reason keeps its line, so Verify names it | Set aside, capitals, another missing file |
| F56 | `picker.rs` `scan`: use a list less than ten seconds old when the folder is the same and no job ended since | Every change by the app reads again | Job in between, other folder |
| F34 | `src/backup/local.rs`: a run that ended well and left nothing notes that in its record, which is saved anyway. Later backups skip those folders. All are searched when a lock was taken over, a password change is unfinished, or a folder could not be read. Measured first; under a second on a stick, it is left out | A leftover of a run without the note is still found | Leftover in each kind of run |
| F48 | `src/export/photos.rs`: after a full compare, remember both files' ID, size, time and change time in the app's own folder, without names. Skip only when all are equal. Not on FAT or exFAT | Any change to a file changes its change time; no note, or a damaged one, means a full compare | Same size and time, other contents: compared and exported |

## Group 14: password, last on purpose

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F9 | `src/password/lock.rs` `save_with`: write only the copy that differs; after a failure put back only what this save changed | A damaged second copy is still repaired | Each copy damaged in turn; cut at each step |
| F11 | `src/password/protect.rs` `sum_to_list`: when the listed file is the kept one, its listed sum is used | It was just compared | `a_copy_left_by_a_crash_before_the_delete_is_tidied` |
| F41 | `history.rs`: a damaged record is linked under a staging name and renamed over the old aside; else copied | The original stays until then | An older aside there; a drive without links |
| F10 | `protect.rs`: no marker when a look first finds no file to change, no leftover, no list to correct and no old password file. Setting and removing a password keep their own kinds | The marker is there before the first change and until the last | Each of the four reasons alone sets it |

## Group 15: Linux

| Fix | Change | What still protects | Test |
|---|---|---|---|
| F7 | One `syncfs` for a batch, on a folder opened before the first write, then one `fsync` of a file, as `syncfs` does not empty a FAT drive's own memory. Kernels before 5.8: as today | An earlier write error counts, and the folder opened is the drive written to | A failed write before the `syncfs`; drive pulled |
| N4, N8 | A job that only read flushes the lock's folder. "Free up space" flushes the way of F7 | The lock's removal is on the drive; the backup is before a phone file goes | Count the flushes |

This group can be tested only on Linux: by the checks on GitHub after a push, which the owner starts, and with a real FAT stick.

## Group 16: the little check at every backup

1. **The check.** After a backup its new copies are read back from the drive, and then a part of the older ones, for about a minute in all; it goes on next time where it ended. It only reads. It must read past the computer's memory
   (Windows: `FILE_FLAG_NO_BUFFERING`), and Stop ends it. A bad file is named and nothing is changed by itself. Where it got to is kept in the run's record, or, when nothing changed, in the app's own folder.
2. **F17.** Then a plain photo's preview is read alone, without the rest of the photo. Locked photos: read to the end as today. Without the check, F17 is not built.

## What the user will notice

- Backups that changed nothing are no longer in the list of versions (N1).
- Scroll places and open sections start fresh at each start (F57).
- A backup takes up to about a minute longer (group 16).
