// The icon, the name and the version inside karya.exe: the same code as the app's.
#[path = "../../build.rs"]
mod resources;

fn main() {
    resources::main();
    compile_mac_notify();
}

/// Compiles the tiny Objective-C `UNUserNotificationCenter` bridge on macOS with zero extra crates.
fn compile_mac_notify() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    // Each file is its own library; the frameworks are linked once, below.
    compile_objc("mac_notify", "ks_mac_notify");
    compile_objc("mac_pill", "ks_mac_pill");
    compile_objc("mac_clipboard_tags", "ks_mac_clipboard_tags");
    println!("cargo::rustc-link-lib=framework=UserNotifications");
    println!("cargo::rustc-link-lib=framework=AppKit");
    println!("cargo::rustc-link-lib=framework=Foundation");
}

fn compile_objc(name: &str, library: &str) {
    let src = &format!("src/{name}.m");
    println!("cargo::rerun-if-changed={src}");
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let obj = out_dir.join(format!("{name}.o"));
    let lib = out_dir.join(format!("lib{library}.a"));
    let min_ver = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".to_owned());
    let status = std::process::Command::new("clang")
        .args([
            "-c",
            "-fobjc-arc",
            "-fPIC",
            "-O2",
            "-Wall",
            "-Wextra",
            &format!("-mmacosx-version-min={min_ver}"),
            src,
            "-o",
        ])
        .arg(&obj)
        .status()
        .expect("clang must be available to compile the Objective-C files");
    assert!(status.success(), "clang failed compiling {src}");
    let _ = std::fs::remove_file(&lib);
    let ar_status = std::process::Command::new("ar")
        .args(["rcs"])
        .arg(&lib)
        .arg(&obj)
        .status()
        .expect("ar must be available");
    assert!(ar_status.success(), "ar failed archiving lib{library}.a");
    println!("cargo::rustc-link-search=native={}", out_dir.display());
    println!("cargo::rustc-link-lib=static={library}");
}
