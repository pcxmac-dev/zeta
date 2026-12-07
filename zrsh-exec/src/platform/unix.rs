use super::*;
use std::{
    ffi::CString,
    mem::MaybeUninit,
    os::unix::{
        ffi::OsStrExt,
        io::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    },
    ptr,
};

#[cfg(target_os = "linux")]
pub(crate) fn locale_info(env: &Environment) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let mut result = BTreeMap::new();
    for (category, mask, items) in [
        (
            "LC_CTYPE",
            libc::LC_CTYPE_MASK,
            &[("CODESET", libc::CODESET)][..],
        ),
        (
            "LC_TIME",
            libc::LC_TIME_MASK,
            &[
                ("D_FMT", libc::D_FMT),
                ("T_FMT", libc::T_FMT),
                ("D_T_FMT", libc::D_T_FMT),
                ("AM_STR", libc::AM_STR),
                ("PM_STR", libc::PM_STR),
            ][..],
        ),
        (
            "LC_NUMERIC",
            libc::LC_NUMERIC_MASK,
            &[("RADIXCHAR", libc::RADIXCHAR), ("THOUSEP", libc::THOUSEP)][..],
        ),
        (
            "LC_MESSAGES",
            libc::LC_MESSAGES_MASK,
            &[("YESEXPR", libc::YESEXPR), ("NOEXPR", libc::NOEXPR)][..],
        ),
    ] {
        let name = ["LC_ALL", category, "LANG"]
            .into_iter()
            .find_map(|key| env.get(key).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| OsStr::new("C"));
        let Ok(name) = CString::new(name.as_bytes()) else {
            continue;
        };
        // SAFETY: this locale belongs to this call. Copy every returned C string
        // before freeing it. No process-wide locale is changed.
        unsafe {
            let locale = libc::newlocale(mask, name.as_ptr(), ptr::null_mut());
            if locale.is_null() {
                continue;
            }
            for &(name, item) in items {
                let value = libc::nl_langinfo_l(item, locale);
                if !value.is_null() {
                    result.insert(
                        name.as_bytes().to_vec(),
                        std::ffi::CStr::from_ptr(value).to_bytes().to_vec(),
                    );
                }
            }
            libc::freelocale(locale);
        }
    }
    result
}

pub(super) fn inherited() -> io::Result<Descriptors> {
    let mut table = Descriptors::new();
    // Linux exposes inherited shell descriptors as well as standard streams.
    // Ignore CLOEXEC handles belonging to the interpreter (including read_dir).
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let Some(fd) = entry?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        // SAFETY: fcntl returns EBADF if a descriptor is no longer live.
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } != 0 {
            continue;
        }
        let copy = duplicate(fd, 3)?;
        table.insert(fd, Some(Arc::new(copy.into())));
    }
    for fd in 0..3 {
        table.entry(fd).or_insert(None);
    }
    Ok(table)
}

fn duplicate(fd: i32, min: i32) -> io::Result<OwnedFd> {
    // SAFETY: the kernel returns a fresh fd, owned exactly once on success.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, min) };
    if copy < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(copy) })
    }
}

pub(crate) fn pipe() -> io::Result<(File, File)> {
    let (r, w) = io::pipe()?;
    Ok((File::from(OwnedFd::from(r)), File::from(OwnedFd::from(w))))
}

pub(super) fn candidates(path: PathBuf, _: &Environment) -> Vec<PathBuf> {
    vec![path]
}
fn cstr(s: &OsStr) -> io::Result<CString> {
    Ok(CString::new(s.as_bytes())?)
}
pub(super) fn check_execute(path: &Path) -> io::Result<()> {
    let path = cstr(path.as_os_str())?;
    // SAFETY: path is NUL-terminated for the duration of faccessat.
    if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn check(rc: i32) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}

struct Actions(libc::posix_spawn_file_actions_t);
impl Drop for Actions {
    fn drop(&mut self) {
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.0);
        }
    }
}
struct Attributes(libc::posix_spawnattr_t);
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            libc::posix_spawnattr_destroy(&mut self.0);
        }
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
    let path = cstr(path.as_os_str())?;
    let environment: Vec<_> = environment
        .entries()
        .map(|entry| cstr(&entry))
        .collect::<io::Result<_>>()?;
    let cwd = cstr(cwd.as_os_str())?;
    let argv = std::iter::once(name)
        .chain(args.iter().copied())
        .map(cstr)
        .collect::<Result<Vec<_>, _>>()?;
    let pointers = |strings: &[CString]| {
        strings
            .iter()
            .map(|s| s.as_ptr().cast_mut())
            .chain(std::iter::once(ptr::null_mut()))
            .collect::<Vec<_>>()
    };
    // Snapshot the sources above every destination before constructing dup2 actions.
    let min = fds
        .keys()
        .next_back()
        .copied()
        .unwrap_or(2)
        .checked_add(1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut sources = Vec::new();
    // SAFETY: each opaque object is initialized before use and destroyed by its
    // guard. The C strings and duplicate fds live until posix_spawn returns.
    unsafe {
        let mut raw = MaybeUninit::uninit();
        check(libc::posix_spawn_file_actions_init(raw.as_mut_ptr()))?;
        let mut actions = Actions(raw.assume_init());
        check(libc::posix_spawn_file_actions_addchdir_np(
            &mut actions.0,
            cwd.as_ptr(),
        ))?;
        for (&fd, file) in fds {
            if let Some(file) = file {
                let copy = duplicate(file.as_fd().as_raw_fd(), min)?;
                check(libc::posix_spawn_file_actions_adddup2(
                    &mut actions.0,
                    copy.as_raw_fd(),
                    fd,
                ))?;
                sources.push(copy);
            } else {
                check(libc::posix_spawn_file_actions_addclose(&mut actions.0, fd))?;
            }
        }
        let mut raw = MaybeUninit::uninit();
        check(libc::posix_spawnattr_init(raw.as_mut_ptr()))?;
        let mut attrs = Attributes(raw.assume_init());
        let mut signals = MaybeUninit::uninit();
        libc::sigemptyset(signals.as_mut_ptr());
        let mut signals = signals.assume_init();
        libc::sigaddset(&mut signals, libc::SIGPIPE);
        check(libc::posix_spawnattr_setsigdefault(&mut attrs.0, &signals))?;
        check(libc::posix_spawnattr_setflags(
            &mut attrs.0,
            libc::POSIX_SPAWN_SETSIGDEF as _,
        ))?;
        let mut pid = 0;
        check(libc::posix_spawn(
            &mut pid,
            path.as_ptr(),
            &actions.0,
            &attrs.0,
            pointers(&argv).as_ptr(),
            pointers(&environment).as_ptr(),
        ))?;
        Ok(Child(pid))
    }
}

pub(crate) struct Child(libc::pid_t);
impl Child {
    pub(crate) fn wait(self) -> io::Result<i32> {
        let mut status = 0;
        loop {
            // SAFETY: this pid is our successfully spawned child; status is writable.
            if unsafe { libc::waitpid(self.0, &mut status, 0) } >= 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            libc::WEXITSTATUS(status)
        })
    }
}

pub(super) fn user_home(name: &[u8]) -> Option<Vec<u8>> {
    let name = CString::new(name).ok()?;
    let mut buffer = vec![0; 1024];
    loop {
        let mut entry = MaybeUninit::<libc::passwd>::uninit();
        let mut found = ptr::null_mut();
        // SAFETY: all pointers are valid for this call. pw_dir points into buffer
        // on success and is copied before the buffer goes out of scope.
        let rc = unsafe {
            libc::getpwnam_r(
                name.as_ptr(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if rc == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if rc != 0 || found.is_null() {
            return None;
        }
        return Some(
            unsafe { std::ffi::CStr::from_ptr((*found).pw_dir) }
                .to_bytes()
                .into(),
        );
    }
}

pub(crate) fn ready(file: &File, timeout: std::time::Duration) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: fd refers to the borrowed file and the poll array contains one entry.
    let result =
        unsafe { libc::poll(&mut fd, 1, timeout.as_millis().min(i32::MAX as u128) as i32) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result > 0)
    }
}
