//! On macOS: build the Swift package in `macos-bridge/` as a static library and link it,
//! together with the Swift runtime and the frameworks it needs. Other OSes: nothing to do.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let bridge_dir = manifest_dir.join("../../macos-bridge");
    let bridge_dir = bridge_dir
        .canonicalize()
        .expect("macos-bridge directory not found");
    let profile = if std::env::var("PROFILE").as_deref() == Ok("release") {
        "release"
    } else {
        "debug"
    };

    for entry in ["Package.swift", "Sources/MRBridge"] {
        println!(
            "cargo:rerun-if-changed={}",
            bridge_dir.join(entry).display()
        );
    }

    let status = Command::new("swift")
        .args(["build", "-c", profile, "--product", "MRBridge"])
        .current_dir(&bridge_dir)
        .status()
        .expect("failed to run `swift build` (is Xcode installed?)");
    assert!(status.success(), "swift build of macos-bridge failed");

    println!(
        "cargo:rustc-link-search=native={}",
        bridge_dir.join(".build").join(profile).display()
    );
    println!("cargo:rustc-link-lib=static=MRBridge");

    // Swift runtime: the dylibs live in the OS (/usr/lib/swift); the toolchain dir holds the
    // back-deployment / compatibility static libs the static library may reference.
    let toolchain = Command::new("xcrun")
        .args(["--toolchain", "default", "--find", "swift"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim()));
    if let Some(swift_bin) = toolchain {
        if let Some(usr) = swift_bin.parent().and_then(|b| b.parent()) {
            println!(
                "cargo:rustc-link-search=native={}",
                usr.join("lib/swift/macosx").display()
            );
        }
    }
    let sdk = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim()));
    if let Some(sdk) = sdk {
        println!(
            "cargo:rustc-link-search=native={}",
            sdk.join("usr/lib/swift").display()
        );
    }
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");

    for framework in ["CoreAudio", "AudioToolbox", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
