use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=macos/SeratoBridge.swift");
    println!("cargo:rerun-if-changed=macos/Info.plist");
    // The Swift bridge (and codesigning) only exist on macOS. On other
    // targets the app uses native Win32 calls or the Serato stub.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let bundle = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("Snapview Serato Bridge.app");
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::copy("macos/Info.plist", contents.join("Info.plist")).unwrap();
    assert!(
        Command::new("xcrun")
            .args(["swiftc", "-O", "macos/SeratoBridge.swift", "-o"])
            .arg(contents.join("MacOS/Snapview Serato Bridge"))
            .status()
            .expect("Install Xcode with the macOS SDK")
            .success()
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-env=SERATO_BRIDGE={}", bundle.display());
}
