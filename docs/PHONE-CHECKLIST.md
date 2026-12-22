# Real phone checklist

What only a real phone, an emulator or Windows can show. Run it before a release, on a phone
or emulator whose data you can lose, with the app built from the branch with its phone helper
(`build-helper.ps1`, or the test build from a CI run; a plain `cargo build` has no helper).
Each step says what to look for; write down any step that does not match.

Each step starts with a mark. ``[auto: `test_name`]``: the tests named check all of the step, and
the Phone tests workflow (`.github/workflows/phone.yml`) runs them on Android emulators for every
push, so the step needs no hand run. `[manual]`: a person checks it, on a real phone or on
Windows. A step a test checks only in part is manual and names that test in its text. A
layout test fails if a step has neither mark. Write each hand run down in
`docs/checklist-runs/<version>.md`: who, when, which phone, and each manual step passed, failed
or skipped.

## The short run before 2.0.0

The steps that matter most for the first public release, in this order. The emulator run on
GitHub covers the rest of the automatic tests; the other steps stay for later releases. Skip a
step whose hardware you do not have (an SD card, a second phone) and write down that you did.

| Run | Steps | What it shows |
|---|---|---|
| 1 | 6 | USB debugging and Wi-Fi backups go into one folder |
| 2 | 5 | A finished backup leaves no `.part` files |
| 3 | 9, 12 | File transfer backups work twice, and photos keep their dates |
| 4 | 11 | Unplugging during a File transfer backup leaves no half files |
| 5 | 31 | An SD card backed up in File transfer mode goes back to the card |
| 6 | 67 | Check file contents finds a file changed in place |
| 7 | 24 | Contacts, calls and calendar restore, once |
| 8 | 25, 26, 27 | Messages restore, a picture message arriving meanwhile is not lost, and a half-added one is removed |
| 9 | 32 | Apps restore, and one already installed is left alone |
| 10 | 35 | A restore cut by an unplug finishes next time, with nothing doubled |
| 11 | 71, 76 | Restored files match their backup, and Gallery shows them on their old dates |
| 12 | 50, 54 | A locked backup restores, and Lock turns on and off |
| 13 | 77 | Transfer and Tools show the Beta tag and the Report a problem link |
| 14 | 75 | The Store version backs up over USB and leaves no adb.exe running |

## Setting up

1. [manual] Fill the phone with test data: `adb push docs/e2e-seed.sh /data/local/tmp/`, then
   `adb shell sh /data/local/tmp/e2e-seed.sh`. It makes `/sdcard/E2E` with
   awkward names, junk folders, 450 small files, a deep folder, a contact, a call, a calendar
   event, a text and a picture message.
2. [manual] For the phone-to-phone and unplug tests, also reach the same emulator over TCP:
   `adb connect 127.0.0.1:5555` and tap Allow on its screen.
3. [manual] Build the helper app once, so its tests can install it:
   `companion\gradlew.bat -p companion assembleRelease`.

## The automatic phone tests

4. [manual] Run every `on_phone` test against a phone or emulator:

   ```powershell
   $env:PB_E2E_SERIAL = "emulator-5554"
   cargo phone
   ```

   On Linux or macOS: `PB_E2E_SERIAL=emulator-5554 cargo phone`. They run one at a time and
   touch only `/sdcard/E2E`, folders of their own that they remove again (named `E2E-` and a
   word), a test contact, call, event and text, and the helper app. Look for: every test
   passes. GitHub runs them on two emulators for every push; this step is for a real phone: use
   its serial from `adb devices`.

   The steps below name the tests that go with them. These have no step of their own:

   | Test | What it shows |
   |---|---|
   | `backs_up_and_restores_the_seeded_files` | The seeded phone backs up with no errors, and its files go back |
   | `stop_and_unplug_leave_no_half_files_and_a_phone_is_listed_once` | Stop and an unplug leave no half files; one phone on USB and Wi-Fi is listed once |
   | `history_keeps_every_version` | Three backups with a file changed between them keep each copy, and the first comes back |
   | `a_password_protected_backup_stays_sealed` | A backup locked for everything stays sealed, passes Verify, restores, and opens when the password goes |
   | `stop_in_the_data_step_keeps_the_old_data` | Stop while contacts, calls and messages are saved keeps the last full copy |
   | `both_modes_back_a_phone_up_into_one_folder` | USB debugging and File transfer backups of one phone go into one folder |
   | `a_file_transfer_backup_saves_the_phones_id_on_it_and_says_so` | A File transfer backup saves the phone's ID on the phone and says so |
   | `personal_restore_adds_nothing_twice` | Contacts, calls and an event restore once; a second restore adds nothing |
   | `phone_to_phone_moves_only_this_run` | Phone to phone sends only this run's files, after a safety backup of the other phone |
   | `frees_space_without_deleting_changed_files` | Free up space keeps a phone file that differs from its backup copy |
   | `helper_session_keeps_its_safety_rules` | The helper checks its token, serves one connection, closes a silent one and leaves when done |
   | `helper_contacts_match_the_old_method` | The helper reads the same contacts as the older shell method |
   | `helper_calls_match_the_old_method` | The helper reads the same calls as the older shell method |
   | `helper_calendar_matches_the_old_method` | The helper reads the same calendar as the older shell method |
   | `helper_messages_lose_nothing` | The helper sees the seeded messages, and the backup keeps one Android hides from it |

## Backup

5. [auto: `a_finished_backup_leaves_no_part_files`] Back up the seeded phone. While it runs, the backup folder holds
   `.phone-backup-pulling-<number>.part`; afterwards it is gone. Look for: no `.part` file or folder
   left anywhere in the backup, and no `.pulling` folder from an older test build.
6. [auto: `usb_and_wifi_backups_go_into_one_folder`] Back up a phone over USB debugging, then over Wi-Fi. Look for: the backup folder holds
   `phone-id.txt` with one short line of letters and digits, and both backups go into that same
   folder (no `_2` folder appears).
7. [auto: `folders_android_keeps_shut_leave_a_backup_whole`] On Android 12 or later, back up with folders the phone refuses (`Android/data`). Look for:
   the backup finishes, and the report does not call it incomplete for those folders.
8. [manual] On a phone that does not list its apps to adb (seen on some locked phones), back up with
   apps picked. Look for: the result says apps were not backed up this time.
9. [manual] Connect a camera and the phone over MTP (File transfer). Look for: the backup uses the
   phone, not the camera.
10. [manual] Plug in two phones, both in File transfer mode. Look for: the Backup page says two phones
    are in File transfer mode, a backup ends saying to unplug one or turn on USB debugging on
    it, and with one unplugged the backup runs.
11. [manual] Unplug during an MTP backup. Look for: the backup ends as failed, with no half files under
    real names.
12. [manual] Back up over MTP (File transfer) a phone with photos from earlier days, then again. Look
    for: in Explorer each copy's date is the date the phone shows for the file, not the day of
    the backup, the second backup copies nothing, and neither result names a folder as listed
    twice. With USB debugging on too, `cargo phone` checks one file
    (`mtp_backup_keeps_photo_dates`).
13. [manual] After step 12, give one backed-up photo an older date, same size, on the phone
    (`adb shell touch -t 202001010000.00 /sdcard/E2E/Camera/IMG.jpg`, then the media scan line
    of `mtp_backup_keeps_photo_dates`), and back up over MTP again. Look for: that photo is
    copied again and its older copy is in history; nothing else is copied. On a backup made in
    File transfer mode by an older version of the app, the first backup copies nothing that
    did not change, and the photo is copied on the backup after that.
14. [manual] Start recording a video on the phone, then back up its camera folder over MTP while it
    records. Look for: the video being recorded is named as changed on the phone while
    copying, the rest is saved, and after the recording ends the next backup copies it whole.
15. [manual] Start a backup while adb's server is still starting (`adb kill-server` just before). Look
    for: the backup waits for adb and goes on, or says why it could not.
16. [manual] Back up to a FAT32 or exFAT USB drive, then again the next day, and across a
    daylight-saving change. Look for: unchanged files are not copied again.
17. [manual] Pair over Wi-Fi with the QR code. Look for: the phone appears and backs up.
18. [manual] Lock the phone before the sizes are read. Look for: the app says why the sizes could not be
    read.
19. [manual] Make a file whose name has a line break:
    `adb shell 'f=$(printf "/sdcard/E2E/two\nlines.txt"); touch "$f"'`, then back up. Look
    for: the result names `/sdcard/E2E/two⏎lines.txt` as not backed up because of the line
    break, no copy error names a part of it, and every other file is saved. `cargo phone`
    checks this too (`a_name_with_a_line_break_is_named_and_the_rest_saved`), but the emulator run
    leaves it out: on Android 6 the backup does not find such a name and tries to copy part of
    it, and Android 14 will not make one.
20. [manual] Update an app that comes in several pieces (split installers) on the phone, back it up,
    and unplug the phone while its pieces are being copied. Back up again with the phone
    plugged in, then restore that app to a phone without it. Look for: after the unplugged run
    the app's folder still holds only its older pieces; after the second run it holds the new
    pieces and `pieces.txt`; the restore installs the app.
21. [manual] Back up over Wi-Fi, and turn the phone's Wi-Fi off halfway through the file list or the
    copy. Look for: the job ends on its own (within about six minutes at most) saying the
    phone stopped answering or was disconnected, files copied so far are kept, and the next
    backup starts normally.
22. [manual] With `cargo phone`, check that contacts read without the helper end with their end line
    (`shell_contacts_list_ends_with_its_marker`). Then, with a build made where the Android tools
    are missing (it has no helper), back up contacts, calls, messages and the calendar. Look
    for: each kind is saved, with the same rows as in a backup made with the helper.
23. [manual] With `cargo phone`, check that the seeded picture message's attachment is saved with exactly
    the bytes the phone gives (`attachment_bytes_match_the_phones_file`). Then back up a phone
    with picture messages and pull the cable while their attachments are being saved; back up
    again. Look for: the first backup ends saying the phone was disconnected; after the second,
    every attachment in `data\mms` opens.

## Restore and phone to phone

24. [auto: `personal_restore_adds_nothing_twice`, `helper_session_keeps_its_safety_rules`] Restore contacts, calls and the calendar. Look for: the helper proves itself before the PC
    trusts it, and a second restore adds nothing.
25. [manual] Restore messages. Look for: adding messages is refused until Phone Backup Helper is the
    default SMS app; tapping "Don't allow" on the phone is reported in words; the old messages
    app is offered back at the end.
26. [manual] Check, then restore, messages, and from another phone send a picture message while the
    helper is the messages app. Look for: the check and the Restore bar both say picture
    messages sent meanwhile may not arrive; texts sent meanwhile arrive; the messages app is
    offered back as soon as the messages are added.
27. [manual] With `cargo phone`, check that a picture message left half-added is removed before the next
    restore (`a_message_left_pending_is_removed_before_the_next_restore`; it asks for two taps on
    the phone). Then restore a backup with many picture messages and pull the cable while they
    are being added; plug it back in and restore again. Look for: in the messages app each
    picture message shows once, with its pictures and text, none half-made.
28. [auto: `a_calendar_event_with_no_end_is_added_once`] Restore a calendar event that has no end. Look for: it is added once and shows in the
    phone's calendar.
29. [auto: `a_turned_off_calendar_is_left_out_then_added_once`, `a_disabled_calendar_provider_is_an_error_not_an_empty_calendar`] In Settings, under Apps (with system apps shown), turn off Calendar Storage, then restore
    the calendar. Look for: the result says the calendar was left out, no event is added, and
    after turning Calendar Storage back on a second restore adds nothing twice. `cargo phone`
    checks the helper's answer (`a_disabled_calendar_provider_is_an_error_not_an_empty_calendar`)
    and turns Calendar Storage on again.
30. [auto: `a_protected_backup_restores_in_batches_with_its_dates`] Restore files from a protected backup in batches. Look for: the restored files keep their
    dates on the phone.
31. [manual] Back up a phone with an SD card in File transfer mode, then restore that backup to it over
    USB debugging. Look for: the backup's `files` folder holds the phone's own storage and a
    `storage_` folder the card, even on a phone that lists the card first; the SD card's files
    go back to the SD card; on a phone with no SD card the result names them as not restored.
32. [manual] Restore apps to a phone that already has one of them. Look for: the one already there is
    not replaced; the others install.
33. [manual] Press Pause for over a minute during a restore of messages, then go on. Look for: the
    restore carries on without losing the helper.
34. [auto: `phone_to_phone_moves_only_this_run`] Phone to phone with two phones (or the emulator on USB and TCP). Look for: only this run's
    files move; a safety backup of the second phone is made first.
35. [auto: `a_restore_cut_by_an_unplug_finishes_next_time`] Unplug the phone during a restore of files, plug it back in and restore again. Look for: no
    `.phone-backup-restore-` folder is left on the phone afterwards, and every file is back.
36. [auto: `files_go_back_to_the_phone_and_its_sd_card_with_their_dates`] Restore files to a phone on Android 7 or older, and to a phone's SD card. Look for: every
    file reaches its own folder with its own date, and no `.phone-backup-restore-` folder is left.
37. [auto: `a_folder_of_long_names_restores_whole`] On an Android 6 emulator, restore a folder of 150 files with long names (over 80
    characters each). Look for: all 150 are copied and counted, none named as not copied.
38. [auto: `present_sees_a_dangling_link`] With `cargo phone`, check that a link at a file's place counts as a file there, even when it
    leads nowhere (`present_sees_a_dangling_link`, in `/data/local/tmp`). Look for: it passes,
    and no `phone-backup-dangling` link is left in `/data/local/tmp`.
39. [manual] With `cargo phone`, check that the free space of the phone's storage is read
    (`restore_reads_free_space`). Then, on a phone that gives no free space to `stat -f` or
    `df -k` (Android 5 and older may not), check a restore and press Restore now. Look for: the check says the free space was not read; Restore now asks
    "Restore without knowing the free space?" before anything is copied; Cancel copies nothing,
    and "Restore anyway" restores and says it went ahead as you chose.
40. [manual] SD card restore: on Android 10 or later with an SD card (an emulator with one will do), run
    `restored_sd_photos_appear_in_media_store` with `cargo phone`, then restore a backup with
    photos saved from the SD card. Look for: the test passes, and the restored photos show in
    the Gallery without a restart.
41. [manual] Taking over the phone: on Android 12 or later over USB, with airplane mode off, restore
    files. Look for: the PC asks first and names airplane mode; the phone shows "Restore in
    progress" and stays awake; airplane mode is on while files go back and off at the end; the
    notice closes by itself. Repeat with airplane mode already on: it stays on. Repeat a
    restore of messages: the helper installs once, not twice.
42. [manual] Pull the cable during a taken-over restore, then plug it back in. Look for: airplane mode is
    turned off within a few seconds and a note says so. Restore on Android 6 to 10, and over
    Wi-Fi: no airplane mode, the PC's question leaves it out over Wi-Fi, and the restore works.

## Tools and exports

43. [auto: `free_up_space_sends_long_lists_and_keeps_a_file_changed_after_the_check`, `frees_space_without_deleting_changed_files`] Free up space on Android 6 or older. Look for: a phone that cannot make checksums (no
    `sha256sum`) gets "This phone cannot make checksums" and nothing is deleted; one that can
    is sent long file lists in lines it accepts, and the chosen files are deleted.
44. [auto: `free_up_space_sends_long_lists_and_keeps_a_file_changed_after_the_check`] Free up space, and change one chosen file on the phone between the check and the delete.
    Look for: that file stays on the phone and the result says so.
45. [manual] Free up space on a folder while the camera saves new photos into it. Look for: no new photo
    is deleted, and no `.phone-backup-del-` file is left in the folder unless the result names it.
    `cargo phone` checks one file replaced at that moment
    (`free_up_space_keeps_a_file_replaced_just_before_its_delete`).
46. [manual] Unplug the phone while Free up space deletes. Look for: the result says the phone was
    disconnected and to choose the files again, and no `.phone-backup-del-` file is left.
47. [manual] On a slow phone, Free up space with a video over 20 GB chosen, then back up a folder of
    a million small files. Look for: both run to their end even when the phone prints nothing
    for more than five minutes, and neither says the phone stopped answering.
48. [manual] HEIC to JPG on real HEIC photos. Look for: the JPGs keep their Exif date and orientation.
49. [manual] Install scrcpy so it is on PATH, then open the Tools page. Look for: the Phone tool that
    shows and controls the phone finds it.

## Passwords and saved backups

50. [manual] Turn a password on, then off, for a backup with read-only files. Look for: every file is
    sealed, then plain again, and Verify passes both times.
51. [manual] Delete a backup. Look for: it goes to the Recycle Bin and can be put back.
52. [manual] Save a backup as one zip and open it in 7-Zip and in Explorer. Look for: both open it, with
    the right file times.
53. [manual] On Windows, choose Lock on a backup with "Everything" protected, open one of its photos
    from the Read page in another program, then end the app with Task Manager and start it
    again. Look for: the Lock dialog says an opened protected file is an unprotected copy in
    Windows' temporary folder until Phone Backup closes; after the restart, no
    `phone-backup-open-` folder is left in `%TEMP%`.
54. [manual] On a backup with a password, choose Lock, then Change password. Look for: the dialog says a
    copy made earlier still opens with the old password, and that if someone may know it,
    removing the password and setting a new one makes a new key.

## Window

55. [manual] Close the window during a zip, a HEIC conversion and a duplicate search. Look for: the app
    asks first, and "Close anyway" closes it.
56. [manual] End the app with Task Manager during a restore, then start it again. Look for: temporary
    copies from the crashed run are cleaned up.
57. [manual] Start Phone Backup twice, then end the first with Task Manager and start it again. Look for:
    the second start says Phone Backup is already open and no second window appears; after
    Task Manager ends the first, the app starts normally.
58. [manual] During a restore of messages, once the phone has made Phone Backup Helper its messages
    app, close the window and choose "Close anyway" when it offers. Look for: the dialog says
    to choose the messages app again in Settings, under Default apps.
59. [manual] Run a long tool with the PC set to sleep after one minute. Look for: the PC stays awake
    until the tool ends.
60. [manual] Pair over Wi-Fi with a late answer, and with an IPv6 address. Look for: the phone appears.
61. [manual] Connect two phones, one failing (unauthorized or unplugged mid-backup). Look for: the other
    phone's backup still finishes, and the failing one is named.
62. [manual] Press Stop during a backup, wait 30 seconds. Look for: the sizes are read again.
63. [manual] Open a big video from a locked backup on the Read page. Look for: the password is asked
    for, and the video opens.
64. [manual] Back up to a very long folder path and to a network (UNC) folder. Look for: both work, or
    the app says why not.
65. [manual] Run diagnostics while adb hangs. Look for: diagnostics end with what they could read.
66. [manual] Export, or run a tool, on a backup that is locked. Look for: the unlock dialog appears,
    and the job runs once the password is entered.

## File checks (version 2, batch 11)

67. [manual] Back up the seeded phone, then change one file in place without changing its size or date:
    `adb shell 'f=/sdcard/E2E/Docs/a_b.txt; touch -r $f /sdcard/E2E/ref; printf X | dd of=$f bs=1 conv=notrunc; touch -r /sdcard/E2E/ref $f; rm /sdcard/E2E/ref'`
    (it turns `c2` into `X2`). Back up again with Check file
    contents off, then on (Choose files, under Checking). Look for: off copies nothing; on
    copies that one file, keeps its old copy in history, and copies nothing else. On a phone
    that cannot make checksums (Android 6), on copies nothing and the result says file contents
    were not checked, so files were compared by size and date only. Then turn it off again and
    close and reopen the app: the setting stays off.
    `check_file_contents_finds_a_file_changed_in_place` tries this with `cargo phone`, and the
    emulator run tests it too.
68. [manual] Do step 67 again in File transfer mode (USB debugging off). Look for: with Check file
    contents on, the backup takes about as long as reading every file, copies only the changed
    file, and the history gets no copies of unchanged files.
69. [auto: `sent_and_trashed_photos_are_kept_and_caches_left_out`] Send a photo in WhatsApp, delete a photo in the Gallery (so it sits in the phone's trash),
    then back up. Look for: the backup holds `WhatsApp Images/Sent/...` and the `.trashed-`
    file; thumbnails and `.cache` folders are still left out.
70. [auto: `a_file_changed_on_this_computer_stays_back_until_checks_are_off`] Back up, then on the PC change the bytes of one backed-up photo, same size (open it in a
    hex editor, change one byte), and restore to a phone without it. Look for: that photo is not
    put back, and the result says 1 file changed on this computer since the backup and to run
    Verify; every other file is copied. Untick Check files before restoring and restore again:
    the changed photo now goes back.
71. [manual] With `cargo phone`, run `restored_files_match_their_backup_hash`. Then restore a backup of
    a few GB to a real phone with both restore checks on, and again with both off. Look for:
    the test passes; both restores copy every file; the result never says "checked by size
    only" on Android 7 or later; note how much slower the checked restore is.
72. [auto: `restored_files_match_their_backup_hash`] Restore to an Android 6 or older phone or emulator. Look for: the restore works, and if the
    phone has no `sha256sum` the result says the copies were checked by size only.
73. [manual] Untick both restore checks, close and reopen the app. Look for: both stay unticked, and a
    phone move (Transfer) also skips both checks.

## Tools folder

74. [manual] Copy the GitHub exe into a folder it cannot change, such as `C:\Program Files\PhoneBackupTest`
    (copy it there as administrator), and start it as yourself. Look for: Get adb works and adb
    lands in `%LOCALAPPDATA%\Phone Backup\tools`; a USB backup works.
75. [manual] Store version: start a USB backup, close the app, check Task Manager: no adb.exe left running.

## Release 2.0.0

76. [manual] Back up a phone with photos taken on earlier days, then restore them to a phone that does
    not have them (or delete them from the phone first). Look for: Gallery shows each restored
    photo on the day it was taken, not on the day of the restore.
77. [manual] Open Transfer, then Tools, in a wide and in a narrow window, light and dark. Look for: a
    small Beta tag after both names in the page list, the line "Beta: works in our tests, tried
    on fewer phones so far." under both page headings, and "Report a problem" opening the bug
    form, which asks Which part?. Back up, Restore and Settings show no tag.

## Release 2.1.0

78. [manual] Keeping the phone awake: in Developer options, note "Stay awake" (off), and set the screen
    to sleep after 15 seconds. Back up over USB for a few minutes without touching the phone.
    Look for: the screen stays on during the backup, "Stay awake" is on while it runs and off
    again at the end. Repeat with Stop, and with the cable pulled mid-backup then plugged back
    in: "Stay awake" is off again within a few seconds of plugging in. Repeat a restore and a
    transfer (both phones stay on).
79. [manual] Folders in File transfer mode: with USB debugging off, open "Choose folders and files…". Look for:
    the phone's top folders are listed (no sizes) within a second or two, with "Files not in a
    folder" when the phone has any. Untick All folders, keep only DCIM, back up. Look for: only
    DCIM is copied, and the result's limits line names it. With an SD card, its folders are in
    the list too.
80. [manual] Sounds on time: in Settings, click each sound in turn, quickly. Look for: each starts the
    moment it is clicked and cuts off the one before. Run a short backup with the window
    minimized. Look for: the sound plays as the job ends, not seconds later.
81. [manual] Restore picker: on Restore, choose a backup with a few thousand photos and open "Choose
    files". Look for: folders on the left with counts, pictures on the right, scrolling stays
    smooth. Click a photo's ⤢ button: it opens large; Esc goes back to the grid, a second Esc closes the
    picker. Pick one folder, Select none, Done. Look for: the count says that folder's files
    are left out.
82. [manual] Single files to back up: with USB debugging on, open "Choose folders and files…", then "Pick single
    files…". Tick two files only, Done, Done, back up. Look for: only those two are copied, and
    the result's limits line says 2 picked files. Open the picker again and Select all, Done:
    the backup is by type and folder again.
83. [manual] Transfer cable: run a transfer. Look for: the cable is coiled before it starts, straightens
    from the top as the percent rises, and coils again when the next one starts. With Windows
    "Animation effects" off, it stays coiled.
84. [manual] Theme pictures: open Settings, Look. Look for: Light shows a copper sun, Dark a copper moon,
    each with "Aa", in that theme's colours; Follow Windows shows the sun and the moon split by
    a slanted line. The chosen one has a copper edge and a tick. Click each: the app changes
    theme and the tick moves. Under Dark, move Darkness: the Dark picture's background follows.
85. [manual] Picker fills the window: on Restore, open "Choose files". Look for: the picker covers the
    whole window, with the title, Select all, Select none, the count and Done in one bar at the
    top, and more rows of pictures than before. Make the window as narrow as it goes. Look for:
    Select all and Select none move under the title, and the folders become a drop-down above
    the pictures.
86. [manual] Click to tick: in the picker, click the middle of a photo. Look for: it unticks, and a
    second click ticks it again; the count changes each time. Each photo has a round ⤢ button
    in its bottom-right corner that turns copper when pointed at. Click it: the photo opens
    large, and its tick did not change.
87. [manual] Large photo: open a photo's ⤢. Look for: it fills the window under a bar with "Back to the
    files" and its tick. Round arrows on each side, and the Left and Right keys, step to the
    photo before and after, skipping files that are not photos; there is no arrow past the
    first or last. Untick it there: the grid shows it unticked. Esc goes back to the grid. Open
    a HEIC photo from an iPhone or a Samsung: it says it cannot be shown here, with "Open in
    Photos", which opens it in Windows' Photos app. On a password-protected backup, Open in
    Photos still works.
88. [manual] Play: in the Restore picker, click a video's ⤢ and a song's ▶. Look for: each opens in
    Windows' own player (Media Player or Films & TV); PDFs and other files have no button. On a
    password-protected backup they play too. Close the picker: the copies made to play them
    are gone from the temporary folder (%TEMP%\phone-backup-open-…), or go when the app closes
    if the player still has one open. With USB debugging on, open "Pick single files…" and
    click a video's ⤢. Look for: "Copying … from the phone…" with a bar that fills, then the
    video plays. Click a photo's ⤢: it copies, then shows large. Start a long video, click
    Cancel: the bar goes and nothing opens. Start one and pull the cable: it says the phone did
    not send the file.
89. [manual] Video previews: on Restore, open "Choose files" on a backup with videos. Look for: each
    video's tile shows a picture from the video, the same as File Explorer shows for it, a
    moment after its photos. Videos in a password-protected backup, and videos in "Pick single
    files…", still show "MP4".
90. [manual] Many at once: in the picker, Select none. Click the third photo, then Shift+click the
    tenth. Look for: the third to the tenth are ticked, and the count says 8. Click the twelfth
    to untick it, then Shift+click the fifteenth: the twelfth to the fifteenth are unticked,
    as the twelfth is. Press Ctrl+A: every file shown is ticked. Select none, then press
    on a photo and drag across a row and down: each tile passed is ticked. Press on a ticked
    photo and drag: each tile passed is unticked. Pick a folder on the left: Ctrl+A ticks only
    that folder's files.
91. [manual] Sort: in the picker, open "Sort: Name". Look for: Name, Newest first, Largest first and
    Type. Pick each: the files reorder at once, Newest first puts the latest photo first, and
    Largest first puts videos before photos. Pick a folder: it keeps the order chosen. In
    "Pick single files…", Newest first is not offered: the phone's files have no dates there.
92. [manual] App list after an app update: with USB debugging on, update an app that has split
    installers (most Play Store apps), then back up with Apps ticked. Look for: the report has
    no line "The phone did not list every installer file of …", and the app's folder under
    apps holds the new pieces only, with a pieces.txt that names each of them.
93. [manual] Check file contents: back up with "Check file contents" ticked, then again with nothing
    changed on the phone. Look for: the second run copies nothing. Over File transfer mode the
    same holds, though each file is read again.
94. [auto: `a_text_arriving_during_the_backup_is_saved_next_time`] A message during the backup: with USB debugging on and the helper installed, start a
    backup with Contacts, calls and messages ticked, and send the phone a text message while
    it says "Saving messages (4 of 4)…". Look for: the report has no line
    "… saved with only their basic details" for Messages, and the next backup's data/sms.txt
    holds the new message.
95. [manual] A folder with a line break: on the phone, make a folder whose name has a line break in it
    (a file manager app that allows it, or `adb shell mkdir "/sdcard/E2E/odd$(printf '\n')folder"`)
    and put a photo in it. Back up over USB debugging, then over File transfer mode. Look for:
    each report names the photo as not backed up because its name has a line break, and no
    other file is added for it. Try this on an Android 6 phone or emulator too.
96. [auto: `stop_keeps_the_checksums_of_what_was_copied`] Stop keeps checksums: back up a phone with many photos over USB debugging and press Stop
    after a few have copied. Then run Verify on the Tools page. Look for: Verify does not say
    that any file has no checksum.
97. [auto: `a_usb_backup_saves_the_phones_id_once`] Phone ID over USB debugging: back up a phone over USB debugging into an empty folder. Look
    for: the backup says it saved a small ID file on the phone; the phone's storage has a hidden
    file `.phone-backup-id`; the backup folder has `phone-tag.txt`; a second backup goes into the
    same folder and says nothing about the ID.
98. [manual] One folder both ways: on an Android 10 or later phone, back up over USB debugging, then turn
    USB debugging off and back up over File transfer to the same place. Look for: both backups
    go into the same folder, and the File transfer backup does not copy `.phone-backup-id`.
99. [auto: `a_restore_puts_the_id_back_and_backups_go_on_in_its_folder`] ID back after a reset: delete `.phone-backup-id` from the phone (as a factory reset would),
    restore its backup from the Restore tab, then back up again. Look for: the restore says it
    put the ID file back; the backup goes into the old folder.
100. [manual] Phone ID over File transfer: delete `.phone-backup-id` from the phone, turn USB debugging
    off, and back up over File transfer into an empty folder. Look for: the backup says it saved
    a small ID file on the phone (if it says the phone refused it, note the phone model); the
    phone's storage has `.phone-backup-id` again; the backup folder has `phone-tag.txt`.
101. [manual] A stuck phone: plug in a phone with USB debugging on, then revoke USB debugging
    authorizations in Developer options and unplug and replug it quickly, or run
    `adb reconnect offline` while it is being set up, so `adb devices` lists it as offline.
    Look for: the Backup page shows "A phone is plugged in, but USB debugging is not
    answering…" instead of only "Connect your phone".
102. [manual] TV or watch: plug in an Android TV or watch with USB debugging on (an emulator is fine).
     Look for: the Backup page shows its TV or watch icon, and a phone still shows a phone.
103. [manual] Helper start: restore contacts to an Android 8 or later phone, and to an Android 6 or 7
     phone or emulator. Look for: the helper starts on both, and the Default apps screen opens
     when the restore asks to change the messages app. Then restore messages with a picture
     message that has a photo to the Android 6 or 7 phone. Look for: the message shows with its
     photo, and the restore ends with the messages app offered back (the helper used to stop
     there on Android 6 and 7).
104. [manual] Deep backup to the Recycle Bin (no phone needed): on a Windows 10 PC, or one where
     `LongPathsEnabled` under `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem` is 0, make a
     backup, then inside its folder add folders until one file's full path is over 300
     characters. Delete the backup from the app. Look for: it goes to the Recycle Bin with that
     file in it, and restores from the bin whole. If Windows refuses instead, note the message
     and the Windows version; nothing should be lost.
105. [manual] Helper screens answer only this computer: start a restore, and while the helper's
     notice shows on the phone, run
     `adb shell am start -n org.phonebackup.companion/.NoticeActivity --ez done true` (no key, as
     another app on the phone would send it). Look for: the notice stays. Then run
     `adb shell am start -n org.phonebackup.companion/.MainActivity --ez sms_role true --es ask x`.
     Look for: no messages-app question, only the helper's plain screen. At the end of the
     restore the notice still closes by itself.
106. [auto: `the_direct_way_gives_what_adb_exe_gives`] The direct way to the adb server (plan 17, phase 3), on an Android 6 and an Android 14
     phone or emulator. Look for: files pushed and pulled the direct way match adb.exe's byte
     for byte and keep their times, an empty file and one with a space and an accent in its
     name included; shell lines print what `adb shell` prints, error lines left out the same
     way; no command is handed to adb.exe.
107. [manual] Direct way in a real backup: set `$env:PB_LOG = "1"`, start the app from that
     window, back up the seeded phone over USB into an empty folder, then restore a folder of
     it. Open `%TEMP%\phone-backup-adb.log`. Look for: almost every line names `adb-server`
     (the direct way), and none says "adb.exe takes over" while the phone stays plugged in.
     Note the files a second and MB a second of the backup against phase 0's numbers.
108. [manual] Fallback in a real backup: during a backup over USB, run `adb kill-server` in a
     terminal. Look for: the log says "adb.exe takes over" for the commands that failed, adb.exe
     starts the server again, and the backup either goes on or ends as failed with no half
     files and no file with wrong bytes (Verify passes on what it kept).
109. [manual] Several connections at once (off unless asked): back up the same phone into three
     empty folders, once with no `PB_SYNC_LANES`, once with `$env:PB_SYNC_LANES = "2"` and once
     with `"4"`, each started from its own window. Look for: every backup passes Verify; note
     each one's time. Plan 17 keeps more than one only if a phone is faster with it.
110. [auto: `a_folder_of_small_files_comes_in_one_stream_as_listed`] Small files in one stream
     (plan 17, phase 4), on an Android 6 and an Android 14 phone or emulator. Look for: a folder
     of small files pulled as a backup pulls it matches the phone byte for byte and keeps its
     times, an empty file, a quote, a space and an accent and a name over 100 bytes included;
     each comes with the SHA-256 of its bytes; a file deleted after the listing is not there at
     all. The test prints whether the phone's `tar` passed its test.
111. [manual] Which phones stream: set `$env:PB_LOG = "1"`, start the app from that window and
     back up the seeded phone over USB, on the Android 6 emulator, the Android 14 emulator and a
     real phone. Open `%TEMP%\phone-backup-adb.log`. Look for: one line about the phone's `tar`
     ("tar passed its test" or "tar failed its test"); write down which, with the Android
     version. Where it passed, `tar -cf -` lines say how many files came as listed, and none
     says "the stream failed" while the phone stays plugged in. Note the backup's files a second
     against step 107's; plan 17 tunes the stream's 256 KB limit from these numbers. Then back
     up again with Stop pressed during a folder of small files, and once with the cable pulled
     out there. Look for: no half files, and Verify passes on what the backup kept.
112. [manual] Speed against version 2.1.1 (plan 17's targets, [17-speed-limits.md](plans/17-speed-limits.md)),
     on the owner's phone over USB, the same cable and port throughout. Put 10,000 small photos
     (100 to 500 KB) in a few folders, 20 videos of about 1 GB and 1,000 picture messages on it.
     First the limits no app can pass: time `adb pull` of one 1 GB video into an empty folder
     (the cable), and in `adb shell` time `tar -cf - <a folder of 1,000 small photos> | wc -c`
     (the phone, per file). Then back up into an empty folder with version 2.1.1, and into
     another with this build, `$env:PB_LOG = "1"` set; then this build with `PB_SYNC_LANES` 2 and
     4 (step 109). Restore one folder of 1,000 small photos with each version. Look for: every
     backup passes Verify. Write down, for each, the small photos' files a second, the videos'
     MB a second and the total time, next to the two limits, in `docs/checklist-runs/`.
113. [manual] Picture message senders from the helper (plan 17, phase 7): set `$env:PB_LOG = "1"`,
     start the app from that window and back up personal data from a phone with about 1,000
     picture messages, then again with the helper's SMS permission denied in the phone's
     settings. Open `%TEMP%\phone-backup-adb.log`. Look for: with the helper, no line runs
     `content query --uri content://mms/$id/addr`; without it, one line does, for every message.
     Both backups' `data/mms.txt` name the same senders. Note how long "Saving contacts, calls,
     messages and calendar…" took each time.
114. [auto: `the_helper_adds_200_calls_and_says_how_long_it_took`] Helper inserts timed (plan 17,
     phase 7), on the Android 6 and Android 14 emulators and a real phone. Look for: all 200 calls
     added, none failed, and none left in the call log afterwards. Write down the milliseconds a
     call it prints, with the Android version. Plan 17 tries adding items together on the phone
     only if these show the per-item time, not the round trip, is most of a restore of messages
     and calls; a restore keeps "one bad item fails alone" either way.
115. [manual] Small files over Wi-Fi (plan 17, review change 3b): connect the owner's phone over
     Wi-Fi, set `$env:PB_LOG = "1"`, start the app from that window and back up a folder of
     1,000 small photos (100 to 500 KB) into an empty folder; then the same over USB. Open
     `%TEMP%\phone-backup-adb.log`. Look for: Verify passes on both. Write down both backups'
     files a second and how many `tar -cf -` streams each made. Plan 17 tries a 512 KB stream
     limit for Wi-Fi only if the Wi-Fi backup is clearly slower a file than the USB one.
116. [manual] adb burst mode (plan 17): over USB, run `adb kill-server`, back up one 1 GB video
     and a folder of 1,000 small photos into an empty folder and note the time; then run
     `adb kill-server` again, set `$env:ADB_BURST_MODE = "1"` in a new window, start the app from
     it and back up the same into another empty folder. Look for: Verify passes on both. Write
     down both times. AOSP calls burst mode experimental; plan 17 uses it only if it is faster on
     this phone and cable.
117. [manual] File transfer listing (plan 17): turn USB debugging off, set `$env:PB_LOG = "1"`,
     start the app from that window and back up a folder of 10,000 small photos in File transfer
     mode into an empty folder. Look for: Verify passes. Write down the time from Start until the
     first file is copied, and the whole backup's time. The app asks the phone about each file on
     its own; plan 17 tries one request per folder only if that first wait is a large part of the
     time.
118. [manual] Pull the cable during a restore of messages, once the phone has made Phone Backup
     Helper its messages app. Plug it back in, then back up, or restore only files. Look for: the
     result says Phone Backup Helper is still the messages app and how to choose yours again, and
     says it once.
## Release 2.1.2

119. [manual] Getting ready on a big backup (plan 18, step 1): on a phone with thousands of photos
     and a backup folder that already holds them, plug in over USB and wait until the sizes on the
     Backup page show. Press Back up now with everything picked. Look for: write down the time
     from pressing Back up now until the first file is copied, and what the status line said
     meanwhile. Then back up with only Contacts picked and write down the same.
120. [manual] Personal data in four (plan 18, step 6): on the Backup page untick Call history,
     Messages and Calendar, keep Contacts, and back up. Look for: only Contacts is saved, the
     backup's other personal data files keep their last copy, and the bottom bar says "Contacts."
     before Back up now. Then untick all four and back up only photos. Look for: no helper app is
     installed on the phone. `only_the_picked_kinds_of_personal_data_are_read_and_saved` and
     `no_kind_of_personal_data_picked_puts_no_helper_on_the_phone` check this on a simulated
     phone.
121. [manual] Status while getting ready (plan 18, steps 4 and 5): back up a phone with
     thousands of files into a folder that already holds an earlier backup. Look for, in order:
     "Checking the backup on this computer…" with a count that grows, "Reading the file list on"
     the phone with a count that grows, "Saving contacts (1 of 4)…" through "(4 of 4)", "Saving
     picture messages: N of M" when there are picture messages, and "Removing older versions…"
     at the end when older versions are removed. The screen never stays on "Starting…" for long.
     `checking_the_backup_on_this_computer_counts_its_files`,
     `reading_the_phones_file_list_counts_the_files_found` and
     `saving_personal_data_says_which_kind_of_four_it_saves` check the words on a simulated phone.
122. [manual] Sizes are read once (plan 18, step 3): plug in a phone with many photos and press
     Back up now before the tile sizes show. Set `$env:PB_LOG = "1"` and start the app from that
     window first. Open `%TEMP%\phone-backup-adb.log`. Look for: once the backup starts, no more
     `find` commands from the size reading run beside the backup's own listing. With only
     personal data picked, no size reading runs at all.
123. [manual] Phone may lock (plan 18, step 8): unplug the charger (USB debugging over Wi-Fi, or a
     cable to a computer port that does not charge) and open the Backup page. Look for: "Your
     phone may lock during the backup…" above the bottom bar. Plug in a charger and plug the
     phone in again: the warning goes. Turn USB debugging off (File transfer mode): the warning
     shows, and a File transfer backup ends with the same warning. Over USB debugging, unplug
     the charger during a long backup: the warning shows within 3 minutes.
     `a_phone_may_lock_without_a_charger_or_in_file_transfer_mode` checks the page on fake
     phones; only a real phone shows what `dumpsys battery` says.
124. [manual] Stay awake refused (plan 18, step 8): on a phone whose maker blocks changing
     Developer options from a computer (some Xiaomi and Huawei phones), back up over USB. Look
     for: the result says the phone did not let Phone Backup keep it awake. On a phone that
     allows it, nothing is said. `a_keep_awake_setting_the_phone_refused_is_said_not_dropped` checks
     the words on a simulated phone.
125. [manual] Helper message (plan 18, step 9): back up contacts on a phone that does not have
     Phone Backup Helper. Look for: the card says "Installing the helper app", and what the phone
     shows matches it: on most phones nothing, on some an Install or Install anyway button.
126. [manual] Choose folders and files (plan 18, steps 10 and 11): open "Choose folders and
     files…". Look for: the window has the same name, folder sizes are whole sizes, and there is
     no list of types (types are picked on the tiles). Tick "Check file contents", close: the page
     says "Checking every file: slower." under the tiles. Untick every folder: the window says
     files are left out, and with nothing else picked Back up now is off and says why.
127. [manual] Backup notice (helper version 7 or later): back up contacts and a folder of big videos over
     USB debugging, with the phone set to lock after 30 seconds. Look for: once personal data
     starts, the phone shows "Backup in progress" and its screen stays on through the file part;
     the notice closes by itself when the backup ends, and also after Stop. Press Home while it
     shows: the phone can be used, and the backup goes on. Pull the cable mid-backup: the notice
     stays until you leave it, and the next backup closes it.
     `the_backup_notice_stays_open_through_the_file_part_and_closes_at_the_end` and the other
     `the_backup_notice_closes_…` tests check the open and close on a simulated phone.
128. [manual] Keep the helper (helper version 7 or later): in Settings turn on "Keep the helper app on the
     phone between backups", then back up contacts twice. Look for: the first backup installs
     Phone Backup Helper and leaves it on the phone (it shows under Apps); the second shows no
     "Installing the helper app" card and still saves contacts. Then take a permission back,
     `adb shell pm revoke org.phonebackup.companion android.permission.READ_CONTACTS`, and back
     up again: the helper is installed again and contacts are saved in full, not with fewer
     fields. Turn the switch off and back up: the helper is removed at the end.
     `a_kept_helper_of_this_apps_version_is_not_installed_again` and the other kept-helper tests
     check the choices on a simulated phone; only a real phone shows that the install grants the
     permission again.
129. [auto: `a_publish_line_moves_whole_copies_only_and_replaces_nothing`] Restore a batch of several
     files while one copy on the phone is short and one target is already taken by another app's
     file. Look for: the whole copies move into place, the short copy is not put in place and
     stays in the temp folder, and the other app's file is left as it was. The test sets this
     up on the phone directly.

## Release 2.1.3

Numbers 205 to 216 belong to the branch of version 3.0.

217. [manual] Play Protect: on a phone with Play Protect on, best a Samsung, back up contacts with
     the helper not installed yet. Look for: the bottom bar says before the start that Android may
     warn, the card while it installs says why and what to tap, and More details, Install anyway
     lets the backup go on. If the phone's buttons are named otherwise, write down their names.
218. [manual] Blocked cable: on a Samsung, turn on Auto Blocker (Settings, Security and privacy) and
     plug it in with File transfer chosen. Look for: the Backup page names Auto Blocker and its
     switch. With it off and USB debugging on, the phone shows up. On a phone with Android 16 and
     Advanced Protection, plug it in locked. Look for: the steps say to unlock it and plug it in
     again, and doing so works.
219. [manual] Slow cable: plug a phone with USB 3 in with a USB 2 cable, then with a USB 3 cable into a
     USB 3 port. Look for: the first says a faster cable or port helps, the second says nothing. A
     phone that only has USB 2 says nothing with either.
220. [manual] adb download blocked: on a computer with no adb, block `dl.google.com` in the firewall
     and press Get adb. Look for: the message says what is in the way. Then follow the steps under
     it to add platform-tools by hand and press Check again. Look for: the phone shows up.
221. [manual] Folders before sizes: on a phone with over 50,000 files, open Choose folders and files
     right after plugging it in. Look for: the folders can be ticked within a few seconds, and
     their sizes come later.

222. [manual] Linux, drive health: in GNOME Disks, compare "Assessment" of the backup drive with the app.
     Look for: a drive Disks calls OK gives no warning on the Backup page. If you have one it calls
     failing, the Backup page says so.
223. [manual] Linux: steps 217 to 221 again, with the package installed. For step 220, the way by hand
     names the folder in the home folder where platform-tools goes.

## Linux

On a real Linux computer (Ubuntu 24.04 or 26.04, Linux Mint 22, Debian 13 or Fedora), with the
app installed from a `.deb` or `.rpm` that holds the phone helper: a release's, or one made here
with `./build-helper.sh` and then `bash packaging/linux/build.sh`.
`PB_LOG=1` in the terminal the app is started from writes adb's log to `phone-backup-adb.log` in the temporary folder (`/tmp`, unless `TMPDIR` names another).

130. [manual] Install: with a phone plugged in and USB debugging on, install the `.deb` (or the
     `.rpm`). Look for: Phone Backup in the app menu with its icon,
     `/usr/lib/udev/rules.d/70-phone-backup.rules` in place, and the app lists the phone without
     it being unplugged first.
131. [manual] adb from Google: on a computer with no adb, start the app, tick Google's terms and
     press Get adb. Look for: it downloads, the phone list starts working, and adb sits in
     `~/.local/share/Phone Backup/tools/platform-tools`. `downloads_google_adb_for_linux` checks
     the download itself.
132. [manual] First phone: plug in a phone with USB debugging on. Look for: the app asks to allow
     USB debugging on the phone, then lists the phone; nothing needs a terminal.
133. [manual] No USB access: remove the udev rule
     (`sudo rm /usr/lib/udev/rules.d/70-phone-backup.rules`, then
     `sudo udevadm control --reload-rules`), unplug and plug the phone in again. Look for: the app
     says the computer does not let you use the phone yet and how to add the rule, not "Connect
     your phone". Put the rule back by installing the package again
     (`sudo apt install --reinstall ./phone-backup_<version>_amd64.deb`, or
     `sudo dnf reinstall ./phone-backup-<version>-1.x86_64.rpm`), then unplug the phone and plug
     it in again.
134. [manual] Another adb running: start Android Studio (or run its `adb start-server`) before the
     app, back up, then close the app. Look for: no "server version doesn't match" in the log, the
     backup finishes, and Android Studio still sees the phone after the app closed.
135. [manual] Home folder: a full backup into the home folder, then the same backup again. Look
     for: the second copies only what changed. `ls -ld` on the backup folder shows `drwx------`.
136. [manual] FAT32 stick: back up to a FAT32 USB stick from a phone holding a video over 4 GB.
     Look for: the app says before copying that the stick cannot hold it, and leaves no half file.
137. [manual] exFAT and NTFS drives: back up to an exFAT drive and to an NTFS drive made on
     Windows; take the NTFS drive to the Windows app and open, verify and test-restore the backup
     there. The CI drive jobs run the scenario and library tests on FAT32, exFAT, NTFS (through
     the kernel's driver and through ntfs-3g) and btrfs (also inside a subvolume).
138. [manual] A backup from Windows: open a backup the Windows app made, verify it, test-restore it
     and restore it from Linux. `a_backup_made_on_the_other_system_restores_as_it_was` checks this
     with a fake phone in CI.
139. [manual] Long names: phone files with long Hindi and Chinese names, backed up with a backup
     password on. Look for: every file is copied, sealed and verified.
140. [manual] File transfer on GNOME: USB debugging off, phone in File transfer mode, Files open on
     it. Look for: the app asks to press Eject next to the phone; after Eject (cable still in) and
     Try again the backup works. `both_modes_back_a_phone_up_into_one_folder`,
     `a_file_transfer_backup_saves_the_phones_id_on_it_and_says_so` and
     `mtp_backup_keeps_photo_dates` run against the phone with `cargo phone` on Linux too.
141. [manual] File transfer on KDE: the same with Dolphin open on the phone.
142. [manual] Staying awake: a laptop on battery with a short sleep time, a long backup. Look for:
     the laptop stays awake while the backup runs and sleeps on its own time after.
143. [manual] Delete a backup. Look for: it goes to the Trash (on a USB drive, that drive's own
     Trash), the file manager can put it back, and the app finds it again after that.
144. [manual] Restore to the phone: files, contacts, messages and the calendar.
145. [manual] Backup on plug-in: do step 160 on Linux, once with the phone on a USB port and once
     over Wi-Fi debugging. Look for: the same as on Windows; a phone this user may not open
     ("no permissions") starts nothing and the Backup page says how to allow it.
146. [manual] Show in folder from the backup result, the Restore page and the file picker. Look for:
     the file manager opens at the file.
147. [manual] Recovery key: copy it. Look for: KDE's Klipper and GNOME's clipboard history do not
     keep it, and a minute later pasting gives nothing. Copy it again, then copy other text
     within the minute: that text is still there after the minute.
     `only_the_copied_key_itself_is_taken_off_the_clipboard` checks the comparison.
148. [manual] Look: dark mode follows the desktop; the window is sharp and sized right at 100%,
     150% and 200% scaling, on X11 and on Wayland.
149. [manual] Unplug the phone halfway through a backup, plug it in and back up again. Look for: the
     next backup finishes and Verify passes.
150. [manual] Wi-Fi: pair the phone for wireless debugging and back up over Wi-Fi.
151. [manual] Uninstall the package. Look for: backups stay where they are; the program, the udev
     rule and the menu entry are gone.
152. [manual] Back up to a USB stick, pull the stick out 2 seconds after Done, plug it back in and
     press Verify. Look for: Verify passes. Do the same with Free up space: every phone file it
     deleted is still in the backup.
153. [manual] Staying awake on Ubuntu 24.04: a laptop on battery, Settings > Power > Automatic
     Suspend on battery set to 1 minute, a backup that takes over 5 minutes, hands off the laptop.
     Look for: the laptop stays awake until the backup ends and suspends about a minute after.
     `the_desktop_is_asked_when_the_first_job_starts_and_let_go_when_the_last_ends` checks the
     request with a stand-in desktop.

## Version 2.2.0

154. [manual] Before a backup, look at the estimate under the Start button for a real phone,
     then run the backup. Look for: the size is close to what the backup copied; the time is
     within a few minutes after the first backup of that phone; picking a drive that is too
     small shows the low space warning before Start.
155. [manual] Check a restore to a real phone. Look for: the table shows each kind with what the
     backup holds, what is already on the phone and what would be added, with a few examples;
     leaving a kind out in the table leaves it out of the restore; nothing on the phone changes
     during the check.
156. [manual] Run Test on a backup card, once on a plain backup and once on a backup with a
     password, on Windows. Look for: it asks for the password only for the sealed one, says it
     passed with the counts, and the card then says "Tested today". At the smallest window width
     the eight buttons on the card still fit.
157. [manual] On a real phone, give a contact a photo and put it in a group you made, and give a
     calendar event two reminders. Back up, then restore contacts and the calendar to another
     phone. Look for: the contact shows its photo and is in the group of the same name (in the
     phone's own, not Google, contacts); the event in "Restored by Phone Backup" rings at both
     reminder times; a second restore adds nothing.
158. [manual] Restore contacts, calls and messages, and pull the cable while they are being
     added; plug it back in and restore again. Look for: the second restore adds only what was
     missing, and every contact, call and message shows once.
159. [manual] While the helper is the messages app during a restore, send a text to the phone
     from another phone. Look for: the text shows in the usual messages app once the restore is
     done and that app is picked again.
160. [manual] Back up a real phone once, tick "Back up this phone by itself when it is plugged
     in", unplug it and plug it in again with the app open on another page. Look for: the
     Backup page opens and the backup starts with the same choices; plugging it in again the
     same day says it already backed up by itself today; with the box unticked, nothing starts.
     Then untick Videos and pick another backup drive on the page, and plug the phone in on the
     next day: it backs up into its old backup folder with Videos still in, and the page keeps
     the drive and choices you set.
161. [manual] Plug in a phone that backs itself up while its battery is under 15% and not
     charging, and once while a Verify runs. Look for: no backup starts, and the Backup page
     says why and that Back up now still works.

## Version 2.3.0

162. [manual] On a real phone with a WhatsApp test account, turn on end-to-end encrypted backup
     with a 64-digit key and tap Back up in WhatsApp. Plug the phone in. Look for: the Backup
     page names the chat backup with today's date and says it is end-to-end encrypted. Back up,
     then open the WhatsApp tool on the Tools page, type the key and save. Look for: every chat
     shows in index.html with its messages in order, pictures show, and a wrong key says so and
     saves nothing.
163. [manual] Restore or transfer that backup to a second phone that has never had WhatsApp,
     then install WhatsApp and verify the same number. Look for: WhatsApp offers the local
     backup, asks for the 64-digit key and brings the chats back; the restore's own message
     said these steps.
164. [manual] Do steps 162 and 163 once more with WhatsApp Business, and once with both apps on
     the same phone. Look for: the Tools page lets you pick which app's chats to save, and each
     app's pages go to their own folder.
165. [manual] On the WhatsApp tool, type the key of step 162 and press Read here. Look for: the
     Read page shows the chats alone, newest first, under "WhatsApp chats in" and the backup's
     name; search finds a word in a chat; a sent photo opens from its message; a group
     message starts with who sent it; no exports folder was made; the key field is empty after.
166. [manual] On Linux, do steps 162 and 165 with the same backup, once on the home drive and once
     on a FAT32 or exFAT USB stick. Look for: Open chats opens index.html in the browser, Read
     here shows the same chats as on Windows, and a sent photo opens in the picture viewer.

## Version 2.4.0

167. [manual] With a phone plugged in, open Tools, then Manage the phone, then Open. Look for:
     the Phone page shows the phone's storage and, with an SD card in, "SD card 1"; folders
     open with a click and show their sizes, files show sizes and dates that match the
     phone's Files app; Android/data and Android/obb can be looked at but not changed.
168. [manual] On the Files tab, tick two photos in DCIM/Camera and press Copy to this computer,
     pick a folder that already holds a file of the same name. Look for: both arrive whole,
     the clash gets a new name and the old file is untouched. Then drop a folder with a
     subfolder from Explorer onto the page. Look for: it arrives with its subfolder, a photo in
     it shows in Gallery within a minute, and nothing on the phone was replaced.
169. [manual] On the Files tab, rename a file, make a new folder, move two files into it, then
     delete the folder with its second click. Look for: each change shows on the phone's Files
     app; a name with / is refused; the delete names what it removes before it does.
170. [manual] On the Apps tab, install an .apk, a folder of split installers and an .xapk game
     with extra data. Look for: each installs; the game's data is in
     Android/obb/<its package>/ and the game starts without downloading it; when the phone
     asks to confirm or Play Protect warns, the page says to tap Install on the phone.
171. [manual] On the Apps tab, turn an app off and on, save its installers to this computer, open
     its settings on the phone, then remove it once keeping its data and once without. Look
     for: each change shows on the phone; System UI, the home screen app, the keyboard and the
     texting app in use offer neither turning off nor removing, even one you installed; Show the system's apps lists them with "(system)".
172. [manual] Do steps 167, 169 and 171 once over Wi-Fi. Look for: the same results, and
     unplugging or switching Wi-Fi off mid-copy ends the job with what did and did not arrive.
173. [manual] On Linux, do steps 167 to 171 once on GNOME and once on KDE, dropping files from
     the file manager onto the Phone page. Look for: the file dialogs open, dropped files and
     folders arrive, and copying a video of 4 GB or more to a FAT32 USB stick names it at
     once as too big for that drive while the other files still copy.

## Version 2.5.0: cloud backup (plan 19)

These need a release build with the
app's IDs (docs/CLOUD-DEV.md) and a spare account at each company.

174. [manual] Google sign-in screen: Settings > Cloud > Google Drive, then I understand, connect.
     Look for: the browser opens Google's own page, which names Phone Backup, shows its logo and
     says it can see and change only the Drive files used with this app. After Allow, the page
     says to go back to the app, and the app says "Connected as" your email and "My Drive >
     Phone Backup".
175. [manual] Store version sign-in: the same with the Microsoft Store version. Look for: no
     firewall question from Windows, and the sign-in comes back to the app.
176. [manual] Saved sign-in: open Windows Credential Manager, Windows Credentials. Look for: an
     entry starting with PhoneBackup/ for the account. Remove it there, then press Send to cloud
     on Restore: the app says to sign in again.
177. [manual] A big file cut off: put a 4 GB video in a backup and send it to Google Drive. Turn
     Wi-Fi off halfway, then on, and press Send to cloud again. Look for: the send carries on
     where it stopped, finishes, and Check in cloud says every file matches.
178. [manual] Sleep: close the laptop lid during a send, open it again and press Send to cloud.
     Look for: it carries on and finishes; nothing is sent twice.
179. [manual] Metered connection: connect the PC to a phone's hotspot, set it as metered in
     Windows, and back up with Send every new backup here on. Look for: the app asks before
     sending, and Not now sends nothing.
180. [manual] What Google sees: open drive.google.com, My Drive, Phone Backup. Look for: the
     backup's folder; with Lock off, photos open there; with Lock on and the backup locked, the
     files end in .pbenc and do not open.
181. [manual] Another PC: install Phone Backup on a second PC and connect the same account.
     Look for: Restore, Backups in your cloud lists the backup; Download to this PC brings it
     back, its checksums check out, and it restores to a phone.
182. [manual] Access taken away: remove Phone Backup in your Google Account (Security,
     Third-party access), then press Send to cloud. Look for: the app says to sign in again and
     sends nothing.
183. [manual] OneDrive and Dropbox: steps 174, 176, 177, 180 and 181 with each. Look for: the
     folder is Apps > Phone Backup, and the sign-in page names Phone Backup.
184. [manual] Work Microsoft account (if you have one): connect OneDrive with it. Look for: if the
     organization has not approved the app, Microsoft's page says an admin must approve it, and
     the Before you connect card had said so.
185. [manual] Straight to cloud (beta): untick Keep a copy on this PC on the Backup page and back
     up a phone with photos. Look for: after the send, the photos are gone from the backup
     folder and Restore says some files are kept only in the cloud; Verify counts them apart;
     back up again: nothing is copied again; change a photo on the phone and back up: the cloud
     keeps the old one under history; Download to this PC brings every photo back.
186. [manual] On Linux, do steps 174, 176, 179 and 185 once on GNOME and once on KDE. Look for:
     the company's sign-in page opens in the default browser; the saved sign-in shows in
     Passwords and Keys (GNOME) or KWallet Manager (KDE) as PhoneBackup/ and the account,
     and deleting it there signs the app out; with the keyring locked, Connect shows the
     keyring's password box and carries on once it is typed; on a phone's hotspot that
     NetworkManager calls metered, a send asks first; the screens say "this computer".

## Version 2.6.0

187. [manual] Back up a phone with 2 GB of photos. Look for: after a few seconds the time left
     ends with the speed, such as "· 25 MB/s", and the speed changes when the cable is
     swapped for Wi-Fi.
188. [manual] In Choose what to back up, tick Screenshots under Leave out, add *.tmp, tick
     "Only the apps I choose" and leave two apps unticked, then save these choices as
     "Test". Back up. Look for: no screenshots or .tmp files are in the backup, the two apps
     are not in apps/, apps saved earlier are still there, the report names the choices,
     and picking "Test" again later brings back every tick.
189. [manual] On a phone with font size raised, dark mode on, a ringtone of your own in
     Ringtones, a browser other than Chrome as default, two saved Wi-Fi networks and an app
     given the camera, back up with personal data and apps. Look for: the result says what
     phone setup was saved, report.txt lists each app with its version, store and date, and
     no setting holds the phone's ID.
190. [manual] Restore the backup of step 189 to a second phone, or move phone to phone. Look
     for: font size, dark mode and the ringtone are as on the first phone, the app has the
     camera without asking, and the result lists the default browser to pick and the Wi-Fi
     networks to join. Do it once on a Samsung phone.
191. [manual] Tick Blocked numbers under Phone setup and back up a phone that blocks two
     numbers. Look for: the phone asks to make Phone Backup Helper the messages app, then to
     switch back, and the result says "2 blocked numbers saved." Restore to a phone that
     blocks one of them. Look for: only the other is added, and the messages app is yours
     again.
192. [manual] Back up a phone on Android 12 or older with a wallpaper of your own, and one on
     Android 13 or newer. Look for: the first saves the wallpaper and a restore to another
     phone sets it on the home and lock screen; the second backs up with no wallpaper and no
     line about it. Do it once on a Samsung phone.
193. [manual] Back up a phone with messages once, then in Choose what to back up tick "Only
     the conversations I choose" and leave all but two unticked, with one that has picture
     messages. Back up. Look for: the result says only 2 chosen conversations were saved,
     the Read page shows only those two, and only their pictures are in data/mms. Restore
     with Conversations set to one of them. Look for: only its messages are added.
194. [manual] On Linux, do steps 187 to 193, once with the backup on an exFAT USB stick. Look
     for: the same results as on Windows, a pattern typed with \ such as Movies\Old\** works
     like one with /, and the app list in Choose what to back up reads while the phone is on
     Wi-Fi.

## Version 2.7.0: your home screen comes back

195. [auto: `the_home_screen_is_read_with_its_pages_dock_and_grid`] On the emulator, the home
     screen is read with its pages, dock and grid; on Android 9 and older the backup goes on
     without it.
196. [manual] On your own phone (a Pixel, Nothing or Motorola), put a widget, a folder of three
     apps and an app on page 2, then back up with apps. Look for: the result says "Home screen
     layout saved" with the right number of pages, icons, folders and widgets, and Tools, Home
     screen shows each page as you left it, the folder's apps listed under its page.
197. [manual] Back up a Samsung phone with apps. Look for: the result says One UI Home does not
     share its layout, and the backup is otherwise whole.
198. [manual] Restore the backup of step 196 with apps to a second phone. Look for: the result
     says the pictures are in Pictures > Phone Backup > Home screen, and the phone's gallery
     shows one picture per page with every app, the folder and the widget where they were.
199. [auto: `icons_are_moved_into_a_folder_on_another_page_and_put_back`] On the emulator,
     arranging moves an app to a new page and two into a folder named Test, then puts the home
     screen back as it was.
200. [manual] On Tools, Home screen, choose the backup of step 196 and press Show, then Save
     pictures… Look for: each page's picture shows with the arrows, the steps list every app,
     the folder's apps and the widget, and the folder chosen gets a Home screen folder with one
     picture per page. With a phone connected, press Check the phone. Look for: "x of y already
     in place on the phone", with a tick beside each one that is.
201. [manual] On a second phone of the same kind, after a restore with apps, press Arrange it
     for me (beta), read the note and press Start arranging, with the phone unlocked on the
     table. Look for: icons move one at a time, the folder is made and named, an icon in the
     way goes to the last page, nothing is removed; then Put it back as it was brings back the
     icons' old places. Touch the phone once mid-way. Look for: it stops and says why.
202. [manual] Do step 201 once on a phone whose grid is smaller than the first phone's (such as
     4 by 5 after 5 by 6). Look for: the steps say which apps got new places, and those are
     where the steps say.
203. [manual] On a phone using Nova Launcher, make a Nova backup to the phone, then back up
     with files and apps and restore to a second phone with Nova installed. Look for: the
     backup's result names the .novabackup file as saved, the restore's result names where it
     was put back and the buttons to press in Nova, and restoring it there brings the layout.
     Do it once with Lawnchair, and once on a Samsung phone with Home Up.
204. [manual] On Linux, do steps 196 to 203. Look for: the same results as on Windows, the
     page pictures drawn in the same font, Save pictures… opens the desktop's own folder
     chooser and makes the Home screen folder there, and Arrange it for me stops at once when
     the phone is unplugged mid-way, leaving the icons moved so far where they are.

## Version 2.8.0: find anything, clean up

224. [auto: `what_fills_the_phone_is_read_and_cleaned_up`] On the emulator, the Phone page's
     Space tab reads the storage and the apps' share, finds and deletes an empty folder, clears
     a cache, and moves a big file off the phone only after its copy matched.
225. [auto: `a_real_phone_says_what_a_sale_needs`] On the emulator, Ready to sell reads the
     accounts and the memory card, and opens Accounts and Settings on the phone.
226. [manual] Open Tools, Photos on a backup of a phone with thousands of photos, some HEIC, some
     from WhatsApp. Look for: months in order with the newest first, no blank tiles, scrolling
     stays smooth, and the second opening is much faster than the first. Open On this day. Look
     for: photos of this date in earlier years, no screenshots.
227. [manual] Lock a backup with a password for everything, open Photos and click a photo, then
     step through with the arrow keys and press Save an unprotected copy. Look for: the photo
     opens in the window, nothing new is in the computer's temporary folder until you save, and
     the saved copy opens in another program.
228. [manual] Search for a name in Tools, Search with three backups, one of them locked. Look for:
     finds from each open backup under its own name, the locked one named as not searched, and a
     click on a message opens its conversation at that message.
229. [manual] Export a backup with picture messages, then open exports/messages/index.html in a
     browser and press Print or save as PDF on one conversation. Look for: each conversation on
     a page of its own, pictures in place, and a PDF without the button.
230. [manual] On a phone, make a backup with SMS Backup & Restore (messages with pictures, and
     calls) and export contacts as .vcf. Import the three files in Tools, Import. Look for: a new
     backup named Imported and the date, every message, picture and call on the Read page, and a
     restore of it to a second phone adds them once.
231. [manual] Download a Google Takeout with Photos, Contacts and Calendar, unpack it and import
     its folder. Look for: photos under the month they were taken, names from the contacts, and
     events in the calendar at the right hour, also one from another time zone.
232. [manual] On a Samsung and a Xiaomi phone, open Tools, Phone, Space. Look for: used and free
     as the phone's own Settings say (a few GB apart is fine), the biggest files right, and no
     folder of the phone's own among the empty ones. Tick two big videos and press Move to this
     PC. Look for: both play on the PC and are gone from the phone and its gallery.
233. [manual] Clear the caches on the Space tab with a photo gallery and a video app in use. Look
     for: the space comes back, and both apps still show their pictures.
234. [manual] Make small copies of ten photos, some HEIC and some taken sideways. Look for: they
     open upright, are at most 2048 pixels long, keep their date, and show no place in the
     file's properties.
235. [manual] Go through Tools, Ready to sell with a phone you can reset, once each on a Pixel, a
     Samsung and a Xiaomi phone. Look for: every Google, Samsung and Xiaomi account named and
     masked, Accounts opens on the phone, a removed account goes from the list after Check the
     phone again, the reset is where step 4 says, and the phone starts after it without asking
     for an old account. The page still shows the steps once the phone is unplugged.
236. [manual] On Linux, do steps 226 to 235, once with the backups on an exFAT USB stick. Look
     for: the same results as on Windows. Videos show their name instead of a picture, and open
     in the desktop's own player. The folder and file choosers are the desktop's own, and the
     print button opens the browser's print page.
237. [manual] In Settings, set the text size to 150 and 200 percent and go through every page. Look
     for: nothing cut off or out of reach, and the same size after the app is opened again.
238. [manual] Turn on a contrast theme in Windows Settings, Accessibility, Contrast themes while
     the app is open. Look for: the app changes at once to black and white with one bright colour,
     every button and tick is easy to see, and it changes back when the theme is turned off.
239. [manual] Do a backup and a restore with Narrator on and without a mouse, then again with
     NVDA. Look for: each button, tile and line is read with its name and whether it is on, the
     end of the job is read, and the ring always shows where you are.
240. [manual] Press each shortcut on the Keyboard shortcuts page, once with nothing running and
     once during a backup. Look for: each does what the page says, and Esc asks before it stops
     a job.
241. [manual] Drag a backup folder from File Explorer onto the window, then a folder that is no
     backup. Look for: the first opens on the Restore page, and the second says why it cannot.
242. [manual] Install the .msi on a Windows PC, start the app from the Start menu, back up a phone,
     install the next version over it, then uninstall it. Look for: no question about an
     administrator, settings and backups kept each time, and no trace in the Start menu at the end.
243. [manual] In Settings, choose each language in turn, best with someone who speaks it, and do a
     backup, a check and a restore. Look for: no word cut off, nothing in English but the details
     of a problem, and sentences a person would say. Hindi letters must show whole, with every dot.
244. [manual] On Linux, do steps 237 to 241 and 243, with the desktop's own High contrast setting
     (GNOME: Settings, Accessibility, Seeing) and the Orca screen reader. Look for: the app
     changes at once when High contrast is turned on or off, dark or light stays as chosen, Orca
     reads every button, and a folder can be dropped from the file manager.

## Version 2.10.0: contacts and texts from the computer

245. [auto: `contacts_are_added_changed_joined_deleted_and_put_back`] Open Tools, Phone, Contacts
     and read the contacts. Add one, change its number, join it with another, split them, delete
     both and put them back. Look for: each step shows in the phone's own Contacts app.
246. [manual] On a phone with a Google account, change a contact's photo, birthday, address and
     groups. Look for: the same on contacts.google.com a minute later, nothing else of the contact
     changed, and Put back brings the old one back. A WhatsApp contact says it takes no changes.
247. [manual] Export contacts from Google Contacts and from Outlook as .csv, and import both files
     on the Contacts tab. Look for: names, numbers, emails, addresses and birthdays in the right
     fields, and nothing added twice the second time. Then save all contacts as each of the three
     kinds and import them in Google Contacts and Outlook.
248. [manual] With more than 1,000 contacts, press Find duplicates. Look for: only pairs that are
     one person, and after Join each shows once in the phone's Contacts app with all its numbers.
249. [auto: `a_text_goes_out_and_shows_in_its_conversation`] Answer a conversation on the Messages
     tab. Look for: "Sent to" and the name, and the text in the phone's messages app.
250. [manual] On a Samsung, a Xiaomi and a Pixel, send yourself a text with an emoji longer than
     70 letters, one to three people at once, and one in flight mode. Look for: the phone asks at
     most once whether the helper may send, each person gets a text of their own, the parts are
     counted right, and flight mode is named. On a phone with two SIMs, the one chosen is used.
251. [manual] Look at Play Protect while the helper is put on a Samsung with sending built in. Look
     for: no stronger warning than version 2.1.2 gave. If there is one, sending is taken out again.
252. [manual] Delete three messages of a conversation, one with a picture, then a whole
     conversation, then those older than 5 years. Look for: the phone asks to make Phone Backup
     Helper its messages app, exactly the chosen messages go, your own app is the messages app
     again after, and Put back brings them all back with their pictures.
253. [manual] In Choose what to back up, set messages older than 1 year to be offered, then back
     up. Look for: the offer under the finished backup, the check of the backup, and the number of
     messages that would go. Cancel deletes nothing.
254. [manual] On Linux, do steps 246 to 253. Look for: the same results as on Windows, the desktop's
     own file dialogs, and in Import a file whose ending is in capitals, such as CONTACTS.VCF.
