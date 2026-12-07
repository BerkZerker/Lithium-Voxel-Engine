//! Embeds every `shaders/*.wgsl` file of this crate into the binary
//! (`$OUT_DIR/embedded.rs`) so release builds run from any directory.

use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let manifest =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let shaders = manifest.join("shaders");
    println!("cargo:rerun-if-changed={}", shaders.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&shaders)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "wgsl"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = String::from(
        "/// `(file name, source)` of every shader in `shaders/`, embedded at build time.\npub const EMBEDDED_SHADERS: &[(&str, &str)] = &[\n",
    );
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f
            .file_name()
            .and_then(|n| n.to_str())
            .expect("shader file names are UTF-8");
        let abs = f.canonicalize().expect("shader path exists");
        writeln!(
            out,
            "    ({name:?}, include_str!({:?})),",
            abs.display().to_string()
        )
        .expect("write to String");
    }
    out.push_str("];\n");
    let dest =
        PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("embedded.rs");
    std::fs::write(dest, out).expect("write embedded.rs");
    if std::env::var_os("CARGO_FEATURE_DLSS").is_some() {
        link_ngx();
    }
}

/// The `dlss` feature: link NVIDIA's NGX static library from the DLSS
/// SDK checkout `DLSS_SDK` points at (docs/systems/upscaling.md "DLSS";
/// the SDK is not redistributed with the engine).
fn link_ngx() {
    println!("cargo:rerun-if-env-changed=DLSS_SDK");
    let Some(sdk) = std::env::var_os("DLSS_SDK").map(PathBuf::from) else {
        panic!(
            "the `dlss` feature needs NVIDIA's DLSS SDK: clone https://github.com/NVIDIA/DLSS \
             (Git LFS for the libraries) and set DLSS_SDK to the checkout"
        );
    };
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let (dir, lib) = match target_os.as_str() {
        // `_d` is the SDK's build against the dynamic C runtime (/MD),
        // which Rust's MSVC targets use; `_s` is for /MT.
        "windows" => (sdk.join("lib/Windows_x86_64/x64"), "nvsdk_ngx_d"),
        _ => (sdk.join("lib/Linux_x86_64"), "nvsdk_ngx"),
    };
    let file = if target_os == "windows" {
        dir.join(format!("{lib}.lib"))
    } else {
        dir.join(format!("lib{lib}.a"))
    };
    if !file.exists() {
        panic!(
            "DLSS_SDK: {} is missing (a Git LFS pointer is not the library: run `git lfs pull` in the SDK)",
            file.display()
        );
    }
    println!("cargo:rerun-if-changed={}", file.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static={lib}");
    if target_os != "windows" {
        // The NGX static library is C++ and loads the driver's NGX core.
        println!("cargo:rustc-link-lib=dylib=stdc++");
        println!("cargo:rustc-link-lib=dylib=dl");
    }
}
