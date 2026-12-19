# Adding or removing a feature

Every feature has the same shape, so it can be found, tested and removed in one piece. The
layout check (`tests/it/layout.rs`, run by `cargo medium`) fails, saying what to fix, when a
feature is half added or half removed.

## The shape of a feature

A feature is one folder under `src/`, such as `src/backup/`, with:

- `mod.rs`: a `//!` line saying what the feature does for the user, then its public API
  re-exported by name (`pub use part::{a, b};`, never `pub use part::*`);
- its unit tests in each file's own `#[cfg(test)] mod tests`;
- one scenario file, `tests/it/<feature>.rs`, run by `cargo medium` with real folders and the
  fake phone;
- tests that need a real phone in `mod on_phone` inside `mod tests`, each with a numbered step
  in `docs/PHONE-CHECKLIST.md`; slow ones in `mod big` or `mod speed`, internet ones in
  `mod online` (see `TESTING.md`);
- its screen, if it has one, as one file in `src/app/ui/`.

Code that more than one feature needs goes in the shared parts, never copied:
`src/disk/` (safe writes, folder walks, free space), `src/phone/` (the `Device` trait, adb),
`src/job.rs` (progress, Stop, Pause), `src/words.rs` (sizes, counts, wording) and
`src/store.rs` (reading and writing files in a backup, sealed or plain).

A feature never asks whether a backup file is sealed. It reads, compares, hashes and copies it
through `store` (`store::StoredFile`, `store::open`, `store::same_contents` and the rest), which
decides; only `store` can call the sealing code at all. The few places that must ask are listed,
with their reasons, in `ASK_IF_SEALED` in `tests/it/layout.rs`.

A feature is registered in three places:

1. `src/lib.rs`: `pub mod <feature>;`
2. `tests/it/main.rs`: `mod <feature>;`
3. `CONTRIBUTING.md`: a row in the code map naming `src/<feature>/`.

## Adding a feature

1. Copy `templates/feature/mod.rs` to `src/<feature>/mod.rs`. Write its `//!` line and rename
   `do_it`. Code that talks to a phone takes `phone: &dyn phone::Device`, never a serial.
2. Copy `templates/feature/it.rs` to `tests/it/<feature>.rs` and replace `name` and `do_it`.
3. Add `pub mod <feature>;` to `src/lib.rs` and `mod <feature>;` to `tests/it/main.rs`, each
   in alphabetical order.
4. Add the code map row in `CONTRIBUTING.md`.
5. If it has a screen: add `src/app/ui/<screen>.rs`, a `mod <screen>;` line in `src/app/ui.rs`
   and a branch where `src/app/ui/shell.rs` picks the page.
6. If a test needs a real phone: put it in `mod on_phone` and add a numbered step to
   `docs/PHONE-CHECKLIST.md` saying what to look for, marked ``[auto: `test_name`]`` when the
   test checks all of it and `[manual]` when a person must.
7. Run `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo medium`.

## Removing a feature

1. Delete the folder `src/<feature>/`.
2. Delete `pub mod <feature>;` from `src/lib.rs`.
3. Delete `tests/it/<feature>.rs` and its `mod <feature>;` line in `tests/it/main.rs`.
4. Delete its row in the `CONTRIBUTING.md` code map.
5. If it had a screen: delete `src/app/ui/<screen>.rs`, its line in `src/app/ui.rs` and its
   branch in `src/app/ui/shell.rs`.
6. Delete its steps in `docs/PHONE-CHECKLIST.md`.
7. Run `cargo medium`. The compiler finds code that still uses the feature; the layout check
   finds anything left in the lists.

## Worked example: backup labels

A made-up feature: a short label saved with each backup ("before the factory reset"), shown on
the Restore page.

`src/labels/mod.rs`:

```rust
//! Labels: a short note the user saves with a backup, shown beside it on the Restore page.

mod file;

pub use file::{read_label, save_label};
```

`src/labels/file.rs` holds `save_label(root, text) -> Result<(), String>` and
`read_label(root) -> Option<String>`. It writes through `disk::Staged`, so a full drive never
leaves half a label, and through `store`, so a protected backup keeps its label sealed. Its
unit tests sit at the end of `file.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_label_reads_back() {
        let dir = tempfile::tempdir().unwrap();

        save_label(dir.path(), "before the reset").unwrap();

        assert_eq!(read_label(dir.path()).as_deref(), Some("before the reset"));
    }
}
```

`tests/it/labels.rs` checks the feature with the others, on a backup made from the fake phone:

```rust
//! Labels on a backup made from a phone.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::labels::{read_label, save_label};

#[test]
fn a_label_stays_after_the_next_backup() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    save_label(&root, "before the reset").unwrap();

    back_up(&phone, dest.path());

    assert_eq!(read_label(&root).as_deref(), Some("before the reset"));
}
```

Then `pub mod labels;` in `src/lib.rs`, `mod labels;` in `tests/it/main.rs`, and in the code
map:

```markdown
| A backup's label | `src/labels/` |
```

The Restore page shows the label, so `src/app/ui/restore_tab.rs` calls `labels::read_label`;
no new screen file is needed. `cargo medium` runs the unit test, the scenario and the layout
check.
