// Follows Src/Modules/zpty.c. Copyright (c) 2000 Sven Wischnowsky.
// See LICENSE.md.
use super::*;
use platform::{JobBackend, JobState};
use std::{
    fs::File,
    io::Read,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct State {
    input: Option<Arc<File>>,
    #[cfg(windows)]
    stop_writer: Option<File>,
    console: Option<platform::Pty>,
    #[cfg(unix)]
    child: Option<platform::Child>,
    #[cfg(windows)]
    child: Option<Box<dyn JobBackend>>,
}

pub(super) struct Session {
    state: Mutex<State>,
    // Reads must have exclusive access to the partially matched line, and
    // writers must not interleave. Neither direction owns the lifecycle lock.
    partial: Mutex<Vec<u8>>,
    writer: Mutex<()>,
    closing: AtomicBool,
    output: Arc<File>,
    fd: i32,
    command: Vec<Vec<u8>>,
    echo: bool,
    nonblocking: bool,
}
impl Session {
    fn input(&self) -> Result<Arc<File>> {
        self.state
            .lock()
            .unwrap()
            .input
            .clone()
            .ok_or_else(|| Fault::error("PTY input closed"))
    }

    fn copy_input(&self, mut source: &File) -> Result<()> {
        let mut buf = [0; 8192];
        while !self.closing.load(Ordering::Acquire) {
            if !platform::ready(source, Duration::from_millis(25))? {
                continue;
            }
            let n = source.read(&mut buf)?;
            if n == 0 {
                break;
            }
            // Do not keep the worker's input open while waiting on stdin.
            self.input()?.as_ref().write_all(&buf[..n])?;
        }
        Ok(())
    }

    fn copy_output(
        &self,
        mut out: &std::fs::File,
        test: bool,
        interruptible: bool,
    ) -> io::Result<bool> {
        let mut partial = self.partial.lock().unwrap();
        let mut wrote = !partial.is_empty();
        out.write_all(&partial)?;
        partial.clear();
        let once = test || self.nonblocking;
        let mut buf = [0; 8192];
        while !self.closing.load(Ordering::Acquire) {
            if interruptible && signals::pending() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let running = self.pid()?.is_some();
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
    fn pid(&self) -> io::Result<Option<u32>> {
        let mut state = self.state.lock().unwrap();
        if !self.closing.load(Ordering::Acquire)
            && let Some(child) = &state.child
            && child
                .event(false)?
                .and_then(JobState::exit_status)
                .is_some()
        {
            state.child = None;
            // ConPTY may flush output while closing. Keep the reader available.
            if let Some(console) = state.console.take() {
                thread::spawn(move || drop(console));
            }
        }
        Ok(state.child.as_ref().map(|child| child.pid()))
    }
    fn read(
        &self,
        test: bool,
        line: bool,
        pattern: Option<&pattern::Pattern>,
        interruptible: bool,
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut partial = self.partial.lock().unwrap();
        let mut bytes = std::mem::take(&mut *partial);
        while !self.closing.load(Ordering::Acquire) {
            if interruptible && signals::pending() {
                *partial = bytes;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let running = self.pid()?.is_some();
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
                *partial = bytes;
                return Err(io::ErrorKind::Interrupted.into());
            }
            if !ready? {
                if once || !running {
                    if self.nonblocking && running && pattern.is_some() && !test {
                        *partial = bytes;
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
                    *partial = bytes;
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
        let state = self.state.get_mut().unwrap();
        #[cfg(windows)]
        {
            state.input.take();
            state.stop_writer.take();
            let mut child = state.child.take();
            let mut console = state.console.take();
            let output = self.output.clone();
            if child.is_some() || console.is_some() {
                // Drop has no caller to retry a timeout. Keep reading until EOF so
                // a worker flushing during shutdown cannot block on a full pipe.
                thread::spawn(move || drain_close(&mut child, &mut console, &output, None));
            }
        }
        #[cfg(unix)]
        if let Some(child) = state.child.take() {
            let _ = child.signal(1);
            thread::spawn(move || child.wait());
        }
        if let Some(console) = state.console.take() {
            thread::spawn(move || drop(console));
        }
    }
}
#[cfg(windows)]
fn close_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "PTY close timed out; retry zpty -d or force with zpty -df",
    )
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
    loop {
        let tick = Duration::from_millis(10).min(deadline.map_or(Duration::MAX, |end| {
            end.saturating_duration_since(std::time::Instant::now())
        }));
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
            return Err(close_timeout());
        }
    }
}
#[cfg(windows)]
fn lock_until<T>(
    lock: &Mutex<T>,
    deadline: std::time::Instant,
) -> io::Result<std::sync::MutexGuard<'_, T>> {
    loop {
        match lock.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("PTY lock poisoned"));
            }
            Err(std::sync::TryLockError::WouldBlock) => (),
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(close_timeout());
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

#[cfg(windows)]
impl Session {
    fn close(&self, force: bool, timeout: Duration) -> io::Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        self.closing.store(true, Ordering::Release);
        {
            let mut state = lock_until(&self.state, deadline)?;
            state.input.take();
            state.stop_writer.take();
        }
        // Do not race an existing reader for the final flush. Give it the
        // same deadline as shutdown and keep the job available after a timeout.
        let _reader = lock_until(&self.partial, deadline)?;
        let (mut child, mut console) = {
            let mut state = lock_until(&self.state, deadline)?;
            if force && let Some(child) = &state.child {
                child.signal(9)?;
            }
            (state.child.take(), state.console.take())
        };
        let result = drain_close(&mut child, &mut console, &self.output, Some(deadline));
        if result.is_err() {
            let mut state = self.state.lock().unwrap();
            state.child = child;
            state.console = console;
        }
        result
    }
}
#[cfg(test)]
#[test]
fn pattern_read_leaves_the_following_line_for_the_next_read() {
    let (read, mut write) = platform::pipe().unwrap();
    write.write_all(b"prompt>next\n").unwrap();
    let s = Session {
        state: Mutex::new(State {
            input: Some(Arc::new(write)),
            #[cfg(windows)]
            stop_writer: None,
            console: None,
            child: None,
        }),
        output: Arc::new(read),
        fd: 10,
        command: vec![],
        echo: false,
        nonblocking: true,
        partial: Mutex::default(),
        writer: Mutex::default(),
        closing: AtomicBool::default(),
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
    use std::sync::mpsc;

    #[test]
    fn waiting_reader_allows_a_writer_to_supply_its_reply() {
        struct Waiting(mpsc::SyncSender<()>, Arc<AtomicBool>);
        impl JobBackend for Waiting {
            fn pid(&self) -> u32 {
                42
            }
            fn event(&self, _: bool) -> io::Result<Option<JobState>> {
                let _ = self.0.try_send(());
                Ok(self.1.load(Ordering::Relaxed).then_some(JobState::Done(0)))
            }
            fn signal(&self, _: i32) -> io::Result<()> {
                panic!("unexpected signal")
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (read, write) = platform::pipe().unwrap();
        let mut rescue = write.try_clone().unwrap();
        let (waiting, started) = mpsc::sync_channel(1);
        let done = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Session {
            state: Mutex::new(State {
                input: Some(Arc::new(write)),
                stop_writer: None,
                console: None,
                child: Some(Box::new(Waiting(waiting, done.clone()))),
            }),
            output: Arc::new(read),
            fd: 10,
            command: vec![],
            echo: false,
            nonblocking: false,
            partial: Mutex::default(),
            writer: Mutex::default(),
            closing: AtomicBool::default(),
        });
        let run = |op: &[u8], value: &[u8]| {
            let fds = Descriptors::new();
            let mut shell = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
            shell.shell.ptys.insert(b"p".to_vec(), shared.clone());
            shell
                .shell
                .zpty(&[op.to_vec(), b"p".to_vec(), value.to_vec()], &fds)
                .unwrap()
        };
        let (finished, written) = mpsc::channel();
        thread::scope(|scope| {
            let reader = scope.spawn(|| run(b"-r", b"reply"));
            started.recv_timeout(Duration::from_secs(2)).unwrap();
            scope.spawn(|| finished.send(run(b"-wn", b"ok\n")).unwrap());
            let status = written.recv_timeout(Duration::from_secs(2));
            // Release a regressed reader before joining either thread.
            if status.is_err() {
                rescue.write_all(b"abort\n").unwrap();
            }
            assert_eq!(reader.join().unwrap(), 0);
            done.store(true, Ordering::Relaxed);
            assert_eq!(status, Ok(0));
        });
    }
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
            state: Mutex::new(State {
                input: Some(Arc::new(write)),
                stop_writer: Some(stop),
                child: Some(Box::new(worker)),
                console: None,
            }),
            output: read,
            fd: 10,
            command: vec![],
            echo: false,
            nonblocking: false,
            partial: Mutex::default(),
            writer: Mutex::default(),
            closing: AtomicBool::default(),
        };
        (session, observed)
    }

    #[test]
    fn close_deadline_includes_reader_contention_and_allows_retry() {
        let (session, observed) = session(Arc::new(AtomicBool::new(true)));
        let (finished, report) = mpsc::channel();
        thread::scope(|scope| {
            let busy = session.partial.lock().unwrap();
            scope.spawn(|| finished.send(session.close(false, Duration::ZERO)).unwrap());
            let result = report.recv_timeout(Duration::from_secs(1));
            drop(busy);
            assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
        });
        assert_eq!(session.pid().unwrap(), Some(42));
        session.close(false, Duration::from_secs(1)).unwrap();
        assert_eq!(
            observed.try_recv(),
            Ok(WorkerEvent::Released { drained: true })
        );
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
            let (session, observed) = session(acknowledge.clone());
            if delayed {
                assert_eq!(
                    session.close(false, Duration::ZERO).unwrap_err().kind(),
                    io::ErrorKind::TimedOut
                );
                assert_eq!(
                    session.state.lock().unwrap().child.as_ref().unwrap().pid(),
                    42
                );
                acknowledge.store(true, Ordering::Relaxed);
            }
            session.close(false, Duration::from_secs(1)).unwrap();
            assert!(session.state.lock().unwrap().child.is_none());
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
                    p.close(has('f'), Duration::from_secs(2))?;
                    #[cfg(unix)]
                    {
                        p.closing.store(true, Ordering::Release);
                        p.state.lock().unwrap().input.take();
                    }
                    p.fd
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
            for (name, p) in self.ptys.iter() {
                let mut out = platform::file(fds, 1)?;
                if has('L') {
                    write!(
                        out,
                        "zpty {}{}",
                        if p.echo { "-e " } else { "" },
                        if p.nonblocking { "-b " } else { "" }
                    )?;
                } else if let Some(pid) = p.pid()? {
                    write!(out, "({pid}) ")?;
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
                let _writer = p.writer.lock().unwrap();
                if args.is_empty() {
                    p.copy_input(platform::file(fds, 0)?)?;
                } else {
                    let input = p.input()?;
                    let mut input = input.as_ref();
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
                return Ok(i32::from(p.pid()?.is_none()));
            }
            if args.len() > 2 || has('m') && args.len() != 2 {
                return Err(Fault::error("zpty -r expects [parameter [pattern]]"));
            }
            let pattern = args.get(1).map(|s| self.compile_pattern(s)).transpose()?;
            let interruptible = self.host.is_some() && !self.in_trap;
            loop {
                let result = if args.is_empty() {
                    p.copy_output(platform::file(fds, 1)?, has('t'), interruptible)
                } else {
                    match p.read(has('t'), true, pattern.as_ref(), interruptible) {
                        Ok((bytes, matched)) if !bytes.is_empty() && (!has('m') || matched) => {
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
                    Ok(false) => {
                        return Ok(
                            if !p.closing.load(Ordering::Acquire) && p.pid()?.is_some() {
                                1
                            } else {
                                2
                            },
                        );
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {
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
        let fd = self.unused_descriptor(fds)?;
        let output = Arc::new(output);
        self.persist_descriptor(fd, Some(output.clone()));
        self.ptys.insert(
            name.clone(),
            Arc::new(Session {
                state: Mutex::new(State {
                    input: Some(Arc::new(input)),
                    #[cfg(windows)]
                    stop_writer: console.stop_writer.take(),
                    console: Some(console),
                    #[cfg(windows)]
                    child: Some(Box::new(child)),
                    #[cfg(unix)]
                    child: Some(child),
                }),
                output,
                fd,
                command: args.to_vec(),
                echo: has('e'),
                nonblocking: has('b'),
                partial: Mutex::default(),
                writer: Mutex::default(),
                closing: AtomicBool::default(),
            }),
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
