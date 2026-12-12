//! Native process boundary. Files, pipes and descriptor duplicates share their
//! kernel offsets. The interpreter never changes the host's cwd or descriptors.
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
#[allow(unsafe_code)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
use windows as os;

pub(crate) use os::Pty;
pub(crate) use os::{Child, pipe, read_event};
pub(crate) use os::{cpu_times, resource_counters};
#[cfg(all(unix, test))]
pub(crate) use unix::SIMULATE_FORK;
#[cfg(target_os = "linux")]
pub(crate) use unix::{get_limit, set_limit};
pub(crate) fn ready(file: &File, timeout: std::time::Duration) -> io::Result<bool> {
    Ok(read_event(file, timeout)?.is_some())
}
pub(crate) enum ReadEvent {
    Data,
    Hangup,
    #[cfg(unix)]
    Error,
}
pub(crate) use os::{check_access, file_access, identity, identity_name};
#[cfg(unix)]
pub(crate) use unix::{
    fork_substitution, release_worker_descriptors, single_threaded, start_monitor, substitution_fd,
};
#[cfg(windows)]
pub(crate) use windows::{ancestor_access, handle_access};
#[cfg(windows)]
pub(crate) use windows::{
    check_history_replacement, create_private_history, private_history, same_history_file,
};
#[cfg(windows)]
pub(crate) use windows::{
    create_cache_dir, create_cache_file, private_acl, private_cache_directory,
};
#[cfg(all(windows, test))]
pub(crate) use windows::{fixture_directory, fixture_directory_acl};
#[cfg(windows)]
pub(crate) use windows::{pty_stdio, receive_fd, system_directory};
#[derive(Clone, Copy)]
pub(crate) enum Launch<'a> {
    Inherited,
    Group,
    Join(u32),
    Pty(&'a Pty),
}
pub(crate) use os::{Foreground, SignalHandlers, TerminalModes, send_signal, set_title};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobState {
    Running,
    #[cfg_attr(windows, allow(dead_code))] // Windows cannot report Unix stops.
    Stopped(i32),
    #[cfg_attr(windows, allow(dead_code))]
    Signaled(i32),
    Done(i32),
}

#[cfg(any(unix, test))]
#[derive(Debug, PartialEq)]
enum ScriptHeader<'a> {
    Shell,
    Interpreter(&'a [u8], Option<&'a [u8]>),
}

#[cfg(any(unix, test))]
fn script_header(bytes: &[u8]) -> Option<ScriptHeader<'_>> {
    if let Some(line) = bytes.strip_prefix(b"#!") {
        let end = line.iter().position(|&b| b == b'\n')?;
        let line = &line[..end];
        let end = line.iter().rposition(|b| !matches!(b, b' ' | b'\t'))? + 1;
        let start = line[..end].iter().position(|&b| b != b' ')?;
        let line = &line[start..end];
        if line.contains(&0) {
            return None;
        }
        let split = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
        return Some(ScriptHeader::Interpreter(
            &line[..split],
            line.get(split + 1..),
        ));
    }
    if let Some(nul) = bytes.iter().position(|&b| b == 0) {
        let end = bytes[..nul].iter().rposition(|&b| b == b'\n')?;
        let complete = &bytes[..end];
        if !complete
            .iter()
            .any(|b| b.is_ascii_lowercase() || matches!(b, b'$' | b'`'))
        {
            return None;
        }
    }
    Some(ScriptHeader::Shell)
}

#[cfg(test)]
#[test]
fn script_fallback_distinguishes_binary_text_and_interpreter_arguments() {
    assert_eq!(
        script_header(b"#!runner -a b\nbody"),
        Some(ScriptHeader::Interpreter(b"runner", Some(b"-a b")))
    );
    assert_eq!(script_header(b"echo done"), Some(ScriptHeader::Shell));
    assert_eq!(
        script_header(b"echo done\n\0data"),
        Some(ScriptHeader::Shell)
    );
    assert_eq!(script_header(b"\x7fELF\0"), None);
    assert_eq!(script_header(b"\x7fELF\n\x01\0"), None);
    assert_eq!(script_header(b"ABC\nlowercase\0"), None);
    assert_eq!(script_header(b"#!truncated"), None);
}

#[cfg(test)]
#[test]
fn shebang_preserves_carriage_returns_tabs_and_argument_spacing() {
    assert_eq!(
        script_header(b"#!/bin/sh\r\n"),
        Some(ScriptHeader::Interpreter(b"/bin/sh\r", None))
    );
    assert_eq!(
        script_header(b"#!  run\tner  -a b \t\n"),
        Some(ScriptHeader::Interpreter(b"run\tner", Some(b" -a b")))
    );
}

impl JobState {
    pub fn exit_status(self) -> Option<i32> {
        match self {
            Self::Done(code) => Some(code),
            Self::Signaled(signal) => Some(128 + signal),
            _ => None,
        }
    }
}

/// Native process ownership and events; a future Liminal Net job can implement
/// the same interface without changing the shell's job spec or wait logic.
pub(crate) trait JobBackend: Send + Sync {
    fn has_substitution_files(&self) -> bool {
        false
    }
    fn pid(&self) -> u32;
    fn last_pid(&self) -> u32 {
        self.pid()
    }
    fn event(&self, block: bool) -> io::Result<Option<JobState>>;
    fn signal(&self, sig: i32) -> io::Result<()>;
    fn stages(&self) -> Vec<JobStage> {
        vec![]
    }
}
#[derive(Clone)]
pub(crate) struct JobStage {
    pub pid: u32,
    pub text: String,
    pub state: JobState,
}
#[cfg(target_os = "linux")]
pub(crate) use unix::inherited_mask;
#[cfg(target_os = "linux")]
pub(crate) use unix::locale_info;

pub(crate) fn local_date(start: u64) -> Option<(i32, i32, i32, i32, i32)> {
    let t = calendar_time(start, false)?;
    Some((
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
    ))
}
#[allow(unsafe_code)]
pub(crate) fn calendar_time(start: u64, utc: bool) -> Option<libc::tm> {
    let stamp: libc::time_t = start.try_into().ok()?;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: each reentrant CRT function initializes local on success. The timestamp
    // and destination remain valid for the duration of the call.
    unsafe {
        #[cfg(unix)]
        if (if utc {
            libc::gmtime_r(&stamp, local.as_mut_ptr())
        } else {
            libc::localtime_r(&stamp, local.as_mut_ptr())
        })
        .is_null()
        {
            return None;
        }
        #[cfg(windows)]
        if (if utc {
            libc::gmtime_s(local.as_mut_ptr(), &stamp)
        } else {
            libc::localtime_s(local.as_mut_ptr(), &stamp)
        }) != 0
        {
            return None;
        }
        Some(local.assume_init())
    }
}
/// Format one validated CRT conversion. Unknown conversions can invoke the
/// invalid-parameter handler on Windows, so only pass the supported letters.
#[allow(unsafe_code)]
pub(crate) fn calendar_field(tm: &libc::tm, conversion: char) -> Option<String> {
    if !conversion.is_ascii_alphabetic() {
        return None;
    }
    #[cfg(windows)]
    if !"aAbBcdHIjmMpSUwWxXyYzZ".contains(conversion) {
        return None;
    }
    unsafe extern "C" {
        fn strftime(
            out: *mut libc::c_char,
            size: usize,
            format: *const libc::c_char,
            time: *const libc::tm,
        ) -> usize;
    }
    let format = [b'%', conversion as u8, 0];
    let mut buf = [0u8; 512];
    // SAFETY: tm comes from the CRT, format is NUL-terminated, and the
    // supplied capacity exactly describes the writable buffer.
    let len = unsafe {
        strftime(
            buf.as_mut_ptr().cast(),
            buf.len(),
            format.as_ptr().cast(),
            tm,
        )
    };
    (len > 0).then(|| String::from_utf8_lossy(&buf[..len]).into_owned())
}

pub(crate) type Descriptors = BTreeMap<i32, Option<Arc<File>>>;

#[derive(Default)]
pub(crate) struct FileOpen {
    pub read: bool,
    pub write: bool,
    pub append: bool,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub mode: Option<u32>,
}

impl FileOpen {
    pub fn open(&self, path: &Path, environment: &Environment) -> io::Result<File> {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(self.read)
            .write(self.write)
            .append(self.append)
            .create(self.create)
            .create_new(self.exclusive)
            .truncate(self.truncate);
        #[cfg(unix)]
        if let Some(mode) = self.mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        #[cfg(target_os = "linux")]
        if self.create || self.exclusive {
            return environment.with_creation_mask(|fallback| match fallback {
                Some(mask) => unix::masked_open(path, self, &mut opts, mask),
                None => opts.open(path),
            });
        }
        let _ = environment;
        opts.open(path)
    }
}

#[cfg(test)]
type WorkerProbe = dyn Fn(&[&OsStr], &Path, &Descriptors, &Environment, Launch<'_>) -> io::Result<Child>
    + Send
    + Sync;

// Subshells and upstream pipeline stages inherit a snapshot. Writes are local
// to that shell until it passes the environment block to an external child.
#[derive(Clone, Default)]
pub(crate) struct Environment {
    #[cfg(test)]
    pub(crate) substitution_tty: Option<bool>,
    #[cfg(test)]
    pub(crate) worker_probe: Option<Arc<WorkerProbe>>,
    #[cfg(windows)]
    pub(crate) launch_slot: Option<Arc<std::sync::OnceLock<Child>>>,
    pub clear_for_exec: bool,
    pub use_default_path: bool,
    pub preferred_command: Option<PathBuf>,
    #[cfg(unix)]
    pub replace_process: bool,
    values: Arc<BTreeMap<OsString, (OsString, OsString)>>,
    #[cfg(unix)]
    pub ignore_interrupt: bool,
    #[cfg(unix)]
    pub ignore_quit: bool,
    #[cfg(unix)]
    pub substitution_dispositions: BTreeMap<i32, bool>,
    #[cfg(target_os = "linux")]
    pub creation_mask: Option<u32>,
    #[cfg(all(test, target_os = "linux"))]
    refuse_mask_isolation: bool,
    #[cfg(all(test, target_os = "linux"))]
    probe_spawn_mask: Option<fn(Option<u32>) -> io::Error>,
    #[cfg(target_os = "linux")]
    pub limits: BTreeMap<u32, [u64; 2]>,
    #[cfg(target_os = "linux")]
    pub limit_worker: Option<PathBuf>,
}
impl Environment {
    #[cfg(windows)]
    pub(crate) fn path_extensions(&self) -> impl Iterator<Item = &str> {
        self.get("PATHEXT")
            .and_then(OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD")
            .split(';')
            .map(|ext| ext.trim_end_matches(' '))
            .filter(|ext| !ext.is_empty())
    }

    #[cfg(windows)]
    pub(crate) fn same_values(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.values, &other.values) || self.values == other.values
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.values().filter_map(|(name, _)| name.to_str())
    }
    pub fn inherited() -> Self {
        Self {
            #[cfg(test)]
            worker_probe: None,
            #[cfg(test)]
            substitution_tty: None,
            #[cfg(windows)]
            launch_slot: None,
            clear_for_exec: false,
            use_default_path: false,
            preferred_command: None,
            #[cfg(unix)]
            replace_process: false,
            values: Arc::new(Self::imported(env::vars_os())),
            #[cfg(unix)]
            ignore_interrupt: false,
            #[cfg(unix)]
            ignore_quit: false,
            #[cfg(unix)]
            substitution_dispositions: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            creation_mask: None,
            #[cfg(all(test, target_os = "linux"))]
            refuse_mask_isolation: false,
            #[cfg(all(test, target_os = "linux"))]
            probe_spawn_mask: None,
            #[cfg(target_os = "linux")]
            limits: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            limit_worker: None,
        }
    }
    #[cfg(target_os = "linux")]
    fn with_creation_mask<T: Send>(
        &self,
        operation: impl FnOnce(Option<u32>) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        if let Some(mask) = self.creation_mask {
            return unix::with_creation_mask(
                mask,
                || {
                    #[cfg(test)]
                    if self.refuse_mask_isolation {
                        return Err(io::Error::from_raw_os_error(libc::EPERM));
                    }
                    unix::isolate_fs()
                },
                operation,
            );
        }
        operation(None)
    }
    /// Windows keeps a variable's spelling, and shells started from
    /// PowerShell or Explorer see `Path`. zsh's PATH (tied to `path`) must
    /// still be the parameter `PATH`, so its name is canonical here.
    fn imported(
        vars: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> BTreeMap<OsString, (OsString, OsString)> {
        vars.into_iter()
            .map(|(name, value)| {
                let key = Self::key(&name);
                #[cfg(windows)]
                let name = if key == "PATH" { key.clone() } else { name };
                (key, (name, value))
            })
            .collect()
    }
    fn key(name: &OsStr) -> OsString {
        #[cfg(windows)]
        {
            name.to_ascii_uppercase()
        }
        #[cfg(unix)]
        {
            name.into()
        }
    }
    pub fn get(&self, name: &str) -> Option<&OsStr> {
        #[cfg(windows)]
        let owned = Self::key(OsStr::new(name));
        #[cfg(windows)]
        let key: &OsStr = owned.as_ref();
        #[cfg(unix)]
        let key = OsStr::new(name);
        self.values.get(key).map(|(_, v)| v.as_os_str())
    }
    pub(crate) fn search_path(&self) -> impl Iterator<Item = PathBuf> {
        self.get("PATH")
            .filter(|value| !value.is_empty())
            .into_iter()
            .flat_map(env::split_paths)
    }
    pub fn set(&mut self, name: &str, value: &OsStr) {
        let key = Self::key(OsStr::new(name));
        Arc::make_mut(&mut self.values).insert(key, (name.into(), value.into()));
    }
    pub fn remove(&mut self, name: &str) {
        let key = Self::key(OsStr::new(name));
        if self.values.contains_key(&key) {
            Arc::make_mut(&mut self.values).remove(&key);
        }
    }
    // ARGV0 changes the child's first argument without changing lookup.
    // zsh consumes it before the child sees the exported environment.
    fn child_command<'a>(&'a self, name: &'a OsStr) -> (&'a OsStr, Self) {
        let mut child = self.clone();
        if self.clear_for_exec {
            child.values = Default::default();
        } else {
            child.remove("ARGV0");
        }
        (self.get("ARGV0").unwrap_or(name), child)
    }
    fn entries(&self) -> impl Iterator<Item = OsString> + '_ {
        self.values.values().map(|(k, v)| {
            let mut entry = k.clone();
            entry.push("=");
            entry.push(v);
            entry
        })
    }
}

#[cfg(all(test, windows))]
#[test]
fn windows_environment_uses_one_binding_for_case_variants() {
    let mut parent = Environment::default();
    parent.set("Path", OsStr::new("old"));
    let mut child = parent.clone();
    child.set("PATH", OsStr::new("new"));
    assert_eq!(child.get("path"), Some(OsStr::new("new")));
    assert_eq!(
        child.entries().collect::<Vec<_>>(),
        [OsString::from("PATH=new")]
    );
    child.remove("pAtH");
    assert!(child.get("PATH").is_none());
    assert_eq!(parent.get("PATH"), Some(OsStr::new("old")));
}

#[cfg(test)]
#[test]
fn argv0_is_consumed_only_in_the_child() {
    let mut env = Environment::default();
    let exe = OsStr::new("zeta");
    assert_eq!(env.child_command(exe).0, exe);
    env.set("ARGV0", OsStr::new("sh"));
    let (argzero, child) = env.child_command(exe);
    assert_eq!(argzero, "sh");
    assert_eq!(child.get("ARGV0"), None);
    assert_eq!(env.get("ARGV0"), Some(OsStr::new("sh")));
    env.set("PATH", OsStr::new("lookup-directory"));
    env.clear_for_exec = true;
    let (zero, child) = env.child_command(exe);
    assert_eq!(zero, "sh");
    assert_eq!(child.entries().count(), 0);
    assert_eq!(env.search_path().count(), 1);
}

// Unix wait status exposes eight exit bits. A Windows process returns a DWORD.
pub(crate) fn process_status(code: i32) -> i32 {
    if cfg!(windows) {
        code
    } else {
        i32::from(code as u8)
    }
}

pub(crate) fn inherited() -> io::Result<Descriptors> {
    os::inherited()
}

pub(crate) fn directory(path: &Path) -> io::Result<PathBuf> {
    // zsh cd is logical by default. Preserve the spelling of symlinks and
    // remove dot components before passing the absolute cwd to a child.
    // canonicalize() would expose verbatim Windows paths to cmd.exe.
    let mut cwd = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !cwd.metadata()?.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                cwd.pop();
            }
            _ => cwd.push(part),
        }
    }
    if !cwd.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    #[cfg(unix)]
    unix::check_execute(&cwd)?;
    Ok(cwd)
}

pub(crate) fn file(fds: &Descriptors, fd: i32) -> io::Result<&File> {
    fds.get(&fd)
        .and_then(Option::as_deref)
        .ok_or_else(|| io::Error::other(format!("bad file descriptor: {fd}")))
}

/// Launch an interactive executable using the same PTY backend as zpty.
#[cfg(feature = "pty-driver")]
pub fn drive_pty<T>(
    exe: &OsStr,
    cwd: &Path,
    variables: &[(&str, Option<&OsStr>)],
    drive: impl FnOnce(File, &mut File) -> io::Result<T>,
) -> io::Result<T> {
    let (console, reader, mut writer) = Pty::open_sized(true, 120, 30)?;
    let mut environment = Environment::inherited();
    for &(key, value) in variables {
        if let Some(v) = value {
            environment.set(key, v);
        } else {
            environment.remove(key);
        }
    }
    let child = spawn(
        exe,
        &[OsStr::new("-i")],
        cwd,
        &Descriptors::new(),
        &environment,
        Launch::Pty(&console),
    )?;
    let result = drive(reader, &mut writer);
    finish_driver(&child, writer, result, std::time::Duration::from_secs(5))
}

#[cfg(feature = "pty-driver")]
fn finish_driver<T>(
    child: &dyn JobBackend,
    mut input: impl io::Write,
    result: io::Result<T>,
    timeout: std::time::Duration,
) -> io::Result<T> {
    if result.is_err() {
        // The benchmark may have failed in the middle of an edit. Cancel the
        // partial line before asking the interactive shell to exit.
        let _ = input.write_all(b"\x03exit 1\r");
    }
    drop(input);
    let deadline = std::time::Instant::now() + timeout;
    let mut late = false;
    loop {
        if let Some(status) = child.event(false)?.and_then(JobState::exit_status) {
            return result.and_then(|value| {
                if late {
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "shell exit was delayed",
                    ))
                } else if status == 0 {
                    Ok(value)
                } else {
                    Err(io::Error::other(format!(
                        "shell exited with status {status}"
                    )))
                }
            });
        }
        if !late && std::time::Instant::now() >= deadline {
            // Retain ownership and let the reader drain until the shell and
            // its children have acknowledged exit, even after the deadline.
            late = true;
            eprintln!("PTY shutdown timed out, waiting for PID {}", child.pid());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(test, feature = "pty-driver"))]
#[test]
fn pty_driver_closes_input_and_waits_for_a_delayed_exit_without_force() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct Delayed {
        closed: AtomicBool,
        requested: AtomicBool,
        events: AtomicUsize,
    }
    struct Input<'a>(&'a Delayed);
    impl io::Write for Input<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            assert_eq!(bytes, b"\x03exit 1\r");
            self.0.requested.store(true, Ordering::SeqCst);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Drop for Input<'_> {
        fn drop(&mut self) {
            self.0.closed.store(true, Ordering::SeqCst);
        }
    }
    impl JobBackend for Delayed {
        fn pid(&self) -> u32 {
            1
        }
        fn signal(&self, _: i32) -> io::Result<()> {
            panic!("unexpected termination")
        }
        fn event(&self, _: bool) -> io::Result<Option<JobState>> {
            assert!(self.closed.load(Ordering::SeqCst));
            Ok((self.events.fetch_add(1, Ordering::SeqCst) == 1).then_some(JobState::Done(0)))
        }
    }
    for (result, expected) in [
        (Ok(()), io::ErrorKind::TimedOut),
        (
            Err(io::Error::other("driver failure")),
            io::ErrorKind::Other,
        ),
    ] {
        let job = Delayed {
            closed: false.into(),
            requested: false.into(),
            events: 0.into(),
        };
        let failed = result.is_err();
        let error =
            finish_driver(&job, Input(&job), result, std::time::Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), expected);
        assert_eq!(job.requested.load(Ordering::SeqCst), failed);
        assert_eq!(job.events.load(Ordering::SeqCst), 2);
    }
}

pub(crate) fn spawn(
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
    environment: &Environment,
    launch: Launch<'_>,
) -> io::Result<Child> {
    #[cfg(test)]
    if let Some(probe) = &environment.worker_probe {
        return probe(args, cwd, fds, environment, launch);
    }
    if name.is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let (argzero, child_environment) = environment.child_command(name);
    let mut denied = None;
    // Keep argv[0] and the normal permission/error fallback when trying the
    // hashed location. Defer allocating PATH/PATHEXT candidates until needed.
    let preferred = environment.preferred_command.as_ref();
    let fallback = std::iter::once_with(|| paths(name, cwd, environment))
        .flatten()
        .filter(|p| Some(p) != preferred);
    for candidate in preferred.cloned().into_iter().chain(fallback) {
        match candidate.metadata() {
            Ok(meta) if !meta.is_file() => {
                denied = Some(io::ErrorKind::PermissionDenied.into());
                continue;
            }
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.kind() == io::ErrorKind::NotADirectory =>
            {
                continue;
            }
            Err(e) => {
                denied = Some(e);
                continue;
            }
            Ok(_) => {}
        }
        #[cfg(unix)]
        if environment.replace_process && !executable(&candidate, environment) {
            denied = Some(io::ErrorKind::PermissionDenied.into());
            continue;
        }
        #[cfg(target_os = "linux")]
        if !environment.limits.is_empty() {
            if !executable(&candidate, environment) {
                denied = Some(io::ErrorKind::PermissionDenied.into());
                continue;
            }
            let worker = environment
                .limit_worker
                .as_ref()
                .ok_or_else(|| io::Error::other("resource limits require a zeta worker"))?;
            let limits = environment
                .limits
                .iter()
                .map(|(id, [soft, hard])| format!("{id},{soft},{hard}"))
                .collect::<Vec<_>>()
                .join(";");
            let mut wrapped = vec![
                OsStr::new("--zeta-limited-exec"),
                OsStr::new(&limits),
                candidate.as_os_str(),
                argzero,
            ];
            wrapped.extend_from_slice(args);
            return os::spawn(
                worker,
                worker.as_os_str(),
                &wrapped,
                cwd,
                fds,
                &child_environment,
                environment,
                launch,
            );
        }
        match os::spawn(
            &candidate,
            argzero,
            args,
            cwd,
            fds,
            &child_environment,
            #[cfg(unix)]
            environment,
            launch,
        ) {
            Ok(child) => return Ok(child),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => denied = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(denied.unwrap_or_else(|| io::ErrorKind::NotFound.into()))
}

fn command_directories(name: &OsStr, cwd: &Path, environment: &Environment) -> Vec<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1
        || name.as_encoded_bytes().contains(&b'/')
        || cfg!(windows) && name.as_encoded_bytes().contains(&b'\\')
    {
        vec![cwd.to_owned()]
    } else {
        if environment.use_default_path {
            // The Unix utility path is independent of the shell's PATH. On
            // Windows use the executable search path inherited by the host.
            #[cfg(unix)]
            let default = OsString::from("/bin:/usr/bin");
            #[cfg(windows)]
            let default = env::var_os("PATH").unwrap_or_default();
            env::split_paths(&default)
                .filter(|dir| dir.is_absolute())
                .collect()
        } else {
            environment.search_path().map(|dir| cwd.join(dir)).collect()
        }
    }
}

pub fn paths(name: &OsStr, cwd: &Path, environment: &Environment) -> Vec<PathBuf> {
    command_directories(name, cwd, environment)
        .into_iter()
        .flat_map(|dir| os::candidates(dir.join(name), environment))
        .collect()
}

#[cfg(test)]
#[test]
fn bare_commands_require_a_search_path() {
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path();
    let name = OsStr::new("tool");
    let mut env = Environment::default();
    let filename = if cfg!(windows) { "tool.EXE" } else { "tool" };
    assert!(paths(name, cwd, &env).is_empty());
    env.set("PATH", OsStr::new(""));
    assert!(paths(name, cwd, &env).is_empty());
    assert!(paths(OsStr::new("./tool"), cwd, &env).contains(&cwd.join(filename)));
    let bin = cwd.join("bin");
    env.set("PATH", bin.as_os_str());
    assert!(
        paths(name, cwd, &env)
            .iter()
            .all(|p| p.parent() == Some(bin.as_path()))
    );
    assert!(paths(name, cwd, &env).contains(&bin.join(filename)));
    env.set("PATH", OsStr::new("."));
    assert!(paths(name, cwd, &env).contains(&cwd.join(filename)));
}

#[cfg(test)]
thread_local! { pub(crate) static PATH_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

pub(crate) fn probe_directory(dir: &Path, name: &OsStr, env: &Environment) -> Option<PathBuf> {
    #[cfg(test)]
    PATH_PROBES.set(PATH_PROBES.get() + 1);
    #[cfg(windows)]
    {
        windows::probe_directory(dir, name, env)
    }
    #[cfg(unix)]
    {
        let path = dir.join(name);
        (path.is_file() && executable(&path, env)).then_some(path)
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) use os::DirectoryWatch;
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) struct DirectoryWatch;
#[cfg(not(any(windows, target_os = "linux")))]
impl DirectoryWatch {
    pub(crate) fn listing(_: &Path) -> Option<(Arc<Self>, std::fs::ReadDir)> {
        None
    }
    pub(crate) fn changed(&self) -> bool {
        true
    }
}

pub(crate) fn hash_executable(name: &OsStr, env: &Environment) -> Option<PathBuf> {
    env.search_path()
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| os::candidates(dir.join(name), env))
        .find(|path| path.is_file() && executable(path, env))
}

pub(crate) fn find_executable(
    name: &OsStr,
    cwd: &Path,
    environment: &Environment,
) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows::find_executable(name, cwd, environment)
    }
    #[cfg(unix)]
    {
        if !environment.use_default_path && Path::new(name).file_name() == Some(name) {
            return environment
                .search_path()
                .map(|dir| cwd.join(dir).join(name))
                .find(|path| path.is_file() && executable(path, environment));
        }
        paths(name, cwd, environment)
            .into_iter()
            .find(|p| p.is_file() && executable(p, environment))
    }
}

pub fn executable(path: &Path, _environment: &Environment) -> bool {
    #[cfg(unix)]
    {
        unix::check_execute(path).is_ok()
    }
    #[cfg(windows)]
    {
        path.is_dir()
            || path.is_file()
                && path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
                    _environment
                        .path_extensions()
                        .any(|item| ext.eq_ignore_ascii_case(item.trim_start_matches('.')))
                })
    }
}

pub fn user_home(name: &[u8]) -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        unix::user_home(name)
    }
    #[cfg(windows)]
    {
        let user = env::var_os("USERNAME")?;
        user.as_encoded_bytes()
            .eq_ignore_ascii_case(name)
            .then(|| env::var_os("USERPROFILE"))
            .flatten()
            .map(|s| s.as_encoded_bytes().to_vec())
    }
}

pub fn physical_directory(path: &Path) -> io::Result<PathBuf> {
    directory(&physical_path(path)?)
}
pub(crate) fn physical_path(path: &Path) -> io::Result<PathBuf> {
    let path = path.canonicalize()?;
    #[cfg(windows)]
    let path = if let Some(s) = path.to_str() {
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{unc}"))
        } else {
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s))
        }
    } else {
        path
    };
    Ok(path)
}

#[cfg(all(test, windows))]
#[test]
fn inherited_path_takes_its_canonical_name_whatever_the_spelling() {
    let values = Environment::imported([
        (OsString::from("Path"), OsString::from(r"C:\bin")),
        (OsString::from("Temp"), OsString::from(r"C:\tmp")),
    ]);
    assert_eq!(
        values[OsStr::new("PATH")],
        (OsString::from("PATH"), OsString::from(r"C:\bin"))
    );
    // Other names keep their spelling; only zsh's tied PATH is canonical.
    assert_eq!(values[OsStr::new("TEMP")].0, OsString::from("Temp"));
}
