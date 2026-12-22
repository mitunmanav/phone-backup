# Work plan: feature groups

[feature-map.md](../feature-map.md) lists about 290 features found in other phone backup
apps. This page splits what is worth building into groups, each with a plan file here.
A group's code is built on the `dev/X.Y.Z` branch of the release it goes in, or on a
`claude/...` branch the owner then moves that branch onto ([Branches and
releases](../../CONTRIBUTING.md#branches-and-releases)). It ships with that release, once the
group is done and CI passes. A release with a feature group raises the minor version (2.2.0,
2.3.0, ...).

## How the groups were cut

- **One user-visible promise per group.** "Contacts and messages go back on the phone",
  "WhatsApp moves to the new phone". A group can be released on its own and rolled back
  on its own.
- **Shared foundations first.** Groups that add protocol operations to the phone helper
  (`companion/`) or change the backup folder layout come before the groups that use them,
  so those changes happen once.
- **Small steps inside a group.** Each plan ends with numbered steps. Each step is one
  commit that builds, passes `cargo fmt`, `cargo clippy -D warnings` and `cargo test`, and
  leaves the app usable.
- **Respect the Not planned list.** Nothing here overrides the "Not planned" and "Never" lists in
  [README](../../README.md#roadmap). Where a group touches one of those lines it says so.

## Order and dependencies

| # | Group | Depends on | Size |
|---|---|---|---|
| 00 | [Safety fixes](00-safety-fixes.md) | none | Medium |
| 01 | [Personal data restore](01-personal-data-restore.md) | none | Large |
| 02 | [Complete phone move](02-complete-phone-move.md) | 01 | Medium |
| 03 | [Backup history](03-backup-history.md) | none | Medium |
| 04 | [Encryption and archives](04-encryption-and-archives.md) | 03 | Medium |
| 05 | [More data types](05-more-data-types.md) | 01 for restore parts | Medium |
| 06 | [Finer choices and progress](06-finer-choices-and-progress.md) | none (restore parts after 01) | Medium |
| 07 | [WhatsApp](07-whatsapp.md) | none | Medium |
| 08 | [Phone manager: files](08-phone-manager-files.md) | none | Medium |
| 09 | [Phone manager: apps](09-phone-manager-apps.md) | none | Small |
| 10 | [Contacts and messages from the PC](10-contacts-and-messages-from-pc.md) | 01 | Medium |
| 11 | [Read, export and import](11-read-export-import.md) | 03 for search across history | Medium |
| 12 | [Tools](12-tools.md) | none | Small |
| 13 | [iPhone to Android](13-iphone-to-android.md) | 01, 21 | Large |
| 14 | [Trust and install](14-trust-and-install.md) | none | Medium |
| 15 | [Accessibility and languages](15-accessibility-and-languages.md) | none | Medium |
| 16 | [Mac and Linux](16-mac-and-linux.md) | 14 for signing | Large |
| 17 | [Speed](17-speed.md) | none | Large |
| 18 | [Backup screen and waiting](18-backup-screen-and-waiting.md) | none | Medium |
| 19 | [Cloud backup](19-cloud-backup.md) | none | Large |
| 20 | [Your home screen comes back](20-home-screen.md) | none | Large |
| 21 | [iPhone backup to this PC](21-iphone-backup.md) | none | Large |

How to build, test and check the work is in [AGENTS.md](../../AGENTS.md).

## Version plan (22 Dec 2026)

The owner chose iPhone first. The versions after 2.7 now run:

| Version | Group |
|---|---|
| 3.0.0 | 21 iPhone backup to this PC (Windows; Linux as its own job after) |
| 3.1.0 | 13 iPhone to Android |
| 3.2.0 | Find anything, clean up (#124, #125), was 2.8 |
| 3.3.0 | Easy for everyone (#127, #128), was 2.9 |
| 3.4.0 | Contacts and texts from the PC (#123), was 2.10 |

Suggested working order: **00 → 01 → 02 → 03 → 04 → 07 → 05 → 06 → 09 → 08 → 10 → 11 → 12 →
15 → 14 → 13 → 16.** 01 and 02 close the biggest gap against every paid suite. 03 must
settle the folder layout before 04 encrypts it. 07 is the most-asked-for feature after
those. 13 and 16 are the largest and least certain, so they come last.

Groups with no dependency on each other (for example 07, 08, 09, 12, 14, 15) can be worked
in parallel without touching the same files much.

## Not planned, and why

| From the catalog | Why not |
|---|---|
| Scheduled backups | Out of scope for a PC app; would need a resident phone app. A phone you choose can back itself up when plugged in while the app is open (`src/auto/`). |
| App private data | Android blocks it without root. |
| WhatsApp between Android and iPhone | WhatsApp has its own official transfer. |
| Phone-to-phone without a PC | Every phone maker already ships this; ours is a PC app. |
| Live link: notifications, clipboard, calls, remote camera, find phone | A different product (Phone Link, KDE Connect, AirDroid). scrcpy already covers screen control. |
| Deleted-data recovery | Needs root to work and over-promises without it. |
| Screen-lock or FRP removal, fake GPS, password readers | Never: clashes with the trust promise. |
| Media downloader, storage-saver recompression | Legal risk; we keep originals. |
| Reminder pop-ups, accounts, telemetry, ads | Never (README's Not planned list). |
