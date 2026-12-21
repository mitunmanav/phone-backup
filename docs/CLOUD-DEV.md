# Cloud sign-in when building from source

Settings > Cloud signs in to Google Drive, OneDrive and Dropbox with this app's own IDs at each
company. The IDs are not in the source code. The release workflow puts them into the release
build from the repository's secrets, so a copy built from source cannot use this app's name,
quota or approval. Built without them, the app works as before, and Cloud says it cannot sign
in to that company.

To try cloud sending in your own build, make your own IDs (free) and set them while building:

```
$env:PB_GOOGLE_CLIENT_ID = "..."
$env:PB_GOOGLE_CLIENT_SECRET = "..."
$env:PB_MICROSOFT_CLIENT_ID = "..."
$env:PB_DROPBOX_APP_KEY = "..."
cargo build --release
```

Set only the ones you need. Your accounts then sign in to your app, not to Phone Backup.

## Google Drive

1. In Google Cloud Console, make a project. Keep it: files the app makes are tied to the
   project, and a new project cannot see them.
2. Turn on the Google Drive API.
3. OAuth consent screen: External, with the scope `https://www.googleapis.com/auth/drive.file`
   only. While it is in Testing, add your account as a test user.
4. Credentials: an OAuth client of type **Desktop app**. Its client ID is
   `PB_GOOGLE_CLIENT_ID`, its client secret `PB_GOOGLE_CLIENT_SECRET` (Google says a desktop
   app's secret is not a secret: it ships in the app).

The app signs in through a loopback address, `http://127.0.0.1:<any port>`, which desktop
clients allow without listing it.

## OneDrive

1. In the Microsoft Entra admin center (a free directory is enough), App registrations, New
   registration: accounts in any organizational directory and personal Microsoft accounts.
2. Authentication: add the platform **Mobile and desktop applications** with the redirect
   `http://localhost`, and turn on **Allow public client flows**.
3. API permissions: Microsoft Graph, delegated: `Files.ReadWrite.AppFolder`, `User.Read`,
   `offline_access`.
4. The Application (client) ID is `PB_MICROSOFT_CLIENT_ID`. No secret is used.

## Dropbox

1. In the Dropbox App Console, Create app: Scoped access, **App folder**.
2. Permissions: `files.metadata.read`, `files.content.read`, `files.content.write`,
   `account_info.read`.
3. OAuth 2 redirect URI: `http://localhost:53139/` exactly. Dropbox allows no other port.
4. The App key is `PB_DROPBOX_APP_KEY`. No secret is used (PKCE).

A Dropbox app's folder takes the app's name, so renaming the app later means a new folder.

## Tests

`cargo test` needs none of this: every company is played by a fake server on this computer.
