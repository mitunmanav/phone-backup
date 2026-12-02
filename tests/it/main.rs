//! Scenario tests: several parts of the library working together on real folders, with no
//! phone. One test binary keeps builds fast (Cargo Book, "Cargo Targets"). Each file is one
//! feature; shared setup lives in `common`. Run with `cargo medium`.

mod backup;
mod common;
mod disk;
mod export;
mod library;
mod restore;
