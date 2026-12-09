//! A one-shot process substitution with its state restored while ZLE is idle.
//! The control pipe reaches EOF on cancellation, including parent shutdown.
use super::*;
use std::{fs::File, sync::mpsc};

struct Worker {
    process: platform::Child,
    control: File,
}

pub(in crate::jobs) struct Baseline {
    state: WorkerState,
    environment: platform::Environment,
    cwd: PathBuf,
    group: bool,
}
impl Baseline {
    pub(super) fn capture(sh: &Shell<'_>) -> Self {
        Self {
            state: WorkerState::capture(sh),
            environment: sh.environment.clone(),
            cwd: sh.cwd.clone(),
            group: sh.options.contains("monitor"),
        }
    }

    fn compatible(&self, sh: &Shell<'_>) -> bool {
        !(self.cwd != sh.cwd
            || !self.environment.same_values(&sh.environment)
            || self.group != sh.options.contains("monitor")
            || !self.state.functions.same(&sh.functions)
            || self.state.aliases != sh.aliases
            || self.state.global_aliases != sh.global_aliases
            || self.state.named_dirs != sh.named_dirs
            || self.state.automatic_fpath != sh.automatic_fpath
            || self.state.ignore_interrupt != sh.traps.get("INT").is_some_and(Vec::is_empty)
            || self.state.ignore_quit != sh.traps.get("QUIT").is_some_and(Vec::is_empty))
    }

    pub(super) fn job(&self, sh: &Shell<'_>, source: &[u8]) -> io::Result<Option<Vec<u8>>> {
        if !self.compatible(sh) {
            return Ok(None);
        }
        let mut job = vec![0; 4]; // Transferred descriptor count, filled at dispatch.
        for n in [sh.last_pid, sh.last as u32, sh.subshell_level + 1] {
            job.extend(n.to_le_bytes());
        }
        write_field(&mut job, sh.eval_context.join(":").as_bytes())?;
        write_field(&mut job, &sh.invocation_name)?;
        write_field(&mut job, &sh.argzero)?;
        write_field(
            &mut job,
            &sh.options
                .iter()
                .map(str::as_bytes)
                .filter(|s| !matches!(*s, b"interactive" | b"monitor" | b"zle"))
                .collect::<Vec<_>>()
                .join(&0),
        )?;
        if self.state.history.same_entries(&sh.history) {
            write_field(&mut job, &[])?;
        } else {
            write_field(&mut job, &sh.history.encode_entries()?)?;
        }
        let mut positional = vec![];
        for value in &sh.positional {
            write_field(&mut positional, value)?;
        }
        write_field(&mut job, &positional)?;
        let mut reset = vec![];
        self.state.variables.changes(&sh.variables, |name, _| {
            write_field(&mut reset, name.as_bytes())
        })?;
        write_field(&mut job, &reset)?;
        let mut prelude = vec![];
        sh.variables.changes(&self.state.variables, |name, p| {
            if params::identifier(name) {
                prelude.extend(p.declaration(name, false, "typeset", None));
                prelude.push(b'\n');
            }
            Ok(())
        })?;
        write_field(&mut job, &prelude)?;
        job.extend(source);
        Ok(Some(job))
    }
}
pub(crate) struct Standby {
    base: Arc<Baseline>,
    fds: BTreeMap<i32, std::sync::Weak<File>>,
    ready: Mutex<mpsc::Receiver<Worker>>,
    warmed: Mutex<Option<Worker>>,
    pipe: Mutex<Option<(File, Arc<File>)>>,
}

impl Shell<'_> {
    pub(crate) fn prepare_substitution(&mut self, fds: &Descriptors) {
        let Some((standby, launch)) = self.plan_standby(fds) else {
            return;
        };
        if thread::Builder::new()
            .name("zeta-standby".into())
            .spawn(launch)
            .is_ok()
        {
            self.standby.push_back(Arc::new(standby));
        }
    }

    pub(super) fn plan_standby(
        &self,
        fds: &Descriptors,
    ) -> Option<(Standby, impl FnOnce() -> io::Result<()> + Send + use<>)> {
        if self.standby.len() >= 2 || !self.owns_process || self.subshell_level != 0 {
            return None;
        }
        let exe = self.worker.clone()?;
        // Never keep an unrelated pipe or a redirected file open in an idle child.
        use std::io::IsTerminal;
        let mut inherited = fds.clone();
        // Transfer additional descriptors at dispatch. Idle children never
        // extend the lifetime of a handler pipe or a redirected file.
        inherited.retain(|fd, _| *fd <= 2);
        if inherited
            .iter()
            .any(|(&fd, f)| fd != 1 && f.as_ref().is_some_and(|f| !f.is_terminal()))
        {
            return None;
        }
        key_span!("worker", b"prepare standby");
        let base = Arc::new(Baseline::capture(self));
        let snapshot = base.clone();
        let env = self.child_environment();
        let cwd = self.cwd.clone();
        let group = base.group;
        let descriptors = inherited
            .iter()
            .filter_map(|(&fd, f)| (fd != 1).then_some((fd, Arc::downgrade(f.as_ref()?))))
            .collect();
        let (tx, rx) = mpsc::channel();
        let (output, writer) = platform::pipe().ok()?;
        let writer = Arc::new(writer);
        inherited.insert(1, Some(writer.clone()));
        let spawn = move || -> io::Result<()> {
            let terminal = substitution_terminal(&inherited, &env);
            substitution_stdin(&mut inherited, group, terminal)?;
            let (reader, control) = platform::pipe()?;
            let (mut ready, acknowledge) = platform::pipe()?;
            let ctrl = 10i32;
            inherited.insert(ctrl, Some(Arc::new(reader)));
            let mut packet = tempfile::tempfile()?;
            packet.write_all(&[if group { STANDBY } else { ASYNC_STANDBY }])?;
            packet.write_all(&ctrl.to_le_bytes())?;
            let ack_fd = 12i32;
            packet.write_all(&ack_fd.to_le_bytes())?;
            inherited.insert(ack_fd, Some(Arc::new(acknowledge)));
            snapshot
                .state
                .write(&mut packet, !group)
                .map_err(|e| io::Error::other(e.message))?;
            packet.rewind()?;
            inherited.insert(11, Some(Arc::new(packet)));
            let process = platform::spawn(
                exe.as_os_str(),
                &[OsStr::new("--zeta-worker"), OsStr::new("11")],
                &cwd,
                &inherited,
                &env,
                platform::Launch::Group,
            )?;
            drop(inherited);
            // The child has finished restoring the baseline and owns its
            // control pipe. EOF here sends dispatch to the ordinary launcher.
            let mut ack = [0];
            ready.read_exact(&mut ack)?;
            let _ = tx.send(Worker { process, control });
            Ok(())
        };
        Some((
            Standby {
                base,
                fds: descriptors,
                ready: Mutex::new(rx),
                warmed: Mutex::new(None),
                pipe: Mutex::new(Some((output, writer))),
            },
            spawn,
        ))
    }
}

pub(crate) type LaunchingSubstitution = std::sync::OnceLock<platform::Child>;

impl Shell<'_> {
    pub(crate) fn warm_prompt_substitution(&mut self, fds: &Descriptors) {
        let mut pool = std::mem::take(&mut self.standby);
        pool.retain(|s| s.base.compatible(self) && s.matches_fds(fds));
        self.standby = pool;
        if self.standby.is_empty() {
            self.prepare_substitution(fds);
        }
        // Charge initial restoration to prompt startup. A broken or unresponsive
        // launcher must not prevent the interactive shell from reaching ZLE.
        if let Some(s) = self.standby.front() {
            s.warm(true);
        }
    }

    pub(super) fn signal_editor_substitution(&self, pid: u32, sig: i32) -> Option<io::Result<()>> {
        self.launching_substitutions
            .iter()
            .filter_map(|s| s.get())
            .find(|c| c.pid() == pid)
            .map(|c| c.signal(sig))
    }

    pub(super) fn editor_substitution(&mut self, code: &[u8], fds: &Descriptors) -> Result<File> {
        self.launching_substitutions.retain(|slot| {
            slot.get().map_or_else(
                || Arc::strong_count(slot) > 1,
                |child| matches!(child.event(false), Ok(None)),
            )
        });
        // Do not let an incompatible or dead older snapshot displace a
        // compatible ready one. A widget may have changed functions or cwd.
        let mut pool = std::mem::take(&mut self.standby);
        pool.retain(|s| s.matches_fds(fds) && s.base.compatible(self));
        let preferred = pool.iter().position(|s| s.warm(false)).unwrap_or(0);
        let selected = pool.remove(preferred);
        self.standby = pool;
        let request = selected.and_then(|standby| {
            let job = standby.job(self, code, fds)?;
            let pipe = standby.pipe.lock().unwrap().take()?;
            Some((pipe, (standby, job)))
        });
        let extra: Vec<_> = fds
            .iter()
            .filter_map(|(&fd, f)| (fd > 2).then_some((fd, f.as_ref()?.clone())))
            .collect();
        let ((reader, writer), request) = match request {
            Some(((reader, writer), (standby, job))) => {
                if let Some(worker) = standby.warmed.lock().unwrap().take()
                    && let Some(child) = worker.start_editor(&job, &extra, None)
                {
                    self.substitution_child(child);
                    return Ok(reader);
                }
                ((reader, writer), Some((standby, job)))
            }
            None => {
                let (reader, writer) = platform::pipe()?;
                ((reader, Arc::new(writer)), None)
            }
        };
        let group = self.options.contains("monitor");
        let slot = Arc::new(LaunchingSubstitution::new());
        let mut launch = WorkerLaunch::capture(self, !group)?;
        launch.env.launch_slot = Some(slot.clone());
        let mut inherited = fds.clone();
        inherited.insert(1, Some(writer));
        substitution_stdin(
            &mut inherited,
            group,
            substitution_terminal(fds, &self.environment),
        )?;
        let code = code.to_owned();
        let target = slot.clone();
        thread::Builder::new()
            .name("zeta-substitution".into())
            .spawn(move || {
                let err = inherited.get(&2).cloned().flatten();
                let result = match request.and_then(|(standby, job)| {
                    standby.ready.lock().unwrap().recv().ok()?.start_editor(
                        &job,
                        &extra,
                        Some(&target),
                    )
                }) {
                    Some(child) => Ok(child),
                    None => launch.spawn(&code, inherited, platform::Launch::Group, None),
                };
                match result {
                    Ok(_) => {}
                    Err(fault) => {
                        if let Some(err) = err {
                            let _ =
                                writeln!(&*err, "zeta: process substitution: {}", fault.message);
                        }
                    }
                }
            })?;
        self.launching_substitutions.push(slot);
        Ok(reader)
    }
}

impl Standby {
    fn warm(&self, prompt: bool) -> bool {
        let mut warmed = self.warmed.lock().unwrap();
        if warmed.is_none() {
            let rx = self.ready.lock().unwrap();
            *warmed = if prompt {
                rx.recv_timeout(Duration::from_millis(100)).ok()
            } else {
                rx.try_recv().ok()
            };
        }
        warmed.is_some()
    }

    fn matches_fds(&self, fds: &Descriptors) -> bool {
        let stdio = fds
            .iter()
            .filter_map(|(&fd, f)| ((0..=2).contains(&fd) && fd != 1).then_some((fd, f.as_ref()?)));
        stdio
            .map(|(fd, file)| (fd, Arc::as_ptr(file)))
            .eq(self.fds.iter().map(|(&fd, f)| (fd, f.as_ptr())))
    }
    fn job(&self, sh: &Shell<'_>, code: &[u8], fds: &Descriptors) -> Option<Vec<u8>> {
        if !self.matches_fds(fds) {
            return None;
        }
        self.base.job(sh, code).ok()?
    }
}

impl Worker {
    fn start_editor(
        mut self,
        job: &[u8],
        extra: &[(i32, Arc<File>)],
        target: Option<&LaunchingSubstitution>,
    ) -> Option<platform::Child> {
        key_span!("worker", b"dispatch standby");
        let mut packet;
        let job = if extra.is_empty() {
            job
        } else {
            packet = Vec::with_capacity(job.len() + extra.len() * 12);
            packet.extend(u32::try_from(extra.len()).ok()?.to_le_bytes());
            for (fd, file) in extra {
                packet.extend(fd.to_le_bytes());
                packet.extend((self.process.copy_fd(file).ok()? as u64).to_le_bytes());
            }
            packet.extend(&job[4..]);
            &packet
        };
        if !send_job(&self.process, &mut self.control, job) {
            return None;
        }
        // run_job reads through EOF. Publish before closing the control writer.
        if let Some(target) = target {
            let _ = target.set(self.process.clone());
        }
        Some(self.process)
    }
}
fn send_job(child: &dyn JobBackend, control: &mut impl Write, job: &[u8]) -> bool {
    // An incomplete frame must never evaluate a prefix of the source on EOF.
    let Ok(length) = u32::try_from(job.len()) else {
        return false;
    };
    matches!(child.event(false), Ok(None))
        && control.write_all(&length.to_le_bytes()).is_ok()
        && control.write_all(job).is_ok()
        && matches!(child.event(false), Ok(None))
}

pub(super) fn run_job(
    sh: &mut Shell<'_>,
    mut fds: Descriptors,
    control: &File,
    shell_pid: u32,
) -> io::Result<i32> {
    let mut job = vec![];
    (&*control).read_to_end(&mut job)?;
    if job.is_empty() {
        return Ok(0);
    }
    key_span!("worker", b"evaluate dispatched job");
    let mut frame = job.as_slice();
    let mut bytes = read_field(&mut frame)?;
    if !frame.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let count = read_number(&mut bytes)?;
    for _ in 0..count {
        let fd = read_number(&mut bytes)? as i32;
        let mut handle = [0; 8];
        bytes.read_exact(&mut handle)?;
        fds.insert(
            fd,
            Some(Arc::new(platform::receive_fd(
                u64::from_le_bytes(handle) as usize
            )?)),
        );
    }
    let last_pid = read_number(&mut bytes)?;
    let last = read_number(&mut bytes)? as i32;
    let level = read_number(&mut bytes)?;
    let contexts = read_field(&mut bytes)?;
    let invocation = read_field(&mut bytes)?;
    let zero = read_field(&mut bytes)?;
    let options = read_field(&mut bytes)?;
    let history = read_field(&mut bytes)?;
    let mut positional = read_field(&mut bytes)?;
    let mut reset = read_field(&mut bytes)?;
    let changes = read_field(&mut bytes)?;
    while !reset.is_empty() {
        sh.variables
            .remove(std::str::from_utf8(read_field(&mut reset)?).map_err(io::Error::other)?);
    }
    if !changes.is_empty() {
        let aliases = std::mem::take(&mut sh.aliases);
        let global = std::mem::take(&mut sh.global_aliases);
        sh.evaluate(changes, "zsh", &fds)
            .map_err(|e| io::Error::other(e.message))?;
        sh.aliases = aliases;
        sh.global_aliases = global;
    }
    if !history.is_empty() {
        sh.history.restore_entries(history)?;
    }
    sh.positional.clear();
    while !positional.is_empty() {
        sh.positional.push(read_field(&mut positional)?.into());
    }
    sh.options = options
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    sh.eval_context = String::from_utf8_lossy(contexts)
        .split(':')
        .map(str::to_owned)
        .collect();
    sh.invocation_name = invocation.into();
    sh.argzero = zero.into();
    sh.owns_process = true;
    sh.shell_pid = shell_pid;
    sh.last_pid = last_pid;
    sh.last = last;
    sh.subshell_level = level;
    let source = zeta_parse::decode_source(bytes);
    let script = zeta_parse::parse(&source).map_err(|e| io::Error::other(e.message))?;
    Ok(run(&script, &source, "zsh", &mut sh.state, fds).last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_dispatches_ready_and_in_flight_workers_with_live_handler_fds() {
        for ready in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let mut session =
                Interactive::with_io(tmp.path().into(), Descriptors::new(), false).unwrap();
            let sh = &mut session.shell;
            sh.worker = Some("simulated".into());
            sh.owns_process = true;
            let (tx, rx) = mpsc::channel();
            let rx = Mutex::new(rx);
            let (started, start) = mpsc::channel();
            let (done, completed) = mpsc::channel();
            sh.environment.worker_probe = Some(Arc::new(move |args, fds, _, _| {
                assert_eq!(args[1], "11", "unexpected cold launch");
                assert!(!fds.contains_key(&17), "idle worker owns a handler");
                started.send(()).unwrap();
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                let fds = fds.clone();
                let done = done.clone();
                thread::spawn(move || {
                    done.send(execute_worker_with(11, fds, false)).unwrap();
                });
                Ok(platform::Child::test_process())
            }));
            let handler = Arc::new(tempfile::tempfile().unwrap());
            let fds = Descriptors::from([(17, Some(handler.clone()))]);
            sh.fd_handlers.insert(17, (b"handler".to_vec(), false));
            sh.prepare_substitution(&fds);
            start.recv_timeout(Duration::from_secs(3)).unwrap();
            if ready {
                tx.send(()).unwrap();
                assert!(sh.standby[0].warm(true));
            }
            let mut output = sh
                .editor_substitution(b"print -u17 handed; print restored", &fds)
                .unwrap();
            if !ready {
                assert_eq!(sh.launching_substitutions.len(), 1);
                // The launcher is held behind tx. An unrelated kill must return
                // while it is held, and cannot consume or cancel the pending launch.
                assert!(sh.signal_editor_substitution(123, 0).is_none());
                tx.send(()).unwrap();
            } else {
                assert!(sh.launching_substitutions.is_empty());
            }
            let status = completed
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(status, 0);
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"restored\n");
            bytes.clear();
            (&*handler).rewind().unwrap();
            (&*handler).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"handed\n");
        }
    }
    #[test]
    fn dead_workers_and_closed_control_pipes_decline_dispatch() {
        struct Stub(Option<JobState>);
        impl JobBackend for Stub {
            fn pid(&self) -> u32 {
                1
            }
            fn event(&self, _: bool) -> io::Result<Option<JobState>> {
                Ok(self.0)
            }
            fn signal(&self, _: i32) -> io::Result<()> {
                unreachable!()
            }
        }
        for (status, broken) in [
            (None, true),
            (Some(JobState::Done(1)), false),
            (None, false),
        ] {
            let (reader, writer) = platform::pipe().unwrap();
            let mut reader = (!broken).then_some(reader);
            let mut writer = writer;
            let accepted = send_job(&Stub(status), &mut writer, b"echo ready");
            drop(writer);
            assert_eq!(accepted, status.is_none() && !broken);
            if let Some(reader) = &mut reader {
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes).unwrap();
                if accepted {
                    assert!(
                        read_field(&mut bytes.as_slice())
                            .unwrap()
                            .ends_with(b"echo ready")
                    );
                } else {
                    assert!(bytes.is_empty());
                }
            }
        }
    }

    #[test]
    fn standby_preparation_defers_packet_encoding_until_launch() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;
        sh.owns_process = true;
        sh.worker = Some(dir.path().join("unused"));
        sh.automatic_fpath = Arc::new(HashSet::from([PathBuf::from("invalid\"component")]));
        let (_, launch) = sh.plan_standby(&fds).unwrap();
        let expected = env::join_paths(sh.automatic_fpath.iter())
            .unwrap_err()
            .to_string();
        assert_eq!(launch().unwrap_err().to_string(), expected);
    }

    #[test]
    fn standby_snapshot_shares_variables_until_the_next_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            Interactive::with_io(dir.path().into(), Descriptors::new(), false).unwrap();
        let sh = &mut session.shell;
        let base = Baseline::capture(sh);
        let name = "ZSH_VERSION";
        let untouched = base.state.variables.get(name).unwrap();
        sh.variables.remove("OSTYPE");
        assert!(std::ptr::eq(sh.variables.get(name).unwrap(), untouched));
        sh.variables.get_mut(name).unwrap().data = Data::Scalar(b"changed".to_vec());
        assert!(sh.variables.get(name) != Some(untouched));
        assert!(base.state.variables.contains_key("OSTYPE"));
    }

    #[test]
    fn standby_job_restores_deltas_and_rejects_a_different_function_table() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let parent = &mut session.shell;
        parent
            .evaluate(b"to_remove=x; value=old; f() { :; }", "test", &fds)
            .unwrap();
        let mut child = parent.subshell(false);
        let base = Baseline::capture(parent);
        parent
            .evaluate(
                b"unset to_remove; value=new; set -- one two; print -s remembered",
                "test",
                &fds,
            )
            .unwrap();
        parent.last_pid = 777;
        let job = base
            .job(
                parent,
                b"[[ -z $to_remove && $value = new && $2 = two && $! = 777 ]]",
            )
            .unwrap()
            .unwrap();
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&(job.len() as u32).to_le_bytes()).unwrap();
        file.write_all(&job).unwrap();
        file.rewind().unwrap();
        assert_eq!(
            run_job(&mut child, fds.clone(), &file, parent.shell_pid).unwrap(),
            0
        );
        assert_eq!(child.history.entries(), parent.history.entries());
        parent.evaluate(b"f() { return 2; }", "test", &fds).unwrap();
        assert!(base.job(parent, b":").unwrap().is_none());
    }
}
