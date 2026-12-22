//! Scenario tests: several parts of the library working together on real folders, with a fake
//! phone (`common::FakePhone`) in place of a real one. One test binary keeps builds fast (Cargo Book, "Cargo Targets"). Each file is one
//! feature; shared setup lives in `common`. Run with `cargo medium`.
// Scenario tests build their made-up backups and phones with plain writes, and stop at the
// first surprise.
#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod auto;
mod backup;
mod cloud;
mod common;
mod conversations;
mod disk;
mod drill;
mod estimate;
mod export;
mod gallery;
mod home_screen;
mod import;
mod layout;
mod library;
mod manage;
mod password;
mod people;
mod phone;
mod restore;
mod search;
mod sell;
mod setup;
mod texts;
mod tools;
mod whatsapp;
