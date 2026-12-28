use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=macos/SeratoBridge.m");
    println!("cargo:rerun-if-changed=macos/Info.plist");
    // The bridge bundle (and codesigning) only exist on macOS. On other
    // targets the app uses native Win32 calls or the Serato stub.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("Unsupported macOS architecture: {other}"),
    };
    let bundle = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("Snapview Serato Bridge.app");
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::copy("macos/Info.plist", contents.join("Info.plist")).unwrap();
    assert!(
        Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "clang",
                "-arch",
                arch,
                "-mmacosx-version-min=11.0",
                "-fobjc-arc",
                "-O2",
                "-framework",
                "AppKit",
                "-framework",
                "Foundation",
                "-framework",
                "ApplicationServices",
                "-framework",
                "CoreGraphics",
                "macos/SeratoBridge.m",
                "-o"
            ])
            .arg(contents.join("MacOS/Snapview Serato Bridge"))
            .status()
            .expect("Install Xcode with the macOS SDK")
            .success(),
        "Could not build the Serato bridge with Apple Clang. Check xcode-select and the macOS SDK."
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
