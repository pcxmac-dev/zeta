#![allow(unsafe_code)]
use super::*;
use std::{collections::VecDeque, mem::MaybeUninit, os::windows::io::AsRawHandle, time::Instant};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::*,
        Threading::{INFINITE, WaitForSingleObject},
    },
};

#[derive(Default)]
pub struct Console {
    pub(super) saved: Option<(u32, u32, u32)>,
    pub(super) output: Option<std::fs::File>,
    pending: VecDeque<u8>,
    surrogate: Option<u16>,
    pub(super) prepare_probe: Option<std::path::PathBuf>,
    stamps: Option<(std::fs::File, Vec<u64>)>,
}
fn handle(which: STD_HANDLE) -> HANDLE {
    unsafe { GetStdHandle(which) }
}
fn check(ret: i32) -> io::Result<()> {
    if ret == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
/// Monotonic clock shared by the keybench driver and the console writer.
pub fn performance_nanos() -> u64 {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    static FREQUENCY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut value = 0;
        unsafe { QueryPerformanceFrequency(&mut value) };
        value as u64
    });
    let mut value = 0;
    unsafe { QueryPerformanceCounter(&mut value) };
    ((value as u128 * 1_000_000_000) / u128::from(frequency)) as u64
}

impl Console {
    pub(super) fn buffered_bytes(&self) -> usize {
        self.pending.len()
    }
    pub(super) fn available_bytes() -> usize {
        let input = handle(STD_INPUT_HANDLE);
        let mut count = 0;
        if unsafe { GetNumberOfConsoleInputEvents(input, &mut count) } == 0 || count == 0 {
            return 0;
        }
        let mut records = vec![INPUT_RECORD::default(); count as usize];
        if unsafe { PeekConsoleInputW(input, records.as_mut_ptr(), count, &mut count) } == 0 {
            return 0;
        }
        let mut length = 0;
        let mut surrogate = None;
        for event in &records[..count as usize] {
            if event.EventType as u32 == KEY_EVENT {
                decode_key(unsafe { event.Event.KeyEvent }, &mut surrogate, |bytes| {
                    length += bytes.len()
                });
            }
        }
        length
    }

    pub(super) fn record_write(&mut self) {
        if let Some((_, times)) = &mut self.stamps {
            times.push(performance_nanos());
        }
    }

    fn output_handle(&self) -> HANDLE {
        self.output
            .as_ref()
            .map_or_else(|| handle(STD_ERROR_HANDLE), AsRawHandle::as_raw_handle)
    }
    pub(super) fn tty_write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let units: Vec<_> = String::from_utf8_lossy(bytes).encode_utf16().collect();
        let mut units = units.as_slice();
        while !units.is_empty() {
            let mut n = 0;
            unsafe {
                check(WriteConsoleW(
                    self.output_handle(),
                    units.as_ptr(),
                    units.len().min(32768) as u32,
                    &mut n,
                    std::ptr::null(),
                ))?;
            }
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            units = &units[n as usize..];
        }
        Ok(())
    }
    pub(super) fn raw(&mut self) -> io::Result<()> {
        use std::io::IsTerminal;
        if self.saved.is_some() {
            return Ok(());
        }
        self.prepare_probe = std::env::var_os("ZETA_KEYBENCH_PREPARE")
            .map(std::path::PathBuf::from)
            .filter(|p| !p.exists());
        if self.stamps.is_none()
            && let Some(path) = std::env::var_os("ZETA_KEYBENCH_STAMPS")
        {
            self.stamps = Some((
                std::fs::OpenOptions::new().append(true).open(path)?,
                Vec::new(),
            ));
        }
        if !io::stderr().is_terminal() && self.output.is_none() {
            self.output = Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("CONOUT$")?,
            );
        }
        let input = handle(STD_INPUT_HANDLE);
        let output = self.output_handle();
        let (mut im, mut om) = (0, 0);
        unsafe {
            check(GetConsoleMode(input, &mut im))?;
            check(GetConsoleMode(output, &mut om))?;
            let code_page = GetConsoleOutputCP();
            self.saved = Some((im, om, code_page));
            // Completion widgets can print UTF-8 directly through inherited
            // descriptors while the editor has the console in raw mode.
            check(SetConsoleOutputCP(65001))?;
            check(SetConsoleMode(
                output,
                om | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            ))?;
            check(SetConsoleMode(
                input,
                (im & !(ENABLE_LINE_INPUT
                    | ENABLE_ECHO_INPUT
                    | ENABLE_PROCESSED_INPUT
                    | ENABLE_QUICK_EDIT_MODE
                    | ENABLE_MOUSE_INPUT))
                    | ENABLE_EXTENDED_FLAGS
                    | ENABLE_WINDOW_INPUT
                    | ENABLE_VIRTUAL_TERMINAL_INPUT,
            ))
        }
    }
    pub(super) fn cooked(&mut self) -> io::Result<()> {
        if let Some((im, om, code_page)) = self.saved {
            let input = unsafe { check(SetConsoleMode(handle(STD_INPUT_HANDLE), im)) };
            let output = unsafe { check(SetConsoleMode(self.output_handle(), om)) };
            let encoding = unsafe { check(SetConsoleOutputCP(code_page)) };
            input.and(output).and(encoding)?;
            self.saved = None;
        }
        if let Some((mut file, times)) = self.stamps.take() {
            use std::io::Write;
            for time in times {
                file.write_all(&time.to_le_bytes())?;
            }
        }
        Ok(())
    }
    pub(super) fn dimensions(&self) -> io::Result<(usize, usize)> {
        let mut info = MaybeUninit::uninit();
        let r = unsafe {
            check(GetConsoleScreenBufferInfo(
                self.output_handle(),
                info.as_mut_ptr(),
            ))?;
            info.assume_init().srWindow
        };
        Ok((
            (r.Right - r.Left + 1) as usize,
            (r.Bottom - r.Top + 1) as usize,
        ))
    }
    pub(super) fn input(&mut self, timeout: Option<Duration>) -> io::Result<Input> {
        let input = handle(STD_INPUT_HANDLE);
        let start = Instant::now();
        loop {
            if let Some(b) = self.pending.pop_front() {
                return Ok(Input::Byte(b));
            }
            let ms = timeout.map_or(INFINITE, |d| {
                d.saturating_sub(start.elapsed())
                    .as_millis()
                    .min(u128::from(INFINITE - 1)) as u32
            });
            match unsafe { WaitForSingleObject(input, ms) } {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => return Ok(Input::Timeout),
                _ => return Err(io::Error::last_os_error()),
            }
            let mut rec = MaybeUninit::<INPUT_RECORD>::uninit();
            let mut count = 0;
            let event = unsafe {
                check(ReadConsoleInputW(input, rec.as_mut_ptr(), 1, &mut count))?;
                if count == 0 {
                    return Ok(Input::Eof);
                }
                rec.assume_init()
            };
            if event.EventType as u32 == WINDOW_BUFFER_SIZE_EVENT {
                return Ok(Input::Resize);
            }
            if event.EventType as u32 != KEY_EVENT {
                continue;
            }
            decode_key(
                unsafe { event.Event.KeyEvent },
                &mut self.surrogate,
                |bytes| self.pending.extend(bytes),
            );
        }
    }
}

fn decode_key(key: KEY_EVENT_RECORD, surrogate: &mut Option<u16>, mut emit: impl FnMut(&[u8])) {
    let unit = unsafe { key.uChar.UnicodeChar };
    if !text_event(key.bKeyDown != 0, key.wVirtualKeyCode, unit) {
        return;
    }
    if unit == 0 {
        let bytes: &[u8] = match key.wVirtualKeyCode {
            0x25 => b"\x1b[D",
            0x26 => b"\x1b[A",
            0x27 => b"\x1b[C",
            0x28 => b"\x1b[B",
            0x24 => b"\x1b[H",
            0x23 => b"\x1b[F",
            0x2e => b"\x1b[3~",
            0x20 if key.dwControlKeyState & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0 => b"\0",
            _ => return,
        };
        for _ in 0..key.wRepeatCount.max(1) {
            emit(bytes);
        }
        return;
    }
    if (0xd800..=0xdbff).contains(&unit) {
        *surrogate = Some(unit);
        return;
    }
    let units = surrogate.take().into_iter().chain(Some(unit));
    for c in char::decode_utf16(units) {
        let mut buf = [0; 4];
        let bytes = c
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .encode_utf8(&mut buf)
            .as_bytes();
        for _ in 0..key.wRepeatCount.max(1) {
            emit(bytes);
        }
    }
}

fn text_event(down: bool, virtual_key: u16, unit: u16) -> bool {
    // ConPTY delivers Alt+numpad Unicode input on the Alt (VK_MENU) release.
    down || virtual_key == 0x12 && unit != 0
}

#[cfg(test)]
#[test]
fn alt_release_delivers_composed_text_once() {
    assert!(text_event(false, 0x12, '€' as u16));
    assert!(!text_event(false, 0x12, 0));
    assert!(text_event(true, 0x41, 65));
    assert!(!text_event(false, 0x41, 65));
}

#[cfg(test)]
#[test]
fn terminal_writes_reach_the_stamp_file_in_order() {
    let mut file = tempfile::tempfile().unwrap();
    let mut console = Console::default();
    console.stamps = Some((file.try_clone().unwrap(), Vec::new()));
    let begin = performance_nanos();
    console.write(b" ").unwrap();
    // Reentering an active editor keeps the unsaved stamps. Supply an active
    // mode here so the test needs no console handles.
    console.saved = Some((0, 0, 0));
    let reentered = console.raw();
    console.saved = None;
    reentered.unwrap();
    console.write(b" ").unwrap();
    let end = performance_nanos();
    console.cooked().unwrap();
    use std::io::{Read, Seek};
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len(), 16);
    let first = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let second = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    assert!(begin <= first && first <= second && second <= end);
}
