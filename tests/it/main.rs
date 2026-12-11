//! Scenario tests: several parts of the library working together on real folders, with a fake
//! phone (`common::FakePhone`) in place of a real one. One test binary keeps builds fast (Cargo Book, "Cargo Targets"). Each file is one
//! feature; shared setup lives in `common`. Run with `cargo medium`.

mod backup;
mod common;
mod disk;
mod export;
mod layout;
mod library;
mod password;
mod phone;
mod restore;
mod tools;
