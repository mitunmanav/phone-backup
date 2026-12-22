# Android design: companion app, restore and transfer

This is the plan for the next stage of Phone Backup on Android. Today the app backs up files, apps, and (when the phone allows it) contacts, call history and messages, and it can reinstall apps. This document covers what is still missing and how to build it with public Android APIs only.

## 1. Goals

1. Back up everything an unrooted Android phone allows, on every phone, not only the ones that let ADB read personal data.
2. Restore it to the same phone or to another one.
3. Export it to formats people can open without Phone Backup.

The app stays free, offline and account-free.

## 2. What an unrooted phone allows

| Data | Read with | Restore with | Needs the companion app |
|---|---|---|---|
| Photos, videos, music, documents, downloads, ringtones, wallpapers | `adb pull` / MTP (done) | `adb push`, then a media scan | No |
| Installed apps (base and split APKs) | `pm path` + `adb pull` (done) | `adb install-multiple` (done) | No |
| Contacts, with groups and photos | `ContactsContract` | `ContactsContract` batch insert | Yes |
| SMS | `Telephony.Sms` | Only the default SMS app may write | Yes, plus a temporary default-SMS switch |
| MMS, with attachments | `Telephony.Mms` and its parts | Same as SMS | Yes |
| Call history | `CallLog.Calls` | `CallLog.Calls` insert | Yes |
| Calendar events and reminders | `CalendarContract` | `CalendarContract` insert into a local account | Yes |
| Blocked numbers | `BlockedNumberContract` | Only the default dialer or SMS app may write | Yes; later |
| Device info (model, Android version, storage, battery) | `getprop` (`ro.product.manufacturer`, `ro.product.model`, `ro.config.marketing_name` where the vendor sets it, `ro.build.version.release`, `ro.build.version.sdk`), `dumpsys battery`, `df` | n/a | No |
| Alarms, browser bookmarks, system settings | No public API on current Android | No | Not supported; the UI says so |
| App private data | Needs root | No | Not supported (WhatsApp files are an exception, see section 7) |

`adb shell content query` can read these providers, but many phones refuse it because the shell user lacks the permission. An ordinary app the user grants permission to can read them on every phone, which is why a companion app is needed.

## 3. Architecture

```
Windows PC (Rust app)                       Android phone
---------------------                       -------------
adb  --install / start------------------->  Companion app (Kotlin)
     --adb forward tcp:0 tcp:P----------->    foreground service
Rust client  <== JSON lines over TCP ==>      TCP server on 127.0.0.1:P
     <== adb pull / adb push (files) ===>   shared storage
```

- **Files keep using `adb pull` / `adb push`.** It is fast and already written. The companion app only handles data that lives in content providers.
- **Personal data goes over one TCP connection forwarded by adb.** The phone listens on loopback only, so nothing is exposed on Wi-Fi.
- **Wi-Fi mode works unchanged:** pair and connect with adb over Wi-Fi as today, then forward the same port.

### 3.1 Companion app

- New open-source Kotlin project with its own package name (proposal: `org.phonebackup.companion`).
- `minSdk 23` (Android 6, where runtime permissions start). `targetSdk` follows the current Google Play requirement.
- Components:
  - `MainActivity`: asks for permissions and shows the connection status.
  - `BridgeService`: foreground service (`foregroundServiceType="dataSync"`) with a persistent notification. Opens a `ServerSocket` bound to `127.0.0.1`. Holds a partial wake lock (plus a Wi-Fi lock in Wi-Fi mode) only while a request runs, so a long backup survives the screen turning off. No restart watchdog: the PC starts the service again if it dies.
  - Added with SMS restore, because reading needs none of them: the components Android requires before an app can become the default SMS app (an SMS deliver receiver, an MMS WAP-push receiver, a "respond via message" service and a compose activity). They can be minimal.
- Permissions, each added with the feature that uses it and requested only for the data the user picked: `READ_CONTACTS`, `WRITE_CONTACTS`, `READ_SMS`, `RECEIVE_SMS`, `READ_CALL_LOG`, `WRITE_CALL_LOG`, `READ_CALENDAR`, `WRITE_CALENDAR`, `INTERNET` (needed for the loopback socket; nothing leaves the phone), `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `WAKE_LOCK`, `POST_NOTIFICATIONS` (Android 13+). Writing SMS needs no extra permission once the app is the default SMS app.
- Distribution: the APK is embedded in the PC app's executable, so there is still one download. It is also published on the GitHub releases page so anyone can check the build.

### 3.2 Session start (PC side)

1. Pick the device (existing `detect()`).
2. Remove any copy left by an interrupted job, unless it is still the phone's messages app (`cmd role get-role-holders android.app.role.SMS`, or `settings get secure sms_default_application` on older phones), then install with `adb install -r -g`, so the phone always runs the version embedded in this PC app. `-g` grants the runtime permissions at install time, so most phones need no permission taps. Some vendor builds ignore it, and the default-SMS role can never be granted this way; the `perms` reply shows what is still missing. Sending texts is the exception: right after the install the PC takes `SEND_SMS` and `READ_PHONE_STATE` back with `pm revoke`, and gives them with `pm grant` only when the user opens the box to write a text.
3. Start the service with `am start-foreground-service` (Android 8+) or `am startservice`, passing a random session token as an intent extra, and a random key the PC sends again with each screen of the helper it opens (`--es key`). Only adb's shell may start the service, so a screen opened without that key comes from another app and is ignored: it can neither ask to become the messages app nor close the restore notice. The notice gets its key from a start of the service with no token, which keeps the key and stops at once.
4. `adb forward tcp:0 tcp:<P>`; adb prints the free PC port it chose. `P` is a fixed port constant of the companion app.
5. Connect and send `hello` with the token. The service rejects any connection without it, so other apps on the phone cannot use the channel.
6. When done: `adb forward --remove` and `adb uninstall`, which also stops the service. Nothing of ours stays on the phone, unless the helper is still its messages app (see 3.4).

A backup that reads personal data also opens the helper's notice with `--ez backup true` right after step 5. It keeps the screen on and stays open to the end of the whole backup, files included; the PC closes it with `--ez done true` however the backup ends.

With the Settings switch "Keep the helper app on the phone between backups" on, a backup skips step 6's uninstall. The next backup first reads `dumpsys package org.phonebackup.companion`: a copy whose `versionCode` matches the one this PC app carries (read from `companion/build.gradle.kts` at build time) and whose four read permissions show `granted=true` is used as it is, with no install. One that is older, or lost its permissions (Android 11 and later take them back from an app unused for months), is installed over with `adb install -r -g`, without step 2's uninstall, which grants them again. One that is missing or newer goes through step 2 as usual. Restore and phone to phone always use steps 2 and 6.

### 3.3 Protocol

Newline-delimited JSON, UTF-8, one object per line. JSON escapes newlines inside strings, so a line is always exactly one message and no length prefix is needed. Every request has an `id`. Lists stream as `item` lines followed by one `end` line.

```
PC -> {"id":1,"op":"hello","token":"..."}
PH <- {"id":1,"ok":true,"app":"1.0.0","sdk":34,"perms":{"contacts":true,"sms":false}}

PC -> {"id":2,"op":"list","kind":"contacts"}
PH <- {"id":2,"item":{...}}            (repeated)
PH <- {"id":2,"end":true,"count":812}

PC -> {"id":3,"op":"insert","kind":"sms","items":[...]}   (up to 200, each line under 60,000 bytes)
PH <- {"id":3,"ok":true,"inserted":199,"failed":1}

PC -> {"id":4,"op":"sms_role"}
PH <- {"id":4,"ok":true,"default":false,"package":"com.google.android.apps.messaging","name":"Messages"}

PH <- {"id":5,"ok":false,"error":"permission_denied","need":"sms"}
```

- The examples above are a sketch. The exact lines are the transcripts in `tests/it/data/helper-protocol/`, which the helper's JVM tests and the PC's stand-in for the helper both replay (see TESTING.md).
- Operations: `hello`, `list`, `insert`, `update`, `delete`, `join`, `send`, `sms_role`, `bye`.
- `update`, `delete` and `join` change contacts the phone already has, for the Phone page. Each answers with how many items were `done` and how many `failed`. `update` takes details off one raw contact by their own `_id` and gives it others, all or none, and changes nothing when the contact or one of those details is gone, so an edit made on the phone meanwhile is never undone. `delete` deletes a raw contact by its `raw_contact_id`; in a synced account it goes from the account too, and the app says so first. While the helper is the messages app it also deletes an `sms` or `mms` message, by its `_id` and `date` together, because the phone gives a deleted message's id to a new one. `join` tells Android's `AggregationExceptions` to show raw contacts as one person, or with `apart` as several again; nothing is deleted.
- `send` sends one text the user wrote and pressed Send for: `to`, `body` and, for a phone with two SIMs, the `sub_id` of one that `list` of `sims` names. It answers once Android has said what became of each part (`parts`, `sent`, and `why` for one that did not go out), or after 90 seconds. The PC sends a text to several people one by one, a second apart, and never asks again for one that got no answer: it may have gone out.
- Kinds: `contacts`, `people`, `sms`, `mms`, `calllog`, `calendar`. `list` of `people` gives what `contacts` does with what a change needs: each detail's `_id`, the contact's `account_type` and `account_name`, and `read_only` for an account whose app takes no changes from others. A backup never reads it, so account names stay out of backups. `list` of `texts` gives what `sms` does with each text's `_id`, to delete it by. `list` of `mms` gives each picture message in the shape `insert` takes, with its `addresses` and its `parts` (`ct`, `cl`, `text`) but no attachment bytes, enough to tell what is already on the phone, and its `_id`, by which a backup files its senders without starting `content` on the phone once a message. `list` of `sms` also gives `sub_id`, the SIM a text was on, when the phone's provider has that column (Android 5.1 and later); a restore does not write it back, because a subscription id belongs to one phone and the helper cannot tell which SIMs this phone has. `list` of `calendar` also gives `deleted`, `eventStatus`, `original_id` and `original_sync_id`: the PC leaves out deleted and cancelled events, a cancelled single occurrence of a repeating one included. A moved or changed single occurrence comes back as an event of its own, since the backup does not say which time of the series it replaces; the series comes back whole, at its usual times.
- Restore never adds anything twice: the PC lists what the phone has, gives each item a key (contacts by name, numbers and emails; calls by number, date and duration; events by title, start, repeat rule, all-day, place, notes and length; SMS by number, date, type and text; MMS by date, box, people, text and the type and name of each attachment) and sends only the rest. Each phone item answers for one saved item, so items truly alike in the backup all come back. So a restore that broke off carries on where it stopped when run again. Keys live in `src/restore/items.rs`.
- `insert` items: contacts as `{"name","rows":[{"mimetype","data1"…}]}`, one raw contact each, in the account it names (`account_type`, `account_name`) and otherwise, as in every restore, in the phone's local account; events into a local calendar "Restored by Phone Backup", each with its `reminders` (`[{"minutes","method"}]`, at most five); MMS as `{"date","msg_box","sub","addresses":[…],"parts":[{"ct","cl","text","file"}]}`. A contact's photo row carries its thumbnail as Base64 in `data15_base64` (at most 32 KB, so a contact still fits one request); a group row carries its group's `group_title`, since group ids differ from phone to phone, and the helper finds or makes that group in the local account. `list` gives the same: photo thumbnails as `data15_base64`, the title of each group the user made, and each event's reminders.
- Binary data (MMS attachments) does not travel in JSON; contact photo thumbnails, a few kilobytes each, are the one exception. The phone writes it under its app-specific folder (`Android/data/<package>/files/out/`) and returns a relative path; the PC fetches it with `adb pull`. Restore mirrors this with `adb push` into `files/in/`.
- File bytes never go through this channel. `adb pull` / `adb push` already stream large files well, so the companion needs no file server of its own.

### 3.4 SMS and MMS restore

Android lets only the default SMS app write messages.

1. `sms_role` reports whether the companion is the default, and names the app that is (`Telephony.Sms.getDefaultSmsPackage`), which the PC remembers.
2. If it is not, the PC opens `MainActivity` with `--ez sms_role true`, which asks: `RoleManager.createRequestRoleIntent(ROLE_SMS)` on Android 10+, `Telephony.Sms.Intents.ACTION_CHANGE_DEFAULT` on 6 to 9. The PC tells the user to confirm on the phone and polls `sms_role` for up to three minutes.
3. Insert in batches (200 items, 20 picture messages; each batch may take up to ten minutes), keeping `date`, `date_sent`, `read` and `type`. Skip messages that already exist (same address, date and body hash), so restoring twice does not duplicate anything.
   A picture message is added with `tr_id` set to `phonebackup-pending` and the mark is cleared once all its people and parts are in. Each `mms` insert first deletes messages still marked, so one left half-made by a stopped phone goes before its whole copy is added, and `list` leaves marked ones out.
4. Ask the user to switch back by opening the system default-apps screen and naming their previous app. Android does not let an app give the role back by itself. This also happens after a Stop, and after the user said yes too late for step 2. If they have not switched back within three minutes, the helper stays installed: removing the messages app leaves some phones with none. Every uninstall, at the end of a job or before the next one, first checks the helper is not the messages app.
5. While the companion is the default, its receiver stores any incoming SMS in the provider so nothing is lost. An incoming MMS in those minutes is not kept.

Known risk: some vendor builds (for example MIUI/HyperOS) block installs over USB unless a developer option is on, and may restrict SMS writes. Handle these when a test phone shows them.

### 3.5 File restore

- `adb push` each file back to its original path, skipping files already present with the same size (the reverse of `needs_copy`).
- Then ask the media store to rescan: `content call --uri content://media --method scan_volume --arg external_primary` on Android 10+; on older phones, have the companion call `MediaScannerConnection.scanFile`.

## 4. Backup folder

The current layout stays; new files are added beside it.

```
<backup folder>/<model>_<id>/
  files/ , sdcard_<name>/     storage mirror (existing)
  apps/<package>/*.apk        apps (existing)
  data/
    contacts.vcf              existing; written from companion data when it is available
    contacts.json             the provider's text fields, for exact restore; photos not yet
    sms.json                  the provider's text fields, for exact restore
    call_log.json             the provider's text fields, for exact restore
    mms/                      new
    calendar.json             the provider's text fields, for exact restore
  checksums.sha256            existing: SHA-256 of every file, checked by Verify backup
  report.txt                  existing
```

- Human formats (`.vcf`, `.ics`) for people; `.json` for exact restore. Restore prefers `.json`.
- `contacts.txt`, `call_log.txt`, `sms.txt` and `calendar.txt` keep the `content query` text form whichever way they were read, so exports and older backups share one reader.
- `content query` also runs on every backup. When it sees more rows than the companion app, the rows the app did not give are added to the app's list with their text fields only, so none is lost and the rest keep every field; the backup says how many were saved that way. If the app gave a row `content query` lacks, `content query`'s list is kept on its own. A phone can hide messages from an ordinary app without an error: recent one-time codes for three hours on current Android, and a shell-written message on an Android 17 emulator. On a phone that refuses `content query`, those hidden messages cannot be detected or saved, so the backup summary and report warn that some may be missing. An empty list from the companion app is never trusted on its own.
- `checksums.sha256` is in `sha256sum` format, so `sha256sum -c` checks a backup without this app.
- `checksums.sha256` never lists a copy about to be replaced: a backup removes its line from the file before the new copy takes its place, so `sha256sum -c` passes even on a backup cut short by a crash or a power cut. A File transfer backup does this once for each folder whose files it replaces.
- While a File transfer backup runs, `renamed.txt.journal` and `card-names.txt.journal` list the names it gives, each line on the drive before a file takes that name. The app reads each list with its journal; the lists are written whole once, when the run ends, and the journals removed.

### 4.1 Optional encryption

- One password per backup. Derive a key with Argon2id and encrypt each file with AES-256-GCM, a random nonce per file, salt and parameters stored in a small `encryption.json` beside `checksums.sha256`.
- Default: encrypt the `data/` folder only. Media is large and usually not secret; encrypting it is an option.
- The password is never stored. The UI warns that a lost password means a lost backup.

## 5. Exports

| Data | Formats |
|---|---|
| Contacts | VCF (existing), CSV |
| Messages | One self-contained HTML file per conversation, CSV |
| Call history | CSV, HTML table |
| Calendar | ICS |

## 6. Phone-to-phone transfer

Back up phone A into a temporary folder, restore to phone B, then delete the temporary folder unless the user keeps it as a backup. A checklist screen shows each data type with its count and size, and lists what cannot move (app data, alarms, settings). No new protocol is needed.

## 7. WhatsApp

Only the user's own files and public formats:

1. Back up `Android/media/com.whatsapp/WhatsApp/` (and `com.whatsapp.w4b` for WhatsApp Business) with `adb pull`. This is a folder copy and can ship early.
2. Later, a read-only chat viewer: if the user enabled WhatsApp's end-to-end encrypted backup, they enter their 64-digit key and the app decrypts `msgstore.db.crypt15` (format documented by the open-source project `wa-crypt-tools`) and renders chats as HTML.
3. Moving WhatsApp between Android phones: copy the folder to the new phone before WhatsApp is first opened, then the user runs WhatsApp's own "restore local backup". The app stays out of WhatsApp's screens and leaves the backup and its key unchanged.
4. Not planned: downgrading WhatsApp or automating taps inside it. Both risk the user's data and break WhatsApp's terms.

## 8. Screens

1. **Device:** connected phones, battery, storage, Android version, companion status (not installed, needs permissions, ready).
2. **Back up:** existing choices plus calendar, and an encrypt option.
3. **Restore:** pick a backup and a phone, pick data types. Guided prompts for on-phone steps.
4. **Transfer:** phone A to phone B.
5. **Export:** pick a backup, a data type and a format.
6. **Backups:** list, size, date, verify, delete.

## 9. Build order

The order of the work after 1.0 is in [plans/README.md](plans/README.md).

## 10. Testing

- Real phones: at least one Samsung, one Xiaomi and one Pixel or near-stock build; at least one on Android 8-9 and one on 13 or later.
- Round trip per data type: back up, clear test data on a spare phone, restore, compare counts and sample fields.
- Restore twice: counts must not double.
- Rust unit tests for parsers and exporters with fixture JSON; instrumented tests in the companion app for provider reads and writes.

## 11. Open questions

- Minimum Android version (proposal: 6.0).
- Publish the companion app on F-Droid as well? That needs reproducible builds.
- Later, a Wi-Fi mode without adb (companion app with QR pairing and TLS)? Larger; not needed now.
