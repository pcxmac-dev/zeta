// Job selection, events and printing follow Src/jobs.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;
use platform::{Foreground, JobBackend, JobState};
use std::{
    ffi::OsStr,
    io::{Read, Seek},
    path::Path,
    sync::Mutex,
    time::Duration,
};
mod pipeline;
#[cfg(windows)]
mod standby;
#[cfg(windows)]
pub(super) use standby::{LaunchingSubstitution, Standby};

const ASYNC_SUBSTITUTION: u8 = 5;
#[cfg(windows)]
const STANDBY: u8 = 4;
const ASYNC_STANDBY: u8 = 6;
const MONITORED_SUBSTITUTION: u8 = 7;
const MAX_PACKET: u64 = 128 << 20;

fn send_packet(mut stream: impl Write, data: &[u8]) -> io::Result<()> {
    if data.len() as u64 > MAX_PACKET {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    stream.write_all(&(data.len() as u32).to_le_bytes())?;
    stream.write_all(data)
}

fn receive_packet(mut stream: impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as u64;
    if length > MAX_PACKET {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // A failed writer must never cause a partial command to be evaluated.
    let bytes = zeta_lex::read_bounded(stream, length)?;
    if bytes.len() as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

struct WorkerState {
    ignored: Vec<String>,
    shell_pid: u32,
    last_pid: u32,
    last: i32,
    subshell_level: u32,
    options: builtins::ShellOptions,
    automatic_fpath: Arc<HashSet<PathBuf>>,
    history: history::History,
    eval_context: Vec<String>,
    invocation_name: Vec<u8>,
    argzero: Vec<u8>,
    positional: Vec<Vec<u8>>,
    variables: params::Variables,
    functions: functions::Functions,
    aliases: SharedMap<Vec<u8>, Vec<u8>>,
    global_aliases: SharedMap<Vec<u8>, Vec<u8>>,
    named_dirs: SharedMap<Vec<u8>, Vec<u8>>,
}
struct WorkerLaunch {
    state: WorkerState,
    cwd: PathBuf,
    exe: PathBuf,
    env: platform::Environment,
    mode: u8,
}

impl WorkerLaunch {
    fn capture(sh: &Shell<'_>, substitution: bool) -> Result<Self> {
        let async_substitution = substitution && !sh.options.contains("monitor");
        let state = WorkerState::capture(sh, substitution);
        #[allow(unused_mut)]
        let mut env = sh.child_environment();
        #[cfg(unix)]
        if substitution {
            env.substitution_dispositions = substitution_dispositions(sh);
            env.ignore_interrupt =
                async_substitution || state.ignored.iter().any(|sig| sig == "INT");
            env.ignore_quit = async_substitution || state.ignored.iter().any(|sig| sig == "QUIT");
        }
        Ok(Self {
            state,
            cwd: sh.cwd.clone(),
            exe: sh
                .worker
                .clone()
                .ok_or_else(|| Fault::error("no zeta worker executable configured"))?,
            env,
            mode: if async_substitution {
                ASYNC_SUBSTITUTION
            } else if substitution {
                MONITORED_SUBSTITUTION
            } else {
                0
            },
        })
    }

    fn spawn(
        self,
        source: &[u8],
        mut child_fds: Descriptors,
        launch: platform::Launch<'_>,
        pipeline_result: Option<&Arc<std::fs::File>>,
    ) -> Result<platform::Child> {
        let async_substitution = self.mode == ASYNC_SUBSTITUTION;
        let mut file = Vec::new();
        if let Some(result) = pipeline_result {
            let fd = (10..).find(|i| !child_fds.contains_key(i)).unwrap();
            child_fds.insert(fd, Some(result.clone()));
            file.write_all(&[3])?;
            file.write_all(&fd.to_le_bytes())?;
        } else {
            file.write_all(&[match launch {
                platform::Launch::Pty(pty) => 1 + u8::from(pty.echo()),
                _ => self.mode,
            }])?;
            if matches!(self.mode, ASYNC_SUBSTITUTION | MONITORED_SUBSTITUTION) {
                for fd in 0..3 {
                    child_fds.entry(fd).or_insert(None);
                }
                let open: Vec<_> = child_fds
                    .iter()
                    .filter_map(|(&fd, file)| file.as_ref().map(|_| fd))
                    .collect();
                file.write_all(
                    &u32::try_from(open.len())
                        .map_err(io::Error::other)?
                        .to_le_bytes(),
                )?;
                for fd in open {
                    file.write_all(&fd.to_le_bytes())?;
                }
            }
            #[cfg(windows)]
            if let platform::Launch::Pty(pty) = launch {
                let fd = (10..).find(|i| !child_fds.contains_key(i)).unwrap();
                child_fds.insert(fd, Some(pty.stop_reader.clone()));
                file.write_all(&fd.to_le_bytes())?;
            }
        }
        self.state.write(&mut file, async_substitution)?;
        file.write_all(source)?;
        if file.len() as u64 > MAX_PACKET {
            return Err(Fault::error("worker state too large"));
        }
        spawn_with_packet(file, move |input| {
            let fd = (10..).find(|i| !child_fds.contains_key(i)).unwrap();
            child_fds.insert(fd, Some(Arc::new(input)));
            let num = fd.to_string();
            key_span!(Worker);
            Ok(platform::spawn(
                self.exe.as_os_str(),
                &[OsStr::new("--zeta-worker"), OsStr::new(&num)],
                &self.cwd,
                &child_fds,
                &self.env,
                launch,
            )?)
            // child_fds drops here: the parent's read end closes, so a child
            // that exits unread ends the sender with a broken pipe.
        })
    }
}

/// Starts a reader of `packet` and returns only once the whole packet is in
/// the pipe. The reader can run synchronously during launch, so a thread
/// writes while `spawn` runs (a packet may exceed the pipe's capacity); it is
/// joined before returning, because a launching shell that exits right after
/// `&` would otherwise end the thread mid-packet and the worker would read a
/// truncated state ("failed to fill whole buffer").
fn spawn_with_packet<T>(
    packet: Vec<u8>,
    spawn: impl FnOnce(std::fs::File) -> Result<T>,
) -> Result<T> {
    let (input, output) = platform::pipe()?;
    let sender = thread::Builder::new()
        .name("zeta-worker-input".into())
        .spawn(move || send_packet(output, &packet))?;
    let spawned = spawn(input);
    let sent = sender
        .join()
        .map_err(|_| Fault::error("worker input thread panicked"))?;
    let child = spawned?;
    match sent {
        // The child exited before reading; its status reports that.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(child),
        sent => {
            sent?;
            Ok(child)
        }
    }
}

// zsh entersubsh resets list traps through SIGCOUNT. POSIXTRAPS preserves
// explicit ignores, and the shell-only ZERR and DEBUG lie above SIGCOUNT.
fn substitution_trap(name: &str, body: &[u8], posix: bool) -> bool {
    matches!(name, "ZERR" | "DEBUG") || posix && body.is_empty()
}

#[cfg(unix)]
fn substitution_dispositions(sh: &Shell<'_>) -> BTreeMap<i32, bool> {
    let mut dispositions: BTreeMap<_, _> = sh
        .environment
        .substitution_dispositions
        .keys()
        .map(|&sig| (sig, false))
        .collect();
    // Make an untrapped monitored producer interruptible even if the parent
    // shell setup ignored QUIT. Async terminal ignores are applied separately.
    dispositions.insert(libc::SIGINT, false);
    dispositions.insert(libc::SIGQUIT, false);
    for (name, body) in sh.traps.iter() {
        // zsh keeps its own CHLD and WINCH handlers even for an empty action.
        if !matches!(name.as_str(), "EXIT" | "CHLD" | "WINCH")
            && let Some(sig) = signals::NAMES.iter().position(|&s| s == name.as_str())
        {
            dispositions.insert(
                sig as i32,
                body.is_empty() && sh.options.contains("posixtraps"),
            );
        }
    }
    dispositions
}

fn worker_ignores<'s>(sh: &'s Shell<'_>, substitution: bool) -> impl Iterator<Item = &'s String> {
    let posix = sh.options.contains("posixtraps");
    sh.traps
        .iter()
        .filter(move |(name, body)| {
            body.is_empty()
                && if substitution {
                    substitution_trap(name, body, posix)
                } else {
                    matches!(name.as_str(), "INT" | "QUIT")
                }
        })
        .map(|(name, _)| name)
}

impl WorkerState {
    fn capture(sh: &Shell<'_>, substitution: bool) -> Self {
        Self {
            ignored: worker_ignores(sh, substitution).cloned().collect(),
            shell_pid: sh.shell_pid,
            last_pid: sh.last_pid,
            last: sh.last,
            subshell_level: sh.subshell_level,
            options: sh.options,
            automatic_fpath: sh.automatic_fpath.clone(),
            history: sh.history.clone(),
            eval_context: sh.eval_context.clone(),
            invocation_name: sh.invocation_name.clone(),
            argzero: sh.argzero.clone(),
            positional: sh.positional.clone(),
            variables: sh.variables.clone(),
            functions: sh.functions.clone(),
            aliases: sh.aliases.clone(),
            global_aliases: sh.global_aliases.clone(),
            named_dirs: sh.named_dirs.clone(),
        }
    }
    fn source(
        &self,
        async_signals: bool,
        definitions: &mut Vec<u8>,
        associations: &mut Vec<u8>,
    ) -> Result<Vec<u8>> {
        key_span!(Worker);
        let mut src = vec![];
        for name in &self.ignored {
            src.extend(b"trap '' ");
            src.extend(name.as_bytes());
            src.push(b'\n');
        }
        for (name, dir) in self.named_dirs.iter() {
            src.extend(b"hash -d -- ");
            literal(&mut src, &[name.as_slice(), b"=", dir.as_slice()].concat());
            src.push(b'\n');
        }
        for (name, p) in self.variables.iter() {
            if !params::identifier(name) {
                continue;
            }
            if let Data::Association(entries) = &p.data
                && p == &(Parameter {
                    data: p.data.clone(),
                    ..Default::default()
                })
            {
                // Plain association values are already expanded bytes. In particular
                // compinit can register thousands of pairs that need no shell parser.
                write_field(associations, name.as_bytes())?;
                let count = u32::try_from(entries.len())
                    .map_err(|_| Fault::error("worker association too large"))?;
                associations.extend(count.to_le_bytes());
                for (key, value) in entries.iter() {
                    write_field(associations, key)?;
                    write_field(associations, value)?;
                }
                continue;
            }
            src.extend(p.declaration(name, false, "typeset", None));
            src.push(b'\n');
        }
        for (name, func) in self.functions.iter() {
            if name == b"TRAPEXIT"
                || async_signals && matches!(name.as_slice(), b"TRAPINT" | b"TRAPQUIT")
                || write_worker_function(definitions, name, func)?
            {
                continue;
            }
            let start = src.len();
            match &func.kind {
                functions::FunctionKind::Defined(def) => {
                    // Parse this definition with the options in effect when it was read.
                    let mut options = Vec::new();
                    for (name, enabled) in [
                        ("rcquotes", def.parse_options.rc_quotes),
                        ("cshjunkieloops", def.parse_options.csh_junkie_loops),
                        ("cshjunkiequotes", def.parse_options.csh_junkie_quotes),
                        ("ignorebraces", def.parse_options.ignore_braces),
                        ("ignoreclosebraces", def.parse_options.ignore_close_braces),
                    ] {
                        if enabled {
                            options.push(name);
                        }
                    }
                    let flags = options.join(" ");
                    if !flags.is_empty() {
                        src.extend(format!("setopt {flags}\n").bytes());
                    }
                    src.extend(b"eval ");
                    literal(&mut src, &def.definition);
                    if !flags.is_empty() {
                        src.extend(format!("\nunsetopt {flags}").bytes());
                    }
                }
                functions::FunctionKind::Body { source, .. } => {
                    literal(&mut src, name);
                    src.extend(b"() {\n");
                    src.extend_from_slice(source);
                    src.extend(b"\n}");
                }
                functions::FunctionKind::Pending { .. } => unreachable!("encoded above"),
            }
            if let Some(spec) = &func.sticky {
                let definition = src.split_off(start);
                src.extend(b"emulate ");
                if spec.reset {
                    src.extend(b"-R ");
                }
                src.extend(spec.mode.bytes());
                for (key, on) in &spec.overrides {
                    src.extend(if *on { b" -o " } else { b" +o " });
                    src.extend(key.bytes());
                }
                src.extend(b" -c ");
                literal(&mut src, &definition);
            }
            src.push(b'\n');
            if func.trace.local || func.trace.nested {
                src.extend(b"functions -");
                if func.trace.local {
                    src.push(b'T');
                }
                if func.trace.nested {
                    src.push(b't');
                }
                src.extend(b" -- ");
                literal(&mut src, name);
                src.push(b'\n');
            }
        }
        src.extend(b"set --");
        for value in &self.positional {
            src.push(b' ');
            literal(&mut src, value);
        }
        src.push(b'\n');
        for (key, val) in self.aliases.iter().chain(self.global_aliases.iter()) {
            src.extend(if self.global_aliases.contains_key(key) {
                b"alias -g ".as_slice()
            } else {
                b"alias "
            });
            literal(&mut src, &[key.as_slice(), b"=", val].concat());
            src.push(b'\n');
        }
        Ok(src)
    }
    fn write(&self, file: &mut impl Write, async_signals: bool) -> Result<()> {
        for n in [
            self.shell_pid,
            self.last_pid,
            self.last as u32,
            self.subshell_level + 1,
        ] {
            file.write_all(&n.to_le_bytes())?;
        }
        let options = self
            .options
            .iter()
            .map(str::as_bytes)
            .filter(|s| !matches!(*s, b"interactive" | b"monitor" | b"zle"))
            .collect::<Vec<_>>()
            .join(&0);
        let automatic_fpath = env::join_paths(self.automatic_fpath.iter())
            .map_err(|e| Fault::error(e.to_string()))?;
        let history = self.history.encode_entries()?;
        let mut definitions = Vec::new();
        let mut associations = Vec::new();
        let prelude = self.source(async_signals, &mut definitions, &mut associations)?;
        for field in [
            &self.eval_context.join(":").into_bytes(),
            &self.invocation_name,
            &self.argzero,
            &options,
            automatic_fpath.as_encoded_bytes(),
            &history,
            &definitions,
            &associations,
            &prelude,
        ] {
            let length =
                u32::try_from(field.len()).map_err(|_| Fault::error("worker state too large"))?;
            file.write_all(&length.to_le_bytes())?;
            file.write_all(field)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod worker_associations {
    use super::*;

    #[test]
    fn worker_launch_returns_only_after_its_packet_is_in_the_pipe() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let packet = vec![7u8; 1 << 20];
        let started = Arc::new(AtomicBool::new(false));
        let flag = started.clone();
        let reader = spawn_with_packet(packet.clone(), move |input| {
            Ok(thread::spawn(move || {
                thread::sleep(std::time::Duration::from_millis(50));
                flag.store(true, Ordering::SeqCst);
                receive_packet(&input)
            }))
        })
        .unwrap();
        // A detached sender would let the launch return before the reader
        // drained anything; a 1 MiB packet cannot fit in the pipe unread.
        assert!(started.load(Ordering::SeqCst));
        assert_eq!(reader.join().unwrap().unwrap(), packet);
    }

    #[test]
    fn worker_state_uses_a_pipe_and_rejects_incomplete_commands() {
        let mut packet = vec![];
        send_packet(&mut packet, b"example").unwrap();
        packet.pop();
        assert_eq!(
            receive_packet(packet.as_slice()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let dir = tempfile::tempdir().unwrap();
        let mut parent =
            Interactive::with_io(dir.path().into(), Descriptors::new(), false).unwrap();
        let sh = &mut parent.shell;
        sh.worker = Some("simulated".into());
        sh.environment.worker_probe = Some(Arc::new(|args, _, fds, _, _| {
            let fd = args[1].to_str().unwrap().parse().unwrap();
            let input = platform::file(fds, fd).unwrap();
            let bytes = receive_packet(input).unwrap();
            #[cfg(windows)]
            assert!(matches!(
                platform::read_event(input, Duration::ZERO).unwrap(),
                Some(platform::ReadEvent::Hangup)
            ));
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                assert!(input.metadata().unwrap().file_type().is_fifo());
            }
            assert!(bytes.ends_with(&vec![b'x'; 128 << 10]));
            Err(io::Error::other("simulated launch"))
        }));
        let error = sh
            .spawn_worker(
                &vec![b'x'; 128 << 10],
                Descriptors::new(),
                platform::Launch::Group,
            )
            .err()
            .unwrap();
        assert!(error.message.contains("simulated launch"));
    }

    #[test]
    fn worker_keeps_pinned_autoload_selection_and_flags() {
        let dir = tempfile::tempdir().unwrap();
        for (folder, status) in [("first", 7), ("second", 8)] {
            let path = dir.path().join(folder);
            std::fs::create_dir(&path).unwrap();
            for name in ["explicit", "resolved", "missing", "sticky"] {
                std::fs::write(path.join(name), format!("return {status}")).unwrap();
            }
        }
        let fds = Descriptors::new();
        let mut parent = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        parent.shell.evaluate(
            b"fpath=(first); autoload -z first/explicit; autoload -URz resolved; autoload -rk missing; emulate zsh -o extendedglob -c 'autoload -U first/sticky'; functions -t sticky; fpath=(second first)",
            "setup", &fds
        ).unwrap();
        let mut packet = vec![];
        parent.shell.worker_source(&mut packet).unwrap();
        let mut worker = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut worker.shell;
        sh.evaluate(b"fpath=(second first)", "child", &fds).unwrap();
        restore_worker_functions(sh, &packet).unwrap();
        for (name, ksh, no_alias) in [
            ("explicit", false, false),
            ("resolved", false, true),
            ("missing", true, false),
            ("sticky", false, true),
        ] {
            let f = &sh.functions[name.as_bytes()];
            assert!(matches!(&f.kind, functions::FunctionKind::Pending {
                path: Some(path), ksh: k, no_alias: u
            } if path == &dir.path().join("first").join(name) && *k == ksh && *u == no_alias));
            if name == "sticky" {
                assert!(f.trace.nested && f.sticky.as_ref().unwrap().overrides["extendedglob"]);
            }
        }
        for name in ["explicit", "resolved"] {
            assert_eq!(sh.evaluate(name.as_bytes(), "child", &fds).unwrap(), 7);
        }
        std::fs::remove_file(dir.path().join("first/missing")).unwrap();
        assert_eq!(
            sh.evaluate(b"autoload +X missing", "child", &fds).unwrap(),
            1
        );
    }

    #[test]
    fn ordinary_bytes_round_trip_and_attributed_associations_use_the_prelude() {
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            Interactive::with_io(dir.path().into(), Descriptors::new(), false).unwrap();
        let sh = &mut session.shell;
        let mut p = Parameter {
            data: Data::association(BTreeMap::from([(vec![255, 0], b"$(echo bad)".to_vec())])),
            ..Default::default()
        };
        sh.variables.insert("plain_assoc".into(), p.clone());
        p.readonly = true;
        sh.variables.insert("attributed_assoc".into(), p);
        let mut associations = Vec::new();
        let prelude = WorkerState::capture(sh, false)
            .source(false, &mut Vec::new(), &mut associations)
            .unwrap();
        assert!(!prelude.windows(11).any(|s| s == b"plain_assoc"));
        assert!(prelude.windows(16).any(|s| s == b"attributed_assoc"));
        let expected = sh.variables.get("plain_assoc").unwrap().clone();
        sh.variables.remove("plain_assoc");
        restore_worker_associations(sh, &associations).unwrap();
        assert!(sh.variables["plain_assoc"] == expected);
    }
}

// A terminal belongs to the foreground shell. A redirected input stays available
// to a producer (including an explicitly closed descriptor).
fn substitution_terminal(fds: &Descriptors, _env: &platform::Environment) -> bool {
    #[cfg(test)]
    if let Some(terminal) = _env.substitution_tty {
        return terminal;
    }
    platform::file(fds, 0).is_ok_and(std::io::IsTerminal::is_terminal)
}

fn substitution_stdin(fds: &mut Descriptors, monitored: bool, terminal: bool) -> io::Result<()> {
    if !monitored && terminal {
        let null = std::fs::File::open(if cfg!(windows) { "NUL" } else { "/dev/null" })?;
        fds.insert(0, Some(Arc::new(null)));
    }
    Ok(())
}

struct Process {
    child: Option<Box<dyn JobBackend>>,
    finished_stages: Vec<platform::JobStage>,
    state: JobState,
}
impl Process {
    fn refresh(&mut self, block: bool) -> io::Result<JobState> {
        if let Some(child) = &self.child
            && let Some(event) = child.event(block)?
        {
            self.state = event;
            if event.exit_status().is_some() {
                self.finished_stages = child.stages();
                self.child = None;
            }
        }
        Ok(self.state)
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        // A disowned job can still need its files. Unix also needs waitpid.
        #[cfg(windows)]
        if !self
            .child
            .as_ref()
            .is_some_and(|child| child.has_substitution_files())
        {
            return;
        }
        if let Some(child) = self.child.take() {
            let _ = thread::Builder::new()
                .name("zeta-reap".into())
                .spawn(move || {
                    while let Ok(Some(state @ (JobState::Running | JobState::Stopped(_)))) =
                        child.event(true)
                    {
                        if matches!(state, JobState::Stopped(_)) {
                            thread::sleep(Duration::from_millis(25));
                        }
                    }
                });
        }
    }
}
#[derive(Clone)]
struct Job {
    cwd: PathBuf,
    pid: u32,
    last_pid: u32,
    text: String,
    no_hup: bool,
    reported: JobState,
    #[cfg(windows)]
    child_event_reported: bool,
    modes: Option<platform::TerminalModes>,
    process: Arc<Mutex<Process>>,
}
impl Job {
    fn stages(&self) -> Vec<platform::JobStage> {
        let p = self.process.lock().unwrap();
        let stages = p
            .child
            .as_ref()
            .map_or_else(|| p.finished_stages.clone(), |c| c.stages());
        if stages.is_empty() {
            vec![platform::JobStage {
                pid: self.pid,
                text: self.text.clone(),
                state: p.state,
            }]
        } else {
            stages
        }
    }
    fn state(&self, block: bool) -> io::Result<JobState> {
        self.process.lock().unwrap().refresh(block)
    }
    fn signal(&self, sig: i32) -> io::Result<()> {
        let mut p = self.process.lock().unwrap();
        p.child
            .as_ref()
            .ok_or_else(|| io::Error::other("job has terminated"))?
            .signal(sig)?;
        if sig == 18 {
            p.state = JobState::Running;
        }
        Ok(())
    }
}
const SAVED_STATUSES: usize = 256;
#[derive(Clone, Copy)]
struct FinishedJob {
    id: usize,
    pid: u32,
    last_pid: u32,
    status: i32,
}
#[derive(Clone, Default)]
pub(super) struct Table {
    entries: BTreeMap<usize, Job>,
    order: Vec<usize>,
    recent: std::collections::VecDeque<FinishedJob>,
    #[cfg(windows)]
    pending_child_event: bool,
    subshell: bool,
}
impl Table {
    fn retire(&mut self, id: usize, status: i32) {
        let job = &self.entries[&id];
        #[cfg(windows)]
        {
            self.pending_child_event |= !job.child_event_reported;
        }
        if self.recent.len() == SAVED_STATUSES {
            self.recent.pop_front();
        }
        self.recent.push_back(FinishedJob {
            id,
            pid: job.pid,
            last_pid: job.last_pid,
            status,
        });
        self.remove(id);
    }

    fn recent_job(&self, spec: &str) -> Option<FinishedJob> {
        if let Some(number) = spec.strip_prefix('%') {
            let id = number.parse::<usize>().ok()?;
            if id == 0 {
                return None;
            }
            self.recent.iter().rev().find(|job| job.id == id).copied()
        } else {
            let pid = spec.parse::<u32>().ok()?;
            self.recent
                .iter()
                .find(|job| job.pid == pid || job.last_pid == pid)
                .copied()
        }
    }

    pub(super) fn count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(unix)]
    pub(super) fn has_substitution_files(&self) -> bool {
        self.entries.values().any(|job| {
            job.process
                .lock()
                .unwrap()
                .child
                .as_ref()
                .is_some_and(|child| child.has_substitution_files())
        })
    }

    #[cfg(unix)]
    pub(super) fn awaiting_notifications(&self) -> bool {
        self.entries
            .values()
            .any(|j| j.reported.exit_status().is_none())
    }
    // Windows process handles become signalled on exit. Report that transition
    // once, even if a preceding jobs or editor notification already polled it.
    #[cfg(windows)]
    pub(super) fn completed_children(&mut self) -> bool {
        let mut changed = std::mem::take(&mut self.pending_child_event);
        for job in self.entries.values_mut() {
            if !job.child_event_reported && matches!(job.state(false), Ok(JobState::Done(_))) {
                job.child_event_reported = true;
                changed = true;
            }
        }
        changed
    }
    pub(super) fn parameter(&self, name: &str) -> Data {
        let mut entries = BTreeMap::new();
        for (&id, job) in &self.entries {
            let value = if name == "jobtexts" {
                job.text.clone()
            } else {
                let mark = match self.order.iter().rev().position(|i| *i == id) {
                    Some(0) => "+",
                    Some(1) => "-",
                    _ => "",
                };
                let state = match job.state(false) {
                    Ok(JobState::Running) => "running",
                    Ok(JobState::Stopped(_)) => "suspended",
                    _ => "done",
                };
                let mut text = format!("{state}:{mark}");
                for stage in job.stages() {
                    text.push_str(&format!(":{}={}", stage.pid, state_name(stage.state)));
                }
                text
            };
            entries.insert(id.to_string().into_bytes(), value.into_bytes());
        }
        Data::association(entries)
    }
    fn insert(
        &mut self,
        cwd: &Path,
        text: String,
        child: Box<dyn JobBackend>,
        state: JobState,
    ) -> usize {
        // The subshell itself occupies the first slot of its local job table.
        let first = if self.subshell { 2 } else { 1 };
        let id = (first..).find(|i| !self.entries.contains_key(i)).unwrap();
        // A reused PID or job number now refers to the new job. Keep older
        // results available by PID when only the job number was reused.
        self.recent.retain_mut(|old| {
            if old.id == id {
                old.id = 0;
            }
            ![child.pid(), child.last_pid()]
                .iter()
                .any(|p| *p == old.pid || *p == old.last_pid)
        });
        self.entries.insert(
            id,
            Job {
                cwd: cwd.to_owned(),
                pid: child.pid(),
                last_pid: child.last_pid(),
                text,
                no_hup: false,
                reported: JobState::Running,
                #[cfg(windows)]
                child_event_reported: false,
                modes: None,
                process: Arc::new(Mutex::new(Process {
                    child: Some(child),
                    finished_stages: vec![],
                    state,
                })),
            },
        );
        self.order.push(id);
        id
    }
    fn remove(&mut self, id: usize) {
        self.entries.remove(&id);
        self.order.retain(|i| *i != id);
    }
    fn resolve(&self, spec: &str) -> Result<usize> {
        let id = match spec {
            "%" | "%%" | "%+" => self.order.last().copied(),
            "%-" => self.order.iter().rev().nth(1).copied(),
            _ if spec.starts_with('%') => {
                let name = &spec[1..];
                if let Ok(id) = name.parse::<usize>() {
                    Some(id)
                } else {
                    let mut hits = self.entries.iter().filter(|(_, job)| {
                        if let Some(part) = name.strip_prefix('?') {
                            job.text.contains(part)
                        } else {
                            job.text.starts_with(name)
                        }
                    });
                    let id = hits.next().map(|(&id, _)| id);
                    if hits.next().is_some() {
                        return Err(Fault::error(format!("ambiguous job: {spec}")));
                    }
                    id
                }
            }
            _ => spec.parse::<u32>().ok().and_then(|pid| {
                self.entries
                    .iter()
                    .find(|(_, j)| j.pid == pid || j.last_pid == pid)
                    .map(|(&i, _)| i)
            }),
        };
        id.filter(|i| self.entries.contains_key(i))
            .ok_or_else(|| Fault::error(format!("no such job: {spec}")))
    }
    fn line(&self, id: usize, state: JobState, long: bool, group_only: bool) -> String {
        let job = &self.entries[&id];
        let mark = match self.order.iter().rev().position(|n| *n == id) {
            Some(0) => '+',
            Some(1) => '-',
            _ => ' ',
        };
        if long && !group_only {
            let mut prefix = format!("[{id}]  {mark} ");
            let mut lines = vec![];
            for stage in job.stages() {
                lines.push(format!(
                    "{prefix}{} {:16}{}",
                    stage.pid,
                    state_name(stage.state),
                    stage.text
                ));
                prefix = " ".repeat(prefix.len());
            }
            return lines.join(" |\n");
        }
        let state = state_name(state);
        let pid = if group_only {
            format!("{} ", job.pid)
        } else {
            String::new()
        };
        format!("[{id}]  {mark} {pid}{state:16}{}", job.text)
    }
}
fn state_name(state: JobState) -> String {
    match state {
        JobState::Running => "running".into(),
        JobState::Stopped(_) => "suspended".into(),
        JobState::Done(0) => "done".into(),
        JobState::Done(code) => format!("exit {code}"),
        JobState::Signaled(sig) => match sig {
            1 => "hangup".into(),
            2 => "interrupt".into(),
            9 => "killed".into(),
            15 => "terminated".into(),
            _ => signals::NAMES
                .get(sig as usize)
                .copied()
                .unwrap_or("signal")
                .to_lowercase(),
        },
    }
}

// A worker reads its script from an anonymous inherited pipe so the command
// line length and the child's standard input are independent of shell state.
pub fn execute_worker(fd: i32) -> io::Result<i32> {
    #[cfg(feature = "trace-keys")]
    crate::keytrace::enable();
    let fds = platform::inherited()?;
    #[cfg(unix)]
    platform::release_worker_descriptors(&fds);
    execute_worker_with(fd, fds, true)
}

fn execute_worker_with(fd: i32, mut fds: Descriptors, install_handlers: bool) -> io::Result<i32> {
    let file = fds
        .remove(&fd)
        .flatten()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let bytes = receive_packet(file.as_ref())?;
    drop(file);
    let (&mode, bytes) = bytes.split_first().ok_or(io::ErrorKind::UnexpectedEof)?;
    let mut bytes = bytes;
    if matches!(mode, ASYNC_SUBSTITUTION | MONITORED_SUBSTITUTION) {
        // A concurrent embedder can open inheritable fds right up to exec.
        // The worker has released the original raw fds; drop any unrequested
        // copies before restoring shell state or evaluating a command.
        let mut requested = Descriptors::new();
        for _ in 0..read_number(&mut bytes)? {
            let fd = read_number(&mut bytes)? as i32;
            requested.insert(fd, fds.remove(&fd).flatten());
        }
        fds = requested;
    }
    #[cfg(windows)]
    if matches!(mode, 1 | 2) {
        let stop = fds
            .remove(&(read_number(&mut bytes)? as i32))
            .flatten()
            .ok_or(io::ErrorKind::InvalidInput)?;
        // Only the parent holds the write end. EOF requests HUP at a shell
        // safe point and leaves the worker free to flush or handle the trap.
        thread::spawn(move || {
            let _ = stop.as_ref().read(&mut [0]);
            signals::queue(1);
        });
        platform::pty_stdio(&mut fds, mode == 2)?;
    }
    #[cfg(windows)]
    let control = if matches!(mode, STANDBY | ASYNC_STANDBY) {
        let mut take_fd = || -> io::Result<_> {
            fds.remove(&(read_number(&mut bytes)? as i32))
                .flatten()
                .ok_or(io::ErrorKind::InvalidInput.into())
        };
        Some((
            take_fd()?,
            take_fd()?,
            PathBuf::from(
                word::native(read_field(&mut bytes)?).map_err(|e| io::Error::other(e.message))?,
            ),
        ))
    } else {
        None
    };
    let pipeline_result = if mode == 3 {
        Some(
            fds.remove(&(read_number(&mut bytes)? as i32))
                .flatten()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )
    } else {
        None
    };
    let shell_pid = read_number(&mut bytes)?;
    let last_pid = read_number(&mut bytes)?;
    let status = read_number(&mut bytes)? as i32;
    let level = read_number(&mut bytes)?;
    let contexts = read_field(&mut bytes)?;
    let invocation = read_field(&mut bytes)?;
    let argzero = read_field(&mut bytes)?;
    let options = read_field(&mut bytes)?;
    let automatic_fpath = read_field(&mut bytes)?;
    let history = read_field(&mut bytes)?;
    let definitions = read_field(&mut bytes)?;
    let associations = read_field(&mut bytes)?;
    let prelude = read_field(&mut bytes)?;
    let source = zeta_parse::decode_source(bytes);
    let script = zeta_parse::parse(&source).map_err(|e| io::Error::other(e.message))?;
    let cwd = env::current_dir()?;
    #[cfg(windows)]
    let cwd = control.as_ref().map_or(cwd, |(_, _, cwd)| cwd.clone());
    let mut state = new_runtime("zsh", cwd, &[]);
    if !automatic_fpath.is_empty() {
        let paths = word::native(automatic_fpath).map_err(|e| io::Error::other(e.message))?;
        state.automatic_fpath = Arc::new(env::split_paths(paths).collect());
    }
    state.worker = Some(env::current_exe()?);
    state.host = install_handlers.then(Default::default);
    let mut shell = Shell {
        script: &script,
        source: &source,
        line_index: None,
        first_line: 1,
        parse_options: Default::default(),
        encoding: source.encoding(),
        name: "zsh",
        state: ShellState::Borrowed(&mut state),
        widget_refresh: None,
    };
    if matches!(mode, ASYNC_SUBSTITUTION | ASYNC_STANDBY) {
        shell
            .ignore_substitution_signals()
            .map_err(|e| io::Error::other(e.message))?;
    }
    {
        key_span!(Worker);
        restore_worker_associations(&mut shell, associations)?;
        shell
            .evaluate(prelude, "zsh", &fds)
            .map_err(|e| io::Error::other(e.message))?;
    }
    shell.history.restore_entries(history)?;
    restore_worker_functions(&mut shell, definitions)?;
    #[cfg(feature = "trace-keys")]
    crate::keytrace::flush();
    #[cfg(windows)]
    if let Some((control, ack, _)) = control {
        ack.as_ref().write_all(&[1])?;
        drop(ack);
        return standby::run_job(&mut shell, fds, &control, shell_pid);
    }
    shell.options = options
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    #[cfg(unix)]
    if matches!(mode, ASYNC_SUBSTITUTION | MONITORED_SUBSTITUTION) {
        shell.environment.substitution_dispositions = substitution_dispositions(&shell);
        shell
            .sync_substitution_dispositions()
            .map_err(|e| io::Error::other(e.message))?;
    }
    shell.owns_process = pipeline_result.is_none();
    shell.pipeline_result = pipeline_result;
    shell.invocation_name = invocation.into();
    shell.argzero = argzero.into();
    shell.subshell_level = level;
    shell.eval_context = String::from_utf8_lossy(contexts)
        .split(':')
        .map(str::to_owned)
        .collect();
    shell.last = status;
    shell.shell_pid = shell_pid;
    shell.last_pid = last_pid;
    Ok(run(&script, &source, "zsh", &mut shell.state, fds).last)
}
fn read_number(bytes: &mut &[u8]) -> io::Result<u32> {
    let mut n = [0; 4];
    bytes.read_exact(&mut n)?;
    Ok(u32::from_le_bytes(n))
}
pub(super) fn read_field<'a>(bytes: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let size = read_number(bytes)? as usize;
    let (field, rest) = bytes
        .split_at_checked(size)
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    *bytes = rest;
    Ok(field)
}
pub(super) fn write_field(out: &mut Vec<u8>, data: &[u8]) -> io::Result<()> {
    let size = u32::try_from(data.len()).map_err(|_| io::Error::other("worker field too large"))?;
    out.extend(size.to_le_bytes());
    out.extend_from_slice(data);
    Ok(())
}

// Carry ordinary definitions by name without executing an eval or autoload
// command for each inherited entry. The prelude handles sticky modes, traces,
// traps and attached here-documents.
pub(super) fn write_parser_options(out: &mut Vec<u8>, opts: zeta_parse::Options) {
    out.extend(
        [
            opts.interactive,
            opts.interactive_comments,
            opts.sh_glob,
            opts.ksh_glob,
            opts.ignore_braces,
            opts.ignore_close_braces,
            opts.csh_junkie_quotes,
            opts.csh_junkie_loops,
            opts.rc_quotes,
            opts.posix_identifiers,
            opts.short_loops,
            opts.short_repeat,
            opts.multi_func_def,
        ]
        .map(u8::from),
    );
}

fn read_parser_options(input: &mut &[u8]) -> io::Result<zeta_parse::Options> {
    let mut flags = [0; 13];
    input.read_exact(&mut flags)?;
    let [
        interactive,
        interactive_comments,
        sh_glob,
        ksh_glob,
        ignore_braces,
        ignore_close_braces,
        csh_junkie_quotes,
        csh_junkie_loops,
        rc_quotes,
        posix_identifiers,
        short_loops,
        short_repeat,
        multi_func_def,
    ] = flags.map(|v| v != 0);
    Ok(zeta_parse::Options {
        interactive,
        interactive_comments,
        sh_glob,
        ksh_glob,
        ignore_braces,
        ignore_close_braces,
        csh_junkie_quotes,
        csh_junkie_loops,
        rc_quotes,
        posix_identifiers,
        short_loops,
        short_repeat,
        multi_func_def,
    })
}

fn write_worker_function(
    out: &mut Vec<u8>,
    name: &[u8],
    function: &functions::Function,
) -> io::Result<bool> {
    use functions::FunctionKind;
    match &function.kind {
        FunctionKind::Defined(d)
            if d.plain_worker_definition()
                && !name.starts_with(b"TRAP")
                && function.sticky.is_none()
                && !function.trace.local
                && !function.trace.nested =>
        {
            out.push(u8::from(d.no_alias));
            write_field(out, name)?;
            write_field(out, d.location.0.as_bytes())?;
            out.extend((d.location.1 as u64).to_le_bytes());
            write_parser_options(out, d.parse_options);
            write_field(out, &d.definition)?;
        }
        FunctionKind::Pending {
            path,
            ksh,
            no_alias,
        } => {
            // A pending function has no definition to evaluate. Preserve the
            // selected native path even if fpath has changed since registration.
            out.push(2);
            write_field(out, name)?;
            out.extend(
                [*no_alias, *ksh, function.trace.local, function.trace.nested].map(u8::from),
            );
            write_field(
                out,
                path.as_deref()
                    .map_or(&[], |p| p.as_os_str().as_encoded_bytes()),
            )?;
            if let Some(spec) = &function.sticky {
                write_field(out, spec.mode.as_bytes())?;
                out.push(u8::from(spec.reset));
                for (key, enabled) in &spec.overrides {
                    write_field(out, key.as_bytes())?;
                    out.push(u8::from(*enabled));
                }
            }
            write_field(out, &[])?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}
fn restore_worker_associations(sh: &mut Shell<'_>, mut input: &[u8]) -> io::Result<()> {
    while !input.is_empty() {
        let name = std::str::from_utf8(read_field(&mut input)?).map_err(io::Error::other)?;
        let count = read_number(&mut input)?;
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            entries.insert(
                read_field(&mut input)?.to_vec(),
                read_field(&mut input)?.to_vec(),
            );
        }
        sh.variables.insert(
            name.into(),
            Parameter {
                data: Data::association(entries),
                ..Default::default()
            },
        );
    }
    Ok(())
}

pub(super) fn restore_worker_functions(shell: &mut Shell<'_>, mut input: &[u8]) -> io::Result<()> {
    use functions::{Function, FunctionCode, FunctionKind};
    while let Some((&tag, rest)) = input.split_first() {
        input = rest;
        let name = read_field(&mut input)?;
        let mut sticky = None;
        let mut trace = functions::Trace::default();
        let kind = match tag {
            0..=1 => {
                let file =
                    std::str::from_utf8(read_field(&mut input)?).map_err(io::Error::other)?;
                let mut line = [0; 8];
                input.read_exact(&mut line)?;
                FunctionKind::Defined(Definition {
                    location: (
                        file.into(),
                        usize::try_from(u64::from_le_bytes(line)).map_err(io::Error::other)?,
                    ),
                    no_alias: tag == 1,
                    parse_options: read_parser_options(&mut input)?,
                    definition: read_field(&mut input)?.into(),
                    tree: FunctionCode::Inherited(Default::default()),
                })
            }
            2 => {
                let mut flags = [0; 4];
                input.read_exact(&mut flags)?;
                let [no_alias, ksh, local, nested] = flags.map(|v| v != 0);
                trace = functions::Trace { local, nested };
                let path = read_field(&mut input)?;
                let path = if path.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(
                        word::native(path).map_err(|e| io::Error::other(e.message))?,
                    ))
                };
                let mode =
                    std::str::from_utf8(read_field(&mut input)?).map_err(io::Error::other)?;
                if !mode.is_empty() {
                    let mut flag = [0];
                    input.read_exact(&mut flag)?;
                    let reset = flag[0] != 0;
                    let mut overrides = BTreeMap::new();
                    loop {
                        let key = std::str::from_utf8(read_field(&mut input)?)
                            .map_err(io::Error::other)?;
                        if key.is_empty() {
                            break;
                        }
                        input.read_exact(&mut flag)?;
                        overrides.insert(key.into(), flag[0] != 0);
                    }
                    sticky = Some(Arc::new(functions::Emulation {
                        mode: mode.into(),
                        reset,
                        overrides,
                    }));
                }
                FunctionKind::Pending {
                    path,
                    ksh,
                    no_alias,
                }
            }
            _ => return Err(io::Error::other("invalid worker function record")),
        };
        shell.functions.insert(
            name.into(),
            Function {
                kind,
                sticky,
                trace,
            },
        );
    }
    Ok(())
}

fn literal(buf: &mut Vec<u8>, value: &[u8]) {
    buf.push(b'\'');
    for &c in value {
        if c == b'\'' {
            buf.extend_from_slice(b"'\\''");
        } else {
            buf.push(c);
        }
    }
    buf.push(b'\'');
}

impl Shell<'_> {
    fn local_job_table(&mut self) {
        if self.inherited_jobs {
            self.jobs = Table {
                subshell: true,
                ..Table::default()
            };
            self.inherited_jobs = false;
        }
    }
    fn ignore_substitution_signals(&mut self) -> Result<()> {
        for sig in ["INT", "QUIT"] {
            self.functions.remove(format!("TRAP{sig}").as_bytes());
            self.traps.insert(sig.into(), Vec::new());
            self.sync_trap(sig)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn sync_substitution_dispositions(&self) -> Result<()> {
        for sig in &signals::NAMES[1..] {
            self.sync_trap(sig)?;
        }
        Ok(())
    }

    pub(super) fn substitution_reader(
        &mut self,
        code: &[u8],
        fds: &Descriptors,
    ) -> Result<std::fs::File> {
        #[cfg(windows)]
        if self.editor.is_some() {
            return self.editor_substitution(code, fds);
        }
        let (reader, writer) = platform::pipe()?;
        let mut output = fds.clone();
        output.insert(1, Some(Arc::new(writer)));
        let group = self.options.contains("monitor");
        let terminal = substitution_terminal(fds, &self.environment);
        substitution_stdin(&mut output, group, terminal)?;
        #[cfg(unix)]
        if self.owns_process && platform::single_threaded() {
            key_span!(Worker);
            let (child, reader) = platform::fork_substitution(
                reader,
                &output,
                &self.substitution_pipes,
                group,
                |blocked, fds| {
                    // Keep the interrupted runtime alive until _exit. Its destructors
                    // own the parent's fd numbers, jobs, PTYs and temporary paths.
                    let mut child = self.clone();
                    child.widget_refresh = None;
                    child.subshell_level += 1;
                    child.inherited_jobs = true;
                    child.jobs = Table::default();
                    child.substitutions = Table::default();
                    child.ptys = Default::default();
                    child.substitution_files.clear();
                    child.coprocess = None;
                    child.pipeline_result = None;
                    child.source_trace_fd = None;
                    // The child remapped its descriptors before resuming here.
                    child.compile_dirs = Default::default();
                    child.fd_handlers = Default::default();
                    child.permanent_fds = Default::default();
                    child.persistent_relays = Default::default();
                    child.math_fds.clear();
                    child.defer_exit = false;
                    child.options.remove("monitor");
                    child.options.remove("interactive");
                    child.options.remove("zle");
                    child.ancestor_loops |= child.loops != 0;
                    child.loops = 0;
                    child.explicit_exit_status = None;
                    let posix = child.options.contains("posixtraps");
                    child.environment.substitution_dispositions = substitution_dispositions(self);
                    child
                        .traps
                        .retain(|name, body| substitution_trap(name, body, posix));
                    child.functions.remove(b"TRAPEXIT".as_slice());
                    if let Some(host) = &child.host {
                        // Restore the parent's original dispositions in the child.
                        *host.lock().unwrap() = Default::default();
                    }
                    if !group && child.ignore_substitution_signals().is_err() {
                        return 1;
                    }
                    signals::clear_pending();
                    if child.sync_substitution_dispositions().is_err() {
                        return 1;
                    }
                    drop(blocked);
                    child.last = child
                        .evaluate(code, self.name, fds)
                        .unwrap_or_else(|e| child.report(e, fds, None));
                    child.dispatch_trap("EXIT", fds);
                    if child.close_redirections().is_err() {
                        1
                    } else {
                        child.last
                    }
                },
            )?;
            self.substitution_child(child);
            return Ok(reader);
        }
        let launch = if group || cfg!(windows) {
            platform::Launch::Group
        } else {
            platform::Launch::Inherited
        };
        #[cfg(unix)]
        self.inherit_substitution_pipes(&mut output)?;
        let child = WorkerLaunch::capture(self, true)?.spawn(code, output, launch, None)?;
        self.substitution_child(child);
        Ok(reader)
    }
    pub(super) fn substitution_child(&mut self, child: platform::Child) {
        let finished: Vec<_> = self
            .substitutions
            .entries
            .iter()
            .filter(|(_, j)| {
                !matches!(j.state(false), Ok(JobState::Running | JobState::Stopped(_)))
            })
            .map(|(&i, _)| i)
            .collect();
        for i in finished {
            self.substitutions.remove(i);
        }
        let runtime = &mut *self.state;
        runtime.substitutions.insert(
            &runtime.cwd,
            String::new(),
            Box::new(child),
            JobState::Running,
        );
    }
    pub(super) fn warn_jobs(&mut self, fds: &Descriptors) -> Result<bool> {
        if self.job_warning_delay > 0
            || !self.options.contains("interactive")
            || !self.options.contains("checkjobs")
        {
            return Ok(false);
        }
        for job in self.jobs.entries.values() {
            let what = match job.state(false)? {
                JobState::Stopped(_) => "suspended",
                JobState::Running if self.options.contains("checkrunningjobs") => "running",
                _ => continue,
            };
            writeln!(platform::file(fds, 2)?, "zsh: you have {what} jobs.")?;
            self.job_warning_delay = 2;
            return Ok(true);
        }
        Ok(false)
    }
    pub(super) fn hangup_jobs(&self, fds: &Descriptors) {
        if self.options.contains("interactive") && self.options.contains("hup") {
            let mut signalled = 0;
            for job in self.jobs.entries.values().filter(|j| !j.no_hup) {
                if matches!(job.state(false), Ok(JobState::Running)) && job.signal(1).is_ok() {
                    signalled += 1;
                }
            }
            if signalled > 0
                && let Ok(mut out) = platform::file(fds, 2)
            {
                let _ = writeln!(out, "zsh: warning: {signalled} jobs SIGHUPed");
            }
        }
    }
    pub(super) fn notify_jobs(&mut self, fds: &Descriptors) {
        self.report_jobs(fds, true);
    }
    fn report_jobs(&mut self, fds: &Descriptors, retire: bool) {
        if !self.options.contains("interactive") || !self.options.contains("monitor") {
            return;
        }
        let long = self.options.contains("longlistjobs");
        let mut changed = Vec::new();
        for (&id, j) in &mut self.jobs.entries {
            if let Ok(state) = j.state(false)
                && j.reported != state
            {
                j.reported = state;
                changed.push((id, state));
            }
        }
        for (id, state) in changed {
            if let Ok(mut out) = platform::file(fds, 2) {
                let _ = writeln!(out, "{}", self.jobs.line(id, state, long, false));
            }
        }
        if retire {
            let finished = self
                .jobs
                .entries
                .iter()
                .filter_map(|(&id, j)| Some((id, j.reported.exit_status()?)))
                .collect::<Vec<_>>();
            for (id, status) in finished {
                self.jobs.retire(id, status);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn worker_source(&self, definitions: &mut Vec<u8>) -> Result<Vec<u8>> {
        WorkerState::capture(self, false).source(false, definitions, &mut Vec::new())
    }
    pub(super) fn spawn_worker(
        &self,
        source: &[u8],
        child_fds: Descriptors,
        launch: platform::Launch<'_>,
    ) -> Result<platform::Child> {
        self.spawn_stage(source, child_fds, launch, None)
    }

    fn spawn_stage(
        &self,
        source: &[u8],
        #[allow(unused_mut)] mut child_fds: Descriptors,
        launch: platform::Launch<'_>,
        pipeline_result: Option<&Arc<std::fs::File>>,
    ) -> Result<platform::Child> {
        #[cfg(unix)]
        self.inherit_substitution_pipes(&mut child_fds)?;
        WorkerLaunch::capture(self, false)?.spawn(source, child_fds, launch, pipeline_result)
    }
    pub(super) fn background(&mut self, item: &ListItem<'_>, fds: &Descriptors) -> Result<()> {
        if item.rest.is_empty()
            && item.first.prefix.is_none()
            && let [cmd] = item.first.commands.as_slice()
            && let Form::Simple(parts) = &cmd.form
            && matches!(parts.first(), Some(Part::Word(name)) if name.starts_with('%'))
        {
            let prepared = self.prepare(parts, fds, &mut HashMap::new(), &mut None)?;
            let mut io = Redirections::new(fds.clone(), Connected::new());
            io.apply(self, &cmd.redirections)?;
            let disown = item.end == Terminator::Disown;
            let restore = disown && self.options.insert("autocontinue");
            let result = self.job_builtin(
                if disown { "disown" } else { "bg" },
                &prepared.words,
                &io.fds,
            );
            if restore {
                self.options.remove("autocontinue");
            }
            io.finish()?;
            return result.map(|_| ());
        }
        let mut source = word::bytes(item.source, self.encoding);
        source.push(b'\n');
        for &i in &item.pending_documents {
            let doc = &self.script.documents[i];
            source.extend(word::bytes(&doc.text, self.encoding));
            source.extend(word::bytes(&doc.delimiter, self.encoding));
            source.push(b'\n');
        }
        let mut child_fds = fds.clone();
        if !self.options.contains("monitor") {
            let null = std::fs::File::open(if cfg!(windows) { "NUL" } else { "/dev/null" })?;
            child_fds.insert(0, Some(Arc::new(null)));
        }
        let child: Box<dyn JobBackend> = if item.rest.is_empty()
            && item.first.prefix.is_none()
            && self.script.documents.is_empty()
            && (self.worker.is_some()
                || item
                    .first
                    .commands
                    .iter()
                    .all(|cmd| self.native_command(cmd)))
        {
            let group = self.launch_pipeline(&item.first, &child_fds)?;
            if group.pid() == 0 {
                let code = match group.event(false)? {
                    Some(JobState::Done(n)) => n,
                    _ => 1,
                };
                Box::new(self.spawn_worker(
                    format!("exit {code}").as_bytes(),
                    child_fds,
                    platform::Launch::Group,
                )?)
            } else {
                Box::new(group)
            }
        } else {
            Box::new(self.spawn_worker(&source, child_fds, platform::Launch::Group)?)
        };
        self.last_pid = child.last_pid();
        self.local_job_table();
        self.job_warning_delay = 0;
        let runtime = &mut *self.state;
        let id = runtime
            .jobs
            .insert(&runtime.cwd, item.source.into(), child, JobState::Running);
        if item.end == Terminator::Disown {
            self.jobs.remove(id);
        } else if self.options.contains("monitor") {
            writeln!(platform::file(fds, 2)?, "[{id}] {}", self.last_pid)?;
        }
        Ok(())
    }
    pub(super) fn foreground_child(
        &mut self,
        child: platform::Child,
        text: &str,
        trap_fds: Option<&Descriptors>,
    ) -> io::Result<i32> {
        if !self.monitor_foreground() {
            let Some(fds) = trap_fds else {
                return child.wait();
            };
            loop {
                if let Some(code) = child.event(false)?.and_then(JobState::exit_status) {
                    return Ok(code);
                }
                if signals::pending() {
                    self.pending_signals(fds);
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        self.foreground(child, text, trap_fds, |_, state| match state {
            JobState::Done(code) => code,
            JobState::Stopped(sig) | JobState::Signaled(sig) => 128 + sig,
            JobState::Running => unreachable!(),
        })
    }
    fn foreground<C: JobBackend + 'static, T>(
        &mut self,
        child: C,
        text: &str,
        trap_fds: Option<&Descriptors>,
        result: impl FnOnce(&C, JobState) -> T,
    ) -> io::Result<T> {
        let mut tty = None;
        let wait = (|| {
            tty = Foreground::take(child.pid())?;
            // A child may already have stopped on a tty read before the handoff.
            child.signal(18)?;
            loop {
                if let Some(
                    state @ (JobState::Done(_) | JobState::Signaled(_) | JobState::Stopped(_)),
                ) = child.event(trap_fds.is_none())?
                {
                    return Ok(state);
                }
                if let Some(fds) = trap_fds {
                    if signals::pending() {
                        self.pending_signals(fds);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        })();
        let state = match wait {
            Ok(state) => state,
            Err(e) => {
                let runtime = &mut *self.state;
                runtime.jobs.insert(
                    &runtime.cwd,
                    text.into(),
                    Box::new(child),
                    JobState::Running,
                );
                return Err(e);
            }
        };
        let value = result(&child, state);
        if matches!(state, JobState::Stopped(_)) {
            let runtime = &mut *self.state;
            let id = runtime
                .jobs
                .insert(&runtime.cwd, text.into(), Box::new(child), state);
            if let Some(t) = tty {
                self.jobs.entries.get_mut(&id).unwrap().modes = Some(t.modes()?);
            }
            if let Some(fds) = trap_fds {
                writeln!(platform::file(fds, 2)?, "zsh: suspended  {text}")?;
                self.jobs.entries.get_mut(&id).unwrap().reported = state;
            }
        }
        Ok(value)
    }
    pub(super) fn monitor_foreground(&self) -> bool {
        cfg!(unix)
            && self.options.contains("monitor")
            && self.options.contains("interactive")
            && !self.in_pipeline
    }
    pub(super) fn job_builtin(
        &mut self,
        name: &str,
        argv: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let args = argv
            .iter()
            .map(|s| String::from_utf8_lossy(s))
            .collect::<Vec<_>>();
        let args = args.iter().map(|s| s.as_ref()).collect::<Vec<&str>>();
        if matches!(name, "fg" | "bg") && !self.options.contains("monitor") {
            return Err(Fault {
                builtin: Some(if name == "fg" { "fg" } else { "bg" }),
                ..Fault::error("no job control in this shell")
            });
        }
        if self.inherited_jobs && name == "disown" {
            return Err(Fault {
                builtin: Some("disown"),
                ..Fault::error("can't manipulate jobs in subshell")
            });
        }
        if name == "kill" {
            return self.kill_builtin(&args, fds);
        }
        if name == "suspend" {
            platform::send_signal(std::process::id() as i32, 19)?;
            return Ok(0);
        }
        let mut flags = String::new();
        let mut args = args.as_slice();
        while let Some((s, rest)) = args.split_first() {
            if !s.starts_with('-') {
                break;
            }
            args = rest;
            if *s == "--" {
                break;
            }
            let allowed = match name {
                "jobs" => "dlprsZ",
                "disown" => "ahr",
                "wait" => "n",
                _ => "",
            };
            for c in s[1..].chars() {
                if !allowed.contains(c) {
                    return Err(Fault::error(format!("bad option: -{c}")));
                }
                flags.push(c);
            }
        }
        if flags.contains('Z') {
            let [s] = args else {
                return Err(Fault::error("-Z requires one argument"));
            };
            platform::set_title(s)?;
            return Ok(0);
        }
        if name == "jobs" {
            self.job_warning_delay = 2;
        }
        enum Target {
            Live(usize),
            Finished(FinishedJob),
        }
        let ids = if !args.is_empty() {
            let mut ids = vec![];
            for &s in args {
                match self.jobs.resolve(s) {
                    Ok(i) => ids.push(Target::Live(i)),
                    Err(_) if name == "wait" => {
                        if let Some(job) = self.jobs.recent_job(s) {
                            ids.push(Target::Finished(job));
                            continue;
                        }
                        if self.options.contains("posixbuiltins") {
                            return Ok(127);
                        }
                        let message = match s.strip_prefix('%') {
                            None => format!("pid {s} is not a child of this shell"),
                            Some("%" | "+" | "-" | "") => format!("{s}: no such job"),
                            Some(n) if n.parse::<usize>().is_ok() => format!("{s}: no such job"),
                            Some(text) => format!("job not found: {text}"),
                        };
                        return Err(Fault {
                            code: 127,
                            builtin: Some("wait"),
                            ..Fault::error(message)
                        });
                    }
                    Err(e) => return Err(e),
                }
            }
            ids
        } else if matches!(name, "jobs" | "wait") || flags.contains(['a', 'r']) {
            if name == "wait" {
                if flags.contains('n') {
                    if let Some(job) = self.jobs.recent.pop_front() {
                        return Ok(job.status);
                    }
                } else {
                    self.jobs.recent.clear();
                }
            }
            self.jobs
                .entries
                .keys()
                .copied()
                .map(Target::Live)
                .collect()
        } else {
            vec![Target::Live(self.jobs.resolve("%+").map_err(|_| {
                Fault {
                    builtin: match name {
                        "disown" => Some("disown"),
                        "fg" => Some("fg"),
                        "bg" => Some("bg"),
                        _ => None,
                    },
                    ..Fault::error("no current job")
                }
            })?)]
        };
        if name == "wait" && flags.contains('n') {
            if ids.is_empty() {
                return Ok(127);
            }
            loop {
                if let Some(sig) = self.pending_signals(fds) {
                    return Ok(128 + sig);
                }
                if self.jump.is_some() {
                    return Ok(self.last);
                }
                let mut remaining = false;
                for target in &ids {
                    let id = match target {
                        Target::Live(id) => *id,
                        Target::Finished(job) => {
                            self.jobs.recent.retain(|j| j.pid != job.pid);
                            return Ok(job.status);
                        }
                    };
                    let Some(job) = self.jobs.entries.get(&id) else {
                        continue;
                    };
                    remaining = true;
                    if let Some(code) = job.state(false)?.exit_status() {
                        self.report_jobs(fds, false);
                        #[cfg(windows)]
                        self.child_trap(fds);
                        self.jobs.remove(id);
                        return Ok(code);
                    }
                }
                if !remaining {
                    return Ok(127);
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        let mut result = 0;
        for target in ids {
            let id = match target {
                Target::Live(id) => id,
                Target::Finished(job) => {
                    self.jobs.recent.retain(|j| j.pid != job.pid);
                    result = job.status;
                    continue;
                }
            };
            let Some(job) = self.jobs.entries.get(&id).cloned() else {
                continue;
            };
            let state = job.state(false)?;
            match name {
                "jobs" => {
                    if (!flags.contains('r') || state == JobState::Running)
                        && (!flags.contains('s') || matches!(state, JobState::Stopped(_)))
                    {
                        writeln!(
                            platform::file(fds, 1)?,
                            "{}",
                            self.jobs.line(
                                id,
                                state,
                                flags.contains('l') || self.options.contains("longlistjobs"),
                                flags.contains('p')
                            )
                        )?;
                        if flags.contains('d') {
                            let home = self.current("HOME").data.scalar();
                            let home = PathBuf::from(word::native(&home)?);
                            let pwd = job.cwd.to_string_lossy();
                            let display = match job.cwd.strip_prefix(&home) {
                                Ok(tail) if tail.as_os_str().is_empty() => "~".into(),
                                Ok(tail) if !home.as_os_str().is_empty() => {
                                    format!("~/{}", tail.to_string_lossy().replace('\\', "/"))
                                }
                                _ => pwd.into_owned(),
                            };
                            writeln!(platform::file(fds, 1)?, "(pwd : {display})")?;
                        }
                        if state.exit_status().is_some() {
                            self.jobs.remove(id);
                        }
                    }
                }
                "disown" => {
                    if flags.contains('r') && state != JobState::Running {
                        continue;
                    }
                    if flags.contains('h') {
                        self.jobs.entries.get_mut(&id).unwrap().no_hup = true;
                    } else {
                        if matches!(state, JobState::Stopped(_))
                            && self.options.contains("autocontinue")
                        {
                            job.signal(18)?;
                        }
                        self.jobs.remove(id);
                    }
                }
                "bg" => {
                    if !matches!(state, JobState::Stopped(_)) {
                        return Err(Fault::error("job already running"));
                    }
                    job.signal(18)?;
                }
                "wait" | "fg" => {
                    let tty = if name == "fg"
                        && self.options.contains("monitor")
                        && state.exit_status().is_none()
                    {
                        Foreground::take(job.pid)?
                    } else {
                        None
                    };
                    if name == "fg" && matches!(state, JobState::Stopped(_)) {
                        if let (Some(t), Some(m)) = (&tty, &job.modes) {
                            t.restore(m)?;
                        }
                        job.signal(18)?;
                        writeln!(
                            platform::file(fds, 2)?,
                            "[{id}]    continued       {}",
                            job.text
                        )?;
                    }
                    loop {
                        match job.state(false)? {
                            JobState::Running => {
                                if let Some(sig) = self.pending_signals(fds) {
                                    return Ok(128 + sig);
                                }
                                if self.jump.is_some() {
                                    return Ok(self.last);
                                }
                                thread::sleep(Duration::from_millis(5));
                            }
                            finished @ (JobState::Done(_) | JobState::Signaled(_)) => {
                                if name == "wait" {
                                    self.report_jobs(fds, false);
                                }
                                #[cfg(windows)]
                                self.child_trap(fds);
                                result = finished.exit_status().unwrap();
                                self.jobs.remove(id);
                                break;
                            }
                            JobState::Stopped(sig) => {
                                if let Some(t) = &tty {
                                    self.jobs.entries.get_mut(&id).unwrap().modes =
                                        Some(t.modes()?);
                                }
                                result = 128 + sig;
                                break;
                            }
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        Ok(if name == "wait" && args.is_empty() {
            0
        } else {
            result
        })
    }
    fn kill_builtin(&mut self, mut args: &[&str], fds: &Descriptors) -> Result<i32> {
        if args.first() == Some(&"-L") {
            let columns = self
                .get("COLUMNS")
                .and_then(|v| String::from_utf8(v.scalar()).ok()?.parse::<usize>().ok())
                .unwrap_or(80);
            let per_line = if columns < 30 {
                1
            } else {
                (columns / 15).min(6)
            };
            let mut out = platform::file(fds, 1)?;
            let mut signals = signals::listed_signals().enumerate().peekable();
            while let Some((index, (number, name))) = signals.next() {
                if signals.peek().is_none() {
                    writeln!(out, "{number:2} {name}")?;
                } else {
                    write!(
                        out,
                        "{number:2} {name:10}{}",
                        if (index + 1).is_multiple_of(per_line) {
                            '\n'
                        } else {
                            ' '
                        }
                    )?;
                }
            }
            return Ok(0);
        }
        if let Some(operands) = args.strip_prefix(&["-l"]) {
            let mut out = platform::file(fds, 1)?;
            if operands.is_empty() {
                writeln!(out, "{}", signals::NAMES[1..].join(" "))?;
            }
            let mut errors = 0;
            for operand in operands {
                if let Ok(status) = operand.parse::<i64>() {
                    let number = status & !128;
                    if let Some(name) = usize::try_from(number)
                        .ok()
                        .filter(|&n| n > 0)
                        .and_then(|n| signals::NAMES.get(n))
                    {
                        writeln!(out, "{name}")?;
                    } else {
                        writeln!(out, "{status}")?;
                    }
                } else if let Ok(number) = signals::number(operand) {
                    writeln!(out, "{number}")?;
                } else {
                    let upper = operand.to_ascii_uppercase();
                    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
                    self.kill_error(format!("unknown signal: SIG{name}"), fds);
                    errors += 1;
                }
            }
            return Ok(errors);
        }
        let mut sig = 15;
        if let [flag, rest @ ..] = args
            && let Some(flag) = flag.strip_prefix('-')
        {
            args = rest;
            if matches!(flag, "s" | "n") {
                let (s, rest) = args
                    .split_first()
                    .ok_or_else(|| Fault::error("signal required"))?;
                sig = signals::number(s)?;
                args = rest;
            } else if flag != "-" {
                sig = signals::number(flag)?;
            }
        }
        if args.is_empty() {
            self.kill_error("not enough arguments".into(), fds);
            return Ok(1);
        }
        let mut errors = 0;
        for target in args {
            let result = if target.starts_with('%') {
                self.jobs
                    .resolve(target)
                    .and_then(|id| self.jobs.entries[&id].signal(sig).map_err(Into::into))
            } else if let Ok(pid) = target.parse::<i32>() {
                if pid == std::process::id() as i32
                    && sig > 0
                    && (self.dispatch_trap(signals::NAMES[sig as usize], fds)
                        || sig == 3
                        || sig == 15 && self.options.contains("interactive")
                        || matches!(sig, 20..=22) && self.options.contains("monitor"))
                {
                    if self.jump.is_some() {
                        return Ok(self.last);
                    }
                    continue;
                }
                #[cfg(windows)]
                if let Some(result) = self.signal_editor_substitution(pid.unsigned_abs(), sig) {
                    if let Err(error) = result {
                        self.kill_error(error.to_string(), fds);
                        errors += 1;
                    }
                    continue;
                }
                if let Some(job) = self
                    .jobs
                    .entries
                    .values()
                    .chain(self.substitutions.entries.values())
                    .find(|j| j.pid == pid.unsigned_abs())
                    && cfg!(windows)
                {
                    job.signal(sig).map_err(Into::into)
                } else {
                    platform::send_signal(pid, sig).map_err(Into::into)
                }
            } else {
                Err(Fault::error(format!("invalid pid: {target}")))
            };
            if let Err(error) = result {
                self.kill_error(error.message, fds);
                errors += 1;
            }
        }
        Ok(if errors < 126 { errors } else { 1 })
    }
    fn kill_error(&mut self, message: String, fds: &Descriptors) {
        self.report_at(
            Fault {
                builtin: Some("kill"),
                ..Fault::error(message)
            },
            fds,
            self.line,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Finished(u32, i32);
    struct Controlled {
        pid: u32,
        state: Mutex<JobState>,
        signals: Arc<Mutex<Vec<i32>>>,
    }
    impl JobBackend for Controlled {
        fn pid(&self) -> u32 {
            self.pid
        }
        fn event(&self, block: bool) -> io::Result<Option<JobState>> {
            Ok(Some(if block {
                JobState::Done(0)
            } else {
                *self.state.lock().unwrap()
            }))
        }
        fn signal(&self, sig: i32) -> io::Result<()> {
            self.signals.lock().unwrap().push(sig);
            let mut state = self.state.lock().unwrap();
            *state = match sig {
                18 => JobState::Running,
                19 => JobState::Stopped(sig),
                0 => *state,
                sig => JobState::Done(128 + sig),
            };
            Ok(())
        }
    }
    #[test]
    fn notified_jobs_release_text_and_keep_only_recent_wait_statuses() {
        let log = Arc::new(tempfile::tempfile().unwrap());
        let fds = Descriptors::from([(2, Some(log.clone()))]);
        let mut session =
            Interactive::with_io(env::current_dir().unwrap(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.options.insert("monitor");
        sh.options.insert("interactive");
        for n in 0..=SAVED_STATUSES {
            sh.jobs.insert(
                Path::new("work"),
                "finished".into(),
                Box::new(Finished(1000 + n as u32, 7)),
                JobState::Running,
            );
            sh.notify_jobs(&fds);
        }
        let length = log.metadata().unwrap().len();
        assert!(length > 0);
        sh.notify_jobs(&fds);
        assert_eq!(log.metadata().unwrap().len(), length);
        assert_eq!(sh.jobs.count(), 0);
        assert_eq!(sh.jobs.recent.len(), SAVED_STATUSES);
        assert!(sh.jobs.recent_job("1000").is_none());
        assert!(sh.jobs.recent_job("%0").is_none());
        assert_eq!(
            sh.job_builtin("wait", &[b"1001".to_vec()], &fds).unwrap(),
            7
        );
        assert_eq!(sh.job_builtin("wait", &[b"%1".to_vec()], &fds).unwrap(), 7);
        assert!(sh.jobs.recent_job("1001").is_none());
        assert!(sh.jobs.recent_job("%1").is_none());
    }
    #[test]
    fn job_builtins_filter_resume_wait_and_disown() {
        use tempfile::tempfile;
        let fds = (0..3)
            .map(|n| (n, Some(Arc::new(tempfile().unwrap()))))
            .collect();
        let mut session = Interactive::with_io(env::current_dir().unwrap(), fds, false).unwrap();
        let shell = &mut session.shell;
        shell.options.insert("monitor");
        let fds = &session.fds;
        let signals = Arc::new(Mutex::new(Vec::new()));
        for (pid, state, name) in [
            (30, JobState::Stopped(19), "first"),
            (31, JobState::Running, "second"),
        ] {
            shell.jobs.insert(
                Path::new("launch"),
                name.into(),
                Box::new(Controlled {
                    pid,
                    state: Mutex::new(state),
                    signals: signals.clone(),
                }),
                state,
            );
        }
        assert!(shell.warn_jobs(fds).unwrap());
        assert!(!shell.warn_jobs(fds).unwrap());
        shell.job_warning_delay = 0;
        assert_eq!(
            shell.job_builtin("jobs", &[b"-sd".to_vec()], fds).unwrap(),
            0
        );
        assert!(!shell.warn_jobs(fds).unwrap());
        let mut output = String::new();
        let mut file = platform::file(fds, 1).unwrap();
        file.rewind().unwrap();
        file.read_to_string(&mut output).unwrap();
        assert!(output.ends_with("(pwd : launch)\n"), "{output}");
        assert!(
            output.contains("suspended") && output.contains("first") && !output.contains("second")
        );
        shell.job_builtin("bg", &[b"%-".to_vec()], fds).unwrap();
        shell
            .job_builtin("disown", &[b"-h".to_vec(), b"%second".to_vec()], fds)
            .unwrap();
        shell.hangup_jobs(fds);
        assert_eq!(
            shell.job_builtin("wait", &[b"-n".to_vec()], fds).unwrap(),
            129
        );
        shell
            .job_builtin("disown", &[b"-ar".to_vec()], fds)
            .unwrap();
        assert!(shell.jobs.entries.is_empty());
        assert_eq!(*signals.lock().unwrap(), [18, 1]);
        assert_eq!(
            shell.job_builtin("wait", &[b"-n".to_vec()], fds).unwrap(),
            127
        );
    }
    impl JobBackend for Finished {
        fn pid(&self) -> u32 {
            self.0
        }
        fn event(&self, _: bool) -> io::Result<Option<JobState>> {
            Ok(Some(JobState::Done(self.1)))
        }
        fn signal(&self, _: i32) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn signal_notifications_distinguish_signals_from_exit_codes() {
        assert_eq!(JobState::Signaled(15).exit_status(), Some(143));
        assert_eq!(state_name(JobState::Signaled(15)), "terminated");
        assert_eq!(state_name(JobState::Done(143)), "exit 143");
    }

    #[test]
    fn jobspecs_track_recency_when_numbers_are_reused() {
        let mut table = Table::default();
        for (id, name) in ["sleep 2", "sleep 1", "cat"].into_iter().enumerate() {
            table.insert(
                Path::new("."),
                name.into(),
                Box::new(Finished(id as u32 + 80, 7)),
                JobState::Running,
            );
        }
        assert!(table.resolve("%sleep").is_err());
        for (spec, id) in [
            ("%", 3),
            ("%%", 3),
            ("%+", 3),
            ("%-", 2),
            ("%cat", 3),
            ("%?p 1", 2),
            ("%1", 1),
            ("82", 3),
        ] {
            assert_eq!(table.resolve(spec).unwrap(), id);
        }
        table.remove(2);
        table.insert(
            Path::new("."),
            "new".into(),
            Box::new(Finished(99, 19)),
            JobState::Running,
        );
        assert_eq!(table.resolve("%%").unwrap(), 2);
        assert_eq!(table.resolve("%-").unwrap(), 3);
        let job = &table.entries[&2];
        assert_eq!(job.state(false).unwrap(), JobState::Done(19));
        assert_eq!(job.state(true).unwrap(), JobState::Done(19));
    }
}

#[cfg(test)]
#[test]
fn asynchronous_substitution_ignores_terminal_signals_and_only_detaches_a_tty() {
    let dir = tempfile::tempdir().unwrap();
    let mut fds = Descriptors::new();
    let original = Arc::new(tempfile::tempfile().unwrap());
    fds.insert(0, Some(original.clone()));
    for (monitor, tty) in [(true, true), (false, false)] {
        substitution_stdin(&mut fds, monitor, tty).unwrap();
        assert!(Arc::ptr_eq(fds[&0].as_ref().unwrap(), &original));
    }
    substitution_stdin(&mut fds, false, true).unwrap();
    assert!(!Arc::ptr_eq(fds[&0].as_ref().unwrap(), &original));
    assert_eq!(platform::file(&fds, 0).unwrap().read(&mut [0]).unwrap(), 0);
    let mut session = Interactive::with_io(dir.path().into(), fds, false).unwrap();
    session
        .shell
        .evaluate(
            b"TRAPINT() { :; }; TRAPQUIT() { :; }",
            "test",
            &Descriptors::new(),
        )
        .unwrap();
    let mut child = session.shell.subshell(false);
    child.ignore_substitution_signals().unwrap();
    for sig in ["INT", "QUIT"] {
        assert_eq!(
            child.traps.get(sig).map(Vec::as_slice),
            Some(b"".as_slice())
        );
    }
    #[cfg(unix)]
    {
        let env = child.child_environment();
        assert!(env.ignore_interrupt && env.ignore_quit);
    }
    for sig in [b"TRAPINT".as_slice(), b"TRAPQUIT"] {
        assert!(!child.functions.contains_key(sig));
        assert!(session.shell.functions.contains_key(sig));
    }
}

#[cfg(test)]
mod substitution_routes {
    use super::*;
    const SCRIPT: &[u8] = b"true <&0 || exit 17; trap >&9; print -r -- ${+functions[TRAPINT]}:${+functions[TRAPQUIT]} >&9";
    const EXPECTED: &str = "trap -- '' INT\ntrap -- '' QUIT\n0:0\n";

    fn parent() -> Interactive {
        let mut session =
            Interactive::with_io(env::current_dir().unwrap(), Descriptors::new(), false).unwrap();
        let sh = &mut session.shell;
        sh.host = None;
        sh.options.remove("monitor");
        sh.worker = Some("unused".into());
        sh.environment.substitution_tty = Some(true);
        sh.evaluate(
            b"TRAPINT() { :; }; TRAPQUIT() { :; }",
            "test",
            &Descriptors::new(),
        )
        .unwrap();
        session
    }

    fn check_output(mut file: &std::fs::File) {
        file.rewind().unwrap();
        let mut output = String::new();
        file.read_to_string(&mut output).unwrap();
        assert_eq!(output, EXPECTED);
    }

    fn check_spawned_route(editor: bool) {
        let mut shell = parent();
        let sh = &mut shell.shell;
        sh.owns_process = false; // Select the spawn route on Unix too.
        let capture = Arc::new(tempfile::tempfile().unwrap());
        let fds = Descriptors::from([(9, Some(capture.clone()))]);
        #[cfg(unix)]
        let sibling = {
            use std::os::fd::AsRawFd;
            let file =
                platform::substitution_fd(&capture, &Descriptors::from([(32, None)])).unwrap();
            let fd = file.as_raw_fd();
            sh.substitution_pipes.push(Arc::new(file));
            fd
        };
        sh.environment.worker_probe = Some(Arc::new(move |args, _, fds, env, launch| {
            #[cfg(unix)]
            {
                assert!(fds.get(&sibling).is_some_and(Option::is_some));
                assert!(env.ignore_interrupt && env.ignore_quit);
                assert!(matches!(launch, platform::Launch::Inherited));
            }
            #[cfg(windows)]
            {
                let _ = env;
                assert!(matches!(launch, platform::Launch::Group));
            }
            assert_eq!(platform::file(fds, 0).unwrap().read(&mut [0]).unwrap(), 0);
            let fd = args[1].to_str().unwrap().parse().unwrap();
            assert_eq!(execute_worker_with(fd, fds.clone(), false).unwrap(), 0);
            Err(io::Error::other("simulated worker launch"))
        }));
        if editor {
            #[cfg(windows)]
            {
                // Closing the writer at the simulated process boundary also
                // synchronizes the capture with the launcher's completion.
                let mut reader = sh.editor_substitution(SCRIPT, &fds).unwrap();
                reader.read_to_end(&mut Vec::new()).unwrap();
            }
        } else {
            let script = SCRIPT;
            #[cfg(unix)]
            let script = &[format!("true <&{sibling} || exit 18; ").as_bytes(), script].concat();
            let error = sh.substitution_reader(script, &fds).unwrap_err();
            assert!(error.message.contains("simulated worker launch"));
        }
        check_output(&capture);
        assert!(sh.functions.contains_key(b"TRAPINT".as_slice()));
    }

    #[test]
    fn spawned_substitution_carries_the_launch_dispositions_and_worker_mode() {
        check_spawned_route(false);
    }

    #[test]
    fn substitution_worker_closes_an_unrequested_inherited_descriptor() {
        let mut session = parent();
        let sh = &mut session.shell;
        sh.environment.worker_probe = Some(Arc::new(|args, _, fds, _, _| {
            let state = args[1].to_str().unwrap().parse().unwrap();
            let mut inherited = fds.clone();
            inherited.insert(31, inherited[&9].clone());
            assert_eq!(execute_worker_with(state, inherited, false).unwrap(), 0);
            Err(io::Error::other("simulated worker launch"))
        }));
        let log = Arc::new(tempfile::tempfile().unwrap());
        let fds = Descriptors::from([(9, Some(log.clone()))]);
        let error = sh
            .substitution_reader(b"print leaked >&31; print kept >&9", &fds)
            .unwrap_err();
        assert!(error.message.contains("simulated worker launch"));
        log.as_ref().rewind().unwrap();
        let mut output = String::new();
        log.as_ref().read_to_string(&mut output).unwrap();
        assert_eq!(output, "kept\n");
    }

    #[test]
    fn substitution_trap_listing_matches_zsh_entersubsh() {
        // zsh -f: trap '' HUP INT QUIT TERM ZERR; trap ':' USR1; cat <(trap)
        // MONITOR controls the new terminal ignores independently of POSIXTRAPS.
        const POSIX: &str =
            "trap -- '' HUP\ntrap -- '' INT\ntrap -- '' QUIT\ntrap -- '' TERM\ntrap -- '' ZERR\n";
        for (monitor, posix, expected) in [
            (false, true, POSIX),
            (true, true, POSIX),
            (
                false,
                false,
                "trap -- '' INT\ntrap -- '' QUIT\ntrap -- '' ZERR\n",
            ),
            (true, false, "trap -- '' ZERR\n"),
        ] {
            for fork in [false].into_iter().chain(cfg!(unix).then_some(true)) {
                let mut session = parent();
                let sh = &mut session.shell;
                sh.owns_process = fork;
                #[cfg(unix)]
                platform::SIMULATE_FORK.set(fork);
                sh.evaluate(
                    b"trap '' HUP INT QUIT TERM ZERR; trap ':' USR1",
                    "test",
                    &Descriptors::new(),
                )
                .unwrap();
                if posix {
                    sh.options.insert("posixtraps");
                }
                if monitor {
                    sh.options.insert("monitor");
                }
                sh.environment.worker_probe = Some(Arc::new(|args, _, fds, _, _| {
                    let fd = args[1].to_str().unwrap().parse().unwrap();
                    assert_eq!(execute_worker_with(fd, fds.clone(), false).unwrap(), 0);
                    Err(io::Error::other("simulated worker launch"))
                }));
                let log = Arc::new(tempfile::tempfile().unwrap());
                let fds = Descriptors::from([(9, Some(log.clone()))]);
                let error = sh.substitution_reader(b"trap >&9", &fds).unwrap_err();
                assert!(error.message.contains("simulated"), "{}", error.message);
                let mut out = String::new();
                log.as_ref().rewind().unwrap();
                log.as_ref().read_to_string(&mut out).unwrap();
                assert_eq!(out, expected, "monitor={monitor} posix={posix} fork={fork}");
                assert!(sh.traps.contains_key("TERM"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn cold_editor_launch_carries_the_async_worker_mode_and_null_input() {
        check_spawned_route(true);
    }

    #[cfg(windows)]
    #[test]
    fn standby_substitution_carries_the_async_worker_mode_through_restore() {
        let mut shell = parent();
        let sh = &mut shell.shell;
        sh.owns_process = true;
        let capture = Arc::new(tempfile::tempfile().unwrap());
        let output = capture.clone();
        let job = standby::Baseline::capture(sh)
            .job(sh, SCRIPT)
            .unwrap()
            .unwrap();
        let (done, completed) = std::sync::mpsc::channel();
        sh.environment.worker_probe = Some(Arc::new(move |args, _, fds, _, launch| {
            assert!(matches!(launch, platform::Launch::Group));
            let mut fds = fds.clone();
            let mut control = tempfile::tempfile().unwrap();
            write_field_to_file(&mut control, &job);
            fds.insert(10, Some(Arc::new(control)));
            fds.insert(9, Some(output.clone()));
            assert_eq!(platform::file(&fds, 0).unwrap().read(&mut [0]).unwrap(), 0);
            let fd = args[1].to_str().unwrap().parse().unwrap();
            let done = done.clone();
            thread::spawn(move || done.send(execute_worker_with(fd, fds, false)).unwrap());
            Ok(platform::Child::test_process())
        }));
        let (_standby, launch) = sh.plan_standby(&Descriptors::new()).unwrap();
        launch().unwrap();
        assert_eq!(
            completed
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            0
        );
        check_output(&capture);
    }

    #[cfg(windows)]
    fn write_field_to_file(file: &mut std::fs::File, job: &[u8]) {
        file.write_all(&(job.len() as u32).to_le_bytes()).unwrap();
        file.write_all(job).unwrap();
        file.rewind().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn forked_substitution_removes_inherited_trap_functions() {
        let mut shell = parent();
        let sh = &mut shell.shell;
        sh.owns_process = true;
        let output = Arc::new(tempfile::tempfile().unwrap());
        let fds = Descriptors::from([(9, Some(output.clone()))]);
        platform::SIMULATE_FORK.set(true);
        let error = sh.substitution_reader(SCRIPT, &fds).unwrap_err();
        assert!(error.message.contains("simulated substitution fork"));
        check_output(&output);
    }
}
