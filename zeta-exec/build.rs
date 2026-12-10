use std::{env, fs, path::Path};

// Identify the parser and evaluator even in release tarballs or dirty worktrees.
fn fingerprint(path: &Path, hash: &mut blake3::Hasher) {
    if path.is_dir() {
        let mut children: Vec<_> = path
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        children.sort();
        for child in children {
            fingerprint(&child, hash);
        }
    } else {
        let bytes = fs::read(path).unwrap();
        hash.update(path.to_string_lossy().replace('\\', "/").as_bytes());
        hash.update(&[0]);
        hash.update(blake3::hash(&bytes).as_bytes());
    }
}
fn main() {
    let mut hash = blake3::Hasher::new();
    for input in [
        "build.rs",
        "../Cargo.lock",
        "../Cargo.toml",
        "Cargo.toml",
        "src",
        "../zeta-parse/src",
        "../zeta-lex/src",
        "../zeta/src",
    ] {
        println!("cargo:rerun-if-changed={input}");
        fingerprint(Path::new(input), &mut hash);
    }
    for key in [
        "TARGET",
        "PROFILE",
        "CARGO_FEATURE_TRACE_KEYS",
        "CARGO_FEATURE_PTY_DRIVER",
    ] {
        hash.update(env::var(key).unwrap_or_default().as_bytes());
        hash.update(&[0]);
    }
    println!("cargo:rustc-env=ZETA_BUILD_ID={}", hash.finalize().to_hex());
}
