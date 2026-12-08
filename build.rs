//! Puts the helper APK where src/phone/helper.rs embeds it from. Without a built APK (no Android
//! tools on this computer) the file is empty: the app still builds, only the helper is missing,
//! and cargo says so. With PB_REQUIRE_HELPER set, as the release and CI builds set it, a missing
//! APK fails the build instead, so no published copy ever ships without its helper.
//! Also gives the exe its icon, the one Explorer and shortcuts show.

use std::path::Path;

fn main() {
    // Not the APK itself: cargo counts a missing watched file as changed and would rebuild every time.
    println!("cargo::rerun-if-changed=companion");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=PB_REQUIRE_HELPER");
    let out = std::env::var("OUT_DIR").unwrap();
    let embedded = Path::new(&out).join("helper.apk");
    let apk = "companion/build/outputs/apk/release/companion-release.apk";
    if std::fs::copy(apk, &embedded).is_err() {
        if std::env::var_os("PB_REQUIRE_HELPER").is_some() {
            panic!(
                "{apk} is missing, and PB_REQUIRE_HELPER is set. Build it first: companion\\gradlew.bat -p companion assembleRelease"
            );
        }
        println!(
            "cargo::warning=Built WITHOUT the phone helper: contacts, calls, messages and calendar will not work in this copy. Run build-helper.ps1 (or companion\\gradlew.bat -p companion assembleRelease) first."
        );
        std::fs::write(&embedded, b"").unwrap();
    }
    println!("cargo::rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .unwrap();
    }
}
