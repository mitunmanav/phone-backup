//! Setup shared by the scenario tests. Each helper builds real files in a temporary folder
//! that is deleted when the returned `TempDir` is dropped, even if the test fails.

use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// A fresh, empty temporary folder.
pub fn folder() -> TempDir {
    tempfile::tempdir().expect("create a temporary folder")
}

/// Writes `files` (`(path from root, contents)`) under `root`, creating folders as needed.
pub fn put(root: &Path, files: &[(&str, &str)]) {
    for (rel, contents) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("a file has a folder")).expect("create folder");
        fs::write(path, contents).expect("write file");
    }
}
