# 10WH (10x Win Hunt) — Opus Handoff (`dev/2.2.0` at `6caa1f2d`)

This branch preserves all measurement harnesses, patches, and early results produced by the 5 Opus hunters covering Phone Backup's **App, Backup & Phone** half before the local run was stopped to continue remotely.

---

## Goal & Safety Rules

- **Goal:** Find real, measured **10x+ runtime performance wins** (no number, no theory) in the **App, Backup & Phone** half: `src/app/`, `src/auto/`, `src/backup/`, `src/estimate/`, `src/phone/`, `src/job.rs`, `companion/`.
- **Avoid overlap:** Another hunt already covered `src/disk/`, `src/library/`, `src/password/`, `src/restore/`, `src/drill/`, `src/export/`, `src/tools/`, `src/store.rs`. Also skip anything already fixed in `docs/plans/17-speed.md` or branch `claude/storage-check`.
- **Sacred safety rules:**
  1. Byte-for-byte backups always (never lower photo/video quality or use lossy compression).
  2. Never weaken, skip, or loosen any safety check, checksum, second read, flush, signature, or history—only make real work cheaper.
  3. Android 6 must keep working; helper stays removed after each job unless user settings keep it.
- **How to build each confirmed win:** Put each win on its own clean branch off `dev/2.2.0` (`claude/10wh-<short-name>`), measure before and after on real code (including bad conditions: 50,000+ files, slow USB sticks, old Android 6 phones, dropped USB connections), and keep a running ranked list by size of win and risk (`high`/`medium`/`low`), labeled **`10WH (10x Win Hunt)`**.

---

## Saved Work in This Folder (5 Hunters)

Apply any single hunter's benchmark harness cleanly on a fresh branch off `dev/2.2.0` (`6caa1f2d`) using `git apply`:

| Area | Patch / Files | What Was Built & Measured So Far |
|---|---|---|
| **1. Startup & background work** | `patches/hunt-start.patch`, `measurements/hunt-start-lib.txt` | Timing benchmarks in `src/app/main.rs`, `src/app/ui/backup_tab.rs`, `src/backup/adb.rs`, `src/phone/devices.rs`. **Already ran lib tests** (`hunt_plug_in` + device probes; see `measurements/hunt-start-lib.txt` — e.g. at 50k files: `held_files` 392.8 ms, `auto look` 322.2 ms, `walk` 157.2 ms, `folder_size` 122.7 ms; at 200k files: `new_since` 99.6 ms, `read_sizes parse` 83.9 ms, `tally` 60.7 ms; `pnputil` 34–115 ms, `adb version` 35–59 ms). Binary (`--bin phone-backup`) tests were queued when stopped. |
| **2. Window drawing cost (UI)** | `patches/hunt-ui.patch`, `files/ui/hunt.rs` | Copy `files/ui/hunt.rs` to `src/app/hunt.rs` and apply `patches/hunt-ui.patch`. Full headless egui frame timing harness across backup tab, picker, read page, and thumbnails. First run was queued in Cargo when stopped. |
| **3. USB debugging backup (ADB)** | `patches/hunt-adb.patch` | 670 lines of timing tests & batching prototypes across `src/backup/adb.rs`, `src/backup/pull.rs`, `src/phone/device.rs`, `src/phone/link.rs`, `src/phone/wire.rs` (nothing-new 50k–200k, many small folders, big-file streaming MB/s, clashing names, line-break names). Runs were queued in Cargo when stopped. |
| **4. File transfer mode (MTP)** | `patches/hunt-mtp.patch`, `patches/mtp-rs-instrumentation.patch` | 255 lines of virtual-device MTP request-counting & timing benchmarks in `src/backup/mtp.rs` (plus `mtp-rs-instrumentation.patch` for the 4 virtual-device files modified in `mtp-rs-0.38` to count USB round trips and model latency). Runs were queued in Cargo when stopped. |
| **5. Phone link & Android helper** | `patches/hunt-wire.patch`, `files/wire/HuntTest.kt` | 514 lines of Rust wire/helper/restore timing tests (`patches/hunt-wire.patch`) + Kotlin Robolectric SMS benchmark (`files/wire/HuntTest.kt`). **Kotlin SMS result already measured:** date-based paging cut 200,000-SMS listing from **6,209 ms → 2,617 ms** (100k: **2,184 ms → 912 ms**, 50k: **597 ms → 368 ms**; cursor-alone baseline at 200k was 4,990 ms). Rust wire tests were queued when stopped. |

---

## Suggested First Steps When Resuming

1. Run the already-written benchmark tests for **UI** (`hunt-ui`), **ADB** (`hunt-adb`), **MTP** (`hunt-mtp`), **Wire** (`hunt-wire`), and the `--bin phone-backup` half of **Startup** (`hunt-start`) using `cargo test --profile timing`.
2. Rank every real measured bottleneck (especially 10x+ wins on 50k–200k files, MTP round trips, ADB small-folder/nothing-new overhead, UI per-frame work, and helper paging).
3. For each real win, create a clean fix branch off `dev/2.2.0` (without the throwaway hunt files), build the minimal fix, measure before/after, verify `cargo medium` + `cargo clippy` + `cargo fmt`, and keep the running ranked list.
