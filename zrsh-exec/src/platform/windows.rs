use super::*;
use std::{
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    process::{Command, Stdio},
    ptr,
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{FILE_TYPE_CHAR, FILE_TYPE_PIPE, GetFileType},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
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

pub(super) fn candidates(path: PathBuf) -> Vec<PathBuf> {
    let mut paths = vec![path.clone()];
    if path.extension().is_none() {
        for ext in env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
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

// Keep the short interval in which inheritable duplicates exist separate from
// std's batch-file launcher, which controls its own handle inheritance.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn spawn(
    path: &Path,
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
) -> io::Result<Child> {
    let _lock = SPAWN_LOCK.lock().unwrap();
    if path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
    {
        // Let Rust's batch-file launcher encode arguments for cmd's distinct grammar.
        let stdio = |fd| -> io::Result<Stdio> {
            match fds.get(&fd).and_then(Option::as_ref) {
                Some(file) => Ok(file.try_clone()?.into()),
                None => Ok(Stdio::null()),
            }
        };
        if fds.range(3..).any(|(_, v)| v.is_some()) {
            return Err(io::Error::other(
                "extra file descriptors for batch files are not yet supported",
            ));
        }
        return Ok(Child::Batch(
            Command::new(path)
                .args(args)
                .current_dir(cwd)
                .env("PWD", cwd)
                .stdin(stdio(0)?)
                .stdout(stdio(1)?)
                .stderr(stdio(2)?)
                .spawn()?,
        ));
    }
    let path = wide(path.as_os_str())?;
    let cwd = wide(cwd.as_os_str())?;
    let mut line = format!("\"{}\"", name.to_string_lossy());
    for arg in args {
        line.push(' ');
        line.push_str(&quote(&arg.to_string_lossy()));
    }
    let mut line = wide(OsStr::new(&line))?;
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
            EXTENDED_STARTUPINFO_PRESENT,
            ptr::null(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(Child::Native(OwnedHandle::from_raw_handle(
            process.hProcess,
        )))
    }
}

pub(crate) enum Child {
    Native(OwnedHandle),
    Batch(std::process::Child),
}
impl Child {
    pub(crate) fn wait(self) -> io::Result<i32> {
        let Self::Native(handle) = self else {
            let Self::Batch(mut child) = self else {
                unreachable!()
            };
            return Ok(child.wait()?.code().unwrap_or(1));
        };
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
        Ok(if code == 0xc000013a { 130 } else { code as i32 })
    }
}
