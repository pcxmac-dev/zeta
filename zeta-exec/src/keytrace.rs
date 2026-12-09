//! Inclusive span times in microseconds. Buffer records until the next key read.
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    sync::{Mutex, OnceLock},
    time::Instant,
};
struct Log {
    #[cfg(unix)]
    path: std::path::PathBuf,
    writer: Mutex<Option<BufWriter<File>>>,
}
static LOG: OnceLock<Option<Log>> = OnceLock::new();
pub(super) fn enable() {
    LOG.get_or_init(|| {
        let path = std::env::var_os("ZETA_TRACE_KEYS")?;
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .ok()?;
        Some(Log {
            #[cfg(unix)]
            path: path.into(),
            writer: Mutex::new(Some(BufWriter::new(file))),
        })
    });
}
fn sink() -> Option<&'static Log> {
    LOG.get()?.as_ref()
}
#[cfg(unix)]
pub(super) fn isolate_fork<T>(isolate: impl FnOnce() -> T) -> T {
    let Some(log) = sink() else { return isolate() };
    let mut writer = log.writer.lock().unwrap();
    if let Some(parent) = writer.take() {
        // The pending records belong to the parent. Close its fd before remapping.
        drop(parent.into_parts());
    }
    let value = isolate();
    *writer = OpenOptions::new()
        .append(true)
        .open(&log.path)
        .ok()
        .map(BufWriter::new);
    value
}
pub(super) fn flush() {
    if let Some(log) = sink()
        && let Some(out) = log.writer.lock().unwrap().as_mut()
    {
        let _ = out.flush();
    }
}
pub(super) struct Span<'a> {
    log: &'static Log,
    start: Instant,
    category: &'static str,
    label: &'a [u8],
}
pub(super) fn span<'a>(category: &'static str, label: &'a [u8]) -> Option<Span<'a>> {
    Some(Span {
        log: sink()?,
        start: Instant::now(),
        category,
        label,
    })
}
impl Drop for Span<'_> {
    fn drop(&mut self) {
        let us = self.start.elapsed().as_micros();
        if let Some(out) = self.log.writer.lock().unwrap().as_mut() {
            let _ = writeln!(
                out,
                "{}\t{}\t{:?}\t{}",
                std::process::id(),
                self.category,
                String::from_utf8_lossy(self.label),
                us
            );
        }
    }
}
