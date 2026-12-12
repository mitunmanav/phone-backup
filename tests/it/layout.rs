//! The layout every feature follows (docs/ADDING-A-FEATURE.md): one folder under `src/`, its
//! scenario file in `tests/it/`, a line in each list, a row in the code map. Each check says
//! what to fix when a feature was added or removed only halfway.

use std::fs;
use std::path::{Path, PathBuf};

/// Modules of the library that are one file each, shared by every feature.
const SHARED: [&str; 3] = ["job", "words", "store"];

/// Features with no scenario file of their own, and why.
const NO_SCENARIO: [(&str, &str); 0] = [];

/// Files in `tests/it/` that are not a feature's scenarios.
const NOT_FEATURES: [&str; 3] = ["main", "common", "layout"];

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

/// The names of `mod x;` lines in `text`, `pub` or not.
fn mod_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("pub ").unwrap_or(l).strip_prefix("mod "))
        .filter_map(|l| l.strip_suffix(';'))
        .map(String::from)
        .collect()
}

/// Every module `src/lib.rs` lists.
fn lib_modules() -> Vec<String> {
    mod_lines(&read("src/lib.rs"))
}

/// The library's features: its modules that are folders.
fn features() -> Vec<String> {
    lib_modules()
        .into_iter()
        .filter(|m| !SHARED.contains(&m.as_str()))
        .collect()
}

/// Every `.rs` file under `dir`, with its path from the repo root.
fn rust_files(dir: &str) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut todo = vec![repo().join(dir)];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path.strip_prefix(repo()).unwrap();
                out.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn every_library_module_is_a_feature_folder_or_a_shared_file() {
    for m in lib_modules() {
        let folder = repo().join("src").join(&m).join("mod.rs");
        let file = repo().join("src").join(format!("{m}.rs"));
        if SHARED.contains(&m.as_str()) {
            assert!(
                file.is_file(),
                "src/lib.rs lists `{m}` as a shared file, but src/{m}.rs is missing."
            );
        } else {
            assert!(
                folder.is_file(),
                "src/lib.rs lists `pub mod {m};` but src/{m}/mod.rs is missing. A feature is a folder: make src/{m}/mod.rs, or remove the line from src/lib.rs."
            );
        }
    }
}

#[test]
fn only_the_shared_files_sit_directly_in_src() {
    let listed = lib_modules();
    for entry in fs::read_dir(repo().join("src")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            assert!(
                name == "app" || listed.contains(&name),
                "src/{name}/ is not listed in src/lib.rs. Add `pub mod {name};` there, or move its code into a feature folder."
            );
        } else if let Some(stem) = name.strip_suffix(".rs") {
            assert!(
                stem == "lib" || SHARED.contains(&stem),
                "src/{name} sits directly in src/. Only lib.rs and the shared files ({}) go there: move it into its feature's folder, such as src/{stem}/mod.rs.",
                SHARED.map(|s| format!("{s}.rs")).join(", ")
            );
        }
    }
}

#[test]
fn every_feature_has_a_scenario_file_listed_in_main() {
    let listed = mod_lines(&read("tests/it/main.rs"));
    for f in features() {
        if NO_SCENARIO.iter().any(|(n, _)| *n == f) {
            continue;
        }
        assert!(
            repo().join(format!("tests/it/{f}.rs")).is_file(),
            "src/{f}/ has no scenario file. Add tests/it/{f}.rs (start from templates/feature/it.rs) and `mod {f};` in tests/it/main.rs."
        );
        assert!(
            listed.contains(&f),
            "tests/it/{f}.rs is not compiled: add `mod {f};` to tests/it/main.rs."
        );
    }
}

#[test]
fn features_without_a_scenario_file_still_exist() {
    for (f, why) in NO_SCENARIO {
        assert!(
            features().iter().any(|x| x == f),
            "NO_SCENARIO in tests/it/layout.rs names `{f}` ({why}), but src/lib.rs no longer lists it. Remove it from NO_SCENARIO."
        );
        assert!(
            !repo().join(format!("tests/it/{f}.rs")).exists(),
            "tests/it/{f}.rs exists, so `{f}` no longer needs its place in NO_SCENARIO in tests/it/layout.rs. Remove it there."
        );
    }
}

#[test]
fn every_scenario_file_belongs_to_a_feature() {
    let modules = lib_modules();
    let listed = mod_lines(&read("tests/it/main.rs"));
    for (rel, path) in rust_files("tests/it") {
        if rel.starts_with("tests/it/common/") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        if NOT_FEATURES.contains(&stem.as_str()) {
            continue;
        }
        assert!(
            modules.contains(&stem),
            "{rel} has no feature: src/lib.rs does not list `{stem}`. Delete it with the feature, or move its tests to the feature they test."
        );
        assert!(
            listed.contains(&stem),
            "{rel} is not compiled: add `mod {stem};` to tests/it/main.rs."
        );
    }
    for m in listed {
        assert!(
            NOT_FEATURES.contains(&m.as_str()) || modules.contains(&m),
            "tests/it/main.rs lists `mod {m};`, but src/lib.rs has no feature `{m}`. Remove the line and tests/it/{m}.rs."
        );
    }
}

#[test]
fn every_feature_mod_starts_with_a_doc_line_and_names_its_api() {
    for f in features() {
        let rel = format!("src/{f}/mod.rs");
        let text = read(&rel);
        assert!(
            text.starts_with("//!"),
            "{rel} must start with a `//!` line saying what the feature does."
        );
        for statement in text.split(';') {
            let statement = statement.trim();
            if statement.starts_with("pub use") || statement.starts_with("pub(crate) use") {
                assert!(
                    !statement.contains('*'),
                    "{rel} re-exports with `*`: `{statement};`. Name each item instead, so the file shows what the feature offers."
                );
            }
        }
    }
}

#[test]
fn every_feature_is_in_the_code_map() {
    let map = read("CONTRIBUTING.md");
    for f in features() {
        assert!(
            map.contains(&format!("`src/{f}/")),
            "CONTRIBUTING.md's code map has no row for src/{f}/. Add one saying what it holds."
        );
    }
    for s in SHARED {
        assert!(
            map.contains(&format!("`src/{s}.rs`")),
            "CONTRIBUTING.md's code map has no row for src/{s}.rs. Add one saying what it holds."
        );
    }
}

#[test]
fn every_ignored_test_says_why() {
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let text = fs::read_to_string(&path).unwrap();
            for (n, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.starts_with("#[ignore") {
                    assert!(
                        line.starts_with("#[ignore = \"") && !line.starts_with("#[ignore = \"\""),
                        "{rel}:{}: `{line}` gives no reason. Write #[ignore = \"needs a phone or emulator: set PB_E2E_SERIAL\"] or the reason it is skipped.",
                        n + 1
                    );
                }
            }
        }
    }
}

#[test]
fn phone_tests_sit_in_on_phone() {
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let text = fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                if !line.trim().starts_with("#[ignore = \"needs a phone") {
                    continue;
                }
                assert!(
                    enclosing_mod(&lines[..n], indent(line)) == Some("on_phone"),
                    "{rel}:{}: a test that needs a phone goes in `mod on_phone` inside `mod tests`, so `cargo phone` finds it and `cargo full` skips it.",
                    n + 1
                );
            }
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The name of the module that holds a line indented `depth`, from the lines `before` it: the
/// nearest line above indented less, when it opens a `mod`.
fn enclosing_mod<'a>(before: &[&'a str], depth: usize) -> Option<&'a str> {
    let opener = before
        .iter()
        .rev()
        .find(|l| indent(l) < depth && !l.trim().is_empty())?
        .trim();
    let opener = opener.strip_prefix("pub(crate) ").unwrap_or(opener);
    opener.strip_prefix("mod ")?.strip_suffix(" {")
}

/// The lines of every `run:` script in a workflow, each with its line number: the `run:` line's
/// own text, and for `run: |` the lines indented under it.
fn run_scripts(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n];
        let key = line
            .trim_start()
            .strip_prefix("- ")
            .unwrap_or(line.trim_start());
        let Some(rest) = key.strip_prefix("run:") else {
            n += 1;
            continue;
        };
        out.push((n + 1, rest.to_string()));
        n += 1;
        if rest.trim() == "|" {
            while n < lines.len() && (lines[n].trim().is_empty() || indent(lines[n]) > indent(line))
            {
                out.push((n + 1, lines[n].to_string()));
                n += 1;
            }
        }
    }
    out
}

#[test]
fn workflow_scripts_take_step_values_from_env_not_their_text() {
    // A value pasted into a script's text by `${{ }}` becomes code if it ever holds a quote or a
    // semicolon. Through `env:` it stays a value whatever it holds.
    for (rel, path) in fs::read_dir(repo().join(".github/workflows"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.strip_prefix(repo()).unwrap().display().to_string(), p))
    {
        let text = fs::read_to_string(&path).unwrap();
        for (n, line) in run_scripts(&text) {
            for source in ["steps.", "needs.", "inputs.", "github.event"] {
                assert!(
                    !line.contains(&format!("${{{{ {source}")),
                    "{rel}:{n}: a `run:` script reads `${{{{ {}... }}}}` from its own text. Pass it in through the step's `env:` and read it as an environment variable.",
                    source.trim_end_matches('.')
                );
            }
        }
    }
}

#[test]
fn a_run_script_is_read_whole_and_nothing_after_it() {
    let text = "      - run: echo one\n      - name: two\n        run: |\n          echo ${{ steps.a.outputs.b }}\n\n          echo three\n        env:\n          X: ${{ steps.c.outputs.d }}\n";
    let lines: Vec<usize> = run_scripts(text).into_iter().map(|(n, _)| n).collect();
    assert_eq!(lines, [1, 3, 4, 5, 6]);
}

#[test]
fn scripts_find_the_windows_sdk_where_it_was_installed() {
    // The SDK can sit on another drive; its installer records where. A fixed C:\ path fails there.
    for rel in [
        "packaging/msix/build.ps1",
        "packaging/msix/test-install.ps1",
        "packaging/msix/wack.ps1",
        ".github/workflows/ci.yml",
        ".github/workflows/release.yml",
    ] {
        for (n, line) in read(rel).lines().enumerate() {
            assert!(
                !line.contains(r"C:\Program Files (x86)\Windows Kits"),
                "{rel}:{}: the Windows SDK's folder is written out. Read KitsRoot10 from the registry, as build.ps1 does.",
                n + 1
            );
        }
    }
}

#[test]
fn a_release_publishes_the_version_its_source_says() {
    // The tag points at the commit merged, so rewriting the number on the build machine would
    // ship files whose tagged source says another version.
    let release = read(".github/workflows/release.yml");
    for file in ["Cargo.toml", "Cargo.lock"] {
        assert!(
            !release.contains(&format!("Set-Content {file}")),
            "release.yml writes {file}. Each release must use the version committed there."
        );
    }
    assert!(release.contains("which is already released"));
    assert!(release.contains("Run cargo build and commit Cargo.lock."));
}

/// The lines under `on:` → `push:` in a workflow, indented below `push:`.
fn push_trigger(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim_end() == "  push:") else {
        return Vec::new();
    };
    lines[start + 1..]
        .iter()
        .take_while(|l| l.trim().is_empty() || indent(l) > 2)
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn every_branch_push_runs_the_checks() {
    // A workflow tied to one branch name stops checking the day the work moves to another branch,
    // with nothing to say so. Only Release is tied to main, on purpose.
    for entry in fs::read_dir(repo().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name == "release.yml" {
            continue;
        }
        for line in push_trigger(&fs::read_to_string(&path).unwrap()) {
            assert!(
                !line.starts_with("branches:"),
                ".github/workflows/{name}: `push:` lists the branches it runs on. Leave them out (or use `branches-ignore:`) so every branch is checked."
            );
        }
    }
}

#[test]
fn a_push_trigger_is_read_up_to_the_next_trigger() {
    let text =
        "on:\n  push:\n    branches-ignore: [\"x\"]\n    paths:\n      - a\n  workflow_dispatch:\n";

    assert_eq!(
        push_trigger(text),
        ["branches-ignore: [\"x\"]", "paths:", "- a"]
    );
}
