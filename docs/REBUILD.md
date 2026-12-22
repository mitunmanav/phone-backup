# Building a release yourself

Anyone can build the app from its source and compare it with the one a release publishes. There
are two ways to be sure of a download; the first is quick and exact.

## Check where a download came from

Each release file carries a build proof, made by GitHub: which commit it was built from and by
which workflow. With GitHub's own `gh` tool:

```sh
gh attestation verify PhoneBackup-2.9.0-windows-x64.exe --repo mitunmanav/phone-backup
```

The `SHA256SUMS` files of a release hold the checksum of every file in it, the phone helper's
too. The app shows the checksum of the helper it carries on its Privacy page.

## Build it and compare

1. Take the source of the release: `git checkout v2.9.0`.
2. Use the same tools as `.github/workflows/release.yml`: Rust 1.100.0
   (`x86_64-pc-windows-msvc`) with the newest Visual Studio 2022 Build Tools, on Windows.
   Crates come in the exact versions of `Cargo.lock`.
3. Download `PhoneBackupHelper-2.9.0.apk` from the release and put it at
   `companion/build/outputs/apk/release/companion-release.apk`. The app carries this file, and
   only the release's own key can sign it.
4. Build with `cargo build --locked --release`, and compare `target/release/phone-backup.exe`
   with the published exe.

The linker is told to leave out the time of the build (`/Brepro` in `.cargo/config.toml`), so two
builds on one computer in one folder give the same file. Three things still differ from the
published exe:

- **Folder names.** Rust keeps the path of source files for its error messages. GitHub builds in
  `D:\a\phone-backup\phone-backup`, with crates under `C:\Users\runneradmin\.cargo`.
- **The app's IDs with cloud companies.** They come from the repository's secrets and are left
  out of a build of your own (`docs/CLOUD-DEV.md`).
- **The linker's version**, when GitHub's runners have moved on.

To rule out the first and the last, run the CI workflow in your own fork: it builds on the same
kind of runner in the same folders.

The phone helper builds with `./build-helper.sh`, or `build-helper.ps1` on Windows. Without its
key the signature differs; `apksigner verify --print-certs` shows whose it is, and the files
inside the two APKs can be compared.
