//! A one-shot process substitution with its state restored while ZLE is idle.
//! The control pipe reaches EOF on cancellation, including parent shutdown.
use super::*;
use std::{fs::File, sync::mpsc};

struct Worker<P> {
    process: P,
    output: File,
    control: File,
}

pub(in crate::jobs) struct Baseline {
    state: WorkerState,
    environment: platform::Environment,
    cwd: PathBuf,
    group: bool,
}
impl Baseline {
    fn capture(sh: &Shell<'_>) -> Self {
        Self {
            state: WorkerState::capture(sh),
            environment: sh.environment.clone(),
            cwd: sh.cwd.clone(),
            group: sh.options.contains("monitor"),
        }
    }

    fn job(&self, sh: &Shell<'_>, source: &[u8]) -> io::Result<Option<Vec<u8>>> {
        if self.cwd != sh.cwd
            || !self.environment.same_values(&sh.environment)
            || self.group != sh.options.contains("monitor")
            || !self.state.functions.same(&sh.functions)
            || self.state.aliases != sh.aliases
            || self.state.global_aliases != sh.global_aliases
            || self.state.named_dirs != sh.named_dirs
            || self.state.automatic_fpath != sh.automatic_fpath
            || self.state.ignore_interrupt != sh.traps.get("INT").is_some_and(Vec::is_empty)
            || self.state.ignore_quit != sh.traps.get("QUIT").is_some_and(Vec::is_empty)
        {
            return Ok(None);
        }
        let mut job = vec![];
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
        for name in self
            .state
            .variables
            .keys()
            .filter(|n| sh.variables.get(*n) != self.state.variables.get(*n))
        {
            write_field(&mut reset, name.as_bytes())?;
        }
        write_field(&mut job, &reset)?;
        let mut prelude = vec![];
        for (name, p) in sh
            .variables
            .iter()
            .filter(|(n, p)| self.state.variables.get(*n) != Some(*p))
        {
            if params::identifier(name) {
                prelude.extend(p.declaration(name, false, "typeset", None));
                prelude.push(b'\n');
            }
        }
        write_field(&mut job, &prelude)?;
        job.extend(source);
        Ok(Some(job))
    }
}
pub(crate) struct Standby<P = platform::Child> {
    base: Arc<Baseline>,
    fds: BTreeMap<i32, std::sync::Weak<File>>,
    ready: Mutex<mpsc::Receiver<Worker<P>>>,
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
            self.standby = Some(Arc::new(standby));
        }
    }

    fn plan_standby(
        &self,
        fds: &Descriptors,
    ) -> Option<(Standby, impl FnOnce() -> io::Result<()> + Send + use<>)> {
        if self.standby.is_some() || !self.owns_process || self.subshell_level != 0 {
            return None;
        }
        let exe = self.worker.clone()?;
        // Never keep an unrelated pipe or a redirected file open in an idle child.
        use std::io::IsTerminal;
        if fds
            .iter()
            .any(|(&fd, f)| fd != 1 && f.as_ref().is_some_and(|f| fd > 2 || !f.is_terminal()))
        {
            return None;
        }
        key_span!("worker", b"prepare standby");
        let base = Arc::new(Baseline::capture(self));
        let snapshot = base.clone();
        let env = self.child_environment();
        let cwd = self.cwd.clone();
        let group = base.group;
        let mut inherited = fds.clone();
        let descriptors = fds
            .iter()
            .filter_map(|(&fd, f)| (fd != 1).then_some((fd, Arc::downgrade(f.as_ref()?))))
            .collect();
        let (tx, rx) = mpsc::channel();
        let spawn = move || -> io::Result<()> {
            let terminal = platform::file(&inherited, 0).is_ok_and(IsTerminal::is_terminal);
            substitution_stdin(&mut inherited, group, terminal)?;
            let (reader, control) = platform::pipe()?;
            let (output, writer) = platform::pipe()?;
            let (mut ready, acknowledge) = platform::pipe()?;
            inherited.insert(1, Some(Arc::new(writer)));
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
                .write(&mut packet)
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
            let _ = tx.send(Worker {
                process,
                output,
                control,
            });
            Ok(())
        };
        Some((
            Standby {
                base,
                fds: descriptors,
                ready: Mutex::new(rx),
            },
            spawn,
        ))
    }
}

impl<P: JobBackend> Standby<P> {
    pub(super) fn dispatch(
        &self,
        sh: &Shell<'_>,
        code: &[u8],
        fds: &Descriptors,
    ) -> Option<(P, File)> {
        let mut current = fds
            .iter()
            .filter_map(|(&fd, file)| (fd != 1).then_some((fd, file.as_ref()?)));
        if !current
            .by_ref()
            .map(|(fd, _)| fd)
            .eq(self.fds.keys().copied())
            || self
                .fds
                .iter()
                .any(|(fd, old)| old.as_ptr() != Arc::as_ptr(fds[fd].as_ref().unwrap()))
        {
            return None;
        }
        let mut worker = self.ready.lock().unwrap().try_recv().ok()?;
        let job = self.base.job(sh, code).ok()??;
        key_span!("worker", b"dispatch standby");
        if !send_job(&worker.process, &mut worker.control, &job) {
            return None;
        }
        Some((worker.process, worker.output))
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
    fds: Descriptors,
    control: &File,
    shell_pid: u32,
) -> io::Result<i32> {
    let mut job = vec![];
    (&*control).read_to_end(&mut job)?;
    if job.is_empty() {
        return Ok(0);
    }
    let mut frame = job.as_slice();
    let mut bytes = read_field(&mut frame)?;
    if !frame.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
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
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        for (status, broken) in [
            (None, true),
            (Some(JobState::Done(1)), false),
            (None, false),
        ] {
            let (reader, writer) = platform::pipe().unwrap();
            let mut reader = (!broken).then_some(reader);
            let (tx, rx) = mpsc::channel();
            tx.send(Worker {
                process: Stub(status),
                output: tempfile::tempfile().unwrap(),
                control: writer,
            })
            .unwrap();
            let standby = Standby {
                base: Arc::new(Baseline::capture(&session.shell)),
                fds: Default::default(),
                ready: Mutex::new(rx),
            };
            let accepted = standby
                .dispatch(&session.shell, b"echo ready", &fds)
                .is_some();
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
        assert!(Arc::ptr_eq(&sh.variables.0, &base.state.variables.0));
        sh.variables.remove("PATH");
        assert!(!Arc::ptr_eq(&sh.variables.0, &base.state.variables.0));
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
