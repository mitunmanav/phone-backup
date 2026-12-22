<div align="center">

# Phone Backup

**A free, open-source alternative to Wondershare MobileTrans and Dr.Fone.**<br>
Back up, restore and move your Android phone on Windows, and on Linux as a test version. Your backup is a plain folder, and every file in it can be checked.

[**Get it from Microsoft Store**](https://apps.microsoft.com/detail/9P7VJDB8QS36) · [Download the exe](https://phonebackup.oddlybuilt.in/download) · [Linux (test version)](https://github.com/mitunmanav/phone-backup/releases/latest) · [Website](https://phonebackup.oddlybuilt.in) · [Guide](https://phonebackup.oddlybuilt.in/guide) · [FAQ](https://phonebackup.oddlybuilt.in/faq)

[![Latest release](https://img.shields.io/github/v/release/mitunmanav/phone-backup?label=release)](https://github.com/mitunmanav/phone-backup/releases/latest)
[![License: GPL-3.0](https://img.shields.io/github/license/mitunmanav/phone-backup)](LICENSE)

<a href="https://www.producthunt.com/posts/phone-backup">
  <picture>
    <source srcset="https://api.producthunt.com/widgets/embed-image/v1/featured.svg?post_id=1318826&theme=dark" media="(prefers-color-scheme: dark)">
    <img src="https://api.producthunt.com/widgets/embed-image/v1/featured.svg?post_id=1318826&theme=light" width="250" height="54" alt="Phone Backup on Product Hunt">
  </picture>
</a>
<a href="https://apps.microsoft.com/detail/9P7VJDB8QS36?mode=direct">
  <picture>
    <source srcset="https://get.microsoft.com/images/en-us%20light.svg" media="(prefers-color-scheme: dark)">
    <img src="https://get.microsoft.com/images/en-us%20dark.svg" height="54" alt="Get it from Microsoft">
  </picture>
</a>

<picture>
  <source srcset="docs/app-dark.png" media="(prefers-color-scheme: dark)">
  <img src="docs/app-light.png" width="1100" alt="Phone Backup copying a phone to the PC: a small pixel courier carries boxes along the cable from the phone to shelves in the PC, above tiles for each kind of file.">
</picture>

<sub>Backing up a phone. A small courier carries each file along the cable; the tiles below show progress by type.</sub>

</div>

<table>
  <tr>
    <td width="25%" valign="top"><b>Free, no limits</b><br>No trial, no paid tier, no feature held back.</td>
    <td width="25%" valign="top"><b>No account, no cloud</b><br>Your phone goes to your PC and nowhere else.</td>
    <td width="25%" valign="top"><b>Every file checked</b><br>A SHA-256 checksum for each file, so you can prove the backup is intact.</td>
    <td width="25%" valign="top"><b>Open source</b><br>GPL-3.0. Anyone can read what it does.</td>
  </tr>
</table>

<div align="center">

<a href="https://phonebackup.oddlybuilt.in/promo.mp4"><img src="docs/promo.gif" width="800" alt="A short film: Phone Backup copies photos, videos and messages from an Android phone to a folder on the PC, keeps earlier versions and checks every file."></a>

<sub><a href="https://phonebackup.oddlybuilt.in/promo.mp4">Watch it with sound</a> (18 seconds)</sub>

</div>

I wanted to back up my phone without paying a subscription or trusting a cloud I can't see into. Nothing free did all of it, so I built this.

## What it does

- **Back up** photos, videos, files, SD cards and apps, plus contacts, call history, messages and the calendar. Later backups copy only what changed, and keep the copies they replace, so earlier backups are never lost.
- **Restore** files, apps, contacts, call history, calendar and messages to any Android phone. Nothing the phone already has is replaced or added twice. Pick **Version** to restore the backup as it was after any earlier backup.
- **Phone to phone (beta):** copy one phone straight to another, contacts and messages included, after seeing what will change and which accounts to sign in to again.
- **Read (beta) and export** messages, contacts, calls and calendar as spreadsheets, printable pages, `.vcf` and `.ics`.
- **Password:** Lock encrypts a backup with your password (AES-256-GCM, Argon2id), and a recovery key opens it if the password is forgotten. Verify still works without the password.
- **Tools (beta)** to find duplicates, turn HEIC photos into JPG, merge duplicate contacts, free up phone space once files are safely backed up, and save a backup as one `.zip` and open it again.

Beta parts work in our tests but have run on fewer phones. Back up first, and [tell us what breaks](https://github.com/mitunmanav/phone-backup/issues/new?template=bug_report.yml).

Connect over USB or Wi-Fi (scan a QR code). The app shows the steps for your phone's brand.

## How it compares

| | Price | Free Android backup | Opens without the app | Checksum for every file | Open source |
|---|---|---|---|---|---|
| **Phone Backup** | Free | Yes | Yes, a plain folder | Yes, SHA-256 | Yes |
| [MobileTrans](https://mobiletrans.wondershare.com/buy/pricing-for-individuals-windows.html) | $39.99 a year | No, needs a paid license | No, a `.bak` file | Not documented | No |
| [Dr.Fone](https://drfone.wondershare.com/) | $99.95 a year (Full Toolkit) | Not clear from their site | Not documented | Not documented | No |
| [Droid Transfer](https://www.wideanglesoftware.com/droidtransfer/) | $30 | Trial, with limits | Messages, as PDF, HTML, CSV or text | Not documented | No |
| [Syncios Ultimate](https://www.syncios.com/mobile-manager-ultimate/version-compare.html) | $44.95 | Not clear from their site | Not documented | Not documented | No |
| [MyPhoneExplorer](https://www.fjsoft.at/en/) | Free | Yes | Not documented | Not documented | No, freeware |
| [Open Android Backup](https://github.com/mrrfv/open-android-backup) | Free | Yes | Yes, with 7-Zip and the password | Not documented | Yes |

<sub>From each maker's own pages, checked November and December 2026. Sale prices change. "Not documented" means we did not find it on their pages. Others do more in some areas: MobileTrans and Dr.Fone move WhatsApp and iPhone data, MyPhoneExplorer syncs with Outlook, and Open Android Backup also runs on Mac. About 40 apps are compared, feature by feature, in the [feature map](docs/feature-map.md).</sub>

## Get started

1. Get it from the [Microsoft Store](https://apps.microsoft.com/detail/9P7VJDB8QS36). Or [download](https://phonebackup.oddlybuilt.in/download) `PhoneBackup-<version>-windows-x64.exe` and double-click it; nothing to install. If Windows warns that the app is not code-signed, choose **More info**, then **Run anyway**.
2. Plug in your phone, unlock it, and choose **File transfer** in its USB notification.
3. Press **Back up now**.

On Linux (test version), download `phone-backup_<version>_amd64.deb` (Ubuntu, Debian, Linux Mint) or `phone-backup-<version>-1.x86_64.rpm` (Fedora) from the [latest release](https://github.com/mitunmanav/phone-backup/releases/latest) and install it with `sudo apt install ./phone-backup_<version>_amd64.deb` or `sudo dnf install ./phone-backup-<version>-1.x86_64.rpm`. The package adds the USB rule Linux needs to reach a phone, and a menu entry. Linux is a test version: it passes the automatic tests but has not yet been tried on many real computers and phones.

Needs Windows 10 or 11 (64-bit), or Linux (test version) on a 64-bit Intel or AMD computer with Ubuntu 24.04, Linux Mint 22, Debian 13, Fedora 40 or newer, and an Android phone. For apps, contacts and messages, turn on USB debugging; the app shows how. The [guide](https://phonebackup.oddlybuilt.in/guide) covers Wi-Fi, restoring and moving to a new phone.

To check that a download was built by this repository's release workflow, run `gh attestation verify PhoneBackup-<version>-windows-x64.exe --repo mitunmanav/phone-backup` (the same works for the helper APK, the Linux `.deb` and `.rpm`, `SHA256SUMS.txt` and `SHA256SUMS-linux.txt`).

## Privacy

- No account, ads or tracking. Your data is never sent anywhere.
- The app only goes online when you click **Get adb** (downloads it from Google) or **Check for updates** (asks GitHub).
- To read contacts, calls, messages and the calendar, it installs a small open-source helper on the phone and removes it afterwards.
- Backups are plain files unless you give one a password with **Lock**. The password is never saved; only the recovery key can stand in for it.

The full [privacy policy](https://phonebackup.oddlybuilt.in/privacy) covers both the GitHub download and the Microsoft Store version.

## Roadmap

What comes next, version by version. The order can change, and there are no promised dates.

| Version | What it brings | Status | Issues |
|---|---|---|---|
| [![2.1.3](https://img.shields.io/badge/2.1.3-202731)](https://github.com/mitunmanav/phone-backup/milestone/1) | **It works on real phones.** Fixes from testers, starting with backups that stop at Contacts | ![Next](https://img.shields.io/badge/next-2EA043) | [#161](https://github.com/mitunmanav/phone-backup/issues/161) |
| [![2.2](https://img.shields.io/badge/2.2-202731)](https://github.com/mitunmanav/phone-backup/milestone/2) | **Backs up by itself, and proves it works.** Backup when you plug in, test restore, restore preview, size and time estimate, contact photos and groups | ![Built, in testing](https://img.shields.io/badge/built,_in_testing-FF741C) | [#114](https://github.com/mitunmanav/phone-backup/issues/114), [#167](https://github.com/mitunmanav/phone-backup/issues/167), [#168](https://github.com/mitunmanav/phone-backup/issues/168), [#169](https://github.com/mitunmanav/phone-backup/issues/169), [#170](https://github.com/mitunmanav/phone-backup/issues/170) |
| [![2.3](https://img.shields.io/badge/2.3-202731)](https://github.com/mitunmanav/phone-backup/milestone/3) | **Keep your WhatsApp.** Read your chats on the PC with your own key, and move them to a new Android phone | ![Built, in testing](https://img.shields.io/badge/built,_in_testing-FF741C) | [#120](https://github.com/mitunmanav/phone-backup/issues/120) |
| [![2.4](https://img.shields.io/badge/2.4-202731)](https://github.com/mitunmanav/phone-backup/milestone/4) | **Manage your phone from the PC.** Browse and copy files, install and remove apps | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#121](https://github.com/mitunmanav/phone-backup/issues/121), [#122](https://github.com/mitunmanav/phone-backup/issues/122) |
| [![2.5](https://img.shields.io/badge/2.5-202731)](https://github.com/mitunmanav/phone-backup/milestone/5) | **Your own cloud, locked.** An optional second copy in your own Google Drive, OneDrive or Dropbox | ![Built, in testing](https://img.shields.io/badge/built,_in_testing-FF741C) | [#171](https://github.com/mitunmanav/phone-backup/issues/171) |
| [![2.6](https://img.shields.io/badge/2.6-202731)](https://github.com/mitunmanav/phone-backup/milestone/6) | **Feels like your old phone.** Settings, ringtones, wallpaper, blocked numbers, single apps and conversations | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#118](https://github.com/mitunmanav/phone-backup/issues/118), [#119](https://github.com/mitunmanav/phone-backup/issues/119), [#162](https://github.com/mitunmanav/phone-backup/issues/162) |
| [![2.7](https://img.shields.io/badge/2.7-202731)](https://github.com/mitunmanav/phone-backup/milestone/7) | **Find anything, clean up.** Photo gallery, search across backups, PDF, imports, large files | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#124](https://github.com/mitunmanav/phone-backup/issues/124), [#125](https://github.com/mitunmanav/phone-backup/issues/125) |
| [![2.8](https://img.shields.io/badge/2.8-202731)](https://github.com/mitunmanav/phone-backup/milestone/8) | **Easy for everyone.** More languages, screen readers, signed downloads, installer and winget | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#127](https://github.com/mitunmanav/phone-backup/issues/127), [#128](https://github.com/mitunmanav/phone-backup/issues/128) |
| [![2.9](https://img.shields.io/badge/2.9-202731)](https://github.com/mitunmanav/phone-backup/milestone/9) | **Contacts and texts from the PC.** Edit and merge contacts, send messages | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#123](https://github.com/mitunmanav/phone-backup/issues/123) |
| [![3.0](https://img.shields.io/badge/3.0-202731)](https://github.com/mitunmanav/phone-backup/milestone/10) | **iPhone to Android.** Photos, contacts, messages, calls and calendar | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#126](https://github.com/mitunmanav/phone-backup/issues/126) |
| [![After 3.0](https://img.shields.io/badge/After%203.0-202731)](https://github.com/mitunmanav/phone-backup/milestone/11) | Mac version | ![Planned](https://img.shields.io/badge/planned-8A94A0) | [#129](https://github.com/mitunmanav/phone-backup/issues/129) |

<sub>**Built, in testing** means the code exists on a branch but is not in any release yet. Cloud copies will be optional, and only backups with a password are sent unless you change that.</sub>

Want something else? [Ask for a feature](https://github.com/mitunmanav/phone-backup/issues/new/choose). The detailed plans are in [docs/plans](docs/plans/README.md), and how to build, test and check a change is in [AGENTS.md](AGENTS.md).

Not planned: backups at set times, a Phone Backup server or account, app private data (Android blocks it without root), and moving WhatsApp between Android and iPhone (WhatsApp has its own transfer for this). Never: starting with Windows, reminder pop-ups, ads or telemetry. [docs/feature-map.md](docs/feature-map.md) compares Phone Backup with other backup apps, feature by feature.

## Help and contributing

Found a bug or stuck? [Open an issue](https://github.com/mitunmanav/phone-backup/issues). To build from source or send a pull request, see [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately as described in [SECURITY.md](SECURITY.md).

## Branches

`main` is the released app, with a tag for each release. Work for the next version happens on `dev/X.Y.Z` and merges to `main` when it is released, about every two weeks. Details: [Branches and releases](CONTRIBUTING.md#branches-and-releases).

## License

[GPL-3.0-or-later](LICENSE). Use, share and change it freely; shared copies and changed versions must stay under the same license.
