# Linux packages

- `70-phone-backup.rules`: the udev rule that lets the person signed in at the computer use
  USB debugging on any Android phone, so adb can reach it. The packages install it in
  `/usr/lib/udev/rules.d/`. Without it adb lists a phone as "no permissions", and the app says
  how to add the rule by hand:

  ```
  sudo cp 70-phone-backup.rules /etc/udev/rules.d/
  sudo udevadm control --reload-rules
  ```

  then unplug the phone and plug it in again.
- `in.oddlybuilt.phonebackup.desktop`: the app menu entry. Its name, the icon's name and the
  window's app id (`APP_ID` in `src/app/lifecycle.rs`) are the same, so the dock shows the app's
  own icon for its window. The packages install it in `/usr/share/applications/`.
- `in.oddlybuilt.phonebackup.metainfo.xml`: what software centres show for the app
  (AppStream). The packages install it in `/usr/share/metainfo/`.
