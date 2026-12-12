//! ZLE read loop and widgets, following Src/Zle/zle_{main,thingy,params,hist}.c.
//! Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
mod completion;
mod computil;
mod defaults;
mod display;
mod editor;
mod input;
mod keymap;
mod listing;
mod terminal;
#[cfg(windows)]
pub use terminal::performance_nanos;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_prompt;
mod undo;
use crate::{
    Descriptors, Fault, InputResult, Interactive, Jump, Result, Shell, expansion, platform,
};
use display::{Display, Prompt, Region};
pub(crate) use editor::Editor;
use editor::{Memory, Outcome};
use input::{Decoder, Key};
use keymap::Binding;
pub(crate) use keymap::Keymaps;
use std::{
    io::{self, Write},
    time::Duration,
};
pub use terminal::{Console, Input, Terminal};

// A normal refresh reuses the current prompts. Only reset-prompt supplies
// new expansions, including when a widget asks to paint before it returns.
// The right-prompt indent is sampled when the repaint is built.
struct EditorPrompts {
    left: String,
    right: String,
}
pub(super) struct Repaint {
    frame: Redisplay,
    prompts: Option<EditorPrompts>,
    indent: usize,
}
type TerminalPaint<'a> = dyn FnMut(&mut dyn Terminal, Repaint) -> io::Result<()> + Send + 'a;
type Paint<'a> = dyn Fn(Repaint) -> io::Result<()> + Sync + 'a;
#[derive(Clone)]
pub(super) enum Refresh<'a> {
    Direct(&'a Paint<'a>),
    Relay(std::sync::mpsc::Sender<WidgetRefresh>),
}

pub(super) struct WidgetRefresh {
    frame: Repaint,
    painted: std::sync::mpsc::SyncSender<io::Result<()>>,
}

// Consume pending screen changes once, whether the paint was requested by a
// widget or by the editor loop.
pub(super) struct Redisplay {
    redraw: bool,
    clear_screen: bool,
    listing: String,
    status: String,
    buffer: Vec<char>,
    cursor: usize,
    regions: Vec<Region>,
}

impl Redisplay {
    fn take(e: &mut Editor, last_prompt: bool) -> Self {
        let mut listing = std::mem::take(&mut e.listing);
        if last_prompt && !listing.is_empty() {
            e.message = std::mem::take(&mut listing);
        }
        let status = if let Some(s) = &e.search {
            format!(
                "{}{}-i-search: {}",
                if s.failed { "failing " } else { "" },
                if s.forward { "fwd" } else { "bck" },
                s.query
            )
        } else if let Some(n) = &e.named {
            format!("execute: {n}")
        } else {
            e.message.clone()
        };
        let mut buffer = e.line.text.clone();
        buffer.extend(e.postdisplay.chars());
        Self {
            redraw: std::mem::take(&mut e.redraw),
            clear_screen: std::mem::take(&mut e.clear_screen),
            listing,
            status,
            buffer,
            cursor: e.line.cursor,
            regions: {
                key_span!("regions", b"");
                e.regions.clone()
            },
        }
    }

    fn paint(
        &self,
        term: &mut dyn Terminal,
        display: &mut Display,
        left: &str,
        right: &str,
        indent: usize,
    ) -> io::Result<()> {
        key_span!("paint", b"");
        if self.redraw {
            term.write(if self.clear_screen {
                b"\x1b[2J\x1b[H"
            } else {
                b"\r"
            })?;
            *display = Display::default();
        }
        display.rprompt_indent = Some(indent);
        if !self.listing.is_empty() {
            display.finish(term)?;
            term.write(
                self.listing
                    .trim_end_matches('\n')
                    .replace('\n', "\r\n")
                    .as_bytes(),
            )?;
            term.write(b"\r\n")?;
            *display = Display::with_indent(indent);
        }
        display.draw(
            term,
            (left, right),
            &self.buffer,
            self.cursor,
            &self.status,
            &self.regions,
        )
    }
}

pub(super) fn builtin_widgets() -> impl Iterator<Item = &'static str> {
    defaults::EMACSBIND
        .into_iter()
        .chain(defaults::METABIND)
        .chain(defaults::VICMDBIND)
        .chain(defaults::VIINSBIND)
        .chain([
            "reset-prompt",
            "complete-word",
            "expand-or-complete-prefix",
            "menu-complete",
            "menu-expand-or-complete",
            "reverse-menu-complete",
            "list-choices",
        ])
}
impl Shell<'_> {
    pub(super) fn line_stack(&mut self) -> &mut Vec<(Vec<u8>, usize)> {
        let state = &mut *self.state;
        match &mut state.editor {
            Some(editor) => &mut editor.memory.stack,
            None => &mut state.buffer_stack,
        }
    }
    fn editor_dimensions(&mut self, (cols, rows): (usize, usize)) {
        self.terminal_size = Some((cols, rows));
        for (name, size) in [("COLUMNS", cols), ("LINES", rows)] {
            self.variables.get_or_default(name).data =
                crate::Data::Scalar(size.to_string().into_bytes());
        }
    }
    fn rprompt_indent(&mut self) -> usize {
        self.setting("ZLE_RPROMPT_INDENT", "1")
            .parse::<isize>()
            .map_or(1, |value| value.max(0) as usize)
    }
    fn setting(&mut self, name: &str, default: &str) -> String {
        self.get(name).map_or_else(
            || default.into(),
            |d| String::from_utf8_lossy(&d.scalar()).into_owned(),
        )
    }
    pub(super) fn prompts(
        &mut self,
        continuation: bool,
        columns: usize,
        fds: &Descriptors,
    ) -> (String, String) {
        let text = |name| String::from_utf8_lossy(&self.current(name).data.scalar()).into_owned();
        let left = text(if continuation { "PS2" } else { "PS1" });
        let right = text(if continuation { "RPS2" } else { "RPS1" });
        let left = self.substitute_prompt(left, fds);
        let right = self.substitute_prompt(right, fds);
        if !self.options.contains_id(opt!("promptpercent")) {
            return (left, right);
        }
        self.with_prompt(continuation, columns, |prompt| {
            (prompt.expand(&left), prompt.expand(&right))
        })
    }
    fn editor_prompts(&mut self, columns: usize, fds: &Descriptors) -> EditorPrompts {
        let continuation = !self.editor.as_ref().unwrap().prebuffer.is_empty();
        let (left, right) = self.prompts(continuation, columns, fds);
        EditorPrompts { left, right }
    }
    fn substitute_prompt(&mut self, text: String, fds: &Descriptors) -> String {
        if !self.options.contains_id(opt!("promptsubst")) {
            return text;
        }
        let saved = self.substitution_status;
        let result = self.fields(&text, fds, expansion::Mode::Prompt);
        self.substitution_status = saved;
        result
            .map(|fields| {
                String::from_utf8_lossy(
                    &fields
                        .into_iter()
                        .map(|f| f.bytes)
                        .collect::<Vec<_>>()
                        .join(&b' '),
                )
                .into_owned()
            })
            .unwrap_or(text)
    }

    pub(super) fn expand_prompt(&mut self, text: String, fds: &Descriptors) -> String {
        let text = self.substitute_prompt(text, fds);
        if !self.options.contains_id(opt!("promptpercent")) {
            return text;
        }
        self.expand_prompt_percent(&text)
    }
    pub(super) fn expand_prompt_percent(&mut self, text: &str) -> String {
        let columns = self.setting("COLUMNS", "80").parse().unwrap_or(80);
        self.with_prompt(false, columns, |prompt| prompt.expand(text))
    }
    fn with_prompt<T>(
        &mut self,
        continuation: bool,
        columns: usize,
        run: impl FnOnce(&Prompt<'_>) -> T,
    ) -> T {
        let home = self.setting("HOME", "");
        let login = self.setting("USERNAME", "");
        let user = self.setting("USER", &login);
        let computer = self.setting("COMPUTERNAME", "");
        let host = self.setting("HOST", &host_name(&computer));
        let level = self.setting("SHLVL", "1").parse().unwrap_or(1);
        let psvar = match self.get("psvar") {
            Some(crate::Data::Array(a)) => a,
            _ => vec![],
        };
        let tty = self.setting("TTY", "");
        let utc = matches!(
            self.setting("TZ", "").as_str(),
            "UTC" | "UTC0" | "UTC+0" | "GMT" | "GMT0"
        );
        let cwd = crate::word::directory_bytes(&self.cwd);
        let named = self
            .named_dirs
            .iter()
            .filter(|(_, path)| {
                !path.is_empty()
                    && (path.as_slice() == cwd
                        || cwd
                            .strip_prefix(path.as_slice())
                            .is_some_and(|s| s.starts_with(b"/")))
            })
            .max_by_key(|(_, path)| path.len());
        let prompt = Prompt {
            cwd: &String::from_utf8_lossy(&cwd),
            named: named.map(|(name, path)| (name.as_slice(), path.len())),
            script: self.name,
            source: &self.file_location(self.line).0,
            source_line: self.file_location(self.line).1,
            stack_depth: self.callstack.len(),
            utc,
            tty: &tty,
            highlights: self
                .variables
                .get(".zle.hlgroups")
                .and_then(|p| match &p.data {
                    crate::Data::Association(map) => Some(map.as_ref()),
                    _ => None,
                }),
            context: &self.prompt_context,
            line: self.line,
            event: self.history.number,
            home: &home,
            user: &user,
            host: &host,
            status: self.last,
            jobs: self.jobs.count(),
            ids: effective_ids(),
            level,
            psvar,
            elapsed: self.elapsed_seconds(),
            continuation,
            columns,
        };
        run(&prompt)
    }
    pub(crate) fn zle_command(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let Some((name, args)) = args.split_first() else {
            return Ok(i32::from(self.editor.is_none()));
        };
        let args = if matches!(name.as_slice(), b"-C" | b"-N")
            && args.first().is_some_and(|v| v == b"--")
        {
            &args[1..]
        } else {
            args
        };
        match name.as_slice() {
            b"-F" | b"-Fw" | b"-wF" | b"-FL" | b"-LF" => {
                if args.is_empty() || name.contains(&b'L') {
                    let selected = match args {
                        [] => None,
                        [s] => Some(
                            std::str::from_utf8(s)
                                .ok()
                                .and_then(|v| v.parse::<i32>().ok())
                                .ok_or_else(|| Fault::error("invalid file descriptor"))?,
                        ),
                        _ => return Err(Fault::error("zle -FL expects at most one descriptor")),
                    };
                    for (fd, (handler, widget)) in self.fd_handlers.iter() {
                        if selected.is_some_and(|n| n != *fd) {
                            continue;
                        }
                        writeln!(
                            platform::file(fds, 1)?,
                            "zle -F{} {fd} {}",
                            if *widget { "w" } else { "" },
                            String::from_utf8_lossy(&expansion::quote_bytes(handler))
                        )?;
                    }
                } else {
                    let fd = std::str::from_utf8(&args[0])
                        .ok()
                        .and_then(|s| s.parse::<i32>().ok())
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| Fault::error("invalid file descriptor"))?;
                    match &args[1..] {
                        [] => return Ok(i32::from(self.fd_handlers.remove(&fd).is_none())),
                        [handler] => {
                            platform::file(fds, fd)?;
                            self.fd_handlers
                                .insert(fd, (handler.clone(), name.contains(&b'w')));
                        }
                        _ => {
                            return Err(Fault::error(
                                "zle -F expects a descriptor and optional handler",
                            ));
                        }
                    }
                }
                Ok(0)
            }
            b"-C" => {
                let [widget, base, func] = args else {
                    return Err(Fault::error("zle -C requires a widget, base and function"));
                };
                let base = String::from_utf8_lossy(base);
                let base = base.trim_start_matches('.');
                if !completion::widget(base) || widget.starts_with(b".") {
                    return Err(Fault::error("invalid completion widget"));
                }
                self.modules.resolve('b', "compadd");
                let name = String::from_utf8_lossy(widget).into_owned();
                self.widgets.remove(&name);
                self.completion_widgets
                    .insert(name, (base.into(), func.clone()));
                Ok(0)
            }
            b"-la" | b"-al" => {
                let mut names: std::collections::BTreeSet<String> =
                    builtin_widgets().map(str::to_string).collect();
                names.extend(self.widgets.keys().cloned());
                names.extend(self.completion_widgets.keys().cloned());
                if args.is_empty() {
                    for n in names {
                        writeln!(platform::file(fds, 1)?, "{n}")?;
                    }
                    return Ok(0);
                }
                Ok(i32::from(!args.iter().all(|n| {
                    names.contains(String::from_utf8_lossy(n).as_ref())
                })))
            }
            b"-N" => {
                let Some((name, rest)) = args.split_first() else {
                    return Err(Fault::error("widget name required"));
                };
                if rest.len() > 1 || name.starts_with(b".") {
                    return Err(Fault::error("invalid widget definition"));
                }
                self.completion_widgets
                    .remove(String::from_utf8_lossy(name).as_ref());
                self.widgets.insert(
                    String::from_utf8_lossy(name).into_owned(),
                    rest.first().unwrap_or(name).clone(),
                );
                Ok(0)
            }
            b"-l" | b"-L" | b"-lL" | b"-Ll" => {
                let mut definitions = name.contains(&b'L');
                let mut args = args;
                while let Some((flag, tail)) = args.split_first() {
                    match flag.as_slice() {
                        b"-L" => definitions = true,
                        b"-l" => {}
                        b"--" => {
                            args = tail;
                            break;
                        }
                        _ => break,
                    }
                    args = tail;
                }
                let listed: Vec<_> = if args.is_empty() {
                    self.widgets
                        .keys()
                        .chain(self.completion_widgets.keys())
                        .map(String::as_str)
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect()
                } else {
                    args.iter()
                        .map(|n| std::str::from_utf8(n).unwrap_or(""))
                        .collect()
                };
                let mut out = platform::file(fds, 1)?;
                for widget in listed {
                    let function = self.widgets.get(widget);
                    let completion = self.completion_widgets.get(widget);
                    if function.is_none() && completion.is_none() {
                        return Ok(1);
                    }
                    if definitions {
                        write!(
                            out,
                            "zle -{} ",
                            if completion.is_some() { 'C' } else { 'N' }
                        )?;
                        if widget.starts_with('-') {
                            out.write_all(b"-- ")?;
                        }
                        out.write_all(&expansion::quote_bytes(widget.as_bytes()))?;
                        if let Some((base, func)) = completion {
                            write!(out, " .{base} ")?;
                            out.write_all(&expansion::quote_bytes(func))?;
                        } else if let Some(func) =
                            function.filter(|f| f.as_slice() != widget.as_bytes())
                        {
                            out.write_all(b" ")?;
                            out.write_all(&expansion::quote_bytes(func))?;
                        }
                        writeln!(out)?;
                    } else if args.is_empty() {
                        write!(out, "{widget}")?;
                        if let Some((base, func)) = completion {
                            write!(out, " -C .{base} {}", String::from_utf8_lossy(func))?;
                        } else if let Some(func) =
                            function.filter(|f| f.as_slice() != widget.as_bytes())
                        {
                            write!(out, " ({})", String::from_utf8_lossy(func))?;
                        }
                        writeln!(out)?;
                    }
                }
                Ok(0)
            }
            _ if self.editor.is_none() => Err(Fault::error(
                "widgets can only be called when ZLE is active",
            )),
            b"-U" => {
                let args = args.strip_prefix(&[b"--".to_vec()]).unwrap_or(args);
                let [keys] = args else {
                    return Err(Fault::error("zle -U expects one string"));
                };
                self.editor.as_mut().unwrap().pushed_keys.push(keys.clone());
                Ok(0)
            }
            b"-K" => {
                let key = args
                    .first()
                    .ok_or_else(|| Fault::error("keymap name required"))?;
                let key = String::from_utf8_lossy(key);
                if self.keymaps.get(&key).is_none() {
                    return Err(Fault::error("no such keymap"));
                }
                let key = key.into_owned();
                let old = {
                    let editor = self.editor.as_mut().unwrap();
                    if editor.map == key {
                        None
                    } else {
                        Some(std::mem::replace(&mut editor.map, key))
                    }
                };
                let Some(old) = old else {
                    return Ok(0);
                };
                // selectkeymap runs zle-keymap-select before it returns, and a
                // change made by the hook goes through here again.
                self.note_keymap(old, fds);
                Ok(0)
            }
            b"-R" => self.refresh_editor(None),
            b"-M" if args.len() == 1 => {
                self.editor.as_mut().unwrap().message =
                    String::from_utf8_lossy(&args[0]).into_owned();
                Ok(0)
            }
            _ => {
                let mut args = args;
                while let Some((flag, tail)) = args.split_first() {
                    match flag.as_slice() {
                        b"--" => {
                            args = tail;
                            break;
                        }
                        b"-f" if !tail.is_empty() => args = &tail[1..],
                        b"-N" | b"-w" | b"-Nw" => args = tail,
                        _ => break,
                    }
                }
                self.invoke(&String::from_utf8_lossy(name), args, fds)
            }
        }
    }
    fn refresh_editor(&mut self, prompts: Option<EditorPrompts>) -> Result<i32> {
        if let Some(output) = self.widget_refresh.clone() {
            let indent = self.rprompt_indent();
            let last_prompt = self.options.contains("alwayslastprompt");
            let frame = Repaint {
                frame: Redisplay::take(self.editor.as_mut().unwrap(), last_prompt),
                prompts,
                indent,
            };
            match output {
                Refresh::Direct(draw) => draw(frame)?,
                Refresh::Relay(output) => {
                    let (painted, reply) = std::sync::mpsc::sync_channel(0);
                    output
                        .send(WidgetRefresh { frame, painted })
                        .map_err(|_| Fault::error("editor display closed"))?;
                    reply
                        .recv()
                        .map_err(|_| Fault::error("editor display closed"))??;
                }
            }
        }
        Ok(0)
    }
    fn note_keymap(&mut self, old: String, fds: &Descriptors) {
        let unchanged = self.editor.as_ref().is_none_or(|editor| editor.map == old);
        if unchanged || !self.widgets.contains_key("zle-keymap-select") {
            return;
        }
        if self.widget_refresh.is_some() {
            let status = self.last;
            let pipeline = self.pipeline.clone();
            if let Err(error) = self.invoke("zle-keymap-select", &[old.into_bytes()], fds) {
                self.report(error, fds, None);
            }
            self.last = status;
            self.pipeline = pipeline;
        } else if self.pending_keymap.is_none() {
            self.pending_keymap = Some(old);
        }
    }
    // Vi text entry selects main, the same name startvitext uses. Explicit
    // `zle -K viins` does not come through here.
    fn settle_vi_insert(&mut self, widget: &str, previous: &str) {
        let text_entry = matches!(
            widget,
            "vi-insert"
                | "vi-add-next"
                | "vi-insert-bol"
                | "vi-add-eol"
                | "vi-replace"
                | "vi-open-line-above"
                | "vi-open-line-below"
                | "vi-change-eol"
                | "vi-substitute"
                | "vi-change-whole-line"
        );
        let editor = self.editor.as_mut().unwrap();
        if editor.map == "viins" && (text_entry || previous != "viins") {
            editor.map = "main".into();
        }
    }
    fn keymap_select(
        &mut self,
        old: String,
        fds: &Descriptors,
        term: &mut impl Terminal,
        paint: &mut TerminalPaint<'_>,
    ) {
        if self.editor.as_ref().unwrap().map != old
            && self.widgets.contains_key("zle-keymap-select")
        {
            let status = self.last;
            let pipeline = self.pipeline.clone();
            self.editor_hook("zle-keymap-select", &[old.into_bytes()], fds, term, paint);
            self.last = status;
            self.pipeline = pipeline;
        }
    }
    fn editor_hook(
        &mut self,
        name: &str,
        args: &[Vec<u8>],
        fds: &Descriptors,
        term: &mut impl Terminal,
        paint: &mut TerminalPaint<'_>,
    ) {
        if self.widgets.contains_key(name)
            && let Err(error) =
                self.with_refresh(|sh| sh.invoke(name, args, fds), term, &mut *paint)
        {
            self.report(error, fds, None);
        }
    }
    // A shell widget can refresh the screen and then block in read -k.
    // Keep the terminal on its owning thread while the widget evaluates.
    fn with_refresh(
        &mut self,
        run: impl FnOnce(&mut Shell<'_>) -> Result<i32> + Send,
        term: &mut impl Terminal,
        mut paint: impl FnMut(&mut dyn Terminal, Repaint) -> io::Result<()> + Send,
    ) -> Result<i32> {
        if let Some(writer) = term.widget_writer() {
            let draw = std::sync::Mutex::new(|frame: Repaint| paint(writer, frame));
            let render = |frame: Repaint| draw.lock().unwrap()(frame);
            let mut widget = Shell {
                script: self.script,
                source: self.source,
                line_index: self.line_index,
                first_line: self.first_line,
                parse_options: self.parse_options,
                encoding: self.encoding,
                name: self.name,
                state: crate::ShellState::Borrowed(&mut self.state),
                widget_refresh: Some(Refresh::Direct(&render)),
            };
            return run(&mut widget);
        }
        let (tx, requests) = std::sync::mpsc::channel::<WidgetRefresh>();
        let mut widget = Shell {
            script: self.script,
            source: self.source,
            line_index: self.line_index,
            first_line: self.first_line,
            parse_options: self.parse_options,
            encoding: self.encoding,
            name: self.name,
            state: crate::ShellState::Borrowed(&mut self.state),
            widget_refresh: Some(Refresh::Relay(tx)),
        };
        std::thread::scope(|scope| {
            let task = std::thread::Builder::new().spawn_scoped(scope, move || run(&mut widget))?;
            for request in requests {
                let _ = request.painted.send(paint(term, request.frame));
            }
            task.join().expect("shell widget panicked")
        })
    }
    fn invoke(&mut self, w: &str, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        key_span!("widget", w.as_bytes());
        let previous = std::mem::replace(&mut self.editor.as_mut().unwrap().widget, w.into());
        let result = if let Some(f) = self.widgets.get(w).cloned() {
            self.call_function(&f, args, fds)
        } else if let Some((base, func)) = self.completion_widgets.get(w).cloned() {
            self.complete(&base, Some(&func), fds)
        } else if w.trim_start_matches('.') == "reset-prompt" {
            // Expand for the terminal width zrefresh uses, not a stale COLUMNS.
            let columns = if let Some(size) = self.terminal_size {
                self.editor_dimensions(size);
                size.0
            } else {
                80
            };
            let prompts = self.editor_prompts(columns, fds);
            self.refresh_editor(Some(prompts))
        } else if completion::widget(w.trim_start_matches('.')) {
            self.complete(w.trim_start_matches('.'), None, fds)
        } else if matches!(w.trim_start_matches('.'), "magic-space" | "expand-history") {
            let magic = w.ends_with("magic-space");
            let comments = self.options.contains_id(opt!("interactivecomments"));
            let state = &mut *self.state;
            let editor = state.editor.as_mut().unwrap();
            if magic {
                editor.insert(" ");
            }
            let line: String = editor.line.text.iter().collect();
            match state
                .history
                .expand_input(line.as_bytes(), false, &state.cwd, comments)
            {
                Ok(expansion) if expansion.changed => {
                    let remaining = editor.line.text.len() - editor.line.cursor;
                    editor.line.text = String::from_utf8_lossy(&expansion.line).chars().collect();
                    editor.line.cursor = editor.line.text.len().saturating_sub(remaining);
                    editor.line.mark = editor.line.mark.min(editor.line.text.len());
                    Ok(0)
                }
                _ => Ok(i32::from(!magic)),
            }
        } else {
            let previous_map = self.editor.as_ref().unwrap().map.clone();
            let words = self.setting("WORDCHARS", "*?_-.[]~=/&;!#$%^(){}<>");
            let extended = self.options.contains("extendedglob");
            let name = w.trim_start_matches('.');
            let code = {
                let s = &mut *self.state;
                i32::from(
                    !s.editor
                        .as_mut()
                        .unwrap()
                        .builtin(name, args, &s.history, &words, extended),
                )
            };
            self.settle_vi_insert(name, &previous_map);
            if self.editor.as_ref().unwrap().map != previous_map {
                self.note_keymap(previous_map, fds);
            }
            Ok(code)
        };
        self.editor.as_mut().unwrap().widget = previous;
        result
    }
}
pub(super) fn host_name(fallback: &str) -> String {
    #[cfg(unix)]
    if let Ok(host) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        return host.trim().into();
    }
    fallback.into()
}
#[allow(unsafe_code)]
fn effective_ids() -> Option<(u32, u32)> {
    #[cfg(unix)]
    {
        Some(unsafe { (libc::geteuid(), libc::getegid()) })
    }
    #[cfg(windows)]
    {
        None
    }
}

fn perform<T: Terminal>(
    shell: &mut Shell<'_>,
    fds: &Descriptors,
    t: &mut T,
    decoder: &mut Decoder,
    wait: Option<Duration>,
    mut paint: impl FnMut(&mut dyn Terminal, Repaint) -> io::Result<()> + Send,
) -> io::Result<bool> {
    decoder.signal_aware = shell.host.is_some();
    let signal = crate::signals::pending();
    shell.pending_signals(fds);
    if shell.jump == Some(Jump::Return) {
        shell.jump = None;
        shell.editor.as_mut().unwrap().result = Outcome::Interrupt;
        return Ok(true);
    }
    if shell.jump == Some(Jump::Exit) {
        return Ok(true);
    }
    if shell.options.contains_id(opt!("notify")) {
        shell.notify_jobs(fds);
    }
    #[cfg(windows)]
    if shell.standby.len() < 2 {
        if let Some(ready) = t.preparation_probe() {
            // The overlap trial queues the first real key immediately before
            // preparing. Its normal decoder and both paints still run.
            std::fs::File::create_new(ready)?;
            loop {
                match t.read(Some(Duration::from_secs(5)))? {
                    Input::Byte(byte) => {
                        decoder.push(&[byte]);
                        break;
                    }
                    Input::Resize => shell.editor_dimensions(t.size()?),
                    _ => {
                        return Err(io::Error::other("keybench preparation probe timed out"));
                    }
                }
            }
        }
        shell.prepare_substitution(fds);
    }
    shell.editor.as_mut().unwrap().terminal_pending = t.pending_input();
    shell.editor.as_mut().unwrap().queued = decoder.queued();
    let mut dispatched = false;
    for (&fd, (func, widget)) in shell.fd_handlers.clone().iter() {
        if !shell.fd_handlers.contains_key(&fd) {
            continue;
        }
        let mut args = vec![fd.to_string().into_bytes()];
        match platform::file(fds, fd).and_then(|f| platform::read_event(f, Duration::ZERO)) {
            Ok(None) => continue,
            Ok(Some(platform::ReadEvent::Data)) => {}
            Ok(Some(platform::ReadEvent::Hangup)) => args.push(b"hup".to_vec()),
            #[cfg(unix)]
            Ok(Some(platform::ReadEvent::Error)) => args.push(b"err".to_vec()),
            Err(_) => {
                args.push(b"nval".to_vec());
                shell.fd_handlers.remove(&fd);
            }
        }
        dispatched = true;
        let result = shell.with_refresh(
            |sh| {
                if *widget {
                    sh.invoke(&String::from_utf8_lossy(func), &args, fds)
                } else {
                    sh.call_function(func, &args, fds)
                }
            },
            t,
            &mut paint,
        );
        if let Err(e) = result {
            shell.report(e, fds, None);
            shell.fd_handlers.remove(&fd);
        }
    }
    let beep = shell.options.contains_id(opt!("beep"));
    let zbeep = shell.get("ZBEEP").map(|v| v.scalar());
    let bell = |t: &mut T| {
        if let Some(bytes) = &zbeep {
            t.write(&keymap::parse_key(bytes))
        } else if beep {
            t.write(b"\x07")
        } else {
            Ok(())
        }
    };
    for keys in shell.editor.as_mut().unwrap().pushed_keys.drain(..) {
        decoder.push(&keys);
    }
    let e = shell.editor.as_ref().unwrap();
    if let Some(w) = e.pending.clone() {
        if let Input::Byte(b) = decoder.raw(t, None)? {
            let bytes = decoder.character(t, b, wait)?;
            let c = String::from_utf8_lossy(&bytes)
                .chars()
                .next()
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            let e = shell.editor.as_mut().unwrap();
            let old = e.line.clone();
            e.pending = None;
            e.record_literal(&bytes);
            let old_map = e.map.clone();
            let ok = e.literal(&w, c);
            // A completed vi-change enters insert through main, not viins.
            if e.map == "viins" && old_map != "viins" {
                e.map = "main".into();
            }
            e.finish_change(ok);
            if !ok {
                bell(t)?;
            }
            e.remember(old);
            e.numeric = None;
            shell.keymap_select(old_map, fds, t, &mut paint);
        } else {
            shell.editor.as_mut().unwrap().result = Outcome::Eof;
        }
        return Ok(true);
    }
    let local = if e.menu.as_ref().is_some_and(|menu| menu.selecting()) {
        Some("menuselect")
    } else if e.named.is_some() {
        Some("command")
    } else if e.search.is_some() {
        Some("isearch")
    } else if e.visual.is_some() {
        Some("visual")
    } else if e.operator.is_some() {
        Some("viopp")
    } else {
        None
    };
    let maps = &shell.keymaps;
    let base = maps
        .get(if e.search.is_some() || e.named.is_some() {
            "main"
        } else {
            &e.map
        })
        .or_else(|| maps.get(".safe"))
        .unwrap();
    #[cfg(feature = "trace-keys")]
    crate::keytrace::flush();
    let key = decoder.key(
        t,
        base,
        local.and_then(|s| maps.get(s)),
        wait,
        if dispatched || signal {
            Some(Duration::ZERO)
        } else if !shell.fd_handlers.is_empty() {
            Some(Duration::from_millis(1))
        } else {
            shell.host.as_ref().map(|_| Duration::from_millis(25))
        },
    )?;
    let (keys, binding) = match key {
        Key::Poll => {
            return Ok(dispatched || signal);
        }
        Key::Resize => {
            shell.editor_dimensions(t.size()?);
            return Ok(true);
        }
        Key::Eof => {
            shell.editor.as_mut().unwrap().result = Outcome::Eof;
            return Ok(true);
        }
        Key::Bound(k, b) => (k, b),
    };
    {
        key_span!("read", &keys);
    }
    let mut w = match binding {
        Binding::Widget(w) => w,
        Binding::String(s) => {
            if !decoder.expand(&s) {
                bell(t)?;
            }
            return Ok(true);
        }
    };
    let e = shell.editor.as_deref_mut().unwrap();
    e.terminal_pending = t.pending_input();
    e.queued = decoder.queued();
    e.keys = keys;
    e.message.clear();
    if w != e.last && e.menu.as_ref().is_some_and(|menu| !menu.selecting()) {
        e.menu = None;
    }
    if e.menu_key(&w) {
        return Ok(true);
    }
    if let Some(mut name) = e.named.take() {
        match w.as_str() {
            "accept-line" => {
                w = name.clone();
                e.last_named = name;
            }
            "send-break" => return Ok(true),
            "backward-delete-char" => {
                name.pop();
                e.named = Some(name);
                return Ok(true);
            }
            _ => {
                name.push_str(&String::from_utf8_lossy(&e.keys));
                e.named = Some(name);
                return Ok(true);
            }
        }
    } else if w == "execute-last-named-cmd" {
        w = e.last_named.clone();
    }
    if let Some(search) = &mut e.search {
        let mut repeat = false;
        let failed = search.failed;
        match w.as_str() {
            "self-insert" | "magic-space" => {
                search.query.push_str(&String::from_utf8_lossy(&e.keys))
            }
            "bracketed-paste" => search.query.push_str(&decoder.paste(t, &e.keys)?),
            "quoted-insert" | "vi-quoted-insert" => {
                if let Input::Byte(b) = decoder
                    .raw(t, None)
                    .inspect_err(|_| decoder.push(&e.keys))?
                {
                    search.query.push_str(&String::from_utf8_lossy(
                        &decoder
                            .character(t, b, wait)
                            .inspect_err(|_| decoder.push(&e.keys))?,
                    ));
                }
            }
            "backward-delete-char" | "vi-backward-delete-char" => {
                if search.query.pop().is_none() {
                    bell(t)?;
                }
            }
            "backward-kill-word" | "vi-backward-kill-word" => {
                if search.query.is_empty() {
                    bell(t)?;
                } else {
                    let trimmed = search.query.trim_end();
                    let stop = trimmed.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                    search.query.truncate(stop);
                }
            }
            "accept-line" | "vi-cmd-mode" if search.vi => {
                let state = &mut *shell.state;
                if !state
                    .editor
                    .as_mut()
                    .unwrap()
                    .finish_vi_search(&state.history)
                {
                    bell(t)?;
                }
                return Ok(true);
            }
            "vi-repeat-search" | "vi-rev-repeat-search" => {
                search.forward = search.original_direction != (w == "vi-rev-repeat-search");
                repeat = true;
            }
            "history-incremental-search-forward"
            | "history-incremental-search-backward"
            | "history-incremental-pattern-search-forward"
            | "history-incremental-pattern-search-backward" => {
                let forward = w.ends_with("forward");
                if search.forward != forward
                    && let Some(range) = &search.matched
                {
                    search.forward = forward;
                    e.line.cursor = if forward { range.end } else { range.start };
                    return Ok(true);
                }
                search.forward = forward;
                if search.query.is_empty() {
                    search.query = e.memory.last_search.clone();
                }
                repeat = true;
            }
            "send-break" => {
                bell(t)?;
                e.line = search.origin.clone();
                e.search = None;
                return Ok(true);
            }
            "accept-search" | "vi-cmd-mode" => {
                if !search.query.is_empty() {
                    e.memory.last_search = search.query.clone();
                }
                e.search = None;
                return Ok(true);
            }
            _ => {
                if failed {
                    bell(t)?;
                }
                if !search.query.is_empty() {
                    e.memory.last_search = search.query.clone();
                }
                e.search = None;
            }
        }
        if e.search.is_some() {
            if e.search.as_ref().is_some_and(|s| s.vi) {
                return Ok(true);
            }
            let s = &mut *shell.state;
            if !s.editor.as_mut().unwrap().search(&s.history, repeat) && !failed {
                bell(t)?;
            }
            return Ok(true);
        }
    }
    let repeat_change = w == "vi-repeat-change" && !shell.widgets.contains_key(&w);
    let e = shell.editor.as_mut().unwrap();
    // Raw input disables the terminal driver's interrupt character.
    if e.keys == [3] && matches!(w.as_str(), "undefined-key" | "self-insert") {
        w = "send-break".into();
    }
    if e.keys == [4]
        && e.line.text.is_empty()
        && matches!(w.as_str(), "list-choices" | "delete-char-or-list")
    {
        e.result = Outcome::Eof;
        return Ok(true);
    }
    let old = e.line.clone();
    if let Some((at, suffix)) = e.auto_suffix.take()
        && at == e.line.cursor
        && at > 0
        && e.line.text.get(at - 1) == Some(&suffix)
        && (w == "self-insert" && (e.keys == b" " || suffix == '/' && e.keys == b"/")
            || matches!(
                w.as_str(),
                "backward-word"
                    | "forward-word"
                    | "backward-char"
                    | "forward-char"
                    | "beginning-of-line"
                    | "end-of-line"
                    | "backward-kill-word"
                    | "kill-word"
            ))
    {
        e.splice(at - 1..at, &[]);
    }
    if repeat_change {
        if let Some(keys) = e.repeat_change() {
            decoder.push(&keys);
        } else {
            bell(t)?;
        }
        return Ok(true);
    }
    e.record_keys(&w);
    if w == "send-break" && e.keys == [3] {
        shell.dispatch_trap("INT", fds);
    }
    let status = shell.last;
    let pipeline = shell.pipeline.clone();
    if w == "bracketed-paste" && !shell.widgets.contains_key(&w) {
        let keys = shell.editor.as_ref().unwrap().keys.clone();
        let text = decoder.paste(t, &keys)?;
        shell.editor.as_mut().unwrap().insert(&text);
    } else {
        let result = if shell.widgets.contains_key(&w)
            || w.trim_start_matches('.') == "reset-prompt"
            || shell.completion_widgets.contains_key(&w)
            || completion::widget(w.trim_start_matches('.'))
        {
            shell.with_refresh(|sh| sh.invoke(&w, &[], fds), t, &mut paint)
        } else {
            shell.invoke(&w, &[], fds)
        };
        let code = result.unwrap_or_else(|e| shell.report(e, fds, None));
        if matches!(shell.jump, Some(Jump::Unsupported | Jump::EndInput)) {
            shell.jump = None;
        }
        shell.editor.as_mut().unwrap().finish_change(code == 0);
        if code != 0 {
            bell(t)?;
        }
        if let Some(old) = shell.pending_keymap.take() {
            shell.keymap_select(old, fds, t, &mut paint);
        }
    }
    shell.last = status;
    shell.pipeline = pipeline;
    let e = shell.editor.as_mut().unwrap();
    if !matches!(w.trim_start_matches('.'), "undo" | "redo" | "vi-cmd-mode") {
        e.remember(old);
    }
    if !matches!(
        w.as_str(),
        "digit-argument" | "neg-argument" | "universal-argument"
    ) && !(w == "vi-digit-or-beginning-of-line" && e.numeric.is_some())
        && e.pending.is_none()
    {
        e.numeric = None;
    }
    e.last = w;
    Ok(true)
}
impl Interactive {
    /// Run one interactive shell on the provided terminal; restore cooked modes
    /// before submitting every command so child processes inherit normal input.
    pub fn edit(&mut self, term: &mut impl Terminal) -> io::Result<()> {
        #[cfg(feature = "trace-keys")]
        crate::keytrace::enable();
        let mut pre = String::new();
        let mut initial = String::new();
        let mut memory = Memory::default();
        let mut decoder = Decoder::default();
        self.shell.options.insert_id(opt!("zle"));
        self.shell.modules.resolve('b', "zle");
        while self.shell.jump != Some(Jump::Exit) {
            if pre.is_empty() {
                self.shell.notify_jobs(&self.fds);
                let revision = self.shell.fd_revision;
                self.shell.run_hook("precmd", &[], &self.fds);
                self.shell.update_descriptors(revision, &mut self.fds);
                if self.shell.jump == Some(Jump::Exit) {
                    break;
                }
            }
            self.shell.index_interactive_commands();
            let timeout = self
                .shell
                .setting("KEYTIMEOUT", "40")
                .parse::<u32>()
                .unwrap_or(40);
            let wait = (timeout > 0).then(|| Duration::from_millis(u64::from(timeout) * 10));
            let vi = self
                .shell
                .keymaps
                .get("main")
                .zip(self.shell.keymaps.get("viins"))
                .is_some_and(|(a, b)| std::ptr::eq(a, b));
            let number = memory
                .next
                .take()
                .filter(|n| self.history().get(*n).is_some())
                .unwrap_or(self.history().number + 1);
            if let Some(entry) = self.history().get(number) {
                initial = String::from_utf8_lossy(&entry.command).into_owned();
            }
            memory.stack.append(&mut self.shell.buffer_stack);
            let mut stacked = None;
            if initial.is_empty()
                && pre.is_empty()
                && let Some((text, at)) = memory.stack.pop()
            {
                initial = String::from_utf8_lossy(&text).into_owned();
                stacked = Some(at);
            }
            let mut editor = Editor::new(
                &initial,
                &pre,
                self.history().number + 1,
                memory,
                vi,
                self.shell.options.contains_id(opt!("overstrike")),
            );
            if let Some(at) = stacked {
                editor.line.cursor = at.min(editor.line.text.len());
            }
            editor.line.event = number;
            self.shell.editor = Some(crate::Shared::new(editor));
            let run = (|| {
                term.enter()?;
                let size = term.size()?;
                self.shell.editor_dimensions(size);
                let mut prompts = self.shell.editor_prompts(size.0, &self.fds);
                let mut display = Display::default();
                let mut paint = |term: &mut dyn Terminal, update: Repaint| {
                    if let Some(new) = update.prompts {
                        display.invalidate();
                        prompts = new;
                    }
                    update.frame.paint(
                        term,
                        &mut display,
                        &prompts.left,
                        &prompts.right,
                        update.indent,
                    )
                };
                self.shell
                    .editor_hook("zle-line-init", &[], &self.fds, term, &mut paint);
                #[cfg(windows)]
                let mut first_paint = true;
                loop {
                    let editor = self.shell.editor.as_mut().unwrap();
                    editor.terminal_pending = term.pending_input();
                    editor.queued = decoder.queued();
                    self.shell
                        .editor_hook("zle-line-pre-redraw", &[], &self.fds, term, &mut paint);
                    let indent = self.shell.rprompt_indent();
                    let last_prompt = self.shell.options.contains_id(opt!("alwayslastprompt"));
                    let e = self.shell.editor.as_mut().unwrap();
                    let frame = Redisplay::take(e, last_prompt);
                    paint(
                        term,
                        Repaint {
                            frame,
                            prompts: None,
                            indent,
                        },
                    )?;
                    if e.result != Outcome::Editing || self.shell.jump == Some(Jump::Exit) {
                        break;
                    }
                    #[cfg(windows)]
                    if std::mem::take(&mut first_paint) {
                        self.shell.warm_prompt_substitution(&self.fds);
                    }
                    self.shell.update_descriptors(0, &mut self.fds);
                    loop {
                        match perform(
                            &mut self.shell,
                            &self.fds,
                            term,
                            &mut decoder,
                            wait,
                            &mut paint,
                        ) {
                            Ok(false) => continue,
                            Ok(true) => break,
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                            Err(e) => return Err(e),
                        }
                    }
                }
                self.shell
                    .editor_hook("zle-line-finish", &[], &self.fds, term, &mut paint);
                display.finish(term)
            })();
            let restore = term.restore();
            let e = std::sync::Arc::unwrap_or_clone(self.shell.editor.take().unwrap().0);
            memory = e.memory;
            self.shell.buffer_stack.append(&mut memory.stack);
            run.and(restore)?;
            initial.clear();
            if self.shell.jump == Some(Jump::Exit) {
                break;
            }
            match e.result {
                Outcome::Interrupt => {
                    self.shell.last = 130;
                    pre.clear();
                    continue;
                }
                Outcome::Eof if pre.is_empty() => {
                    if self.confirm_eof()? {
                        break;
                    }
                    continue;
                }
                Outcome::Accept => {
                    pre.extend(e.line.text);
                    pre.push('\n');
                }
                _ => {}
            }
            match self.submit_with(pre.as_bytes(), e.result == Outcome::Eof, |s| {
                term.write(s)?;
                term.write(b"\r\n")
            })? {
                InputResult::Continue => continue,
                InputResult::Exit => break,
                InputResult::Recall(s) => initial = String::from_utf8_lossy(&s).into_owned(),
                InputResult::Print(s) => {
                    term.write(&s)?;
                    term.write(b"\r\n")?;
                }
                InputResult::Complete => {}
            }
            pre.clear();
            if e.result == Outcome::Eof {
                break;
            }
        }
        Ok(())
    }
}
