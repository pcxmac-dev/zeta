//! When a container refuses a private thread filesystem context, only change
//! umask in a forked child. The host and other shells can still open files.
use super::*;
use std::{
    io::Read,
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
};

pub(crate) fn inherited_mask() -> io::Result<u32> {
    std::fs::read_to_string("/proc/thread-self/status")?
        .lines()
        .find_map(|line| u32::from_str_radix(line.strip_prefix("Umask:")?.trim(), 8).ok())
        .ok_or_else(|| io::Error::other("cannot read the inherited umask"))
}

pub(in crate::platform) fn masked_open(
    path: &Path,
    opts: &FileOpen,
    native: &mut std::fs::OpenOptions,
    mask: u32,
) -> io::Result<File> {
    let mode = opts.mode.unwrap_or(0o666);
    // If the host mask permits the requested bits, constrain the open's mode
    // directly. A directory default ACL instead requires kernel umask semantics.
    if inherited_mask().is_ok_and(|host| host & mode & !mask == 0)
        && let Some(parent) = path.parent()
    {
        let parent = cstr(parent.as_os_str())?;
        if unsafe {
            libc::getxattr(
                parent.as_ptr(),
                c"system.posix_acl_default".as_ptr(),
                ptr::null_mut(),
                0,
            )
        } < 0
            && matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ENODATA | libc::ENOTSUP)
            )
        {
            return native.mode(mode & !mask).open(path);
        }
    }
    open_in_child(path, opts, mask)
}

fn open_in_child(path: &Path, opts: &FileOpen, mask: u32) -> io::Result<File> {
    let path = cstr(path.as_os_str())?;
    let mut flags = match (opts.read, opts.write || opts.append) {
        (true, true) => libc::O_RDWR,
        (false, true) => libc::O_WRONLY,
        _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
    };
    if opts.exclusive {
        flags |= libc::O_CREAT | libc::O_EXCL;
    } else {
        flags |= libc::O_CREAT;
        if opts.truncate {
            if opts.append {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            flags |= libc::O_TRUNC;
        }
    }
    if opts.append {
        flags |= libc::O_APPEND;
    }
    let (reader, writer) = UnixStream::pair()?;
    let mut byte = 0u8;
    let mut iov = libc::iovec {
        iov_base: ptr::from_mut(&mut byte).cast(),
        iov_len: 1,
    };
    // cmsghdr requires native-word alignment. Space for one descriptor and padding.
    let mut control = [0usize; 8];
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        let fd_size = std::mem::size_of::<i32>() as u32;
        msg.msg_controllen = libc::CMSG_SPACE(fd_size) as usize;
        assert!(msg.msg_controllen <= std::mem::size_of_val(&control));
        let header = libc::CMSG_FIRSTHDR(&msg);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(fd_size) as usize;
        let mode = opts.mode.unwrap_or(0o666);
        // A FIFO open can block. Do not keep unrelated pipes alive in the
        // helper while the shell waits for its descriptor.
        let fd_limit = libc::sysconf(libc::_SC_OPEN_MAX);
        if fd_limit < 0 {
            return Err(io::Error::last_os_error());
        }
        // Prepare all storage before fork. The child uses only async-signal-safe
        // operations and exits without invoking Rust destructors.
        let pid = libc::fork();
        if pid < 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            let socket = writer.as_raw_fd();
            if socket != 0 && libc::dup2(socket, 0) < 0 {
                libc::_exit(*libc::__errno_location());
            }
            if libc::syscall(libc::SYS_close_range, 1u32, u32::MAX, 0u32) < 0 {
                for fd in 1..fd_limit.min(i32::MAX as _) as i32 {
                    libc::close(fd);
                }
            }
            libc::umask(mask);
            let fd = libc::open(path.as_ptr(), flags | libc::O_CLOEXEC, mode);
            if fd >= 0 {
                libc::CMSG_DATA(header).cast::<i32>().write(fd);
                loop {
                    if libc::sendmsg(0, &msg, libc::MSG_NOSIGNAL) == 1 {
                        libc::_exit(0);
                    }
                    if *libc::__errno_location() != libc::EINTR {
                        break;
                    }
                }
            }
            libc::_exit(*libc::__errno_location());
        }
        drop(writer);
        let status = Child(pid).wait()?;
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        loop {
            let n = libc::recvmsg(reader.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC);
            if n == 1 {
                break;
            }
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        let header = libc::CMSG_FIRSTHDR(&msg);
        if header.is_null()
            || (*header).cmsg_level != libc::SOL_SOCKET
            || (*header).cmsg_type != libc::SCM_RIGHTS
            || (*header).cmsg_len != libc::CMSG_LEN(fd_size) as usize
        {
            return Err(io::Error::other("missing masked open descriptor"));
        }
        Ok(File::from_raw_fd(
            libc::CMSG_DATA(header).cast::<i32>().read(),
        ))
    }
}

// The callback runs after fork. It must use only async-signal-safe operations
// and return only on failure, with errno set by execve.
pub(super) fn spawn_in_child(
    cwd: &std::ffi::CStr,
    copies: &[(i32, Option<OwnedFd>)],
    min: i32,
    launch: Launch<'_>,
    mask: Option<u32>,
    disposition: impl Fn(i32) -> Option<bool>,
    exec: impl FnOnce(),
) -> io::Result<Child> {
    let (mut reader, writer) = pipe()?;
    let errors = duplicate(writer.as_raw_fd(), min)?;
    drop(writer);
    let blocked = BlockedSignals::new(&[libc::SIGINT, libc::SIGQUIT])?;
    unsafe {
        let pid = libc::fork();
        if pid < 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            // Do not allocate, lock or unwind between fork and exec. The error
            // descriptor is outside the remapping range and closes on exec.
            let fail = || -> ! {
                let errno = *libc::__errno_location();
                while libc::write(
                    errors.as_raw_fd(),
                    ptr::from_ref(&errno).cast(),
                    size_of::<i32>(),
                ) < 0
                    && *libc::__errno_location() == libc::EINTR
                {}
                libc::_exit(127);
            };
            if let Some(mask) = mask {
                libc::umask(mask);
            }
            if libc::chdir(cwd.as_ptr()) < 0 {
                fail();
            }
            for sig in 1..32 {
                if let Some(ignore) = disposition(sig)
                    && libc::signal(sig, if ignore { libc::SIG_IGN } else { libc::SIG_DFL })
                        == libc::SIG_ERR
                {
                    fail();
                }
            }
            let group = match launch {
                Launch::Inherited => 0,
                Launch::Group => libc::setpgid(0, 0),
                Launch::Join(group) => libc::setpgid(0, group as _),
                Launch::Pty(_) => libc::setsid(),
            };
            if group < 0 {
                fail();
            }
            drop(blocked);
            for (to, from) in copies {
                if let Some(from) = from {
                    if libc::dup2(from.as_raw_fd(), *to) < 0 {
                        fail();
                    }
                } else {
                    libc::close(*to);
                }
            }
            if let Launch::Pty(pty) = launch {
                let fd = libc::open(pty.0.as_ptr(), libc::O_RDWR);
                if fd < 0 {
                    fail();
                }
                for to in 0..=2 {
                    if libc::dup2(fd, to) < 0 {
                        fail();
                    }
                }
                if fd > 2 {
                    libc::close(fd);
                }
            }
            exec();
            fail();
        }
        drop(blocked);
        drop(errors);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Ok(Child(pid));
        }
        Child(pid).wait()?;
        let errno = bytes
            .try_into()
            .map_err(|_| io::Error::other("incomplete exec error"))?;
        Err(io::Error::from_raw_os_error(i32::from_ne_bytes(errno)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // Intercept both native launchers before they start a process. Read the
    // private thread mask at the posix_spawn boundary, or the mask passed to
    // the fork/exec child when filesystem isolation was refused.
    fn inspect_spawn_mask(fallback: Option<u32>) -> io::Error {
        let effective = fallback.unwrap_or_else(|| inherited_mask().unwrap());
        let parent = std::fs::read_to_string("/proc/self/status").unwrap();
        let mask = parent
            .lines()
            .find_map(|line| line.strip_prefix("Umask:"))
            .unwrap()
            .trim();
        io::Error::other(format!("{effective:o}/{mask}"))
    }

    #[test]
    fn spawn_uses_the_shell_mask_and_keeps_the_host_mask() {
        let host = inherited_mask().unwrap();
        let requested = host ^ 0o077;
        let mut environment = Environment {
            creation_mask: Some(requested),
            probe_spawn_mask: Some(inspect_spawn_mask),
            ..Environment::default()
        };
        for refuse in [false, true] {
            environment.refuse_mask_isolation = refuse;
            let result = super::super::spawn(
                Path::new("unused"),
                OsStr::new("unused"),
                &[],
                Path::new("."),
                &Descriptors::new(),
                &environment,
                &environment,
                Launch::Inherited,
            );
            assert_eq!(
                result.err().unwrap().to_string(),
                format!("{requested:o}/{host:04o}")
            );
            assert_eq!(inherited_mask().unwrap(), host);
        }
    }

    #[test]
    fn refused_isolation_still_creates_files_and_preserves_existing_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let directory = cstr(dir.path().as_os_str()).unwrap();
        if unsafe { libc::removexattr(directory.as_ptr(), c"system.posix_acl_default".as_ptr()) }
            < 0
        {
            assert!(matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ENODATA | libc::ENOTSUP)
            ));
        }
        let prior = dir.path().join("prior");
        File::create(&prior)
            .unwrap()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .unwrap();
        let mut runtime = crate::new_runtime("zsh", dir.path().to_owned(), &[]);
        runtime.environment.refuse_mask_isolation = true;
        let host = inherited_mask().unwrap();
        let mask = host | 0o077;
        let script = format!(
            "umask {mask:o}; print ok > new; umask 777; print ok >> prior; print done > other; umask 0; print ok > wide"
        );
        let (status, _, err) = crate::tests::eval_in(&script, runtime);
        assert_eq!((status.last, err.as_str()), (0, ""));
        assert_eq!(
            dir.path().join("new").metadata().unwrap().mode() & 0o777,
            0o666 & !mask
        );
        assert_eq!(
            dir.path().join("other").metadata().unwrap().mode() & 0o777,
            0
        );
        assert_eq!(prior.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            dir.path().join("wide").metadata().unwrap().mode() & 0o777,
            0o666
        );
        // Exercise the helper even on hosts whose inherited mask is zero.
        let mask = host ^ 0o666;
        let opts = FileOpen {
            write: true,
            exclusive: true,
            ..Default::default()
        };
        let file = open_in_child(&dir.path().join("helper"), &opts, mask).unwrap();
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o666 & !mask);
        assert_eq!(inherited_mask().unwrap(), host);
    }

    #[test]
    fn open_helper_cannot_reopen_an_inherited_descriptor() {
        let file = tempfile::tempfile().unwrap();
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let opts = FileOpen {
            read: true,
            write: true,
            ..Default::default()
        };
        assert!(File::open(&path).is_ok());
        assert_eq!(
            open_in_child(&path, &opts, 0).unwrap_err().raw_os_error(),
            Some(libc::ENOENT)
        );
    }

    #[test]
    fn fallback_launch_sets_umask_before_exec() {
        let host = inherited_mask().unwrap();
        let mask = host ^ 0o077;
        // Observe the real child at the exec boundary without launching a program.
        for ignore in [false, true] {
            let child = spawn_in_child(
                c".",
                &[],
                3,
                Launch::Inherited,
                Some(mask),
                |sig| {
                    if ignore && matches!(sig, libc::SIGINT | libc::SIGQUIT) {
                        // A terminal signal in the fork-to-disposition window
                        // must remain pending until the child installs SIG_IGN.
                        unsafe {
                            libc::signal(sig, libc::SIG_DFL);
                            libc::raise(sig);
                        }
                        Some(true)
                    } else {
                        CHILD_DEFAULT_SIGNALS.contains(&sig).then_some(false)
                    }
                },
                || unsafe {
                    let disposition = libc::signal(libc::SIGINT, libc::SIG_DFL);
                    let quit = libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                    let expected = if ignore { libc::SIG_IGN } else { libc::SIG_DFL };
                    libc::_exit(i32::from(
                        libc::umask(0) != mask || disposition != expected || quit != expected,
                    ));
                },
            )
            .unwrap();
            assert_eq!(child.wait().unwrap(), 0);
        }
        assert_eq!(inherited_mask().unwrap(), host);
    }
}
