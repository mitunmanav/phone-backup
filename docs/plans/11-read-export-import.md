# 11 Read, export and import

**Branch:** the `dev/X.Y.Z` branch of its release, or a `claude/...` branch · **Depends on:** 03 for search across versions · **Size:** medium

## Why

Phone Backup already reads messages, contacts, calls and calendar in the app and exports
CSV, HTML, text, vCard and `.ics`, which is more than MobileTrans does. The gaps are
smaller but visible: Dr.Fone, AnyDroid, Syncios and Google Photos let you browse photos in
the app; nobody searches across backups well; and no tool imports other apps' exports so
a user who used SMS Backup & Restore or Google Takeout can bring that history in. The 1.0 plan
listed "a photo gallery", "search across backups" and "importing public export formats" as
ideas.

## Features in this group

| Feature (catalog rows F, K) | Today | After this group |
|---|---|---|
| One HTML page per conversation | one messages page | Index page plus one page per conversation (android-design.md section 5) |
| Export messages to PDF | print the HTML page | "Save as PDF" through the system browser's print, with a print stylesheet; no PDF library |
| Photo gallery view of a backup | open folder in Explorer | Grid by month, thumbnails cached, open full size, show in folder |
| Search across backups | search within one backup's messages | One search box over all backups (and versions from 03): messages, contacts, call numbers, file names |
| Import SMS Backup & Restore XML | — | Convert `sms-*.xml` and `calls-*.xml` into a backup's `data/` so read, export and 01's restore work |
| Import Google Takeout | — | Contacts (`.vcf`), Calendar (`.ics`), Google Photos (folders + JSON sidecar dates) into a backup |
| Import any vCard or `.ics` | — | Same path as Takeout |

## What exists now

- `export.rs`: `export()`, `book()`, threads (`Thread`, `Said`), CSV, HTML (`page`,
  `table`), `messages_txt`, `ics`, `sort_photos()`.
- `read_page.rs`: tabs for messages, contacts, calls, calendar with search in messages.
- `tools.rs` `heic_to_jpg()` reads EXIF.

## Design

- **Per-conversation HTML:** `exports/messages/index.html` + `<name>-<number>.html`,
  pictures copied beside them; same escaping rules as today (tests exist for nasty input).
- **Print stylesheet:** `@media print` rules in `page()`; "Save as PDF" opens the page in
  the default browser with a hint.
- **Gallery:** new tab on the read page; scans `files/DCIM`, `Pictures`, WhatsApp media;
  thumbnails made on a worker thread with the `image` crate (already used for HEIC→JPG)
  into a cache under the temp folder; dates from EXIF, falling back to file time.
- **Search index:** built lazily per backup into memory (messages, contacts, numbers, file
  names); for history versions (03), index `run.json` and older `data/` files. No index
  files written into backups.
- **Importers** (`src/import.rs`): each produces the helper JSON shape (`sms.json`, etc.)
  plus the `.txt` form, written into a chosen or new backup folder, marked
  `"imported_from"` in `run.json`/report.

## Steps

1. Per-conversation HTML export and print stylesheet; tests extend existing export tests.
2. Gallery tab with thumbnail cache and month grouping.
3. Search across one backup (contacts, calls, files), then across all backups.
4. Search across versions once 03 lands.
5. SMS Backup & Restore XML importer (SMS, MMS with base64 parts, calls); tests on a
   synthetic file.
6. vCard and `.ics` importer; Google Takeout folder detection (Contacts, Calendar,
   Google Photos with `*.json` sidecars for dates).
7. Docs.

## Tests

- Unit tests for importers with synthetic files; HTML escaping; gallery date fallback.

## Risks and open questions

- SMS Backup & Restore files can be hundreds of MB; stream-parse XML (`quick-xml`).
- Takeout Photos JSON names are truncated at 46 characters; match by prefix, test it.

## Not in this group

iPhone backups (13), WhatsApp chats (07).

## What was built (2.8.0)

- One page per conversation and a list of them in `exports/messages/`, with a button that prints
  a page or saves it as PDF (`src/export/pages.rs`).
- One rule for the day a photo was taken: its Exif, then its file name, then its file time
  (`src/export/photo_date.rs`). The export, the gallery and small copies all follow it.
- The gallery is a page of its own (`src/gallery/`, `src/app/ui/photos_page.rs`), by month, with
  On this day. Screenshots and videos are left out of On this day; photos of 29 February show on
  the 28th in other years. The dates found are kept in the app's own folder as numbers without
  names, and only in memory for a backup with a password.
- A photo a password protects opens in the window (`src/app/ui/viewer.rs`). An unprotected copy is
  written only when the user asks for one.
- Search reads every backup and the versions it keeps each time (`src/search/`). It keeps no
  index, and names the backups it could not open.
- Import (`src/import/`) always makes a new backup. A Takeout is unpacked by the user first.
