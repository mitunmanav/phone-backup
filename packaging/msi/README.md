# Windows installer

- `phone-backup.wxs`: what the installer does. It is for one user, so it asks for no administrator: the exe goes to `%LOCALAPPDATA%\Programs\Phone Backup`, with a shortcut in the Start menu and an entry in Installed apps. Removing the app leaves the backups and the settings.
- `build.ps1`: turns `target\release\phone-backup.exe` into `dist\PhoneBackup-<version>-windows-x64.msi` with the WiX Toolset 3. The exe must carry the phone helper, as for the Store package.
- The one command, after `build-helper.ps1` and `cargo build --release`: `powershell -ExecutionPolicy Bypass -File packaging\msi\build.ps1`
- `test-install.ps1` is for testing only: it installs the package, starts the app from the Start menu and removes it again. CI runs it on every push.
- A pre-release version such as 2.2.0-beta.1 gets no installer: Windows Installer knows only three plain numbers, and would take it for 2.2.0.
- The `.msi` is not signed yet, so Windows shows the same warning as for the exe. See `docs/plans/14-trust-and-install.md`.
