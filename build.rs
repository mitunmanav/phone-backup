//! Puts the helper APK where src/phone/helper.rs embeds it from. Without a built APK (no Android
//! tools on this computer) the file is empty: the app still builds, only the helper is missing,
//! and cargo says so. With PB_REQUIRE_HELPER set (to anything but 0), as the release and CI builds
//! set it, a missing, empty or broken APK fails the build instead, so no published copy ever
//! ships without its helper.
//! Also gives the exe its icon, the one Explorer and shortcuts show.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "a build script stops the build on any problem, and writes only into cargo's own output folder"
)]

use std::path::Path;

#[path = "build/apk.rs"]
mod apk;

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let embedded = Path::new(&out).join("helper.apk");
    let apk = "companion/build/outputs/apk/release/companion-release.apk";
    // Always watch the version file. Once companion/build/outputs/apk/release exists, watch only
    // that folder so Gradle intermediates and test outputs under companion/build/ do not trigger
    // Rust rebuilds, while creating, replacing (even with an older timestamp) or deleting the APK
    // still triggers one. Before that folder exists, watch its deepest existing parent instead
    // (cargo treats a missing watched path as always changed) so building the helper still
    // triggers a rebuild.
    println!("cargo::rerun-if-changed=companion/build.gradle.kts");
    let watch = Path::new(apk)
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
        .find(|p| p.exists())
        .unwrap_or_else(|| Path::new("companion"));
    println!("cargo::rerun-if-changed={}", watch.display());
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build/apk.rs");
    println!("cargo::rerun-if-env-changed=PB_REQUIRE_HELPER");
    // "0" or nothing means not required, as a reader of PB_REQUIRE_HELPER=0 would expect.
    let required = std::env::var("PB_REQUIRE_HELPER").is_ok_and(|v| !v.is_empty() && v != "0");
    let problem = match std::fs::copy(apk, &embedded) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some("is missing".to_string()),
        Err(e) => Some(format!("cannot be copied: {e}")),
        // An APK is a zip: one that is empty or cut short would fail only on the phone.
        Ok(_) => match std::fs::read(&embedded) {
            Ok(bytes) if apk::whole_apk(&bytes) => None,
            Ok(_) => Some("is not a whole APK".to_string()),
            Err(e) => Some(format!("cannot be read: {e}")),
        },
    };
    if let Some(problem) = problem {
        // The commands of the system the build runs on: the Windows ones, or their Linux twins.
        let (gradle, script) = if cfg!(windows) {
            (r"companion\gradlew.bat", "build-helper.ps1")
        } else {
            ("companion/gradlew", "./build-helper.sh")
        };
        if required {
            panic!(
                "{apk} {problem}, and PB_REQUIRE_HELPER is set. Build it first: {gradle} -p companion assembleRelease"
            );
        }
        println!(
            "cargo::warning=Built WITHOUT the phone helper ({apk} {problem}): contacts, calls, messages and calendar will not work in this copy. Run {script} (or {gradle} -p companion assembleRelease) first."
        );
        std::fs::write(&embedded, b"").unwrap();
    }
    // The helper's versionCode, so a helper kept on the phone between backups is replaced only
    // when this app carries another version (see `helper::carried_version`).
    let gradle = std::fs::read_to_string("companion/build.gradle.kts").unwrap();
    let version = gradle
        .lines()
        .find_map(|line| line.trim().strip_prefix("versionCode = "))
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or_else(|| panic!("companion/build.gradle.kts has no versionCode = <number>"));
    println!("cargo::rustc-env=HELPER_VERSION={version}");
    // A test that makes a file unreadable cannot run as root, who reads any file: there it is
    // skipped with that reason (`cfg_attr(as_root, ignore = ...)`) rather than passing unchecked.
    println!("cargo::rustc-check-cfg=cfg(as_root)");
    println!("cargo::rerun-if-env-changed=USER");
    #[cfg(unix)]
    if std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| o.stdout.trim_ascii() == b"0")
    {
        println!("cargo::rustc-cfg=as_root");
    }
    println!("cargo::rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .unwrap();
    }
    // The DLLs the exe needs at start load from System32 only, never from the folder it sits in
    // (LOAD_LIBRARY_SEARCH_SYSTEM32): a portable exe in Downloads may sit beside a planted DLL.
    // `main` sets the same rule for DLLs loaded later.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
