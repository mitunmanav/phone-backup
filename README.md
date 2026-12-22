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
    <td width="25%" valign="top"><b>No account with us</b><br>Your phone goes to your PC. To your own Google Drive, OneDrive or Dropbox only if you choose.</td>
    <td width="25%" valign="top"><b>Every file checked</b><br>A SHA-256 checksum for each file, so you can prove the backup is intact.</td>
    <td width="25%" valign="top"><b>Open source</b><br>GPL-3.0. Anyone can read what it does.</td>
  </tr>
</table>

I wanted to back up my phone without paying a subscription or trusting a cloud I can't see into. Nothing free did all of it, so I built this.

## What it does

- **Back up** photos, videos, files, SD cards and apps, plus contacts, call history, messages and the calendar. Later backups copy only what changed, and keep the copies they replace, so earlier backups are never lost.
- **Restore** files, apps, contacts, call history, calendar and messages to any Android phone. Nothing the phone already has is replaced or added twice. Pick **Version** to restore the backup as it was after any earlier backup.
- **Phone to phone (beta):** copy one phone straight to another, contacts and messages included, after seeing what will change and which accounts to sign in to again.
- **Read (beta) and export** messages, contacts, calls and calendar as spreadsheets, printable pages, `.vcf` and `.ics`.
- **Password:** Lock encrypts a backup with your password (AES-256-GCM, Argon2id), and a recovery key opens it if the password is forgotten. Verify still works without the password.
- **iPhone (3.0, Windows):** back up an iPhone's photos, contacts, messages, calendar, notes and voice memos through Apple's free Apple Devices app, with call history when you give the iPhone a backup password, or open a backup the Apple Devices app or iTunes made.
- **Tools (beta)** to find duplicates, turn HEIC photos into JPG, merge duplicate contacts, free up phone space once files are safely backed up, and save a backup as one `.zip` and open it again.

Beta parts work in our tests but have run on fewer phones. Back up first, and [tell us what breaks](https://github.com/mitunmanav/phone-backup/issues/new?template=bug_report.yml).

Connect over USB or Wi-Fi (scan a QR code). The app shows the steps for your phone's brand.

## How it compares

| | Phone Backup | MobileTrans | Dr.Fone |
|---|---|---|---|
| Price | Free | $39.99 a year | $99.95 a year (Full Toolkit) |
| Back up an Android phone for free | Yes | No, needs a paid license | Not clear from their site |
| Open the backup without the app | Yes, it's a plain folder | No, a `.bak` file | Not documented |
| Checksum for every file | Yes, SHA-256 | Not documented | Not documented |
| Open source | Yes | No | No |

<sub>Prices and limits from Wondershare's own pages for Windows, checked November 2026. More apps and features are compared in the [feature map](docs/feature-map.md). MobileTrans and Dr.Fone do more in some areas, such as moving between iPhone and Android, and WhatsApp transfer.</sub>

## Get started

1. Get it from the [Microsoft Store](https://apps.microsoft.com/detail/9P7VJDB8QS36). Or [download](https://phonebackup.oddlybuilt.in/download) `PhoneBackup-<version>-windows-x64.exe` and double-click it; nothing to install. If Windows warns that the app is not code-signed, choose **More info**, then **Run anyway**.
2. Plug in your phone, unlock it, and choose **File transfer** in its USB notification.
3. Press **Back up now**.

On Linux (test version), download `phone-backup_<version>_amd64.deb` (Ubuntu, Debian, Linux Mint) or `phone-backup-<version>-1.x86_64.rpm` (Fedora) from the [latest release](https://github.com/mitunmanav/phone-backup/releases/latest) and install it with `sudo apt install ./phone-backup_<version>_amd64.deb` or `sudo dnf install ./phone-backup-<version>-1.x86_64.rpm`. The package adds the USB rule Linux needs to reach a phone, and a menu entry. Linux is a test version: it passes the automatic tests but has not yet been tried on many real computers and phones.

Needs Windows 10 or 11 (64-bit), or Linux (test version) on a 64-bit Intel or AMD computer with Ubuntu 24.04, Linux Mint 22, Debian 13, Fedora 40 or newer, and an Android phone. For apps, contacts and messages, turn on USB debugging; the app shows how. The [guide](https://phonebackup.oddlybuilt.in/guide) covers Wi-Fi, restoring and moving to a new phone.

To check that a download was built by this repository's release workflow, run `gh attestation verify PhoneBackup-<version>-windows-x64.exe --repo mitunmanav/phone-backup` (the same works for the helper APK, the Linux `.deb` and `.rpm`, `SHA256SUMS.txt` and `SHA256SUMS-linux.txt`).

## Privacy

- No account, ads or tracking. We have no server and never see your data.
- The app goes online only when you click **Get adb** (downloads it from Google), **Check for updates** (asks GitHub), or when you have connected your own cloud and a send or download runs. Then it talks only to that company.
- To read contacts, calls, messages and the calendar, it installs a small open-source helper on the phone and removes it afterwards.
- Backups are plain files unless you give one a password with **Lock**. The password is never saved; only the recovery key can stand in for it.

The full [privacy policy](https://phonebackup.oddlybuilt.in/privacy) covers both the GitHub download and the Microsoft Store version.

## Roadmap

Work after 1.0 is split into small groups. The plan for every group is in [docs/plans](docs/plans/README.md). How to build, test and check a change is in [AGENTS.md](AGENTS.md).

Not planned: scheduled backups, app private data (Android blocks it without root), moving WhatsApp between Android and iPhone (WhatsApp has its own transfer for this), and anything that needs an account with us. Never: starting with Windows, reminder pop-ups, ads or telemetry. [docs/feature-map.md](docs/feature-map.md) compares Phone Backup with other backup apps, feature by feature.

## Help and contributing

Found a bug or stuck? [Open an issue](https://github.com/mitunmanav/phone-backup/issues). To build from source or send a pull request, see [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately as described in [SECURITY.md](SECURITY.md).

## Branches

`main` is the released app, with a tag for each release. Work for the next version happens on `dev/X.Y.Z` (now `dev/2.1.1`) and merges to `main` when it is released, about every two weeks. Details: [Branches and releases](CONTRIBUTING.md#branches-and-releases).

## License

[GPL-3.0-or-later](LICENSE). Use, share and change it freely; shared copies and changed versions must stay under the same license.
