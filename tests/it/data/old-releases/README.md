# Backups made by the released versions

Small backups with made-up data, made by the real code of 2.0.0, 2.0.1, 2.1.0, 2.1.1 and 2.1.2, for
the tests that a newer version still opens what an older one saved. Never edit one: a sample is only
worth something as that release left it. `.gitattributes` keeps their bytes as they are.

| Sample | What it is |
|---|---|
| `plain` | Three runs over USB debugging: all, some changes, nothing new |
| `used` | The same after Fix contacts, HEIC to JPG, a deleted duplicate, exports, a rename and a merge |
| `password-all`, `password-data` | Password `pw`, one more run after it; the first has a recovery key, in `recovery-key.txt` |
| `changed-password` | Password `old`, changed to `pw` |
| `half-protected` | Locking cut off half way, password `pw` |
| `archive.zip`, `archive-password.zip` | Made by One file; the second with password `pw` |
| `cut-off` | The second run was stopped half way |
| `file-transfer`, `card-only` | File transfer mode, 2.1.1 and 2.1.2 only: earlier releases have no made-up phone for it |
| `file-transfer-by-hand` | File transfer mode of 2.0.0, 2.0.1 and 2.1.0, written by hand from what each release's code saves (`mtp_backup`, `walk`, `Names::claim`, `Recorder::start`, `update_sums`, `write_report`), because those releases have no made-up phone for it: 2.0.x has no phone tag, 2.1.0 has a phone tag but no card names |
| `settings.txt` | The settings as that release saves them |

To make them again: unpack the release (`git archive <tag>`), put its `make_sample.rs.txt` in
`tests/it/make_sample.rs` with a `mod make_sample;` line in `tests/it/main.rs`, set `PB_SAMPLE_OUT` to
an empty folder and run `cargo test --test it -- --ignored make_samples`.

For 2.1.1 and 2.1.2, first take `cheap-test-passwords` out of the release's `[dev-dependencies]`;
then passwords are made with the settings the shipped program uses.

`settings.txt` is made on its own: put the commented-out test at the end of `make_sample.rs.txt`
into `src/app/prefs.rs` of that release, set `PB_SAMPLE_OUT` to the folder and run
`cargo test --bin phone-backup -- prefs::make_settings_sample --ignored --exact`.

For going back: unpack the release (`git archive v2.1.2`), put `going_back.rs.txt` in its
`tests/it/going_back.rs` with a `mod going_back;` line in its `tests/it/main.rs`. Set
`PB_GOING_BACK_OUT` to an empty folder, run
`cargo test --test it -- --ignored make_going_back_samples` in today's code, then in that release
run `cargo test --test it -- going_back` with the same `PB_GOING_BACK_OUT`.
