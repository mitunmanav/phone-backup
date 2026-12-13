# Safety fixes: engineering specification

Status: implementation in progress; NOT release approved.
Baseline: b56c2277c1155f9603040a0044c0e18132cf7033 (v1.0.4, the release this work started from).
Scope: preserve native Windows UI, plain-folder format and existing Android support. Nothing merges into `main` or is released until the release gate below passes.

## Invariants
- A failed copy must not replace a verified copy; cancellation leaves recoverable state.
- A destructive operation fails closed if source, destination or identity cannot be verified.
- No user file overwritten on restore; temporary remote objects are owned by a transaction.
- Successful verification covers every expected payload, not just entries that happen to have hashes.
- Untrusted manifest/path input never escapes approved roots; reject symlinks/reparse points.
- A job must distinguish failure, partial completion, cancellation and success.
- Stable device, storage, path and APK package identity across sessions.
- No migration deletes old backup content; preserve backward compatibility or report explicit unsupported cases.

## Work packages / acceptance
| Ticket | Implementation | Regression evidence |
|---|---|---|
| #135 | Preserve local path through confirmation; rehash local bytes against known digest and source before deletion; use fail-closed semantics and prevent concurrent writes | missing, corrupt same size, valid, changed during confirmation; real cleanup on disposable phone |
| #136 | Stage and sync local payloads, use exclusive temp paths; remote staging and atomic no-clobber commit; interruption journal; preserve last good copy | full disk, cancellation, crash, unplug, reconnect and retry; no partial final file |
| #137 | Stable path allocation using persistent mapping, directory collision handling, volume and device IDs, time/hash policy | selected subsets, removed collision peers, case/sanitization collision, same-size edits, multiple devices/cards |
| #138 | Structured command output and deadlines; complete inventory and checksums; helper cancellation and cryptographic random token; MMS completeness; data count/identity checks | denied listing, nonzero status, truncated output, missing hashes, malformed manifest, timeout, zero-byte attachment |
| #139 | Scope transfer to successful verified copies, coherent package/version split APK inventory, block incomplete safety backup | failed source, failed target, stale split APK, interrupted transfer |
| #140 | Strict path/manifest validation, reject unsafe links/junctions, explicit backup identification, legacy read-only recognition | traversal, absolute paths, symlink/junction, personal-data-only, unrelated directory |
| #141 | Transactional export/HEIC, structured message parsing, stale export policy, graceful close of tool workers | crash during export, delimiter in message, worker cancellation |
| #142 | Windows CI, emulator and physical hardware E2E, supply chain review | format, Clippy, tests, Windows build, real-device test logs, no release until all gates pass |

## Implementation order and dependencies
1. Fail closed on destructive tools; regression tests.
2. Atomic writes, validate transfer result; shared safe-write helper and consistent errors.
3. Restore transaction and path validation; no-clobber capability checks on Android filesystems (do not assume shell mv flags guarantee atomicity).
4. Persistent source inventory/identity and complete checksum accounting. Legacy backups require validation, not silent migration.
5. Personal data, APK, MTP and UI fixes; regression tests.
6. Integrate relevant open PR changes only after conflict review (#130, #133, #134); do not merge those branches automatically.
7. Verify every acceptance test. Keep tickets open until evidence is recorded.

## Verification matrix
- Windows 10/11 NTFS and exFAT; insufficient disk, locked files, long paths, Unicode, case collisions, reparse points.
- Android emulator plus physical Pixel/Samsung/Xiaomi/Nothing when available; USB, Wi-Fi, MTP, SD card, multiple devices.
- Empty, large (>4 GB where filesystem permits), same-size modified, unreadable, disappearing and concurrently edited files.
- Unplug or stop at discovery, transfer, verification and commit; power-loss simulation; rerun must preserve good copies.
- Restore existing files, target file created during copy, corrupted source, missing checksum; no overwrite.
- Personal records and MMS attachment round trip where supported; APK split sets; exports.
- Build gates: cargo fmt --all -- --check; cargo clippy --locked --all-targets -- -D warnings; cargo test --locked; cargo build --locked --release. Run ignored hardware tests only on disposable devices with seeded data (docs/e2e-seed.sh); never use personal phone data for destructive tests.
- Record command, commit, environment, test result, logs and known gaps. Green unit CI alone is not E2E.

## Official references
- https://doc.rust-lang.org/std/fs/struct.File.html — create_new, sync_all.
- https://doc.rust-lang.org/std/fs/fn.rename.html — replacement semantics, same mount constraints.
- https://doc.rust-lang.org/std/fs/fn.symlink_metadata.html — inspect metadata without following links.
- https://developer.android.com/tools/adb — explicit device targeting, shell and file copy.
- https://docs.github.com/en/actions/reference/security/secure-use — least privilege and supply chain protection.

## Release gate
Draft PR only. No merge/release until Windows CI and device tests pass, and all P0/P1 issues are resolved or explicitly accepted by maintainer. Rollback: retain main unchanged; revert individual branch commits if needed. Never roll back by deleting user backups.
