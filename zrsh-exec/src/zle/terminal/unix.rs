#![allow(unsafe_code)]
use super::*;
use std::{mem::MaybeUninit, time::Instant};

#[derive(Default)]
pub struct Console {
    pub(super) saved: Option<libc::termios>,
    pub(super) output: Option<std::fs::File>,
    size: (usize, usize),
}
fn check(ret: libc::c_int) -> io::Result<()> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
impl Console {
    pub(super) fn raw(&mut self) -> io::Result<()> {
        use std::io::IsTerminal;
        if !io::stderr().is_terminal() && self.output.is_none() {
            self.output = Some(std::fs::OpenOptions::new().write(true).open("/dev/tty")?);
        }
        self.size = self.dimensions()?;
        let mut modes = MaybeUninit::uninit();
        // tcgetattr initializes the entire termios on success.
        let original = unsafe {
            check(libc::tcgetattr(0, modes.as_mut_ptr()))?;
            modes.assume_init()
        };
        let mut raw = original;
        unsafe {
            libc::cfmakeraw(&mut raw);
            check(libc::tcsetattr(0, libc::TCSANOW, &raw))?;
        }
        self.saved = Some(original);
        Ok(())
    }
    pub(super) fn tty_write(&mut self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.output.as_mut().unwrap().write_all(bytes)
    }
    pub(super) fn cooked(&mut self) -> io::Result<()> {
        if let Some(saved) = &self.saved {
            unsafe {
                check(libc::tcsetattr(0, libc::TCSANOW, saved))?;
            }
            self.saved = None;
        }
        Ok(())
    }
    pub(super) fn dimensions(&self) -> io::Result<(usize, usize)> {
        let mut ws = MaybeUninit::<libc::winsize>::uninit();
        let size = unsafe {
            check(libc::ioctl(0, libc::TIOCGWINSZ, ws.as_mut_ptr()))?;
            ws.assume_init()
        };
        Ok((
            usize::from(size.ws_col).max(1),
            usize::from(size.ws_row).max(1),
        ))
    }
    pub(super) fn input(&mut self, timeout: Option<Duration>) -> io::Result<Input> {
        let start = Instant::now();
        loop {
            let size = self.dimensions()?;
            if size != self.size {
                self.size = size;
                return Ok(Input::Resize);
            }
            let wait = timeout.map_or(100, |d| {
                d.saturating_sub(start.elapsed()).as_millis().min(100) as i32
            });
            let mut fd = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            // Read exactly one byte after poll. The shell and its children share fd 0.
            let ready = unsafe { libc::poll(&mut fd, 1, wait) };
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if ready > 0 {
                let mut byte = 0u8;
                // The byte is writable for the duration of read. No buffering.
                match unsafe { libc::read(0, (&raw mut byte).cast(), 1) } {
                    1 => return Ok(Input::Byte(byte)),
                    0 => return Ok(Input::Eof),
                    _ => {
                        let e = io::Error::last_os_error();
                        if e.kind() != io::ErrorKind::Interrupted {
                            return Err(e);
                        }
                    }
                }
            }
            if timeout.is_some_and(|d| start.elapsed() >= d) {
                return Ok(Input::Timeout);
            }
        }
    }
}
