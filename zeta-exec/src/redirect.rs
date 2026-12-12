// Follows zsh Src/exec.c (addfd and multios). See LICENSE.md.
use crate::{
    Fault, Result, Shell,
    platform::{self, Descriptors},
    word,
};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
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
        self.worker.join().expect("descriptor relay panicked")
    }
}

pub(crate) struct PendingRelays(Vec<Relay>);

impl PendingRelays {
    pub(crate) fn is_finished(&self) -> bool {
        self.0.iter().all(|relay| relay.worker.is_finished())
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        let mut result = Ok(());
        for relay in self.0 {
            result = result.and(relay.join());
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn simulated(worker: impl FnOnce() -> io::Result<()> + Send + 'static) -> Self {
        Self(vec![Relay {
            endpoint: Weak::new(),
            worker: thread::spawn(worker),
        }])
    }
}

fn relay<const N: usize>(
    direction: Direction,
    mut source: impl Read,
    writers: [&mut dyn Write; N],
) -> io::Result<()> {
    let mut active = writers.map(Some);
    let mut result = Ok(());
    let mut buf = [0; 8192];
    loop {
        let n = match source.read(&mut buf) {
            Ok(0) => return result,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return result.and(Err(e)),
        };
        for slot in &mut active {
            if let Some(writer) = slot
                && let Err(e) = writer.write_all(&buf[..n])
            {
                // Only the command reading a concatenated input can cancel early.
                if direction == Direction::Input && e.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                result = result.and(Err(e));
                *slot = None;
            }
        }
        if active.iter().all(Option::is_none) {
            return result;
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
    fn here_input(&mut self, bytes: Vec<u8>, limit: usize) -> io::Result<Arc<File>> {
        if bytes.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "here input too large",
            ));
        }
        let (read, mut write) = platform::pipe()?;
        let endpoint = Arc::new(read);
        // read -t must see a here-string immediately. Prime an empty pipe
        // with at most the minimum atomic pipe write before starting a relay.
        let prefix = bytes.len().min(512);
        write.write_all(&bytes[..prefix])?;
        if prefix == bytes.len() {
            return Ok(endpoint);
        }
        let worker = thread::Builder::new()
            .spawn(move || relay(Direction::Input, &bytes[prefix..], [&mut write]))?;
        self.workers.push(Relay {
            endpoint: Arc::downgrade(&endpoint),
            worker,
        });
        Ok(endpoint)
    }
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
                        let fd = shell.unused_descriptor(&self.fds)?;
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
                key_span!(Spawn);
                Arc::new(shell.substitution_reader(&word::bytes(code, shell.encoding), &self.fds)?)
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
                self.here_input(body, 64 << 20)?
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
                        let mut bytes = bytes;
                        bytes.push(b'\n');
                        self.here_input(bytes, 64 << 20)?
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
            let (read, mut write) = platform::pipe()?;
            let (endpoint, worker) = match dir {
                Direction::Input => {
                    let worker = thread::Builder::new()
                        .spawn(move || relay(dir, (&*old).chain(&*file), [&mut write]))?;
                    (read, worker)
                }
                Direction::Output => {
                    let worker = thread::Builder::new()
                        .spawn(move || relay(dir, read, [&mut &*old, &mut &*file]))?;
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
    pub fn into_relays(self) -> PendingRelays {
        // Release the launcher's pipe ends before waiting for the child.
        PendingRelays(self.workers)
    }
    pub fn finish(self) -> io::Result<()> {
        self.into_relays().finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;

    #[test]
    fn here_inputs_are_bounded_and_drained_without_a_file() {
        let mut io = Redirections::new(Default::default(), Default::default());
        assert!(io.here_input(vec![0; 5], 4).is_err());
        assert!(!io.has_relays());
        let immediate = io.here_input(b"now\n".to_vec(), 4).unwrap();
        assert!(platform::ready(&immediate, std::time::Duration::ZERO).unwrap());
        assert!(!io.has_relays());
        let bytes = vec![b'h'; 128 << 10];
        let input = io.here_input(bytes.clone(), bytes.len()).unwrap();
        assert!(io.has_relays());
        let mut result = vec![];
        input.as_ref().read_to_end(&mut result).unwrap();
        assert_eq!(result, bytes);
        io.finish().unwrap();
    }

    #[test]
    fn broken_multio_output_preserves_sibling_and_reports_failure() {
        let (reader, broken) = platform::pipe().unwrap();
        drop(reader);
        let mut healthy = tempfile::tempfile().unwrap();
        let mut io = Redirections::new(Default::default(), Default::default());
        io.connect(1, Arc::new(broken), Direction::Output).unwrap();
        io.connect(1, Arc::new(healthy.try_clone().unwrap()), Direction::Output)
            .unwrap();
        let payload = vec![b'x'; 32 * 1024];
        let mut writer = io.fds[&1].as_deref().unwrap();
        writer.write_all(&payload).unwrap();
        assert_eq!(io.finish().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        healthy.rewind().unwrap();
        let mut received = Vec::new();
        healthy.read_to_end(&mut received).unwrap();
        assert_eq!(received, payload);
    }

    #[test]
    fn multio_input_allows_an_early_reader_close() {
        let mut io = Redirections::new(Default::default(), Default::default());
        let input = tempfile::tempfile().unwrap();
        input.set_len(128 * 1024).unwrap();
        io.connect(0, Arc::new(input), Direction::Input).unwrap();
        io.connect(0, Arc::new(tempfile::tempfile().unwrap()), Direction::Input)
            .unwrap();
        io.finish().unwrap();
    }
}
