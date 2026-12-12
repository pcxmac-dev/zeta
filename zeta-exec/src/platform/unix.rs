use super::*;
#[cfg(target_os = "linux")]
mod mask;
#[cfg(target_os = "linux")]
pub(crate) use mask::inherited_mask;
#[cfg(target_os = "linux")]
pub(super) use mask::masked_open;

#[cfg(target_os = "linux")]
pub(super) fn isolate_fs() -> io::Result<()> {
    if unsafe { libc::unshare(libc::CLONE_FS) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn with_creation_mask<T: Send>(
    mask: u32,
    isolate: impl FnOnce() -> io::Result<()> + Send,
    operation: impl FnOnce(Option<u32>) -> io::Result<T> + Send,
) -> io::Result<T> {
    // umask belongs to the filesystem context shared by ordinary threads.
    // Isolate just this open or spawn so parallel shells keep their own mask.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                // SAFETY: neither call takes pointers. Once unshare succeeds,
                // changing this thread's mask cannot affect the embedding process.
                if let Err(err) = isolate() {
                    return match err.raw_os_error() {
                        Some(libc::EPERM | libc::EACCES | libc::ENOSYS) => operation(Some(mask)),
                        _ => Err(err),
                    };
                }
                unsafe {
                    libc::umask(mask);
                }
                operation(None)
            })?
            .join()
            .expect("filesystem operation panicked")
    })
}
use std::{
    ffi::{CStr, CString},
    mem::MaybeUninit,
    os::unix::{
        ffi::OsStrExt,
        io::{AsRawFd, FromRawFd, OwnedFd},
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

fn open_descriptors() -> io::Result<Vec<i32>> {
    let mut open = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        if let Some(fd) = entry?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        {
            open.push(fd);
        }
    }
    Ok(open)
}

pub(super) fn inherited() -> io::Result<Descriptors> {
    let mut table = Descriptors::new();
    // Ignore CLOEXEC handles belonging to the interpreter (including read_dir).
    for fd in open_descriptors()? {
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

pub(crate) fn substitution_fd(file: &File, descriptors: &Descriptors) -> io::Result<File> {
    let highest = descriptors.keys().next_back().copied().unwrap_or(2);
    let min = highest
        .checked_add(1)
        .ok_or_else(|| io::Error::from_raw_os_error(libc::EMFILE))?;
    duplicate(file.as_raw_fd(), min.max(10)).map(File::from)
}

// Only the private CLI worker owns these raw, inherited descriptor numbers.
// The table already holds independent CLOEXEC duplicates of all of them.
pub(crate) fn release_worker_descriptors(table: &Descriptors) {
    for (&fd, _) in table.range(3..) {
        unsafe {
            libc::close(fd);
        }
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
    check_mode(path, libc::X_OK)
}
pub(crate) fn check_access(path: &Path, write: bool) -> io::Result<()> {
    check_mode(path, if write { libc::W_OK } else { libc::R_OK })
}
fn check_mode(path: &Path, mode: i32) -> io::Result<()> {
    let path = cstr(path.as_os_str())?;
    // SAFETY: path is NUL-terminated for the duration of faccessat.
    if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), mode, libc::AT_EACCESS) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[test]
fn access_predicates_check_special_files_without_opening_them() {
    use std::os::unix::{fs::PermissionsExt, net::UnixDatagram};

    let dir = tempfile::tempdir().unwrap();
    // Like a FIFO, this node has independent access bits. Unlike a FIFO an
    // accidental data open fails immediately, so a regression cannot hang CI.
    let path = dir.path().join("socket");
    let _socket = UnixDatagram::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    assert_eq!(sh.evaluate(b"test -r socket", "test", &fds).unwrap(), 0);
    assert_eq!(sh.evaluate(b"[[ -w socket ]]", "test", &fds).unwrap(), 0);
    // A write bit for others does not grant the owner access.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o002)).unwrap();
    if identity("EUID") != 0 {
        assert_eq!(sh.evaluate(b"test -w socket", "test", &fds).unwrap(), 1);
    }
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

struct ScriptCommand {
    path: CString,
    searched_path: Option<CString>,
    argv: Vec<CString>,
    shebang: bool,
}

impl ScriptCommand {
    fn prepare(script: &Path, args: &[&OsStr], cwd: &Path, search: &Environment) -> Option<Self> {
        use std::{io::Read, os::unix::fs::OpenOptionsExt};
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(script)
            .ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = [0u8; 128];
        let count = file.read(&mut bytes).ok()?;
        let header = script_header(&bytes[..count])?;
        let (path, zero, arg, searched_path) = match header {
            ScriptHeader::Shell => (OsStr::new("/bin/sh"), OsStr::new("sh"), None, None),
            ScriptHeader::Interpreter(name, arg) => {
                let name = OsStr::from_bytes(name);
                let searched_path = if name.as_bytes().contains(&b'/') {
                    None
                } else {
                    paths(name, cwd, search)
                        .into_iter()
                        .find(|p| p.is_file() && check_execute(p).is_ok())
                        .and_then(|p| cstr(p.as_os_str()).ok())
                };
                (name, name, arg.map(OsStr::from_bytes), searched_path)
            }
        };
        let argv = std::iter::once(zero)
            .chain(arg)
            .chain([script.as_os_str()])
            .chain(args.iter().copied())
            .map(cstr)
            .collect::<io::Result<Vec<_>>>()
            .ok()?;
        Some(Self {
            path: cstr(path).ok()?,
            searched_path,
            argv,
            shebang: matches!(header, ScriptHeader::Interpreter(..)),
        })
    }

    fn retry_path(&self, errno: i32) -> Option<&CStr> {
        match errno {
            libc::ENOEXEC => Some(&self.path),
            libc::ENOENT => self.searched_path.as_deref(),
            _ => None,
        }
    }

    fn launch_error(&self, error: io::Error) -> io::Error {
        if self.shebang && error.raw_os_error() == Some(libc::ENOENT) {
            io::Error::other(format!(
                "bad interpreter: {}: no such file or directory",
                self.path.to_string_lossy()
            ))
        } else {
            error
        }
    }
}

#[cfg(test)]
#[test]
fn fallback_keeps_the_script_path_and_argument_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("-script");
    std::fs::write(&path, b"echo done\n").unwrap();
    let args = [OsStr::new("two words"), OsStr::new("")];
    let cmd = ScriptCommand::prepare(&path, &args, dir.path(), &Environment::default()).unwrap();
    assert_eq!(cmd.retry_path(libc::ENOEXEC), Some(c"/bin/sh"));
    assert_eq!(cmd.retry_path(libc::EACCES), None);
    assert_eq!(cmd.retry_path(libc::ENOENT), None);
    assert_eq!(cmd.path.as_bytes(), b"/bin/sh");
    let av: Vec<_> = cmd.argv.iter().map(|s| s.as_bytes()).collect();
    assert_eq!(
        av,
        [
            b"sh".as_slice(),
            path.as_os_str().as_bytes(),
            b"two words",
            b""
        ]
    );

    let mut search = Environment::default();
    search.set("PATH", OsStr::new("/bin"));
    for name in ["sh", "/bin/sh", "./sh"] {
        std::fs::write(&path, format!("#!{name}\n")).unwrap();
        let cmd = ScriptCommand::prepare(&path, &[], Path::new("/bin"), &search).unwrap();
        assert_eq!(
            cmd.retry_path(libc::ENOENT),
            (name == "sh").then_some(c"/bin/sh")
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn(
    path: &Path,
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
    environment: &Environment,
    search: &Environment,
    launch: Launch<'_>,
) -> io::Result<Child> {
    let interpreter = ScriptCommand::prepare(path, args, cwd, search);
    let run = |mask| {
        spawn_child(
            path,
            name,
            args,
            cwd,
            fds,
            environment,
            launch,
            mask,
            interpreter.as_ref(),
        )
        .map_err(|e| match &interpreter {
            Some(cmd) => cmd.launch_error(e),
            None => e,
        })
    };
    #[cfg(target_os = "linux")]
    {
        if environment.replace_process {
            return run(environment.creation_mask);
        }
        environment.with_creation_mask(run)
    }
    #[cfg(not(target_os = "linux"))]
    run(None)
}

const CHILD_DEFAULT_SIGNALS: [i32; 7] = [
    libc::SIGPIPE,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
];

#[allow(clippy::too_many_arguments)]
fn spawn_child(
    path: &Path,
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
    environment: &Environment,
    launch: Launch<'_>,
    _fallback_mask: Option<u32>,
    interpreter: Option<&ScriptCommand>,
) -> io::Result<Child> {
    #[cfg(all(test, target_os = "linux"))]
    let probe = environment.probe_spawn_mask;
    let disposition = |sig: i32| match sig {
        libc::SIGINT => Some(environment.ignore_interrupt),
        libc::SIGQUIT => Some(environment.ignore_quit),
        _ => environment
            .substitution_dispositions
            .get(&sig)
            .copied()
            .or_else(|| CHILD_DEFAULT_SIGNALS.contains(&sig).then_some(false)),
    };
    let replace_process = environment.replace_process;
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
    let argvp = pointers(&argv);
    let envp = pointers(&environment);
    let fallback = interpreter.map(|cmd| (cmd, pointers(&cmd.argv)));
    // Both vectors are owned in the parent before fork or descriptor remapping.
    let exec = || unsafe {
        libc::execve(path.as_ptr(), argvp.as_ptr().cast(), envp.as_ptr().cast());
        let errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if let Some((cmd, av)) = &fallback
            && let Some(path) = cmd.retry_path(errno)
        {
            libc::execve(path.as_ptr(), av.as_ptr().cast(), envp.as_ptr().cast());
        }
    };
    // Both launchers use the same argv, environment and snapshot of the source fds.
    let min = fds
        .keys()
        .next_back()
        .copied()
        .unwrap_or(2)
        .max(2)
        .checked_add(1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut sources = Vec::new();
    for (&fd, file) in fds {
        sources.push((
            fd,
            file.as_ref()
                .map(|file| duplicate(file.as_raw_fd(), min))
                .transpose()?,
        ));
    }
    if replace_process {
        // All source descriptors are owned CLOEXEC duplicates above every target.
        // After the first remap the interpreter's File objects may alias a
        // target number. Only execve or _exit may follow that point.
        unsafe {
            if libc::chdir(cwd.as_ptr()) < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(mask) = _fallback_mask {
                libc::umask(mask as libc::mode_t);
            }
            for sig in 1..32 {
                if let Some(ignore) = disposition(sig) {
                    libc::signal(sig, if ignore { libc::SIG_IGN } else { libc::SIG_DFL });
                }
            }
            for (fd, copy) in &sources {
                if let Some(copy) = copy {
                    if libc::dup2(copy.as_raw_fd(), *fd) < 0 {
                        libc::_exit(126);
                    }
                } else {
                    libc::close(*fd);
                }
            }
            exec();
            let mut error = io::Error::last_os_error();
            if let Some(cmd) = interpreter {
                error = cmd.launch_error(error);
            }
            let message = format!("{}: {}\n", path.to_string_lossy(), error);
            libc::write(2, message.as_ptr().cast(), message.len());
            libc::_exit(if error.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            });
        }
    }
    #[cfg(target_os = "linux")]
    if _fallback_mask.is_some()
        || (1..32)
            .any(|sig| disposition(sig) == Some(true) && !signal_is_ignored(sig).unwrap_or(false))
    {
        #[cfg(test)]
        if let Some(probe) = probe {
            return Err(probe(_fallback_mask));
        }
        return mask::spawn_in_child(
            &cwd,
            &sources,
            min,
            launch,
            _fallback_mask,
            disposition,
            exec,
        );
    }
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
        for (fd, copy) in &sources {
            if let Some(copy) = copy {
                check(libc::posix_spawn_file_actions_adddup2(
                    &mut actions.0,
                    copy.as_raw_fd(),
                    *fd,
                ))?;
            } else {
                check(libc::posix_spawn_file_actions_addclose(&mut actions.0, *fd))?;
            }
        }
        if let Launch::Pty(pty) = launch {
            check(libc::posix_spawn_file_actions_addopen(
                &mut actions.0,
                0,
                pty.0.as_ptr(),
                libc::O_RDWR,
                0,
            ))?;
            for fd in [1, 2] {
                check(libc::posix_spawn_file_actions_adddup2(
                    &mut actions.0,
                    0,
                    fd,
                ))?;
            }
        }
        let mut raw = MaybeUninit::uninit();
        check(libc::posix_spawnattr_init(raw.as_mut_ptr()))?;
        let mut attrs = Attributes(raw.assume_init());
        if let Launch::Join(pid) = launch {
            check(libc::posix_spawnattr_setpgroup(&mut attrs.0, pid as _))?;
        }
        let mut signals = MaybeUninit::uninit();
        libc::sigemptyset(signals.as_mut_ptr());
        let mut signals = signals.assume_init();
        for sig in 1..32 {
            if disposition(sig) == Some(false) {
                libc::sigaddset(&mut signals, sig);
            }
        }
        check(libc::posix_spawnattr_setsigdefault(&mut attrs.0, &signals))?;
        check(libc::posix_spawnattr_setflags(
            &mut attrs.0,
            (libc::POSIX_SPAWN_SETSIGDEF
                | match launch {
                    Launch::Inherited => 0,
                    Launch::Group | Launch::Join(_) => libc::POSIX_SPAWN_SETPGROUP,
                    Launch::Pty(_) => i32::from(libc::POSIX_SPAWN_SETSID),
                }) as _,
        ))?;
        let mut pid = 0;
        #[cfg(all(test, target_os = "linux"))]
        if let Some(probe) = probe {
            return Err(probe(None));
        }
        let mut launch = |path: &CStr, argv: &[*mut libc::c_char]| {
            libc::posix_spawn(
                &mut pid,
                path.as_ptr(),
                &actions.0,
                &attrs.0,
                argv.as_ptr(),
                envp.as_ptr(),
            )
        };
        let mut errno = launch(&path, &argvp);
        if let Some((cmd, av)) = &fallback
            && let Some(path) = cmd.retry_path(errno)
        {
            errno = launch(path, av);
        }
        check(errno)?;
        Ok(Child(pid))
    }
}

// posix_spawn can inherit SIG_IGN but cannot install it. A trap local to an
// embedded shell or subshell may require installing it in the forked child.
#[cfg(target_os = "linux")]
fn signal_is_ignored(sig: i32) -> io::Result<bool> {
    let mut action = MaybeUninit::uninit();
    unsafe {
        if libc::sigaction(sig, ptr::null(), action.as_mut_ptr()) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(action.assume_init().sa_sigaction == libc::SIG_IGN)
    }
}

#[cfg(test)]
thread_local!(pub(crate) static SIMULATE_FORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

// Only the standalone interpreter can establish that it is the sole thread.
// Embedded sessions and concurrent pipeline/relay evaluation use spawn+exec.
pub(crate) fn single_threaded() -> bool {
    #[cfg(test)]
    if SIMULATE_FORK.get() {
        return true;
    }
    std::fs::read_dir("/proc/self/task")
        .is_ok_and(|mut tasks| matches!(tasks.next(), Some(Ok(_))) && tasks.next().is_none())
}

// Only in the single-threaded fork child. The interrupted interpreter and its
// File owners stay on the parent stack until _exit. Start the evaluator with
// fresh owners at the logical redirection numbers (which can overlap sources).
unsafe fn substitution_fds(
    fds: &Descriptors,
    pipes: &[Arc<File>],
    inventory: impl FnOnce() -> io::Result<Vec<i32>>,
) -> io::Result<Descriptors> {
    let mut copies = Vec::new();
    let mut reserved = Vec::new();
    for (&fd, file) in fds {
        if let Some(file) = file {
            loop {
                let copy = duplicate(file.as_raw_fd(), 3)?;
                if !matches!(fds.get(&copy.as_raw_fd()), Some(Some(_))) {
                    copies.push((fd, copy));
                    break;
                }
                // Reserve a vacant target until all source copies are safe.
                // A valid user fd can already be at the process's upper limit.
                reserved.push(copy);
            }
        }
    }
    drop(reserved);
    for (fd, source) in &copies {
        if unsafe { libc::dup2(source.as_raw_fd(), *fd) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if *fd > 2 && unsafe { libc::fcntl(*fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    drop(copies);
    for fd in inventory()? {
        // Outer /dev/fd paths keep their original number and File owner.
        if !matches!(fds.get(&fd), Some(Some(_))) && !pipes.iter().any(|p| p.as_raw_fd() == fd) {
            unsafe { libc::close(fd) };
        }
    }
    Ok(fds
        .iter()
        .map(|(&fd, file)| {
            (
                fd,
                file.as_ref()
                    .map(|_| Arc::new(unsafe { File::from_raw_fd(fd) })),
            )
        })
        .collect())
}

pub(crate) fn fork_substitution(
    reader: File,
    output: &Descriptors,
    pipes: &[Arc<File>],
    group: bool,
    run: impl FnOnce(BlockedSignals, &Descriptors) -> i32,
) -> io::Result<(Child, File)> {
    // A logical redirection must never overwrite a live /dev/fd path.
    for pipe in pipes {
        let fd = pipe.as_raw_fd();
        if output.contains_key(&fd) {
            return Err(io::Error::other(format!(
                "descriptor {fd} is in use by process substitution"
            )));
        }
    }
    // Caller owns the process and has checked that no other thread exists.
    let blocked = BlockedSignals::new(&[libc::SIGINT, libc::SIGQUIT])?;
    #[cfg(test)]
    if SIMULATE_FORK.replace(false) {
        // Exercise the real child continuation in an isolated Shell with no
        // host signal handlers. Stop at the native process boundary.
        assert_eq!(run(blocked, output), 0);
        return Err(io::Error::other("simulated substitution fork"));
    }
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        drop(reader);
        if group && unsafe { libc::setpgid(0, 0) } < 0 {
            unsafe { libc::_exit(1) };
        }
        if !group {
            unsafe {
                libc::signal(libc::SIGINT, libc::SIG_IGN);
                libc::signal(libc::SIGQUIT, libc::SIG_IGN);
            }
        }
        let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let isolate = || unsafe { substitution_fds(output, pipes, open_descriptors) };
            #[cfg(feature = "trace-keys")]
            let isolate = || crate::keytrace::isolate_fork(isolate);
            match isolate() {
                Ok(fds) => run(blocked, &fds),
                Err(_) => 1,
            }
        }))
        .unwrap_or(1);
        unsafe { libc::_exit(status) };
    }
    if group {
        // Either side may run first. The child sets its group before evaluation.
        unsafe { libc::setpgid(pid, pid) };
    }
    Ok((Child(pid), reader))
}

#[cfg(test)]
#[test]
fn substitution_releases_coproc_writer_but_preserves_redirected_output() {
    use std::{
        io::{Read, Write},
        os::fd::IntoRawFd,
    };
    let (mut coproc, writer) = pipe().unwrap();
    let (mut output, producer) = pipe().unwrap();
    let unused = writer.into_raw_fd();
    // Reserve real target numbers owned only by this test. Scope the inventory
    // to them so the same remap and sweep can run inside the Rust test process.
    let target = duplicate(producer.as_raw_fd(), 10).unwrap().into_raw_fd();
    let closed = duplicate(producer.as_raw_fd(), 10).unwrap().into_raw_fd();
    let fds = Descriptors::from([
        (target, Some(Arc::new(producer))),
        (closed, None),
        (i32::MAX, None),
    ]);
    let (outer, mut outer_writer) = pipe().unwrap();
    let outer_fd = outer.as_raw_fd();
    let pipes = [Arc::new(outer)];
    let child =
        unsafe { substitution_fds(&fds, &pipes, || Ok(vec![unused, target, closed, outer_fd])) }
            .unwrap();
    outer_writer.write_all(b"o").unwrap();
    let mut byte = [0];
    pipes[0].as_ref().read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"o");
    assert!(
        ready(&coproc, std::time::Duration::ZERO).unwrap(),
        "coproc still has a writer"
    );
    assert_eq!(coproc.read(&mut [0]).unwrap(), 0);
    assert!(child[&closed].is_none());
    child[&target].as_deref().unwrap().write_all(b"x").unwrap();
    assert!(ready(&output, std::time::Duration::ZERO).unwrap());
    output.read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"x");
    drop(child);
    drop(fds);
    assert!(
        ready(&output, std::time::Duration::ZERO).unwrap(),
        "closed redirection survived"
    );
    assert_eq!(output.read(&mut byte).unwrap(), 0);
}

pub(crate) struct Child(libc::pid_t);
pub(crate) fn identity(name: &str) -> u32 {
    unsafe {
        match name {
            "UID" => libc::getuid(),
            "EUID" => libc::geteuid(),
            "GID" => libc::getgid(),
            _ => libc::getegid(),
        }
    }
}
pub(crate) fn file_access(
    _: &Path,
    meta: &std::fs::Metadata,
    _: bool,
) -> io::Result<(u32, u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    Ok((meta.uid(), meta.gid(), meta.mode()))
}
pub(crate) fn identity_name(name: &[u8], group: bool) -> Option<u32> {
    let name = CString::new(name).ok()?;
    let mut buf = vec![0; 8192];
    unsafe {
        if group {
            let mut entry = MaybeUninit::uninit();
            let mut p = ptr::null_mut();
            let rc = libc::getgrnam_r(
                name.as_ptr(),
                entry.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut p,
            );
            (rc == 0 && !p.is_null()).then(|| entry.assume_init().gr_gid)
        } else {
            let mut entry = MaybeUninit::uninit();
            let mut p = ptr::null_mut();
            let rc = libc::getpwnam_r(
                name.as_ptr(),
                entry.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut p,
            );
            (rc == 0 && !p.is_null()).then(|| entry.assume_init().pw_uid)
        }
    }
}
#[cfg(target_os = "linux")]
pub(crate) fn get_limit(id: u32) -> io::Result<[u64; 2]> {
    let mut limit = MaybeUninit::uninit();
    // SAFETY: getrlimit fills the structure on success.
    if unsafe { libc::getrlimit(id, limit.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let limit = unsafe { limit.assume_init() };
    Ok([limit.rlim_cur, limit.rlim_max])
}

#[cfg(target_os = "linux")]
pub(crate) fn set_limit(id: u32, [soft, hard]: [u64; 2]) -> io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: soft,
        rlim_max: hard,
    };
    // SAFETY: only the dedicated child applies limits, before replacing its image.
    if unsafe { libc::setrlimit(id, &limit) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn resource_counters() -> io::Result<[BTreeMap<char, i64>; 2]> {
    let mut counters = [BTreeMap::new(), BTreeMap::new()];
    for (values, who) in counters
        .iter_mut()
        .zip([libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN])
    {
        let mut usage = MaybeUninit::uninit();
        // SAFETY: getrusage initializes usage on success.
        if unsafe { libc::getrusage(who, usage.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let r = unsafe { usage.assume_init() };
        values.extend([
            ('M', r.ru_maxrss),
            ('F', r.ru_majflt),
            ('R', r.ru_minflt),
            ('W', r.ru_nswap),
            ('I', r.ru_inblock),
            ('O', r.ru_oublock),
            ('r', r.ru_msgrcv),
            ('s', r.ru_msgsnd),
            ('k', r.ru_nsignals),
            ('w', r.ru_nvcsw),
            ('c', r.ru_nivcsw),
            ('X', r.ru_ixrss),
            ('D', r.ru_idrss + r.ru_isrss),
            ('K', r.ru_ixrss + r.ru_idrss + r.ru_isrss),
        ]);
    }
    Ok(counters)
}

pub(crate) fn cpu_times() -> io::Result<[f64; 4]> {
    let mut values = [0.; 4];
    for (i, who) in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN]
        .into_iter()
        .enumerate()
    {
        let mut r = MaybeUninit::uninit();
        if unsafe { libc::getrusage(who, r.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let r = unsafe { r.assume_init() };
        for (v, t) in values[2 * i..].iter_mut().zip([r.ru_utime, r.ru_stime]) {
            *v = t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        }
    }
    Ok(values)
}
pub(crate) struct Pty(CString, bool);
impl Pty {
    pub(crate) fn echo(&self) -> bool {
        self.1
    }
    pub(crate) fn open(echo: bool) -> io::Result<(Self, File, File)> {
        Self::open_sized(echo, 80, 24)
    }
    pub(super) fn open_sized(echo: bool, cols: u16, rows: u16) -> io::Result<(Self, File, File)> {
        // Open the slave in the new session via spawn file actions. Opening it
        // in the parent would not make it the child's controlling terminal.
        unsafe {
            let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let master = File::from_raw_fd(fd);
            if libc::grantpt(fd) < 0 || libc::unlockpt(fd) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut path = [0; 256];
            check(libc::ptsname_r(fd, path.as_mut_ptr(), path.len()))?;
            let mut attr = MaybeUninit::uninit();
            if libc::tcgetattr(fd, attr.as_mut_ptr()) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut attr = attr.assume_init();
            if !echo {
                attr.c_lflag &= !libc::ECHO;
            }
            if libc::tcsetattr(fd, libc::TCSANOW, &attr) < 0 {
                return Err(io::Error::last_os_error());
            }
            let size = libc::winsize {
                ws_col: cols,
                ws_row: rows,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            if libc::ioctl(fd, libc::TIOCSWINSZ, &size) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((
                Self(std::ffi::CStr::from_ptr(path.as_ptr()).to_owned(), echo),
                master.try_clone()?,
                master,
            ))
        }
    }
}
pub(crate) fn send_signal(pid: i32, sig: i32) -> io::Result<()> {
    if unsafe { libc::kill(pid, sig) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
impl JobBackend for Child {
    fn pid(&self) -> u32 {
        self.0 as u32
    }
    fn signal(&self, sig: i32) -> io::Result<()> {
        send_signal(-self.0, sig)
    }
    fn event(&self, block: bool) -> io::Result<Option<JobState>> {
        let mut status = 0;
        let flags = libc::WUNTRACED | libc::WCONTINUED | if block { 0 } else { libc::WNOHANG };
        loop {
            let rc = unsafe { libc::waitpid(self.0, &mut status, flags) };
            if rc == 0 {
                return Ok(None);
            }
            if rc > 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(Some(if libc::WIFSTOPPED(status) {
            JobState::Stopped(libc::WSTOPSIG(status))
        } else if libc::WIFCONTINUED(status) {
            JobState::Running
        } else if libc::WIFSIGNALED(status) {
            JobState::Signaled(libc::WTERMSIG(status))
        } else {
            JobState::Done(libc::WEXITSTATUS(status))
        }))
    }
}

pub(crate) struct Foreground(File, libc::pid_t, libc::termios);
pub(crate) type TerminalModes = libc::termios;
pub(crate) struct BlockedSignals(libc::sigset_t);
impl BlockedSignals {
    fn new(signals: &[i32]) -> io::Result<Self> {
        unsafe {
            let mut mask = MaybeUninit::uninit();
            libc::sigemptyset(mask.as_mut_ptr());
            let mut mask = mask.assume_init();
            for &sig in signals {
                libc::sigaddset(&mut mask, sig);
            }
            let mut saved = MaybeUninit::uninit();
            check(libc::pthread_sigmask(
                libc::SIG_BLOCK,
                &mask,
                saved.as_mut_ptr(),
            ))?;
            Ok(Self(saved.assume_init()))
        }
    }
}
impl Drop for BlockedSignals {
    fn drop(&mut self) {
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, ptr::null_mut());
        }
    }
}
pub(crate) fn start_monitor() -> io::Result<bool> {
    let Ok(tty) = File::open("/dev/tty") else {
        return Ok(false);
    };
    let fd = tty.as_raw_fd();
    unsafe {
        let group = libc::getpgrp();
        if libc::tcgetpgrp(fd) != group {
            return Ok(false);
        }
        let _mask = BlockedSignals::new(&[libc::SIGTTOU])?;
        let pid = libc::getpid();
        if (group != pid && libc::setpgid(0, 0) < 0) || libc::tcsetpgrp(fd, pid) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(true)
}
#[derive(Default)]
pub(crate) struct SignalHandlers(BTreeMap<i32, (libc::sigaction, usize)>);
extern "C" fn record(sig: i32) {
    crate::signals::queue(sig);
}
impl SignalHandlers {
    pub(crate) fn unwatch(&mut self, sig: i32) {
        if let Some((old, _)) = self.0.remove(&sig) {
            unsafe {
                libc::sigaction(sig, &old, ptr::null_mut());
            }
        }
    }
    pub(crate) fn watch(&mut self, sig: i32) -> io::Result<()> {
        if matches!(
            sig,
            libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGFPE
        ) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "synchronous fault signal",
            ));
        }
        self.set(sig, record as *const () as usize)
    }
    pub(crate) fn ignore(&mut self, sig: i32) -> io::Result<()> {
        self.set(sig, libc::SIG_IGN)
    }
    pub(crate) fn reset(&mut self, sig: i32) -> io::Result<()> {
        self.set(sig, libc::SIG_DFL)
    }
    fn set(&mut self, sig: i32, disposition: usize) -> io::Result<()> {
        if self
            .0
            .get(&sig)
            .is_some_and(|(_, current)| *current == disposition)
        {
            return Ok(());
        }
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_sigaction = disposition;
            action.sa_flags = libc::SA_RESTART;
            let mut old = MaybeUninit::uninit();
            if libc::sigaction(sig, &action, old.as_mut_ptr()) < 0 {
                return Err(io::Error::last_os_error());
            }
            self.0
                .entry(sig)
                .or_insert((old.assume_init(), disposition))
                .1 = disposition;
        }
        Ok(())
    }
}
impl Drop for SignalHandlers {
    fn drop(&mut self) {
        for (&sig, (action, _)) in &self.0 {
            unsafe {
                libc::sigaction(sig, action, ptr::null_mut());
            }
        }
    }
}
pub(crate) fn set_title(title: &str) -> io::Result<()> {
    let title = CString::new(title)?;
    if unsafe { libc::prctl(libc::PR_SET_NAME, title.as_ptr(), 0, 0, 0) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
impl Foreground {
    pub(crate) fn modes(&self) -> io::Result<TerminalModes> {
        let mut m = MaybeUninit::uninit();
        if unsafe { libc::tcgetattr(self.0.as_raw_fd(), m.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { m.assume_init() })
    }
    pub(crate) fn restore(&self, m: &TerminalModes) -> io::Result<()> {
        let _mask = BlockedSignals::new(&[libc::SIGTTOU])?;
        if unsafe { libc::tcsetattr(self.0.as_raw_fd(), libc::TCSADRAIN, m) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub(crate) fn take(pid: u32) -> io::Result<Option<Self>> {
        let tty = File::options().read(true).write(true).open("/dev/tty")?;
        let fd = tty.as_raw_fd();
        let mut modes = MaybeUninit::uninit();
        let _mask = BlockedSignals::new(&[libc::SIGTTOU])?;
        unsafe {
            let shell = libc::tcgetpgrp(fd);
            if shell < 0
                || libc::tcgetattr(fd, modes.as_mut_ptr()) < 0
                || libc::tcsetpgrp(fd, pid as _) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(Self(tty, shell, modes.assume_init())))
        }
    }
}
impl Drop for Foreground {
    fn drop(&mut self) {
        let Ok(_mask) = BlockedSignals::new(&[libc::SIGTTOU]) else {
            return;
        };
        unsafe {
            libc::tcsetpgrp(self.0.as_raw_fd(), self.1);
            libc::tcsetattr(self.0.as_raw_fd(), libc::TCSADRAIN, &self.2);
        }
    }
}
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

pub(crate) fn read_event(
    file: &File,
    timeout: std::time::Duration,
) -> io::Result<Option<ReadEvent>> {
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
    } else if fd.revents & libc::POLLNVAL != 0 {
        Err(io::Error::from_raw_os_error(libc::EBADF))
    } else if fd.revents & libc::POLLIN != 0 {
        Ok(Some(ReadEvent::Data))
    } else if fd.revents & libc::POLLHUP != 0 {
        Ok(Some(ReadEvent::Hangup))
    } else if fd.revents & libc::POLLERR != 0 {
        Ok(Some(ReadEvent::Error))
    } else {
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
mod directory_watch;
#[cfg(target_os = "linux")]
pub(crate) use directory_watch::DirectoryWatch;

#[cfg(all(test, target_os = "linux"))]
#[test]
fn local_index_watches_rename_and_chmod_but_excludes_wsl_drives() {
    use std::os::unix::fs::PermissionsExt;
    assert!(DirectoryWatch::windows_mount(Path::new("/mnt/c/Windows")));
    assert!(DirectoryWatch::windows_mount(Path::new("/mnt/D")));
    assert!(!DirectoryWatch::windows_mount(Path::new("/mnt/cache")));
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let dir = root.path().join("bin");
    std::fs::create_dir(&dir).unwrap();
    let outside = root.path().join("new");
    std::fs::write(&outside, []).unwrap();
    let moved = DirectoryWatch::new(&dir).unwrap();
    assert!(!moved.changed());
    let inside = dir.join("new");
    std::fs::rename(outside, &inside).unwrap();
    assert!(moved.changed());
    let mode = DirectoryWatch::new(&dir).unwrap();
    std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(mode.changed());
}
