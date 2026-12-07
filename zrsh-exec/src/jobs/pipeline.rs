// Native pipeline groups and source-order wait statuses, following Src/jobs.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

struct Member {
    pid: u32,
    text: String,
    child: Option<platform::Child>,
    state: JobState,
}
pub(super) struct NativePipeline {
    leader: u32,
    last_pid: u32,
    members: Mutex<Vec<Member>>,
    pipefail: bool,
}
impl NativePipeline {
    fn statuses(&self) -> Vec<i32> {
        self.members
            .lock()
            .unwrap()
            .iter()
            .map(|m| match m.state {
                JobState::Done(n) => n,
                JobState::Stopped(s) => 128 + s,
                JobState::Running => 0,
            })
            .collect()
    }
    fn refresh(&self) -> io::Result<JobState> {
        let mut members = self.members.lock().unwrap();
        for m in &mut *members {
            if let Some(child) = &m.child
                && let Some(event) = child.event(false)?
            {
                m.state = event;
                if matches!(event, JobState::Done(_)) {
                    m.child = None;
                }
            }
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
        let code = members
            .iter()
            .rev()
            .find_map(|m| match m.state {
                JobState::Done(n) if !self.pipefail || n != 0 => Some(n),
                _ => None,
            })
            .unwrap_or(0);
        Ok(JobState::Done(code))
    }
}
impl JobBackend for NativePipeline {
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
                state: m.state,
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
        if self.leader == 0 {
            return Err(io::Error::other("no live process group"));
        }
        let mut members = self.members.lock().unwrap();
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
    pub(super) fn launch_pipeline(
        &self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
    ) -> Result<NativePipeline> {
        let mut group = NativePipeline {
            leader: 0,
            last_pid: 0,
            members: Mutex::new(vec![]),
            pipefail: self.options.contains("pipefail"),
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
                if !self.native_command(cmd) {
                    let mut source = word::bytes(cmd.source, self.encoding);
                    if link == Some(&Pipe::StdoutStderr) {
                        source.extend(b" 2>&1");
                    }
                    return self.spawn_worker(&source, effective, launch);
                }
                let mut shell = self.clone();
                let Form::Simple(parts) = &cmd.form else {
                    unreachable!()
                };
                let prepared = shell.prepare(parts, &effective, &mut HashMap::new())?;
                let mut io = Redirections::new(effective, connected);
                io.apply(&mut shell, &cmd.redirections)?;
                if link == Some(&Pipe::StdoutStderr) {
                    io.pipe_stderr()?;
                }
                let (name, args) = prepared
                    .words
                    .split_first()
                    .ok_or_else(|| Fault::error("missing command"))?;
                let result = shell.launch_external(name, args, &io.fds, launch);
                if io.has_relays() {
                    thread::spawn(move || io.finish());
                }
                result
            })();
            let member = match launch {
                Ok(c) => {
                    if group.leader == 0 {
                        group.leader = c.pid();
                    }
                    group.last_pid = c.pid();
                    Member {
                        pid: c.pid(),
                        text: cmd.source.into(),
                        child: Some(c),
                        state: JobState::Running,
                    }
                }
                Err(e) => {
                    let code = self.clone().report(e, fds, None);
                    Member {
                        pid: 0,
                        text: cmd.source.into(),
                        child: None,
                        state: JobState::Done(code),
                    }
                }
            };
            group.members.get_mut().unwrap().push(member);
        }
        Ok(group)
    }
    pub(crate) fn foreground_pipeline(
        &mut self,
        p: &Pipeline<'_>,
        fds: &Descriptors,
    ) -> Result<Vec<i32>> {
        let group = self.launch_pipeline(p, fds)?;
        if group.leader == 0 {
            return Ok(group.statuses());
        }
        Ok(self.foreground(group, p.source, |pipeline, _| pipeline.statuses())?)
    }
}
