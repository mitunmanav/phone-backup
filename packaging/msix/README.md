# Microsoft Store package

- `AppxManifest.xml`: the package description; `build.ps1` fills in its `{{...}}` values.
- `listing.md`: the Store listing text (description and search terms), pasted into Partner Center.
- `identity.json`: the package name and publisher, as Partner Center gives them (Product management, Product identity).
- `build.ps1`: turns `target\release\phone-backup.exe` into `dist\PhoneBackup-<version>-x64.msix`, making the logos from `assets\logo.png` (with the taskbar sizes and their index, `resources.pri`).
- The exe must carry the phone helper: build it with `build-helper.ps1`, not plain `cargo build`. The script refuses an exe without it.
- The one command, after that build: `powershell -ExecutionPolicy Bypass -File packaging\msix\build.ps1`
- The `.msix` is unsigned on purpose: the Store signs it when it is uploaded.
- `test-install.ps1` is for testing only: in an administrator PowerShell it signs a copy with a throwaway certificate, installs it, starts it, then removes it all.
- `wack.ps1` runs Microsoft's own app checks (the Windows App Certification Kit, part of the Windows SDK) on a package, the checks the Store runs on an upload: `powershell -ExecutionPolicy Bypass -File packaging\msix\wack.ps1 -Msix dist\PhoneBackup-<version>-x64.msix`, in an administrator PowerShell. CI runs it on every pull request, and Release on the package it publishes.
