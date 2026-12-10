// Locate the installed zsh library, or the uninstalled Functions and Completion trees.
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) fn discovered() -> &'static OsString {
    static DISCOVERED: OnceLock<OsString> = OnceLock::new();
    DISCOVERED.get_or_init(discover)
}

fn trusted(owner: u32, mode: u32) -> bool {
    (owner == 0 || owner == super::platform::identity("EUID")) && mode & 0o022 == 0
}
pub(super) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
}
fn trusted_dir(path: &Path) -> bool {
    directory_trust(path, false)
}
fn directory_trust(path: &Path, ancestor: bool) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        if !meta.is_dir() || linked(&meta) {
            return false;
        }
        #[cfg(windows)]
        if ancestor {
            return super::platform::ancestor_access(path)
                .is_ok_and(|(owner, _, mode)| trusted(owner, mode));
        }
        #[cfg(unix)]
        let _ = ancestor;
        super::platform::file_access(path, &meta, false)
            .is_ok_and(|(owner, _, mode)| trusted(owner, mode))
    })
}
fn trusted_ancestors(dir: &Path) -> bool {
    dir.is_absolute()
        && !dir
            .components()
            .any(|p| p == std::path::Component::ParentDir)
        && trusted_dir(dir)
        && dir.ancestors().skip(1).all(|p| directory_trust(p, true))
}
fn checked_file(path: &Path) -> io::Result<File> {
    checked_file_options(path, true, false).map(|(file, _)| file)
}
pub(super) fn checked_file_options(
    path: &Path,
    allow_root: bool,
    write: bool,
) -> io::Result<(File, fs::Metadata)> {
    let mut options = File::options();
    options.read(true).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        if !allow_root && !write {
            options.access_mode(
                windows_sys::Win32::Foundation::GENERIC_READ
                    | windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES,
            );
        }
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    let (owner, _, mode) = if allow_root {
        super::platform::handle_access(&file)?
    } else if super::platform::private_acl(&file, false)? {
        (super::platform::identity("EUID"), 0, 0o600)
    } else {
        return Err(io::ErrorKind::PermissionDenied.into());
    };
    #[cfg(unix)]
    let (owner, _, mode) = super::platform::file_access(path, &meta, true)?;
    if !meta.is_file()
        || linked(&meta)
        || !trusted(owner, mode)
        || !allow_root && owner != super::platform::identity("EUID")
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((file, meta))
}
pub(super) fn open(
    path: &Path,
    automatic: &std::collections::HashSet<PathBuf>,
) -> io::Result<File> {
    if let Some(dir) = path.parent()
        && automatic.contains(dir)
    {
        if !trusted_ancestors(dir) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        return checked_file(path);
    }
    File::open(path)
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
    if trusted_dir(root) {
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
        trusted_dir(dir)
            && dir
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes().first().is_some_and(u8::is_ascii_digit))
    }) {
        libs.push(version.join("functions"));
    }
    for lib in libs {
        let mut paths = Vec::new();
        tree(&lib, &mut paths);
        if paths
            .iter()
            .any(|p| checked_file(&p.join("is-at-least")).is_ok())
        {
            let mut site = ["site-functions", "vendor-functions", "vendor-completions"]
                .map(|name| share.join(name))
                .into_iter()
                .filter(|dir| trusted_dir(dir))
                .collect::<Vec<_>>();
            site.append(&mut paths);
            return site;
        }
    }
    vec![]
}

fn packaged_share(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.parent()?.join("share/zeta"))
}

fn discover() -> OsString {
    if let Ok(exe) = env::current_exe()
        && let Some(share) = packaged_share(&exe)
        && trusted_ancestors(&share)
    {
        let paths = installed(&share);
        if !paths.is_empty() {
            return join(&paths);
        }
    }
    for bin in env::var_os("PATH").iter().flat_map(env::split_paths) {
        if !trusted_ancestors(&bin) {
            continue;
        }
        let exe = bin.join(format!("zsh{}", env::consts::EXE_SUFFIX));
        if !exe.is_file() {
            continue;
        }
        // Also handle /bin and package-manager links into a versioned prefix.
        for executable in std::iter::once(exe.clone()).chain(super::platform::physical_path(&exe)) {
            if let Some(prefix) = executable.parent().and_then(Path::parent)
                && trusted_ancestors(&prefix.join("share/zsh"))
            {
                let paths = installed(&prefix.join("share/zsh"));
                if !paths.is_empty() {
                    return join(&paths);
                }
            }
        }
    }

    if let Some(test) = env::var_os("ZETA_ZSH_TEST_DIR")
        && let Some(root) = Path::new(&test).parent()
        && trusted_ancestors(&root.join("Functions/Misc"))
        && checked_file(&root.join("Functions/Misc/is-at-least")).is_ok()
    {
        let mut paths = vec![];
        for child in children(&root.join("Functions")) {
            tree(&child, &mut paths);
        }
        tree(&root.join("Completion"), &mut paths);
        return join(&paths);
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
    #[cfg(windows)]
    #[test]
    fn ancestor_allows_new_siblings_but_protects_existing_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let drive = tmp.path().join("drive");
        crate::platform::fixture_directory_acl(&drive, "(A;;0x4;;;AU)(A;OICIIO;0x1301bf;;;AU)");
        assert!(directory_trust(&drive, true));
        assert!(!trusted_dir(&drive));
        let inherited = drive.join("inherited");
        fs::create_dir(&inherited).unwrap();
        assert!(!directory_trust(&inherited, true));
        for right in ["0x40", "SD", "WD", "WO"] {
            let dir = tmp.path().join(right);
            crate::platform::fixture_directory_acl(&dir, &format!("(A;;{right};;;AU)"));
            assert!(!directory_trust(&dir, true), "{right}");
        }
    }
    #[test]
    fn installed_split_or_flat_library_with_site_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join("share/zeta");
        fs::create_dir(share.parent().unwrap()).unwrap();
        assert_eq!(
            packaged_share(&tmp.path().join("bin/zeta")).as_ref(),
            Some(&share)
        );
        #[cfg(windows)]
        crate::platform::fixture_directory(&share, "FR");
        #[cfg(unix)]
        fs::create_dir(&share).unwrap();
        let site = share.join("site-functions");
        let root = share.join("5.9/functions");
        let misc = root.join("Misc");
        std::fs::create_dir_all(&misc).unwrap();
        std::fs::create_dir(&site).unwrap();
        assert!(installed(&share).is_empty());
        std::fs::write(misc.join("is-at-least"), []).unwrap();
        assert_eq!(
            installed(&share),
            [site.clone(), root.clone(), misc.clone()]
        );
        fs::remove_dir(&site).unwrap();
        #[cfg(windows)]
        crate::platform::fixture_directory(&site, "FW");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir(&site).unwrap();
            fs::set_permissions(&site, fs::Permissions::from_mode(0o777)).unwrap();
        }
        fs::write(site.join("hello"), "print site").unwrap();
        // A writable subtree inside the versioned library is excluded too.
        let nested = misc.join("extra");
        #[cfg(windows)]
        crate::platform::fixture_directory(&nested, "FW");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir(&nested).unwrap();
            fs::set_permissions(&nested, fs::Permissions::from_mode(0o777)).unwrap();
        }
        fs::create_dir(nested.join("child")).unwrap();
        fs::write(misc.join("hello"), "print trusted").unwrap();
        let dirs = installed(&share);
        assert_eq!(dirs, [root, misc.clone()]);
        let value = join(&dirs);
        let quoted = crate::expansion::quote_bytes(value.as_encoded_bytes());
        let script = format!(
            "FPATH={}; autoload -Uz hello; hello",
            String::from_utf8(quoted).unwrap()
        );
        let (status, out, err) = crate::tests::eval_at(&script, &share);
        assert_eq!(
            (status.last, out.as_str(), err.as_str()),
            (0, "trusted\n", "")
        );
        let below = site.join("nested");
        fs::create_dir(&below).unwrap();
        assert!(!trusted_ancestors(&below));
        // An untrusted parent also excludes nested functions from discovery.
        let old = share.join("5.8");
        fs::rename(&site, &old).unwrap();
        fs::create_dir_all(old.join("functions/Misc")).unwrap();
        fs::write(old.join("functions/Misc/is-at-least"), []).unwrap();
        fs::remove_file(misc.join("is-at-least")).unwrap();
        assert!(installed(&share).is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(old.join("hello"), fs::Permissions::from_mode(0o666)).unwrap();
        }
        assert!(checked_file(&old.join("hello")).is_err());
    }
}
