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
        let opt = |s: &str| self.options.contains(s);
        let settings = Settings {
            size: size_limit,
            save,
            file,
            extended: opt("extendedhistory"),
            append: opt("appendhistory"),
            incremental: opt("incappendhistory"),
            share: opt("sharehistory"),
            ignore_dups: opt("histignoredups"),
            ignore_all_dups: opt("histignorealldups"),
            ignore_space: opt("histignorespace"),
            reduce_blanks: opt("histreduceblanks"),
            no_store: opt("histnostore"),
            expire_dups_first: opt("histexpiredupsfirst"),
            find_no_dups: opt("histfindnodups"),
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
    pub fn new(ignore_space: bool) -> io::Result<Self> {
        Self::start(ignore_space, true)
    }
    pub fn start(ignore_space: bool, rcs: bool) -> io::Result<Self> {
        let mut s = Self::with_io(env::current_dir()?, platform::inherited()?, ignore_space)?;
        if !rcs {
            s.shell.options.insert("norcs".into());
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
            s.shell.options.insert("zle".into());
            s.shell.modules.resolve('b', "zle");
        }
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
            encoding: SourceEncoding::Utf8,
            name: "zsh",
            state: new_runtime("zsh", cwd, &[]),
        };
        shell.options.insert("interactive".into());
        if ignore_space {
            shell.options.insert("histignorespace".into());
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
        self.shell.jump == Some(Jump::Exit)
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
        } = if sh.options.contains("banghist") {
            let verify = sh.options.contains("histverify");
            let cwd = sh.cwd.clone();
            let comments = sh.options.contains("interactivecomments");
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
        let source = zrsh_parse::decode_source(&line);
        let options = zrsh_parse::Options {
            interactive: true,
            interactive_comments: sh.options.contains("interactivecomments"),
            ..Default::default()
        };
        let parsed = zrsh_parse::parse_with(&source, options);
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
        if sh.jump == Some(Jump::Exit) {
            return Ok(InputResult::Exit);
        }
        let mut nested = Shell {
            script: &script,
            source: &source,
            encoding: source.encoding(),
            name: sh.name,
            state: sh.state.clone(),
        };
        nested.active_event = event;
        nested.list(&script.list, &self.fds);
        nested.finish_history_event();
        sh.state = nested.state;
        sh.update_descriptors(revision, &mut self.fds);
        sh.history_settings()
            .map_err(|e| io::Error::other(e.message))?;
        if sh.jump == Some(Jump::Exit) {
            return Ok(InputResult::Exit);
        }
        sh.jump = None;
        Ok(InputResult::Complete)
    }
    pub fn close(mut self) -> io::Result<i32> {
        while !self.shell.history_stack.is_empty() {
            self.shell
                .pop_history()
                .map_err(|e| io::Error::other(e.message))?;
        }
        self.shell.history.save()?;
        Ok(self.shell.last)
    }
}
