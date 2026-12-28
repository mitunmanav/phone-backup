# 19 Old backups keep working, and the faults of issues #161 and #191

Goal: everyone on 2.0.0, 2.0.1, 2.1.0, 2.1.1 or 2.1.2 can move to 2.2 and go on with their
backups, passwords and settings, whichever features they used. Every fault the tester of issue
#161 reported is gone. Releases before 2.0.0 are out of scope.

Built on `claude/issue-161-and-old-backups`, from `dev/2.2.0` at bcde4af. One commit for each fix,
with a test that fails before it. No check, second read, flush, signature or history is loosened.
The plan was reviewed before any code was written; every point below was then checked in the code.

## Part A: issue #161

**A1. Only what is ticked is looked at.**

- One rule, `Pick::saves_files`: single files are picked, or `files` is on and a type is ticked.
  The job works on its own copy with `files` set by that rule. Saved choices are not rewritten.
- The same rule for measuring the phone, the estimate, the Start button and the end message. Apps
  alone measure only apps, not every storage. The look before an automatic backup measures nothing
  when neither files nor apps are chosen, and still checks the free room.
- The walk of the backup folder for the estimate (`read_held`) is split: which folder it is (the
  automatic backup's switch needs that) and what it holds (only for files or apps).
- Picking single files works after every type was unticked, or after "Untick all". The choose
  window may measure the phone when it is opened, so the list of files can still be had.
- A choice that saves nothing at all never starts, also not by itself at a plug-in: today it would
  end clean, count as today's backup and remove older versions.
- File transfer mode uses the same rule.
- A measuring that began before the tiles were unticked may end by itself, as Start stops it. Its
  error is not shown when nothing it measures is chosen.
- Must stay true: `limits()`, `plan.whole`, `gone_from` and the free-room check of the job as they
  are; nothing is noted as gone from the phone.

**A2. The folder choice** (`choose_dialog`, `read_adb_folders`, `read_mtp_folders`, `read_folders`,
`folders_mtp`).

- "All folders" works like any box above a list. Unticking it unticks everything: `files` off and
  `folders` empty. Ticking it is `files` on with `folders` empty. A click that means none never leaves
  `files` on with an empty list, which means all folders.
- While it is ticked, a row can be unticked: every other listed folder stays ticked by name. When
  ticking a row makes every listed folder ticked, it is "All folders" again, so folders made later are
  backed up too. A folder of an earlier run that this phone lacks does not stop that.
- "Untick all" shows whenever something is ticked and "All folders" is not.
- The list is being read, whole, empty, failed or partly read, in both connection modes. Failed gives
  the real reason, also that of the sizes, and "Try again"; "Turn on USB debugging" only when no phone
  is connected that way. Partly read (File transfer mode ignores `skipped` today) says so, and no row
  can be unticked out of "All folders": a list with holes never stands in for all.
- With more than one phone connected no row can be unticked out of "All folders" either: the list is
  the first phone's, and the choice holds for every phone, so a folder only the second one has would
  be left out in silence.
- The sizes are added to the list of folders and never replace it: they come from files, so a folder
  that is empty today would be missing, and then left out once it holds something.
- In File transfer mode the list goes when that phone does, and an answer asked for before that is not
  taken: another phone can have the same name.
- "Try again" does not wait for `measure_after`, and starts nothing while a job or a read runs.

**A3. The time left** comes only from progress that was seen to move: at least twice, some seconds
apart. Between two moves it counts down and never grows; when nothing moved for much longer than
between the moves before, it goes away. One huge file may show none. Bytes on their way never count
as copied. Restore and Transfer share it. The clock of the learned speed is not touched.

**A4. The slow read of picture message senders** shows how many are done, as `Msg::Step`, counted
after a batch came whole, with the ones the helper gave. Stop is seen between batches. A cut-off read
still gives None, so the last full copy stays.

**A5. Keep the phone awake.** When the phone does not take the setting, or may lock, a button opens
its display settings, on the phone the warning is about: the warning carries the phone and goes when
the next phone starts. In File transfer mode the words say where to look. It changes no setting.

**A6. adb.** Found and trusted but not able to start, too slow, and missing are told apart, off the
window's thread. "Get adb" works also when the app's own `platform-tools` is there already, as when a
virus scanner took `adb.exe` out of it: the new one is checked, started once, and put in a folder of its
own beside it, `platform-tools-2` and so on. The old folder is never moved, changed or deleted, so there
is nothing to put back. The app uses the first adb that starts, its own newest one first. An adb on PATH
or of the SDK is never changed.

**A7. The end of a backup of personal data alone** says what was saved, not "Nothing new to copy"
nor "No files were found on the phone".

**A8. Checksums of personal data.** A backup of contacts alone takes the sums of every kind out of
the checksum file before it reads (`personal_first`), so a crash there leaves the others without. Only
the kinds picked, and the files made from them, lose theirs first.

## Part B: backups and settings from 2.0.0 to 2.1.2

**B1. A backup with only `storage_*` folders is listed** (done), when its checksum file reads and lists a
file in one of those folders, or it holds a valid phone ID or a run's record. A `report.txt` or
`errors.log` alone is not enough: such a folder could be the user's own. Rename, merge, delete and
"Find another" use the same test.

**B2. Files of an SD card get their real names back** (done) in a restore, also of an older version: the
entry of `card-names.txt` for exactly that folder, ` (2)` included, is made into a path on the card,
then checked to stay inside it.

- Two saved cards that would go to the same place on the one card in the phone are named, never
  left out in silence, as today.
- 2.1.0 kept no card names: nothing is guessed, so one extra copy may stay.
- Free up space goes on leaving files of `storage_*` on the phone: it cannot be sure of the card.

**B3. A password backup of 2.0.x or 2.1.0 cut off at its first unlock** no longer counts as changed.

- Order: the data key is held, then every list is signed, then the password file is saved signed.
- A list that has a signature which does not match is left as it is, so a change still shows.
- When a list cannot be signed, the password file stays unsigned and the next unlock goes on.
- The same for unlocking with the recovery key and for a change of password or scope (`update`).
- A signature file that is there but cannot be read is an error, not an empty one, before a write.
- A new password: when its lists cannot be signed, that is said. What a crash there leaves is shown
  by a test first, then settled.
- Never repaired in silence: a backup already in that state still warns.

**B4. Two phones that share a serial number.** (Done.) When the folder found holds no ID, the serial is one
many phones share and no Android ID settles it, over USB debugging too:

- The job ends before it writes anything and the window asks: is this the phone of that backup? As
  for a password, it starts again with the answer, which holds for that phone and that folder only.
- Yes: goes on there. A phone that cannot hold the ID is asked again next time.
- No: a new folder, once the phone holds the ID. When it cannot, nothing is copied and the words say
  to use USB debugging.
- A backup by itself waits for the user. The estimate and the look treat it as no folder yet.
- Nobody looks for phones while a backup is paused, so another phone with the same serial could be in
  its place at Resume: before it goes on, the phone must be the one it began with.

**B5. `.part-download`** (done): the rule that moves such files to history goes. No release from 2.0.0 on
makes them. Copies already in history stay.

**B6. Airplane mode left on by a 2.1.0 restore that was cut off** (done) is turned off: its mark has another
file name but holds the phone's serial, which must match exactly. The old marks of "stay awake" do not
say which phone they are of, so they are left alone.

**B7. An older version of a backup** (done) whose whole card folder is gone from the latest copy shows and
restores those files too.

**B8. Fix contacts** (done): Undo is there after a restart too, whenever the merged file exists.

**B9. A comment** (done) in `src/password/crypt.rs` says files were sealed the older way until 2.2; it was
until 2.1.1.

**B10. Verify after Fix contacts** (done) said one file could not be checked, in every release, also after the
next backup: `data/contacts-merged.vcf` has no checksum. The app made it from `contacts.vcf` and can
make it again, so Verify does not count it among the files without a checksum, plain or locked. When it
has one, as after "Copy files into another backup", it is checked like any other file.
`verify_of_old_used_says_what_the_old_release_said` expects today's complaint and changes with it.

**B12. Every file asked for is put back or named.** (Done.) A restore of picked files, and Transfer, which
uses the same way, said nothing of a file they left out: a name that differs from another's only in
capital letters or is not safe on the phone, a card the phone lacks for an older version, a file gone from
the backup. So by their code in 2.1.1 and 2.1.2 too. What was asked for is now compared with what goes
back, and the rest is named and counted.

**B11. A backup renamed in 2.0.x** (done) was not found again: those releases save no phone ID in the folder,
only Android's, and only the folder with the phone's own name is asked for that. The next backup then
copies everything into a new folder. Over USB debugging, one folder without a phone ID whose Android ID
is exactly this phone's is taken, whatever its name; with two such folders, or none, all is as today.
`next_usb_backup_into_renamed_used_keeps_or_starts_a_folder_by_release` then expects the old folder, and
no second one, for every release.

When `claude/storage-check` joins: its move of the settings must also carry `auto`, `auto_picks`,
`drills` and `speeds`, and keep keys it does not know.

## Part C: proof with real old versions

Small backups and settings made by the code of each of the five releases, with made-up data, kept
as test files. Each has been used the way a user would: every tool, exports, a merge, a rename, a
password with both scopes, a recovery key, a password change, older versions, a `.zip`, and jobs cut
off half way (backup, restore, protecting).

2.0.0 to 2.1.0 have a made-up phone for USB debugging but none for File transfer mode. Their File
transfer samples are written by hand from what that release's code saves, and say so in their name.

Each sample then goes through every feature of 2.2:

- Backup: goes on in the same folder, copies only what is new, moves nothing it should not. USB
  debugging, then File transfer mode, and the other way round.
- Restore page: all, single files, an older version, Test, Open, Rename, Verify, Export, Copy files
  into another backup, Lock, passwords, recovery key, Delete, Find another.
- Tools: Read, Find copies, HEIC to JPG, Fix contacts and Undo, Free up space, One file both ways.
  See screen saves nothing.
- Transfer, its check and its safety backup.
- Settings: folders (2.0.x saved names as they are, later ones with `\n` and `\\` written out),
  types, sizes, versions kept, checks, helper kept.
- Personal data: contacts from before photos and groups, a text file without its JSON, a crash
  between the three files of the contacts.
- Password file: a missing main file, an old second one, a crash or a full drive at every write.
- Drives: FAT32's 4 GB limit before and after locking, exFAT times, names in other capitals, links.
- On the phone (emulators on GitHub): what a restore or Free up space cut off leaves behind.
- The tools folder: the exe moved or replaced, the Store version, Linux.
- Going back: 2.1.2 reads and restores a 2.2 backup and loses nothing. It cannot get these fixes.

From then on the tests run on every push, each release adds its own sample, and the release
checklist has a step for it.

## Part D: issue #191, messages are not restored

Reported on 2.1.2 (Jelly Max, LineageOS 24, the app on Linux). The messages restore sat at 0% for
three minutes, then said the phone did not make the helper its messages app. The phone's own list
(`cmd role get-role-holders android.app.role.SMS`) named the helper all the same, and Android logged
once a second, at each `sms_role` the app asked: `SmsApplication: org.phonebackup.companion lost
android:receive_wap_push: (no permission to fix)`.

Cause, from that log and the code: the helper's manifest has no
`android.permission.RECEIVE_WAP_PUSH`. Android then does not count the helper as a valid messages
app, so `Telephony.Sms.getDefaultSmsPackage` names none, `sms_role` answers `default: false`, and
`take_sms_role` (`src/restore/personal.rs`) waits its three minutes and gives up. Adding messages
(`isMessagesApp`) would be refused too. The line is missing in every release from 2.0.0 to 2.1.2,
in `dev/2.2.0` and in the version branches on GitHub up to 2.10.

Why no test caught it: the phone tests on GitHub skip the step that makes the helper the messages
app, as it needs a tap (`phone.yml`, checklist step 27), and the hand checklist was not run for
2.1.1 or 2.1.2. Not known yet: whether plain Android 10 and later fail the same way, or only some
builds such as LineageOS. D1 finds out.

**D1. A phone test that fails today.** The emulator makes the helper its messages app without a tap
(`cmd role add-role-holder android.app.role.SMS org.phonebackup.companion`, Android 10 and later),
then a restore adds messages and the test finds them on the phone. If it passes today, stop: the
cause is then only on some phones, and the plan is looked at again before any change.

**D2. The fix.** `<uses-permission android:name="android.permission.RECEIVE_WAP_PUSH" />` in the
helper's manifest, and its `versionCode` from 10 to 11. Nothing else in the helper changes.

**D3. Helpers already on phones.** A helper of 10 or lower, kept between backups or left as the
messages app by a restore that failed like this one, is installed over: `put_for` gives `Over` for an
older version, also when its reading permissions are granted (a test says so). On the emulator: an
install over keeps the helper as the messages app, and a restore then goes on. `reads_granted` stays
as it is: it looks only at the four reading permissions. Android 6 to 9 choose the messages app the
older way; the Android 6 phone test shows the extra permission does no harm there.

**D4. Asking for the old messages app back.** `switch_back_to` trusts only the helper's answer. On a
phone like this one it decides the helper is not the messages app, so the user is never asked to
choose their own app again, and the helper stays as the messages app (the removal check reads the
phone's list and keeps it, so no phone is left without one). From now on the phone's list (`SMS_APP`,
which the removal check already reads) is asked as well: when either names the helper, the user is
asked to switch back. A made-up phone test: the helper says no, the list names it, the user is asked.

**D5. Old backups.** The messages of each release's sample (2.0.0 to 2.1.2) are restored on the
emulator with the helper as the messages app, and found on the phone, as part of Part C.

Must stay true: the helper asks the user before it becomes the messages app, and hands the role
back at the end. When the version branches on GitHub join, each needs the manifest line, and its
own helper `versionCode` must stay above every older one. Done when the tester of #191 says the
messages came back; until then the reply says "should be fixed".

## Where it stands (28 December 2026)

Done, with all tests passing: the samples, the tests that take them through 2.2, all of Part A,
and Part B except B3. One of those tests is still marked "fails today": B3; its fix takes the mark
away. Not tried yet: a real download by "Get adb", the display settings button and the changed
command for the list of folders on a real phone, and the Linux part of A6, which the checks on
GitHub build.

Also there: tests of Transfer, of a backup by itself and of File transfer mode for all five releases
(2.0.0 to 2.1.0 written by hand). 2.1.2 was run once on backups that today's code went on with: it lists,
verifies, unlocks, restores and goes on with them, and loses nothing. File transfer backups of 2.0.0 to
2.1.0 get one more copy of a card file whose name Windows refuses, as B2 says.

A review of `c0e7d1e8` found 7 faults. They were put in four fixes:

1. Pause safety (faults 1 and 2), done in `425be4c7`: after a pause each phone is checked again,
   also after Stop, and a phone found to be another, or one that cannot be confirmed, gets no write
   and no cleanup (folders, ID file, airplane mode, stay awake, the helper, the messages app).
2. Transfer (faults 3, 5, 6), done in `25fbcdd3`: the new phone is noted before the old one's backup,
   a locked Transfer starts again after the unlock, and airplane mode comes on only for the restore.
3. Shared-serial marks (fault 4), not started: a mark left by a restore names the phone by serial
   only, so a second phone with the same serial can clear it and get the setting. Marks saved by
   2.1.0 to 2.1.2 must still be read.
4. Letter case on Windows (fault 7), not started: `plain_holder` (`src/library/manage.rs`) can take
   two Android paths that differ only in capitals for one file when merging.

All 2,380 tests pass at `25fbcdd3`. Review work stopped there at Mitun's word (28 December); these
findings were checked or reported and are not fixed yet:

- Transfer, checked in the code: the transfer itself (`transfer_now_run`) notes the new phone only
  after its first look at the backup's files, and does not check it again between the safety backup
  and the restore. A pause and a swap there send the restore, the helper and airplane mode to the
  replacement. Fix: note the phone first, and check it before `take_over`.
- From a second review, not checked in the code yet: the personal-data part of a backup reads the
  phone without a check after a pause; a restore shows the notice and changes stay awake and airplane
  mode before the phone is noted; a backup's last copy and its end note a swap but still end well; a
  restore's end checks can find a swap and still end well; a helper the notice leaves on a phone that
  cannot be confirmed is not named in the end message. Where, as reported at `425be4c7`:
  `src/backup/adb.rs` ~1905, 1941, 1977 and `src/backup/data.rs` ~79-91 (personal data);
  `src/restore/takeover.rs` ~112-114 and `src/app/jobs.rs` ~781 (notice and stay awake first);
  `src/backup/pull.rs` ~201-206 and `src/backup/adb.rs` ~881, 1010, 1083, 1106-1113 (backup end);
  `src/restore/publish.rs` ~295-302, `src/restore/files.rs` ~1829-1854, `src/restore/personal.rs`
  ~398-403 and ~753-770, and the end of `restore_apps` (restore end); `src/restore/takeover.rs`
  ~123-128 (the notice's helper not named).

Known and left as they are: File transfer mode never checks the phone again after a pause, in every
release; the screen for choosing the messages app again can open on a phone that cannot be
confirmed, which changes nothing on it.

Part D (#191) is added and not started.

Next: check the second review's findings in the code, then the Transfer pair, then fixes 3 and 4,
then B3 alone, then Part D, then all tests, the phone tests on GitHub, and a review of everything.

## Order

1. Samples of the five releases, and the tests that take them through 2.2.
2. A1, A7, A2, A3 (the Backup page).
3. A8, A4, A5, A6 (the phone and its jobs), then the tests still to write.
4. B5, B9, B10, B8, B1, B2, B7 (finding and reading backups).
5. B6, then B4 with B11.
6. The 7 faults the review of `c0e7d1e8` found: fixes 1 and 2 done, then the open findings above,
   then fixes 3 and 4.
7. B3 alone, with a test for a cut-off at every write.
8. D1 to D5 (#191), D1 first.
9. All tests, the phone tests on GitHub, then a review of everything.

## Looked at and left out

- Time left of a restore by bytes: a restore counts files, so a big last file can still make it
  wrong. Later.
- A time limit for installing the helper: the phone may be asking the user, and the page says so.
- The files of an SD card are saved once more when a phone backed up over USB debugging is then backed up
  in File transfer mode, or the other way round, in every release: `sdcard_1234-ABCD` and
  `storage_SD card` are two folders. Nothing is lost, it costs room. File transfer mode does not say for
  sure which card it is, so joining the two is the owner's choice. Two tests hold today's result.
