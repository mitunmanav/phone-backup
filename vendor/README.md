# Vendored crates

Copies of published crates with a fix the published version does not have yet. Cargo uses each
one in place of the crates.io release through `[patch.crates-io]` in `Cargo.toml` (and in
`fuzz/Cargo.toml`, which is its own workspace). The crate's own licence files stay with it.

Go back to the published crate once a release has the fix: delete its folder here and its
`[patch.crates-io]` lines, then run `cargo update -p <crate>` and the tests.

## zune-heic 0.5.1

From crates.io, zune-image commit 1ce132fb337b66df1936fab9f5bb60f09ad99007
(`crates/zune-heic`), licensed MIT OR Apache-2.0 OR Zlib. Left out: `Cargo.lock` and the
registry's marker files.
