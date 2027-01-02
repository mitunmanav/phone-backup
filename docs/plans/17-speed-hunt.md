# 17 Speed: what the hunt of 2027-01-02 found

A search for a speed-up of 10 times or more in the running app, on `dev/2.2.0` at commit
`c8cf31f`. The owner stopped it early. **Nothing here is built.** These are leads to confirm, not
results: what must not change is in [17-speed.md](17-speed.md).

## How far to trust the numbers

- Measured on a 4-core Linux cloud machine with a pretend phone. No real phone, no Windows.
- The gains come from throwaway prototypes, many of them timed once. The prototypes are not in this
  repository.
- "Delay" is time added to each question and answer, to act like Wi-Fi. 0 ms is closer to USB.
- 2 of 8 areas were finished: startup and network. Rendering, backup records, MTP, restore, personal
  data and tools, and storage and memory were cut off. What they gave is marked partial.
- Only lead 1 was checked again afterwards, by reading the code. The others stand as the hunt
  reported them.

## The leads, best first

Size is what a person would notice, not the ratio alone.

| # | Lead | Today | Prototype | Size | Risk | State |
|---|---|---|---|---|---|---|
| 1 | A lost connection throws away files that came whole | 190 files lost | 6 files lost | High | Low | Measured |
| 2 | Restoring small files over Wi-Fi waits for each file's answer | 5.56 s (100 files, 50 ms) | 0.25 s | High | Medium | Partial |
| 3 | Parts of picture messages are asked for one at a time | 20.5 s (400 parts, 50 ms) | 1.28 s | High | Medium | Measured |
| 4 | A click on a Backup page choice adds up the whole phone list | 106 ms (200,000 files) | about 1 µs | Medium | Low | Measured |
| 5 | After a job the size of every backup is worked out again | 669 ms (20 backups of 20,000 files) | 51 ms | Medium | Low to medium | Measured |
| 6 | Each app costs two questions to the phone | 22.2 s (200 tiny apps, 50 ms) | 0.75 s | Low | Medium | Stand-in only |
| 7 | "Check file contents" sends short lines one by one | 9.4 s (8,000 files, 50 ms) | 0.94 s | Low | Medium | Measured |

Start with 1, then 4.

### 1. A lost connection throws away files that came whole

**Cause.** `src/backup/pull.rs` copies up to 200 files as one group (`BATCH`, `split`), whatever their
size. After a group it asks the phone once more for each file's size and time (`second_look`). When the
connection is gone by then, no file of the group can be proved unchanged, so all are dropped.
In the hunt's test a drop after 190 files lost all 190, and 6 with a group limited to the size of 8 files.

**Fix.** Limit a group by bytes as well as by count. A file over the limit goes alone. The pieces of one
app stay together. The second look, the flush before each rename, SHA-256 and the backup's format stay as
they are.

Most that one drop can lose, worked out from the limits and not measured, with 64 MB a group:

| Files | Today | With the limit |
|---|---|---|
| 200 videos of 500 MB | about 100 GB | one video |
| 200 photos of 4 MB | about 800 MB | about 64 MB |
| Small files | little | the same |

**Cost.** Each extra group is one more question to the phone and one more record write. With a 64 MB limit
400 files of 1 MB took 11.87 s, not 11.74 s, at 50 ms and 40 MB/s; with no delay both took 0.77 s. With no
drop nothing gets faster.

**Steps.**

1. A test where the connection drops in the middle of a copy and the files of finished groups stay. It
   must fail on today's code.
2. The limit in `split`.
3. Tests: a file over the limit goes alone, an app's pieces stay together, small files still go 200 at a
   time.
4. Time 64, 128 and 256 MB with and without a drop. Keep the smallest that costs about 1% or less.
5. Step 21 of [the phone checklist](../PHONE-CHECKLIST.md) on a real phone: Wi-Fi off in the middle of a
   copy.

### 2. Restoring small files over Wi-Fi

`src/phone/link.rs` and `src/phone/wire.rs`. The prototype sends the next files before the answer for the
last one is in. **With no delay it was slower: 1,600 files took 0.71 s, not 0.20 s.** That must be solved
first. The gain shrinks as files grow, at 20 ms: 3.2 times at 100 KB, 1.1 times at 3 MB.

### 3. Parts of picture messages

`read_part` in `src/phone/helper.rs`. The prototype asks for 16 parts ahead. With no delay the gain is
1.5 times. The test had no limit on speed, so real Wi-Fi gains less. Stop, a lost helper and the
fallback for each part must still work.

### 4. A click on a Backup page choice

`backup::tally` in `src/app/ui/backup_tab.rs`, and `estimate::new_since`. Every tick adds up the whole list
on the window's thread, even one that changes no size: 5.5 ms at 10,000 files, 30 ms at 50,000, 106 ms at
200,000. Sums kept for each top folder and type answer at once; making them takes 78 to 96 ms at 200,000
files and can move off the window's thread. Files picked by hand still need today's way.

### 5. The size of every backup after a job

`src/app/events.rs` forgets every size, and `src/app/ui/picker.rs` walks every backup again. It is
background work: only the size labels wait. Each job must name the folders it may have changed, and a
failed backup should still forget them all. `jobs_and_tools_that_only_read_keep_the_folder_sizes` guards
this. With one backup there is nothing to gain.

### 6. Apps over Wi-Fi

`group` in `src/backup/pull.rs` makes one group an app. For 60 apps of 4.9 MB the gain was only 1.4
times. Each app must still be saved all or nothing.

### 7. "Check file contents" over Wi-Fi

`LINE` in `src/phone/adb.rs`. The time the phone takes to hash is left out of the numbers. Android 6 refuses
long lines, so each phone must be asked first. The choice is off by default.

## Smaller leads, all partial

- **MTP backup with nothing changed:** about 1.7 s at 2,000 files and 16 s at 8,000, so it grows faster
  than the number of files. It may be the pretend phone and not the app. Look here first if the hunt goes
  on.
- **MTP, replaced files:** 166 to 311 ms a folder in a backup of 200,000 sums, most of it reading the old
  checksum file again. Commit `57b901ab` on `claude/friendly-hopper-mr4n3w` already works on this.
- **Opening a zip** of 1,000 small files on 4 threads: 0.32 to 0.10 s; with a password 2.02 to 0.51 s.
- **Saving 4,000 small files** on more threads: 1.36 to 0.83 s; with a password 1.52 to 1.05 s.
- **Restore check** of 50,000 files already on the phone, in one listing: 2.20 to 0.60 s.
- **Merging backups** that hold the same 20,000 files: 0.45 s, of which the reads alone could take 0.07 s.

## Looked at, nothing to win

- A second backup over adb with nothing changed: 7 phone commands at 1,000, 10,000 and 40,000 files.
- Listing 20 backups: 0.9 to 1.5 ms. Reading 200 versions of a 200,000-file backup: about 0.1 s.
- Merging 50,000 contacts: 136 to 296 ms. Matching 100,000 messages: 0.2 s (partial).
- Finding duplicates in 100,000 small files of one size: 1.2 s (partial).
- HEIC to JPG: about 0.45 s for a 12 MP photo, with 3.7 of 4 cores busy (partial).

## Not looked at

- Time for each frame with huge lists.
- Slow or network drives, and files not yet in memory. A dead network drive could freeze the window; this
  comes from reading the code only.
- Real Wi-Fi, real old phones, and how long a silent Wi-Fi loss takes to notice.
- Going on with one huge half-copied file: today it starts over.
- Memory over a whole job.

## Work already done elsewhere

`claude/friendly-hopper-mr4n3w` holds 4 speed commits that `dev/2.2.0` does not have, so the hunt did not
see them. It conflicts with `dev/2.2.0` in six files, none of them `src/backup/pull.rs`. Settle that branch
before building leads 2, 3 or 7, which touch the same phone code.
