// Follows zsh Src/exec.c (execlist, execpline, execpline2) and Src/jobs.c
// (storepipestats). Paul Falstad's zsh notice applies; see LICENSE.md.
mod output;
mod platform;
mod redirect;
#[cfg(test)]
mod tests;
mod word;

use platform::Descriptors;
use redirect::{Connected, Direction, Redirections};
use std::{
    collections::HashMap,
    env, fmt,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    thread,
};
use zrsh_parse::{ParseSource, SourceEncoding, ast::*};

#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    pub last: i32,
    /// Stage statuses in source order, before applying a leading '!'.
    pub pipeline: Vec<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Jump {
    Exit,
    Return,
    Unsupported,
}
enum Stage {
    Finished(i32),
    Running(platform::Child),
}
#[derive(Debug)]
struct Fault {
    code: i32,
    message: String,
    fatal: bool,
    builtin: Option<&'static str>,
}
type Result<T> = std::result::Result<T, Fault>;
impl Fault {
    fn error(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
            fatal: false,
            builtin: None,
        }
    }
    fn unsupported(what: impl fmt::Display) -> Self {
        Self {
            fatal: true,
            ..Self::error(format!("{what}: not yet supported"))
        }
    }
    fn path(path: &str, e: io::Error) -> Self {
        let msg = match e.kind() {
            io::ErrorKind::NotFound => "no such file or directory".into(),
            io::ErrorKind::PermissionDenied => "permission denied".into(),
            io::ErrorKind::NotADirectory => "not a directory".into(),
            _ => e.to_string(),
        };
        Self::error(format!("{msg}: {path}"))
    }
}
impl From<io::Error> for Fault {
    fn from(e: io::Error) -> Self {
        let code = if e.kind() == io::ErrorKind::BrokenPipe {
            141
        } else {
            1
        };
        Self {
            code,
            ..Self::error(e.to_string())
        }
    }
}

#[derive(Clone)]
struct Shell<'a> {
    script: &'a Script<'a>,
    source: &'a str,
    encoding: SourceEncoding,
    name: &'a str,
    cwd: PathBuf,
    old_cwd: Option<PathBuf>,
    functions: HashMap<Vec<u8>, &'a Command<'a>>,
    variables: HashMap<String, Vec<u8>>,
    environment: platform::Environment,
    last: i32,
    pipeline: Vec<i32>,
    jump: Option<Jump>,
    depth: usize,
    calls: usize,
}

pub fn execute(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
) -> io::Result<Status> {
    let cwd = env::current_dir()?;
    let fds = platform::inherited()?;
    Ok(run(script, source, name, cwd, &fds))
}

fn run(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    cwd: PathBuf,
    fds: &Descriptors,
) -> Status {
    let (source, encoding) = source.source();
    let mut environment = platform::Environment::inherited();
    environment.set("PWD", cwd.as_os_str());
    let mut shell = Shell {
        script,
        source,
        encoding,
        name,
        cwd,
        old_cwd: env::var_os("OLDPWD").map(PathBuf::from),
        functions: HashMap::new(),
        variables: HashMap::new(),
        environment,
        last: 0,
        pipeline: vec![0],
        jump: None,
        depth: 0,
        calls: 0,
    };
    let last = shell.list(&script.list, fds);
    Status {
        last,
        pipeline: shell.pipeline,
    }
}

impl<'a> Shell<'a> {
    fn literal(&self, raw: &str) -> Result<Vec<u8>> {
        word::literal(raw, self.last, self.encoding)
    }
    fn report(&mut self, e: Fault, fds: &Descriptors, token: Option<&str>) -> i32 {
        if e.code == 141 {
            self.jump = Some(Jump::Exit);
            return e.code;
        }
        if let Ok(mut err) = platform::file(fds, 2) {
            let line = token
                .and_then(|word| {
                    (word.as_ptr() as usize).checked_sub(self.source.as_ptr() as usize)
                })
                .and_then(|at| self.source.get(..at))
                .map_or(1, |prefix| {
                    1 + prefix.bytes().filter(|c| *c == b'\n').count()
                });
            let _ = write!(err, "{}:", self.name);
            if let Some(builtin) = e.builtin {
                let _ = write!(err, "{builtin}:");
            }
            let _ = writeln!(err, "{line}: {}", e.message);
        }
        if e.fatal {
            self.jump = Some(Jump::Unsupported);
        }
        e.code
    }

    fn list(&mut self, list: &'a List<'a>, fds: &Descriptors) -> i32 {
        self.depth += 1;
        // The parser accepts deeply nested ASTs. Grow the evaluation stack in
        // segments on demand; ordinary lists stay on the caller's thread.
        let status = if self.depth.is_multiple_of(24) {
            thread::scope(|scope| {
                thread::Builder::new()
                    .spawn_scoped(scope, || self.list_items(list, fds))
                    .map(|worker| worker.join().expect("shell evaluation panicked"))
            })
            .unwrap_or_else(|e| self.report(e.into(), fds, None))
        } else {
            self.list_items(list, fds)
        };
        self.depth -= 1;
        self.last = status;
        status
    }

    fn list_items(&mut self, list: &'a List<'a>, fds: &Descriptors) -> i32 {
        if list.is_empty() {
            return 0;
        }
        for item in list {
            if item.end != Terminator::Sync {
                return self.report(Fault::unsupported("background jobs"), fds, None);
            }
            self.eval_pipeline(&item.first, fds);
            for (op, pipe) in &item.rest {
                if self.jump.is_some() {
                    break;
                }
                if (self.last == 0) == (*op == Logic::And) {
                    self.eval_pipeline(pipe, fds);
                }
            }
            if self.jump.is_some() {
                break;
            }
        }
        self.last
    }

    fn eval_pipeline(&mut self, pipe: &'a Pipeline<'a>, fds: &Descriptors) {
        let result = match (&pipe.prefix, pipe.commands.as_slice()) {
            (Some(Prefix::Coproc), _) => Err(Fault::unsupported("coprocess")),
            (_, []) => Ok(vec![0]),
            (_, [cmd]) => Ok(vec![self.command(
                cmd,
                fds.clone(),
                Connected::new(),
                false,
            )]),
            _ => self.stages(pipe, fds),
        };
        self.pipeline = match result {
            Ok(statuses) => statuses,
            Err(e) => vec![self.report(e, fds, None)],
        };
        let last = *self.pipeline.last().unwrap();
        self.last = if self.jump == Some(Jump::Unsupported) {
            1
        } else if pipe.prefix == Some(Prefix::Not) && self.jump.is_none() {
            i32::from(last == 0)
        } else {
            last
        };
    }

    fn stages(&mut self, pipe: &'a Pipeline<'a>, inherited: &Descriptors) -> Result<Vec<i32>> {
        thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut input = None;
            let mut last = 0;
            for (i, cmd) in pipe.commands.iter().enumerate() {
                let mut fds = inherited.clone();
                let mut connected = Connected::new();
                if let Some(reader) = input.take() {
                    fds.insert(0, Some(reader));
                    connected.insert(0, Direction::Input);
                }
                if let Some(link) = pipe.pipes.get(i) {
                    let (reader, writer) = platform::pipe()?;
                    input = Some(Arc::new(reader));
                    fds.insert(1, Some(Arc::new(writer)));
                    connected.insert(1, Direction::Output);
                    let mut child = self.clone();
                    workers.push(thread::Builder::new().spawn_scoped(scope, move || {
                        let code = child.command(cmd, fds, connected, *link == Pipe::StdoutStderr);
                        (i32::from(code as u8), child.jump)
                    })?);
                } else {
                    last = self.command(cmd, fds, connected, false);
                }
            }
            let mut statuses = Vec::with_capacity(pipe.commands.len());
            for worker in workers {
                let (code, jump) = worker.join().expect("pipeline stage panicked");
                if jump == Some(Jump::Unsupported) {
                    self.jump = jump;
                }
                statuses.push(code);
            }
            statuses.push(last);
            Ok(statuses)
        })
    }

    fn command(
        &mut self,
        cmd: &'a Command<'a>,
        fds: Descriptors,
        connected: Connected,
        pipe_err: bool,
    ) -> i32 {
        // Resolve arguments before opening files. An unsupported expansion
        // must not truncate a file as a side effect of the failed command.
        // Named functions save their redirections and open them at call time.
        let defining = matches!(&cmd.form, Form::Function { names,.. } if !names.is_empty());
        let mut io = Redirections::new(fds, connected);
        let result = (|| {
            let words = match &cmd.form {
                Form::Simple(parts) => Some(self.words(parts)?),
                _ => None,
            };
            if !defining {
                io.apply(self, &cmd.redirections)?;
            }
            if pipe_err {
                io.pipe_stderr()?;
            }
            match words {
                Some(words) => self.simple(&words, &io.fds),
                None => self.form(cmd, &io.fds).map(Stage::Finished),
            }
        })();
        let token = match &cmd.form {
            Form::Simple(parts) => parts.iter().find_map(|part| {
                if let Part::Word(w) = part {
                    Some(*w)
                } else {
                    None
                }
            }),
            _ => None,
        };
        let stage = result.unwrap_or_else(|e| Stage::Finished(self.report(e, &io.fds, token)));
        // Once the child owns the descriptors, the launcher must release its
        // copies. A neighbour may be waiting for EOF while the child is alive.
        let finish = io.finish();
        let status = match stage {
            Stage::Running(child) => child.wait().unwrap_or(1),
            Stage::Finished(code) => code,
        };
        if finish.is_ok() { status } else { 1 }
    }

    fn form(&mut self, cmd: &'a Command<'a>, fds: &Descriptors) -> Result<i32> {
        match &cmd.form {
            Form::Group(body) => Ok(self.list(body, fds)),
            Form::Subshell(body) => {
                let mut child = self.clone();
                let code = child.list(body, fds);
                if child.jump == Some(Jump::Unsupported) {
                    self.jump = child.jump;
                }
                Ok(i32::from(code as u8))
            }
            Form::If {
                branches,
                otherwise,
            } => {
                for (test, body) in branches {
                    let code = self.list(test, fds);
                    if self.jump.is_some() {
                        return Ok(code);
                    }
                    if code == 0 {
                        return Ok(self.list(body, fds));
                    }
                }
                Ok(otherwise.as_ref().map_or(0, |body| self.list(body, fds)))
            }
            Form::While {
                until,
                condition,
                body,
            } => {
                let mut result = 0;
                loop {
                    let code = self.list(condition, fds);
                    if self.jump.is_some() {
                        return Ok(code);
                    }
                    if (code == 0) == *until {
                        break;
                    }
                    result = self.list(body, fds);
                    if self.jump.is_some() {
                        break;
                    }
                }
                Ok(result)
            }
            Form::For {
                header:
                    Iteration::Words {
                        names,
                        words: Some(words),
                    },
                body,
            } => {
                let words = words
                    .iter()
                    .map(|w| self.literal(w))
                    .collect::<Result<Vec<_>>>()?;
                let mut code = 0;
                for values in words.chunks(names.len()) {
                    for (i, name) in names.iter().enumerate() {
                        let value = values.get(i).cloned().unwrap_or_default();
                        if self.environment.get(name).is_some() {
                            self.environment.set(name, word::native(&value)?);
                        }
                        self.variables.insert((*name).into(), value);
                    }
                    code = self.list(body, fds);
                    if self.jump.is_some() {
                        break;
                    }
                }
                Ok(code)
            }
            Form::Case { subject, arms } => {
                let subject = self.literal(subject)?;
                let mut fall_through = false;
                let mut result = 0;
                for arm in arms {
                    let mut matches = fall_through;
                    for pattern in &arm.patterns {
                        if matches {
                            break;
                        }
                        matches = self.literal(pattern)? == subject;
                    }
                    if matches {
                        result = self.list(&arm.body, fds);
                        if self.jump.is_some() || arm.action == CaseAction::Stop {
                            break;
                        }
                        fall_through = arm.action == CaseAction::FallThrough;
                    }
                }
                Ok(result)
            }
            Form::Function {
                names,
                arguments,
                body,
                traced,
            } => {
                if *traced {
                    return Err(Fault::unsupported("traced functions"));
                }
                if names.is_empty() {
                    for arg in arguments {
                        self.literal(arg)?;
                    }
                    return self.call(body, fds);
                }
                for name in names {
                    self.functions.insert(self.literal(name)?, cmd);
                }
                Ok(0)
            }
            other => Err(Fault::unsupported(match other {
                Form::For { .. } => "non-literal for loop",
                Form::Select { .. } => "select",
                Form::Repeat { .. } => "repeat",
                Form::Arithmetic(_) => "arithmetic",
                Form::Test(_) => "[[",
                Form::Always { .. } => "always",
                Form::Time(_) => "time",
                _ => unreachable!(),
            })),
        }
    }

    fn call(&mut self, body: &'a List<'a>, fds: &Descriptors) -> Result<i32> {
        if self.calls >= 500 {
            return Err(Fault::error("maximum nested function level reached"));
        }
        self.calls += 1;
        let status = self.list(body, fds);
        self.calls -= 1;
        if self.jump == Some(Jump::Return) {
            self.jump = None;
        }
        Ok(status)
    }

    fn words(&self, parts: &[Part<'_>]) -> Result<Vec<Vec<u8>>> {
        parts
            .iter()
            .map(|part| match part {
                Part::Word(raw) => self.literal(raw),
                Part::Assignment { .. } => Err(Fault::unsupported("assignment")),
                Part::Precommand(p) => Err(Fault::unsupported(format!("precommand {p}"))),
            })
            .collect()
    }

    fn simple(&mut self, words: &[Vec<u8>], fds: &Descriptors) -> Result<Stage> {
        let Some((name, args)) = words.split_first() else {
            // The default non-interactive NULLCMD copies the redirected stream.
            io::copy(&mut platform::file(fds, 0)?, &mut platform::file(fds, 1)?)?;
            return Ok(Stage::Finished(0));
        };
        if let Some(&def) = self.functions.get(name) {
            let Form::Function { body, .. } = &def.form else {
                unreachable!()
            };
            let mut io = Redirections::new(fds.clone(), Connected::new());
            let result = io
                .apply(self, &def.redirections)
                .and_then(|()| self.call(body, &io.fds))
                .unwrap_or_else(|e| self.report(e, &io.fds, None));
            io.finish()?;
            return Ok(Stage::Finished(result));
        }
        let status = match name.as_slice() {
            b":" | b"true" => Ok(0),
            b"false" => Ok(1),
            b"echo" | b"print" => {
                let bytes = output::output(name == b"echo", args)?;
                if let Ok(mut out) = platform::file(fds, 1) {
                    out.write_all(&bytes)?;
                }
                Ok(0)
            }
            b"exit" | b"return" => {
                let name = String::from_utf8_lossy(name);
                let code = match args {
                    [] => self.last,
                    [n] => String::from_utf8_lossy(n).parse::<i64>().map_err(|_| {
                        Fault::unsupported(format!(
                            "{name} arithmetic argument {}",
                            String::from_utf8_lossy(n)
                        ))
                    })? as i32,
                    _ => return Err(Fault::error(format!("{name}: too many arguments"))),
                };
                self.jump = Some(if name == "exit" {
                    Jump::Exit
                } else {
                    Jump::Return
                });
                Ok(code)
            }
            b"cd" => self.cd(args, fds).map_err(|e| Fault {
                builtin: Some("cd"),
                ..e
            }),
            b"jobs" | b"fg" | b"bg" => Err(Fault::unsupported(String::from_utf8_lossy(name))),
            _ => return self.external(name, args, fds).map(Stage::Running),
        }?;
        Ok(Stage::Finished(status))
    }

    fn cd(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let args = if args.first().is_some_and(|s| s == b"--") {
            &args[1..]
        } else {
            args
        };
        let dest = match args {
            [] if self.variables.contains_key("HOME") => {
                PathBuf::from(word::native(&self.variables["HOME"])?)
            }
            [] => self
                .environment
                .get("HOME")
                .or_else(|| self.environment.get("USERPROFILE"))
                .map(PathBuf::from)
                .ok_or_else(|| Fault::error("HOME not set"))?,
            [s] if s == b"-" => self
                .old_cwd
                .clone()
                .ok_or_else(|| Fault::error("OLDPWD not set"))?,
            [s] => PathBuf::from(word::native(s)?),
            _ => return Err(Fault::error("too many arguments")),
        };
        let path = platform::directory(&self.cwd.join(&dest))
            .map_err(|e| Fault::path(&dest.to_string_lossy(), e))?;
        self.old_cwd = Some(std::mem::replace(&mut self.cwd, path));
        self.environment
            .set("OLDPWD", self.old_cwd.as_ref().unwrap().as_os_str());
        self.environment.set("PWD", self.cwd.as_os_str());
        if args.first().is_some_and(|s| s == b"-") {
            writeln!(platform::file(fds, 1)?, "{}", self.cwd.display())?;
        }
        Ok(0)
    }
    fn external(
        &self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<platform::Child> {
        let native = word::native(name)?;
        let argv = args
            .iter()
            .map(|arg| word::native(arg))
            .collect::<Result<Vec<_>>>()?;
        let child =
            platform::spawn(native, &argv, &self.cwd, fds, &self.environment).map_err(|e| {
                let name = native.to_string_lossy();
                let (code, message) = if e.kind() == io::ErrorKind::NotFound {
                    let message = if name.contains('/') || cfg!(windows) && name.contains('\\') {
                        Fault::path(&name, e).message
                    } else {
                        format!("command not found: {name}")
                    };
                    (127, message)
                } else {
                    (126, Fault::path(&name, e).message)
                };
                Fault {
                    code,
                    ..Fault::error(message)
                }
            })?;
        Ok(child)
    }
}
