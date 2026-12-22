# Microsoft Store badge

Put Microsoft's official "Get it from Microsoft" badge here, unchanged, as two files:

- `badge-light.svg`: the dark badge, for the site's light theme
- `badge-dark.svg`: the light badge, for the site's dark theme

Get them from Microsoft's badge page:
https://learn.microsoft.com/windows/apps/publish/microsoft-store-app-badge
(English, SVG). Do not change their colors, words or shape.

Then set `STORE_ID` in `docs/store.js`. Until the files are here, the site shows a plain
"Download from the Microsoft Store" button instead of the badge.
