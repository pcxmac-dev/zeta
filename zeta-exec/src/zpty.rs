// Follows Src/Modules/zpty.c. Copyright (c) 2000 Sven Wischnowsky.
// See LICENSE.md.
use super::*;
use platform::{JobBackend, JobState};
use std::{fs::File, io::Read, sync::Mutex, time::Duration};

pub(super) struct Session {
    input: Option<File>,
    #[cfg(windows)]
    stop_writer: Option<File>,
    output: Arc<File>,
    console: Option<platform::Pty>,
    #[cfg(unix)]
    child: Option<platform::Child>,
    #[cfg(windows)]
    child: Option<Box<dyn JobBackend>>,
    fd: i32,
    command: Vec<Vec<u8>>,
    echo: bool,
    nonblocking: bool,
    partial: Vec<u8>,
}
impl Session {
    fn copy_output(
        &mut self,
        mut out: &std::fs::File,
        test: bool,
        interruptible: bool,
    ) -> io::Result<bool> {
        let mut wrote = !self.partial.is_empty();
        out.write_all(&self.partial)?;
        self.partial.clear();
        let once = test || self.nonblocking;
        let mut buf = [0; 8192];
        loop {
            if interruptible && signals::pending() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let running = self.running()?;
            let timeout = if once {
                Duration::ZERO
            } else {
                Duration::from_millis(25)
            };
            if !platform::ready(&self.output, timeout)? {
                if once || !running {
                    break;
                }
                continue;
            }
            match self.output.as_ref().read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    out.write_all(&buf[..n])?;
                    wrote = true;
                }
                Err(e) if pty_eof(&e) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(wrote)
    }
    fn running(&mut self) -> io::Result<bool> {
        if let Some(child) = &self.child
            && child
                .event(false)?
                .and_then(JobState::exit_status)
                .is_some()
        {
            self.child = None;
            // ConPTY may flush output while closing. Keep the reader available.
            if let Some(console) = self.console.take() {
                thread::spawn(move || drop(console));
            }
        }
        Ok(self.child.is_some())
    }
    fn read(
        &mut self,
        test: bool,
        line: bool,
        pattern: Option<&pattern::Pattern>,
        interruptible: bool,
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut bytes = std::mem::take(&mut self.partial);
        loop {
            if interruptible && signals::pending() {
                self.partial = bytes;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let running = self.running()?;
            let once = self.nonblocking || test;
            let ready = platform::ready(
                &self.output,
                if once {
                    Duration::ZERO
                } else {
                    Duration::from_millis(25)
                },
            );
            if matches!(&ready, Err(e) if e.kind() == io::ErrorKind::Interrupted) {
                self.partial = bytes;
                return Err(io::ErrorKind::Interrupted.into());
            }
            if !ready? {
                if once || !running {
                    if self.nonblocking && running && pattern.is_some() && !test {
                        self.partial = bytes;
                        return Ok((vec![], false));
                    }
                    break;
                }
                continue;
            }
            let mut b = [0u8];
            match self.output.as_ref().read(&mut b) {
                Ok(0) => break,
                Err(e) if pty_eof(&e) => break,
                Err(e) => {
                    self.partial = bytes;
                    return Err(e);
                }
                Ok(_) => bytes.push(b[0]),
            }
            if let Some(p) = pattern {
                if p.matches(&bytes) {
                    return Ok((bytes, true));
                }
            } else if line && b[0] == b'\n' {
                break;
            }
            if bytes.len() >= 1024 * 1024 {
                break;
            }
        }
        Ok((bytes, false))
    }
}
fn pty_eof(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::BrokenPipe || cfg!(unix) && e.raw_os_error() == Some(5)
}
impl Drop for Session {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            self.input.take();
            self.stop_writer.take();
            let mut child = self.child.take();
            let mut console = self.console.take();
            let output = self.output.clone();
            if child.is_some() || console.is_some() {
                // Drop has no caller to retry a timeout. Keep reading until EOF so
                // a worker flushing during shutdown cannot block on a full pipe.
                thread::spawn(move || drain_close(&mut child, &mut console, &output, None));
            }
        }
        #[cfg(unix)]
        if let Some(child) = self.child.take() {
            let _ = child.signal(1);
            thread::spawn(move || child.wait());
        }
        if let Some(console) = self.console.take() {
            thread::spawn(move || drop(console));
        }
    }
}
#[cfg(windows)]
fn drain_close(
    child: &mut Option<Box<dyn JobBackend>>,
    console: &mut Option<platform::Pty>,
    mut output: &File,
    deadline: Option<std::time::Instant>,
) -> io::Result<()> {
    let mut eof = false;
    let mut done = child.is_none();
    let mut buffer = [0; 8192];
    let tick = Duration::from_millis(10);
    loop {
        if !done && let Some(job) = child {
            done = job.event(false)?.and_then(JobState::exit_status).is_some();
        }
        if done {
            if let Some(console) = console.take() {
                thread::spawn(move || drop(console));
            }
            if eof {
                child.take();
                return Ok(());
            }
        }
        if eof {
            thread::sleep(tick);
        } else if platform::ready(output, tick)? {
            match output.read(&mut buffer) {
                Ok(0) => eof = true,
                Err(e) if pty_eof(&e) => eof = true,
                Err(e) => return Err(e),
                Ok(_) => (),
            }
        }
        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "PTY close timed out; retry zpty -d or force with zpty -df",
            ));
        }
    }
}
#[cfg(windows)]
impl Session {
    fn close(&mut self, force: bool, timeout: Duration) -> io::Result<()> {
        self.input.take();
        self.stop_writer.take();
        if force && let Some(child) = &self.child {
            child.signal(9)?;
        }
        drain_close(
            &mut self.child,
            &mut self.console,
            &self.output,
            Some(std::time::Instant::now() + timeout),
        )
    }
}
#[cfg(test)]
#[test]
fn pattern_read_leaves_the_following_line_for_the_next_read() {
    let (read, mut write) = platform::pipe().unwrap();
    write.write_all(b"prompt>next\n").unwrap();
    let mut s = Session {
        input: Some(write),
        #[cfg(windows)]
        stop_writer: None,
        output: Arc::new(read),
        console: None,
        child: None,
        fd: 10,
        command: vec![],
        echo: false,
        nonblocking: true,
        partial: vec![],
    };
    let p = pattern::Pattern::compile(b"*prompt>", false, Default::default()).unwrap();
    assert_eq!(
        s.read(true, true, Some(&p), false).unwrap(),
        (b"prompt>".to_vec(), true)
    );
    assert_eq!(s.read(true, true, None, false).unwrap().0, b"next\n");
    assert_eq!(s.read(true, true, None, false).unwrap().0, b"");
}

#[cfg(all(test, windows))]
mod close_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    #[derive(Debug, PartialEq)]
    enum WorkerEvent {
        Signal(i32),
        Released { drained: bool },
    }
    struct Worker {
        input: File,
        shutdown: File,
        output: Mutex<Option<File>>,
        acknowledge: Arc<AtomicBool>,
        reader: Arc<File>,
        events: mpsc::Sender<WorkerEvent>,
    }
    impl JobBackend for Worker {
        fn pid(&self) -> u32 {
            42
        }
        fn event(&self, _: bool) -> io::Result<Option<JobState>> {
            for end in [&self.input, &self.shutdown] {
                assert!(matches!(
                    platform::read_event(end, Duration::ZERO)?,
                    Some(platform::ReadEvent::Hangup)
                ));
            }
            if !self.acknowledge.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if let Some(mut out) = self.output.lock().unwrap().take() {
                out.write_all(b"final flush")?;
            }
            Ok(Some(JobState::Done(0)))
        }
        fn signal(&self, sig: i32) -> io::Result<()> {
            self.events.send(WorkerEvent::Signal(sig)).unwrap();
            Ok(())
        }
    }
    impl Drop for Worker {
        fn drop(&mut self) {
            let drained = matches!(
                platform::read_event(&self.reader, Duration::ZERO),
                Ok(Some(platform::ReadEvent::Hangup))
            );
            let _ = self.events.send(WorkerEvent::Released { drained });
        }
    }
    fn session(acknowledge: Arc<AtomicBool>) -> (Session, mpsc::Receiver<WorkerEvent>) {
        let (input, write) = platform::pipe().unwrap();
        let (shutdown, stop) = platform::pipe().unwrap();
        let (read, output) = platform::pipe().unwrap();
        let read = Arc::new(read);
        let (events, observed) = mpsc::channel();
        let worker = Worker {
            input,
            shutdown,
            output: Mutex::new(Some(output)),
            acknowledge,
            reader: read.clone(),
            events,
        };
        let session = Session {
            input: Some(write),
            stop_writer: Some(stop),
            child: Some(Box::new(worker)),
            console: None,
            output: read,
            fd: 10,
            command: vec![],
            echo: false,
            nonblocking: false,
            partial: vec![],
        };
        (session, observed)
    }

    #[test]
    fn drop_drains_the_worker_without_signaling_it() {
        let (session, observed) = session(Arc::new(AtomicBool::new(true)));
        drop(session);
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(2)),
            Ok(WorkerEvent::Released { drained: true })
        );
    }

    #[test]
    fn graceful_removal_drains_the_flush_and_retains_a_slow_job() {
        for delayed in [false, true] {
            let acknowledge = Arc::new(AtomicBool::new(!delayed));
            let (mut session, observed) = session(acknowledge.clone());
            if delayed {
                assert_eq!(
                    session.close(false, Duration::ZERO).unwrap_err().kind(),
                    io::ErrorKind::TimedOut
                );
                assert_eq!(session.child.as_ref().unwrap().pid(), 42);
                acknowledge.store(true, Ordering::Relaxed);
            }
            session.close(false, Duration::from_secs(1)).unwrap();
            assert!(session.child.is_none());
            assert_eq!(
                observed.try_recv(),
                Ok(WorkerEvent::Released { drained: true })
            );
        }
    }
}
impl Shell<'_> {
    pub(super) fn zpty(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut flags = String::new();
        while let Some((s, tail)) = args.split_first() {
            if !s.starts_with(b"-") {
                break;
            }
            args = tail;
            if s == b"--" {
                break;
            }
            for &b in &s[1..] {
                if !(b"bdeLrtwmn".contains(&b) || cfg!(windows) && b == b'f') {
                    return Err(Fault::error("bad zpty option"));
                }
                flags.push(b as char);
            }
        }
        let has = |c| flags.contains(c);
        let conflict = |active: char, forbid: &str| has(active) && forbid.chars().any(has);
        if conflict('r', "wdbeL")
            || conflict('w', "dbetLm")
            || conflict('n', "bertdLm")
            || conflict('d', "beLtm")
            || conflict('L', "bem")
            || has('f') && !has('d')
        {
            return Err(Fault::error("invalid option combination"));
        }
        if has('d') {
            let names = if args.is_empty() {
                self.ptys.keys().cloned().collect()
            } else {
                args.to_vec()
            };
            for name in names {
                let fd = {
                    let p = self
                        .ptys
                        .get(&name)
                        .ok_or_else(|| Fault::error("no such pty command"))?;
                    #[cfg(windows)]
                    p.lock().unwrap().close(has('f'), Duration::from_secs(2))?;
                    p.lock().unwrap().fd
                };
                self.ptys.remove(&name);
                self.persist_descriptor(fd, None);
            }
            return Ok(0);
        }
        if args.is_empty() {
            if has('r') || has('w') || has('t') {
                return Err(Fault::error("missing pty command name"));
            }
            for (name, p) in &self.ptys {
                let mut p = p.lock().unwrap();
                let mut out = platform::file(fds, 1)?;
                if has('L') {
                    write!(
                        out,
                        "zpty {}{}",
                        if p.echo { "-e " } else { "" },
                        if p.nonblocking { "-b " } else { "" }
                    )?;
                } else if p.running()? {
                    write!(out, "({}) ", p.child.as_ref().unwrap().pid())?;
                } else {
                    out.write_all(b"(finished) ")?;
                }
                out.write_all(&expansion::quote_bytes(name))?;
                if !has('L') {
                    out.write_all(b":")?;
                }
                for a in &p.command {
                    out.write_all(b" ")?;
                    out.write_all(&expansion::quote_bytes(a))?;
                }
                out.write_all(b"\n")?;
            }
            return Ok(0);
        }
        let (name, args) = args.split_first().unwrap();
        if has('r') || has('w') || has('t') {
            let p = self
                .ptys
                .get(name)
                .cloned()
                .ok_or_else(|| Fault::error("no such pty command"))?;
            if has('w') {
                let mut p = p.lock().unwrap();
                let input = p
                    .input
                    .as_mut()
                    .ok_or_else(|| Fault::error("PTY input closed"))?;
                if args.is_empty() {
                    io::copy(&mut platform::file(fds, 0)?, input)?;
                } else {
                    let data = args.join(&b' ');
                    #[cfg(windows)]
                    let data = if has('n') {
                        data
                    } else {
                        data.into_iter()
                            .map(|b| if b == b'\n' { b'\r' } else { b })
                            .collect()
                    };
                    input.write_all(&data)?;
                    if !has('n') {
                        input.write_all(if cfg!(windows) { b"\r" } else { b"\n" })?;
                    }
                }
                return Ok(0);
            }
            if !has('r') {
                return Ok(i32::from(!p.lock().unwrap().running()?));
            }
            if args.len() > 2 || has('m') && args.len() != 2 {
                return Err(Fault::error("zpty -r expects [parameter [pattern]]"));
            }
            let pattern = args.get(1).map(|s| self.compile_pattern(s)).transpose()?;
            let interruptible = self.host.is_some() && !self.in_trap;
            loop {
                let mut session = p.lock().unwrap();
                let result = if args.is_empty() {
                    session.copy_output(platform::file(fds, 1)?, has('t'), interruptible)
                } else {
                    match session.read(has('t'), true, pattern.as_ref(), interruptible) {
                        Ok((bytes, matched)) if !bytes.is_empty() && (!has('m') || matched) => {
                            drop(session);
                            self.assign(
                                &String::from_utf8_lossy(&args[0]),
                                Data::Scalar(bytes),
                                false,
                                fds,
                            )?;
                            return Ok(0);
                        }
                        Ok(_) => Ok(false),
                        Err(e) => Err(e),
                    }
                };
                match result {
                    Ok(true) => return Ok(0),
                    Ok(false) => return Ok(if session.running()? { 1 } else { 2 }),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                        drop(session);
                        self.pending_signals(fds);
                        if self.jump.is_some() {
                            return Ok(self.last);
                        }
                        if !self
                            .ptys
                            .get(name)
                            .is_some_and(|current| Arc::ptr_eq(current, &p))
                        {
                            return Ok(2);
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if args.is_empty() || self.ptys.contains_key(name) {
            return Err(Fault::error("missing command or duplicate pty name"));
        }
        let (console, output, input) = platform::Pty::open(has('e'))?;
        #[cfg(windows)]
        let mut console = console;
        let mut child_fds = fds.clone();
        child_fds.retain(|&fd, _| fd > 2);
        let child = self.spawn_worker(
            &args.join(&b' '),
            child_fds,
            platform::Launch::Pty(&console),
        )?;
        let fd = (10..)
            .find(|i| fds.get(i).is_none_or(Option::is_none))
            .unwrap();
        let output = Arc::new(output);
        self.persist_descriptor(fd, Some(output.clone()));
        self.ptys.insert(
            name.clone(),
            Arc::new(Mutex::new(Session {
                input: Some(input),
                #[cfg(windows)]
                stop_writer: console.stop_writer.take(),
                output,
                console: Some(console),
                #[cfg(windows)]
                child: Some(Box::new(child)),
                #[cfg(unix)]
                child: Some(child),
                fd,
                command: args.to_vec(),
                echo: has('e'),
                nonblocking: has('b'),
                partial: vec![],
            })),
        );
        self.assign(
            "REPLY",
            Data::Scalar(fd.to_string().into_bytes()),
            false,
            fds,
        )?;
        Ok(0)
    }
}
