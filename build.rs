use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=macos/SeratoBridge.swift");
    println!("cargo:rerun-if-changed=macos/Info.plist");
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
