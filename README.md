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

</div>

<table>
  <tr>
    <td width="25%" valign="top"><b>Free, no limits</b><br>No trial, no paid tier, no feature held back.</td>
    <td width="25%" valign="top"><b>No account with us</b><br>Your phone goes to your PC. To your own Google Drive, OneDrive or Dropbox only if you choose.</td>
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

- **Back up** photos, videos, files, apps, contacts, call history, messages and the calendar, over USB or Wi-Fi. Later backups copy only what changed and keep the earlier copies.
- **Restore** to any Android phone. Nothing the phone already has is replaced or added twice.
- **Phone to phone (beta):** copy one phone straight to another.
- **Read (beta) and export** messages, contacts, calls and calendar, without the phone.
- **Lock** a backup with a password (AES-256), with a recovery key in case you forget it.
- **Tools (beta):** find duplicates, turn HEIC photos into JPG, free up space on the phone.

Beta parts have run on fewer phones. Back up first, and [tell us what breaks](https://github.com/mitunmanav/phone-backup/issues/new?template=bug_report.yml).

## How it compares

| | Price | Free Android backup | Opens without the app | Open source |
|---|---|---|---|---|
| **Phone Backup** | Free | Yes | Yes, a plain folder | Yes |
| MobileTrans | $39.99 a year | No, needs a paid license | No, a `.bak` file | No |
| Dr.Fone | $99.95 a year (Full Toolkit) | Not clear from their site | Not documented | No |
| Swift Backup | Free, with a paid Premium | Yes, on the phone itself | Encrypted backups: no | No |
| Open Android Backup | Free | Yes | Yes, with 7-Zip and the password | Yes |

<sub>From each maker's own pages, checked November and December 2026. Some do more in other areas, such as iPhone transfer or app data on rooted phones. [Compare more apps, feature by feature](docs/feature-map.md#at-a-glance).</sub>

## Get started

1. Get it from the [Microsoft Store](https://apps.microsoft.com/detail/9P7VJDB8QS36). Or [download](https://phonebackup.oddlybuilt.in/download) `PhoneBackup-<version>-windows-x64.exe` and double-click it; nothing to install. If Windows warns that the app is not code-signed, choose **More info**, then **Run anyway**.
2. Plug in your phone, unlock it, and choose **File transfer** in its USB notification.
3. Press **Back up now**.

Needs Windows 10 or 11 (64-bit) and an Android phone. For apps, contacts and messages, turn on USB debugging; the app shows how. The [guide](https://phonebackup.oddlybuilt.in/guide) covers Wi-Fi, restoring and moving to a new phone.

<details>
<summary><b>Linux (test version)</b></summary>

For a 64-bit Intel or AMD computer with Ubuntu 24.04, Linux Mint 22, Debian 13, Fedora 40 or newer. Download the `.deb` (Ubuntu, Debian, Linux Mint) or `.rpm` (Fedora) from the [latest release](https://github.com/mitunmanav/phone-backup/releases/latest) and install it:

```sh
sudo apt install ./phone-backup_<version>_amd64.deb
sudo dnf install ./phone-backup-<version>-1.x86_64.rpm
```

The package adds the USB rule Linux needs to reach a phone, and a menu entry. It passes the automatic tests but has not yet been tried on many real computers and phones.

</details>

<details>
<summary><b>Check a download</b></summary>

To check that a file was built by this repository's release workflow, run this. It works the same for the helper APK, the Linux packages and the checksum files.

```sh
gh attestation verify PhoneBackup-<version>-windows-x64.exe --repo mitunmanav/phone-backup
```

</details>

## Privacy

- No account, ads or tracking. We have no server and never see your data.
- The app goes online only when you click **Get adb** (downloads it from Google), **Check for updates** (asks GitHub), or when you have connected your own cloud and a send or download runs. Then it talks only to that company.
- To read contacts, calls, messages and the calendar, it installs a small open-source helper on the phone and removes it afterwards.

Read the full [privacy policy](https://phonebackup.oddlybuilt.in/privacy).

## Roadmap

| Version | What it brings | Status |
|---|---|---|
| [![2.1.3](https://img.shields.io/badge/2.1.3-202731)](https://github.com/mitunmanav/phone-backup/milestone/1) | **It works on real phones.** Fixes for what testers find in 2.1.2 | ![Next](https://img.shields.io/badge/next-2EA043) |
| [![2.2](https://img.shields.io/badge/2.2-202731)](https://github.com/mitunmanav/phone-backup/milestone/2) | **Backs up by itself, and proves it works.** Backup when you plug in, test restore, restore preview, size and time estimate, contact photos and groups | ![Built, in testing](https://img.shields.io/badge/built,_in_testing-FF741C) |
| [![2.3](https://img.shields.io/badge/2.3-202731)](https://github.com/mitunmanav/phone-backup/milestone/3) | **Keep your WhatsApp.** Read your chats on the PC with your own key, and move them to a new Android phone | ![Built, in testing](https://img.shields.io/badge/built,_in_testing-FF741C) |

[**See the full roadmap**](docs/ROADMAP.md), up to iPhone to Android in 3.0, and what is not planned.

## Help and contributing

Found a bug or stuck? [Open an issue](https://github.com/mitunmanav/phone-backup/issues). To build from source or send a pull request, see [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately as described in [SECURITY.md](SECURITY.md).

## License

[GPL-3.0-or-later](LICENSE). Use, share and change it freely; shared copies and changed versions must stay under the same license.
