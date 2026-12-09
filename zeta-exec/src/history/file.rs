// Follows readhistline/readhistfile/savehistfile in zsh Src/hist.c (see LICENSE.md).
use super::{Entry, History, now};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteMode {
    Replace,
    Append,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Record {
    start: u64,
    elapsed: u64,
    command: Vec<u8>,
}
#[derive(Clone)]
pub(super) struct Cursor {
    count: usize,
    last: Option<Record>,
}

fn decode(data: &[u8]) -> Vec<Record> {
    let mut records = vec![];
    let mut pending = vec![];
    for physical in data.split_inclusive(|&b| b == b'\n') {
        let line = physical.strip_suffix(b"\n").unwrap_or(physical);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if physical.ends_with(b"\n")
            && let Some(prefix) = line.strip_suffix(b"\\")
        {
            pending.extend_from_slice(prefix);
            pending.push(b'\n');
            continue;
        }
        pending.extend_from_slice(line);
        if physical.ends_with(b"\n")
            && pending.ends_with(b" ")
            && pending.iter().rev().find(|&&b| b != b' ') == Some(&b'\\')
        {
            pending.pop();
        }
        let header = pending.strip_prefix(b":").and_then(|s| {
            let semi = s.iter().position(|&b| b == b';')?;
            let (start, elapsed) = std::str::from_utf8(&s[..semi])
                .ok()?
                .trim()
                .split_once(':')?;
            Some((
                start.parse::<u64>().ok()?,
                elapsed.parse::<u64>().ok()?,
                &s[semi + 1..],
            ))
        });
        let (start, elapsed, text) = header.unwrap_or_else(|| {
            (
                0,
                0,
                if pending.starts_with(b"\\:") {
                    &pending[1..]
                } else {
                    &pending
                },
            )
        });
        let mut command = Vec::with_capacity(text.len());
        let mut bytes = text.iter().copied();
        while let Some(b) = bytes.next() {
            command.push(if b == 0x83 {
                bytes.next().map_or(b, |c| c ^ 32)
            } else {
                b
            });
        }
        if !command.is_empty() {
            records.push(Record {
                start,
                elapsed,
                command,
            });
        }
        pending.clear();
    }
    records
}

fn encode(out: &mut impl Write, r: &Record, extended: bool) -> io::Result<()> {
    if extended {
        write!(out, ": {}:{};", r.start, r.elapsed)?;
    } else if r.command.starts_with(b":") {
        out.write_all(b"\\")?;
    }
    for &b in &r.command {
        match b {
            b'\n' => out.write_all(b"\\\n")?,
            0 | 0x83..=0xa2 => out.write_all(&[0x83, b ^ 32])?,
            _ => out.write_all(&[b])?,
        }
    }
    if r.command.iter().rev().find(|&&b| b != b' ') == Some(&b'\\') {
        out.write_all(b" ")?;
    }
    out.write_all(b"\n")
}

// The stable OS lock serializes zeta writers across atomic replacements and
// stale-lock recovery. Native zsh recognizes the transient .LOCK name.
struct HistoryLock {
    marker: std::path::PathBuf,
    _guard: File,
}
impl Drop for HistoryLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.marker);
    }
}
fn lock(path: &Path) -> io::Result<HistoryLock> {
    use std::time::{Duration, Instant};
    let mut guard_name = path.as_os_str().to_owned();
    guard_name.push(".zeta-lock");
    let guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(guard_name)?;
    guard.lock()?;
    let mut marker = path.as_os_str().to_owned();
    marker.push(".LOCK");
    let marker = std::path::PathBuf::from(marker);
    let wait = Instant::now();
    loop {
        match File::create_new(&marker) {
            Ok(mut file) => {
                let held = HistoryLock {
                    marker,
                    _guard: guard,
                };
                writeln!(file, "{}", std::process::id())?;
                return Ok(held);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let m = match fs::symlink_metadata(&marker) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    other => other?,
                };
                if m.modified()?
                    .elapsed()
                    .is_ok_and(|age| age >= Duration::from_secs(10))
                {
                    match fs::remove_file(&marker) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                } else if wait.elapsed() > Duration::from_secs(12) {
                    return Err(io::ErrorKind::TimedOut.into());
                } else {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(e) => return Err(e),
        }
    }
}
#[cfg(unix)]
fn private_history(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != crate::platform::identity("EUID") {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(meta.mode() & 0o077 == 0)
}
#[cfg(windows)]
use crate::platform::private_history;

fn private_temp(
    parent: &Path,
    mode_from: Option<&fs::Metadata>,
) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    let temp = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        if mode_from.is_some_and(|m| m.uid() != crate::platform::identity("EUID")) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mode = mode_from.map_or(0o600, |m| m.mode() & 0o600);
        tempfile::Builder::new().make_in(parent, |path| {
            File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(path)
        })?
    };
    #[cfg(windows)]
    let temp = {
        let _ = mode_from;
        tempfile::Builder::new().make_in(parent, crate::platform::create_private_history)?
    };
    if !private_history(temp.as_file())? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(temp)
}

fn load(path: &Path) -> io::Result<Vec<Record>> {
    if let Ok(meta) = fs::metadata(path)
        && !meta.is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "history source must be a regular file",
        ));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(decode(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}

impl History {
    fn import(&mut self, path: &Path, records: &[Record], incremental: bool, foreign: bool) {
        let first = if incremental {
            self.tails
                .get(path)
                .and_then(|cursor| {
                    let last = cursor.last.as_ref()?;
                    if cursor.count.checked_sub(1).and_then(|i| records.get(i)) == Some(last) {
                        Some(cursor.count)
                    } else {
                        records.iter().rposition(|r| r == last).map(|i| i + 1)
                    }
                })
                .unwrap_or(0)
        } else {
            0
        };
        for r in &records[first..] {
            if incremental
                && !foreign
                && self
                    .entries
                    .iter()
                    .any(|e| super::equal_command(&e.command, &r.command))
            {
                continue;
            }
            self.discard_temporary();
            if self.settings.ignore_all_dups {
                std::sync::Arc::make_mut(&mut self.entries)
                    .retain(|e| !super::equal_command(&e.command, &r.command));
            }
            self.number += 1;
            std::sync::Arc::make_mut(&mut self.entries).push(Entry {
                number: self.number,
                start: if r.start == 0 { now() } else { r.start },
                elapsed: r.elapsed,
                injected_words: None,
                command: r.command.clone(),
                imported: true,
                foreign,
                written: true,
                temporary: false,
            });
            self.resize();
        }
        self.remember(path, records);
    }
    fn remember(&mut self, path: &Path, records: &[Record]) {
        self.tails.insert(
            path.into(),
            Cursor {
                count: records.len(),
                last: records.last().cloned(),
            },
        );
    }
    pub fn read_file(&mut self, path: &Path, incremental: bool) -> io::Result<()> {
        match fs::metadata(path) {
            Ok(meta) if !meta.is_file() || meta.len() == 0 => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
            _ => {}
        }
        let _guard = lock(path)?;
        let records = load(path)?;
        self.import(path, &records, incremental, false);
        Ok(())
    }
    pub fn write_file(
        &mut self,
        path: &Path,
        mode: WriteMode,
        incremental: bool,
    ) -> io::Result<()> {
        if self.settings.save == 0 {
            return Ok(());
        }
        let _guard = lock(path)?;
        let mut records = if mode == WriteMode::Append {
            load(path)?
        } else {
            vec![]
        };
        self.write_locked(path, &mut records, incremental, mode == WriteMode::Append)
    }
    fn write_locked(
        &mut self,
        path: &Path,
        records: &mut Vec<Record>,
        incremental: bool,
        append: bool,
    ) -> io::Result<()> {
        let prior = records.len();
        let extended = self.settings.extended || self.settings.share;
        for e in self.entries.iter() {
            if !e.temporary && !(incremental && e.written) {
                records.push(Record {
                    start: e.start,
                    elapsed: e.elapsed,
                    command: e.command.clone(),
                });
            }
        }
        if incremental && prior == records.len() && append {
            return Ok(());
        }
        let keep = records.len().saturating_sub(self.settings.save);
        let target = if path.is_symlink() {
            fs::canonicalize(path)?
        } else {
            path.to_owned()
        };
        let metadata = match target.metadata() {
            Ok(m) if m.is_file() => Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "history destination must be a regular file",
                ));
            }
        };
        let append_file = if append && keep == 0 && metadata.is_some() {
            let file = OpenOptions::new().read(true).append(true).open(&target)?;
            private_history(&file)?.then_some(file)
        } else {
            None
        };
        if let Some(mut file) = append_file {
            let meta = file.metadata()?;
            let mut data = Vec::new();
            if meta.len() > 0 {
                file.seek(SeekFrom::End(-1))?;
                let mut last = [0];
                file.read_exact(&mut last)?;
                if last[0] != b'\n' {
                    if records[..prior].last().is_some_and(|r| {
                        r.command.iter().rev().find(|&&b| b != b' ') == Some(&b'\\')
                    }) {
                        data.push(b' ');
                    }
                    data.push(b'\n');
                }
            }
            for r in &records[prior..] {
                encode(&mut data, r, extended)?;
            }
            if let Err(e) = file.write_all(&data).and_then(|()| file.sync_data()) {
                OpenOptions::new()
                    .write(true)
                    .open(&target)?
                    .set_len(meta.len())?;
                return Err(e);
            }
        } else {
            let parent = target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            #[cfg(windows)]
            if metadata.is_some() {
                crate::platform::check_history_replacement(&target)?;
            }
            let mut file = private_temp(parent, metadata.as_ref())?;
            {
                let mut out = io::BufWriter::new(file.as_file_mut());
                for (i, r) in records.iter().enumerate().skip(keep) {
                    encode(&mut out, r, if i < prior { r.start != 0 } else { extended })?;
                }
                out.flush()?;
            }
            file.as_file().sync_all()?;
            file.persist(target)?;
        }
        for e in std::sync::Arc::make_mut(&mut self.entries) {
            if incremental && !e.temporary {
                e.written = true;
            }
        }
        // Plain records have no timestamp on disk.
        if !extended {
            for r in &mut records[prior..] {
                r.start = 0;
                r.elapsed = 0;
            }
        }
        self.remember(path, &records[keep..]);
        Ok(())
    }
    /// Import shared events and append a new interactive event under one file lock.
    pub fn accept(&mut self, command: &[u8], start: u64) -> io::Result<Option<usize>> {
        let Some(path) = self
            .settings
            .file
            .clone()
            .filter(|_| self.settings.share || self.settings.incremental)
        else {
            return Ok(self.record(command, start));
        };
        let _guard = lock(&path)?;
        let mut records = load(&path)?;
        let mut staged = self.clone();
        if staged.settings.share {
            staged.import(&path, &records, true, true);
        }
        let number = staged.record(command, start);
        if staged.settings.save > 0 {
            staged.write_locked(&path, &mut records, true, true)?;
        }
        *self = staged;
        Ok(number)
    }
    pub fn save(&mut self) -> io::Result<()> {
        if let Some(path) = self.settings.file.clone() {
            let append = self.settings.append || self.settings.incremental || self.settings.share;
            self.write_file(
                &path,
                if append {
                    WriteMode::Append
                } else {
                    WriteMode::Replace
                },
                append,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn replacement_stays_private_under_an_inheritable_read_grant() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("shared");
        crate::platform::fixture_directory(&parent, "FR");
        let ordinary = File::create(parent.join("inherited")).unwrap();
        assert!(!private_history(&ordinary).unwrap());
        let temp = private_temp(&parent, None).unwrap();
        assert!(private_history(temp.as_file()).unwrap());
        let path = parent.join("history");
        temp.persist(&path).unwrap();
        let mut h = History::default();
        h.settings.save = 10;
        h.record(b"private marker", 1);
        for mode in [WriteMode::Replace, WriteMode::Append] {
            h.write_file(&path, mode, false).unwrap();
            assert!(private_history(&File::open(&path).unwrap()).unwrap());
        }
        assert_eq!(fs::read(path).unwrap(), b"private marker\nprivate marker\n");
    }

    #[cfg(windows)]
    #[test]
    fn append_rewrites_an_inherited_history_before_adding_records() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("shared");
        crate::platform::fixture_directory(&parent, "FR");
        let path = parent.join("history");
        fs::write(&path, b"old\n").unwrap();
        let original = parent.join("original");
        fs::hard_link(&path, &original).unwrap();
        assert!(!private_history(&File::open(&path).unwrap()).unwrap());
        let mut history = History::default();
        history.settings.save = 10;
        history.record(b"new", 1);
        history.write_file(&path, WriteMode::Append, false).unwrap();
        assert_eq!(fs::read(original).unwrap(), b"old\n");
        assert_eq!(fs::read(&path).unwrap(), b"old\nnew\n");
        assert!(private_history(&File::open(path).unwrap()).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn replacement_refuses_to_grant_write_access_to_a_restricted_history() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("restricted");
        // The parent permits replacement, but the inherited ACE denies file data writes.
        crate::platform::fixture_directory_acl(&parent, "(D;OIIO;0x2;;;WD)");
        let restricted = parent.join("inherited");
        drop(
            File::options()
                .write(true)
                .create_new(true)
                .access_mode(FILE_GENERIC_READ)
                .open(&restricted)
                .unwrap(),
        );
        // Lock files need an ordinary writable directory. Both links share the DACL.
        let path = root.path().join("history");
        fs::hard_link(&restricted, &path).unwrap();
        let mut history = History::default();
        history.settings.save = 10;
        history.record(b"new", 1);
        let err = history
            .write_file(&path, WriteMode::Replace, false)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(fs::read(&path).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn saves_under_a_broad_mode_restrict_the_new_history() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history");
        let mut h = History::default();
        h.settings.save = 10;
        h.record(b"new", 1);
        for mode in [WriteMode::Append, WriteMode::Replace] {
            fs::write(&path, b"old\n").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            h.write_file(&path, mode, false).unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let expected: &[u8] = if mode == WriteMode::Append {
                b"old\nnew\n"
            } else {
                b"new\n"
            };
            assert_eq!(fs::read(&path).unwrap(), expected);
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        h.write_file(&path, WriteMode::Replace, false).unwrap();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o400
        );
    }
    #[test]
    fn wire_format_round_trips_trailing_slashes_newlines_and_meta_bytes() {
        let r = Record {
            start: 123,
            elapsed: 6,
            command: b": a\\\n\x83\\  ".into(),
        };
        let mut bytes = vec![];
        encode(&mut bytes, &r, true).unwrap();
        assert_eq!(bytes, b": 123:6;: a\\\\\n\x83\xa3\\   \n");
        assert_eq!(decode(&bytes), std::slice::from_ref(&r));
        bytes.clear();
        encode(&mut bytes, &r, false).unwrap();
        assert!(bytes.starts_with(b"\\:"));
        assert_eq!(decode(&bytes)[0].command, r.command);
    }
    #[test]
    fn simultaneous_appenders_do_not_lose_or_repeat_events() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for i in 0..4 {
                let path = &path;
                let barrier = &barrier;
                scope.spawn(move || {
                    let mut h = History::default();
                    h.settings.save = 50;
                    h.settings.file = Some(path.clone());
                    h.settings.incremental = true;
                    barrier.wait();
                    for j in 0..8 {
                        h.accept(format!("{i} {j}").as_bytes(), 42).unwrap();
                    }
                    h.save().unwrap();
                });
            }
        });
        let rows = load(&path).unwrap();
        assert_eq!(rows.len(), 32);
        assert_eq!(
            rows.into_iter()
                .map(|r| r.command)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            32
        );
    }
    #[test]
    fn native_lock_is_recovered_and_unterminated_records_stay_separate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        fs::write(&path, b"old\\").unwrap();
        let marker = dir.path().join("hist.LOCK");
        File::create_new(&marker)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100))
            .unwrap();
        let mut h = History::default();
        h.settings.save = 2;
        h.record(b"new", 1);
        h.write_file(&path, WriteMode::Append, true).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"old\\ \nnew\n");
        assert!(!marker.exists());
    }
    #[test]
    fn failed_incremental_save_can_be_retried() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().join("missing/history");
        let mut h = History::default();
        h.settings.file = Some(p.clone());
        h.settings.save = 1;
        h.settings.incremental = true;
        assert!(h.accept(b"one", 1).is_err());
        assert!(h.entries().is_empty());
        fs::create_dir(p.parent().unwrap()).unwrap();
        h.accept(b"one", 1).unwrap();
        assert_eq!(fs::read(p).unwrap(), b"one\n");
    }
    #[test]
    fn shared_writers_preserve_siblings_and_do_not_reread_own_events() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("hist");
        let mut a = History::default();
        a.settings.file = Some(path.clone());
        a.settings.share = true;
        a.settings.save = 3;
        let mut b = a.clone();
        a.accept(b"one", 1).unwrap();
        b.accept(b"two", 2).unwrap();
        a.accept(b"three", 3).unwrap();
        assert!(a.entries[1].foreign);
        b.accept(b"four", 4).unwrap();
        b.save().unwrap();
        assert_eq!(
            load(&path)
                .unwrap()
                .iter()
                .map(|r| &*r.command)
                .collect::<Vec<_>>(),
            [&b"two"[..], b"three", b"four"]
        );
        assert_eq!(b.entries.len(), 4);
    }
}
