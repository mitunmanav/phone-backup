# 20. Your home screen comes back (2.7.0, issue #162)

The one user-visible promise: after moving to a new phone, the old home screen comes back,
page by page, the way Samsung's Smart Switch does it, on any brand it can be read from.

## What Android allows without root

| Part | Possible? | How |
|---|---|---|
| Read where each app, folder and widget sits | Yes on home screens built on Google's Launcher3 (Pixel, Nothing, Motorola and others); not on One UI Home and other brands' own home screens, as far as known | `dumpsys activity provider <home app>` prints the home screen's data model (`LauncherProvider.dump`, `BgDataModel.dump`), with each item's container, page, cell, span, rank, app and title; the grid comes from `dumpsys activity <home app>` (`inv.numRows`, `inv.numColumns`) |
| Write it back in one go | No | Launcher3's `IMPORT_LAYOUT_XML` (Android 16, [home screen data](https://source.android.com/docs/core/display/home-screen-data)) and its older provider both need a signature-or-system permission (`ACCESS_LAUNCHER_DATA`, `READ_SETTINGS`/`WRITE_SETTINGS`); the shell user does not hold it. `adb backup` of the home screen app is blocked for apps aimed at Android 12 and later. Smart Switch can, as a Samsung system app, and only onto Galaxy phones |
| Put it back by touch | Yes, beta, where reading works | `input motionevent` long press and drag, `uiautomator dump` to see where icons are, the layout read again after each move |
| Apps with their own backup file | The user restores it in the app | Nova (`.novabackup`), Lawnchair (`.lawnchairbackup`), Samsung's Home Up (`.exml` in `.AutoBackup`) |

Folder contents on Launcher3: the printed container of an icon inside a folder names no folder
on Android 14 and later, so with two or more folders the icons are saved as "in a folder"
and the guide lists them; with one folder, or on older Android, each icon's folder is known.

## What was built

- `src/home_screen/read.rs`, `layout.rs`: the read during a backup, kept in
  `data/home-screen.json`.
- `fit.rs`: the layout fitted to another phone's grid and dock; nothing lost, no two in one cell.
- `guide.rs`: the step-by-step guide, ticked against the phone's home screen.
- `picture.rs`, `put_back.rs`: one picture per page, put in the phone's Pictures folder after a
  restore and saved from the Tools page.
- `screen.rs`, `arrange.rs`: "Arrange it for me (beta)": moves icons by touch, makes and names
  folders, moves what is in the way to the end, never removes or uninstalls anything, leaves
  widgets to the user, stops when anything but the home screen shows; keeps the layout it
  found, to put back. A held icon shrinks Launcher3's pages under its Remove bar, so each drop
  goes where the shrunk page shows the cell, from the home screen's own sizes (`profile.rs`);
  a page turns once the finger rests over the next page's edge; a move that misses is tried
  again, three times at most.
- Pixel Launcher shares no data store and prints each item's place only as a name and a
  number, so the read asks its screen for its own list of pages (`dumpsys activity <app>
  --all`). On the Android 14 emulator the read and the arranging test pass: an icon moved to a
  new page, two dock icons put in a new folder there and the folder named, then all put back.
- `own_backup.rs`: the third-party apps' own backup files, noted and named after a restore.
- The Tools page's Home screen tool (`src/app/ui/home_tool.rs`).

## Checks

Unit tests per file, a property test for fitting (nothing lost, no overlap) and one for the
arranging's moves (every app lands, nothing is lost), scenario tests in
`tests/it/home_screen.rs`, emulator tests in `cargo phone`, and steps 195 to 204 of
`docs/PHONE-CHECKLIST.md` for real phones, step 204 on Linux.
