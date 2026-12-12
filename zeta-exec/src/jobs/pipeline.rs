// Native pipeline groups and source-order wait statuses, following Src/jobs.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;
use crate::redirect::PendingRelays;

struct Member<C> {
    pid: u32,
    text: String,
    child: Option<C>,
    state: JobState,
    relays: Option<PendingRelays>,
    relay_error: Option<io::Error>,
}
impl<C: JobBackend> Member<C> {
    fn running(child: C, text: &str, relays: Option<PendingRelays>) -> Self {
        Self {
            pid: child.pid(),
            text: text.into(),
            child: Some(child),
            state: JobState::Running,
            relays,
            relay_error: None,
        }
    }

    fn refresh(&mut self) -> io::Result<()> {
        if let Some(child) = &self.child
            && let Some(event) = child.event(false)?
        {
            self.state = event;
            if event.exit_status().is_some() {
                self.child = None;
            }
        }
        if self.child.is_none() && self.relays.as_ref().is_some_and(PendingRelays::is_finished) {
            self.relay_error = self.relays.take().unwrap().finish().err();
            if self.relay_error.is_some() && self.state == JobState::Done(0) {
                self.state = JobState::Done(1);
            }
        }
        Ok(())
    }
}
pub(super) struct NativePipeline<C = platform::Child> {
    leader: u32,
    last_pid: u32,
    members: Mutex<Vec<Member<C>>>,
    pipefail: bool,
    substitution_files: Vec<Arc<tempfile::TempPath>>,
}
impl<C: JobBackend> NativePipeline<C> {
    fn single(child: C, text: &str, relays: PendingRelays) -> Self {
        let member = Member::running(child, text, Some(relays));
        Self {
            leader: member.pid,
            last_pid: member.pid,
            members: Mutex::new(vec![member]),
            pipefail: false,
            substitution_files: vec![],
        }
    }

    fn report_relay_error(&self, fds: Option<&Descriptors>) {
        let members = self.members.lock().unwrap();
        if let Some(e) = members.iter().find_map(|m| m.relay_error.as_ref())
            && let Some(mut stderr) = fds.and_then(|fds| platform::file(fds, 2).ok())
        {
            let _ = writeln!(stderr, "zsh: multio: {e}");
        }
    }

    fn statuses(&self) -> Vec<i32> {
        self.members
            .lock()
            .unwrap()
            .iter()
            .map(|m| match m.state {
                JobState::Done(n) => n,
                JobState::Stopped(s) | JobState::Signaled(s) => 128 + s,
                JobState::Running => 0,
            })
            .collect()
    }
    fn refresh(&self) -> io::Result<JobState> {
        let mut members = self.members.lock().unwrap();
        for m in &mut *members {
            m.refresh()?;
        }
        if members.iter().any(|m| m.state == JobState::Running) {
            return Ok(JobState::Running);
        }
        if let Some(m) = members
            .iter()
            .find(|m| matches!(m.state, JobState::Stopped(_)))
        {
            return Ok(m.state);
        }
        // A stopped downstream process may be needed to drain the pipe.
        // Only wait for pending output once the whole pipeline has exited.
        if members.iter().any(|m| m.relays.is_some()) {
            return Ok(JobState::Running);
        }
        let state = members
            .iter()
            .rev()
            .map(|m| m.state)
            .find(|state| !self.pipefail || state.exit_status() != Some(0))
            .unwrap_or(JobState::Done(0));
        Ok(state)
    }
}
impl<C: JobBackend> JobBackend for NativePipeline<C> {
    fn has_substitution_files(&self) -> bool {
        !self.substitution_files.is_empty()
    }

    fn pid(&self) -> u32 {
        self.leader
    }
    fn last_pid(&self) -> u32 {
        self.last_pid
    }
    fn stages(&self) -> Vec<platform::JobStage> {
        self.members
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.pid != 0)
            .map(|m| platform::JobStage {
                pid: m.pid,
                text: m.text.clone(),
                state: if m.child.is_none() && m.relays.is_some() {
                    JobState::Running
                } else {
                    m.state
                },
            })
            .collect()
    }
    fn event(&self, block: bool) -> io::Result<Option<JobState>> {
        loop {
            let state = self.refresh()?;
            if state != JobState::Running {
                return Ok(Some(state));
            }
            if !block {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(4));
        }
    }
    fn signal(&self, sig: i32) -> io::Result<()> {
        let mut members = self.members.lock().unwrap();
        if self.leader == 0 || members.iter().all(|m| m.child.is_none()) {
            return Err(io::Error::other("no live process group"));
        }
        #[cfg(unix)]
        platform::send_signal(-(self.leader as i32), sig)?;
        for m in &mut *members {
            #[cfg(windows)]
            if let Some(c) = &m.child {
                c.signal(sig)?;
            }
            if sig == 18 && matches!(m.state, JobState::Stopped(_)) {
                m.state = JobState::Running;
            }
        }
        Ok(())
    }
}
impl Shell<'_> {
    pub(crate) fn foreground_relay_child(
        &mut self,
        child: platform::Child,
        text: &str,
        fds: Option<&Descriptors>,
        relays: PendingRelays,
    ) -> io::Result<i32> {
        let group = NativePipeline::single(child, text, relays);
        self.foreground(group, text, fds, |pipeline, _| {
            pipeline.report_relay_error(fds);
            pipeline.statuses()[0]
        })
    }

    pub(crate) fn native_command(&self, cmd: &Command<'_>) -> bool {
        let Form::Simple(parts) = &cmd.form else {
            return false;
        };
        let Some(Part::Word(name)) = parts.iter().find(|p| !matches!(p, Part::Assignment { .. }))
        else {
            return false;
        };
        !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_./:-+".contains(&c))
            && !builtins::BUILTINS.contains(name)
            && !builtins::DECLARATIONS.contains(name)
            && !self.aliases.contains_key(name.as_bytes())
            && !self.functions.contains_key(name.as_bytes())
            && !self.modules.available('b', name)
    }
    // Running these tails in a process group is equivalent to running them
    // in the shell as long as reads and assignments update the parent at the foreground wait boundary.
    fn copy_back_list(&self, list: &List<'_>, functions: bool) -> Option<bool> {
        let mut copy_back = false;
        for item in list {
            if item.end != Terminator::Sync || !item.pending_documents.is_empty() {
                return None;
            }
            for p in std::iter::once(&item.first).chain(item.rest.iter().map(|(_, p)| p)) {
                let [cmd] = p.commands.as_slice() else {
                    return None;
                };
                if p.prefix == Some(Prefix::Coproc) {
                    return None;
                }
                copy_back |= self.copy_back_tail(cmd, functions)?;
            }
        }
        Some(copy_back)
    }

    fn copy_back_tail(&self, cmd: &Command<'_>, functions: bool) -> Option<bool> {
        if !cmd.redirections.is_empty() {
            return None;
        }
        let parts = match &cmd.form {
            Form::Group(body) => return self.copy_back_list(body, functions),
            Form::If {
                branches,
                otherwise,
            } => {
                let mut copy = false;
                for (condition, body) in branches {
                    copy |= self.copy_back_list(condition, functions)?
                        | self.copy_back_list(body, functions)?;
                }
                if let Some(body) = otherwise {
                    copy |= self.copy_back_list(body, functions)?;
                }
                return Some(copy);
            }
            Form::While {
                condition, body, ..
            } => {
                return Some(
                    self.copy_back_list(condition, functions)?
                        | self.copy_back_list(body, functions)?,
                );
            }
            Form::Simple(parts) => parts,
            _ => return None,
        };
        let simple_value = |word: &str| {
            word.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c))
                || word
                    .trim_matches('"')
                    .strip_prefix('$')
                    .is_some_and(params::identifier)
        };
        if !parts.is_empty() && parts.iter().all(|p| matches!(p, Part::Assignment { name, append: false, value: Value::Scalar(v) } if params::identifier(name) && simple_value(v))) {
            return Some(true);
        }
        let (Part::Word(name), args) = parts.split_first()? else {
            return None;
        };
        if self.native_command(cmd)
            && args
                .iter()
                .all(|p| matches!(p, Part::Word(w) if simple_value(w)))
        {
            return Some(false);
        }
        if self.aliases.contains_key(name.as_bytes()) {
            return None;
        }
        if let Some(function) = self.functions.get(name.as_bytes()) {
            if !functions
                || !args
                    .iter()
                    .all(|p| matches!(p, Part::Word(w) if simple_value(w)))
            {
                return None;
            }
            let functions::FunctionKind::Defined(def) = &function.kind else {
                return None;
            };
            let script = def.tree().ok()?.borrow_dependent();
            let [item] = script.list.as_slice() else {
                return None;
            };
            let [definition] = item.first.commands.as_slice() else {
                return None;
            };
            let Form::Function { body, .. } = &definition.form else {
                return None;
            };
            if !definition.redirections.is_empty() || !script.documents.is_empty() {
                return None;
            }
            // A nested function may recurse or install dynamically scoped locals.
            return self.copy_back_list(body, false);
        }
        let mut end_options = false;
        for arg in args {
            let Part::Word(word) = arg else {
                return None;
            };
            let literal = word
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c));
            let expanded = word
                .trim_matches('"')
                .strip_prefix('$')
                .is_some_and(params::identifier);
            end_options |= *word == "--";
            let print_value = *name == "print" && end_options;
            if !(literal || expanded && (*name == "echo" || print_value)) {
                return None;
            }
            if !end_options
                && word.starts_with('-')
                && match *name {
                    "read" => !matches!(*word, "-r" | "-A" | "-rA" | "-Ar" | "--"),
                    "print" => !matches!(*word, "-r" | "-n" | "-l" | "--"),
                    _ => false,
                }
            {
                return None;
            }
        }
        match *name {
            "read" => Some(true),
            ":" | "true" | "false" | "echo" | "print" | "pwd" => Some(false),
            _ => None,
        }
    }

    pub(crate) fn group_tail(&self, cmd: &Command<'_>) -> bool {
        self.native_command(cmd)
            || self.worker.is_some()
                && (matches!(cmd.form, Form::Subshell(_))
                    || self.copy_back_tail(cmd, true).is_some())
    }

    pub(super) fn launch_pipeline(
        &self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
    ) -> Result<NativePipeline> {
        self.launch_stages(p, fds, None)
    }

    fn launch_stages(
        &self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
        pipeline_result: Option<&Arc<std::fs::File>>,
    ) -> Result<NativePipeline> {
        let mut group = NativePipeline {
            leader: 0,
            last_pid: 0,
            members: Mutex::new(vec![]),
            pipefail: self.options.contains("pipefail"),
            substitution_files: self.substitution_files.clone(),
        };
        let mut input = None;
        for (i, cmd) in p.commands.iter().enumerate() {
            let mut effective = fds.clone();
            let mut connected = Connected::new();
            if let Some(fd) = input.take() {
                effective.insert(0, Some(fd));
                connected.insert(0, Direction::Input);
            }
            let link = p.pipes.get(i);
            let mut relays = None;
            let launch = (|| {
                if link.is_some() {
                    let (r, w) = platform::pipe()?;
                    input = Some(Arc::new(r));
                    effective.insert(1, Some(Arc::new(w)));
                    connected.insert(1, Direction::Output);
                }
                let launch = if group.leader == 0 {
                    platform::Launch::Group
                } else {
                    platform::Launch::Join(group.leader)
                };
                // Expand a file substitution inside the job when a worker is
                // available. Its command scope then owns the path even if the
                // launching shell exits or disowns the job before it opens it.
                let file_argument = matches!(&cmd.form, Form::Simple(parts) if
                    parts.iter().any(|p| matches!(p, Part::Word(w) if w.starts_with("=("))))
                    || cmd.redirections.iter().any(|r| r.target.starts_with("=("));
                if !self.native_command(cmd)
                    || self.worker.is_some() && p.commands.len() == 1 && file_argument
                {
                    let mut source = word::bytes(cmd.source, self.encoding);
                    if link == Some(&Pipe::StdoutStderr) {
                        source.extend(b" 2>&1");
                    }
                    return self.spawn_stage(
                        &source,
                        effective,
                        launch,
                        pipeline_result.filter(|_| link.is_none()),
                    );
                }
                let mut shell = self.clone();
                let Form::Simple(parts) = &cmd.form else {
                    unreachable!()
                };
                let prepared = shell.prepare(parts, &effective, &mut HashMap::new(), &mut None)?;
                let mut io = Redirections::new(effective, connected);
                io.apply(&mut shell, &cmd.redirections)?;
                if link == Some(&Pipe::StdoutStderr) {
                    io.pipe_stderr()?;
                }
                let (name, args) = prepared
                    .words
                    .split_first()
                    .ok_or_else(|| Fault::error("missing command"))?;
                let result =
                    shell.launch_external(name, args, &io.fds, &Default::default(), launch);
                if result.is_ok() {
                    // Stage expansion runs in a short-lived clone. Keep its new
                    // paths until the whole pipeline has finished.
                    group.substitution_files.extend(
                        shell
                            .substitution_files
                            .drain(self.substitution_files.len()..),
                    );
                }
                if io.has_relays() {
                    relays = Some(io.into_relays());
                }
                result
            })();
            let member = match launch {
                Ok(c) => {
                    if group.leader == 0 {
                        group.leader = c.pid();
                    }
                    group.last_pid = c.pid();
                    Member::running(c, cmd.source, relays)
                }
                Err(e) => {
                    let code = self.clone().report(e, fds, None);
                    Member {
                        pid: 0,
                        text: cmd.source.into(),
                        child: None,
                        state: JobState::Done(code),
                        relays,
                        relay_error: None,
                    }
                }
            };
            group.members.get_mut().unwrap().push(member);
        }
        Ok(group)
    }
    pub(crate) fn start_coprocess(
        &mut self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
    ) -> Result<Vec<i32>> {
        let (input, writer) = platform::pipe()?;
        let (reader, output) = platform::pipe()?;
        let mut child_fds = fds.clone();
        child_fds.insert(0, Some(Arc::new(input)));
        child_fds.insert(1, Some(Arc::new(output)));
        let group = self.launch_pipeline(p, &child_fds)?;
        if group.pid() == 0 {
            return Ok(group.statuses());
        }
        self.coprocess = Some([Arc::new(reader), Arc::new(writer)]);
        self.last_pid = group.last_pid();
        self.local_job_table();
        self.job_warning_delay = 0;
        let runtime = &mut *self.state;
        let id = runtime.jobs.insert(
            &runtime.cwd,
            p.source.into(),
            Box::new(group),
            JobState::Running,
        );
        if self.options.contains("monitor") {
            writeln!(platform::file(fds, 2)?, "[{id}] {}", self.last_pid)?;
        }
        Ok(vec![0])
    }

    pub(crate) fn coprocess_fd(&self, output: bool) -> Result<Arc<std::fs::File>> {
        self.coprocess
            .as_ref()
            .map(|pair| pair[usize::from(output)].clone())
            .ok_or_else(|| Fault::error("no coprocess"))
    }

    pub(crate) fn foreground_pipeline(
        &mut self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
    ) -> Result<Vec<i32>> {
        let capture = p
            .commands
            .last()
            .is_some_and(|cmd| self.copy_back_tail(cmd, true) == Some(true));
        let file = if capture {
            let mut file = tempfile::tempfile()?;
            file.write_all(&[1])?;
            Some(Arc::new(file))
        } else {
            None
        };
        let group = self.launch_stages(p, fds, file.as_ref())?;
        if group.leader == 0 {
            return Ok(group.statuses());
        }
        let (mut statuses, state) =
            self.foreground(group, p.source, Some(fds), |pipeline, state| {
                pipeline.report_relay_error(Some(fds));
                (pipeline.statuses(), state)
            })?;
        if let Some(file) = file {
            if matches!(state, JobState::Stopped(_)) {
                // Mutations made after fg/bg belong to the resumed shell.
                // Clear the header without moving the worker's write offset.
                #[cfg(unix)]
                std::os::unix::fs::FileExt::write_all_at(file.as_ref(), &[0], 0)?;
            }
            if let Err(e) = self.restore_pipeline_result(&file, fds) {
                *statuses.last_mut().unwrap() = self.report(e, fds, None);
            }
        }
        Ok(statuses)
    }

    pub(crate) fn restore_pipeline_result(
        &mut self,
        mut file: &std::fs::File,
        fds: &Descriptors,
    ) -> Result<()> {
        file.seek(io::SeekFrom::Start(1))?;
        let mut reader = io::BufReader::new(file);
        loop {
            let mut size = [0; 4];
            if let Err(e) = reader.read_exact(&mut size) {
                if e.kind() == io::ErrorKind::UnexpectedEof {
                    return Ok(());
                }
                return Err(e.into());
            }
            let len = u32::from_le_bytes(size);
            let mut buffer = Vec::new();
            reader
                .by_ref()
                .take(u64::from(len))
                .read_to_end(&mut buffer)?;
            // A stopped or signalled process can leave an incomplete final record.
            if buffer.len() != len as usize {
                return Ok(());
            }
            let mut record = buffer.as_slice();
            let name = std::str::from_utf8(read_field(&mut record)?).map_err(io::Error::other)?;
            let count = read_number(&mut record)?;
            let value = if count == u32::MAX {
                Data::Scalar(read_field(&mut record)?.to_vec())
            } else {
                let mut values = Vec::new();
                for _ in 0..count {
                    values.push(read_field(&mut record)?.to_vec());
                }
                Data::Array(values)
            };
            self.assign(name, value, false, fds)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::mpsc};

    struct Scripted(u32, Mutex<VecDeque<JobState>>);

    impl JobBackend for Scripted {
        fn pid(&self) -> u32 {
            self.0
        }
        fn event(&self, block: bool) -> io::Result<Option<JobState>> {
            assert!(!block);
            Ok(Some(
                self.1
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("child already reaped"),
            ))
        }
        fn signal(&self, _: i32) -> io::Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn monitored_child_waits_for_the_last_relay_byte() {
        let mut output = tempfile::tempfile().unwrap();
        let mut writer = output.try_clone().unwrap();
        let (release, gate) = mpsc::channel();
        let relays = PendingRelays::simulated(move || {
            let _ = gate.recv();
            writer.write_all(b"last")
        });
        let child = Scripted(10, Mutex::new([JobState::Done(0)].into()));
        let job = NativePipeline::single(child, "one", relays);
        assert_eq!(job.event(false).unwrap(), None);
        assert_eq!(job.stages()[0].state, JobState::Running);
        release.send(()).unwrap();
        assert_eq!(job.event(true).unwrap(), Some(JobState::Done(0)));
        output.rewind().unwrap();
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"last");
    }

    #[test]
    fn stopped_pipeline_keeps_relays_and_reports_failure_after_resume() {
        let (release, gate) = mpsc::channel();
        let relays = PendingRelays::simulated(move || {
            let _ = gate.recv();
            Err(io::Error::other("short write"))
        });
        let producer = Scripted(10, Mutex::new([JobState::Done(0)].into()));
        let mut job = NativePipeline::single(producer, "producer", relays);
        let events = [JobState::Stopped(19), JobState::Running, JobState::Done(0)];
        let consumer = Scripted(11, Mutex::new(events.into()));
        job.members
            .get_mut()
            .unwrap()
            .push(Member::running(consumer, "consumer", None));
        job.pipefail = true;
        assert_eq!(job.event(false).unwrap(), Some(JobState::Stopped(19)));
        assert_eq!(job.event(false).unwrap(), None);
        assert_eq!(job.event(false).unwrap(), None);
        release.send(()).unwrap();
        assert_eq!(job.event(true).unwrap(), Some(JobState::Done(1)));
        assert_eq!(job.statuses(), [1, 0]);
        job.pipefail = false;
        assert_eq!(job.event(false).unwrap(), Some(JobState::Done(0)));
        let mut stderr = tempfile::tempfile().unwrap();
        let fds = Descriptors::from([(2, Some(Arc::new(stderr.try_clone().unwrap())))]);
        job.report_relay_error(Some(&fds));
        stderr.rewind().unwrap();
        let mut diagnostic = String::new();
        stderr.read_to_string(&mut diagnostic).unwrap();
        assert!(diagnostic.contains("multio: short write"));
    }
}
