//! <Name>: what this feature does for the user, in one line.

// Each part of the feature is one file, re-exported here by name so this list shows what the
// feature offers. Never `pub use part::*`.
// mod part;
// pub use part::{first_thing, second_thing};

use crate::words::files;
use std::fs;
use std::path::Path;

/// What it does, in one sentence. The Err is the message the user reads, saying what to do next.
pub fn do_it(root: &Path) -> Result<String, String> {
    let mut found = 0;
    for entry in fs::read_dir(root).map_err(|e| {
        format!(
            "Cannot open {}: {e}. Choose the backup folder.",
            root.display()
        )
    })? {
        let entry = entry.map_err(|e| {
            format!(
                "Cannot read {}: {e}. Choose the backup folder.",
                root.display()
            )
        })?;
        let file_type = entry.file_type().map_err(|e| {
            format!(
                "Cannot read {}: {e}. Choose the backup folder.",
                entry.path().display()
            )
        })?;
        if file_type.is_file() {
            found += 1;
        }
    }
    Ok(format!("Found {}.", files(found)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_files_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();

        let said = do_it(dir.path()).unwrap();

        assert_eq!(said, "Found 1 file.");
    }

    #[test]
    fn a_missing_folder_says_what_to_do() {
        let dir = tempfile::tempdir().unwrap();

        let e = do_it(&dir.path().join("gone")).unwrap_err();

        assert!(e.ends_with("Choose the backup folder."), "{e}");
    }

    /// Needs a real phone or emulator: set PB_E2E_SERIAL and run `cargo phone`. Each test here
    /// also gets a numbered step in docs/PHONE-CHECKLIST.md.
    mod on_phone {
        // #[test]
        // #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        // fn what_only_a_phone_shows() {}
    }
}
