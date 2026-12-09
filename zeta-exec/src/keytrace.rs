//! Inclusive span times in microseconds. Buffer records until the next key read.
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    sync::{Mutex, OnceLock},
    time::Instant,
};
static LOG: OnceLock<Option<Mutex<BufWriter<File>>>> = OnceLock::new();
pub(super) fn enable() {
    LOG.get_or_init(|| {
        let path = std::env::var_os("ZETA_TRACE_KEYS")?;
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .ok()?;
        Some(Mutex::new(BufWriter::new(file)))
    });
}
fn sink() -> Option<&'static Mutex<BufWriter<File>>> {
    LOG.get()?.as_ref()
}
pub(super) fn flush() {
    if let Some(log) = sink() {
        let _ = log.lock().unwrap().flush();
    }
}
pub(super) struct Span<'a> {
    log: &'static Mutex<BufWriter<File>>,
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
        let _ = writeln!(
            self.log.lock().unwrap(),
            "{}\t{}\t{:?}\t{}",
            std::process::id(),
            self.category,
            String::from_utf8_lossy(self.label),
            us
        );
    }
}
