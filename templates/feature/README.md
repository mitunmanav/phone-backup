# Feature template

A copy-ready skeleton for a new feature. Nothing compiles or references these files where
they are; they only become code once copied.

1. Copy `mod.rs` to `src/<name>/mod.rs` and rename `do_it` to what the feature does.
2. Copy `it.rs` to `tests/it/<name>.rs`.
3. Register it in the two lists: `pub mod <name>;` in `src/lib.rs` and `mod <name>;` in
   `tests/it/main.rs`.
4. Add a row for `src/<name>/` to the code map in `CONTRIBUTING.md`.
5. Run `cargo medium`. The layout check (`tests/it/layout.rs`) says what is still missing.

The full steps, removing a feature and a worked example are in `docs/ADDING-A-FEATURE.md`.
