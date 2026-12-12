// Follows readhistline/readhistfile/savehistfile in zsh Src/hist.c (see LICENSE.md).
use super::{Entry, History, now};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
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

// Bound both long commands and the per-record overhead of many tiny ones.
const MAX_HISTORY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_HISTORY_RECORDS: usize = 1_000_000;

fn decode(source: impl Read, max_bytes: u64, max_records: usize) -> io::Result<Vec<Record>> {
    let mut data = Vec::new();
    source.take(max_bytes + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max_bytes {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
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
        if !text.is_empty() && records.len() >= max_records {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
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
    Ok(records)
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

// The sidecar survives replacement. Lock an existing history file too, so
// hard links with different sidecar names cannot append concurrently.
struct HistoryLock {
    path: PathBuf,
    file: Option<File>,
    marker: PathBuf,
    marker_file: File,
    _guard: File,
}

#[cfg(unix)]
fn same_history_file(a: &File, b: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

fn open_regular(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(write)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || crate::fpath::linked(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "history requires a regular file",
        ));
    }
    Ok(file)
}

impl HistoryLock {
    fn owns_marker(&self) -> bool {
        open_regular(&self.marker, false, false)
            .and_then(|f| same_history_file(&self.marker_file, &f))
            .unwrap_or(false)
    }
    fn validate(&self) -> io::Result<()> {
        if self.owns_marker() {
            match (self.file.as_ref(), open_regular(&self.path, false, false)) {
                (Some(old), Ok(new)) if same_history_file(old, &new)? => return Ok(()),
                (None, Err(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                _ => {}
            }
        }
        Err(io::Error::other("history destination or lock changed"))
    }

    fn publish(&mut self, file: tempfile::NamedTempFile) -> io::Result<()> {
        self.validate()?;
        if self.file.is_some() {
            // MoveFileEx cannot replace an open destination. Retain the
            // sidecar lock and marker until the rename has completed.
            #[cfg(windows)]
            drop(self.file.take());
            file.persist(&self.path)?;
        } else {
            file.persist_noclobber(&self.path)?;
        }
        Ok(())
    }
}

impl Drop for HistoryLock {
    fn drop(&mut self) {
        if self.owns_marker() {
            let _ = fs::remove_file(&self.marker);
        }
    }
}

fn pause(deadline: Instant) -> io::Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    std::thread::sleep(remaining.min(Duration::from_millis(10)));
    Ok(())
}

fn acquire(file: &File, deadline: Instant) -> io::Result<()> {
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(fs::TryLockError::WouldBlock) => pause(deadline)?,
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn destination(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            Ok(fs::canonicalize(parent)?.join(path.file_name().ok_or(e)?))
        }
        other => other,
    }
}

fn lock(path: &Path, append: bool) -> io::Result<HistoryLock> {
    lock_until(path, append, Instant::now() + Duration::from_secs(12))
}

fn lock_until(path: &Path, append: bool, deadline: Instant) -> io::Result<HistoryLock> {
    let path = destination(path)?;
    let mut guard_name = path.as_os_str().to_owned();
    guard_name.push(".zeta-lock");
    let guard = open_regular(Path::new(&guard_name), true, true)?;
    acquire(&guard, deadline)?;
    let mut marker = path.as_os_str().to_owned();
    marker.push(".LOCK");
    let marker = PathBuf::from(marker);
    let marker_file = loop {
        match File::create_new(&marker) {
            Ok(file) => break file,
            // A native writer may still be alive regardless of mtime.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => pause(deadline)?,
            Err(e) => return Err(e),
        }
    };
    let mut held = HistoryLock {
        path,
        file: None,
        marker,
        marker_file,
        _guard: guard,
    };
    writeln!(held.marker_file, "{}", std::process::id())?;
    match open_regular(&held.path, append, false) {
        Ok(file) => {
            acquire(&file, deadline)?;
            held.file = Some(file);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    held.validate()?;
    Ok(held)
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
use crate::platform::{private_history, same_history_file};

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

fn load(file: Option<&File>) -> io::Result<Vec<Record>> {
    let Some(file) = file else {
        return Ok(Vec::new());
    };
    if file.metadata()?.len() > MAX_HISTORY_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    decode(file, MAX_HISTORY_BYTES, MAX_HISTORY_RECORDS)
}

// On Windows an append-only handle cannot truncate. The exclusive lock lets
// us seek and write through the same validated read/write handle throughout.
fn append_data(
    mut file: &File,
    data: &[u8],
    sync: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<()> {
    let original = file.seek(SeekFrom::End(0))?;
    if let Err(e) = file.write_all(data).and_then(|()| sync(file)) {
        file.set_len(original)?;
        return Err(e);
    }
    Ok(())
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
        let held = lock(path, false)?;
        let records = load(held.file.as_ref())?;
        self.import(&held.path, &records, incremental, false);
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
        let append = mode == WriteMode::Append;
        let held = lock(path, append)?;
        let mut records = if append {
            load(held.file.as_ref())?
        } else {
            vec![]
        };
        self.write_locked(held, &mut records, incremental, append)
    }
    fn write_locked(
        &mut self,
        mut held: HistoryLock,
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
        let target = &held.path;
        if append
            && keep == 0
            && let Some(mut file) = held.file.as_ref()
            && private_history(file)?
        {
            let mut data = Vec::new();
            if file.metadata()?.len() > 0 {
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
            held.validate()?;
            append_data(file, &data, File::sync_data)?;
        } else {
            let metadata = held.file.as_ref().map(File::metadata).transpose()?;
            let parent = target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            #[cfg(windows)]
            if metadata.is_some() {
                crate::platform::check_history_replacement(target)?;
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
            held.publish(file)?;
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
        self.remember(&held.path, &records[keep..]);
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
        let held = lock(&path, self.settings.save > 0)?;
        let mut records = load(held.file.as_ref())?;
        let mut staged = self.clone();
        if staged.settings.share {
            staged.import(&held.path, &records, true, true);
        }
        let number = staged.record(command, start);
        if staged.settings.save > 0 {
            staged.write_locked(held, &mut records, true, true)?;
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
    #[test]
    fn releasing_history_lock_preserves_another_marker() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("hist.LOCK");
        let held = lock(&dir.path().join("hist"), false).unwrap();
        fs::rename(&marker, dir.path().join("old")).unwrap();
        fs::write(&marker, b"peer").unwrap();
        drop(held);
        assert_eq!(fs::read(marker).unwrap(), b"peer");
    }

    #[test]
    fn history_lock_deadline_preserves_old_native_markers_and_busy_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        let marker = dir.path().join("hist.LOCK");
        let sidecar = File::create_new(dir.path().join("hist.zeta-lock")).unwrap();
        sidecar.lock().unwrap();
        let blocked = || {
            assert!(matches!(lock_until(&path, false, Instant::now()),
                Err(e) if e.kind() == io::ErrorKind::TimedOut));
        };
        blocked();
        assert!(!marker.exists());
        drop(sidecar);
        fs::write(&marker, b"peer").unwrap();
        File::options()
            .write(true)
            .open(&marker)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        blocked();
        assert_eq!(fs::read(&marker).unwrap(), b"peer");
    }

    #[test]
    fn history_append_rollback_uses_original_handle_after_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        let moved = dir.path().join("moved");
        fs::write(&path, b"old\n").unwrap();
        let held = lock(&path, true).unwrap();
        let err = append_data(held.file.as_ref().unwrap(), b"new\n", |_| {
            fs::rename(&path, &moved).unwrap();
            fs::write(&path, b"replacement\n").unwrap();
            Err(io::Error::other("sync failed"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "sync failed");
        drop(held);
        assert_eq!(fs::read(moved).unwrap(), b"old\n");
        assert_eq!(fs::read(path).unwrap(), b"replacement\n");
    }

    #[test]
    fn history_file_locks_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        let alias = dir.path().join("alias");
        fs::write(&path, b"old\n").unwrap();
        fs::hard_link(&path, &alias).unwrap();
        let held = lock(&path, true).unwrap();
        assert!(matches!(lock_until(&alias, true, Instant::now()),
            Err(e) if e.kind() == io::ErrorKind::TimedOut));
        drop(held);
        lock_until(&alias, true, Instant::now()).unwrap();
    }

    #[test]
    fn history_refuses_changed_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        fs::write(&path, b"old\n").unwrap();
        let held = lock(&path, false).unwrap();
        fs::rename(&path, dir.path().join("original")).unwrap();
        fs::write(&path, b"replacement\n").unwrap();
        let mut history = History::default();
        history.settings.save = 2;
        history.record(b"new", 1);
        assert!(
            history
                .write_locked(held, &mut vec![], false, false)
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"replacement\n");
    }

    #[cfg(unix)]
    #[test]
    fn history_symlink_uses_target_lock_and_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        let alias = dir.path().join("alias");
        fs::write(&path, b"old\n").unwrap();
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        let _held = lock(&alias, true).unwrap();
        assert!(dir.path().join("hist.LOCK").exists());
        assert!(dir.path().join("hist.zeta-lock").exists());
        assert!(!dir.path().join("alias.LOCK").exists());
    }

    #[test]
    fn history_decode_limits_input_and_record_count() {
        let mut input = io::Cursor::new(b"x\ny\nz\n");
        assert_eq!(
            decode(&mut input, 4, 3).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(input.position(), 5);
        input.rewind().unwrap();
        assert_eq!(
            decode(&mut input, 6, 2).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        input.rewind().unwrap();
        assert_eq!(decode(input, 6, 3).unwrap().len(), 3);
    }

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
        assert_eq!(
            decode(&bytes[..], 100, 1).unwrap(),
            std::slice::from_ref(&r)
        );
        bytes.clear();
        encode(&mut bytes, &r, false).unwrap();
        assert!(bytes.starts_with(b"\\:"));
        assert_eq!(decode(&bytes[..], 100, 1).unwrap()[0].command, r.command);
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
        let rows = load(Some(&File::open(&path).unwrap())).unwrap();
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
    fn unterminated_records_stay_separate_and_our_marker_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hist");
        fs::write(&path, b"old\\").unwrap();
        let marker = dir.path().join("hist.LOCK");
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
            load(Some(&File::open(&path).unwrap()))
                .unwrap()
                .iter()
                .map(|r| &*r.command)
                .collect::<Vec<_>>(),
            [&b"two"[..], b"three", b"four"]
        );
        assert_eq!(b.entries.len(), 4);
    }
}
