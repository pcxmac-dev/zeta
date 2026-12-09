//! The editor consumes a timed byte stream. Xiu can supply the same interface.
use std::{io, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Byte(u8),
    Timeout,
    Resize,
    Eof,
}

pub trait Terminal {
    /// A transferable writer allows a widget to paint directly, including from
    /// a nested evaluation stack. Thread-affine host terminals use the relay.
    fn widget_writer(&mut self) -> Option<&mut (dyn Terminal + Send)> {
        None
    }
    #[cfg(windows)]
    fn preparation_probe(&mut self) -> Option<std::path::PathBuf> {
        None
    }
    /// Buffered terminal bytes and a non-consuming query for newly arrived input.
    fn pending_input(&self) -> (usize, fn() -> usize) {
        (0, || 0)
    }
    fn enter(&mut self) -> io::Result<()>;
    fn restore(&mut self) -> io::Result<()>;
    fn size(&self) -> io::Result<(usize, usize)>;
    fn read(&mut self, timeout: Option<Duration>) -> io::Result<Input>;
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::Console;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Console, performance_nanos};

impl Terminal for Console {
    fn pending_input(&self) -> (usize, fn() -> usize) {
        #[cfg(windows)]
        let buffered = self.buffered_bytes();
        #[cfg(unix)]
        let buffered = 0;
        (buffered, Self::available_bytes)
    }
    fn widget_writer(&mut self) -> Option<&mut (dyn Terminal + Send)> {
        Some(self)
    }
    #[cfg(windows)]
    fn preparation_probe(&mut self) -> Option<std::path::PathBuf> {
        self.prepare_probe.take()
    }
    fn enter(&mut self) -> io::Result<()> {
        self.raw()?;
        self.write(b"\x1b[?2004h")
    }
    fn restore(&mut self) -> io::Result<()> {
        if self.saved.is_none() {
            return Ok(());
        }
        let paste = self.write(b"\x1b[?2004l");
        self.cooked().and(paste)
    }
    fn size(&self) -> io::Result<(usize, usize)> {
        self.dimensions()
    }
    fn read(&mut self, timeout: Option<Duration>) -> io::Result<Input> {
        self.input(timeout)
    }
    #[cfg(unix)]
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_screen(bytes)
    }
    #[cfg(windows)]
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        if self.output.is_some() {
            self.tty_write(bytes)?;
        } else {
            let mut output = io::stderr().lock();
            output.write_all(bytes)?;
            output.flush()?;
        }
        self.record_write();
        Ok(())
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        if self.saved.is_some() {
            let _ = self.restore();
        }
    }
}
