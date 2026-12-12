use super::*;
mod permissions;
pub(crate) use permissions::{
    ancestor_access, file_access, handle_access, identity, identity_name,
};
pub(crate) use permissions::{check_history_replacement, create_private_history, private_history};
pub(crate) use permissions::{
    create_cache_dir, create_cache_file, private_acl, private_cache_directory,
};
#[cfg(test)]
pub(crate) use permissions::{fixture_directory, fixture_directory_acl};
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
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject},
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

pub(crate) fn receive_fd(raw: usize) -> io::Result<File> {
    use windows_sys::Win32::Foundation::DUPLICATE_CLOSE_SOURCE;
    let mut dest = ptr::null_mut();
    let process = unsafe { GetCurrentProcess() };
    if unsafe {
        DuplicateHandle(
            process,
            raw as HANDLE,
            process,
            &mut dest,
            0,
            0,
            DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(File::from(unsafe { OwnedHandle::from_raw_handle(dest) }))
}

struct ChangeHandle(usize);
impl Drop for ChangeHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Storage::FileSystem::FindCloseChangeNotification(self.0 as HANDLE);
        }
    }
}
pub(crate) struct DirectoryWatch {
    entries: ChangeHandle,
    path: PathBuf,
    volume: PathBuf,
}

fn local_notification_volume(drive_type: u32, filesystem: &[u16]) -> bool {
    drive_type == 3
        && ["NTFS", "ReFS"]
            .iter()
            .any(|name| filesystem.iter().copied().eq(name.encode_utf16()))
}
impl ChangeHandle {
    fn new(path: &Path, filter: u32) -> Option<Self> {
        use windows_sys::Win32::Storage::FileSystem::FindFirstChangeNotificationW;
        let name = wide(path.as_os_str()).ok()?;
        let handle = unsafe { FindFirstChangeNotificationW(name.as_ptr(), 0, filter) };
        (handle != INVALID_HANDLE_VALUE).then(|| Self(handle as usize))
    }
    fn changed(&self) -> bool {
        unsafe {
            WaitForSingleObject(self.0 as HANDLE, 0) != windows_sys::Win32::Foundation::WAIT_TIMEOUT
        }
    }
}
impl DirectoryWatch {
    fn root_volume(path: &Path) -> Option<PathBuf> {
        use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
        // Even a delete-shared notification on bin prevents renaming its parent.
        // Resolve SUBST drives as well. Watch the actual volume by GUID so a
        // remapped drive letter cannot pin a directory or certify the wrong root.
        if path.parent().is_some()
            || !path.is_absolute()
            || !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return None;
        }
        let resolved = path.canonicalize().ok()?;
        if resolved.parent().is_some() {
            return None;
        }
        let root = wide(resolved.as_os_str()).ok()?;
        let mut volume = [0u16; 64];
        if unsafe {
            GetVolumeNameForVolumeMountPointW(
                root.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            )
        } == 0
        {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(
            &volume[..volume.iter().position(|&v| v == 0)?],
        )))
    }
    pub(crate) fn listing(path: &Path) -> Option<(Arc<Self>, std::fs::ReadDir)> {
        use windows_sys::Win32::Storage::FileSystem::*;
        let volume = Self::root_volume(path)?;
        let root = wide(volume.as_os_str()).ok()?;
        let mut name = [0u16; 64];
        if unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            )
        } == 0
            || !local_notification_volume(
                unsafe { GetDriveTypeW(root.as_ptr()) },
                &name[..name.iter().position(|&v| v == 0)?],
            )
        {
            return None;
        }
        let entries = ChangeHandle::new(
            &volume,
            FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_ATTRIBUTES,
        )?;
        let listing = volume.read_dir().ok()?;
        Some((
            Arc::new(Self {
                entries,
                path: path.into(),
                volume,
            }),
            listing,
        ))
    }
    pub(crate) fn changed(&self) -> bool {
        self.entries.changed() || Self::root_volume(&self.path).as_ref() != Some(&self.volume)
    }
}

pub(super) fn probe_directory(dir: &Path, name: &OsStr, env: &Environment) -> Option<PathBuf> {
    find_in_directory(dir, name, env, bare_command(name, env))
}

pub(super) fn candidates(path: PathBuf, environment: &Environment) -> Vec<PathBuf> {
    let mut paths = vec![path.clone()];
    if path.extension().is_none() {
        for ext in environment.path_extensions() {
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

// For a bare command, a single directory query can rule out every PATHEXT
// suffix. A possible match still goes through the ordinary ranked lookup.
pub(crate) fn find_executable(name: &OsStr, cwd: &Path, env: &Environment) -> Option<PathBuf> {
    let bare = bare_command(name, env);
    command_directories(name, cwd, env)
        .iter()
        .find_map(|dir| find_in_directory(dir, name, env, bare))
}
fn bare_command(name: &OsStr, env: &Environment) -> bool {
    Path::new(name).extension().is_none()
        && !name.is_empty()
        && name
            .as_encoded_bytes()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(b))
        && env
            .get("PATHEXT")
            .is_none_or(|v| !v.as_encoded_bytes().iter().any(|b| b"/\\:".contains(b)))
}
fn find_in_directory(dir: &Path, name: &OsStr, env: &Environment, bare: bool) -> Option<PathBuf> {
    key_span!(ProbeDirectory);
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        Storage::FileSystem::{
            FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, WIN32_FIND_DATAW,
        },
    };
    let path = dir.join(name);
    if bare {
        let mut query = path.as_os_str().to_owned();
        query.push(".*");
        if let Ok(query) = wide(&query) {
            let mut entry = WIN32_FIND_DATAW::default();
            // SAFETY: the nul-terminated query and result outlive this call.
            let handle = unsafe {
                FindFirstFileExW(
                    query.as_ptr(),
                    FindExInfoBasic,
                    std::ptr::from_mut(&mut entry).cast(),
                    FindExSearchNameMatch,
                    std::ptr::null(),
                    0,
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                unsafe { FindClose(handle) };
            } else if matches!(
                io::Error::last_os_error().raw_os_error().map(|n| n as u32),
                Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            ) {
                return None;
            }
        }
    }
    // In particular, a directory may deny enumeration and still permit
    // access by filename. Probe the allowed suffixes individually in order.
    candidates(path, env).into_iter().find(|candidate| {
        let Some(extension) = candidate.extension().and_then(OsStr::to_str) else {
            return false;
        };
        if !env
            .path_extensions()
            .any(|ext| extension.eq_ignore_ascii_case(ext.trim_start_matches('.')))
        {
            return false;
        }
        candidate.is_file()
    })
}

// Long interactive PATHs include network and redirected directories. Query
// independent ranges concurrently, retaining PATH and PATHEXT precedence.
type LookupReply = std::sync::mpsc::Sender<Option<(usize, PathBuf)>>;
type Exclude = Arc<dyn Fn(usize) -> bool + Send + Sync>;
type LookupRequest = (Arc<OsStr>, Exclude, LookupReply);

#[derive(Clone)]
pub(crate) struct PathLookup(Arc<Vec<std::sync::mpsc::Sender<LookupRequest>>>);
impl PathLookup {
    pub(crate) fn new(dirs: &[PathBuf], env: &Environment) -> Option<Self> {
        if dirs.len() < 8 {
            return None;
        }
        let mut senders = Vec::new();
        // Adjacent entries often share the same slow or restricted volume.
        // Stripe them across workers and return their original PATH positions.
        for offset in 0..8 {
            let dirs: Vec<_> = dirs
                .iter()
                .enumerate()
                .skip(offset)
                .step_by(8)
                .map(|(rank, path)| (rank, path.clone()))
                .collect();
            let env = env.clone();
            let (tx, rx) = std::sync::mpsc::channel::<LookupRequest>();
            std::thread::Builder::new()
                .name("zeta-path".into())
                .spawn(move || {
                    for (name, exclude, reply) in rx {
                        let bare = bare_command(&name, &env);
                        let found = dirs.iter().find_map(|(rank, dir)| {
                            if exclude(*rank) {
                                return None;
                            }
                            find_in_directory(dir, &name, &env, bare).map(|path| (*rank, path))
                        });
                        let _ = reply.send(found);
                    }
                })
                .ok()?;
            senders.push(tx);
        }
        Some(Self(Arc::new(senders)))
    }

    pub(crate) fn find(&self, name: &OsStr, exclude: Exclude) -> io::Result<Option<PathBuf>> {
        let name = Arc::<OsStr>::from(name);
        let (reply, results) = std::sync::mpsc::channel();
        for worker in self.0.iter() {
            worker
                .send((name.clone(), exclude.clone(), reply.clone()))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        drop(reply);
        let mut found = None;
        for _ in self.0.iter() {
            if let Some((rank, path)) = results.recv().map_err(|_| io::ErrorKind::BrokenPipe)?
                && found.as_ref().is_none_or(|(first, _)| rank < *first)
            {
                found = Some((rank, path));
            }
        }
        Ok(found.map(|(_, path)| path))
    }
}

#[test]
fn indexed_lookup_probes_live_files_in_path_then_suffix_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mut dirs = vec![];
    for i in 0..9 {
        let dir = tmp.path().join(i.to_string());
        std::fs::create_dir(&dir).unwrap();
        dirs.push(dir);
    }
    let mut env = Environment::default();
    env.set("PATHEXT", OsStr::new(".CMD;.EXE"));
    let lookup = PathLookup::new(&dirs, &env).unwrap();
    let name = OsStr::new("lookup");
    assert!(lookup.find(name, Arc::new(|_| false)).unwrap().is_none());
    for (rank, suffix) in [(8, "CMD"), (1, "EXE"), (1, "CMD")] {
        let path = dirs[rank].join(format!("lookup.{suffix}"));
        std::fs::write(&path, []).unwrap();
        assert_eq!(lookup.find(name, Arc::new(|_| false)).unwrap(), Some(path));
    }
}
#[cfg(test)]
#[test]
fn command_lookup_sees_new_files_and_preserves_search_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env = Environment::default();
    env.set("PATH", tmp.path().as_os_str());
    env.set("PATHEXT", OsStr::new(".CMD;.EXE"));
    let lookup = || find_executable(OsStr::new("tool"), tmp.path(), &env);
    assert_eq!(lookup(), None);
    for suffix in ["EXE", "CMD"] {
        let path = tmp.path().join(format!("tool.{suffix}"));
        std::fs::write(&path, []).unwrap();
        assert_eq!(lookup(), Some(path));
    }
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
    fn new(handles: &[HANDLE], pty: Option<&Pty>) -> io::Result<Self> {
        let mut bytes = 0;
        let count = u32::from(!handles.is_empty()) + u32::from(pty.is_some());
        // SAFETY: the first call queries the buffer size. Vec<usize> gives the
        // requested alignment and keeps the backing memory stable through spawn.
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            if InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), count, 0, &mut bytes)
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut attrs = Self(storage);
            if !handles.is_empty()
                && UpdateProcThreadAttribute(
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
            if let Some(pty) = pty
                && UpdateProcThreadAttribute(
                    attrs.ptr(),
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    pty.console as *const _,
                    size_of::<isize>(),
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

pub(crate) fn system_directory() -> io::Result<PathBuf> {
    let mut system = vec![0u16; 32768];
    // SAFETY: GetSystemDirectoryW writes at most system.len() UTF-16 units.
    let len = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if len == 0 || len >= system.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&system[..len])))
}

#[test]
fn argv_zero_is_a_single_valid_windows_field() {
    use std::os::windows::ffi::OsStringExt;
    let path = Path::new("actual.exe");
    let args = [OsStr::new("second word")];
    for bad in [
        OsString::from("a\" b"),
        OsString::from("a\0b"),
        OsString::from_wide(&[0xd800]),
    ] {
        assert_eq!(
            command_line(path, &bad, &args).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let (exe, line) = command_line(path, OsStr::new("display name"), &args).unwrap();
    assert_eq!(exe, path);
    assert_eq!(line, r#""display name" "second word""#);
}

fn command_line(path: &Path, name: &OsStr, args: &[&OsStr]) -> io::Result<(PathBuf, String)> {
    let batch = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));
    if batch {
        let cmd = system_directory()?.join("cmd.exe");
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
        // The first field has its own grammar, with no escape for a quote.
        let name = name
            .to_str()
            .filter(|s| !s.contains(['"', '\0']))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut line = format!("\"{name}\"");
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
    launch: Launch<'_>,
) -> io::Result<Child> {
    // Each direct stage needs its own console group. The pipeline backend
    // broadcasts to those groups since CreateProcess cannot join an existing one.
    let grouped = match launch {
        Launch::Inherited => false,
        Launch::Join(leader) => leader != 0,
        _ => true,
    };
    let pty = if let Launch::Pty(pty) = launch {
        Some(pty)
    } else {
        None
    };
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
    if env_block.is_empty() {
        env_block.push(0);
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
    let mut attrs = if handles.is_empty() && pty.is_none() {
        None
    } else {
        Some(Attributes::new(&handles, pty)?)
    };
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = if pty.is_none() || fds.is_empty() {
        STARTF_USESTDHANDLES
    } else {
        0
    };
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = standard;
    if pty.is_none() || !fds.is_empty() {
        startup.StartupInfo.cbReserved2 = len;
        startup.StartupInfo.lpReserved2 = block.as_mut_ptr();
    }
    startup.lpAttributeList = attrs.as_mut().map_or(ptr::null_mut(), Attributes::ptr);
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: all pointers refer to live NUL-terminated buffers or the
    // initialized startup structures above. Returned handles are newly owned.
    unsafe {
        let job = if grouped {
            let raw = CreateJobObjectW(ptr::null(), ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            Some(OwnedHandle::from_raw_handle(raw))
        } else {
            None
        };
        if CreateProcessW(
            path.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            i32::from(!handles.is_empty()),
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | if grouped {
                    CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED
                } else {
                    0
                },
            env_block.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let thread = OwnedHandle::from_raw_handle(process.hThread);
        let handle = OwnedHandle::from_raw_handle(process.hProcess);
        let child = Child {
            handle: Arc::new(handle),
            job: job.map(Arc::new),
            pid: process.dwProcessId,
            wait_for_pty_job: pty.is_some(),
        };
        if let Some(group) = &child.job {
            let result = check_group_launch(group, &child, &thread, environment);
            if let Err(error) = result {
                TerminateProcess(child.handle.as_raw_handle(), 1);
                return Err(error);
            }
        }
        Ok(child)
    }
}

fn check_group_launch(
    group: &OwnedHandle,
    child: &Child,
    thread: &OwnedHandle,
    env: &Environment,
) -> io::Result<()> {
    if unsafe { AssignProcessToJobObject(group.as_raw_handle(), child.handle.as_raw_handle()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // Publish the signal target before the producer can print its PID.
    if let Some(slot) = &env.launch_slot {
        let _ = slot.set(child.clone());
    }
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Child {
    handle: Arc<OwnedHandle>,
    job: Option<Arc<OwnedHandle>>,
    pid: u32,
    wait_for_pty_job: bool,
}
impl Child {
    #[cfg(test)]
    pub(crate) fn test_process() -> Self {
        let handle = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) }
            .try_clone_to_owned()
            .unwrap();
        Self {
            handle: Arc::new(handle),
            job: None,
            pid: std::process::id(),
            wait_for_pty_job: false,
        }
    }
    pub(crate) fn copy_fd(&self, file: &File) -> io::Result<usize> {
        let mut dest = ptr::null_mut();
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                file.as_raw_handle(),
                self.handle.as_raw_handle(),
                &mut dest,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(dest as usize)
    }
    pub(crate) fn wait(self) -> io::Result<i32> {
        match self.event(true)? {
            Some(JobState::Done(code)) => Ok(code),
            _ => Err(io::Error::other("invalid process wait result")),
        }
    }
}
impl JobBackend for Child {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn signal(&self, sig: i32) -> io::Result<()> {
        if let Some(group) = &self.job
            && matches!(sig, 9 | 15)
        {
            return if unsafe { TerminateJobObject(group.as_raw_handle(), (128 + sig) as u32) } == 0
            {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
        }
        if matches!(sig, 2 | 3) {
            // CTRL_C_EVENT cannot target a group. CTRL_BREAK_EVENT can.
            use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
            return if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.pid) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
        }
        send_signal(self.pid as i32, sig)
    }
    fn event(&self, block: bool) -> io::Result<Option<JobState>> {
        let handle = &self.handle;
        let mut code = 0;
        // SAFETY: the process handle remains owned until the wait completes.
        unsafe {
            let result =
                WaitForSingleObject(handle.as_raw_handle(), if block { INFINITE } else { 0 });
            if result == windows_sys::Win32::Foundation::WAIT_TIMEOUT {
                return Ok(None);
            }
            if result != WAIT_OBJECT_0 || GetExitCodeProcess(handle.as_raw_handle(), &mut code) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        if self.wait_for_pty_job {
            use windows_sys::Win32::System::JobObjects::{
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
                QueryInformationJobObject,
            };
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            let job = self.job.as_ref().expect("PTY has its own job");
            if unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    ptr::from_mut(&mut info).cast(),
                    size_of_val(&info) as u32,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if info.ActiveProcesses != 0 {
                return Ok(None);
            }
        }
        if let Ok([user, kernel]) = process_times(handle.as_raw_handle()) {
            CHILD_USER.fetch_add(user, std::sync::atomic::Ordering::Relaxed);
            CHILD_KERNEL.fetch_add(kernel, std::sync::atomic::Ordering::Relaxed);
        }
        if let Ok(peak) = peak_working_set(handle.as_raw_handle()) {
            CHILD_PEAK_KIB.fetch_max(peak, std::sync::atomic::Ordering::Relaxed);
        }
        // STATUS_CONTROL_C_EXIT is the Windows console interrupt termination.
        Ok(Some(JobState::Done(if code == 0xc000013a {
            130
        } else {
            code as i32
        })))
    }
}
pub(crate) fn send_signal(pid: i32, sig: i32) -> io::Result<()> {
    if pid <= 0 || !matches!(sig, 0 | 9 | 15) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "signal unavailable for this Windows process",
        ));
    }
    unsafe {
        let raw = OpenProcess(
            if sig == 0 {
                PROCESS_QUERY_LIMITED_INFORMATION
            } else {
                PROCESS_TERMINATE
            },
            0,
            pid as u32,
        );
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        if sig != 0 && TerminateProcess(handle.as_raw_handle(), (128 + sig) as u32) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
pub(crate) struct Foreground;
#[derive(Clone, Copy)]
pub(crate) struct TerminalModes;
use std::sync::atomic::AtomicU64;
static CHILD_USER: AtomicU64 = AtomicU64::new(0);
static CHILD_KERNEL: AtomicU64 = AtomicU64::new(0);
static CHILD_PEAK_KIB: AtomicU64 = AtomicU64::new(0);
fn peak_working_set(handle: HANDLE) -> io::Result<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: handle belongs to our process or a child we own. counters is writable for size bytes.
    if unsafe { K32GetProcessMemoryInfo(handle, &mut counters, size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((counters.PeakWorkingSetSize / 1024) as u64)
}
pub(crate) fn resource_counters() -> io::Result<[BTreeMap<char, i64>; 2]> {
    let own = peak_working_set(unsafe { GetCurrentProcess() })?;
    Ok([
        own,
        CHILD_PEAK_KIB.load(std::sync::atomic::Ordering::Relaxed),
    ]
    .map(|peak| BTreeMap::from([('M', peak as i64)])))
}

fn process_times(handle: HANDLE) -> io::Result<[u64; 2]> {
    use windows_sys::Win32::Foundation::FILETIME;
    let [mut create, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    if unsafe { GetProcessTimes(handle, &mut create, &mut end, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok([user, kernel].map(|v| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime)))
}
pub(crate) fn cpu_times() -> io::Result<[f64; 4]> {
    let [user, kernel] = process_times(unsafe { GetCurrentProcess() })?;
    Ok([
        user,
        kernel,
        CHILD_USER.load(std::sync::atomic::Ordering::Relaxed),
        CHILD_KERNEL.load(std::sync::atomic::Ordering::Relaxed),
    ]
    .map(|v| v as f64 / 1e7))
}
pub(crate) struct Pty {
    console: isize,
    echo: bool,
    pub stop_reader: Arc<File>,
    pub stop_writer: Option<File>,
}
pub(crate) fn pty_stdio(fds: &mut Descriptors, echo: bool) -> io::Result<()> {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, GetConsoleMode, SetConsoleMode,
    };
    let input = File::options().read(true).write(true).open("CONIN$")?;
    let output = Arc::new(File::options().read(true).write(true).open("CONOUT$")?);
    let mut mode = 0;
    unsafe {
        if GetConsoleMode(input.as_raw_handle(), &mut mode) == 0
            || SetConsoleMode(
                input.as_raw_handle(),
                if echo {
                    mode | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT
                } else {
                    mode & !ENABLE_ECHO_INPUT
                },
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    fds.insert(0, Some(Arc::new(input)));
    fds.insert(1, Some(output.clone()));
    fds.insert(2, Some(output));
    Ok(())
}
impl Pty {
    pub(crate) fn echo(&self) -> bool {
        self.echo
    }
    pub(crate) fn open(echo: bool) -> io::Result<(Self, File, File)> {
        Self::open_sized(echo, 80, 24)
    }
    pub(super) fn open_sized(echo: bool, cols: u16, rows: u16) -> io::Result<(Self, File, File)> {
        use windows_sys::Win32::System::Console::{COORD, CreatePseudoConsole};
        let (input, write) = pipe()?;
        let (read, output) = pipe()?;
        let (stop_reader, stop_writer) = pipe()?;
        let mut console = 0;
        let result = unsafe {
            CreatePseudoConsole(
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut console,
            )
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result & 0xffff));
        }
        Ok((
            Self {
                console,
                echo,
                stop_reader: Arc::new(stop_reader),
                stop_writer: Some(stop_writer),
            },
            read,
            write,
        ))
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Console::ClosePseudoConsole(self.console);
        }
    }
}
#[derive(Default)]
pub(crate) struct SignalHandlers(u32);
static CONSOLE_SIGNALS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
unsafe extern "system" fn record(event: u32) -> i32 {
    let sig = match event {
        0 => 2,
        1 => 3,
        _ => return 0,
    };
    let handlers = CONSOLE_SIGNALS.load(std::sync::atomic::Ordering::Relaxed);
    if handlers & (1 << sig) == 0 {
        return 0;
    }
    if handlers & (1 << (16 + sig)) == 0 {
        crate::signals::queue(sig);
    }
    1
}
impl SignalHandlers {
    pub(crate) fn ignore(&mut self, sig: i32) -> io::Result<()> {
        self.set(sig, true)
    }
    pub(crate) fn unwatch(&mut self, sig: i32) {
        if !matches!(sig, 2 | 3) || self.0 & (1 << sig) == 0 {
            return;
        }
        self.0 &= !((1 << sig) | (1 << (16 + sig)));
        CONSOLE_SIGNALS.store(self.0, std::sync::atomic::Ordering::Relaxed);
        if self.0 == 0 {
            unsafe {
                windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(record), 0);
            }
        }
    }
    pub(crate) fn watch(&mut self, sig: i32) -> io::Result<()> {
        self.set(sig, false)
    }
    fn set(&mut self, sig: i32, ignore: bool) -> io::Result<()> {
        if !matches!(sig, 2 | 3) {
            return Ok(());
        }
        if self.0 == 0
            && unsafe {
                windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(record), 1)
            } == 0
        {
            return Err(io::Error::last_os_error());
        }
        self.0 |= 1 << sig;
        if ignore {
            self.0 |= 1 << (16 + sig);
        } else {
            self.0 &= !(1 << (16 + sig));
        }
        CONSOLE_SIGNALS.store(self.0, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}
#[cfg(test)]
#[test]
fn resetting_other_signals_preserves_ignored_console_events() {
    let mask = (1 << 2) | (1 << 3) | (1 << 18) | (1 << 19);
    // This local mask has no registered process-wide handler.
    let mut handlers = std::mem::ManuallyDrop::new(SignalHandlers(mask));
    for sig in 1..32 {
        if !matches!(sig, 2 | 3) {
            handlers.unwatch(sig);
            assert_eq!(handlers.0, mask);
        }
    }
}
impl Drop for SignalHandlers {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(record), 0);
            }
            CONSOLE_SIGNALS.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
pub(crate) fn set_title(title: &str) -> io::Result<()> {
    let value = wide(OsStr::new(title))?;
    if unsafe { windows_sys::Win32::System::Console::SetConsoleTitleW(value.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
impl Foreground {
    pub(crate) fn modes(&self) -> io::Result<TerminalModes> {
        Ok(TerminalModes)
    }
    pub(crate) fn restore(&self, _: &TerminalModes) -> io::Result<()> {
        Ok(())
    }
    pub(crate) fn take(_: u32) -> io::Result<Option<Self>> {
        Ok(None)
    }
}

pub(crate) fn read_event(
    file: &File,
    timeout: std::time::Duration,
) -> io::Result<Option<ReadEvent>> {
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
            WAIT_OBJECT_0 => Ok(Some(ReadEvent::Data)),
            WAIT_TIMEOUT => Ok(None),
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
                return Ok(Some(ReadEvent::Hangup));
            }
            return Err(err);
        }
        if available > 0 {
            return Ok(Some(ReadEvent::Data));
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(None);
        }
        // Short producer/consumer handoffs (including the worker PID) often
        // complete within one scheduler turn. Back off for long-lived reads.
        if start.elapsed() < std::time::Duration::from_micros(500) {
            std::thread::yield_now();
        } else {
            std::thread::sleep(remaining.min(std::time::Duration::from_millis(1)));
        }
    }
}

#[test]
fn only_fixed_ntfs_and_refs_volumes_support_cached_misses() {
    for (drive, fs, expected) in [
        (3, "NTFS", true),
        (3, "ReFS", true),
        (3, "FAT32", false),
        (3, "FUSE", false),
        (4, "NTFS", false),
    ] {
        assert_eq!(
            local_notification_volume(drive, &fs.encode_utf16().collect::<Vec<_>>()),
            expected
        );
    }
}
