//! PATH directory indexes and the entries exposed by the shell's command hash.
use super::*;
use std::{
    ffi::{OsStr, OsString},
    path::Path,
    sync::{Mutex, MutexGuard},
    time::SystemTime,
};

type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Clone, Default)]
struct Directory {
    path: PathBuf,
    stamp: Option<SystemTime>,
    #[cfg(unix)]
    unreadable: bool,
    #[cfg(windows)]
    watch: Option<Arc<platform::DirectoryWatch>>,
    entries: Arc<Entries>,
    #[cfg(windows)]
    folded: Arc<Entries>,
}
impl Directory {
    fn modified(&self) -> Option<SystemTime> {
        self.path.metadata().and_then(|m| m.modified()).ok()
    }

    fn scan(&mut self, shell: &Shell<'_>) {
        key_span!("scan", self.path.as_os_str().as_encoded_bytes());
        #[cfg(windows)]
        {
            self.watch = platform::DirectoryWatch::new(&self.path);
        }
        self.stamp = self.modified();
        let mut entries = Entries::new();
        #[cfg(windows)]
        let mut stems = BTreeMap::new();
        #[cfg(windows)]
        let extensions = shell
            .environment
            .get("PATHEXT")
            .and_then(OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD")
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_start_matches('.'))
            .collect::<Vec<_>>();
        let listing = self.path.read_dir();
        #[cfg(unix)]
        {
            self.unreadable = listing
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied);
        }
        if let Ok(files) = listing {
            for file in files.flatten() {
                let path = file.path();
                #[cfg(unix)]
                if shell.options.contains("hashexecutablesonly")
                    && !(path.is_file() && platform::executable(&path, &shell.environment))
                {
                    continue;
                }
                #[cfg(windows)]
                {
                    let rank = path.extension().and_then(OsStr::to_str).and_then(|ext| {
                        extensions.iter().position(|s| ext.eq_ignore_ascii_case(s))
                    });
                    let runnable = rank.is_some()
                        && file
                            .file_type()
                            .is_ok_and(|t| t.is_file() || t.is_symlink() && path.is_file());
                    if shell.options.contains("hashexecutablesonly") && !runnable {
                        continue;
                    }
                    if let (true, Some(rank), Some(stem)) = (runnable, rank, path.file_stem()) {
                        let key = fold(stem.as_encoded_bytes());
                        let candidate = stems
                            .entry(key)
                            .or_insert_with(|| (rank, stem.to_owned(), path.clone()));
                        if rank < candidate.0 {
                            *candidate = (rank, stem.to_owned(), path.clone());
                        }
                    }
                }
                entries.insert(
                    file.file_name().as_encoded_bytes().into(),
                    word::directory_bytes(&path),
                );
            }
        }
        #[cfg(windows)]
        {
            for (_, (_, stem, path)) in stems {
                entries.insert(stem.as_encoded_bytes().into(), word::directory_bytes(&path));
            }
            self.folded = Arc::new(entries.iter().map(|(k, v)| (fold(k), v.clone())).collect());
        }
        self.entries = Arc::new(entries);
    }
    fn lookup(&self, key: &[u8]) -> Option<&Vec<u8>> {
        #[cfg(windows)]
        {
            self.folded.get(key)
        }
        #[cfg(unix)]
        {
            self.entries.get(key)
        }
    }
}
#[cfg(windows)]
fn fold(name: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(name) {
        Ok(name) => name.to_lowercase().into_bytes(),
        Err(_) => name.to_ascii_lowercase(),
    }
}

#[derive(Clone, Default)]
struct Table {
    path: Option<OsString>,
    extensions: Option<OsString>,
    relative_to: Option<PathBuf>,
    executables_only: bool,
    directories: Vec<Directory>,
    // Indexing a directory and publishing it in the hash are separate operations.
    visible: usize,
    named: Arc<Entries>,
    removed: Arc<HashSet<Vec<u8>>>,
}
#[derive(Default)]
pub(super) struct CommandTable(Mutex<Option<Table>>);
impl Clone for CommandTable {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.0.lock().unwrap().clone()))
    }
}
impl Table {
    fn matches(&self, sh: &Shell<'_>) -> bool {
        self.path.as_deref() == sh.environment.get("PATH")
            && self.extensions.as_deref() == sh.environment.get("PATHEXT")
            && self.executables_only == sh.options.contains("hashexecutablesonly")
            && self.relative_to.as_ref().is_none_or(|cwd| cwd == &sh.cwd)
    }
    fn new(sh: &Shell<'_>) -> Self {
        let mut seen = HashSet::new();
        let mut table = Self {
            path: sh.environment.get("PATH").map(Into::into),
            extensions: sh.environment.get("PATHEXT").map(Into::into),
            executables_only: sh.options.contains("hashexecutablesonly"),
            ..Default::default()
        };
        for path in sh.environment.search_path() {
            if path.is_relative() {
                table.relative_to = Some(sh.cwd.clone());
                #[cfg(unix)]
                continue;
            }
            let path = sh.cwd.join(path);
            if seen.insert(path.clone()) {
                let mut dir = Directory {
                    path,
                    ..Default::default()
                };
                dir.scan(sh);
                table.directories.push(dir);
            }
        }
        table
    }
    fn refresh(&mut self, sh: &Shell<'_>) {
        for dir in &mut self.directories {
            #[cfg(windows)]
            if let Some(watch) = &dir.watch {
                if !watch.changed() {
                    continue;
                }
                // Arm before sampling mtime to cover concurrent creation.
                dir.watch = platform::DirectoryWatch::new(&dir.path);
            }
            if dir.modified() != dir.stamp {
                dir.scan(sh);
            }
        }
    }
    fn search(&mut self, key: &[u8], sh: &Shell<'_>) -> Option<(usize, Vec<u8>)> {
        #[cfg(windows)]
        let folded = fold(key);
        #[cfg(windows)]
        let key = folded.as_slice();
        let find = |dirs: &[Directory]| {
            dirs.iter()
                .enumerate()
                .find_map(|(i, d)| Some((i, d.lookup(key)?.clone())))
        };
        if let Some(hit) = find(&self.directories) {
            return Some(hit);
        }
        self.refresh(sh);
        find(&self.directories)
    }
    fn list(&self) -> Entries {
        let mut entries = Entries::new();
        for dir in self.directories[..self.visible].iter().rev() {
            entries.extend(
                dir.entries
                    .iter()
                    .filter(|(k, _)| !self.removed.contains(*k))
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        entries.extend(self.named.iter().map(|(k, v)| (k.clone(), v.clone())));
        entries
    }
}
impl Shell<'_> {
    fn command_table(&self) -> MutexGuard<'_, Option<Table>> {
        let mut table = self.command_cache.0.lock().unwrap();
        if table.as_ref().is_none_or(|t| !t.matches(self)) {
            *table = Some(Table::new(self));
        }
        table
    }
    pub(super) fn command_paths(&self) -> Entries {
        let mut guard = self.command_table();
        let t = guard.as_mut().unwrap();
        if self.options.contains("hashlistall") {
            t.visible = t.directories.len();
        }
        t.list()
    }
    pub(super) fn command_parameter(&self, key: &[u8]) -> Option<Vec<u8>> {
        if !self.options.contains("hashlistall") {
            return self
                .find_command(word::native(key).ok()?, false)
                .map(|p| word::directory_bytes(&p));
        }
        let mut guard = self.command_table();
        let t = guard.as_mut().unwrap();
        t.visible = t.directories.len();
        if let Some(p) = t.named.get(key) {
            return Some(p.clone());
        }
        if t.removed.contains(key) {
            return None;
        }
        t.search(key, self).map(|(_, v)| v)
    }
    pub(super) fn find_command(&self, name: &OsStr, default_path: bool) -> Option<PathBuf> {
        key_span!("find command", name.as_encoded_bytes());
        if default_path || Path::new(name).file_name() != Some(name) {
            let mut env = self.environment.clone();
            env.use_default_path = default_path;
            return platform::find_executable(name, &self.cwd, &env);
        }
        let mut guard = self.command_table();
        let t = guard.as_mut().unwrap();
        let key = name.as_encoded_bytes();
        if let Some(path) = t.named.get(key) {
            return Some(self.cwd.join(word::native(path).ok()?));
        }
        if !(self.options.contains("hashcmds") || self.options.contains("correct")) {
            return platform::find_executable(name, &self.cwd, &self.environment);
        }
        #[cfg(unix)]
        if t.relative_to.is_some() || t.directories.iter().any(|d| d.unreadable) {
            // An earlier relative or searchable-but-unreadable directory can
            // supply a command even though it has no published directory index.
            return platform::find_executable(name, &self.cwd, &self.environment);
        }
        let (i, value) = t.search(key, self)?;
        let path = PathBuf::from(word::native(&value).ok()?);
        if !path.is_file() || !platform::executable(&path, &self.environment) {
            return platform::find_executable(name, &self.cwd, &self.environment);
        }
        if self.options.contains("hashdirs") {
            t.visible = t.visible.max(i + 1);
        } else {
            Arc::make_mut(&mut t.named).insert(key.to_vec(), value);
        }
        Some(path)
    }
    pub(super) fn hash_commands(
        &self,
        cmd: &str,
        flags: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let show = |name: &[u8], value: &[u8]| -> Result<()> {
            let mut out = platform::file(fds, 1)?;
            if flags.contains(&b'L') {
                out.write_all(b"hash ")?;
            }
            out.write_all(&expansion::quote_bytes(name))?;
            out.write_all(b"=")?;
            out.write_all(&expansion::quote_bytes(value))?;
            out.write_all(b"\n")?;
            Ok(())
        };
        let remove = cmd == "unhash";
        let mut guard = self.command_table();
        let table = guard.as_mut().unwrap();
        if flags.contains(&b'f') {
            table.visible = table.directories.len();
        }
        if args.is_empty() {
            if remove {
                return Err(Fault::error("not enough arguments"));
            }
            if !flags.contains(&b'f') {
                for (k, v) in table.list() {
                    show(&k, &v)?;
                }
            }
        }
        let mut status = 0;
        for arg in args {
            if flags.contains(&b'm') || remove {
                let matches = if flags.contains(&b'm') {
                    let pat = self.compile_pattern(arg)?;
                    table
                        .list()
                        .into_iter()
                        .filter(|(k, _)| pat.matches(k))
                        .collect::<Vec<_>>()
                } else {
                    table.list().remove_entry(arg).into_iter().collect()
                };
                if matches.is_empty() && remove {
                    status = 1;
                }
                for (k, v) in matches {
                    if remove {
                        Arc::make_mut(&mut table.named).remove(&k);
                        Arc::make_mut(&mut table.removed).insert(k);
                    } else {
                        show(&k, &v)?;
                    }
                }
            } else {
                let (key, value) = if let Some(pos) = arg.iter().position(|&b| b == b'=') {
                    (&arg[..pos], arg[pos + 1..].to_vec())
                } else if let Some((i, value)) = table.search(arg, self) {
                    if self.options.contains("hashdirs") {
                        table.visible = table.visible.max(i + 1);
                    }
                    (arg.as_slice(), value)
                } else {
                    status = 1;
                    continue;
                };
                Arc::make_mut(&mut table.removed).remove(key);
                Arc::make_mut(&mut table.named).insert(key.to_vec(), value.clone());
                if flags.contains(&b'v') {
                    show(key, &value)?;
                }
            }
        }
        Ok(status)
    }
}
