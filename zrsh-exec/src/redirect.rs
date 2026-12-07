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
    sync::Arc,
    thread,
};
use zrsh_parse::ast::Redirect;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Direction {
    Input,
    Output,
}
pub(crate) type Connected = BTreeMap<i32, Direction>;

// Keep every relay's join handle until the command drops its descriptor table.
// This also guarantees file output is complete before the next list item.
pub(crate) struct Redirections {
    pub fds: Descriptors,
    connected: Connected,
    pub changed: std::collections::BTreeSet<i32>,
    workers: Vec<thread::JoinHandle<io::Result<()>>>,
}
fn open_exclusive(path: &std::path::Path, allow_empty: bool) -> io::Result<File> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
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
                        shell
                            .get(key)
                            .and_then(|v| String::from_utf8(v.scalar()).ok()?.parse::<i32>().ok())
                            .filter(|n| *n >= 0)
                            .ok_or_else(|| Fault::error("invalid descriptor parameter"))?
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
            let mut both = matches!(redir.operator, "&>" | "&>>");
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
                    // Here-documents have double-quote backslash rules and literal quotes.
                    let mut raw = String::from("\"");
                    let mut it = doc.text.chars().peekable();
                    while let Some(c) = it.next() {
                        match c {
                            '"' => raw.push_str("\\\""),
                            '\\' if it.peek().is_some_and(|c| "\\$\x60\n".contains(*c)) => {
                                raw.push(c);
                                raw.push(it.next().unwrap());
                            }
                            '\\' => raw.push_str("\\\\"),
                            _ => raw.push(c),
                        }
                    }
                    raw.push('"');
                    shell.scalar(&raw, &self.fds)?
                };
                let mut file = tempfile::tempfile()?;
                file.write_all(&body)?;
                file.rewind()?;
                Arc::new(file)
            } else {
                let bytes = if matches!(redir.operator, "<<<" | ">&" | "<&") {
                    shell.scalar(redir.target, &self.fds)?
                } else {
                    let mut names = shell.expand_words(&[redir.target], &self.fds)?;
                    match names.len() {
                        1 => names.pop().unwrap(),
                        0 => {
                            return Err(Fault::error(format!(
                                "redirection failed (no match): {}",
                                redir.target
                            )));
                        }
                        _ => {
                            return Err(Fault::error(format!(
                                "ambiguous redirect: {}",
                                redir.target
                            )));
                        }
                    }
                };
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
                    "<" | "<>" | ">" | ">|" | ">!" | ">>" | ">>|" | ">>!" | "&>" | "&>>" | ">&" => {
                        both |= redir.operator == ">&";
                        let mut opts = OpenOptions::new();
                        match redir.operator {
                            "<" => opts.read(true),
                            "<>" => opts.read(true).write(true).create(true),
                            "&>>" | ">>" => {
                                opts.append(true).create(shell.options.contains("clobber"))
                            }
                            ">>|" | ">>!" => opts.append(true).create(true),
                            _ => opts.write(true).truncate(true).create(true),
                        };
                        #[cfg(windows)]
                        let path = if bytes == b"/dev/null" {
                            std::path::PathBuf::from("NUL")
                        } else {
                            shell.cwd.join(word::native(&bytes)?)
                        };
                        #[cfg(unix)]
                        let path = shell.cwd.join(word::native(&bytes)?);
                        let file = if matches!(redir.operator, ">" | ">&" | "&>")
                            && !shell.options.contains("clobber")
                        {
                            open_exclusive(&path, shell.options.contains("clobberempty"))
                        } else {
                            opts.open(path)
                        };
                        Arc::new(file.map_err(|e| Fault::path(&name, e))?)
                    }
                    op => return Err(Fault::unsupported(format!("redirection {op} {name}"))),
                }
            };
            if !shell.options.contains("multios") {
                self.connected.remove(&fd);
            }
            if both {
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
        }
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
            let endpoint = match dir {
                Direction::Input => {
                    self.workers.push(thread::Builder::new().spawn(move || {
                        io::copy(&mut &*old, &mut write)?;
                        io::copy(&mut &*file, &mut write)?;
                        Ok(())
                    })?);
                    read
                }
                Direction::Output => {
                    self.workers.push(thread::Builder::new().spawn(move || {
                        let mut buf = [0; 8192];
                        loop {
                            let n = read.read(&mut buf)?;
                            if n == 0 {
                                return Ok(());
                            }
                            (&*old).write_all(&buf[..n])?;
                            (&*file).write_all(&buf[..n])?;
                        }
                    })?);
                    write
                }
            };
            self.fds.insert(fd, Some(Arc::new(endpoint)));
        } else {
            self.fds.insert(fd, Some(file));
        }
        Ok(())
    }
    pub fn has_relays(&self) -> bool {
        !self.workers.is_empty()
    }
    pub fn finish(self) -> io::Result<()> {
        drop(self.fds);
        let mut result = Ok(());
        for worker in self.workers {
            if let Err(e) = worker.join().expect("descriptor relay panicked")
                && e.kind() != io::ErrorKind::BrokenPipe
            {
                result = Err(e);
            }
        }
        result
    }
}
