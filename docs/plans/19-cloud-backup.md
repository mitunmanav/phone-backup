# 19 Cloud backup

**Release:** its own, when the owner decides · **Branch:** a `claude/...` branch from
`dev/2.1.2` · **Depends on:** nothing · **Size:** large · **Windows only** (Linux is its own job)

## What the user gets

- **Settings > Cloud** connects their own Google Drive, OneDrive or Dropbox, after a "Before
  you connect" card with the limits: upload speed, free space, the PC staying on, data plans,
  what the company can see, the company's terms, and that getting a backup back means a
  download. The app sees only its own folder there.
- Each new backup can be sent there automatically; any backup can be sent from Restore. Only
  what changed goes up, and a copy the phone replaced moves to the cloud's older versions.
- **Lock** (on by default): only backups with a password are sent, so the company cannot open
  what is inside.
- Restore lists the backups in each cloud: **Download to this PC**, **Check in cloud** (the
  company's fingerprints, nothing downloaded) and **Check by downloading**.
- **Straight to cloud (beta):** with "Keep a copy on this PC" off, photos and files leave the PC
  once every connected cloud holds the same copy. The backup folder keeps a list of them
  (`cloud-held.txt`), so the next backup copies only what is new.

## Never losing a file

- No server of ours: the app talks only to the company.
- Each file goes up whole or not at all: a replacement is sent beside the old one and swapped
  in only once its fingerprint matches.
- Nothing in the cloud is deleted except older versions the cleanup rule removed on the PC, and
  those go to the company's bin.
- A record the app cannot trust, or a PC backup that lost most of its files, stops all moves and
  trashing in the cloud.
- A file leaves the PC (straight to cloud) only when every cloud's signed record and the
  company's own fingerprint today both match the bytes on the PC.

## Code

`src/cloud/` (see its `mod.rs`): one `Remote` per company, the sign-in, the plan of what to send,
the send, the download and check, the straight-to-cloud release. `src/library/held.rs` holds the
list of files kept only in the cloud. The window's part is `src/app/ui/cloud.rs`.

The app's IDs with each company come from the release workflow's secrets; see
[CLOUD-DEV.md](../CLOUD-DEV.md).

## Hand checks

Steps 174 to 185 in [PHONE-CHECKLIST.md](../PHONE-CHECKLIST.md).
