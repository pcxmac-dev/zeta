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
    scanned: bool,
    relative: Option<PathBuf>,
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
        self.scanned = true;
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
    #[cfg(windows)]
    lookup: Option<platform::PathLookup>,
    // Indexing a directory and publishing it in the hash are separate operations.
    visible: usize,
    named: Arc<Entries>,
    found: Arc<Entries>,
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
            let relative = path.is_relative().then(|| path.to_owned());
            if relative.is_some() {
                table.relative_to = Some(sh.cwd.clone());
                #[cfg(unix)]
                continue;
            }
            if seen.insert(path.to_owned()) {
                table.directories.push(Directory {
                    path: sh.cwd.join(path),
                    relative,
                    ..Default::default()
                });
            }
        }
        table
    }
    fn index_visible(&mut self, sh: &Shell<'_>) {
        for dir in &mut self.directories[..self.visible] {
            if !dir.scanned {
                dir.scan(sh);
            }
        }
    }
    fn record(&mut self, sh: &Shell<'_>, key: &[u8], path: &Path) {
        Arc::make_mut(&mut self.removed).remove(key);
        if let Some(i) = self
            .directories
            .iter()
            .position(|d| Some(d.path.as_path()) == path.parent())
        {
            if sh.options.contains("hashdirs") {
                self.visible = self.visible.max(i + 1);
            }
            if self.directories[i].relative.is_none() {
                Arc::make_mut(&mut self.found).insert(key.into(), word::directory_bytes(path));
            }
        }
    }
    fn executable(&self, sh: &Shell<'_>, name: &OsStr) -> Option<PathBuf> {
        key_span!("PATH search", name.as_encoded_bytes());
        #[cfg(windows)]
        if Path::new(name).file_name() == Some(name)
            && let Some(lookup) = &self.lookup
            && let Ok(path) = lookup.find(name)
        {
            return path;
        }
        platform::find_executable(name, &sh.cwd, &sh.environment)
    }
    fn refresh(&mut self, sh: &Shell<'_>) {
        for dir in &mut self.directories[..self.visible] {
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
        entries.extend(self.found.iter().map(|(k, v)| (k.clone(), v.clone())));
        entries.extend(self.named.iter().map(|(k, v)| (k.clone(), v.clone())));
        entries
    }
}
impl Shell<'_> {
    fn command_table(&self) -> MutexGuard<'_, Option<Table>> {
        let mut table = self.command_cache.0.lock().unwrap();
        if table.as_ref().is_none_or(|t| !t.matches(self)) {
            let mut next = Table::new(self);
            if let Some(previous) = table.take()
                && previous.path == next.path
            {
                next.named = previous.named;
                next.visible = previous.visible.min(next.directories.len());
                next.removed = previous.removed;
            }
            *table = Some(next);
        }
        let t = table.as_mut().unwrap();
        if t.relative_to.as_ref().is_some_and(|cwd| cwd != &self.cwd) {
            for d in &mut t.directories {
                if let Some(relative) = d.relative.take() {
                    *d = Directory {
                        path: self.cwd.join(&relative),
                        relative: Some(relative),
                        ..Default::default()
                    };
                }
            }
            #[cfg(windows)]
            {
                t.lookup = None;
            }
            t.relative_to = Some(self.cwd.clone());
        }
        table
    }
    pub(super) fn index_interactive_commands(&self) {
        if self.options.contains("hashlistall") {
            let mut guard = self.command_table();
            let table = guard.as_mut().unwrap();
            #[cfg(windows)]
            if table.lookup.is_none() && table.directories.len() >= 8 {
                let dirs = table
                    .directories
                    .iter()
                    .map(|dir| dir.path.clone())
                    .collect::<Vec<_>>();
                table.lookup = platform::PathLookup::new(&dirs, &self.environment);
            }
            for dir in &mut table.directories {
                if !dir.scanned {
                    dir.scan(self);
                }
            }
        }
    }
    pub(super) fn command_paths(&self) -> Entries {
        let mut guard = self.command_table();
        let t = guard.as_mut().unwrap();
        if self.options.contains("hashlistall") {
            t.visible = t.directories.len();
        }
        t.index_visible(self);
        t.list()
    }
    pub(super) fn command_parameter(&self, key: &[u8]) -> Option<Vec<u8>> {
        let mut guard = self.command_table();
        let t = guard.as_mut().unwrap();
        if t.removed.contains(key) {
            return None;
        }
        if let Some(p) = t.named.get(key).or_else(|| t.found.get(key)) {
            return Some(p.clone());
        }
        if self.options.contains("hashlistall") {
            t.visible = t.directories.len();
            t.index_visible(self);
            if let Some((_, value)) = t.search(key, self) {
                return Some(value);
            }
        }
        let path = t.executable(self, word::native(key).ok()?)?;
        if self.options.contains("hashcmds") {
            t.record(self, key, &path);
        }
        Some(word::directory_bytes(&path))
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
        if let Some(value) = t
            .named
            .get(key)
            .or_else(|| t.found.get(key).filter(|_| t.relative_to.is_none()))
        {
            let path = self.cwd.join(word::native(value).ok()?);
            if path.is_file() && platform::executable(&path, &self.environment) {
                return Some(path);
            }
        }
        let path = t.executable(self, name)?;
        if self.options.contains("hashcmds") || self.options.contains("correct") {
            t.record(self, key, &path);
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
        table.index_visible(self);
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
                    if let Ok(mut err) = platform::file(fds, 2) {
                        writeln!(
                            err,
                            "{cmd}: no such hash table element: {}",
                            String::from_utf8_lossy(arg)
                        )?;
                    }
                    status = 1;
                }
                for (k, v) in matches {
                    if remove {
                        Arc::make_mut(&mut table.named).remove(&k);
                        Arc::make_mut(&mut table.found).remove(&k);
                        Arc::make_mut(&mut table.removed).insert(k);
                    } else {
                        show(&k, &v)?;
                    }
                }
            } else {
                let (key, value) = if let Some(pos) = arg.iter().position(|&b| b == b'=') {
                    let (key, value) = (&arg[..pos], arg[pos + 1..].to_vec());
                    Arc::make_mut(&mut table.named).insert(key.to_vec(), value.clone());
                    Arc::make_mut(&mut table.removed).remove(key);
                    (key, value)
                } else if let Some(path) =
                    platform::find_executable(word::native(arg)?, &self.cwd, &self.environment)
                {
                    table.record(self, arg, &path);
                    (arg.as_slice(), word::directory_bytes(&path))
                } else {
                    if let Ok(mut err) = platform::file(fds, 2) {
                        writeln!(
                            err,
                            "{cmd}: no such command: {}",
                            String::from_utf8_lossy(arg)
                        )?;
                    }
                    status = 1;
                    continue;
                };
                if flags.contains(&b'v') {
                    show(key, &value)?;
                }
            }
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tool(path: &Path) {
        fs::write(path, []).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_snapshot_miss_probes_the_filesystem_even_with_an_unchanged_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD); hash -f", "test", &fds).unwrap();
        for name in ["late.EXE", "param.EXE", "equals.EXE"] {
            tool(&dir.path().join(name));
        }
        // Model the directory timestamp coalescing several creations into one tick.
        let mut guard = sh.command_table();
        let entry = &mut guard.as_mut().unwrap().directories[0];
        entry.stamp = entry.modified();
        drop(guard);
        assert_eq!(
            sh.find_command(OsStr::new("late.EXE"), false),
            Some(dir.path().join("late.EXE"))
        );
        assert_eq!(
            sh.command_parameter(b"param.EXE"),
            Some(word::directory_bytes(&dir.path().join("param.EXE")))
        );
        assert_eq!(
            sh.evaluate(b"[[ =equals.EXE = */equals.EXE ]]", "test", &fds)
                .unwrap(),
            0
        );
        assert!(sh.command_paths().contains_key(b"late.EXE".as_slice()));
    }

    #[test]
    fn hashdirs_republishes_an_unhashed_executable_on_use() {
        let dir = tempfile::tempdir().unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        assert_eq!(
            sh.evaluate(
                b"path=($PWD); setopt hashdirs; hash -f; unhash sample.EXE",
                "test",
                &fds
            )
            .unwrap(),
            0
        );
        assert_eq!(sh.command_parameter(b"sample.EXE"), None);
        sh.find_command(OsStr::new("sample.EXE"), false).unwrap();
        assert!(sh.command_paths().contains_key(b"sample.EXE".as_slice()));
        assert!(sh.command_parameter(b"sample.EXE").is_some());
    }

    #[test]
    fn explicit_hashes_and_directory_visibility_survive_cd_and_temporary_paths() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        for code in [
            "path=(. $PWD); unsetopt hashlistall; hash -f; hash custom=kept",
            "cd sub",
            "PATH=missing :",
            "path=(missing) :",
            "PATH=missing PATHEXT=.BAT :",
        ] {
            assert_eq!(sh.evaluate(code.as_bytes(), "test", &fds).unwrap(), 0);
            let table = sh.command_paths();
            assert_eq!(table.get(b"custom".as_slice()).unwrap(), b"kept", "{code}");
            assert!(table.contains_key(b"sample.EXE".as_slice()), "{code}");
        }
        sh.evaluate(b"PATH=$PATH", "test", &fds).unwrap();
        assert!(!sh.command_paths().contains_key(b"custom".as_slice()));
    }

    #[test]
    fn hash_name_skips_non_executable_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("first")).unwrap();
        fs::create_dir(dir.path().join("first/sample.EXE")).unwrap();
        fs::write(dir.path().join("first/note.txt"), []).unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        assert_eq!(
            sh.evaluate(b"path=($PWD/first $PWD); hash sample.EXE", "test", &fds)
                .unwrap(),
            0
        );
        assert_eq!(
            sh.command_parameter(b"sample.EXE"),
            Some(word::directory_bytes(&dir.path().join("sample.EXE")))
        );
        assert_eq!(sh.evaluate(b"hash note.txt", "test", &fds).unwrap(), 1);
    }

    #[test]
    fn resolution_falls_back_from_a_stale_explicit_hash() {
        let dir = tempfile::tempdir().unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD); hash sample.EXE=missing", "test", &fds)
            .unwrap();
        assert_eq!(
            sh.find_command(OsStr::new("sample.EXE"), false),
            Some(dir.path().join("sample.EXE"))
        );
    }

    #[test]
    fn ordinary_resolution_leaves_directory_listings_lazy() {
        let dir = tempfile::tempdir().unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(
            b"path=($PWD $PWD/later); unsetopt interactive hashdirs",
            "test",
            &fds,
        )
        .unwrap();
        sh.find_command(OsStr::new("sample.EXE"), false).unwrap();
        assert!(
            sh.command_table()
                .as_ref()
                .unwrap()
                .directories
                .iter()
                .all(|d| !d.scanned)
        );
        sh.command_paths();
        assert!(
            sh.command_table()
                .as_ref()
                .unwrap()
                .directories
                .iter()
                .all(|d| d.scanned)
        );
    }
}
