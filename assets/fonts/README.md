# Fonts the Linux app ships

Windows draws the app with its own fonts (Segoe UI Variable and Segoe Fluent Icons), which may
not be shipped. On Linux the app carries these instead, built into the program:

- `InterVariable.ttf`: Inter 4.1, the text font, from https://github.com/rsms/inter (release
  v4.1). SIL Open Font License 1.1: `OFL-Inter.txt`.
- `linux-icons.ttf`: the icons, made by `make-linux-icons.py` from Microsoft's Fluent UI System
  Icons (https://github.com/microsoft/fluentui-system-icons, `fonts/FluentSystemIcons-Regular`).
  MIT License: `MIT-Fluent-icons.txt`. Each icon sits under the character the app asks Segoe
  Fluent Icons for, so the same text draws the same icon on both systems. A new icon in the app
  needs a line in that script's table, then a new run of it; a test fails until it has one.
