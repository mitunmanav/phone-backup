//! The layout every feature follows (docs/ADDING-A-FEATURE.md): one folder under `src/`, its
//! scenario file in `tests/it/`, a line in each list, a row in the code map. Each check says
//! what to fix when a feature was added or removed only halfway.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Modules of the library that are one file each, shared by every feature.
const SHARED: [&str; 3] = ["job", "words", "store"];

/// Files in `tests/it/` that are not a feature's scenarios.
const NOT_FEATURES: [&str; 4] = ["main", "common", "layout", "old_backups"];

/// build.rs's check that the helper APK is whole, with its tests.
#[path = "../../build/apk.rs"]
mod build_apk;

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
        let entries = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display())));
        for entry in entries {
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

/// True when a `;`-delimited chunk of a feature `mod.rs` is a wildcard re-export, looking past
/// leading doc comment lines and attributes.
fn reexports_wildcard(chunk: &str) -> bool {
    let mut statement = chunk.trim();
    while statement.starts_with("//") || statement.starts_with("#[") {
        statement = statement
            .split_once('\n')
            .map_or("", |(_, rest)| rest)
            .trim();
    }
    (statement.starts_with("pub use") || statement.starts_with("pub(crate) use"))
        && statement.contains('*')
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
            assert!(
                !reexports_wildcard(statement),
                "{rel} re-exports with `*`: `{};`. Name each item instead, so the file shows what the feature offers.",
                statement.trim()
            );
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
fn the_tests_that_caught_a_mistake_are_still_there() {
    let list = read("docs/good-tests.md");
    let names: Vec<&str> = list
        .lines()
        .filter_map(|l| l.strip_prefix("| `")?.split_once('`'))
        .map(|(name, _)| name.rsplit("::").next().unwrap())
        .collect();
    assert!(names.len() > 30, "docs/good-tests.md lists its tests.");
    let tests: String = ["src", "tests/it"]
        .iter()
        .flat_map(|dir| rust_files(dir))
        .map(|(_, path)| fs::read_to_string(path).unwrap())
        .collect();
    for name in names {
        assert!(
            tests.contains(&format!("fn {name}(")),
            "docs/good-tests.md: `{name}` caught a real mistake, and it is gone. Put it back, or give the list its new name."
        );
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

/// The lines of every `run:` script in a workflow, and of every action's `script:`, each with its
/// line number: the key's own line, and for a block (`|`, `|-`, `>`, `>-` ...) the lines indented
/// under it.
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
        let Some(rest) = key
            .strip_prefix("run:")
            .or_else(|| key.strip_prefix("script:"))
        else {
            n += 1;
            continue;
        };
        out.push((n + 1, rest.to_string()));
        n += 1;
        // The block is what is indented past the key itself, which `- ` moves right.
        let column = line.len() - key.len();
        if rest.trim_start().starts_with(['|', '>']) {
            while n < lines.len() && (lines[n].trim().is_empty() || indent(lines[n]) > column) {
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
            assert!(
                !pastes_a_value(&line),
                "{rel}:{n}: a `run:` script reads a `${{{{ }}}}` value from its own text. Pass it in through the step's `env:` and read it as an environment variable."
            );
        }
    }
}

#[test]
fn every_workflow_names_its_rust_version() {
    // `stable` and `nightly` move under the project: a new Clippy lint or a broken nightly fails
    // a release that changed nothing. A named version moves only when a commit moves it.
    for (rel, path) in fs::read_dir(repo().join(".github/workflows"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.strip_prefix(repo()).unwrap().display().to_string(), p))
    {
        for (n, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
            let Some(toolchain) = line.trim().strip_prefix("toolchain:") else {
                continue;
            };
            assert!(
                names_a_rust_version(toolchain.trim()),
                "{rel}:{}: `toolchain: {}` moves by itself. Name a version, such as 1.100.0, or a dated nightly, such as nightly-2026-12-01.",
                n + 1,
                toolchain.trim()
            );
        }
    }
}

/// Whether a toolchain is a fixed version (`1.100.0`) or a dated nightly (`nightly-2026-12-01`).
fn names_a_rust_version(toolchain: &str) -> bool {
    let numbers = |s: &str, separator: char| {
        let split: Vec<&str> = s.split(separator).collect();
        split.len() == 3
            && split
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    numbers(toolchain, '.')
        || toolchain
            .strip_prefix("nightly-")
            .is_some_and(|date| numbers(date, '-'))
}

/// Whether a script line has a `${{ }}` value pasted into its text, however it is spaced. A
/// matrix value is no safer: the list can change, and `env:` costs one line.
fn pastes_a_value(line: &str) -> bool {
    line.contains("${{")
}

#[test]
fn scripts_find_the_windows_sdk_where_it_was_installed() {
    // The SDK can sit on another drive; its installer records where. A fixed C:\ path fails there.
    for rel in [
        "packaging/msix/build.ps1",
        "packaging/msix/sdk.ps1",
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

/// Cheap passwords are for tests only. They are turned on by the dev-dependency alone, which
/// cargo uses for test builds, and by no build command, so the app always has the full cost.
#[test]
fn cheap_test_passwords_are_only_turned_on_by_tests() {
    const NAME: &str = "cheap-test-passwords";
    let cargo = read("Cargo.toml");
    let mut section = "";
    let mut named = Vec::new();
    for line in cargo.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
        } else if line.contains(NAME) && !line.starts_with('#') {
            named.push((section, line));
        }
    }
    let dev = format!(
        "phone-backup = {{ path = \".\", default-features = false, features = [\"{NAME}\"] }}"
    );
    assert_eq!(
        named,
        [
            ("[features]", format!("{NAME} = []").as_str()),
            ("[dev-dependencies]", dev.as_str()),
        ],
        "Cargo.toml must name {NAME} only as a feature and in the one [dev-dependencies] line \
         that turns it on, so no normal or release build has it."
    );
    let mut files: Vec<String> = fs::read_dir(repo().join(".github/workflows"))
        .unwrap()
        .map(|e| {
            format!(
                ".github/workflows/{}",
                e.unwrap().file_name().to_string_lossy()
            )
        })
        .collect();
    files.extend([".cargo/config.toml".into(), "fuzz/Cargo.toml".into()]);
    for file in files {
        let text = read(&file);
        assert!(
            !text.contains(NAME) && !text.contains("--all-features"),
            "{file} turns on {NAME} or every feature: builds outside tests must keep the full password cost."
        );
    }
}

/// Tests on CI and Release override `.cargo/config.toml`'s local `PB_TEST_FLUSH = "no"`, so every
/// remote test run still flushes files to the drive.
#[test]
fn ci_and_release_tests_always_flush_to_the_drive() {
    let mut in_env = false;
    let mut local_off = false;
    for line in read(".cargo/config.toml").lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_env = trimmed == "[env]";
        } else if in_env && trimmed == "PB_TEST_FLUSH = \"no\"" {
            local_off = true;
        }
    }
    assert!(
        local_off,
        ".cargo/config.toml must keep local test runs in memory with `PB_TEST_FLUSH = \"no\"` under `[env]`."
    );
    for workflow in [
        ".github/workflows/ci.yml",
        ".github/workflows/phone.yml",
        ".github/workflows/release.yml",
    ] {
        let text = read(workflow);
        let mut top_env = false;
        let mut set_at_top = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            if indent == 0 {
                top_env = trimmed == "env:";
                if !trimmed.contains("PB_TEST_FLUSH:") {
                    continue;
                }
            }
            let Some((_, rest)) = trimmed.split_once("PB_TEST_FLUSH:") else {
                continue;
            };
            let value = rest
                .trim()
                .split([',', '}', '#'])
                .next()
                .unwrap_or("")
                .trim();
            assert_eq!(
                value, "\"yes\"",
                "{workflow}: every `PB_TEST_FLUSH` must be \"yes\", so no job or step turns flushing off."
            );
            if top_env || (indent == 0 && trimmed.starts_with("env:")) {
                set_at_top = true;
            }
        }
        assert!(
            set_at_top,
            "{workflow} must set `PB_TEST_FLUSH: \"yes\"` at the top level so remote test runs still flush every file."
        );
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
    for message in [
        "which is already released",
        "Run cargo build and commit Cargo.lock.",
    ] {
        let line = release
            .lines()
            .find(|l| l.contains(message))
            .unwrap_or_else(|| panic!("release.yml never says `{message}`."));
        assert!(
            line.trim_start().starts_with("if (") && line.contains("throw"),
            "release.yml mentions `{message}` outside a thrown check, so the release would go on."
        );
    }
    // cargo metadata lists every package of a workspace; the first need not be the app.
    assert!(
        !release.contains(".packages[0]")
            && release.contains("Where-Object name -eq 'phone-backup'"),
        "release.yml must take the version of the phone-backup package by its name."
    );
    // 2.1.1+abc is no Windows or Store version, and the [version] cast would fail on it unclearly.
    assert!(
        release.contains("if ($version.Contains('+'))"),
        "release.yml must refuse a version with build metadata (+...) in plain words."
    );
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

/// The jobs of ci.yml that build or test, and wait for no other job.
const HEAVY_JOBS: [&str; 11] = [
    "checks",
    "window-tests",
    "test-build",
    "windows-lint",
    "linux-tests",
    "linux-lint",
    "linux-coverage",
    "drive-tests",
    "linux-packages",
    "fuzz-build",
    "audit",
];

#[test]
fn phone_tests_run_on_every_push_that_changes_more_than_docs_the_site_or_readme() {
    // `**` first keeps a new folder tested unless it is left out by name; `docs/e2e-seed.sh`
    // stays after `!docs/**` because that script fills the phone before the tests run.
    let trigger = push_trigger(&read(".github/workflows/phone.yml"));
    let paths: Vec<&str> = trigger
        .iter()
        .skip_while(|l| l.as_str() != "paths:")
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        paths,
        vec![
            "- \"**\"",
            "- \"!docs/**\"",
            "- \"docs/e2e-seed.sh\"",
            "- \"!.github/site/**\"",
            "- \"!README.md\"",
        ],
        "phone.yml: `push: paths:` must match the exact allowed exclusion list so code changes always run the phone tests."
    );
}

#[test]
fn a_commit_is_checked_once_not_again_for_its_pull_request() {
    // The push of a branch runs these jobs. Its pull request ran them all a second time, on the
    // same commit. What has no push run, or leads to a release, must still run them here.
    let ci = read(".github/workflows/ci.yml");
    let want = "if: github.event_name != 'pull_request' || github.event.pull_request.head.repo.fork || github.base_ref == 'main' || startsWith(github.head_ref, 'dependabot/')";
    for name in HEAVY_JOBS {
        let (needs, cond) = needs_and_if(&job(&ci, name));
        assert!(
            needs.is_empty() && cond == want,
            "ci.yml: the `{name}` job must run on a pull request only from a fork or Dependabot, or into main: `{want}`."
        );
    }
    // The commit check reads a pull request's own range of commits, so it runs on both.
    // One of its steps has an `if:` of its own; the job must not.
    assert!(
        !job(&ci, "commits").iter().any(|l| l.starts_with("    if:")),
        "ci.yml: the `commits` job must run on every push and every pull request."
    );
}

/// The modules around each line, innermost first: every less-indented line above it that opens
/// a `mod`. Read in one pass from the top, as looking back from each line in turn took most of
/// the scenario tests' time.
fn mods_around_each<'a>(lines: &[&'a str]) -> Vec<Vec<&'a str>> {
    // The lines the next one may sit in, outermost first: each is indented more than the last.
    let mut open: Vec<(usize, Option<&'a str>)> = Vec::new();
    lines
        .iter()
        .map(|line| {
            let depth = indent(line);
            let around = open.iter().rev().filter(|(d, _)| *d < depth);
            let mods = around.filter_map(|(_, name)| *name).collect();
            if !line.trim().is_empty() {
                open.retain(|(d, _)| *d < depth);
                open.push((depth, enclosing_mod(&[line], depth + 1)));
            }
            mods
        })
        .collect()
}

/// The name of the function line `n` sits in, the innermost one.
fn fn_around<'a>(lines: &[&'a str], n: usize) -> &'a str {
    let depth = indent(lines[n]);
    lines[..n]
        .iter()
        .rev()
        .filter(|l| indent(l) < depth)
        .find_map(|l| {
            let rest = l.trim().split("fn ").nth(1)?;
            rest.split(['(', '<']).next()
        })
        .unwrap_or("")
}

/// Test code: all of a file under `tests/`, and the test modules of one under `src/`. Gives
/// each line's number, its text and the modules around it.
fn test_lines<'a>(rel: &str, text: &'a str) -> Vec<(usize, &'a str, Vec<&'a str>)> {
    let lines: Vec<&str> = text.lines().collect();
    mods_around_each(&lines)
        .into_iter()
        .enumerate()
        .filter_map(|(n, mods)| {
            let test = rel.starts_with("tests/")
                || mods.iter().any(|m| ["tests", "speed", "big"].contains(m));
            test.then(|| (n, lines[n], mods))
        })
        .collect()
}

/// Modules whose tests are slow or need a phone on purpose; `cargo medium` skips them.
const SLOW: [&str; 3] = ["on_phone", "speed", "big"];

/// Tests that wait on a real timer, and why nothing else will do.
const MAY_SLEEP: [(&str, &str, &str); 2] = [
    (
        "src/disk/staging.rs",
        "commit_waits_for_a_file_held_open_for_a_moment",
        "it stands in for antivirus holding a file for a moment: the retry under test runs on real time",
    ),
    (
        "src/app/sound.rs",
        "a_new_sound_cuts_off_the_last",
        "someone listens: each sound must play long enough to be heard",
    ),
];

/// Where test code sleeps, outside the slow modules and `MAY_SLEEP`.
fn test_sleeps(rel: &str, text: &str) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let sleep = concat!("thread::", "sleep");
    test_lines(rel, text)
        .into_iter()
        .filter(|(_, line, mods)| line.contains(sleep) && !mods.iter().any(|m| SLOW.contains(m)))
        .filter(|(n, ..)| {
            let name = fn_around(&all, *n);
            !MAY_SLEEP.iter().any(|(f, t, _)| *f == rel && *t == name)
        })
        .map(|(n, ..)| format!("{rel}:{}", n + 1))
        .collect()
}

#[test]
fn tests_do_not_wait_on_a_timer() {
    // A test that sleeps is slow, and flaky on a busy machine: wait on a count, a channel or
    // `job::Clock::Test` instead.
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let found = test_sleeps(&rel, &fs::read_to_string(&path).unwrap());
            assert!(
                found.is_empty(),
                "{found:?}: a test sleeps. Wait on what it is waiting for (a count, a channel, job::Clock::Test), or move it to `mod on_phone`, `mod speed` or `mod big`."
            );
        }
    }
}

#[test]
fn every_timer_a_test_may_wait_on_is_still_there() {
    for (rel, name, why) in MAY_SLEEP {
        assert!(!why.is_empty());
        assert!(
            read(rel).contains(&format!("fn {name}(")),
            "{rel} has no test `{name}` any more: take it out of MAY_SLEEP."
        );
    }
}

/// Where test code outside `on_phone` presses the app's Stop or Pause button, which every job
/// running in the same test run sees.
fn button_presses(rel: &str, text: &str) -> Vec<String> {
    test_lines(rel, text)
        .into_iter()
        .filter(|(_, line, mods)| {
            let store = concat!(".st", "ore(");
            (line.contains(&format!("STOP{store}")) || line.contains(&format!("PAUSE{store}")))
                && !mods.contains(&"on_phone")
        })
        .map(|(n, ..)| format!("{rel}:{}", n + 1))
        .collect()
}

#[test]
fn tests_do_not_press_the_shared_stop_or_pause() {
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let found = button_presses(&rel, &fs::read_to_string(&path).unwrap());
            assert!(
                found.is_empty(),
                "{found:?}: a test presses the app-wide Stop or Pause, so other tests' jobs stop or pause too. Give the code under test its own stop or pause (see protect_paused), and press that."
            );
        }
    }
}

/// Lines of `text` that declare a `static` Stop or Pause button, an `AtomicBool` that every
/// job would share. A counter of looks at Stop is no button.
fn shared_buttons(rel: &str, text: &str) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let Some((head, kind)) = line.split_once(':') else {
                return false;
            };
            if !kind.trim_start().starts_with("AtomicBool") {
                return false;
            }
            let words: Vec<&str> = head.split_whitespace().collect();
            let Some(at) = words.iter().position(|w| *w == "static") else {
                return false;
            };
            let name = words
                .get(at + 1)
                .map_or("", |n| n.trim_start_matches("mut "));
            let name = name.to_ascii_uppercase();
            name.contains("STOP") || name.contains("PAUSE")
        })
        .map(|(n, _)| format!("{rel}:{}", n + 1))
        .collect()
}

#[test]
fn stop_and_pause_belong_to_one_job_not_the_whole_app() {
    // A shared button reaches whatever job runs next, and a test that presses it stops every
    // other test's job: each job gets its own `job::Cancel` instead.
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let found = shared_buttons(&rel, &fs::read_to_string(&path).unwrap());
            assert!(
                found.is_empty(),
                "{found:?}: a Stop or Pause button is kept in a static, so every job shares it. Give each job its own job::Cancel."
            );
        }
    }
}

/// Each `on_phone` test in `text`, with whether it is ignored until a phone is set.
fn phone_tests(text: &str) -> Vec<(String, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let mods = mods_around_each(&lines);
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        if line.trim() != "#[test]" || !mods[n].contains(&"on_phone") {
            continue;
        }
        let rest = &lines[n + 1..];
        let Some(at) = rest.iter().position(|l| l.trim_start().starts_with("fn ")) else {
            continue;
        };
        let name = rest[at]
            .trim()
            .trim_start_matches("fn ")
            .split('(')
            .next()
            .unwrap_or("");
        let ignored = rest[..at]
            .iter()
            .any(|l| l.trim().starts_with("#[ignore = \"needs a phone"));
        out.push((name.to_string(), ignored));
    }
    out
}

#[test]
fn every_phone_test_waits_for_a_phone_and_has_a_checklist_step() {
    let checklist = read("docs/PHONE-CHECKLIST.md");
    let mut count = 0;
    for (rel, path) in rust_files("src") {
        for (name, ignored) in phone_tests(&fs::read_to_string(&path).unwrap()) {
            count += 1;
            assert!(
                ignored,
                "{rel}: `{name}` sits in `mod on_phone` but runs without a phone. Add #[ignore = \"needs a phone or emulator: set PB_E2E_SERIAL\"]."
            );
            assert!(
                checklist.contains(&format!("`{name}`")),
                "{rel}: `{name}` is not named in docs/PHONE-CHECKLIST.md. Name it in the step it checks, or in the table under step 4."
            );
        }
    }
    assert!(
        count > 0,
        "no phone tests found: the check reads the wrong files"
    );
}

/// Step numbers that appear more than once in a checklist.
fn repeated_steps(text: &str) -> Vec<u32> {
    let mut seen = std::collections::BTreeSet::new();
    let mut twice = Vec::new();
    for line in text.lines() {
        let Some((number, _)) = line.split_once(". ") else {
            continue;
        };
        if let Ok(n) = number.parse::<u32>()
            && !seen.insert(n)
        {
            twice.push(n);
        }
    }
    twice
}

#[test]
fn every_checklist_step_has_its_own_number() {
    let twice = repeated_steps(&read("docs/PHONE-CHECKLIST.md"));
    assert!(
        twice.is_empty(),
        "docs/PHONE-CHECKLIST.md numbers steps {twice:?} more than once. Number new steps after the last one."
    );
}

/// A step number and the tests its `[auto: ...]` mark names, or None for `[manual]`.
type Mark = (u32, Option<Vec<String>>);

/// Each checklist step's mark: None for `[manual]`, or the tests named by `[auto: `a`, `b`]`.
/// Steps with no mark, or a mark that names no test, come back in the second list.
fn step_marks(text: &str) -> (Vec<Mark>, Vec<u32>) {
    let (mut marked, mut unmarked) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let Some((number, rest)) = line.split_once(". ") else {
            continue;
        };
        let Ok(n) = number.parse::<u32>() else {
            continue;
        };
        if rest.starts_with("[manual] ") {
            marked.push((n, None));
            continue;
        }
        let names = rest
            .strip_prefix("[auto: ")
            .and_then(|r| r.split_once("] "))
            .map(|(inside, _)| {
                inside
                    .split(", ")
                    .map(|n| n.strip_prefix('`')?.strip_suffix('`').map(String::from))
                    .collect::<Option<Vec<String>>>()
            });
        match names {
            Some(Some(names)) if names.iter().all(|n| !n.is_empty() && !n.contains('`')) => {
                marked.push((n, Some(names)));
            }
            _ => unmarked.push(n),
        }
    }
    (marked, unmarked)
}

/// What `.github/workflows/phone.yml` leaves out of the emulator run: test names, and modules
/// as the file that holds them (`backup::mtp::` is src/backup/mtp.rs).
fn skipped_on_emulators(workflow: &str) -> (Vec<String>, Vec<String>) {
    let (mut names, mut files) = (Vec::new(), Vec::new());
    let mut words = workflow.split_whitespace();
    while let Some(word) = words.next() {
        if word != "--skip" {
            continue;
        }
        let Some(skip) = words.next() else { break };
        match skip.strip_suffix("::") {
            Some(module) => files.push(format!("src/{}.rs", module.replace("::", "/"))),
            None => names.push(skip.to_string()),
        }
    }
    (names, files)
}

#[test]
fn every_checklist_step_is_marked_auto_or_manual() {
    let checklist = read("docs/PHONE-CHECKLIST.md");
    let (marked, unmarked) = step_marks(&checklist);
    assert!(
        unmarked.is_empty(),
        "docs/PHONE-CHECKLIST.md steps {unmarked:?} have no mark. Start each step with `[manual] ` or with `[auto: `test_name`] ` naming the tests that check all of it."
    );
    assert!(marked.len() > 100, "the check reads the wrong file");
    let (skip_names, skip_files) = skipped_on_emulators(&read(".github/workflows/phone.yml"));
    let mut tests = BTreeMap::new();
    for dir in ["src", "tests"] {
        for (rel, path) in rust_files(dir) {
            let text = fs::read_to_string(&path).unwrap();
            let phone: Vec<String> = phone_tests(&text).into_iter().map(|t| t.0).collect();
            for line in text.lines() {
                let Some(name) = line
                    .trim()
                    .strip_prefix("fn ")
                    .and_then(|l| l.strip_suffix("() {"))
                else {
                    continue;
                };
                let on_emulator = !phone.iter().any(|p| p == name)
                    || !(skip_files.contains(&rel) || skip_names.iter().any(|s| s == name));
                tests.insert(name.to_string(), (rel.clone(), on_emulator));
            }
        }
    }
    for (step, names) in marked {
        for name in names.into_iter().flatten() {
            let Some((rel, on_emulator)) = tests.get(&name) else {
                panic!("docs/PHONE-CHECKLIST.md step {step} names `{name}`, which is not a test.");
            };
            assert!(
                on_emulator,
                "docs/PHONE-CHECKLIST.md step {step} is marked auto with `{name}` ({rel}), but .github/workflows/phone.yml skips it. Mark the step [manual]."
            );
        }
    }
}

/// The lints that keep the app writing through src/disk and reporting problems in place of
/// panics (clippy.toml, Cargo.toml).
const GUARDED: [&str; 4] = ["disallowed_methods", "unwrap_used", "expect_used", "panic"];

/// How many times the app sets a guarded lint aside today. Lower it when an exception goes;
/// raising it needs the owner's yes.
const EXCEPTIONS: usize = 12;

/// Where tests may set the guarded lints aside: test builds write their made-up files plainly.
const TEST_ALLOWS: [&str; 3] = ["src/lib.rs", "src/app/main.rs", "tests/it/main.rs"];

/// An `expect` of guarded lints: its line, the lints, and whether it gives a reason.
type Exception = (usize, Vec<&'static str>, bool);

/// The guarded lints each `expect` attribute in `text` sets aside, and whether it gives a
/// reason; and the line of every `allow` of a guarded lint.
fn lint_exceptions(text: &str) -> (Vec<Exception>, Vec<usize>) {
    let lines: Vec<&str> = text.lines().collect();
    let (mut expects, mut allows) = (Vec::new(), Vec::new());
    for (n, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let opens = |word: &str| {
            t.starts_with(&format!("#[{word}(")) || t.starts_with(&format!("#![{word}("))
        };
        let attr = || {
            let end = lines[n..]
                .iter()
                .position(|l| l.trim_end().ends_with(")]"))
                .unwrap_or(0);
            lines[n..=n + end].join(" ")
        };
        let named = |attr: &str| -> Vec<&'static str> {
            let words: Vec<&str> = attr
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .collect();
            GUARDED
                .into_iter()
                .filter(|lint| words.contains(&format!("clippy::{lint}").as_str()))
                .collect()
        };
        if opens("expect") {
            let attr = attr();
            let lints = named(&attr);
            if !lints.is_empty() {
                expects.push((n + 1, lints, attr.contains("reason = \"")));
            }
        } else if (opens("allow") || t.contains("allow(clippy::")) && !named(&attr()).is_empty() {
            allows.push(n + 1);
        }
    }
    (expects, allows)
}

#[test]
fn the_app_sets_its_guarded_lints_aside_no_more_than_before() {
    let mut files = rust_files("src");
    files.push(("build.rs".into(), repo().join("build.rs")));
    files.push(("tests/it/main.rs".into(), repo().join("tests/it/main.rs")));
    let mut count = 0;
    for (rel, path) in files {
        let (expects, allows) = lint_exceptions(&fs::read_to_string(&path).unwrap());
        for (line, lints, reason) in expects {
            assert!(
                reason,
                "{rel}:{line}: an #[expect] of {lints:?} gives no reason. Say why this place may do it."
            );
            count += lints.len();
        }
        for line in allows {
            assert!(
                TEST_ALLOWS.contains(&rel.as_str()),
                "{rel}:{line}: a guarded lint is turned off with `allow`. Use #[expect(..., reason = \"...\")] on the one statement, so it is counted and fails once it is not needed."
            );
        }
    }
    assert!(
        count <= EXCEPTIONS,
        "The app now sets a guarded lint aside {count} times, more than the {EXCEPTIONS} allowed. Use src/disk's writers and return errors in place of new exceptions."
    );
    assert!(
        count == EXCEPTIONS,
        "Exceptions went down to {count}. Lower EXCEPTIONS in tests/it/layout.rs to {count}, so they cannot come back."
    );
}

/// The files outside src/disk whose `expect` attributes set the write ban aside.
fn plain_writes_outside_disk(files: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for (rel, text) in files {
        if rel.starts_with("src/disk/") || TEST_ALLOWS.contains(&rel.as_str()) {
            continue;
        }
        let (expects, _) = lint_exceptions(text);
        for (line, lints, _) in expects {
            if lints.contains(&"disallowed_methods") {
                found.push(format!("{rel}:{line}"));
            }
        }
    }
    found
}

#[test]
fn only_src_disk_writes_files_plainly() {
    let files: Vec<(String, String)> = rust_files("src")
        .into_iter()
        .map(|(rel, path)| (rel, fs::read_to_string(path).unwrap()))
        .collect();

    let found = plain_writes_outside_disk(&files);

    assert!(
        found.is_empty(),
        "{found:?} write, copy, move or link files plainly. Use disk::write_whole, disk::Staged, disk::copy_whole, disk::rename_patiently or disk::link, so a crash never leaves a half file."
    );
}

/// The lines of the `name:` job in a workflow, up to the next job.
fn job<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines
        .iter()
        .position(|l| l.trim_end() == format!("  {name}:"))
    else {
        return Vec::new();
    };
    lines[start + 1..]
        .iter()
        .take_while(|l| l.trim().is_empty() || indent(l) > 2 || l.trim_start().starts_with('#'))
        .copied()
        .collect()
}

/// The jobs a job waits for (`needs: [a, b]`), and the text of its `if:`.
fn needs_and_if(job: &[&str]) -> (Vec<String>, String) {
    let needs = job
        .iter()
        .find_map(|l| l.trim().strip_prefix("needs:"))
        .map(|n| {
            n.trim()
                .trim_matches(|c| c == '[' || c == ']')
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let cond = match job.iter().position(|l| l.trim().starts_with("if:")) {
        Some(at) => job[at..]
            .iter()
            .take_while(|l| *l == &job[at] || indent(l) > indent(job[at]))
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    };
    (needs, cond)
}

/// What a release must pass before anything is published. Taking one away needs the owner's yes.
const RELEASE_GATES: [&str; 6] = [
    "release",
    "windows-tests",
    "linux-tests",
    "audit",
    "phone",
    "fuzz-build",
];

#[test]
fn nothing_is_published_until_every_release_check_passed() {
    let release = read(".github/workflows/release.yml");
    let (needs, cond) = needs_and_if(&job(&release, "publish"));
    for gate in RELEASE_GATES {
        assert!(
            job(&release, gate)
                .iter()
                .any(|l| l.trim().starts_with("runs-on:") || l.trim().starts_with("uses:")),
            "release.yml has no `{gate}` job, which a release must pass."
        );
        assert!(
            needs.iter().any(|n| n == gate),
            "release.yml: publish does not wait for `{gate}`. Every release check must be in its `needs:`."
        );
        assert!(
            cond.contains(&format!("needs.{gate}.result == 'success'")),
            "release.yml: publish's `if:` does not require `{gate}` to succeed. It runs with always(), so a failed check would not stop it."
        );
    }
    assert!(
        needs.iter().any(|n| n == "store-check")
            && cond.contains("needs.store-check.result == 'success'"),
        "release.yml: publish must wait for the Store package checks."
    );
    assert!(
        job(&release, "phone")
            .iter()
            .any(|l| l.trim() == "uses: ./.github/workflows/phone.yml"),
        "release.yml: the `phone` job must run the emulator tests in phone.yml."
    );
    assert!(
        read(".github/workflows/phone.yml")
            .lines()
            .any(|l| l.trim_end() == "  workflow_call:"),
        "phone.yml must be callable (`workflow_call:`) so Release can run it."
    );
    assert!(
        job(&release, "release")
            .iter()
            .any(|l| l.contains("gradlew.bat -p companion test ")),
        "release.yml must run the phone helper's tests before it builds the helper."
    );
    let build = job(&release, "release");
    let built = build
        .iter()
        .position(|l| l.trim() == "run: cargo build --locked --release");
    let checked = build
        .iter()
        .position(|l| l.contains("PB_FIXTURE: unknown word"));
    assert!(
        matches!((built, checked), (Some(b), Some(c)) if c > b),
        "release.yml must check, after `cargo build --release`, that the exe holds no test data, as ci.yml does."
    );
    let store = job(&release, "store-check");
    assert!(
        store.iter().any(|l| l.contains("'resources.pri'"))
            && store
                .iter()
                .any(|l| l.contains("Assets/Square44x44Logo.targetsize-")),
        "release.yml: store-check must check that the package has resources.pri and its taskbar icons, as ci.yml does."
    );
}

#[test]
fn a_release_runs_the_ignored_tests() {
    // The slow, big-file, internet and 100,000-case tests are ignored on every push and run
    // only before a release. The sound test needs a speaker, which a hosted runner has not, and the
    // tests across systems need the other system's CI job.
    let release = read(".github/workflows/release.yml");
    let want = "cargo test --locked --no-fail-fast -- --include-ignored --skip on_phone:: --skip speed:: --skip a_new_sound_cuts_off_the_last --skip restore::across_systems::";
    assert!(
        job(&release, "windows-tests")
            .iter()
            .any(|l| l.trim() == format!("run: \"{want}\"")),
        "release.yml: the windows-tests job must run the ignored tests: `{want}`."
    );
}

#[test]
fn every_test_a_drive_job_leaves_out_is_still_there() {
    // A test renamed or moved would run again on drives that cannot hold what it needs, or a
    // misspelt name would leave it running: either way the drive job's list must follow.
    let ci = read(".github/workflows/ci.yml");
    let skipped: Vec<&str> = job(&ci, "real-drives")
        .iter()
        .filter_map(|l| l.trim().strip_prefix("--skip "))
        .collect();
    assert!(
        skipped.len() > 50,
        "ci.yml: the drive jobs leave out the tests FAT and exFAT drives cannot run."
    );
    let tests: String = ["src", "tests/it"]
        .iter()
        .flat_map(|dir| rust_files(dir))
        .map(|(_, path)| fs::read_to_string(path).unwrap())
        .collect();
    for name in skipped {
        let last = name.rsplit("::").next().unwrap();
        assert!(
            tests.contains(&format!("fn {last}(")),
            "ci.yml: a drive job leaves out `{name}`, which is no longer a test. Use its new name, or take it off the list."
        );
    }
}

#[test]
fn linux_runs_the_slow_and_download_tests_windows_runs() {
    // Only CI's across-systems job gives those two tests the other system's folders.
    let release = read(".github/workflows/release.yml");
    let want = "cargo test --locked --no-fail-fast -- --include-ignored --skip on_phone:: --skip speed:: --skip a_new_sound_cuts_off_the_last --skip restore::across_systems::";
    assert!(
        job(&release, "linux-tests")
            .iter()
            .any(|l| l.trim() == want),
        "release.yml: the Linux tests must run the ignored tests too, as the Windows build does: `{want}`."
    );
    let test = "--lib -- --ignored phone::setup::tests::online::downloads_google_adb";
    let ci = read(".github/workflows/ci.yml");
    for (name, build) in [("checks", " --no-default-features"), ("linux-tests", "")] {
        let download = format!("run: cargo test --locked{build} {test}");
        assert!(
            job(&ci, name).iter().any(|l| l.trim() == download),
            "ci.yml: the `{name}` job must try the app's adb download on its system: `{download}`."
        );
    }
}

#[test]
fn the_two_windows_test_jobs_together_run_every_test() {
    // `cargo test` runs the library's, the window program's, the scenario and the documentation
    // tests. Windows runs them in two jobs, and one test in a step of its own: what is named in
    // none of them, or by a name no test has any more, would just stop running.
    const ALONE: &str = "a_backup_with_a_long_path_inside_is_deleted_whole_or_left_whole";
    let cargo = "run: cargo test --locked";
    let alone = format!("library::manage::tests::{ALONE}");
    let ci = read(".github/workflows/ci.yml");
    for (name, run) in [
        (
            "checks",
            format!(
                "{cargo} --no-default-features --lib --test it --no-fail-fast -- --skip {alone}"
            ),
        ),
        (
            "checks",
            format!("{cargo} --no-default-features --lib -- --exact {alone}"),
        ),
        ("checks", format!("{cargo} --no-default-features --doc")),
        ("window-tests", format!("{cargo} --bins --no-fail-fast")),
    ] {
        assert!(
            job(&ci, name).iter().any(|l| l.trim() == run),
            "ci.yml: the `{name}` job must have `{run}`."
        );
    }
    assert!(
        read("src/library/manage.rs").contains(&format!("fn {ALONE}()")),
        "ci.yml runs `{alone}` in a step of its own, and it is no longer a test. Use its new name there and here."
    );
}

#[test]
fn main_waits_for_the_windows_tests_and_lint() {
    // Branch protection on main asks for one check, "Windows checks". Without it, or without one
    // of the jobs it waits for, a merge would go ahead past a failed test, build or lint. The
    // build job runs the phone helper's own tests.
    let ci = read(".github/workflows/ci.yml");
    let gate = job(&ci, "windows");
    let (needs, cond) = needs_and_if(&gate);
    assert!(
        gate.iter().any(|l| l.trim() == "name: Windows checks")
            && needs == ["checks", "window-tests", "test-build", "windows-lint"]
            && cond.starts_with("if: always() && (github.event_name != 'pull_request' ||"),
        "ci.yml: the `windows` job, \"Windows checks\", must run whenever `checks`, `window-tests`, `test-build` and `windows-lint` do, also when one failed, and wait for all four."
    );
    for result in [
        "test \"$TESTS\" = success",
        "test \"$WINDOW\" = success",
        "test \"$BUILD\" = success",
        "test \"$LINT\" = success",
    ] {
        assert!(
            gate.iter().any(|l| l.trim() == result),
            "ci.yml: \"Windows checks\" must fail unless all four jobs passed: `{result}`."
        );
    }
}

/// What goes into the released files besides `src/`: each change to one must start a release.
const RELEASE_INPUTS: [&str; 10] = [
    "src/**",
    "companion/**",
    "assets/**",
    "vendor/**",
    "build/**",
    "packaging/**",
    "build.rs",
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
];

#[test]
fn a_change_to_anything_the_release_is_built_from_starts_a_release() {
    let release = read(".github/workflows/release.yml");
    let trigger = push_trigger(&release);
    for input in RELEASE_INPUTS {
        assert!(
            trigger.iter().any(|l| *l == format!("- \"{input}\"")),
            "release.yml: `push: paths:` leaves out \"{input}\", so a merge that changes only it publishes nothing."
        );
    }
}

#[test]
fn a_release_runs_every_check_ci_runs_on_the_code() {
    let release = read(".github/workflows/release.yml");
    let build = job(&release, "windows-tests");
    assert!(
        build
            .iter()
            .any(|l| l.trim() == "CLIPPY_CONF_DIR: clippy/backup-paths"),
        "release.yml must run the check of paths inside backups (CLIPPY_CONF_DIR: clippy/backup-paths), as ci.yml does."
    );
    for check in [
        "run: cargo fmt --all -- --check",
        "run: cargo clippy --locked --all-targets -- -D warnings",
    ] {
        assert!(
            build.iter().any(|l| l.trim() == check),
            "release.yml: the windows-tests job must run `{check}`, as ci.yml does."
        );
    }
    for rel in [".github/workflows/ci.yml", ".github/workflows/release.yml"] {
        assert!(
            read(rel)
                .lines()
                .any(|l| l.trim() == "run: cargo audit --file fuzz/Cargo.lock"),
            "{rel} must check fuzz/Cargo.lock for advisories too: `run: cargo audit --file fuzz/Cargo.lock`."
        );
    }
}

#[test]
fn the_gradle_download_is_checked_against_its_checksum() {
    // validateDistributionUrl only checks the address. Without the checksum, whatever that address
    // serves builds the phone helper.
    let wrapper = read("companion/gradle/wrapper/gradle-wrapper.properties");
    let sum = wrapper
        .lines()
        .find_map(|l| l.strip_prefix("distributionSha256Sum="))
        .unwrap_or_default();
    assert!(
        sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()),
        "companion/gradle/wrapper/gradle-wrapper.properties needs `distributionSha256Sum=` with the sha256 that services.gradle.org gives for the distributionUrl's file."
    );
}

/// The names in fuzz.yml's list of targets, `target: [a, b]`.
fn fuzzed_weekly(text: &str) -> Vec<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("target: [")?.strip_suffix(']'))
        .into_iter()
        .flat_map(|names| names.split(','))
        .map(|name| name.trim().to_string())
        .collect()
}

#[test]
fn every_fuzz_target_is_built_on_every_push_and_run_weekly() {
    let files: Vec<String> = rust_files("fuzz/fuzz_targets")
        .iter()
        .map(|(_, path)| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    let mut built: Vec<String> = read("fuzz/Cargo.toml")
        .lines()
        .filter_map(|l| {
            l.strip_prefix("path = \"fuzz_targets/")?
                .strip_suffix(".rs\"")
        })
        .map(String::from)
        .collect();
    built.sort();
    let mut weekly = fuzzed_weekly(&read(".github/workflows/fuzz.yml"));
    weekly.sort();

    assert_eq!(
        built, files,
        "fuzz/Cargo.toml needs one [[bin]] for each file in fuzz/fuzz_targets/; a file without one is never built."
    );
    assert_eq!(
        weekly, files,
        "fuzz.yml's `target: [...]` must name each file in fuzz/fuzz_targets/; one left out is never run."
    );
    assert!(
        job(&read(".github/workflows/ci.yml"), "fuzz-build")
            .iter()
            .any(|l| l.trim() == "run: cargo check --manifest-path fuzz/Cargo.toml --bins"),
        "ci.yml needs a `fuzz-build` job that builds every fuzz target."
    );
}

/// Each crate's versions in a Cargo.lock, by name.
fn locked(text: &str) -> BTreeMap<&str, Vec<&str>> {
    let mut out: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    for pair in lines.windows(2) {
        if let (Some(name), Some(version)) = (
            pair[0].strip_prefix("name = \""),
            pair[1].strip_prefix("version = \""),
        ) {
            let entry = out.entry(name.trim_end_matches('"')).or_default();
            entry.push(version.trim_end_matches('"'));
            entry.sort_unstable();
        }
    }
    out
}

/// Crates fuzz/Cargo.lock holds at a version Cargo.lock does not, the app's own aside. The fuzz
/// targets build without the window crates, so an older copy only they need may be missing.
fn lock_drift(app: &str, fuzz: &str) -> Vec<String> {
    let (app, fuzz) = (locked(app), locked(fuzz));
    app.iter()
        .filter(|(name, _)| **name != "phone-backup")
        .filter_map(|(name, versions)| {
            let other = fuzz.get(name)?;
            other.iter().any(|v| !versions.contains(v)).then(|| {
                format!("{name}: {versions:?} in Cargo.lock, {other:?} in fuzz/Cargo.lock")
            })
        })
        .collect()
}

#[test]
fn the_fuzz_targets_lock_the_same_crate_versions_as_the_app() {
    // The fuzz targets try the parsers as they ship. A crate a version behind in fuzz/Cargo.lock
    // is fuzzed as it no longer ships.
    let drift = lock_drift(&read("Cargo.lock"), &read("fuzz/Cargo.lock"));
    assert!(
        drift.is_empty(),
        "fuzz/Cargo.lock has other versions than Cargo.lock:\n{}\nCopy Cargo.lock over fuzz/Cargo.lock, run `cargo check --manifest-path fuzz/Cargo.toml --bins` and commit fuzz/Cargo.lock.",
        drift.join("\n")
    );
}

/// Coverage is there to read. Making it stop anything is the owner's choice.
#[test]
fn every_push_reports_line_coverage_and_is_never_stopped_by_it() {
    let ci = read(".github/workflows/ci.yml");
    let linux = job(&ci, "linux-tests");
    let has = |want: &str| linux.iter().any(|l| l.trim() == want);
    assert!(
        has("run: cargo test --locked --no-fail-fast"),
        "ci.yml: the Linux tests must also run without coverage, so a problem with the coverage tool never hides a failed test."
    );

    let coverage = job(&ci, "linux-coverage");
    let step: Vec<&str> = coverage
        .iter()
        .skip_while(|l| l.trim() != "- name: Report line coverage")
        .map(|l| l.trim())
        .collect();
    assert!(
        step.iter().any(|l| l.starts_with("cargo llvm-cov "))
            && step.iter().any(|l| l.contains("GITHUB_STEP_SUMMARY")),
        "ci.yml: the `linux-coverage` job must put a line-coverage figure on the page of each run."
    );
    assert!(
        step.iter()
            .any(|l| l.contains("--ignore-filename-regex '/src/(app/|")),
        "ci.yml: the figure is for the library; cargo builds the window program beside the scenario tests, so src/app/ must be left out."
    );
    assert!(
        step.contains(&"continue-on-error: true") && !ci.contains("--fail-under"),
        "ci.yml: coverage is a report; it must not fail a run."
    );
}

#[test]
fn the_linux_usb_rule_gives_the_person_at_the_computer_every_phones_usb_debugging() {
    let rule = read("packaging/linux/70-phone-backup.rules");
    let lines: Vec<&str> = rule
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .collect();
    assert_eq!(
        lines,
        [
            r#"SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ENV{ID_USB_INTERFACES}=="*:ff4201:*", TAG+="uaccess""#
        ],
        "packaging/linux/70-phone-backup.rules must give the uaccess tag to every USB device with \
         adb's interface (class ff, subclass 42, protocol 01), and do nothing else: no group, no \
         mode open to every account."
    );
    // The tag only works when it is set before the system's 73-seat-late.rules applies it, and
    // the system runs rules in the order of their file names.
    let rules: Vec<String> = std::fs::read_dir(repo().join("packaging/linux"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".rules"))
        .collect();
    assert_eq!(rules, ["70-phone-backup.rules"]);
    assert!(rules[0].as_str() < "73-seat-late.rules");
    assert!(
        read("packaging/linux/README.md").contains("70-phone-backup.rules"),
        "packaging/linux/README.md says where the rule goes."
    );
}

#[test]
fn the_guide_installs_on_linux_with_the_download_pages_commands() {
    // The README sends Linux users to the guide, which starts with the download.
    let download = read("docs/download.html");
    let guide = read("docs/guide.html");
    let commands: Vec<&str> = download
        .split("<code>")
        .skip(1)
        .filter_map(|c| c.split("</code>").next())
        .filter(|c| c.starts_with("sudo apt install ") || c.starts_with("sudo dnf install "))
        .collect();
    assert_eq!(
        commands.len(),
        2,
        "docs/download.html gives the apt and the dnf command."
    );
    for command in commands {
        assert!(
            guide.contains(&format!("<code>{command}</code>")),
            "docs/guide.html must install the Linux package as docs/download.html does: `{command}`."
        );
    }
}

#[test]
fn installing_the_linux_packages_wakes_only_phones_with_usb_debugging() {
    // An "add" event for every USB device runs every other program's plug-in rules again.
    let rule = read("packaging/linux/70-phone-backup.rules");
    let interfaces = rule
        .split("ENV{ID_USB_INTERFACES}==\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the rule matches ID_USB_INTERFACES");
    let wanted = format!(
        "udevadm trigger --subsystem-match=usb --property-match='ID_USB_INTERFACES={interfaces}' --action=change"
    );
    let build = read("packaging/linux/build.sh");
    let triggers: Vec<&str> = build
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("udevadm trigger"))
        .collect();
    assert_eq!(
        triggers.len(),
        2,
        "packaging/linux/build.sh: the .deb and the .rpm each wake the phones already plugged in."
    );
    for line in triggers {
        assert!(
            line.starts_with(&wanted),
            "packaging/linux/build.sh: `{line}` must be `{wanted}`, so only devices the rule is for get an event, and no other device's plug-in rules run again."
        );
    }
}

#[test]
fn the_linux_packages_and_the_website_name_the_same_oldest_systems() {
    // glibc 2.39 is what Ubuntu 24.04 (and Linux Mint 22 on it) and Fedora 40 came with; Debian
    // 12 had 2.36, so Debian starts at 13. A new floor needs new names here and on the website.
    let (glibc, systems) = (
        "2.39",
        "Ubuntu 24.04, Linux Mint 22, Debian 13, Fedora 40 or newer",
    );
    let build = read("packaging/linux/build.sh");
    let lines: Vec<&str> = build.lines().collect();
    assert!(
        lines.contains(&format!("glibc_floor={glibc}").as_str()),
        "packaging/linux/build.sh must refuse a program that needs a glibc newer than {glibc}: `glibc_floor={glibc}`."
    );
    for (field, wanted) in [
        ("Depends:", format!("libc6 (>= {glibc})")),
        ("Requires:", format!("glibc >= {glibc}")),
    ] {
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(field) && l.contains(&wanted)),
            "packaging/linux/build.sh: the package's `{field}` line must ask for `{wanted}`, the glibc the website names."
        );
    }
    for rel in [
        "README.md",
        "docs/download.html",
        "docs/index.html",
        "docs/faq.html",
    ] {
        assert!(
            read(rel).contains(systems),
            "{rel} must name the oldest Linux systems the packages install on: \"{systems}\"."
        );
    }
}

#[test]
fn the_linux_menu_entry_starts_the_app_under_the_windows_own_app_id() {
    let lifecycle = read("src/app/lifecycle.rs");
    let id = lifecycle
        .lines()
        .find_map(|l| l.strip_prefix("pub(crate) const APP_ID: &str = \""))
        .and_then(|l| l.strip_suffix("\";"))
        .expect("src/app/lifecycle.rs names the app id in APP_ID");
    let entry = read(&format!("packaging/linux/{id}.desktop"));
    let lines: Vec<&str> = entry.lines().collect();
    for wanted in [
        "[Desktop Entry]",
        "Type=Application",
        "Name=Phone Backup",
        "Exec=phone-backup",
        &format!("Icon={id}"),
        &format!("StartupWMClass={id}"),
        "Terminal=false",
    ] {
        assert!(
            lines.contains(&wanted),
            "packaging/linux/{id}.desktop must have the line `{wanted}`: the dock matches the \
             window to its menu entry and icon by the app id."
        );
    }
}

#[test]
fn the_store_app_check_passes_only_on_an_explicit_pass() {
    let wack = read("packaging/msix/wack.ps1");
    assert!(
        wack.contains("if ($overall -ne 'PASS')"),
        "packaging/msix/wack.ps1 must fail unless the overall result is PASS, so a cancelled or broken run fails too."
    );
    assert!(
        !wack.contains("$overall -eq 'FAIL'"),
        "packaging/msix/wack.ps1 still fails only on FAIL."
    );
    assert!(
        wack.contains("WindowsBuiltInRole]::Administrator"),
        "packaging/msix/wack.ps1 must stop at once when it is not run as an administrator, as appcert.exe needs."
    );
    assert!(
        wack.contains("$appcertExit = $LASTEXITCODE") && wack.contains("if ($appcertExit -ne 0)"),
        "packaging/msix/wack.ps1 must fail when appcert.exe itself fails, also when run by hand."
    );
}

/// Places in `files` that tell a job's reasons apart by their words: a copy of a reason's words
/// outside `src/job.rs`, a reason turned into words and then compared, or one of the old text
/// constants back again.
fn reasons_told_by_words(files: &[(String, String)], reasons: &[String]) -> Vec<String> {
    let compares = ["==", "!=", "starts_with(", "ends_with(", "contains("];
    let olds =
        ["LOCKED", "STOPPED", "DISCONNECTED", "STALLED_PHONE"].map(|n| format!("const {n}:"));
    let mut found = Vec::new();
    for (rel, text) in files {
        if rel == "src/job.rs" {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            let copied = reasons.iter().any(|r| line.contains(r.as_str()));
            let worded = line.contains("JobError::")
                && (line.contains(".to_string()") || line.contains("String::from("))
                && compares.iter().any(|c| line.contains(c));
            let old = olds.iter().any(|o| line.contains(o.as_str()));
            if copied || worded || old {
                found.push(format!("{rel}:{}", n + 1));
            }
        }
    }
    found
}

#[test]
fn a_jobs_reason_is_told_by_its_kind_not_its_words() {
    use phone_backup::job::JobError;
    let reasons: Vec<String> = [
        JobError::Stopped,
        JobError::Disconnected,
        JobError::Stalled,
        JobError::Locked,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let files: Vec<(String, String)> = ["src", "tests"]
        .into_iter()
        .flat_map(rust_files)
        .map(|(rel, path)| (rel, fs::read_to_string(path).unwrap()))
        .collect();

    let found = reasons_told_by_words(&files, &reasons);

    assert!(
        found.is_empty(),
        "{found:?} tell a job's reason by its words, which change. Match on job::JobError instead."
    );
}

/// The only places in `src` that may catch a panic: the job's own edge, which turns a panic into
/// a line for the window, and the picture decoder, a library that may panic on a broken file.
/// Anything else that must happen after a panic, such as giving a phone setting back, is a
/// guard whose `Drop` does it, so no one has to remember to.
const MAY_CATCH_PANICS: [&str; 2] = ["src/app/jobs.rs", "src/tools/heic.rs"];

/// Places in `files` that catch a panic outside `MAY_CATCH_PANICS`.
fn panics_caught(files: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for (rel, text) in files {
        if MAY_CATCH_PANICS.contains(&rel.as_str()) {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            if line.contains(concat!("catch", "_unwind")) {
                found.push(format!("{rel}:{}", n + 1));
            }
        }
    }
    found
}

#[test]
fn only_the_jobs_edge_and_the_decoder_catch_a_panic() {
    let files: Vec<(String, String)> = rust_files("src")
        .into_iter()
        .map(|(rel, path)| (rel, fs::read_to_string(path).unwrap()))
        .collect();

    let found = panics_caught(&files);

    assert!(
        found.is_empty(),
        "{found:?} catch a panic. Put what must happen after one in a guard's Drop instead."
    );
}

/// Code that reads what a phone or a backup holds, where any number can be too big and any
/// place can be missing. Each refuses unchecked arithmetic, indexing and narrowing casts.
const PARSERS: [&str; 7] = [
    "src/backup/mod.rs",
    "src/disk/bytes.rs",
    "src/disk/path.rs",
    "src/export/mod.rs",
    "src/password/crypt.rs",
    "src/phone/helper.rs",
    "src/restore/items.rs",
];

const CHECKED: [&str; 3] = [
    "clippy::arithmetic_side_effects",
    "clippy::indexing_slicing",
    "clippy::cast_possible_truncation",
];

/// The lints named inside a `warn(...)`, `deny(...)` or `forbid(...)` group of an inner
/// attribute, leaving out `allow(...)` and lint names in comments.
fn add_checked_lints(attr: &str, out: &mut String) {
    for level in ["warn", "deny", "forbid"] {
        let mut at = 0;
        while let Some(found) = attr[at..].find(level) {
            let i = at + found;
            at = i + level.len();
            let boundary = i == 0
                || !(attr.as_bytes()[i - 1].is_ascii_alphanumeric()
                    || attr.as_bytes()[i - 1] == b'_');
            let Some(rest) = attr[at..].strip_prefix('(') else {
                continue;
            };
            let mut depth = 1usize;
            let mut end = None;
            for (j, b) in rest.bytes().enumerate() {
                match b {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(j) = end {
                if boundary {
                    out.push_str(&rest[..j]);
                    out.push('\n');
                }
                at = at + 1 + j;
            }
        }
    }
}

/// `text` without its `/* ... */` block comments.
fn without_block_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("/*") {
        out.push_str(before);
        match after.split_once("*/") {
            Some((_, after)) => rest = after,
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The checks in `CHECKED` that a module's own lint attribute, the `#![...]` before its first
/// item, leaves out.
fn unchecked(text: &str) -> Vec<&'static str> {
    let head: String = text
        .lines()
        .take_while(|l| !l.starts_with("use ") && !l.starts_with("pub ") && !l.starts_with("mod "))
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let head = without_block_comments(&head);
    let mut checked = String::new();
    let mut rest = head.as_str();
    while let Some((_, after)) = rest.split_once("#![") {
        let Some(end) = after.find(']') else {
            break;
        };
        add_checked_lints(&after[..end], &mut checked);
        rest = &after[end + 1..];
    }
    let checked: Vec<&str> = checked
        .split(|c: char| c == ',' || c.is_whitespace() || c == '(' || c == ')')
        .filter(|token| !token.is_empty())
        .collect();
    CHECKED
        .into_iter()
        .filter(|lint| !checked.iter().any(|token| token == lint))
        .collect()
}

#[test]
fn code_that_reads_phones_and_backups_refuses_unchecked_numbers() {
    for rel in PARSERS {
        let missing = unchecked(&read(rel));
        assert!(
            missing.is_empty(),
            "{rel} no longer refuses {missing:?}. Use checked or saturating arithmetic and get() instead of turning the lint off."
        );
    }
}

/// Every `const NAME: &str = "...";` in the code, by name. A name given to more than one
/// constant keeps every value, so each is checked.
fn text_consts(files: &[(String, String)]) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (_, text) in files {
        for line in text.lines() {
            let Some((_, after)) = line.split_once("const ") else {
                continue;
            };
            let Some((name, value)) = after.split_once(": &str = \"") else {
                continue;
            };
            let Some((value, _)) = value.split_once('"') else {
                continue;
            };
            out.entry(name.trim().to_string())
                .or_default()
                .push(value.to_string());
        }
    }
    out
}

/// The names given to `BackupRel::fixed`, with where each is. An argument is either text in
/// quotes or a `&str` constant, which is looked up; anything else, or a constant not found, is
/// an error, as a name that cannot be read here cannot be checked.
fn fixed_names(files: &[(String, String)]) -> Vec<(String, Result<String, String>)> {
    let consts = text_consts(files);
    let mut out = Vec::new();
    for (rel, text) in files {
        for (n, line) in text.lines().enumerate() {
            let at = format!("{rel}:{}", n + 1);
            let mut rest = line;
            while let Some((_, after)) = rest.split_once("BackupRel::fixed(") {
                rest = after;
                if let Some(quoted) = after.strip_prefix('"') {
                    let Some((name, more)) = quoted.split_once('"') else {
                        out.push((at.clone(), Err("text not closed on its line".into())));
                        break;
                    };
                    out.push((at.clone(), Ok(name.to_string())));
                    rest = more;
                    continue;
                }
                let arg = after.split_once(')').map_or(after, |(arg, _)| arg).trim();
                let name = arg.rsplit("::").next().unwrap_or(arg);
                let found = (!name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .then(|| consts.get(name))
                .flatten();
                match found {
                    Some(values) => {
                        out.extend(values.iter().map(|v| (at.clone(), Ok(v.clone()))));
                    }
                    None => out.push((at.clone(), Err(format!("cannot read `{arg}`")))),
                }
            }
        }
    }
    out
}

#[test]
fn every_fixed_name_is_a_backup_path() {
    let files: Vec<(String, String)> = rust_files("src")
        .into_iter()
        .map(|(rel, path)| (rel, fs::read_to_string(path).unwrap()))
        .collect();
    let names = fixed_names(&files);
    assert!(
        names.len() > 20,
        "only {} fixed names found: the search is broken",
        names.len()
    );
    for (at, name) in names {
        let name = name.unwrap_or_else(|why| panic!("{at}: {why}"));
        assert!(
            phone_backup::disk::BackupRel::new(&name).is_some(),
            "{at}: \"{name}\" is not a name a backup can hold"
        );
    }
}

/// The places outside `store` that ask whether a backup file is sealed, and why each must.
/// Everywhere else, reading, comparing, hashing and copying a file go through `store`, which
/// decides alone.
const ASK_IF_SEALED: [(&str, &str, &str); 4] = [
    (
        "src/app/ui/thumbs.rs",
        "video_picture",
        "Windows makes a video's picture from the file on disk, and has none for a sealed one",
    ),
    (
        "src/tools/heic.rs",
        "converted_before",
        "a sealed JPG is whole as its seal checks it; a plain one may be cut short or need sealing",
    ),
    (
        "src/restore/scratch.rs",
        "needs_copy",
        "adb.exe sends a file as it is on disk, so a sealed one goes through a plain copy",
    ),
    (
        "src/backup/pull.rs",
        "take_place",
        "the job's name, chosen by store::seal_in, says whether the pulled file is sealed",
    ),
];

/// Where code that is not a test asks whether a file is sealed, as `file:function`.
fn sealed_questions(rel: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let tests: Vec<usize> = test_lines(rel, text).into_iter().map(|(n, ..)| n).collect();
    let ask = concat!("is_", "sealed(");
    (0..lines.len())
        .filter(|n| lines[*n].contains(ask) && !tests.contains(n))
        .filter(|n| !lines[*n].trim_start().starts_with("//"))
        .map(|n| format!("{rel}:{}", fn_around(&lines, n)))
        .collect()
}

#[test]
fn only_store_decides_whether_a_file_is_sealed() {
    let mut found = Vec::new();
    for (rel, path) in rust_files("src") {
        if rel == "src/store.rs" || rel.starts_with("src/password/") {
            continue;
        }
        found.extend(sealed_questions(&rel, &fs::read_to_string(&path).unwrap()));
    }
    let allowed: Vec<String> = ASK_IF_SEALED
        .iter()
        .map(|(rel, name, _)| format!("{rel}:{name}"))
        .collect();
    let extra: Vec<&String> = found.iter().filter(|f| !allowed.contains(f)).collect();
    assert!(
        extra.is_empty(),
        "{extra:?} asks whether a file is sealed. Read, compare, hash or copy it through store::StoredFile or store's functions, which decide."
    );
    assert!(ASK_IF_SEALED.len() < 5, "the plan keeps these under 5");
}

#[test]
fn each_place_that_asks_if_sealed_says_why_there() {
    let ask = concat!("is_", "sealed(");
    for (rel, name, why) in ASK_IF_SEALED {
        assert!(!why.is_empty());
        let text = read(rel);
        assert!(
            sealed_questions(rel, &text).contains(&format!("{rel}:{name}")),
            "{rel} no longer asks in `{name}`: take it out of ASK_IF_SEALED."
        );
        let lines: Vec<&str> = text.lines().collect();
        let at = (1..lines.len())
            .find(|n| lines[*n].contains(ask) && fn_around(&lines, *n) == name)
            .unwrap();
        assert!(
            lines[..at]
                .iter()
                .rev()
                .take_while(|l| l.trim_start().starts_with("//"))
                .any(|l| l.contains("Sealed or not, asked here and not in store")),
            "{rel}:{name} asks whether a file is sealed without a comment saying why there"
        );
    }
}

/// The bullets under `## Rules` in `text` that name, in backticks, none of `checks`; None when
/// `text` has no `## Rules` section.
fn rules_without_a_check(text: &str, checks: &[String]) -> Option<Vec<String>> {
    let mut lines = text.lines().skip_while(|l| l.trim() != "## Rules");
    lines.next()?;
    let rules = lines
        .take_while(|l| !l.starts_with("## "))
        .filter_map(|l| l.strip_prefix("- "))
        .filter(|rule| {
            !rule
                .split('`')
                .skip(1)
                .step_by(2)
                .any(|name| checks.iter().any(|c| c == name))
        })
        .map(String::from)
        .collect();
    Some(rules)
}

#[test]
fn every_rule_in_agents_md_names_the_check_that_enforces_it() {
    // A rule nothing checks is followed by whoever remembers it; the check's failure is what
    // teaches the next person or AI.
    let agents = read("AGENTS.md");
    assert!(
        agents.lines().count() <= 60,
        "AGENTS.md is over 60 lines. Keep it to the commands and where the checks are."
    );
    let mut checks = Vec::new();
    for dir in ["src", "tests"] {
        for (_, path) in rust_files(dir) {
            let text = fs::read_to_string(&path).unwrap();
            checks.extend(text.lines().filter_map(|l| {
                let name = l.trim().strip_prefix("fn ")?.strip_suffix("() {")?;
                Some(name.to_string())
            }));
        }
    }
    for entry in fs::read_dir(repo().join(".github/workflows")).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        checks.extend(text.lines().filter_map(|l| {
            let name = l.trim().trim_start_matches("- ").strip_prefix("name: ")?;
            Some(name.trim_matches('"').to_string())
        }));
    }
    let unchecked =
        rules_without_a_check(&agents, &checks).expect("AGENTS.md has no `## Rules` section");
    assert!(
        unchecked.is_empty(),
        "AGENTS.md rules {unchecked:?} name no check. Name the test or workflow step that enforces each, in backticks, or remove the rule."
    );
}

/// Every Markdown file in the repo, with its path from the repo root. Build output, downloaded
/// packages, the crates copied into vendor/ and agents' own copies and notes are left out.
fn markdown_files() -> Vec<(String, PathBuf)> {
    const SKIP: [&str; 8] = [
        ".git",
        "target",
        "node_modules",
        "dist",
        "build",
        ".gradle",
        ".claude",
        ".agent-notes",
    ];
    let mut out = Vec::new();
    let mut todo = vec![repo().to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if !SKIP.contains(&name.as_str()) && dir != repo().join("vendor") {
                    todo.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "md") {
                let rel = path.strip_prefix(repo()).unwrap();
                out.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
    out.sort();
    out
}

/// The links in Markdown `text` to files in the repo, with any `#part` cut off. Web and mail
/// links and links to a place on the same page are left out.
fn repo_links(text: &str) -> Vec<&str> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| {
            let target = rest.split([')', ' ']).next()?;
            let target = target.split('#').next()?;
            (!target.is_empty() && !target.contains(':')).then_some(target)
        })
        .collect()
}

#[test]
fn every_markdown_link_points_at_a_file_that_exists() {
    let mut dead = Vec::new();
    for (rel, path) in markdown_files() {
        let text = fs::read_to_string(&path).unwrap();
        let folder = path.parent().unwrap();
        for link in repo_links(&text) {
            if !folder.join(link).exists() {
                dead.push(format!("{rel}: {link}"));
            }
        }
    }
    assert!(
        dead.is_empty(),
        "These links point at files that are not in the repo: {dead:?}. Point each at the page that now holds what it named, or remove it."
    );
}

/// Whether `name` is a branch `.github/check-branch.sh` lets through, with `dev/X.Y.Z` and
/// `claude/...` read as the patterns they stand for.
fn allowed_branch(name: &str) -> bool {
    let numbers = |v: &str| {
        v == "X.Y.Z" || {
            let parts: Vec<&str> = v.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        }
    };
    name == "main"
        || name.strip_prefix("dev/").is_some_and(numbers)
        || name.strip_prefix("claude/").is_some_and(|r| !r.is_empty())
        || name
            .strip_prefix("dependabot/")
            .is_some_and(|r| !r.is_empty())
}

/// The branches a plan names: the `` `names` `` on its `**Branch:**` line, and in a table with
/// a Branch column, that column's.
fn plan_branches(text: &str) -> Vec<String> {
    let ticked =
        |s: &str| -> Vec<String> { s.split('`').skip(1).step_by(2).map(String::from).collect() };
    let mut out = Vec::new();
    let mut column = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("**Branch:**") {
            out.extend(ticked(rest.split(" · ").next().unwrap_or(rest)));
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if !line.starts_with('|') {
            column = None;
        } else if let Some(at) = cells.iter().position(|c| *c == "Branch") {
            column = Some(at);
        } else if let Some(cell) = column.and_then(|at| cells.get(at)) {
            out.extend(ticked(cell));
        }
    }
    out
}

#[test]
fn the_plans_name_only_branches_the_branch_check_allows() {
    for entry in fs::read_dir(repo().join("docs/plans")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        for branch in plan_branches(&fs::read_to_string(&path).unwrap()) {
            assert!(
                allowed_branch(&branch),
                "docs/plans/{name} names the branch `{branch}`, which `Check the branch name` refuses. Work goes on `dev/X.Y.Z` or a `claude/...` branch (CONTRIBUTING.md, Branches and releases)."
            );
        }
    }
}

#[test]
fn the_docs_tell_the_release_rule_and_how_to_build_with_the_helper() {
    // Release refuses a version that was not raised, so no change ships without it.
    let contributing = read("CONTRIBUTING.md");
    assert!(
        contributing.contains("every release raises `version` in `Cargo.toml`"),
        "CONTRIBUTING.md must say that every release raises the version in Cargo.toml."
    );
    assert!(
        !contributing.contains("a bug fix needs nothing"),
        "CONTRIBUTING.md says a bug fix needs no version change, but Release refuses a version that was not raised."
    );
    // A plain `cargo build` has no phone helper (build.rs), so the page must name the script.
    let download = read("docs/download.html");
    let build = download
        .split("Build it yourself")
        .nth(1)
        .and_then(|rest| rest.split("</div>").next())
        .unwrap_or_default();
    assert!(
        build.contains("build-helper.ps1"),
        "docs/download.html's Build it yourself section must name build-helper.ps1: a plain cargo build has no phone helper."
    );
    let checklist = read("docs/PHONE-CHECKLIST.md");
    assert!(
        checklist
            .lines()
            .take(10)
            .any(|l| l.contains("build-helper.ps1")),
        "docs/PHONE-CHECKLIST.md must say to build with build-helper.ps1, so the app under test has its helper."
    );
}

/// The website check's scripts, each with its text.
fn site_scripts() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = fs::read_dir(repo().join(".github/site"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "mjs"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            (
                format!(".github/site/{name}"),
                fs::read_to_string(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn the_site_scripts_work_on_windows_and_serve_only_this_computer() {
    for (rel, text) in site_scripts() {
        // A URL's pathname is "/C:/..." on Windows, which no file call finds.
        assert!(
            !text.contains("import.meta.url).pathname"),
            "{rel} takes a file's path from a URL's pathname. Use fileURLToPath from node:url."
        );
        for (n, line) in text.lines().enumerate() {
            assert!(
                !line.contains(".listen(") || line.contains("\"127.0.0.1\""),
                "{rel}:{}: the server listens on every network. Give it \"127.0.0.1\", so only this computer reaches it.",
                n + 1
            );
        }
    }
}

#[test]
fn the_site_check_runs_only_packages_from_its_lock_file() {
    // npx fetches whatever the registry serves that day, past the versions and hashes in
    // .github/site/package-lock.json.
    let mut files = site_scripts();
    files.push((
        ".github/workflows/site.yml".into(),
        read(".github/workflows/site.yml"),
    ));
    for (rel, text) in files {
        for (n, line) in text.lines().enumerate() {
            assert!(
                !line.contains("npx"),
                "{rel}:{}: runs a tool through npx. Add it to .github/site/package.json, run `npm install --prefix .github/site` and run it from node_modules.",
                n + 1
            );
        }
    }
    let lock = read(".github/site/package-lock.json");
    for tool in ["html-validate", "ignore", "lighthouse"] {
        assert!(
            read(".github/site/package.json").contains(&format!("\"{tool}\": \""))
                && lock.contains(&format!("\"node_modules/{tool}\": {{")),
            "The site check uses {tool}, which must be in .github/site/package.json and its lock file."
        );
    }
}

/// The jobs of a workflow that set no time limit of their own.
fn jobs_without_a_time_limit(workflow: &str) -> Vec<&str> {
    let names = workflow
        .lines()
        .skip_while(|l| *l != "jobs:")
        .filter_map(|l| l.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|name| !name.starts_with([' ', '#']));
    names
        .filter(|name| {
            let lines = job(workflow, name);
            !lines.iter().any(|l| l.starts_with("    timeout-minutes: "))
        })
        .collect()
}

#[test]
fn every_ci_job_has_a_time_limit() {
    let ci = read(".github/workflows/ci.yml");

    assert_eq!(
        jobs_without_a_time_limit(&ci),
        Vec::<&str>::new(),
        "ci.yml: give the job a `timeout-minutes`, or a hung test holds the run for six hours."
    );
}

#[test]
fn ci_packages_the_exe_the_test_build_made_and_still_checks_it() {
    let ci = read(".github/workflows/ci.yml");
    let store = job(&ci, "store-package");
    let has = |want: &str| store.iter().any(|l| l.contains(want));
    // The release exe takes the longest step of a run to build; the test-build job has built it.
    assert!(
        !has("cargo build"),
        "ci.yml: store-package builds the app again. Package the exe the test-build job uploaded."
    );
    assert!(
        has("needs: test-build") && has("name: PhoneBackup-test-build-${{ github.sha }}"),
        "ci.yml: store-package must take the exe from the test-build job."
    );
    for step in [
        "PB_FIXTURE: unknown word",
        "'resources.pri'",
        "packaging\\msix\\test-install.ps1",
        "packaging\\msix\\wack.ps1",
    ] {
        assert!(
            has(step),
            "ci.yml: store-package no longer runs the check with `{step}`."
        );
    }
}

#[test]
fn the_install_test_stops_the_app_before_removing_it_and_names_a_missing_manifest() {
    let script = read("packaging/msix/test-install.ps1");
    // A failed step after the start leaves the app running, and a running app cannot be removed.
    let cleanup = script.split("} finally {").last().unwrap_or_default();
    assert!(
        script.contains("} finally {") && cleanup.contains("Stop-Process"),
        "packaging/msix/test-install.ps1 must stop the app in its `finally`, before it removes the package."
    );
    assert!(
        script.contains("if (-not $entry) { throw 'No AppxManifest.xml in the package.' }"),
        "packaging/msix/test-install.ps1 must say so when the package has no AppxManifest.xml."
    );
}

#[test]
fn signing_keys_are_never_committed() {
    // The phone helper's release key is a .p12 (release.yml); Android tools also make .jks and
    // .keystore files.
    let ignored = read(".gitignore");
    for glob in ["*.pfx", "*.p12", "*.jks", "*.keystore"] {
        assert!(
            ignored.lines().any(|l| l.trim() == glob),
            ".gitignore must keep `{glob}` files out of the repository: they hold signing keys."
        );
    }
}

#[test]
fn the_website_is_only_reached_over_https() {
    let config = read("docs/vercel.json");
    assert!(
        config.contains("\"key\": \"Strict-Transport-Security\"")
            && config.contains("\"value\": \"max-age=63072000; includeSubDomains\""),
        "docs/vercel.json must send Strict-Transport-Security, so browsers never ask for the site over plain http."
    );
}

#[test]
fn the_emulator_seed_fails_when_the_phone_does_not_say_its_android_version() {
    // An empty version read as 0 skipped the picture message quietly, and its tests with it.
    let seed = read("docs/e2e-seed.sh");
    assert!(
        !seed.contains("${SDK:-0}") && seed.contains("[ -n \"$SDK\" ] ||"),
        "docs/e2e-seed.sh must stop with \"Not seeded\" when getprop gives no Android version."
    );
}

#[test]
fn the_windows_exe_loads_dlls_only_from_system32() {
    // A portable exe may sit in Downloads beside a planted DLL of a system name.
    let build = read("build.rs");
    assert!(
        build.contains("/DEPENDENTLOADFLAG:0x800"),
        "build.rs must link the exe with /DEPENDENTLOADFLAG:0x800, so the DLLs it needs load from System32 only."
    );
    let main = read("src/app/main.rs");
    let first = main
        .split("fn main()")
        .nth(1)
        .and_then(|body| body.lines().nth(1))
        .unwrap_or_default();
    assert!(
        first.contains("dlls_from_system32_only()")
            && main.contains("LOAD_LIBRARY_SEARCH_SYSTEM32"),
        "src/app/main.rs must call SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) first thing in main."
    );
}
