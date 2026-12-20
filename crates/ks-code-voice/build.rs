//! With the feature `engine`: builds whisper.cpp (`engine/`) with CMake. Everything it needs is in this folder; it
//! fetches nothing. The variable `CMAKE` names another program than the `cmake` on the path.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_ENGINE").is_none() {
        return;
    }
    println!("cargo:rerun-if-changed=engine");
    println!("cargo:rerun-if-env-changed=CMAKE");
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let (system, abi) = (var("CARGO_CFG_TARGET_OS"), var("CARGO_CFG_TARGET_ENV"));
    let source = Path::new(&var("CARGO_MANIFEST_DIR")).join("engine");
    // MSBuild has trouble with long paths, so the folder has a short name.
    let build = Path::new(&var("OUT_DIR")).join("e");
    let cmake = std::env::var_os("CMAKE").unwrap_or("cmake".into());

    let mut configure = Command::new(&cmake);
    // Always optimised: without it the engine is many times slower, also in a debug build of ours.
    configure.arg("-S").arg(&source).arg("-B").arg(&build).arg("-DCMAKE_BUILD_TYPE=Release");
    match system.as_str() {
        "macos" => {
            configure.args(["-DCMAKE_OSX_ARCHITECTURES=arm64", "-DCMAKE_OSX_DEPLOYMENT_TARGET=13.0"]);
        }
        "windows" if abi == "msvc" => {
            // The same C library as Rust uses for this build.
            let fixed = var("CARGO_CFG_TARGET_FEATURE").split(',').any(|f| f == "crt-static");
            configure.args(["-A", "x64", "-DCMAKE_POLICY_DEFAULT_CMP0091=NEW"]);
            configure.arg(format!("-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded{}", if fixed { "" } else { "DLL" }));
        }
        "windows" => {
            configure.args(["-DCMAKE_SYSTEM_NAME=Windows", "-DCMAKE_SYSTEM_PROCESSOR=x86_64", "-DCMAKE_C_COMPILER=x86_64-w64-mingw32-gcc", "-DCMAKE_CXX_COMPILER=x86_64-w64-mingw32-g++", "-DCMAKE_RC_COMPILER=x86_64-w64-mingw32-windres"]);
        }
        other => panic!("the engine is not built for {other}"),
    }
    run(&mut configure);
    let jobs = var("NUM_JOBS");
    run(Command::new(&cmake).arg("--build").arg(&build).args(["--config", "Release", "--target", "karya_shim", "--parallel", if jobs.is_empty() { "4" } else { &jobs }]));

    let libraries_in = Path::new(&var("OUT_DIR")).join("l");
    std::fs::create_dir_all(&libraries_in).unwrap();
    println!("cargo:rustc-link-search=native={}", libraries_in.display());
    // Who needs a library stands before it.
    let mut libraries = vec!["karya_shim", "whisper", "ggml", "ggml-cpu"];
    if system == "macos" {
        libraries.push("ggml-metal");
    }
    libraries.push("ggml-base");
    for name in libraries {
        let file = find(&build, &[format!("lib{name}.a"), format!("{name}.lib"), format!("{name}.a")]).unwrap_or_else(|| panic!("CMake made no {name}"));
        // Under one kind of name in one folder: CMake has its own idea for each compiler.
        std::fs::copy(&file, libraries_in.join(if abi == "msvc" { format!("{name}.lib") } else { format!("lib{name}.a") })).unwrap();
        println!("cargo:rustc-link-lib=static={name}");
    }
    if system == "macos" {
        println!("cargo:rustc-link-lib=c++");
        // Where "is this macOS new enough" is answered for Objective-C; clang would add it by itself, Rust does not.
        let folder = Command::new("clang").arg("--print-runtime-dir").output().expect("clang").stdout;
        println!("cargo:rustc-link-search=native={}", String::from_utf8_lossy(&folder).trim());
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
        for framework in ["Foundation", "Metal", "MetalKit", "Accelerate"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    } else {
        println!("cargo:rustc-link-lib=advapi32");
        if abi == "gnu" {
            // Whole in the program, as no computer has these. They need each other, so as a group.
            for arg in ["-Wl,-Bstatic", "-Wl,--start-group", "-lstdc++", "-lgcc_eh", "-lgcc", "-lwinpthread", "-lmingwex", "-lmsvcrt", "-lkernel32", "-Wl,--end-group"] {
                println!("cargo:rustc-link-arg={arg}");
            }
        }
    }
}

fn run(command: &mut Command) {
    match command.status() {
        Ok(status) if status.success() => {}
        Ok(status) => panic!("{command:?}: {status}"),
        Err(e) => panic!("{command:?}: {e}. The feature `engine` needs CMake"),
    }
}

/// The build tools put the libraries into folders of their own choice.
fn find(folder: &Path, names: &[String]) -> Option<PathBuf> {
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| names.iter().any(|m| m == n)) {
                return Some(path);
            }
        }
    }
    None
}
