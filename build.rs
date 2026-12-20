//! The icon, the name and the version inside the Windows program, as a compiled resource file (`.res`)
//! that the Microsoft linker takes as it is. Written here, so no resource compiler and no crate is
//! needed (also used by `crates/ks-code-cli/build.rs`). The manifest (display scaling, common controls) comes from gpui.

use std::env;
use std::fs;
use std::path::PathBuf;

const ICON: u16 = 3;
const ICON_GROUP: u16 = 14;
const VERSION: u16 = 16;
const US_ENGLISH: u16 = 0x0409;

pub fn main() {
    // The app, and the small command in `crates/ks-code-cli`, which includes this file.
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let (root, programs) = if env::var("CARGO_PKG_NAME").as_deref() == Ok("ks-code-cli") { (here.join("../.."), &["karya"][..]) } else { (here, &["ks-code", "karya"][..]) };
    println!("cargo::rerun-if-changed={}", root.join("build.rs").display());
    println!("cargo::rerun-if-changed={}", root.join("desktop/windows").display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dev = env::var_os("CARGO_FEATURE_DEV").is_some();
    let icon = fs::read(root.join(if dev { "desktop/windows/icon-dev.ico" } else { "desktop/windows/icon.ico" })).expect("the icon file");
    let name = if dev { "Karya Code DEV" } else { "Karya Code" };
    let number = |part: &str| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap().parse::<u16>().expect("a version number");
    // Only the app has the product's name: the release check starts the program that carries it.
    for (program, product) in [("ks-code", name.to_string()), ("karya", format!("{name} command"))].into_iter().filter(|(p, _)| programs.contains(p)) {
        let mut res = Vec::new();
        // An empty entry marks the file as 32-bit resources.
        entry(&mut res, 0, 0, 0, &[]);
        add_icon(&mut res, &icon);
        entry(&mut res, VERSION, 1, US_ENGLISH, &version(program, &product, [number("MAJOR"), number("MINOR"), number("PATCH"), 0]));
        let file = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{program}.res"));
        fs::write(&file, res).expect("the resource file");
        // The GNU linker (only used to check the code from a Mac) does not read this format.
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo::rustc-link-arg-bin={program}={}", file.display());
        }
    }
}

fn pad(to: &mut Vec<u8>) {
    to.resize(to.len().next_multiple_of(4), 0);
}

fn words(to: &mut Vec<u8>, values: &[u16]) {
    values.iter().for_each(|v| to.extend(v.to_le_bytes()));
}

fn entry(res: &mut Vec<u8>, kind: u16, id: u16, language: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    // Type and name as numbers; data version; memory flags; language; version; characteristics.
    words(res, &[0xffff, kind, 0xffff, id, 0, 0, 0, language, 0, 0, 0, 0]);
    res.extend(data);
    pad(res);
}

/// Every picture of an `.ico` file as its own entry, and the group 1, which the window and Explorer use.
fn add_icon(res: &mut Vec<u8>, ico: &[u8]) {
    let long = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut group = ico[..6].to_vec();
    for id in 1..=count {
        let at = 6 + 16 * (usize::from(id) - 1);
        let (length, start) = (long(at + 8), long(at + 12));
        entry(res, ICON, id, US_ENGLISH, &ico[start..start + length]);
        group.extend(&ico[at..at + 12]);
        words(&mut group, &[id]);
    }
    entry(res, ICON_GROUP, 1, US_ENGLISH, &group);
}

/// One block of a version resource: its length, the length of its value, whether that is text, its
/// name, its value and the blocks inside it.
fn block(name: &str, value: &[u8], text: bool, inside: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    words(&mut out, &[0, (value.len() / if text { 2 } else { 1 }) as u16, u16::from(text)]);
    words(&mut out, &utf16(name));
    pad(&mut out);
    out.extend(value);
    for b in inside {
        pad(&mut out);
        out.extend(b);
    }
    let length = out.len() as u16;
    out[..2].copy_from_slice(&length.to_le_bytes());
    out
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn version(program: &str, name: &str, [major, minor, patch, build]: [u16; 4]) -> Vec<u8> {
    let mut fixed = Vec::new();
    let mut long = |v: u32| fixed.extend(v.to_le_bytes());
    let (high, low) = (u32::from(major) << 16 | u32::from(minor), u32::from(patch) << 16 | u32::from(build));
    // Signature, structure version, file and product version, flags, Windows, a program.
    [0xfeef_04bd, 0x1_0000, high, low, high, low, 0x3f, 0, 0x4_0004, 1, 0, 0, 0].into_iter().for_each(&mut long);
    let number = format!("{major}.{minor}.{patch}");
    let text = |key: &str, value: &str| {
        let mut bytes = Vec::new();
        words(&mut bytes, &utf16(value));
        block(key, &bytes, true, &[])
    };
    let texts = [
        text("CompanyName", "KS Labs"),
        text("FileDescription", name),
        text("FileVersion", &number),
        text("InternalName", program),
        text("LegalCopyright", "Copyright (c) 2026 Kumar Sumit. MIT License."),
        text("OriginalFilename", &format!("{program}.exe")),
        text("ProductName", name),
        text("ProductVersion", &number),
    ];
    let mut translation = Vec::new();
    words(&mut translation, &[US_ENGLISH, 1200]);
    block("VS_VERSION_INFO", &fixed, false, &[
        block("StringFileInfo", &[], true, &[block("040904B0", &[], true, &texts)]),
        block("VarFileInfo", &[], true, &[block("Translation", &translation, false, &[])]),
    ])
}
