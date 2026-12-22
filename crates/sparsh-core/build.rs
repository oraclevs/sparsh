//! Computes the runtime compatibility id baked into every compiled configuration artifact.
//!
//! Compiled configurations are Bitcode produced by the Spar compiler and runtime, so a generation
//! stays usable exactly as long as that code is unchanged. The id is a content hash of the Spar
//! family's sources (plus the compiler version), not the executable's size or mtime: rebuilding
//! sparsh without touching Spar keeps old generations, while any change to Spar - even a rebuild
//! that happens to keep the same file size - gets a new id.
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_parent = manifest.join("../../..");
    let mut roots: Vec<PathBuf> = [
        "spar",
        "scoc",
        "spar-command",
        "spar-process",
        "spar-native",
        "spar-native-sys",
        "spar-native-macros",
    ]
    .iter()
    .map(|name| workspace_parent.join(name).join("src"))
    .filter(|dir| dir.is_dir())
    .collect();
    let siblings_found = !roots.is_empty();
    if !siblings_found {
        // Built from a registry: no Spar sources to look at, so be conservative and tie the id to ours.
        roots.push(manifest.join("src"));
    }
    let mut files = Vec::new();
    for root in &roots {
        println!("cargo:rerun-if-changed={}", root.display());
        collect(root, &mut files);
    }
    files.sort();
    let mut hasher = Sha256::new();
    for file in &files {
        hasher.update(
            file.strip_prefix(&workspace_parent)
                .unwrap_or(file)
                .to_string_lossy()
                .as_bytes(),
        );
        hasher.update(fs::read(file).unwrap_or_default());
    }
    let rustc =
        std::process::Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()))
            .arg("-vV")
            .output()
            .map(|output| output.stdout)
            .unwrap_or_default();
    hasher.update(&rustc);
    let id: String = hasher
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=SPARSH_RUNTIME_ID={id}");
    println!("cargo:rerun-if-changed=build.rs");
}
