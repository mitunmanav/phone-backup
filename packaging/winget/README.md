# winget

`winget install` finds an app through a manifest in Microsoft's repository
github.com/microsoft/winget-pkgs. These are the manifests of Phone Backup, with the version and
the installer's checksum left open.

- `fill.ps1` fills them in from the installer. The Release workflow runs it and keeps the result on its run's page, as `winget-manifests`.
- Sending them is a step by hand, after the release is out: check them with `winget validate <folder>`, then open a pull request to microsoft/winget-pkgs with the files in the folder they came in. The first one asks for Microsoft's contributor agreement.
- The Microsoft Store version needs none of this: `winget install --source msstore "Phone Backup"` finds it already.
