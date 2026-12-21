# Linux packages

- `70-phone-backup.rules`: the udev rule that lets the person signed in at the computer use
  USB debugging on any Android phone, so adb can reach it. The packages install it in
  `/usr/lib/udev/rules.d/`. Without it adb lists a phone as "no permissions", and the app shows
  this one command, which adds the rule by hand, to run in a terminal:

  ```
  echo 'SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ENV{ID_USB_INTERFACES}=="*:ff4201:*", TAG+="uaccess"' | sudo tee /etc/udev/rules.d/70-phone-backup.rules > /dev/null && sudo udevadm control --reload-rules
  ```

  then unplug the phone and plug it in again. With the rule in place the phone is still refused
  to anyone not signed in at the computer itself, such as over remote desktop or ssh.
- `in.oddlybuilt.phonebackup.desktop`: the app menu entry. Its name, the icon's name and the
  window's app id (`APP_ID` in `src/app/lifecycle.rs`) are the same, so the dock shows the app's
  own icon for its window. The packages install it in `/usr/share/applications/`.
- `in.oddlybuilt.phonebackup.metainfo.xml`: what software centres show for the app
  (AppStream). The packages install it in `/usr/share/metainfo/`.
- `build.sh`: turns `target/release/phone-backup` into `dist/phone-backup_<version>_amd64.deb`
  and `dist/phone-backup-<version>-1.x86_64.rpm`, with the rule, the menu entry, the software
  centre description and the icons made from `assets/icon.svg`. Build the program with
  `./build-helper.sh` first: the script refuses a program without its phone helper. Needs
  `dpkg-deb`, `rpmbuild` and `rsvg-convert` (on Ubuntu: `sudo apt install rpm librsvg2-bin`).
  The one command, after that build: `bash packaging/linux/build.sh`
- The packages need curl (to download adb and check for updates), xdg-utils (to open folders)
  and the display libraries; dbus, libnotify and a sound player only add to the app. They
  recommend zenity and the desktop's file dialog service (xdg-desktop-portal-gtk) with libdbus:
  without one of the two dialogs no folder can be chosen, and the app says what to install.
- `test-install.sh`: for CI's clean containers only: installs the package from `dist/`, checks its
  files and libraries, removes it and checks nothing is left.
