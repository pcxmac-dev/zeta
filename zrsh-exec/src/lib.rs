// Follows zsh Src/exec.c (execlist, execpline, execpline2) and Src/jobs.c
// (storepipestats). Paul Falstad's zsh notice applies; see LICENSE.md.
mod arithmetic;
mod builtins;
mod expansion;
mod fc;
mod functions;
mod modules;
mod session;
mod zutil;
pub use session::{InputResult, Interactive};
mod glob;
pub mod history;
mod output;
mod params;
mod pattern;
mod platform;
mod redirect;
#[cfg(test)]
mod tests;
mod word;
pub mod zle;

use params::{Data, Parameter, Saved};
use platform::Descriptors;
use redirect::{Connected, Direction, Redirections};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
    Break(usize),
    Continue(usize),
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
    state: Runtime,
}

#[derive(Clone)]
struct Definition {
    no_alias: bool,
    definition: Arc<[u8]>,
    documents: Vec<zrsh_lex::heredoc::HereDoc>,
}

#[derive(Clone)]
struct Runtime {
    modules: modules::Modules,
    permanent_fds: BTreeMap<i32, (u64, Option<Arc<std::fs::File>>)>,
    fd_revision: u64,
    styles: Vec<zutil::Style>,
    keymaps: zle::Keymaps,
    widgets: BTreeMap<String, Vec<u8>>,
    completion_widgets: BTreeMap<String, (String, Vec<u8>)>,
    editor: Option<Box<zle::Editor>>,
    buffer_stack: Vec<(String, usize)>,
    cwd: PathBuf,
    old_cwd: Option<PathBuf>,
    functions: HashMap<Vec<u8>, functions::Function>,
    callstack: Vec<Vec<u8>>,
    aliases: BTreeMap<Vec<u8>, Vec<u8>>,
    active_aliases: HashSet<Vec<u8>>,
    no_alias: bool,
    optchar: usize,
    emulation: String,
    history: history::History,
    history_stack: Vec<fc::Context>,
    active_event: Option<usize>,
    variables: BTreeMap<String, Parameter>,
    scopes: Vec<HashMap<String, Saved>>,
    positional: Vec<Vec<u8>>,
    argzero: Vec<u8>,
    previous_arg: Vec<u8>,
    line: usize,
    options: HashSet<String>,
    seconds: std::time::Instant,
    seconds_offset: i64,
    math_depth: usize,
    expand_depth: usize,
    random: u32,
    substitution_status: Option<i32>,
    environment: platform::Environment,
    last: i32,
    pipeline: Vec<i32>,
    jump: Option<Jump>,
    depth: usize,
    calls: usize,
}

impl std::ops::Deref for Shell<'_> {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        &self.state
    }
}
impl std::ops::DerefMut for Shell<'_> {
    fn deref_mut(&mut self) -> &mut Runtime {
        &mut self.state
    }
}

pub fn execute(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
) -> io::Result<Status> {
    execute_with_args(script, source, name, &[])
}

pub fn execute_with_args(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
) -> io::Result<Status> {
    let cwd = env::current_dir()?;
    let fds = platform::inherited()?;
    Ok(run(
        script,
        source,
        name,
        new_runtime(name, cwd, args),
        &fds,
    ))
}

/// CLI startup shares the same state as the command or script it precedes.
pub fn execute_cli(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
    rcs: bool,
    interactive: bool,
) -> io::Result<Status> {
    let mut fds = platform::inherited()?;
    let (src, encoding) = source.source();
    let mut shell = Shell {
        script,
        source: src,
        encoding,
        name,
        state: new_runtime(name, env::current_dir()?, args),
    };
    if !rcs {
        shell.options.insert("norcs".into());
    }
    if interactive {
        shell.options.insert("interactive".into());
    }
    shell.startup(&mut fds)?;
    Ok(run(script, source, name, shell.state, &fds))
}
fn run(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    state: Runtime,
    fds: &Descriptors,
) -> Status {
    let (source, encoding) = source.source();
    let mut shell = Shell {
        script,
        source,
        encoding,
        name,
        state,
    };
    let last = if shell.jump == Some(Jump::Exit) {
        shell.last
    } else {
        shell.list(&script.list, fds)
    };
    Status {
        last,
        pipeline: shell.state.pipeline,
    }
}

fn new_runtime(name: &str, cwd: PathBuf, args: &[std::ffi::OsString]) -> Runtime {
    let mut environment = platform::Environment::inherited();
    #[cfg(windows)]
    if environment.get("HOME").is_none()
        && !env::args_os().next().is_some_and(|arg| {
            std::path::Path::new(&arg)
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("sh"))
        })
        && let Some(home) = environment
            .get("USERPROFILE")
            .map(std::ffi::OsStr::to_owned)
    {
        environment.set("HOME", &home);
    }
    environment.set("PWD", cwd.as_os_str());
    Runtime {
        modules: Default::default(),
        permanent_fds: BTreeMap::new(),
        fd_revision: 0,
        styles: vec![],
        keymaps: zle::Keymaps::default(),
        widgets: BTreeMap::new(),
        completion_widgets: BTreeMap::new(),
        editor: None,
        buffer_stack: vec![],
        history: history::History::default(),
        history_stack: vec![],
        active_event: None,
        cwd,
        old_cwd: env::var_os("OLDPWD").map(PathBuf::from),
        functions: HashMap::new(),
        callstack: vec![],
        aliases: BTreeMap::new(),
        active_aliases: HashSet::new(),
        no_alias: false,
        optchar: 0,
        emulation: "zsh".into(),
        variables: BTreeMap::new(),
        scopes: vec![],
        positional: args.iter().map(|s| s.as_encoded_bytes().to_vec()).collect(),
        argzero: name.as_bytes().to_vec(),
        previous_arg: vec![],
        line: 1,
        options: [
            "aliases",
            "functionargzero",
            "banghist",
            "appendhistory",
            "multios",
            "glob",
            "nomatch",
            "bareglobqual",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        seconds: std::time::Instant::now(),
        seconds_offset: 0,
        math_depth: 0,
        expand_depth: 0,
        random: std::process::id()
            ^ std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos(),
        substitution_status: None,
        environment,
        last: 0,
        pipeline: vec![0],
        jump: None,
        depth: 0,
        calls: 0,
    }
}

impl<'a> Shell<'a> {
    fn startup(&mut self, fds: &mut Descriptors) -> io::Result<()> {
        for file in [".zshenv", ".zshrc"] {
            if self.options.contains("norcs")
                || self.jump == Some(Jump::Exit)
                || file == ".zshrc" && !self.options.contains("interactive")
            {
                break;
            }
            let Some(dir) = self.get("ZDOTDIR").or_else(|| self.get("HOME")) else {
                continue;
            };
            let dir = dir.scalar();
            let path = self
                .cwd
                .join(word::native(&dir).map_err(|e| io::Error::other(e.message))?)
                .join(file);
            let source = match zrsh_lex::read_script(&path) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let revision = self.fd_revision;
            if let Err(f) = self.evaluate(&source, &path.to_string_lossy(), fds, None) {
                self.report(f, fds, None);
            }
            self.update_descriptors(revision, fds);
            if self.jump != Some(Jump::Exit) {
                self.jump = None;
            }
        }
        Ok(())
    }
    fn evaluate(
        &mut self,
        bytes: &[u8],
        name: &str,
        fds: &Descriptors,
        function: Option<&Definition>,
    ) -> Result<i32> {
        let source = zrsh_parse::decode_source(bytes);
        let mut script = zrsh_parse::parse(&source).map_err(|e| Fault::error(e.message))?;
        if let Some(def) = function {
            script.documents.clone_from(&def.documents);
        }
        let mut nested = Shell {
            script: &script,
            source: &source,
            encoding: source.encoding(),
            name,
            state: self.state.clone(),
        };
        let result = if function.is_some() {
            let cmd = &script.list[0].first.commands[0];
            let Form::Function { body, .. } = &cmd.form else {
                return Err(Fault::error("invalid function definition"));
            };
            let mut io = Redirections::new(fds.clone(), Connected::new());
            let result = io
                .apply(&mut nested, &cmd.redirections)
                .map(|()| nested.list(body, &io.fds));
            io.finish()?;
            result
        } else {
            Ok(nested.list(&script.list, fds))
        };
        self.state = nested.state;
        result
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
            if self.options.contains("interactive") && self.name == "zsh" {
                let _ = writeln!(err, "{}: {}", e.builtin.unwrap_or(self.name), e.message);
                if e.fatal {
                    self.jump = Some(Jump::Unsupported);
                }
                return e.code;
            }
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

    fn persist_descriptor(&mut self, fd: i32, file: Option<Arc<std::fs::File>>) {
        self.fd_revision += 1;
        let revision = self.fd_revision;
        self.permanent_fds.insert(fd, (revision, file));
    }
    fn leave_loop(&mut self) -> bool {
        self.jump = match self.jump {
            None => return false,
            Some(Jump::Continue(1)) => {
                self.jump = None;
                return false;
            }
            Some(Jump::Break(1)) => None,
            Some(Jump::Break(n)) => Some(Jump::Break(n - 1)),
            Some(Jump::Continue(n)) => Some(Jump::Continue(n - 1)),
            jump => jump,
        };
        true
    }
    fn update_descriptors(&self, revision: u64, effective: &mut Descriptors) {
        for (&fd, (change, file)) in &self.permanent_fds {
            if *change > revision {
                effective.insert(fd, file.clone());
            }
        }
    }
    fn list_items(&mut self, list: &'a List<'a>, inherited: &Descriptors) -> i32 {
        let mut effective = inherited.clone();
        let mut revision = self.fd_revision;
        let mut pipeline = |shell: &mut Self, pipe: &'a Pipeline<'a>| {
            shell.eval_pipeline(pipe, &effective);
            if revision != shell.fd_revision {
                shell.update_descriptors(revision, &mut effective);
                revision = shell.fd_revision;
            }
        };
        if list.is_empty() {
            return 0;
        }
        for item in list {
            if item.end != Terminator::Sync {
                return self.report(Fault::unsupported("background jobs"), inherited, None);
            }
            pipeline(self, &item.first);
            for (op, pipe) in &item.rest {
                if self.jump.is_some() {
                    break;
                }
                if (self.last == 0) == (*op == Logic::And) {
                    pipeline(self, pipe);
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
        let last = if self.options.contains("pipefail") {
            self.pipeline
                .iter()
                .rev()
                .copied()
                .find(|&v| v != 0)
                .unwrap_or(0)
        } else {
            *self.pipeline.last().unwrap()
        };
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
                        (platform::process_status(code), child.jump)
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
        let token = match &cmd.form {
            Form::Simple(parts) => parts.iter().find_map(|p| match p {
                Part::Word(w) => Some(*w),
                Part::Assignment { name, .. } => Some(*name),
                _ => None,
            }),
            Form::Arithmetic(expr) => Some(*expr),
            _ => None,
        };
        if let Some(prefix) = token
            .and_then(|w| (w.as_ptr() as usize).checked_sub(self.source.as_ptr() as usize))
            .and_then(|i| self.source.get(..i))
        {
            self.line = 1 + prefix.bytes().filter(|&b| b == b'\n').count();
        }
        let mut temporary = HashMap::new();
        let result = (|| {
            let words = match &cmd.form {
                Form::Simple(parts) => Some(
                    self.prepare(parts, &io.fds, &mut temporary)
                        .inspect_err(|e| {
                            if !e.fatal {
                                self.jump = Some(Jump::Exit);
                            }
                        })?,
                ),
                _ => None,
            };
            if let Some(p) = &words
                && p.precommand == Some("exec")
                && !p.words.is_empty()
            {
                return Err(Fault::unsupported("exec with command"));
            }
            if !defining {
                io.apply(self, &cmd.redirections)?;
            }
            if pipe_err {
                io.pipe_stderr()?;
            }
            if let Some(prepared) = &words
                && prepared.precommand == Some("exec")
            {
                if io.has_relays() {
                    return Err(Fault::unsupported("persistent multio redirection"));
                }
                for &fd in &io.changed {
                    self.persist_descriptor(fd, io.fds.get(&fd).cloned().flatten());
                }
                return Ok(Stage::Finished(0));
            }
            match words {
                Some(prepared) => self.execute_simple(prepared, &io.fds),
                None => self.form(cmd, &io.fds).map(Stage::Finished),
            }
        })();
        self.restore(temporary);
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
                Ok(platform::process_status(code))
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
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(result)
            }
            Form::For {
                header: Iteration::Words { names, words },
                body,
            } => {
                let words = if let Some(words) = words {
                    self.expand_words(words, fds)?
                } else {
                    self.positional.clone()
                };
                let mut code = 0;
                for values in words.chunks(names.len()) {
                    for (i, name) in names.iter().enumerate() {
                        let value = values.get(i).cloned().unwrap_or_default();
                        self.assign(name, Data::Scalar(value), false, fds)?;
                    }
                    code = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(code)
            }
            Form::For {
                header: Iteration::Arithmetic([init, test, step]),
                body,
            } => {
                self.math_word(init, fds)?;
                let mut status = 0;
                while test.trim().is_empty() || self.math_word(test, fds)?.truth() {
                    status = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                    self.math_word(step, fds)?;
                }
                Ok(status)
            }
            Form::Case { subject, arms } => {
                let subject = self.scalar(subject, fds)?;
                let mut fall_through = false;
                let mut result = 0;
                for arm in arms {
                    let mut matches = fall_through;
                    for pattern in &arm.patterns {
                        if matches {
                            break;
                        }
                        let source = self.pattern_argument(pattern, fds)?;
                        matches =
                            self.match_pattern(&self.compile_pattern(&source)?, &subject, fds)?;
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
                definition,
                documents,
            } => {
                if *traced {
                    return Err(Fault::unsupported("traced functions"));
                }
                if names.is_empty() {
                    let args = self.expand_words(arguments, fds)?;
                    let status = self.function_scope(None, &args, |sh| Ok(sh.list(body, fds)));
                    self.previous_arg = args.last().cloned().unwrap_or_default();
                    return status;
                }
                for key in self.expand_words(names, fds)? {
                    let saved = Definition {
                        no_alias: self.no_alias,
                        definition: word::bytes(definition, self.encoding).into(),
                        documents: self.script.documents[documents.clone()].to_vec(),
                    };
                    self.functions
                        .insert(key, functions::Function::Defined(saved));
                }
                Ok(0)
            }
            Form::Arithmetic(expr) => self
                .math_word(expr, fds)
                .map(|v| i32::from(!v.truth()))
                .map_err(|e| Fault { code: 2, ..e }),
            Form::Repeat { count, body } => {
                let n = self.math_word(count, fds)?.integer();
                let mut status = 0;
                for _ in 0..n {
                    status = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(status)
            }
            Form::Test(cond) => Ok(i32::from(!self.condition(cond, fds)?)),
            Form::Always { body, cleanup } => {
                let code = self.list(body, fds);
                let jump = self.jump.take();
                self.list(cleanup, fds);
                if self.jump.is_none() {
                    self.jump = jump;
                }
                Ok(code)
            }
            other => Err(Fault::unsupported(match other {
                Form::Select { .. } => "select",

                Form::Time(_) => "time",
                _ => unreachable!(),
            })),
        }
    }

    fn function_scope(
        &mut self,
        name: Option<&[u8]>,
        args: &[Vec<u8>],
        work: impl FnOnce(&mut Self) -> Result<i32>,
    ) -> Result<i32> {
        if self.calls >= 500 {
            return Err(Fault::error("maximum nested function level reached"));
        }
        self.calls += 1;
        let argv = std::mem::replace(&mut self.positional, args.to_vec());
        let zero = self.argzero.clone();
        if let Some(name) = name
            && self.options.contains("functionargzero")
        {
            self.argzero = name.into();
        }
        self.scopes.push(HashMap::new());
        let opts = self.options.clone();
        let emulation = self.emulation.clone();
        self.callstack.push(name.unwrap_or(b"(anon)").into());
        let optind = self.snapshot("OPTIND");
        let optchar = std::mem::take(&mut self.optchar);
        self.variables.remove("OPTIND");
        let status = work(self);
        self.restore(HashMap::from([("OPTIND".into(), optind)]));
        self.optchar = optchar;
        self.callstack.pop();
        if self.options.contains("localoptions") {
            self.options = opts;
            self.emulation = emulation;
        }
        let scope = self.scopes.pop().unwrap();
        self.restore(scope);
        self.positional = argv;
        self.argzero = zero;
        self.calls -= 1;
        if self.jump == Some(Jump::Return) {
            self.jump = None;
        }
        status
    }

    fn simple(
        &mut self,
        words: &[Vec<u8>],
        fds: &Descriptors,
        precommand: Option<&str>,
    ) -> Result<Stage> {
        let Some((name, args)) = words.split_first() else {
            // The default non-interactive NULLCMD copies the redirected stream.
            io::copy(&mut platform::file(fds, 0)?, &mut platform::file(fds, 1)?)?;
            return Ok(Stage::Finished(0));
        };
        if precommand.is_none() && self.functions.contains_key(name) {
            let result = self.call_function(name, args, fds)?;
            return Ok(Stage::Finished(result));
        }
        if let Some(result) = self.builtin(name, args, fds) {
            return result.map(Stage::Finished);
        }
        let status = match name.as_slice() {
            b":" | b"true" => Ok(0),
            b"false" => Ok(1),
            b"echo" => {
                let bytes = if self.options.contains("bsdecho") {
                    let mut a = vec![b"-E".to_vec()];
                    a.extend_from_slice(args);
                    output::output(true, &a)?
                } else {
                    output::output(true, args)?
                };
                if let Ok(mut out) = platform::file(fds, 1) {
                    out.write_all(&bytes)?;
                }
                Ok(0)
            }
            b"exit" | b"return" => {
                let name = String::from_utf8_lossy(name);
                let code = match args {
                    [] => self.last,
                    [n] => self.math(&String::from_utf8_lossy(n))?.integer() as i32,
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
            _ if precommand == Some("builtin") => Err(Fault::error(format!(
                "no such builtin: {}",
                String::from_utf8_lossy(name)
            ))),
            _ => return self.external(name, args, fds).map(Stage::Running),
        }?;
        Ok(Stage::Finished(status))
    }

    fn cd(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut args = args;
        let mut physical = false;
        let mut quiet = false;
        while let Some((first, tail)) = args.split_first() {
            match first.as_slice() {
                b"--" => {
                    args = tail;
                    break;
                }
                b"-P" => physical = true,
                b"-L" => physical = false,
                b"-q" => quiet = true,
                _ => break,
            }
            args = tail;
        }
        let dest = match args {
            [] => PathBuf::from(word::native(
                &self
                    .get("HOME")
                    .ok_or_else(|| Fault::error("HOME not set"))?
                    .scalar(),
            )?),
            [s] if s == b"-" => self
                .old_cwd
                .clone()
                .ok_or_else(|| Fault::error("OLDPWD not set"))?,
            [s] => PathBuf::from(word::native(s)?),
            _ => return Err(Fault::error("too many arguments")),
        };
        let mut search = vec![];
        if dest.is_relative() && !dest.starts_with(".") && !dest.starts_with("..") {
            if let Some(Parameter {
                data: Data::Array(dirs),
                ..
            }) = self.variables.get("cdpath")
            {
                for d in dirs {
                    search.push(PathBuf::from(word::native(d)?));
                }
            } else if let Some(value) = self.get("CDPATH") {
                search.extend(env::split_paths(word::native(&value.scalar())?));
            }
        }
        if !search
            .iter()
            .any(|p| p.as_os_str().is_empty() || p == std::path::Path::new("."))
        {
            search.insert(0, PathBuf::new());
        }
        let mut failure = None;
        let mut selected = None;
        for dir in search {
            let candidate = self.cwd.join(&dir).join(&dest);
            let result = if physical {
                platform::physical_directory(&candidate)
            } else {
                platform::directory(&candidate)
            };
            match result {
                Ok(path) => {
                    selected = Some((
                        path,
                        !dir.as_os_str().is_empty() && dir != std::path::Path::new("."),
                    ));
                    break;
                }
                Err(e) => {
                    if failure.is_none() || e.kind() != io::ErrorKind::NotFound {
                        failure = Some(e);
                    }
                }
            }
        }
        let (path, searched) = selected.ok_or_else(|| {
            Fault::path(
                &dest.to_string_lossy(),
                failure.unwrap_or_else(|| io::ErrorKind::NotFound.into()),
            )
        })?;
        self.old_cwd = Some(std::mem::replace(&mut self.cwd, path));
        let old = self.old_cwd.clone().unwrap();
        let cwd = self.cwd.clone();
        self.environment.set("OLDPWD", old.as_os_str());
        self.environment.set("PWD", cwd.as_os_str());
        if !quiet
            && !self.options.contains("cdsilent")
            && (searched || args.first().is_some_and(|s| s == b"-"))
        {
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
