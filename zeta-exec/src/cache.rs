//! On-disk envelope for a compiled source. Cache failures are ordinary misses.
use crate::{Shell, fpath, jobs, platform};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use zeta_parse::binary;
#[cfg(test)]
mod tests;

const MAGIC: &[u8; 8] = b"ZETATREE";
const HEADER: usize = 8 + 1 + 32 + 32;
const CAP: u64 = 64 << 20;

fn root(mut var: impl FnMut(&str) -> Option<OsString>) -> Option<PathBuf> {
    let mut absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    #[cfg(windows)]
    let root = absolute("LOCALAPPDATA")?.join("zeta/cache");
    #[cfg(unix)]
    let root = absolute("XDG_CACHE_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".cache")))?
        .join("zeta");
    Some(root)
}

fn private_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || fpath::linked(&meta) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(windows)]
    let safe = platform::private_cache_directory(path)?;
    #[cfg(unix)]
    let safe = {
        let (owner, _, mode) = platform::file_access(path, &meta, false)?;
        owner == platform::identity("EUID") && mode & 0o077 == 0
    };
    if !safe {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

struct RootGuard {
    #[cfg(windows)]
    handles: Vec<fs::File>,
}

// On Windows LOCALAPPDATA is the configured storage base. Pin that directory
// and each component beneath it, refusing junctions and renames during use.
// On Unix verify the owner and write permissions back to the filesystem root.
fn open_root(root: &Path, create: bool) -> io::Result<RootGuard> {
    if !root.is_absolute()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(windows)]
    let mut guard = RootGuard {
        handles: Vec::new(),
    };
    #[cfg(unix)]
    let guard = RootGuard {};
    #[cfg(windows)]
    let parents = root.ancestors().take(3);
    #[cfg(unix)]
    let parents = root.ancestors();
    for path in parents.collect::<Vec<_>>().into_iter().rev() {
        if create && !path.exists() {
            ensure_dir(path)?;
        }
        #[cfg(windows)]
        let meta = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::*;
            let file = fs::File::options()
                .access_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(path)
                .map_err(|e| io::Error::new(e.kind(), format!("pin {}: {e}", path.display())))?;
            let meta = file.metadata()?;
            guard.handles.push(file);
            meta
        };
        #[cfg(unix)]
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() || fpath::linked(&meta) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (meta.uid() != 0 && meta.uid() != platform::identity("EUID"))
                || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
    }
    private_dir(root)?;
    Ok(guard)
}
fn ensure_dir(path: &Path) -> io::Result<()> {
    if private_dir(path).is_ok() {
        return Ok(());
    }
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    };
    #[cfg(windows)]
    let made = platform::create_cache_dir(path);
    match made {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => private_dir(path),
        other => other,
    }
}
fn field(h: &mut blake3::Hasher, data: &[u8]) {
    h.update(&(data.len() as u64).to_le_bytes());
    h.update(data);
}

pub(super) struct Entry {
    root: PathBuf,
    path: PathBuf,
    key: blake3::Hash,
}
impl Entry {
    pub(super) fn for_file(
        shell: &mut Shell<'_>,
        raw: &[u8],
        suppress_alias: bool,
    ) -> Option<Self> {
        if !shell.options.contains("zetacompilecache")
            || shell
                .get("ZETA_NO_CACHE")
                .is_some_and(|v| v.scalar() == b"1")
        {
            return None;
        }
        let root = root(|name| {
            crate::word::native(&shell.get(name)?.scalar())
                .ok()
                .map(Into::into)
        })?;
        let mut hash = blake3::Hasher::new();
        field(&mut hash, env!("CARGO_PKG_VERSION").as_bytes());
        field(&mut hash, env!("ZETA_BUILD_ID").as_bytes());
        field(&mut hash, shell.emulation.as_bytes());
        let mut flags = vec![binary::VERSION];
        jobs::write_parser_options(&mut flags, shell.parser_options());
        for name in [
            "aliases",
            "aliasfuncdef",
            "posixaliases",
            "ksharrays",
            "shglob",
            "multifuncdef",
            "shortloops",
            "shortrepeat",
        ] {
            flags.push(u8::from(shell.options.contains(name)));
        }
        let aliases = !suppress_alias && !shell.no_alias && shell.options.contains("aliases");
        flags.push(u8::from(aliases));
        field(&mut hash, &flags);
        if aliases {
            for (name, value) in shell.global_aliases.iter() {
                field(&mut hash, name);
                field(&mut hash, value);
            }
        }
        field(&mut hash, raw);
        let key = hash.finalize();
        let hex = key.to_hex();
        let path = root.join(&hex[..2]).join(format!("{}.ztc", &hex[2..]));
        Some(Self { root, path, key })
    }
    pub(super) fn load(&self) -> Option<(fs::File, Vec<u8>)> {
        let _root = open_root(&self.root, false).ok()?;
        self.load_from_shard()
    }
    fn load_from_shard(&self) -> Option<(fs::File, Vec<u8>)> {
        private_dir(self.path.parent()?).ok()?;
        let mut file = fpath::checked_owner_file(&self.path, false).ok()?;
        let len = file.metadata().ok()?.len();
        if !(HEADER as u64..=CAP).contains(&len) {
            return None;
        }
        let mut header = [0; HEADER];
        file.read_exact(&mut header).ok()?;
        if &header[..8] != MAGIC
            || header[8] != binary::VERSION
            || &header[9..41] != self.key.as_bytes()
        {
            return None;
        }
        let mut payload = Vec::with_capacity(len as usize - HEADER);
        (&mut file)
            .take(CAP + 1 - HEADER as u64)
            .read_to_end(&mut payload)
            .ok()?;
        if payload.len() + HEADER != len as usize
            || header[41..] != *blake3::keyed_hash(self.key.as_bytes(), &payload).as_bytes()
        {
            return None;
        }
        Some((file, payload))
    }
    pub(super) fn store(&self, payload: &[u8]) -> io::Result<()> {
        if payload.len() as u64 + HEADER as u64 > CAP {
            return Ok(());
        }
        let _root = open_root(&self.root, true)?;
        let _lock = writer_lock(&self.root)?;
        // Another shell can finish compiling the same key while we parse.
        if self
            .load_from_shard()
            .is_some_and(|(_, existing)| existing == payload)
        {
            return Ok(());
        }
        let shard = self.path.parent().unwrap();
        ensure_dir(shard)?;
        let mut tmp = tempfile::Builder::new().make_in(shard, create_private_file)?;
        tmp.write_all(MAGIC)?;
        tmp.write_all(&[binary::VERSION])?;
        tmp.write_all(self.key.as_bytes())?;
        tmp.write_all(blake3::keyed_hash(self.key.as_bytes(), payload).as_bytes())?;
        tmp.write_all(payload)?;
        tmp.persist(&self.path)?;
        prune(&self.root, CAP)
    }
}

fn create_private_file(path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        platform::create_cache_file(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }
}
fn writer_lock(root: &Path) -> io::Result<fs::File> {
    let path = root.join(".compile-lock");
    let file = match create_private_file(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fpath::checked_owner_file(&path, false)?
        }
        Err(e) => return Err(e),
    };
    file.lock()?;
    Ok(file)
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
// Only our hash-shaped entries participate. Other zeta cache users and files
// being published by a concurrent shell are left alone.
fn prune(root: &Path, cap: u64) -> io::Result<()> {
    let mut entries = vec![];
    let mut total = 0u64;
    for shard in fs::read_dir(root)? {
        let shard = shard?;
        if !shard.file_name().to_str().is_some_and(|s| hex(s, 2))
            || private_dir(&shard.path()).is_err()
        {
            continue;
        }
        for entry in fs::read_dir(shard.path())? {
            let entry = entry?;
            if !entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".ztc"))
                .is_some_and(|s| hex(s, 62))
            {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_file() || fpath::linked(&meta) {
                continue;
            }
            entries.push((meta.modified()?, entry.path(), meta.len()));
            total = total.saturating_add(meta.len());
        }
    }
    if total > cap || cap == 0 {
        entries.sort_unstable();
        for (_, path, size) in entries {
            if cap != 0 && total <= cap {
                break;
            }
            match fs::remove_file(path) {
                Ok(()) => total -= size,
                Err(e) if e.kind() == io::ErrorKind::NotFound => total -= size,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}
pub fn clear_cache() -> io::Result<()> {
    let path = root(|k| env::var_os(k)).ok_or(io::ErrorKind::NotFound)?;
    match open_root(&path, false) {
        Ok(_root) => {
            let _lock = writer_lock(&path)?;
            prune(&path, 0)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
pub(super) fn hit(file: fs::File) {
    let _ = file.set_modified(SystemTime::now());
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
}

#[cfg(test)]
thread_local! { pub(super) static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
