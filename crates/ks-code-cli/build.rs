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
    let src = "src/mac_notify.m";
    println!("cargo::rerun-if-changed={src}");
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let obj = out_dir.join("mac_notify.o");
    let lib = out_dir.join("libks_mac_notify.a");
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
        .expect("clang must be available to compile mac_notify.m");
    assert!(status.success(), "clang failed compiling {src}");
    let _ = std::fs::remove_file(&lib);
    let ar_status = std::process::Command::new("ar")
        .args(["rcs"])
        .arg(&lib)
        .arg(&obj)
        .status()
        .expect("ar must be available to archive libks_mac_notify.a");
    assert!(ar_status.success(), "ar failed archiving libks_mac_notify.a");
    println!("cargo::rustc-link-search=native={}", out_dir.display());
    println!("cargo::rustc-link-lib=static=ks_mac_notify");
    println!("cargo::rustc-link-lib=framework=UserNotifications");
    println!("cargo::rustc-link-lib=framework=AppKit");
    println!("cargo::rustc-link-lib=framework=Foundation");
}
