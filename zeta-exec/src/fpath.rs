// Locate the installed zsh library, or the uninstalled Functions and Completion trees.
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) fn default_path() -> OsString {
    static DISCOVERED: OnceLock<OsString> = OnceLock::new();
    env::var_os("ZETA_FPATH").unwrap_or_else(|| DISCOVERED.get_or_init(discover).clone())
}

fn children(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(entries) = root.read_dir() {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && !entry.file_name().as_encoded_bytes().starts_with(b".")
            {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort();
    dirs
}

fn tree(root: &Path, paths: &mut Vec<PathBuf>) {
    if root.is_dir() {
        paths.push(root.into());
        for child in children(root) {
            tree(&child, paths);
        }
    }
}

fn installed(share: &Path) -> Vec<PathBuf> {
    // Some distributions omit the version component or flatten all functions.
    let mut libs = vec![share.join("functions")];
    for version in children(share).into_iter().rev().filter(|dir| {
        dir.file_name()
            .is_some_and(|n| n.as_encoded_bytes().first().is_some_and(u8::is_ascii_digit))
    }) {
        libs.push(version.join("functions"));
    }
    for lib in libs {
        let mut paths = Vec::new();
        tree(&lib, &mut paths);
        if paths.iter().any(|p| p.join("is-at-least").is_file()) {
            let mut site = ["site-functions", "vendor-functions", "vendor-completions"]
                .map(|name| share.join(name))
                .into_iter()
                .filter(|dir| dir.is_dir())
                .collect::<Vec<_>>();
            site.append(&mut paths);
            return site;
        }
    }
    vec![]
}

fn discover() -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    for bin in env::split_paths(&path) {
        let exe = bin.join(format!("zsh{}", env::consts::EXE_SUFFIX));
        if !exe.is_file() {
            continue;
        }
        // Also handle /bin and package-manager links into a versioned prefix.
        for executable in std::iter::once(exe.clone()).chain(super::platform::physical_path(&exe)) {
            if let Some(prefix) = executable.parent().and_then(Path::parent) {
                let paths = installed(&prefix.join("share/zsh"));
                if !paths.is_empty() {
                    return join(&paths);
                }
            }
        }
    }

    let mut trees = Vec::new();
    if let Some(test) = env::var_os("ZETA_ZSH_TEST_DIR")
        && let Some(root) = Path::new(&test).parent()
    {
        trees.push(root.into());
    }
    if let Some(home) = env::home_dir() {
        trees.push(home.join("source/zsh-forks/zsh"));
    }
    for root in trees {
        if root.join("Functions/Misc/is-at-least").is_file() {
            let mut paths = vec![];
            for child in children(&root.join("Functions")) {
                tree(&child, &mut paths);
            }
            tree(&root.join("Completion"), &mut paths);
            return join(&paths);
        }
    }
    OsString::new()
}

fn join(paths: &[PathBuf]) -> OsString {
    let paths = paths
        .iter()
        .filter_map(|p| std::path::absolute(p).ok())
        .map(|p| super::word::directory_bytes(&p))
        .collect::<Vec<_>>();
    env::join_paths(paths.iter().filter_map(|p| super::word::native(p).ok())).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_split_or_flat_library_with_site_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("site-functions");
        let root = tmp.path().join("5.9/functions");
        let misc = root.join("Misc");
        std::fs::create_dir_all(&misc).unwrap();
        std::fs::create_dir(&site).unwrap();
        assert!(installed(tmp.path()).is_empty());
        std::fs::write(misc.join("is-at-least"), []).unwrap();
        assert_eq!(installed(tmp.path()), [site, root, misc]);
    }
}
