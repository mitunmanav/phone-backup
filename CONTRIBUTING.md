# Contributing

Bug reports and focused improvements are welcome. Open an issue before starting a large change so its scope can be discussed.

The commands, where the checks are and the rules they enforce are in [AGENTS.md](AGENTS.md).

## Development setup

Build and run checks on Windows with the stable Rust toolchain installed through [rustup](https://rustup.rs/).

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

Tests come in five commands, one per level ([TESTING.md](TESTING.md) says what each runs and where each kind of test goes):

```powershell
cargo quick     # unit tests inside src/: seconds, after every change
cargo medium    # quick + scenario tests in tests/it/ with a fake phone and the layout check: before every commit
cargo full      # everything but phone and timing tests, every failure listed: before a release
cargo phone     # the tests that need a phone or emulator you can wipe; set PB_E2E_SERIAL first
cargo speed     # timing runs, in a release build
```

What only a real phone can show is in [docs/PHONE-CHECKLIST.md](docs/PHONE-CHECKLIST.md). To add or remove a feature, follow [docs/ADDING-A-FEATURE.md](docs/ADDING-A-FEATURE.md); `templates/feature/` holds a copy-ready skeleton.

## Code map

| To change | Look in |
|---|---|
| A screen or dialog | `src/app/ui/`, one file per screen; `src/app/ui/shell.rs` for the top bar and page frame |
| Colors, sizes, fonts | `src/app/ui/theme.rs` |
| Shared controls | `src/app/ui/widgets.rs` |
| Starting a job, what it reports | `src/app/jobs.rs` |
| What the window does with a job's messages | `src/app/events.rs` |
| Closing during a job, cleaning up after a crash | `src/app/lifecycle.rs` |
| Settings kept between runs | `src/app/prefs.rs` |
| Test data for screens (`PB_FIXTURE`) | `src/app/fixture.rs` |
| End-of-job sounds | `src/app/sound.rs` |
| The app's words in other languages | `assets/lang/`, one file per language; how they are read and found in `src/app/lang.rs`. `docs/LANGUAGES.md` says how to correct or add one |
| Progress messages, Stop and Pause | `src/job.rs` |
| Sizes, counts and lists in messages | `src/words.rs` |
| Free space, a drive that says it is failing (`src/disk/health.rs`), safe names, the Recycle Bin, safe writes, the Store version and its tools folder | `src/disk/`; the Store version and the tools folder in `src/disk/package.rs`; the lock that keeps two computers out of one backup in `src/disk/lock.rs` |
| Finding adb, phone commands, spotting phones, Wi-Fi pairing, app updates | `src/phone/` (`adb.rs`, `devices.rs`, `wifi.rs`, `setup.rs`), how fast the cable runs in `cable.rs`; the phone list kept up to date from adb's and Windows' news in `track.rs` |
| The one way the library talks to a phone (`Device`, `AdbDevice`) | `src/phone/device.rs` |
| Folders of small files from the phone in one `tar` stream: the phone's `tar` tested, the stream read and split into files | `src/phone/tar.rs`, used by `src/phone/link.rs` |
| Backup over adb | `src/backup/adb.rs`, the phone's file listing in `src/backup/listing.rs`; messages and contacts during a backup in `src/backup/data.rs`; files left out by name or folder in `src/backup/skip.rs` |
| Copying files from the phone whole, file names in the backup, what the backup already holds | `src/backup/pull.rs`, `src/backup/names.rs`, `src/backup/local.rs` |
| The estimate before a backup: what is new since the last one, how long it takes, the room left on the backup drive | `src/estimate/` (`size.rs`, `time.rs`, `room.rs`); its line on the Backup page in `src/app/ui/backup_tab.rs`, speeds learned per phone kept in `src/app/prefs.rs` |
| Backup over MTP | `src/backup/mtp.rs`; its clock-time maths in `src/export/time.rs` |
| Checksums, reports | `src/backup/checksums.rs`, `src/backup/report.rs` |
| Cloud copies: sending a backup to the user's own Google Drive, OneDrive or Dropbox, getting it back | `src/cloud/` |
| Single conversations: the conversations a backup holds, to tick, and keeping only the chosen ones' text and picture messages in a backup or a restore | `src/conversations/`; kept in `src/backup/adb.rs`, matched in `src/restore/personal.rs`, ticked in `src/app/ui/conversations.rs` |
| Restore and phone to phone | `src/restore/` (`files.rs`, `apps.rs`, `personal.rs`, `transfer.rs`) |
| What a backup holds and the phone lacks (no phone needed), temporary plain copies | `src/restore/items.rs`, `src/restore/scratch.rs` |
| Backup on plug-in: whether a chosen phone may back itself up now, and why not | `src/auto/` (`rules.rs`, `look.rs`); hearing the plug-in in `src/app/events.rs`, starting it in `src/app/jobs.rs`, the switch on the Backup page in `src/app/ui/backup_tab.rs`, the chosen phones kept in `src/app/prefs.rs` |
| Test restore: a sample of a backup read back to a temporary folder and checked, never sent to a phone | `src/drill/` (`sample.rs`, `check.rs`) |
| The restore preview: per kind, what the backup holds, what the phone has, what a restore adds | `src/restore/preview.rs`, rows sent by each part's check; its table in `src/app/ui/restore_preview.rs` |
| Saved backups: listing, renaming, deleting, merging | `src/library/mod.rs`, `src/library/manage.rs` |
| Older versions (`history/`, `run.json`), pruning | `src/library/history.rs`, the record read and written as typed data in `src/library/record.rs`; pruning in `src/library/prune.rs`; checking the copies kept in history in `src/library/history_check.rs` |
| Saving and opening a backup as one zip | `src/library/archive.rs`, the look over its entries before opening in `src/library/survey.rs` |
| Passwords: file sealing, `encryption.json`, unlocked keys, recovery key | `src/password/crypt.rs`, `src/password/lock.rs`, `src/password/recovery.rs` |
| Turning a password on or off for files already saved | `src/password/protect.rs` |
| Reading and writing files inside a backup, sealed or plain | `src/store.rs` |
| Exports: contacts, calls, messages, calendar, photos by date | `src/export/` (`calendar.rs`, `format.rs`, `layouts.rs` for the contact tables Google and Outlook import, `pages.rs` for one web page per conversation, `photos.rs`, `read.rs`, `text.rs`, `time.rs`); the one rule for when a photo was taken in `photo_date.rs`; time zones for the calendar in `zone.rs` |
| Photo gallery: a backup's photos and videos by month, and those taken on this day in earlier years | `src/gallery/` (`past.rs`; the dates read before, kept as numbers alone, in `known.rs`) |
| Search over every backup: messages, contacts, calls, calendar and file names, earlier versions too | `src/search/` (`words.rs` for how words and phone numbers match) |
| Import: other apps' texts, calls, contacts, calendars and photos made into a new backup | `src/import/` (`texts.rs` for SMS Backup & Restore over `xml.rs`, `vcard.rs`, `csv.rs` for contact tables, `ics.rs`, `photos.rs` for Google Takeout, `base64.rs`) |
| Tools page work: duplicates, HEIC to JPG, small copies of photos, merging contacts, Free up space | `src/tools/` (`dupes.rs`, `heic.rs`, `small.rs`, `contacts.rs`, `free.rs`) |
| WhatsApp: its own chat backup found on a phone and in a backup, opened with the user's 64-digit key, its chats read and saved as web pages, and the steps to restore it on a new phone | `src/whatsapp/` (`find.rs`, `crypt15.rs`, `db.rs`, `export.rs`, `moving.rs`); its Tools page screen in `src/app/ui/tools_page.rs` and its line on the Backup page in `src/app/ui/backup_tab.rs` |
| Ready to sell: the backup, accounts, SIM and memory card of a phone about to be sold, and where its own reset is | `src/sell/mod.rs`, `src/phone/accounts.rs`; its page, opened from Tools, in `src/app/ui/sell_page.rs` |
| Phone manager: the phone's files listed, copied both ways, renamed, moved and deleted from this computer; what fills the phone, its biggest files, empty folders and caches; its apps listed, installed, removed, turned off and saved | `src/manage/` (`files.rs`, `space.rs`, `apps.rs`); its Phone page, opened from Tools, in `src/app/ui/phone_page.rs` and `src/app/ui/space_tab.rs` |
| Contacts on the live phone: read, added, edited, deleted, joined where one person is there twice, brought in from .vcf and .csv files and saved to them; a copy kept in the phone's backup before each change, to put back | `src/people/` (`read.rs`, `draft.rs` for the editor, `change.rs`, `earlier.rs` for the copies, `twins.rs`, `files.rs`); the rows it needs from the helper in `src/phone/helper.rs`; its tab on the Phone page in `src/app/ui/people_tab.rs` |
| Messages on the live phone: conversations read, a text sent to one person or to several one by one, messages deleted once a copy of each is in the phone's backup, and put back from it | `src/texts/` (`read.rs`, `send.rs`, `delete.rs`, `kept.rs` for the copies); its tab on the Phone page in `src/app/ui/texts_tab.rs` |
| Phone setup: safe settings, dark mode, sounds, default apps, Wi-Fi names and each app's version, installer, install date and permissions, saved beside a backup and put back or listed after a restore; the wallpaper and blocked numbers, which only the helper reaches | `src/setup/` (`read.rs`, `put_back.rs`, `helper_parts.rs`); read in `src/backup/adb.rs`, put back in `src/restore/files.rs` and `src/restore/personal.rs` |
| Home screen layout: where each app, folder and widget sat, read from Launcher3-based home screens, saved beside a backup, fitted to another phone's grid and dock and put back by a step-by-step guide, drawn as one picture per page and those pictures put on the phone after a restore; "Arrange it for me", which moves the icons back by touch over adb, reading the screen with uiautomator | `src/home_screen/` (`read.rs`, `layout.rs`, `fit.rs`, `guide.rs`, `picture.rs`, `put_back.rs`, `screen.rs`, `arrange.rs`, the home screen's own sizes in `profile.rs`); Nova, Lawnchair and Home Up's own backup files in `own_backup.rs`; read in `src/backup/adb.rs`, pictures put on the phone in `src/restore/files.rs`; its Tools page screen in `src/app/ui/home_tool.rs` |
| Android helper app | `companion/`; build with `companion\gradlew.bat -p companion assembleRelease`, design in `docs/android-design.md`. The next `cargo build` embeds that APK; without it the app still builds with a warning, only the helper is missing. `build-helper.ps1` (`build-helper.sh` on Linux) does both steps, and fails rather than build without the helper |
| Starting, reading through and removing the helper | `src/phone/helper.rs`, its line protocol in `src/phone/conn.rs`; the backup's data step in `src/backup/adb.rs` calls it |
| A crate fixed here before its own release has the fix | `vendor/`; see its `README.md` |
| The Microsoft Store package (`.msix`) | `packaging/msix/`; see its `README.md` |
| The Windows installer (`.msi`) and the winget manifests | `packaging/msi/`, `packaging/winget/`; see their `README.md` |
| The website | `docs/` (plain HTML, CSS and JS, no build step; `docs/.vercelignore` decides which files go live). `npm ci --prefix .github/site` then `node .github/site/check.mjs` checks what goes live, links and plain English, `node .github/site/serve.mjs` serves it the way Vercel does; the Site check workflow also runs Lighthouse on every page |

Everything outside `src/app/` is the `phone_backup` library: it needs no window, and each folder's `mod.rs` lists what that part offers the rest. `src/app/` is the window program built on it.

To add a screen: add its file in `src/app/ui/`, a line in `src/app/ui.rs`, and a branch where `src/app/ui/shell.rs` picks the page.

## Fail closed

On a backup with a password, and for any list a backup trusts (checksums, version records,
phone file listings), a file that is missing or cannot be read means "not trusted", never
"empty" or "unsigned", and the user is told. A deleted signature must not be a way round the
check. `check_list` in `src/password/lists.rs` is the example.

## Debugging

- `PB_LOG=1` adds every adb command, with its exit code and time, to `phone-backup-adb.log` in the temp folder. It holds file names and the phone's serial number, so do not share it unredacted.
- `PB_FIXTURE="<screen and options>"` opens a debug build on test data with no phone. The options are listed in `src/app/main.rs`.
- The Screenshots workflow (Actions, Run workflow) uses it to take the app's pictures for the website and the Microsoft Store, in light and dark, and offers them as a download.

## Branches and releases

- `main` holds only released code, each release tagged `vX.Y.Z`. A merge to `main` that changes the app publishes it.
- Work for the next version goes on one branch, `dev/X.Y.Z`: `dev/2.1.3` now, then `dev/2.2.0`. At release it merges to `main` and is deleted.
- Cloud work lands on a temporary `claude/...` branch. The owner moves the `dev` branch onto it, then deletes it.
- Dependabot opens its pull requests from `dependabot/...` branches against the `dev` branch, one grouped request per kind of dependency. Its commits may change only dependency versions; anything else is redone as the owner's commit.
- Any other branch name fails `Check the branch name`.
- Work is planned each week and released every two weeks: whatever is finished and green ships, library updates with it. A patch release in between is only for a security fix that affects users.
- At each release: merge the `dev` branch into `main`, check that Release published it, start the next `dev` branch from `main`, point every `target-branch` in `.github/dependabot.yml` at it, and delete the old one.
- Dependabot security updates open against `main`. Change the pull request's base to the `dev` branch, unless it is that security patch release.

## Pull requests

- Keep each change focused and explain the user-visible behavior it changes.
- Include tests for changed backup, restore, parsing, or device-detection behavior.
- Describe any manual checks, including Windows version and phone connection mode when relevant.
- Call out changes that could affect existing backups or restore behavior.
- Version numbers: every release raises `version` in `Cargo.toml` (and `Cargo.lock`, by running `cargo build`), on the `dev/X.Y.Z` branch, to the X.Y.Z it is named for: the next patch (2.1.0 to 2.1.1) when it holds only fixes, the next minor (2.2.0) with a feature, the next major (3.0.0) for a big change. Release refuses a version that is already out, so pull requests to the `dev` branch leave it as it is.
- Do not include real phone backups, contacts, messages, serial numbers, or unredacted logs in issues or pull requests.
