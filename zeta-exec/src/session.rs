//! Interactive input events. The caller owns the terminal and edit buffer.
#[cfg(test)]
mod tests;
use super::*;
use history::{Action, Expansion, History, Settings};

pub enum InputResult {
    Complete,
    Continue,
    Recall(Vec<u8>),
    Print(Vec<u8>),
    Exit,
}
pub struct Interactive {
    pub(super) shell: Shell<'static>,
    pub(super) fds: Descriptors,
}
static EMPTY: Script<'static> = Script {
    list: Vec::new(),
    documents: Vec::new(),
};

impl Shell<'_> {
    pub(super) fn run_hook(&mut self, name: &str, args: &[Vec<u8>], fds: &Descriptors) {
        let status = self.last;
        let pipeline = self.pipeline.clone();
        let mut hooks = vec![name.as_bytes().to_vec()];
        if let Some(Data::Array(more)) = self.get(&format!("{name}_functions")) {
            hooks.extend(more);
        }
        for hook in hooks {
            if self.functions.contains_key(&hook) {
                match self.call_function(&hook, args, fds) {
                    Ok(0) if self.jump.is_none() => {}
                    Ok(_) => break,
                    Err(error) => {
                        self.report(error, fds, None);
                        break;
                    }
                }
            }
        }
        if self.jump.is_none() {
            self.last = status;
            self.pipeline = pipeline;
        }
    }
    pub(crate) fn history_settings(&mut self) -> Result<()> {
        let size = |d: Option<Data>| {
            d.and_then(|d| String::from_utf8(d.scalar()).ok()?.parse::<usize>().ok())
                .unwrap_or(0)
        };
        let size_limit = size(self.get("HISTSIZE"));
        let save = size(self.get("SAVEHIST"));
        let file = self
            .get("HISTFILE")
            .map(Data::scalar)
            .filter(|v| !v.is_empty())
            .map(|p| word::native(&p).map(|n| self.cwd.join(n)))
            .transpose()?;
        let settings = Settings {
            size: size_limit,
            save,
            file,
            extended: self.options.contains_id(opt!("extendedhistory")),
            append: self.options.contains_id(opt!("appendhistory")),
            incremental: self.options.contains_id(opt!("incappendhistory")),
            share: self.options.contains_id(opt!("sharehistory")),
            ignore_dups: self.options.contains_id(opt!("histignoredups")),
            ignore_all_dups: self.options.contains_id(opt!("histignorealldups")),
            ignore_space: self.options.contains_id(opt!("histignorespace")),
            reduce_blanks: self.options.contains_id(opt!("histreduceblanks")),
            no_store: self.options.contains_id(opt!("histnostore")),
            expire_dups_first: self.options.contains_id(opt!("histexpiredupsfirst")),
            find_no_dups: self.options.contains_id(opt!("histfindnodups")),
        };
        if settings.ignore_all_dups && !self.history.settings.ignore_all_dups {
            self.history.deduplicate();
        }
        self.history.settings = settings;
        self.history.resize();
        Ok(())
    }
}
impl Interactive {
    /// Allow an external exec to replace the standalone shell on Unix.
    pub fn allow_process_replacement(&mut self) {
        self.shell.owns_process = true;
    }
    pub fn new(ignore_space: bool) -> io::Result<Self> {
        Self::start(ignore_space, true)
    }
    /// Start a noninteractive session that shares stdin with its commands.
    pub fn start_script(rcs: bool) -> io::Result<Self> {
        let mut s = Self::with_io(env::current_dir()?, platform::inherited()?, false)?;
        s.shell.options.remove_id(opt!("interactive"));
        s.shell.options.remove_id(opt!("hashdirs"));
        s.shell.worker = Some(env::current_exe()?);
        s.shell.host = Some(Default::default());
        if !rcs {
            s.shell.options.insert_id(opt!("norcs"));
        }
        s.shell.startup(&mut s.fds)?;
        Ok(s)
    }
    pub fn read_script_input(&mut self) -> io::Result<()> {
        use std::io::BufRead;
        let mut reader = io::BufReader::with_capacity(1, self.stdin()?);
        let mut buffer = Vec::new();
        let mut first_line = 1;
        while !self.exited() {
            let count = reader.read_until(b'\n', &mut buffer)?;
            if count == 0 && buffer.is_empty() {
                break;
            }
            if buffer.ends_with(b"\r\n") {
                buffer.truncate(buffer.len() - 2);
                buffer.push(b'\n');
            }
            match self.submit_script_at(&buffer, count == 0, first_line)? {
                InputResult::Continue => continue,
                InputResult::Exit => break,
                _ => {
                    first_line += buffer.iter().filter(|&&b| b == b'\n').count();
                    buffer.clear();
                }
            }
        }
        Ok(())
    }
    pub fn submit_script(&mut self, bytes: &[u8], eof: bool) -> io::Result<InputResult> {
        self.submit_script_at(bytes, eof, 1)
    }
    fn submit_script_at(
        &mut self,
        bytes: &[u8],
        eof: bool,
        first_line: usize,
    ) -> io::Result<InputResult> {
        let input = match self.shell.alias_input(bytes) {
            Ok(input) => input,
            Err(err) => {
                self.shell.last = self.shell.report_at(err, &self.fds, first_line);
                return Ok(InputResult::Exit);
            }
        };
        let source = zeta_parse::decode_source(&input);
        let options = self.shell.parser_options();
        let script = match zeta_parse::parse_with(&source, options) {
            Ok(ast) if !eof && ast.documents.iter().any(|doc| !doc.terminated) => {
                return Ok(InputResult::Continue);
            }
            Err(e)
                if !eof
                    && (e.offset >= source.trim_end().len()
                        || e.message.starts_with("unmatched")
                        || e.message.starts_with("closing")) =>
            {
                return Ok(InputResult::Continue);
            }
            Ok(ast) => ast,
            Err(e) => {
                let line = first_line + source[..e.offset].bytes().filter(|&b| b == b'\n').count();
                writeln!(platform::file(&self.fds, 2)?, "zsh:{line}: {}", e.message)?;
                self.shell.last = 1;
                return Ok(InputResult::Exit);
            }
        };
        let revision = self.shell.fd_revision;
        if let Err(e) = self.shell.evaluate_script(
            &script,
            &source,
            "zsh",
            &self.fds,
            Some(first_line),
            options,
        ) {
            self.shell.last = self.shell.report(e, &self.fds, None);
            return Ok(InputResult::Exit);
        }
        self.shell.update_descriptors(revision, &mut self.fds);
        Ok(if self.exited() {
            InputResult::Exit
        } else {
            InputResult::Complete
        })
    }
    pub fn start(ignore_space: bool, rcs: bool) -> io::Result<Self> {
        #[cfg(feature = "trace-keys")]
        crate::keytrace::enable();
        let mut s = Self::with_io(env::current_dir()?, platform::inherited()?, ignore_space)?;
        s.shell.worker = Some(env::current_exe()?);
        s.shell.host = Some(Default::default());
        if !rcs {
            s.shell.options.insert_id(opt!("norcs"));
        }
        let mode = s
            .shell
            .get("VISUAL")
            .or_else(|| s.shell.get("EDITOR"))
            .map(Data::scalar)
            .unwrap_or_default();
        if mode.windows(2).any(|v| v == b"vi") {
            s.shell.keymaps.vi();
        }
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            #[cfg(unix)]
            let monitor = platform::start_monitor()?;
            #[cfg(windows)]
            let monitor = true;
            if monitor {
                s.shell.options.insert_id(opt!("monitor"));
                s.shell.options.insert_id(opt!("notify"));
            }
            s.shell.options.insert_id(opt!("zle"));
            s.shell.modules.resolve('b', "zle");
        }
        s.shell.initialize_signals()?;
        s.shell.startup(&mut s.fds)?;
        s.shell
            .history_settings()
            .map_err(|e| io::Error::other(e.message))?;
        if let Some(path) = s.shell.history.settings.file.clone() {
            s.shell.history.read_file(&path, false)?;
        }
        Ok(s)
    }
    pub(super) fn with_io(cwd: PathBuf, fds: Descriptors, ignore_space: bool) -> io::Result<Self> {
        let mut shell = Shell {
            script: &EMPTY,
            source: "",
            line_index: None,
            first_line: 1,
            parse_options: Default::default(),
            encoding: SourceEncoding::Utf8,
            name: "zsh",
            state: ShellState::Owned(Box::new(new_runtime("zsh", cwd, &[]))),
            widget_refresh: None,
        };
        shell.options.insert_id(opt!("interactive"));
        shell.options.insert_id(opt!("hashdirs"));
        if ignore_space {
            shell.options.insert_id(opt!("histignorespace"));
        }
        shell
            .history_settings()
            .map_err(|e| io::Error::other(e.message))?;
        Ok(Self { shell, fds })
    }
    /// Independent handle at the same input offset used by read and child commands.
    pub fn stdin(&self) -> io::Result<std::fs::File> {
        platform::file(&self.fds, 0)?.try_clone()
    }
    pub fn history(&self) -> &History {
        &self.shell.history
    }
    pub fn exited(&self) -> bool {
        matches!(self.shell.jump, Some(Jump::Exit | Jump::ExpansionExit))
    }
    pub fn disable_editor(&mut self) {
        self.shell.options.remove_id(opt!("zle"));
    }
    pub fn editor_enabled(&self) -> bool {
        self.shell.options.contains_id(opt!("zle"))
    }
    pub fn cooked_prompt(&mut self, continuation: bool) -> io::Result<()> {
        self.shell.notify_jobs(&self.fds);
        let prompt = self.shell.prompts(continuation, 80, &self.fds).0;
        let mut err = platform::file(&self.fds, 2)?;
        err.write_all(prompt.as_bytes())?;
        err.flush()
    }
    #[cfg(unix)]
    pub fn wait_for_cooked_input(&mut self) -> io::Result<()> {
        while self.shell.options.contains_id(opt!("monitor"))
            && self.shell.options.contains_id(opt!("notify"))
            && self.shell.jobs.awaiting_notifications()
        {
            match platform::read_event(
                platform::file(&self.fds, 0)?,
                std::time::Duration::from_millis(50),
            ) {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            self.shell.notify_jobs(&self.fds);
            self.shell.pending_signals(&self.fds);
            if self.exited() {
                break;
            }
        }
        Ok(())
    }
    pub fn confirm_eof(&mut self) -> io::Result<bool> {
        self.shell
            .warn_jobs(&self.fds)
            .map(|warned| !warned)
            .map_err(|e| io::Error::other(e.message))
    }
    /// Submit the accumulated input, including physical newlines. On Continue,
    /// append the next physical line and resubmit. Recall returns editable bytes.
    pub fn submit(&mut self, input: &[u8], eof: bool) -> io::Result<InputResult> {
        self.submit_with(input, eof, |_| Ok(()))
    }
    /// Report a completed history expansion to the caller before executing it.
    pub fn submit_with(
        &mut self,
        input: &[u8],
        eof: bool,
        mut display: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<InputResult> {
        let sh = &mut self.shell;
        let line = input.strip_suffix(b"\n").unwrap_or(input);
        if line.trim_ascii().is_empty() {
            sh.history.record(line, history::now());
            return Ok(InputResult::Complete);
        }
        let saved_sub = sh.history.substitution.clone();
        let Expansion {
            line,
            action,
            changed,
        } = if sh.options.contains_id(opt!("banghist")) {
            let verify = sh.options.contains_id(opt!("histverify"));
            let cwd = sh.cwd.clone();
            let comments = sh.options.contains_id(opt!("interactivecomments"));
            match sh.history.expand_input(line, verify, &cwd, comments) {
                Ok(v) => v,
                Err(e) => {
                    sh.last = sh.report(Fault::error(e), &self.fds, None);
                    return Ok(InputResult::Complete);
                }
            }
        } else {
            Expansion {
                line: line.into(),
                action: Action::Execute,
                changed: false,
            }
        };
        if action == Action::Recall {
            return Ok(InputResult::Recall(line));
        }
        let input = match sh.alias_input(&line) {
            Ok(input) => input,
            Err(err) => {
                sh.last = sh.report(err, &self.fds, None);
                return Ok(InputResult::Complete);
            }
        };
        let source = zeta_parse::decode_source(&input);
        let options = zeta_parse::Options {
            interactive: true,
            interactive_comments: sh.options.contains_id(opt!("interactivecomments")),
            ..sh.parser_options()
        };
        let parsed = zeta_parse::parse_with(&source, options);
        if !eof
            && (line.iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 1
                || match &parsed {
                    Err(e) => {
                        e.offset >= source.trim_end().len()
                            || e.message.starts_with("unmatched")
                            || e.message.starts_with("closing")
                    }
                    Ok(ast) => ast.documents.iter().any(|doc| !doc.terminated),
                })
        {
            sh.history.substitution = saved_sub;
            return Ok(InputResult::Continue);
        }
        let script = match parsed {
            Ok(v) => v,
            Err(e) => {
                sh.last = sh.report(Fault::error(e.message), &self.fds, None);
                return Ok(InputResult::Complete);
            }
        };
        if script.list.is_empty() {
            return Ok(InputResult::Complete);
        }
        let start = history::now();
        let event = match sh.history.accept(&line, start) {
            Ok(n) => n,
            Err(e) => {
                sh.report(
                    Fault::error(format!("saving history: {e}")),
                    &self.fds,
                    None,
                );
                sh.history.record(&line, start)
            }
        };
        if action == Action::Print {
            return Ok(InputResult::Print(line.clone()));
        }
        if changed {
            display(&line)?;
        }
        let revision = sh.fd_revision;
        sh.run_hook(
            "preexec",
            &[line.clone(), line.clone(), line.clone()],
            &self.fds,
        );
        sh.update_descriptors(revision, &mut self.fds);
        if matches!(sh.jump, Some(Jump::Exit | Jump::ExpansionExit)) {
            return Ok(InputResult::Exit);
        }
        let mut nested = Shell {
            script: &script,
            source: &source,
            line_index: None,
            first_line: 1,
            parse_options: options,
            encoding: source.encoding(),
            name: sh.name,
            state: ShellState::Borrowed(&mut sh.state),
            widget_refresh: None,
        };
        nested.active_event = event;
        nested.list(&script.list, &self.fds);
        nested.job_warning_delay = nested.job_warning_delay.saturating_sub(1);
        nested.finish_history_event();
        sh.update_descriptors(revision, &mut self.fds);
        sh.history_settings()
            .map_err(|e| io::Error::other(e.message))?;
        if matches!(sh.jump, Some(Jump::Exit | Jump::ExpansionExit)) {
            return Ok(InputResult::Exit);
        }
        sh.jump = None;
        Ok(InputResult::Complete)
    }
    pub fn close(mut self) -> io::Result<i32> {
        self.shell.dispatch_trap("EXIT", &self.fds);
        self.shell.hangup_jobs(&self.fds);
        while !self.shell.history_stack.is_empty() {
            self.shell
                .pop_history()
                .map_err(|e| io::Error::other(e.message))?;
        }
        self.shell.history.save()?;
        self.fds.clear();
        self.shell.close_redirections()?;
        Ok(self.shell.last)
    }
}
