# 21. iPhone backup to this PC (3.0.0)

**Branch:** `claude/dev-3.0-iphone-backup-windows`, then `claude/dev-3.0-iphone-backup-linux`
as its own job · **Release branch:** `dev/3.0.0` · **Depends on:** nothing · **Size:** large ·
**Issue:** #126 (iPhone), split: this group is the iPhone to PC half; iPhone to Android is
[13](13-iphone-to-android.md), next (3.1.0).

The one user-visible promise: plug in an iPhone, press Back up, and its photos, videos,
contacts, texts and iMessages, call history, calendar, notes and voice memos are on this PC,
readable in the app like an Android backup, with nothing sent anywhere.

## What an iPhone allows a PC

| Part | Possible? | How |
|---|---|---|
| See the iPhone, its name and iOS version | Yes, once Apple's service is on the PC | `usbmuxd` (on Windows, Apple Mobile Device Service on `127.0.0.1:27015`, installed by the Apple Devices app or iTunes; on Linux the `usbmuxd` package), then `lockdownd` |
| Trust | The user taps Trust and types the iPhone passcode | The pairing record is made by Apple Devices / iTunes the first time and kept by Apple's service; this app reads it from the service and makes none of its own (no RSA or certificate code here) |
| A full Apple backup (the one Apple Devices makes) | Yes | `com.apple.mobilebackup2` over the paired, TLS lockdown session. The phone sends files; the PC stores them in Apple's layout: `Info.plist`, `Manifest.plist`, `Status.plist`, `Manifest.db`, files under `<xx>/<sha1>`. Later backups send only what changed |
| Photos and videos | Yes | `com.apple.afc` reads `/DCIM` straight from the phone: originals as stored (HEIC, JPG, MOV, PNG), Live Photos as their picture and video |
| Contacts, texts and iMessages, calendar, notes, voice memos | Yes, from the Apple backup | SQLite files inside it: `AddressBook.sqlitedb`, `sms.db` with `Attachments/`, `Calendar.sqlitedb`, `NoteStore.sqlite`, `Recordings/` |
| Call history | Only in an encrypted Apple backup | Apple: an encrypted backup adds saved passwords, Wi-Fi settings, website history, Health data and call history ([support.apple.com/108353](https://support.apple.com/en-gb/108353)) |
| Messages kept in iCloud ("Messages in iCloud" on) | No | Apple leaves data already in iCloud out of a computer backup: iCloud Photos, iMessages, SMS and MMS ([support.apple.com/kb/HT4946](https://support.apple.com/kb/HT4946)). The app finds none and says how to get them on the phone first |
| Photos kept only in iCloud ("Optimise iPhone Storage") | Only the small copies the phone holds | Same reason; the app says to turn on "Download and Keep Originals" first |
| Saved passwords, Wi-Fi passwords, Health | In an encrypted backup, but never read | Privacy line: the converter never opens the keychain or Health files |
| App data (games, banking, WhatsApp) | Inside Apple's backup, kept as Apple stores it | Read later only where planned (WhatsApp chats, a later step) |
| Apps themselves | No | Apple removed app copying from backups |

## The design

The iPhone backup is a backup folder like any other, so every existing feature works on it:
the Read page, search, exports, verify, test restore, history, password lock and cloud copies.

```text
<backup folder>/iPhone_<name>_<udid first 8>/
  iphone-id.txt                  the iPhone's UDID: names the phone this folder holds
  apple/<udid>/                  Apple's own backup, exactly as Apple stores it (see "apple/")
  files/DCIM/100APPLE/IMG_0001.HEIC ...   photos and videos, copied straight from the phone
  files/Voice memos/...          voice memos as audio files
  files/Notes/<title>.txt        each note as plain text
  data/contacts.txt  contacts.vcf
  data/sms.txt  mms.txt  mms/    texts; group chats and attachments as picture messages
  data/call_log.txt              calls (encrypted Apple backups only)
  data/calendar.txt              the calendars on the phone
  checksums, report, history/    as every backup
```

`data/*.txt` are written in the very form the Android backup saves (`content query` rows with
the helper's keys), so the Read page, exports, single conversations and, in 3.1, the restore
to Android read them with the code they already have.

### Two feature folders

- `src/apple_backup/` (no phone needed): an Apple backup folder opened and turned into this
  app's forms. Used by the iPhone backup, by "Open an Apple Devices or iTunes backup" and by
  3.1.
  - `info.rs`: `Info.plist`, `Manifest.plist`, `Status.plist`: name, model, iOS, date,
    encrypted or not; the backups in Apple's own folders (`%APPDATA%\Apple Computer\MobileSync\Backup`,
    `%USERPROFILE%\Apple\MobileSync\Backup`).
  - `manifest.rs`: `Manifest.db`, the map from (domain, path) to the stored file; files read
    whole into memory, never written plain anywhere.
  - `keybag.rs`, `decrypt.rs`: encrypted backups. The backup password gives the passcode key
    (PBKDF2-SHA256 with `DPSL`/`DPIC`, then PBKDF2-SHA1 with `SALT`/`ITER`), which unwraps the
    class keys (AES key wrap, RFC 3394); the manifest key opens `Manifest.db` (AES-256-CBC);
    each file's own wrapped key, kept in `Manifest.db`, opens that file. A wrong password is
    said as wrong, never as damage. The password is never saved.
  - `contacts.rs`: `ABPerson`, `ABMultiValue` (phones, emails, addresses, URLs, dates),
    `ABMultiValueLabel`, photos from `AddressBookImages.sqlitedb`: `contacts.txt` rows for the
    Read page and a full `contacts.vcf`.
  - `messages.rs`: `message`, `handle`, `chat`, the join tables and `attachment`. Dates in
    seconds or nanoseconds since 2001. Text from `text`, or, on newer iOS where `text` is
    empty, from the `attributedBody` archive. One-to-one texts without attachments go in
    `sms.txt`; group chats and messages with attachments go in `mms.txt` with their files in
    `mms/`. Reactions ("Liked …") stay as their text; edited and unsent messages keep what is
    left.
  - `calls.rs`: `ZCALLRECORD`: number, date, length, incoming, outgoing or missed;
    FaceTime noted as such.
  - `calendar.rs`: `CalendarItem`, `Location`, `Recurrence`: title, start, end, all day,
    place, notes, a repeat rule written the way Android saves it.
  - `notes.rs`: `ZICCLOUDSYNCINGOBJECT` and `ZICNOTEDATA` (gzip, then a protobuf whose note
    text is read; formatting and drawings left out, said in the report). Locked notes are
    skipped and counted.
  - `media.rs`: voice memos from the backup.
- `src/iphone/`: the live iPhone.
  - `link.rs`: the `Iphone` trait, the only way the rest of the app talks to an iPhone (like
    `phone::Device`): details, trust state, the Apple backup, the photo list, reading one
    photo. A fake iPhone backs the tests.
  - `usb.rs`: the real one, through the `idevice` crate (MIT): Apple's service, the pairing
    record it keeps, lockdown values, `mobilebackup2`, `afc`. Its async calls run on a small
    runtime on the job's own thread; the window never waits on them.
  - `sink.rs`: where `mobilebackup2` writes: every write, move and delete it asks for goes
    through `src/disk` (staged writes, patient renames), inside `apple/` only; any path that
    leaves it is refused.
  - `backup.rs`: the run: folder, lock, history record, Apple backup, photos, conversion,
    checksums, report.
  - `state.rs`: what the Backup page says: Apple's service missing, no iPhone, locked, not
    trusted yet, ready.

### `apple/`

Apple's backup changes in place on each run (`Manifest.db` is rewritten, files are moved and
removed by the phone), and Apple already versions it, so `apple/` is kept the way the phone
asks: it is not copied into `history/`, not listed in this app's checksums and not sealed by
the password lock. Verify skips it for now; checking it against Apple's own lists (every file
`Manifest.db` names is there, of the size it gives) is left for later. What a person reads (photos, `data/`, notes) is listed and versioned as in every
backup.

A backup with a password must never hold plain personal data. So when the backup folder has a
password, `apple/` is kept only if the iPhone's own backup password is on, and Apple's
encryption protects it. If it is off, the backup of contacts and messages is refused with the
way out: turn on "Include call history", which sets the iPhone's backup password. Photos alone
still back up. The other way round, giving a password to a backup folder whose `apple/` is not
encrypted is refused with the same way out. (A first draft ran the conversion from a temporary
copy instead; it was dropped as it would make every backup a full one.)

### Space

An Apple backup holds the photos too, unless iCloud Photos is on. Photos then sit twice on the
PC: once in `apple/`, once in `files/DCIM` where they can be opened. A later version may say
so in an estimate line and share one copy.

### The Backup page

An iPhone appears at the top of the page with its name. When Apple's service is missing the
page says the Apple Devices app is needed, with a button "Get the Apple Devices app" that opens
Apple's own download page (support.apple.com/118290), which links to the Microsoft Store. When
the phone is locked: "Unlock the iPhone". When it is not trusted yet: "Unlock the iPhone. If it
asks whether to trust this computer, tap Trust and type its passcode. If it does not ask, open
the Apple Devices app once with the iPhone plugged in." The page asks again every few seconds
while an iPhone is plugged in, so it changes without unplugging. When ready: two ticks
(Photos and videos; Contacts, messages, calendar, notes and voice memos), a box for the
iPhone's backup password if it already has one, and the switch "Include call history", which
shows two boxes for a new backup password. Back up now stays off until the two match. With an
Android phone plugged in too, the Android phone is backed up first, then the iPhone. Progress, Stop and the
finished summary work as for Android. An iPhone backup appears on the Restore page and the Read
page like any backup; restoring onto an iPhone is not offered (later version).

The iPhone is also kept out of the File transfer (MTP) list, so it is never offered as an
Android phone.

## Steps

Each step one commit that builds, passes `cargo fmt`, `cargo clippy -D warnings` and
`cargo medium`, and leaves the app usable.

1. This plan, plan 13 pointing at it, and the order table.
2. `src/apple_backup/` with `info.rs` and `manifest.rs`: list and open plain Apple backups;
   test backups made by the tests (no real data in the repo).
3. Encrypted backups: keybag, password, class keys, `Manifest.db` and file decryption; tests
   against a backup the tests encrypt themselves with the same steps Apple documents.
4. Contacts.
5. Messages and attachments.
6. Calls and calendar.
7. Notes and voice memos.
8. Turning a whole Apple backup into a backup folder: the `data/` files, notes and voice memos
   written through the history record and the password seal; its report lines.
9. `src/iphone/` with the `Iphone` trait and a fake iPhone; `state.rs`.
10. `sink.rs`: Apple's backup written through `src/disk`, paths kept inside `apple/`.
11. `usb.rs`: Apple's service, pairing record, lockdown values, `mobilebackup2`, `afc`.
12. `backup.rs`: the whole run on the fake iPhone; photos copied and skipped when unchanged.
13. The phone list: iPhones found and kept out of the MTP list.
14. The Backup page: iPhone states, the call history switch, Back up, progress, Stop.
15. Verify, test restore and the Read page on an iPhone backup; "Open an iPhone backup…" on
    Tools, One file, for a backup the Apple Devices app or iTunes made (asks its password when
    encrypted).
16. Docs: guide, FAQ, privacy page, README, phone checklist steps for a real iPhone.

## Tests

- Unit tests per file with Apple files the tests build: SQLite databases with Apple's tables,
  property lists, an encrypted backup made by the tests.
- `tests/it/iphone.rs` and `tests/it/apple_backup.rs`: a whole backup from the fake iPhone into
  a real folder; a second run that copies only what changed; a backup with a password; Stop
  half way; a phone that goes away.
- A real iPhone cannot be attached to CI. What only a real iPhone shows is in
  `docs/PHONE-CHECKLIST.md`, marked `[manual]`.

## Risks and open questions

- `idevice` is young and changes between versions: the version is pinned exactly and hidden
  behind `Iphone`, so another library (libimobiledevice, LGPL-2.1) can replace it without
  touching the rest.
- Apple changes its database tables with iOS versions: newer columns are read when present,
  missing ones leave their field empty, and the report says what could not be read. Tested
  shapes: iOS 16 to 18.
- The Apple Devices app or iTunes must be installed. The app never bundles Apple's driver.
- A forgotten iPhone backup password cannot be got round; the app says so and never guesses.
- The pairing record is Apple's: if Apple Devices was never opened and the phone never asked to
  trust this PC, the user opens Apple Devices once.

## What was built (22 Dec 2026)

All 16 steps, in three commits on `claude/dev-3.0-iphone-backup-windows`, plus the docs. Left
for later, as said above: Verify checking `apple/` against Apple's lists, and an estimate line
for an iPhone. A real iPhone has not been tried: the checklist steps 205 to 216 are for that.

## Not in this group

iPhone to Android (13, 3.1.0), restoring onto an iPhone, WhatsApp iPhone chats (a later
step), Safari bookmarks, iCloud downloads (needs an Apple sign-in: never), Mac (16).
