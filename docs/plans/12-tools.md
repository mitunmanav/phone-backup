# 12 Tools

**Branch:** the `dev/X.Y.Z` branch of its release, or a `claude/...` branch · **Depends on:** nothing · **Size:** small

## Why

The Tools page already has duplicates, HEIC to JPG, merge contacts, free up space and the
phone's screen. The catalog (sections O, P, R) shows a few more tools that fit the app's
purpose and its trust rules: erase a phone safely before selling it (Dr.Fone, MobileTrans,
Coolmuster, MobiKin all sell this), find what fills the phone, and make small copies of
photos for sharing. Ringtone makers, video converters and junk cleaners are left out:
they are off-topic or over-promise.

## Features in this group

| Feature (catalog row) | Today | After this group |
|---|---|---|
| Prepare a phone for selling (R: secure data eraser) | — | Guided: a checked backup, accounts off the phone (they lock it after a reset), cards out, then the phone's own factory reset with the path per brand |
| Large file finder (P) | sizes in the picker | Biggest files and folders on the phone, with "back up then delete" |
| Empty and junk folder report (P) | some junk skipped | List of empty folders and app caches in shared storage the user can remove |
| Photo compressor (O) | — | "Make small copies" of chosen photos into `exports/small/` (long side 2048 px, JPEG 85); originals untouched |
| Storage summary (P) | phone report | Used and free by type (photos, videos, apps, other) on the device page |

## What exists now

- `tools.rs`: `duplicates`, `delete_copies`, `heic_to_jpg`, `merge_contacts`,
  `chosen_on_phone`, `match_on_phone`, `delete_from_phone` (checksum-checked),
  `scrcpy_path`.
- `tools_page.rs` UI; `report.rs` `phone_report()`.

## Design

- **Prepare for selling:** a checklist page, not one button. Factory reset is the only
  real wipe on modern encrypted phones; deleting files first is a courtesy. Steps:
  1. A backup of this phone from the last 7 days, verified, or the user says none is needed.
  2. No Google, Samsung or Xiaomi account left (`dumpsys account`, names masked): each locks the
     phone to its owner after a reset.
  3. SIM, eSIM and memory card out. The app cannot see an eSIM that is off, so the user ticks it.
  4. The phone's own reset. No public action opens it (`PRIVACY_SETTINGS` opens Privacy), so the
     app opens Settings and shows the maker's path. The user ticks it once done.
  The page also says what no backup holds: 2-step codes, bank apps, app logins, WhatsApp's
  history. We never send a reset command, sign out of an account or delete anything here.
- **Large files:** reuse `measure()`; top 100 files and top folders by size.
- **Compressor:** `image` crate resize + JPEG encode on a worker thread; keeps EXIF date.

## Steps

1. Storage summary on the device page.
2. Large file finder with back up / delete actions.
3. Empty and junk folder report.
4. Photo compressor.
5. Prepare-for-selling checklist with brand steps.

## Tests

- Unit tests for size ranking, empty-folder detection, resize maths and EXIF date kept.

## Risks and open questions

- Users may expect "erase" to wipe without a reset; the page must say plainly that the
  phone's own reset is the real wipe.

## Not in this group

Deleted-data recovery, junk "boosters", ringtone and video tools (not planned).

## What was built (2.8.0)

- Storage summary, biggest files and folders, empty folders and caches: the Phone page's Space tab
  (`src/manage/space.rs`, `src/app/ui/space_tab.rs`). Only what was listed is deleted. A file moved
  off the phone goes only after its copy's checksum matched. Folders Android makes again are left out
  of the empty ones.
- Small copies (`src/tools/small.rs`): the copy keeps the date and drops the rest of the Exif, so a
  shared photo does not say where it was taken.
- Ready to sell (`src/sell/`, `src/app/ui/sell_page.rs`), also reached from the Phone page and the end
  of a transfer.
