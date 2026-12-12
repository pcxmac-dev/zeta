//! PATH directory indexes and the entries exposed by the shell's command hash.
use super::*;
use std::{
    ffi::OsStr,
    path::Path,
    sync::{Mutex, MutexGuard},
};

type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

// Per PATH snapshot, including watched names, folded aliases and temporary
// stem records. Never publish a partially enumerated directory.
#[derive(Clone, Copy)]
struct Budget {
    records: usize,
    bytes: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            records: 256 * 1024,
            bytes: 64 * 1024 * 1024,
        }
    }
}
impl Budget {
    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.records = self.records.checked_sub(1)?;
        self.bytes = self.bytes.checked_sub(bytes)?;
        Some(())
    }
}

#[derive(Clone, Default)]
struct Directory {
    path: PathBuf,
    scanned: bool,
    watch: Option<Arc<platform::DirectoryWatch>>,
    // All observed names, including non-executables and dangling links.
    // This snapshot can be refreshed independently of the published hash.
    observed: Arc<HashSet<Vec<u8>>>,
    relative: Option<PathBuf>,
    entries: Arc<Entries>,
    #[cfg(windows)]
    folded: Arc<Entries>,
}
impl Directory {
    fn scan(&mut self, shell: &Shell<'_>, budget: &mut Budget) -> Option<()> {
        key_span!(Scan);
        let mut entries = Entries::new();
        #[cfg(windows)]
        let mut stems = BTreeMap::new();
        #[cfg(windows)]
        let extensions = || {
            shell
                .environment
                .path_extensions()
                .map(|s| s.trim_start_matches('.'))
        };
        let mut observed = HashSet::new();
        let (mut watch, listing) = platform::DirectoryWatch::listing(&self.path).map_or_else(
            || (None, self.path.read_dir()),
            |(watch, files)| (Some(watch), Ok(files)),
        );
        #[cfg(windows)]
        if extensions().any(|ext| ext.contains(['/', '\\', ':', '.'])) {
            watch = None;
        }
        if let Ok(files) = listing {
            for file in files {
                budget.charge(0)?;
                let Ok(file) = file else {
                    watch = None;
                    continue;
                };

                let name = file.file_name();
                let path = self.path.join(&name);
                if watch.is_some() {
                    #[cfg(unix)]
                    {
                        budget.charge(name.len())?;
                        observed.insert(name.as_encoded_bytes().into());
                    }
                    #[cfg(windows)]
                    {
                        let key = fold(name.as_encoded_bytes());
                        budget.charge(key.len())?;
                        observed.insert(key);
                        if let Some(stem) = path.file_stem() {
                            let key = fold(stem.as_encoded_bytes());
                            budget.charge(key.len())?;
                            observed.insert(key);
                        }
                    }
                }
                if self.scanned {
                    continue;
                }
                #[cfg(unix)]
                if shell.options.contains("hashexecutablesonly")
                    && !(path.is_file() && platform::executable(&path, &shell.environment))
                {
                    continue;
                }
                #[cfg(windows)]
                {
                    let rank = path
                        .extension()
                        .and_then(OsStr::to_str)
                        .and_then(|ext| extensions().position(|s| ext.eq_ignore_ascii_case(s)));
                    let runnable = rank.is_some()
                        && file
                            .file_type()
                            .is_ok_and(|t| t.is_file() || t.is_symlink() && path.is_file());
                    if shell.options.contains("hashexecutablesonly") && !runnable {
                        continue;
                    }
                    if let (true, Some(rank), Some(stem)) = (runnable, rank, path.file_stem()) {
                        let key = fold(stem.as_encoded_bytes());
                        budget.charge(key.len() + stem.len() + path.as_os_str().len())?;
                        let candidate = stems
                            .entry(key)
                            .or_insert_with(|| (rank, stem.to_owned(), path.clone()));
                        if rank < candidate.0 {
                            *candidate = (rank, stem.to_owned(), path.clone());
                        }
                    }
                }
                budget.charge(name.len() + path.as_os_str().len())?;
                entries.insert(name.as_encoded_bytes().into(), word::directory_bytes(&path));
            }
        } else {
            watch = None;
        }
        if !self.scanned {
            #[cfg(windows)]
            {
                for (_, (_, stem, path)) in stems {
                    budget.charge(stem.len() + path.as_os_str().len())?;
                    entries.insert(stem.as_encoded_bytes().into(), word::directory_bytes(&path));
                }
                let mut folded = Entries::new();
                for (k, v) in &entries {
                    let key = fold(k);
                    budget.charge(key.len() + v.len())?;
                    folded.insert(key, v.clone());
                }
                self.folded = Arc::new(folded);
            }
            self.entries = Arc::new(entries);
            self.scanned = true;
        }
        self.watch = watch;
        self.observed = Arc::new(observed);
        Some(())
    }
    fn can_exclude(&self, key: &[u8]) -> bool {
        // Windows accepts short names and normalizes some filename spellings.
        #[cfg(windows)]
        if !key
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
            || key.ends_with(b".")
        {
            return false;
        }
        !self.observed.contains(key) && self.watch.as_ref().is_some_and(|w| !w.changed())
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
    path: Option<Arc<OsStr>>,
    extensions: Option<Arc<OsStr>>,
    relative_to: Option<PathBuf>,
    executables_only: bool,
    directories: Shared<Vec<Directory>>,
    budget: Budget,
    exhausted: bool,
    found_budget: Budget,
    // Indexing a directory and publishing it in the hash are separate operations.
    visible: usize,
    named: Arc<Entries>,
    found: Arc<Entries>,
    removed: Arc<BTreeMap<Vec<u8>, usize>>,
}
#[derive(Clone, Copy)]
enum Index<'a> {
    Refresh,
    Visible,
    All,
    Until(&'a [u8]),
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
            }
            if seen.insert(path.to_owned()) {
                let path = sh.cwd.join(path);
                if table.directories.len() >= 4096
                    || table.budget.charge(path.as_os_str().len()).is_none()
                {
                    table.exhausted = true;
                    break;
                }
                table.directories.push(Directory {
                    path,
                    relative,
                    ..Default::default()
                });
            }
        }
        table
    }
    fn index(&mut self, sh: &Shell<'_>, mode: Index<'_>) {
        if self.exhausted {
            return;
        }
        let target = match mode {
            Index::Until(key) => {
                let start = self.removed.get(key).copied().unwrap_or(0);
                #[cfg(windows)]
                let key = fold(key);
                Some((start, key))
            }
            _ => None,
        };
        for i in 0..self.visible {
            let dir = &self.directories[i];
            // Like zsh's hashdir, leave cwd-dependent entries to live searches.
            if dir.relative.is_some() {
                continue;
            }
            let scan = match mode {
                // Do not prefetch a remote suffix just because ZLE started.
                Index::Refresh => dir.watch.as_ref().is_some_and(|w| w.changed()),
                _ => !dir.scanned,
            };
            if scan && self.directories[i].scan(sh, &mut self.budget).is_none() {
                self.exhausted = true;
                break;
            }
            if let Some((start, key)) = &target
                && i >= *start
                && self.directories[i].lookup(key).is_some()
            {
                break;
            }
        }
    }
    fn record(&mut self, sh: &Shell<'_>, key: &[u8], path: &Path) {
        if let Some(i) = self
            .directories
            .iter()
            .position(|d| Some(d.path.as_path()) == path.parent())
            && self.directories[i].relative.is_none()
        {
            Arc::make_mut(&mut self.removed).remove(key);
            if sh.options.contains("hashdirs") {
                self.visible = self.visible.max(i + 1);
            }
            if self
                .found_budget
                .charge(key.len() + path.as_os_str().len())
                .is_some()
            {
                Arc::make_mut(&mut self.found).insert(key.into(), word::directory_bytes(path));
            }
        }
    }
    fn executable(&self, sh: &Shell<'_>, name: &OsStr) -> Option<PathBuf> {
        key_span!(PathSearch);
        if Path::new(name).file_name() == Some(name) {
            if self.exhausted {
                return sh.environment.search_path().find_map(|dir| {
                    platform::probe_directory(&sh.cwd.join(dir), name, &sh.environment)
                });
            }
            #[cfg(windows)]
            let folded = fold(name.as_encoded_bytes());
            #[cfg(windows)]
            let key = folded.as_slice();
            #[cfg(not(windows))]
            let key = name.as_encoded_bytes();
            return self.directories.iter().find_map(|dir| {
                if dir.can_exclude(key) {
                    return None;
                }
                platform::probe_directory(&dir.path, name, &sh.environment)
            });
        }
        platform::find_executable(name, &sh.cwd, &sh.environment)
    }
    fn indexed(&self, key: &[u8]) -> Option<Vec<u8>> {
        let start = self.removed.get(key).copied().unwrap_or(0);
        #[cfg(windows)]
        let folded = fold(key);
        #[cfg(windows)]
        let key = folded.as_slice();
        self.directories[..self.visible]
            .iter()
            .skip(start)
            .find_map(|d| d.lookup(key).cloned())
    }
    fn list(&self) -> Entries {
        let mut entries = Entries::new();
        for (i, dir) in self.directories[..self.visible].iter().enumerate().rev() {
            entries.extend(
                dir.entries
                    .iter()
                    .filter(|(k, _)| self.removed.get(*k).is_none_or(|&start| i >= start))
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
            for d in t.directories.iter_mut() {
                if let Some(relative) = d.relative.take() {
                    *d = Directory {
                        path: self.cwd.join(&relative),
                        relative: Some(relative),
                        ..Default::default()
                    };
                }
            }
            t.relative_to = Some(self.cwd.clone());
        }
        table
    }
    fn index_commands(&self, mode: Index<'_>) {
        let mut snapshot = {
            let mut guard = self.command_table();
            let table = guard.as_mut().unwrap();
            if matches!(mode, Index::All | Index::Until(_)) {
                table.visible = table.directories.len();
            }
            table.clone()
        };
        // Poll watches and enumerate outside the mutex. Publish only over
        // the same version; leave explicit hashes and live hits alone.
        let original = snapshot.directories.clone();
        snapshot.index(self, mode);
        if !Arc::ptr_eq(&original.0, &snapshot.directories.0) {
            let mut guard = self.command_table();
            let table = guard.as_mut().unwrap();
            if Arc::ptr_eq(&original.0, &table.directories.0) {
                table.directories = snapshot.directories;
                table.budget = snapshot.budget;
                table.exhausted = snapshot.exhausted;
            }
        }
    }
    pub(super) fn index_interactive_commands(&self) {
        if self.options.contains("hashlistall") {
            self.index_commands(Index::Refresh);
        }
    }
    pub(super) fn command_paths(&self) -> Entries {
        self.index_commands(if self.options.contains("hashlistall") {
            Index::All
        } else {
            Index::Visible
        });
        self.command_table().as_ref().unwrap().list()
    }
    pub(super) fn command_parameter(&self, key: &[u8]) -> Option<Vec<u8>> {
        let mut t = self.command_table().as_ref()?.clone();
        if let Some(p) = t.named.get(key).or_else(|| t.found.get(key)) {
            return Some(p.clone());
        }
        let path = if self.options.contains("hashlistall") {
            self.index_commands(Index::Until(key));
            t = self.command_table().as_ref()?.clone();
            let hit = t.indexed(key);
            if hit.is_some() || !t.exhausted || t.removed.contains_key(key) {
                return hit;
            }
            // A bounded fill may miss a later absolute directory. Keep the
            // same restriction on PATH entries when probing for that name.
            let name = word::native(key).ok()?;
            if Path::new(name).file_name() != Some(name) {
                return None;
            }
            platform::hash_executable(name, &self.environment)?
        } else if let Some(hit) = t.indexed(key) {
            return Some(hit);
        } else {
            t.executable(self, word::native(key).ok()?)?
        };
        drop(t);
        if self.options.contains("hashcmds") {
            self.command_table().as_mut()?.record(self, key, &path);
        }
        Some(word::directory_bytes(&path))
    }
    pub(super) fn explicit_hash(&self, name: &[u8]) -> Option<Vec<u8>> {
        self.command_table().as_ref()?.named.get(name).cloned()
    }
    pub(super) fn find_command(&self, name: &OsStr, default_path: bool) -> Option<PathBuf> {
        key_span!(FindCommand);
        if default_path || Path::new(name).file_name() != Some(name) {
            let mut env = self.environment.clone();
            env.use_default_path = default_path;
            return platform::find_executable(name, &self.cwd, &env);
        }
        let t = self.command_table().as_ref()?.clone();
        let key = name.as_encoded_bytes();
        if let Some(value) = t.named.get(key) {
            let path = self.cwd.join(word::native(value).ok()?);
            if path.is_file() && platform::executable(&path, &self.environment) {
                return Some(path);
            }
        } else if let Some(value) = t.found.get(key).cloned().or_else(|| t.indexed(key)) {
            let path = self.cwd.join(word::native(&value).ok()?);
            if t.relative_to.is_some() {
                for dir in t
                    .directories
                    .iter()
                    .take_while(|dir| Some(dir.path.as_path()) != path.parent())
                {
                    if dir.relative.is_some()
                        && let Some(hit) =
                            platform::probe_directory(&dir.path, name, &self.environment)
                    {
                        return Some(hit);
                    }
                }
            }
            if path.is_file() && platform::executable(&path, &self.environment) {
                return Some(path);
            }
        }
        let path = t.executable(self, name)?;
        drop(t);
        if self.options.contains("hashcmds") || self.options.contains("correct") {
            self.command_table().as_mut()?.record(self, key, &path);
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
        self.index_commands(if flags.contains(&b'f') {
            Index::All
        } else {
            Index::Visible
        });
        if args.is_empty() {
            if remove {
                return Err(Fault::error("not enough arguments"));
            }
            if !flags.contains(&b'f') {
                let entries = self.command_table().as_ref().unwrap().list();
                for (k, v) in entries {
                    show(&k, &v)?;
                }
            }
        }
        let mut status = 0;
        for arg in args {
            if flags.contains(&b'm') || remove {
                let entries = self.command_table().as_ref().unwrap().list();
                let matches = if flags.contains(&b'm') {
                    let pat = self.compile_pattern(arg)?;
                    entries
                        .into_iter()
                        .filter(|(k, _)| pat.matches(k))
                        .collect::<Vec<_>>()
                } else {
                    let mut entries = entries;
                    entries.remove_entry(arg).into_iter().collect()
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
                        let mut guard = self.command_table();
                        let table = guard.as_mut().unwrap();
                        Arc::make_mut(&mut table.named).remove(&k);
                        Arc::make_mut(&mut table.found).remove(&k);
                        Arc::make_mut(&mut table.removed).insert(k, table.visible);
                    } else {
                        show(&k, &v)?;
                    }
                }
            } else {
                let (key, value) = if let Some(pos) = arg.iter().position(|&b| b == b'=') {
                    let (key, value) = (&arg[..pos], arg[pos + 1..].to_vec());
                    let mut guard = self.command_table();
                    let table = guard.as_mut().unwrap();
                    Arc::make_mut(&mut table.named).insert(key.to_vec(), value.clone());
                    Arc::make_mut(&mut table.removed).remove(key);
                    (key, value)
                } else if let Some(value) = {
                    let guard = self.command_table();
                    let table = guard.as_ref().unwrap();
                    table
                        .named
                        .get(arg)
                        .or_else(|| table.found.get(arg))
                        .cloned()
                        .or_else(|| table.indexed(arg))
                } {
                    (arg.as_slice(), value)
                } else if let Some(path) =
                    platform::hash_executable(word::native(arg)?, &self.environment)
                {
                    self.command_table()
                        .as_mut()
                        .unwrap()
                        .record(self, arg, &path);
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
    fn relative_path_hits_stay_out_of_the_hash_across_cd() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        tool(&dir.path().join("bin/local.EXE"));
        tool(&dir.path().join("other.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(
            b"path=($PWD bin); PATHEXT=.EXE; unsetopt hashlistall; setopt hashdirs",
            "test",
            &fds,
        )
        .unwrap();
        assert!(sh.command_parameter(b"local.EXE").is_some());
        assert!(sh.command_paths().is_empty());
        sh.evaluate(b"hash -f", "test", &fds).unwrap();
        let paths = sh.command_paths();
        assert!(paths.contains_key(b"other.EXE".as_slice()));
        assert!(!paths.contains_key(b"local.EXE".as_slice()));
        sh.evaluate(b"cd sub", "test", &fds).unwrap();
        assert_eq!(sh.command_parameter(b"local.EXE"), None);
    }

    #[test]
    fn relative_path_shadows_an_absolute_command_only_in_live_search() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("fixed")).unwrap();
        let local = dir.path().join("sample.EXE");
        let fixed = dir.path().join("fixed/sample.EXE");
        tool(&local);
        tool(&fixed);
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=(. $PWD/fixed); PATHEXT=.EXE; hash -f", "test", &fds)
            .unwrap();
        let expected = Some(word::directory_bytes(&fixed));
        assert_eq!(sh.command_parameter(b"sample.EXE"), expected);
        assert_eq!(
            sh.find_command(OsStr::new("sample.EXE"), false),
            Some(local)
        );
        sh.evaluate(b"unsetopt hashlistall", "test", &fds).unwrap();
        assert_eq!(sh.command_parameter(b"sample.EXE"), expected);
        assert_eq!(sh.evaluate(b"unhash sample.EXE", "test", &fds).unwrap(), 0);
        // Only the relative file remains, so a live hit must not revive the old hash.
        fs::remove_file(fixed).unwrap();
        assert!(sh.command_parameter(b"sample.EXE").is_some());
        assert!(!sh.command_paths().contains_key(b"sample.EXE".as_slice()));
    }

    #[test]
    fn exhausted_hash_still_skips_relative_path_entries() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("fixed")).unwrap();
        let fixed = dir.path().join("fixed/sample.EXE");
        tool(&fixed);
        tool(&dir.path().join("sample.EXE"));
        tool(&dir.path().join("local.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=(. $PWD/fixed); PATHEXT=.EXE", "test", &fds)
            .unwrap();
        sh.command_table().as_mut().unwrap().budget.records = 0;
        assert_eq!(sh.command_parameter(b"local.EXE"), None);
        assert!(sh.command_table().as_ref().unwrap().exhausted);
        assert_eq!(sh.command_parameter(b"./sample.EXE"), None);
        assert_eq!(
            sh.command_parameter(b"sample.EXE"),
            Some(word::directory_bytes(&fixed))
        );
        sh.evaluate(b"unsetopt hashlistall", "test", &fds).unwrap();
        assert!(sh.command_parameter(b"local.EXE").is_some());
    }

    #[test]
    fn oversized_path_index_discards_partial_data_and_uses_live_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["early", "later"] {
            let path = tmp.path().join(dir);
            fs::create_dir(&path).unwrap();
            tool(&path.join("same.EXE"));
            tool(&path.join("other.EXE"));
        }
        let late = tmp.path().join("later/last.EXE");
        tool(&late);
        for budget in [
            Budget {
                records: 1,
                bytes: 4096,
            },
            Budget {
                records: 100,
                bytes: 1,
            },
        ] {
            let fds = Descriptors::new();
            let mut session = Interactive::with_io(tmp.path().into(), fds.clone(), false).unwrap();
            let sh = &mut session.shell;
            sh.evaluate(
                b"path=($PWD/early $PWD/later); setopt hashlistall hashcmds",
                "test",
                &fds,
            )
            .unwrap();
            {
                let mut guard = sh.command_table();
                let table = guard.as_mut().unwrap();
                table.budget = budget;
                table.found_budget = Budget {
                    records: 0,
                    bytes: 0,
                };
            }
            assert!(sh.command_paths().is_empty());
            assert_eq!(
                sh.find_command(OsStr::new("same.EXE"), false),
                Some(tmp.path().join("early/same.EXE"))
            );
            assert_eq!(
                sh.command_parameter(b"last.EXE"),
                Some(word::directory_bytes(&late))
            );
            let guard = sh.command_table();
            let table = guard.as_ref().unwrap();
            assert!(table.exhausted && table.found.is_empty());
            for dir in table.directories.iter() {
                assert!(dir.entries.is_empty() && dir.observed.is_empty() && dir.watch.is_none());
                #[cfg(windows)]
                assert!(dir.folded.is_empty());
            }
        }
    }

    #[test]
    fn early_local_hits_do_not_scan_or_probe_the_path_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        tool(&tmp.path().join("local.EXE"));
        tool(&tmp.path().join("listed.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(tmp.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(
            b"path=($PWD $PWD/b $PWD/c $PWD/d $PWD/e $PWD/f $PWD/g $PWD/h); setopt hashlistall",
            "test",
            &fds,
        )
        .unwrap();
        sh.index_interactive_commands();
        platform::PATH_PROBES.set(0);
        assert_eq!(
            sh.find_command(OsStr::new("local.EXE"), false),
            Some(tmp.path().join("local.EXE"))
        );
        assert_eq!(platform::PATH_PROBES.get(), 1);
        assert!(sh.command_parameter(b"listed.EXE").is_some());
        let guard = sh.command_table();
        let dirs = &guard.as_ref().unwrap().directories;
        assert_eq!(dirs.len(), 8);
        assert!(dirs[0].scanned);
        assert!(dirs[1..].iter().all(|d| !d.scanned));
    }

    #[test]
    fn filled_hash_keeps_priority_until_the_selected_file_stops_working() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["early", "late", "relative"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let path = |d: &str| dir.path().join(d).join("sample.EXE");
        tool(&path("late"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(
            b"path=(relative $PWD/early $PWD/late); hash -f",
            "test",
            &fds,
        )
        .unwrap();
        tool(&path("early"));
        let resolve = || sh.find_command(OsStr::new("sample.EXE"), false);
        assert_eq!(resolve(), Some(path("late")));
        tool(&path("relative"));
        assert_eq!(resolve(), Some(path("relative")));
        fs::remove_file(path("relative")).unwrap();
        fs::remove_file(path("late")).unwrap();
        assert_eq!(resolve(), Some(path("early")));
    }

    #[test]
    fn fill_after_unhash_publishes_only_previously_unchecked_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("later")).unwrap();
        tool(&dir.path().join("sample.EXE"));
        tool(&dir.path().join("later/sample.EXE"));
        for (option, expected) in [("setopt", "later/sample.EXE"), ("unsetopt", "sample.EXE")] {
            let fds = Descriptors::new();
            let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
            let sh = &mut session.shell;
            sh.evaluate(
                format!(
                    "path=($PWD $PWD/later); {option} hashdirs; hash sample.EXE; unhash sample.EXE"
                )
                .as_bytes(),
                "test",
                &fds,
            )
            .unwrap();
            let want = word::directory_bytes(&dir.path().join(expected));
            assert_eq!(sh.command_parameter(b"sample.EXE"), Some(want.clone()));
            assert_eq!(
                sh.command_paths().get(b"sample.EXE".as_slice()),
                Some(&want)
            );
        }
    }

    #[test]
    fn hash_name_leaves_existing_nodes_alone() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        assert_eq!(
            sh.evaluate(
                b"path=($PWD); hash sample.EXE=absent; hash sample.EXE",
                "test",
                &fds
            )
            .unwrap(),
            0
        );
        assert_eq!(sh.command_parameter(b"sample.EXE").unwrap(), b"absent");
        tool(&dir.path().join("other.EXE"));
        sh.evaluate(b"hash -f", "test", &fds).unwrap();
        fs::remove_file(dir.path().join("other.EXE")).unwrap();
        assert_eq!(sh.evaluate(b"hash other.EXE", "test", &fds).unwrap(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn validated_misses_skip_probes_until_a_name_appears() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD $PWD/missing); hash -f", "test", &fds)
            .unwrap();
        let check = |expected| {
            let guard = sh.command_table();
            let dirs = &guard.as_ref().unwrap().directories;
            assert_eq!(dirs[0].can_exclude(b"new"), expected);
            assert!(!dirs[1].can_exclude(b"new"));
        };
        check(true);
        platform::PATH_PROBES.set(0);
        assert!(sh.find_command(OsStr::new("new"), false).is_none());
        assert_eq!(
            platform::PATH_PROBES.get(),
            1,
            "only the missing directory needs a live probe"
        );
        let name = if cfg!(windows) { "new.EXE" } else { "new" };
        tool(&dir.path().join(name));
        assert_eq!(
            sh.find_command(OsStr::new("new"), false),
            Some(dir.path().join(name))
        );
        check(false);
        sh.index_interactive_commands();
        assert!(
            sh.command_table().as_ref().unwrap().directories[0]
                .lookup(b"new")
                .is_none()
        );
        assert!(sh.command_table().as_ref().unwrap().directories[0].can_exclude(b"still-absent"));
    }

    #[cfg(windows)]
    #[test]
    fn open_shell_allows_path_parent_rename_and_finds_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("pkg");
        let bin = parent.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD/pkg/bin); hash -f", "test", &fds)
            .unwrap();
        sh.index_interactive_commands();
        fs::rename(&parent, dir.path().join("old")).unwrap();
        fs::create_dir_all(&bin).unwrap();
        tool(&bin.join("new.EXE"));
        assert_eq!(
            sh.find_command(OsStr::new("new"), false),
            Some(bin.join("new.EXE"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn trailing_spaces_in_pathext_agree_in_index_and_live_search() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("tool.EXE");
        tool(&bin);
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD); PATHEXT='.EXE  ;.CMD'; hash -f", "test", &fds)
            .unwrap();
        assert_eq!(
            sh.command_parameter(b"tool"),
            Some(word::directory_bytes(&bin))
        );
        assert_eq!(
            platform::probe_directory(dir.path(), OsStr::new("tool"), &sh.environment),
            Some(bin)
        );
    }

    #[test]
    fn only_live_lookups_find_a_file_created_after_filltable() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.evaluate(b"path=($PWD); hash -f", "test", &fds).unwrap();
        for name in ["late.EXE", "param.EXE", "equals.EXE"] {
            tool(&dir.path().join(name));
        }
        assert_eq!(
            sh.find_command(OsStr::new("late.EXE"), false),
            Some(dir.path().join("late.EXE"))
        );
        assert_eq!(sh.command_parameter(b"param.EXE"), None);
        sh.evaluate(b"unsetopt hashlistall", "test", &fds).unwrap();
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
        sh.evaluate(b"unsetopt hashlistall; unhash sample.EXE", "test", &fds)
            .unwrap();
        assert!(sh.command_parameter(b"sample.EXE").is_some());
        assert!(sh.command_paths().contains_key(b"sample.EXE".as_slice()));
    }

    #[test]
    fn cd_preserves_hashes_and_local_path_restoration_empties_them() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        for (code, status) in [
            (
                "path=(. $PWD); unsetopt hashlistall; hash -f; hash custom=kept",
                0,
            ),
            ("cd sub", 0),
            ("PATH=missing absent_external", 127),
        ] {
            assert_eq!(sh.evaluate(code.as_bytes(), "test", &fds).unwrap(), status);
            let table = sh.command_paths();
            assert_eq!(table.get(b"custom".as_slice()).unwrap(), b"kept", "{code}");
            assert!(table.contains_key(b"sample.EXE".as_slice()), "{code}");
        }
        for code in [
            "PATH=missing :",
            "path=(missing) :",
            "f() { :; }; PATH=missing f",
        ] {
            sh.evaluate(b"hash custom=kept", "test", &fds).unwrap();
            assert_eq!(sh.evaluate(code.as_bytes(), "test", &fds).unwrap(), 0);
            assert!(
                !sh.command_paths().contains_key(b"custom".as_slice()),
                "{code}"
            );
        }
    }

    #[test]
    fn hash_name_skips_non_executable_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("first")).unwrap();
        fs::create_dir(dir.path().join("first/sample.EXE")).unwrap();
        fs::create_dir(dir.path().join("relative")).unwrap();
        tool(&dir.path().join("relative/sample.EXE"));
        fs::write(dir.path().join("first/note.txt"), []).unwrap();
        tool(&dir.path().join("sample.EXE"));
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        assert_eq!(
            sh.evaluate(
                b"path=(relative $PWD/first $PWD); unsetopt hashdirs hashlistall; hash sample.EXE",
                "test",
                &fds
            )
            .unwrap(),
            0
        );
        assert_eq!(
            sh.command_paths().remove(b"sample.EXE".as_slice()),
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
        let out = Arc::new(tempfile::tempfile().unwrap());
        let io = Descriptors::from([(1, Some(out.clone()))]);
        assert_eq!(
            sh.evaluate(
                b"whence sample.EXE; which sample.EXE; type sample.EXE; type -w sample.EXE",
                "test",
                &io
            )
            .unwrap(),
            0
        );
        use std::io::{Read, Seek};
        let mut bytes = Vec::new();
        (&*out).rewind().unwrap();
        (&*out).read_to_end(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            b"missing\nmissing\nsample.EXE is hashed to missing\nsample.EXE: hashed\n"
        );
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
