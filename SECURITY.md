# Security policy

Please report suspected vulnerabilities privately. Use **Security → Advisories → Report a vulnerability** on this repository. If private reporting is unavailable, contact the maintainer through their [GitHub profile](https://github.com/mitunmanav).

Do not disclose exploit details in a public issue. Avoid sending phone backups or unredacted device identifiers, paths, contacts, messages, or logs with a report.

## How the app checks the adb it uses

Google publishes no checksum for its Platform Tools download. The app downloads it over HTTPS
only, then installs only `adb.exe`, `AdbWinApi.dll` and `AdbWinUsbApi.dll`, and only when each
carries a valid code signature, from a certificate Windows trusts, whose organization is exactly
`Google LLC`. The rest of the download is not installed. An `adb.exe` found beside the app or on
PATH is used only when it passes the same check.

The check does not ask whether Google's certificate was revoked. Asking needs the internet,
and the app must work offline once adb is installed. So a certificate Google revoked after it
was stolen would still pass, until Windows' own list of distrusted certificates names it.
