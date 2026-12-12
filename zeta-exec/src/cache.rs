//! On-disk envelope for a compiled source. Cache failures are ordinary misses.
use crate::{Shell, fpath, jobs, platform};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime},
};
use zeta_parse::binary;
#[cfg(test)]
mod tests;

const MAGIC: &[u8; 8] = b"ZETATREE";
const HEADER: usize = 8 + 1 + 32 + 32;
const CAP: u64 = 64 << 20;
const PRUNE_HEADROOM: u64 = CAP / 8;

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

const TEMP_PREFIX: &str = ".zeta-compile-";
const STALE_TEMP: Duration = Duration::from_secs(600);
const TOUCH_INTERVAL: Duration = Duration::from_secs(24 * 3600);

struct Directory {
    path: PathBuf,
    _pin: fs::File,
}

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        #[cfg(windows)]
        let pin = platform::private_cache_directory(path)?;
        #[cfg(unix)]
        let pin = {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let file = fs::File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)?;
            let meta = file.metadata()?;
            if meta.uid() != platform::identity("EUID") || meta.mode() & 0o077 != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            file
        };
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            // Resolve children relative to the verified inode even after a rename.
            let anchored = PathBuf::from(format!("/proc/self/fd/{}", pin.as_raw_fd()));
            if anchored.is_dir() {
                anchored
            } else {
                path.to_owned()
            }
        };
        #[cfg(not(target_os = "linux"))]
        let path = path.to_owned();
        Ok(Self { path, _pin: pin })
    }
    fn get(path: &Path, create: bool) -> io::Result<Self> {
        match Self::open(path) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                ensure_dir(path)?;
                Self::open(path)
            }
            other => other,
        }
    }
}

struct RootGuard {
    directory: Directory,
    shards: [OnceLock<Directory>; 256],
    #[cfg(windows)]
    _handles: Vec<fs::File>,
}

impl RootGuard {
    fn shard(&self, index: u8, create: bool) -> io::Result<&Directory> {
        let slot = &self.shards[usize::from(index)];
        if let Some(dir) = slot.get() {
            return Ok(dir);
        }
        let dir = Directory::get(&self.directory.path.join(format!("{index:02x}")), create)?;
        Ok(slot.get_or_init(|| dir))
    }
}

#[derive(Default)]
pub(super) struct Directories(Mutex<Option<(PathBuf, Arc<RootGuard>)>>);

impl Directories {
    fn get(&self, path: &Path, create: bool) -> io::Result<Arc<RootGuard>> {
        // Only descriptor-relative lookups can reuse the guard across operations.
        if cfg!(target_os = "linux")
            && let Ok(mut cached) = self.0.try_lock()
        {
            if let Some((name, guard)) = &*cached
                && name == path
            {
                return Ok(guard.clone());
            }
            let guard = Arc::new(open_root(path, create)?);
            if guard.directory.path != path {
                *cached = Some((path.into(), guard.clone()));
            }
            return Ok(guard);
        }
        open_root(path, create).map(Arc::new)
    }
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
    let mut handles = Vec::new();
    #[cfg(windows)]
    let parents = root.ancestors().skip(1).take(2);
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
                .access_mode(FILE_LIST_DIRECTORY)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(path)
                .map_err(|e| io::Error::new(e.kind(), format!("pin {}: {e}", path.display())))?;
            let meta = file.metadata()?;
            handles.push(file);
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
    Ok(RootGuard {
        directory: Directory::get(root, create)?,
        shards: std::array::from_fn(|_| OnceLock::new()),
        #[cfg(windows)]
        _handles: handles,
    })
}
fn ensure_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    };
    #[cfg(windows)]
    let made = platform::create_cache_dir(path);
    match made {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}
fn field(h: &mut blake3::Hasher, data: &[u8]) {
    h.update(&(data.len() as u64).to_le_bytes());
    h.update(data);
}

pub(super) struct Entry {
    root: PathBuf,
    dirs: Arc<Directories>,
    path: PathBuf,
    key: blake3::Hash,
}
impl Entry {
    pub(super) fn for_file(
        shell: &mut Shell<'_>,
        raw: &[u8],
        suppress_alias: bool,
    ) -> Option<Self> {
        if !shell.options.contains_id(opt!("zetacompilecache"))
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
        for id in [
            opt!("aliases"),
            opt!("aliasfuncdef"),
            opt!("posixaliases"),
            opt!("ksharrays"),
            opt!("shglob"),
            opt!("multifuncdef"),
            opt!("shortloops"),
            opt!("shortrepeat"),
        ] {
            flags.push(u8::from(shell.options.contains_id(id)));
        }
        let aliases =
            !suppress_alias && !shell.no_alias && shell.options.contains_id(opt!("aliases"));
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
        Some(Self {
            root,
            dirs: shell.compile_dirs.clone(),
            path,
            key,
        })
    }
    pub(super) fn load(&self) -> Option<Hit> {
        let root = self.dirs.get(&self.root, false).ok()?;
        let shard = root.shard(self.key.as_bytes()[0], false).ok()?;
        let path = shard.path.join(self.path.file_name()?);
        self.read_hit(&path)
    }
    fn read_hit(&self, path: &Path) -> Option<Hit> {
        let (mut file, meta) = fpath::checked_file_options(path, false, false).ok()?;
        let len = meta.len();
        if !(HEADER as u64..=CAP).contains(&len) {
            return None;
        }
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes).ok()?;
        if &bytes[..8] != MAGIC
            || bytes[8] != binary::VERSION
            || &bytes[9..41] != self.key.as_bytes()
            || bytes[41..HEADER]
                != *blake3::keyed_hash(self.key.as_bytes(), &bytes[HEADER..]).as_bytes()
        {
            return None;
        }
        Some(Hit {
            file,
            modified: meta.modified().ok(),
            bytes,
        })
    }
    pub(super) fn store(&self, payload: &[u8]) -> io::Result<()> {
        if payload.len() as u64 + HEADER as u64 > CAP {
            return Ok(());
        }
        let root = self.dirs.get(&self.root, true)?;
        match self.store_in(&root, payload) {
            Err(e) if cfg!(target_os = "linux") && e.kind() == io::ErrorKind::NotFound => {
                // A removed root or shard cannot accept new children via its old fd.
                let mut cached = self.dirs.0.lock().unwrap();
                if cached.as_ref().is_some_and(|(_, g)| Arc::ptr_eq(g, &root)) {
                    *cached = None;
                }
                drop(cached);
                self.store_in(&*self.dirs.get(&self.root, true)?, payload)
            }
            result => result,
        }
    }
    fn store_in(&self, root: &RootGuard, payload: &[u8]) -> io::Result<()> {
        let mut lock = lock_file(&root.directory.path)?;
        lock.try_lock()?;
        let shard = root.shard(self.key.as_bytes()[0], true)?;
        let path = shard.path.join(self.path.file_name().unwrap());
        if self
            .read_hit(&path)
            .is_some_and(|hit| hit.payload() == payload)
        {
            return Ok(());
        }
        let size = HEADER as u64 + payload.len() as u64;
        // Reserve before creating the temporary file. Interrupted publications
        // and replacements can overestimate use until the next reconciliation.
        let mut counter = [0; 16];
        let estimate = lock.read_exact(&mut counter).ok().and_then(|()| {
            let total = u64::from_le_bytes(counter[..8].try_into().unwrap());
            (counter[8..] == (!total).to_le_bytes()).then_some(total)
        });
        let available = CAP - size;
        let total = match estimate {
            Some(n) if n <= available => n,
            _ => prune(root, Some(available.saturating_sub(PRUNE_HEADROOM)))?,
        };
        write_total(&mut lock, total + size)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .make_in(&shard.path, create_private_file)?;
        tmp.write_all(MAGIC)?;
        tmp.write_all(&[binary::VERSION])?;
        tmp.write_all(self.key.as_bytes())?;
        tmp.write_all(blake3::keyed_hash(self.key.as_bytes(), payload).as_bytes())?;
        tmp.write_all(payload)?;
        tmp.persist(path)?;
        Ok(())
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
fn lock_file(root: &Path) -> io::Result<fs::File> {
    let path = root.join(".compile-lock");
    match create_private_file(&path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fpath::checked_file_options(&path, false, true).map(|(file, _)| file)
        }
        result => result,
    }
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn write_total(lock: &mut fs::File, total: u64) -> io::Result<()> {
    lock.rewind()?;
    let mut counter = [0; 16];
    counter[..8].copy_from_slice(&total.to_le_bytes());
    counter[8..].copy_from_slice(&(!total).to_le_bytes());
    lock.write_all(&counter)
}

// Caller holds the publication lock. None means an explicit clear.
fn prune(root: &RootGuard, cap: Option<u64>) -> io::Result<u64> {
    let mut entries = vec![];
    let mut total = 0u64;
    for shard in fs::read_dir(&root.directory.path)? {
        let name = shard?.file_name();
        let Some(name) = name.to_str().filter(|s| hex(s, 2)) else {
            continue;
        };
        let Ok(dir) = root.shard(u8::from_str_radix(name, 16).unwrap(), false) else {
            continue;
        };
        for entry in fs::read_dir(&dir.path)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let temp = [TEMP_PREFIX, ".tmp"].iter().any(|prefix| {
                name.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                })
            });
            if !temp && !name.strip_suffix(".ztc").is_some_and(|s| hex(s, 62)) {
                continue;
            }
            let meta = fs::symlink_metadata(entry.path())?;
            if !meta.is_file() || fpath::linked(&meta) {
                continue;
            }
            let modified = meta.modified()?;
            if cap.is_none() || temp && modified.elapsed().is_ok_and(|age| age >= STALE_TEMP) {
                fs::remove_file(entry.path())?;
            } else {
                entries.push((modified, entry.path(), meta.len()));
                total = total.saturating_add(meta.len());
            }
        }
    }
    if let Some(cap) = cap
        && total > cap
    {
        entries.sort_unstable();
        for (_, path, size) in entries {
            fs::remove_file(path)?;
            total -= size;
            if total <= cap {
                break;
            }
        }
    }
    Ok(total)
}
pub fn clear_cache() -> io::Result<PathBuf> {
    let path = root(|k| env::var_os(k)).ok_or(io::ErrorKind::NotFound)?;
    clear_directory(&path)?;
    Ok(path)
}
fn clear_directory(path: &Path) -> io::Result<()> {
    match open_root(path, false) {
        Ok(root) => {
            let mut lock = lock_file(&root.directory.path)?;
            lock.lock()?;
            let total = prune(&root, None)?;
            write_total(&mut lock, total)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(())
}

pub(super) struct Hit {
    bytes: Vec<u8>,
    file: fs::File,
    modified: Option<SystemTime>,
}
impl Hit {
    pub(super) fn payload(&self) -> &[u8] {
        &self.bytes[HEADER..]
    }
    pub(super) fn touch(self) {
        if self
            .modified
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= TOUCH_INTERVAL)
        {
            let _ = self.file.set_modified(SystemTime::now());
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
    }
}

#[cfg(test)]
thread_local! { pub(super) static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
