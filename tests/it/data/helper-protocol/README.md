# Helper protocol transcripts

Each `.jsonl` file is one connection between the PC and Phone Backup Helper
(docs/android-design.md section 3). Both sides replay every file:

- `helper_protocol` in `tests/it/phone.rs` against the PC's stand-in for the helper
  (`tests/it/common/fake_helper.rs`), over a real socket;
- `companion/src/test/kotlin/.../TranscriptTest.kt` against the helper's own
  protocol code (`Protocol.kt`), with the phone kept in memory.

So a change to the protocol on one side alone fails the build. Change it on both
sides and here, in the same commit.

One object a line, each with one key:

- `{"phone": {...}}` comes first: what the phone holds. `token`, `proof`, `app`,
  `sdk` and `perms` are what hello checks and says. `sms_app` is the phone's
  messages app (this helper, `org.phonebackup.companion`, when left out) and
  `sms_role_request` the answer to the PC's last request to become it (`""` when
  left out). `zone` is the phone's time zone (`UTC` when left out). `contacts`,
  `calllog`, `calendar`, `sms`, `mms` and `sims` are the items the phone lists, as
  the helper sends them. `send_results` gives Android's result for each part of a
  text to a number, `""` for a part it says nothing of (a text to any other number
  goes out in one part); with `send_denied` the phone lets the helper send none.
- `{"send": ...}` is a line the PC sends: an object, or text sent as it is.
- `{"get": {...}}` is the next line the helper must answer, compared as JSON.
- `{"closed": true}` says the helper closes the connection here; it ends the file.

Leave JSON `null` out of every line: Android's org.json and the one the JVM tests
use read it differently.
