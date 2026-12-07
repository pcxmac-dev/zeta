use super::*;
use std::{
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{FILE_TYPE_CHAR, FILE_TYPE_PIPE, GetFileType},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        SystemInformation::GetSystemDirectoryW,
        Threading::*,
    },
};

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut buf: Vec<_> = s.encode_wide().collect();
    if buf.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    buf.push(0);
    Ok(buf)
}

// The CRT stores argc-independent descriptor metadata in STARTUPINFO.lpReserved2:
// int count, count flag bytes, then count (potentially unaligned) intptr_t handles.
const OPEN: u8 = 1;
const PIPE: u8 = 8;
const DEVICE: u8 = 64;

pub(super) fn inherited() -> io::Result<Descriptors> {
    let mut table = Descriptors::new();
    let mut info = STARTUPINFOW::default();
    // SAFETY: GetStartupInfoW supplies a startup block with process lifetime.
    unsafe {
        GetStartupInfoW(&mut info);
    }
    if !info.lpReserved2.is_null() && info.cbReserved2 >= 4 {
        let block =
            unsafe { std::slice::from_raw_parts(info.lpReserved2, info.cbReserved2 as usize) };
        let n = u32::from_ne_bytes(block[..4].try_into().unwrap()) as usize;
        if n <= (block.len() - 4) / (1 + size_of::<HANDLE>()) {
            for fd in 3..n {
                if block[4 + fd] & OPEN == 0 {
                    continue;
                }
                let start = 4 + n + fd * size_of::<HANDLE>();
                let handle = usize::from_ne_bytes(
                    block[start..start + size_of::<HANDLE>()]
                        .try_into()
                        .unwrap(),
                ) as HANDLE;
                if let Some(file) = copy_inherited(handle)? {
                    table.insert(fd as i32, Some(file));
                }
            }
        }
    }
    for (fd, id) in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .enumerate()
    {
        table.insert(fd as i32, copy_inherited(unsafe { GetStdHandle(id) })?);
    }
    Ok(table)
}
fn copy_inherited(handle: HANDLE) -> io::Result<Option<Arc<File>>> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    // SAFETY: the startup handle belongs to this process. Only the duplicate is owned.
    let handle = unsafe { BorrowedHandle::borrow_raw(handle) }.try_clone_to_owned()?;
    Ok(Some(Arc::new(handle.into())))
}

pub(crate) fn pipe() -> io::Result<(File, File)> {
    let (r, w) = io::pipe()?;
    Ok((
        File::from(OwnedHandle::from(r)),
        File::from(OwnedHandle::from(w)),
    ))
}

pub(super) fn candidates(path: PathBuf, environment: &Environment) -> Vec<PathBuf> {
    let mut paths = vec![path.clone()];
    if path.extension().is_none() {
        for ext in environment
            .get("PATHEXT")
            .and_then(OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD")
            .split(';')
            .filter(|s| !s.is_empty())
        {
            let mut name = path.clone().into_os_string();
            if !ext.starts_with('.') {
                name.push(".");
            }
            name.push(ext);
            paths.push(name.into());
        }
    }
    paths
}

// Quote one argv[1..] element for CommandLineToArgvW/MSVCRT. Backslashes
// double only before a quote and at the end of a quoted argument.
fn quote(s: &str) -> String {
    if !s.is_empty() && !s.contains([' ', '\t', '"']) {
        return s.to_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in s.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        out.extend(std::iter::repeat_n('\\', slashes));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', 2 * slashes));
    out.push('"');
    out
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new(handles: &[HANDLE]) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: the first call queries the buffer size. Vec<usize> gives the
        // requested alignment and keeps the backing memory stable through spawn.
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            if InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 1, 0, &mut bytes) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut attrs = Self(storage);
            if UpdateProcThreadAttribute(
                attrs.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(attrs)
        }
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.ptr());
        }
    }
}

// Batch files have cmd.exe's argument grammar. Follow Rust std's
// sys/args/windows.rs batch escaping (MIT notice in LICENSE.md).
fn batch_arg(s: &str, force_quotes: bool) -> io::Result<String> {
    if s.contains(['\r', '\n', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid batch argument",
        ));
    }
    let quotes = force_quotes
        || s.is_empty()
        || s.ends_with('\\')
        || s.chars().any(|c| {
            c.is_control()
                || c.is_ascii() && !c.is_ascii_alphanumeric() && !r"#$*+-./:?@\_".contains(c)
        });
    let mut out = String::new();
    if quotes {
        out.push('"');
    }
    let mut slashes = 0;
    for c in s.chars() {
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes));
            out.push('"');
        } else if c == '%' {
            // Insert a zero-length substring of cmd's CD pseudo-variable.
            out.push_str("%%cd:~,");
        }
        out.push(c);
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    if quotes {
        out.extend(std::iter::repeat_n('\\', slashes));
        out.push('"');
    }
    Ok(out)
}

fn command_line(path: &Path, name: &OsStr, args: &[&OsStr]) -> io::Result<(PathBuf, String)> {
    let batch = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));
    if batch {
        let mut system = vec![0u16; 32768];
        // SAFETY: GetSystemDirectoryW writes at most system.len() UTF-16 units.
        let len = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
        if len == 0 || len >= system.len() {
            return Err(io::Error::last_os_error());
        }
        let cmd = PathBuf::from(OsString::from_wide(&system[..len])).join("cmd.exe");
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
        };
        let mut line = String::from("cmd.exe /d /e:on /v:off /c \"");
        line.push_str(&batch_arg(&path, true)?);
        for arg in args {
            line.push(' ');
            line.push_str(&batch_arg(
                arg.to_str().ok_or(io::ErrorKind::InvalidInput)?,
                false,
            )?);
        }
        line.push('"');
        Ok((cmd, line))
    } else {
        let mut line = format!("\"{}\"", name.to_string_lossy());
        for arg in args {
            line.push(' ');
            line.push_str(&quote(&arg.to_string_lossy()));
        }
        Ok((path.to_owned(), line))
    }
}

pub(super) fn spawn(
    path: &Path,
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
    environment: &Environment,
) -> io::Result<Child> {
    let (path, line) = command_line(path, name, args)?;
    let path = wide(path.as_os_str())?;
    let cwd = wide(cwd.as_os_str())?;
    let mut line = wide(OsStr::new(&line))?;
    let mut entries: Vec<_> = environment.entries().collect();
    entries.sort_by_cached_key(|s| s.to_string_lossy().to_uppercase());
    let mut env_block = Vec::new();
    for entry in entries {
        env_block.extend(wide(&entry)?);
    }
    env_block.push(0);
    let count = fds
        .iter()
        .filter(|(_, f)| f.is_some())
        .map(|(&fd, _)| fd as usize)
        .max()
        .unwrap_or(2)
        .max(2)
        + 1;
    let bytes = 4 + count * (1 + size_of::<HANDLE>());
    let len = u16::try_from(bytes)
        .map_err(|_| io::Error::other("file descriptor exceeds CRT startup block"))?;
    let mut block = vec![0; bytes];
    block[..4].copy_from_slice(&(count as i32).to_ne_bytes());
    let mut owned = Vec::new();
    let mut handles = Vec::new();
    let mut standard = [ptr::null_mut(); 3];
    for (&fd, file) in fds {
        let Some(file) = file else { continue };
        let mut raw = ptr::null_mut();
        // SAFETY: duplicate a live handle into the same process; the owned
        // guard closes it after CreateProcess copies the whitelist.
        unsafe {
            let this = GetCurrentProcess();
            if DuplicateHandle(
                this,
                file.as_handle().as_raw_handle(),
                this,
                &mut raw,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            owned.push(OwnedHandle::from_raw_handle(raw));
        }
        handles.push(raw);
        let fd = fd as usize;
        if fd < 3 {
            standard[fd] = raw;
        }
        block[4 + fd] = OPEN
            | match unsafe { GetFileType(raw) } {
                FILE_TYPE_PIPE => PIPE,
                FILE_TYPE_CHAR => DEVICE,
                _ => 0,
            };
        let at = 4 + count + fd * size_of::<HANDLE>();
        block[at..at + size_of::<HANDLE>()].copy_from_slice(&(raw as usize).to_ne_bytes());
    }
    let mut attrs = if handles.is_empty() {
        None
    } else {
        Some(Attributes::new(&handles)?)
    };
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = standard;
    startup.StartupInfo.cbReserved2 = len;
    startup.StartupInfo.lpReserved2 = block.as_mut_ptr();
    startup.lpAttributeList = attrs.as_mut().map_or(ptr::null_mut(), Attributes::ptr);
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: all pointers refer to live NUL-terminated buffers or the
    // initialized startup structures above. Returned handles are newly owned.
    unsafe {
        if CreateProcessW(
            path.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            i32::from(!handles.is_empty()),
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(Child(OwnedHandle::from_raw_handle(process.hProcess)))
    }
}

pub(crate) struct Child(OwnedHandle);
impl Child {
    pub(crate) fn wait(self) -> io::Result<i32> {
        let Self(handle) = self;
        let mut code = 0;
        // SAFETY: the process handle remains owned until the wait completes.
        unsafe {
            if WaitForSingleObject(handle.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(handle.as_raw_handle(), &mut code) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        // STATUS_CONTROL_C_EXIT is the Windows console interrupt termination.
        Ok(if code == 0xc000013a {
            130
        } else {
            i32::from(code as u8)
        })
    }
}

pub(crate) fn ready(file: &File, timeout: std::time::Duration) -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{ERROR_BROKEN_PIPE, WAIT_TIMEOUT},
        System::Pipes::PeekNamedPipe,
    };
    let handle = file.as_raw_handle();
    // SAFETY: file owns the handle. Only the byte count is requested from the pipe.
    if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
        return match unsafe {
            WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128 - 1) as u32)
        } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        };
    }
    let start = std::time::Instant::now();
    loop {
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                handle,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        } == 0
        {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                return Ok(true);
            }
            return Err(err);
        }
        if available > 0 {
            return Ok(true);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(5)));
    }
}
