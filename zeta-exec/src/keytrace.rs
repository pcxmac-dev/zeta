//! Timing records contain only process id, fixed category, microseconds and
//! the cumulative number of records lost to I/O errors.
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    sync::{Mutex, OnceLock},
    time::Instant,
};

#[derive(Debug, Clone, Copy)]
pub(super) enum Category {
    PatternCompile,
    Pattern,
    ModuleParameter,
    Paint,
    Regions,
    Widget,
    Read,
    Spawn,
    #[cfg(windows)]
    ProbeDirectory,
    Compile,
    CacheLoad,
    Parse,
    Function,
    Copy,
    Source,
    Stack,
    Worker,
    Write,
    Scan,
    PathSearch,
    FindCommand,
    BuiltinRead,
}

struct Recorder<W> {
    writer: Option<W>,
    pending: u64,
    lost: u64,
}
impl<W: Write> Recorder<W> {
    fn new(writer: W) -> Self {
        Self {
            writer: Some(writer),
            pending: 0,
            lost: 0,
        }
    }
    fn record(&mut self, category: Category, us: u128) {
        if self.writer.as_mut().is_some_and(|out| {
            writeln!(
                out,
                "{}\t{category:?}\t{us}\t{}",
                std::process::id(),
                self.lost
            )
            .is_ok()
        }) {
            self.pending += 1;
        } else {
            self.lost += 1;
        }
    }
    fn flush(&mut self) {
        if self.writer.as_mut().is_some_and(|out| out.flush().is_err()) {
            self.lost += self.pending;
        }
        self.pending = 0;
    }
}

struct Log {
    #[cfg(unix)]
    path: std::path::PathBuf,
    recorder: Mutex<Recorder<BufWriter<File>>>,
}
static LOG: OnceLock<Option<Log>> = OnceLock::new();

fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = options
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.is_file()
            && meta.uid() == crate::platform::identity("EUID")
            && meta.mode() & 0o077 == 0
        {
            return Ok(file);
        }
    }
    #[cfg(windows)]
    {
        match crate::platform::create_cache_file(path) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let file = options.open(path)?;
        if crate::platform::private_history(&file)? {
            return Ok(file);
        }
    }
    Err(io::ErrorKind::PermissionDenied.into())
}
pub(super) fn enable() {
    LOG.get_or_init(|| {
        let path = std::path::PathBuf::from(std::env::var_os("ZETA_TRACE_KEYS")?);
        let file = open(&path).ok()?;
        Some(Log {
            #[cfg(unix)]
            path,
            recorder: Mutex::new(Recorder::new(BufWriter::new(file))),
        })
    });
}
fn sink() -> Option<&'static Log> {
    LOG.get()?.as_ref()
}
#[cfg(unix)]
pub(super) fn isolate_fork<T>(isolate: impl FnOnce() -> T) -> T {
    let Some(log) = sink() else { return isolate() };
    let mut recorder = log.recorder.lock().unwrap();
    if let Some(parent) = recorder.writer.take() {
        // The pending records belong to the parent. Close its fd before remapping.
        drop(parent.into_parts());
    }
    let value = isolate();
    recorder.pending = 0;
    recorder.writer = open(&log.path).ok().map(BufWriter::new);
    value
}
pub(super) fn flush() {
    if let Some(log) = sink() {
        log.recorder.lock().unwrap().flush();
    }
}
pub(super) struct Span {
    log: &'static Log,
    start: Instant,
    category: Category,
}
pub(super) fn span(category: Category) -> Option<Span> {
    Some(Span {
        log: sink()?,
        start: Instant::now(),
        category,
    })
}
impl Drop for Span {
    fn drop(&mut self) {
        self.log
            .recorder
            .lock()
            .unwrap()
            .record(self.category, self.start.elapsed().as_micros());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_records_only_categories_timings_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timings");
        let mut recorder = Recorder::new(open(&path).unwrap());
        for input in [b"abc\x03", b"xyz\n"] {
            for _ in input {
                recorder.record(Category::Read, 42);
            }
        }
        recorder.flush();
        let expected = format!("{}\tRead\t42\t0\n", std::process::id());
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected.repeat(8));
    }

    #[test]
    fn trace_reports_write_and_flush_losses() {
        let mut full = Recorder::new(&mut [][..]);
        full.record(Category::Widget, 1);
        assert_eq!(full.lost, 1);
        let mut buffered = Recorder::new(BufWriter::new(&mut [][..]));
        buffered.record(Category::Read, 1);
        buffered.flush();
        assert_eq!(buffered.lost, 1);
    }
}
