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
    pub(super) fn available_bytes() -> usize {
        let mut count: libc::c_int = 0;
        if unsafe { libc::ioctl(0, libc::FIONREAD, &mut count) } < 0 {
            return 0;
        }
        count.max(0) as usize
    }

    pub(super) fn raw(&mut self) -> io::Result<()> {
        use std::io::IsTerminal;
        if !io::stderr().is_terminal() && self.output.is_none() {
            self.output = Some(std::fs::OpenOptions::new().write(true).open("/dev/tty")?);
        }
        self.size = self.dimensions()?;
        self.saved = Some(editor_modes(0)?);
        Ok(())
    }
    pub(super) fn write_screen(&mut self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut stderr = io::stderr().lock();
        let output: &mut dyn Write = match &mut self.output {
            Some(tty) => tty,
            None => &mut stderr,
        };
        if self
            .saved
            .as_ref()
            .is_some_and(|t| t.c_oflag & libc::OPOST != 0)
        {
            // The display uses explicit CRLF. The tty supplies its own CR for
            // LF in editor mode, including when a shell widget prints to it.
            let mut rest = bytes;
            while let Some(i) = rest.windows(2).position(|s| s == b"\r\n") {
                output.write_all(&rest[..i])?;
                rest = &rest[i + 1..];
            }
            output.write_all(rest)?;
        } else {
            output.write_all(bytes)?;
        }
        output.flush()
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

fn editor_modes(fd: libc::c_int) -> io::Result<libc::termios> {
    let mut modes = MaybeUninit::uninit();
    // tcgetattr initializes the termios on success. Widgets still print
    // through ordinary shell descriptors while the editor owns the tty.
    unsafe {
        check(libc::tcgetattr(fd, modes.as_mut_ptr()))?;
        let original = modes.assume_init();
        let mut raw = original;
        libc::cfmakeraw(&mut raw);
        raw.c_oflag = original.c_oflag | libc::ONLCR;
        check(libc::tcsetattr(fd, libc::TCSANOW, &raw))?;
        Ok(original)
    }
}

#[cfg(test)]
#[test]
fn widget_output_uses_the_pty_newline_mapping_in_editor_mode() {
    use std::{
        fs::File,
        io::{Read, Write},
        os::fd::{AsRawFd, FromRawFd},
        ptr,
    };
    let (mut master, mut slave) = (-1, -1);
    // openpty returns two owned descriptors; this fixture needs no child process.
    let (mut master, mut slave) = unsafe {
        check(libc::openpty(
            &mut master,
            &mut slave,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
        ))
        .unwrap();
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let original = editor_modes(slave.as_raw_fd()).unwrap();
    assert_ne!(original.c_oflag & libc::OPOST, 0);
    slave.write_all(b"left\nright\n").unwrap();
    let mut console = Console {
        output: Some(slave),
        saved: Some(original),
        ..Default::default()
    };
    let result = console.write_screen(b"x\r\ny\r\n");
    console.saved = None;
    result.unwrap();
    drop(console);
    let mut bytes = [0; b"left\r\nright\r\nx\r\ny\r\n".len()];
    master.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"left\r\nright\r\nx\r\ny\r\n");
}
