// Follows zsh Src/exec.c (addfd and multios). See LICENSE.md.
use crate::{
    Fault, Result, Shell,
    platform::{self, Descriptors},
    word,
};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    sync::{Arc, Mutex, Weak},
    thread,
};
use zeta_parse::ast::Redirect;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Direction {
    Input,
    Output,
}
pub(crate) type Connected = BTreeMap<i32, Direction>;

struct Relay {
    endpoint: Weak<File>,
    worker: thread::JoinHandle<io::Result<()>>,
}

impl Relay {
    fn join(self) -> io::Result<()> {
        match self.worker.join().expect("descriptor relay panicked") {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    }
}

#[derive(Default)]
pub(super) struct PersistentRelays(Mutex<Vec<Relay>>);

impl PersistentRelays {
    #[cfg(unix)]
    pub fn active(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    pub fn reap_closed(&self) -> io::Result<()> {
        let mut result = Ok(());
        loop {
            // Release the lock before joining. The outer relay of a multio
            // chain may itself own the last writer to an inner relay.
            let relay = {
                let mut relays = self.0.lock().unwrap();
                let Some(i) = relays.iter().rposition(|r| r.endpoint.strong_count() == 0) else {
                    break;
                };
                relays.swap_remove(i)
            };
            if let Err(e) = relay.join() {
                result = Err(e);
            }
        }
        result
    }
}

// Keep every relay's join handle until the command drops its descriptor table.
// This also guarantees file output is complete before the next list item.
pub(crate) struct Redirections {
    pub fds: Descriptors,
    connected: Connected,
    pub changed: std::collections::BTreeSet<i32>,
    workers: Vec<Relay>,
}
fn open_exclusive(
    path: &std::path::Path,
    allow_empty: bool,
    env: &platform::Environment,
) -> io::Result<File> {
    let options = platform::FileOpen {
        write: true,
        exclusive: true,
        ..Default::default()
    };
    match options.open(path, env) {
        Err(exists) if exists.kind() == io::ErrorKind::AlreadyExists => {
            let file = OpenOptions::new().write(true).open(path)?;
            let meta = file.metadata()?;
            if meta.is_file() && !(allow_empty && meta.len() == 0) {
                Err(exists)
            } else {
                Ok(file)
            }
        }
        result => result,
    }
}

fn open_target(shell: &Shell<'_>, operator: &str, bytes: &[u8]) -> Result<Arc<File>> {
    let mut opts = platform::FileOpen::default();
    match operator {
        "<" => opts.read = true,
        "<>" => {
            opts.read = true;
            opts.write = true;
            opts.create = true;
        }
        "&>>" | ">>&" | ">>" => {
            opts.append = true;
            opts.create = shell.options.contains("clobber");
        }
        ">>|" | ">>!" | ">>&|" | ">>&!" | "&>>|" | "&>>!" => {
            opts.append = true;
            opts.create = true;
        }
        _ => {
            opts.write = true;
            opts.truncate = true;
            opts.create = true;
        }
    };
    let path = word::file_path(&shell.cwd, word::native(bytes)?);
    let exclusive = matches!(operator, ">" | ">&" | "&>") && !shell.options.contains("clobber");
    let allow_empty = shell.options.contains("clobberempty");
    let file = if exclusive {
        open_exclusive(&path, allow_empty, &shell.environment)
    } else {
        opts.open(&path, &shell.environment)
    };
    Ok(Arc::new(file.map_err(|e| {
        Fault::path(&String::from_utf8_lossy(bytes), e)
    })?))
}

impl Redirections {
    pub fn new(fds: Descriptors, connected: Connected) -> Self {
        Self {
            fds,
            connected,
            changed: Default::default(),
            workers: Vec::new(),
        }
    }
    pub fn apply(&mut self, shell: &mut Shell<'_>, redirects: &[Redirect<'_>]) -> Result<()> {
        for redir in redirects {
            let input = redir.operator.starts_with('<');
            let fd = match redir.fd {
                Some(s) if s.starts_with('{') && s.ends_with('}') => {
                    let key = &s[1..s.len() - 1];
                    if matches!(redir.operator, "<&" | ">&") && redir.target == "-" {
                        let fd = shell
                            .get(key)
                            .and_then(|v| String::from_utf8(v.scalar()).ok()?.parse::<i32>().ok())
                            .filter(|n| *n >= 0)
                            .ok_or_else(|| Fault::error("invalid descriptor parameter"))?;
                        if self.fds.get(&fd).is_none_or(Option::is_none) {
                            return Err(Fault::error(format!(
                                "failed to close file descriptor {fd}"
                            )));
                        }
                        fd
                    } else {
                        if !shell.options.contains("clobber")
                            && let Some(n) = shell.get(key).and_then(|v| {
                                String::from_utf8(v.scalar()).ok()?.parse::<i32>().ok()
                            })
                            && n >= 10
                            && self.fds.get(&n).is_some_and(Option::is_some)
                        {
                            return Err(Fault::error(format!(
                                "can't clobber parameter {key} containing file descriptor {n}"
                            )));
                        }
                        let fd = (10..)
                            .find(|i| self.fds.get(i).is_none_or(Option::is_none))
                            .unwrap();
                        shell.assign(
                            key,
                            super::Data::Scalar(fd.to_string().into_bytes()),
                            false,
                            &self.fds,
                        )?;
                        fd
                    }
                }
                Some(s) => s
                    .parse::<i32>()
                    .ok()
                    .filter(|n| *n >= 0)
                    .ok_or_else(|| Fault::unsupported(format!("descriptor {s}")))?,
                None => i32::from(!input),
            };
            self.changed.insert(fd);
            let mut both = redir.operator.starts_with("&>")
                || redir.operator.starts_with(">>&")
                || matches!(redir.operator, ">&|" | ">&!");
            let file = if redir.operator == "<"
                && let Some(code) = redir
                    .target
                    .strip_prefix("<(")
                    .and_then(|s| s.strip_suffix(')'))
            {
                let (read, write) = platform::pipe()?;
                let mut fds = self.fds.clone();
                fds.insert(1, Some(Arc::new(write)));
                let child = shell.spawn_worker(
                    &word::bytes(code, shell.encoding),
                    fds,
                    platform::Launch::Group,
                )?;
                shell.substitution_child(child);
                Arc::new(read)
            } else if let Some(i) = redir.document {
                let doc = &shell.script.documents[i];
                let body = if doc.quoted {
                    word::bytes(&doc.text, shell.encoding)
                } else {
                    shell
                        .fields(&doc.text, &self.fds, crate::expansion::Mode::HereDoc)?
                        .into_iter()
                        .map(|f| f.bytes)
                        .collect::<Vec<_>>()
                        .join(&b' ')
                };
                let mut file = tempfile::tempfile()?;
                file.write_all(&body)?;
                file.rewind()?;
                Arc::new(file)
            } else {
                if !matches!(redir.operator, "<<<" | ">&" | "<&") {
                    let names = if shell.options.contains("multios") {
                        shell.expand_words(&[redir.target], &self.fds)?
                    } else {
                        vec![shell.scalar(redir.target, &self.fds)?]
                    };
                    if names.is_empty() {
                        return Err(Fault::error(format!(
                            "redirection failed (no match): {}",
                            redir.target
                        )));
                    }
                    for bytes in names {
                        let file = open_target(shell, redir.operator, &bytes)?;
                        self.attach(shell, fd, file, input, both)?;
                    }
                    continue;
                }
                let bytes = shell.scalar(redir.target, &self.fds)?;
                let name = String::from_utf8_lossy(&bytes);
                match redir.operator {
                    "<<<" => {
                        let mut file = tempfile::tempfile()?;
                        file.write_all(&bytes)?;
                        file.write_all(b"\n")?;
                        file.rewind()?;
                        Arc::new(file)
                    }
                    ">&" | "<&" if name == "p" => shell.coprocess_fd(!input)?,
                    ">&" | "<&" if name == "-" => {
                        self.fds.insert(fd, None);
                        self.connected.remove(&fd);
                        continue;
                    }
                    ">&" | "<&" if name.parse::<i32>().is_ok() => {
                        let from = name.parse::<i32>().unwrap();
                        self.fds
                            .get(&from)
                            .and_then(Clone::clone)
                            .ok_or_else(|| Fault::error(format!("bad file descriptor: {name}")))?
                    }
                    ">&" => {
                        both = true;
                        open_target(shell, redir.operator, &bytes)?
                    }
                    op => return Err(Fault::unsupported(format!("redirection {op} {name}"))),
                }
            };
            self.attach(shell, fd, file, input, both)?;
        }
        Ok(())
    }

    fn attach(
        &mut self,
        shell: &Shell<'_>,
        fd: i32,
        file: Arc<File>,
        input: bool,
        both: bool,
    ) -> Result<()> {
        if !shell.options.contains("multios") {
            self.connected.remove(&fd);
        }
        if both {
            if !shell.options.contains("multios") {
                self.connected.remove(&2);
            }
            self.changed.insert(2);
            self.connect(2, file.clone(), Direction::Output)?;
        }
        self.connect(
            fd,
            file,
            if input {
                Direction::Input
            } else {
                Direction::Output
            },
        )?;
        Ok(())
    }

    pub fn pipe_stderr(&mut self) -> Result<()> {
        let stdout = self
            .fds
            .get(&1)
            .and_then(Clone::clone)
            .ok_or_else(|| Fault::error("bad file descriptor: 1"))?;
        self.connect(2, stdout, Direction::Output)
    }

    fn connect(&mut self, fd: i32, file: Arc<File>, dir: Direction) -> Result<()> {
        if let Some(old_dir) = self.connected.insert(fd, dir) {
            if old_dir != dir {
                return Err(Fault::error("file mode mismatch on fd"));
            }
            let old = self.fds.get(&fd).and_then(Clone::clone).unwrap();
            let (mut read, mut write) = platform::pipe()?;
            let (endpoint, worker) = match dir {
                Direction::Input => {
                    let worker = thread::Builder::new().spawn(move || {
                        io::copy(&mut &*old, &mut write)?;
                        io::copy(&mut &*file, &mut write)?;
                        Ok(())
                    })?;
                    (read, worker)
                }
                Direction::Output => {
                    let worker = thread::Builder::new().spawn(move || {
                        let mut buf = [0; 8192];
                        loop {
                            let n = read.read(&mut buf)?;
                            if n == 0 {
                                return Ok(());
                            }
                            (&*old).write_all(&buf[..n])?;
                            (&*file).write_all(&buf[..n])?;
                        }
                    })?;
                    (write, worker)
                }
            };
            let endpoint = Arc::new(endpoint);
            self.workers.push(Relay {
                endpoint: Arc::downgrade(&endpoint),
                worker,
            });
            self.fds.insert(fd, Some(endpoint));
        } else {
            self.fds.insert(fd, Some(file));
        }
        Ok(())
    }
    pub fn has_relays(&self) -> bool {
        !self.workers.is_empty()
    }
    pub fn persist(&mut self, relays: &PersistentRelays) {
        relays.0.lock().unwrap().append(&mut self.workers);
    }
    pub fn finish(self) -> io::Result<()> {
        drop(self.fds);
        let mut result = Ok(());
        for worker in self.workers {
            if let Err(e) = worker.join() {
                result = Err(e);
            }
        }
        result
    }
}
