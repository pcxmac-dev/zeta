// fc, history and r follow zsh Src/builtin.c (bin_fc/fclist). See LICENSE.md.
use super::*;
use history::{History, WriteMode};
use std::io::Read;

#[derive(Clone)]
pub(super) struct Context {
    history: History,
    parameters: HashMap<String, Saved>,
    active: Option<usize>,
}

struct Flags<'a> {
    options: Vec<u8>,
    editor: Option<&'a [u8]>,
    args: &'a [Vec<u8>],
}
impl<'a> Flags<'a> {
    fn parse(name: &str, mut args: &'a [Vec<u8>]) -> Result<Self> {
        let mut options = match name {
            "history" => vec![b'l'],
            "r" => vec![b's'],
            _ => vec![],
        };
        let mut editor = None;
        while let Some((arg, tail)) = args.split_first() {
            if arg == b"--" {
                args = tail;
                break;
            }
            let Some(flags) = arg.strip_prefix(b"-") else {
                break;
            };
            if flags.is_empty() || flags[0].is_ascii_digit() {
                break;
            }
            args = tail;
            for (i, &b) in flags.iter().enumerate() {
                if b == b'e' {
                    editor = Some(if i + 1 < flags.len() {
                        &flags[i + 1..]
                    } else {
                        let (e, rest) = args
                            .split_first()
                            .ok_or_else(|| Fault::error("argument expected: -e"))?;
                        args = rest;
                        e
                    });
                    break;
                }
                if !b"lnrdfiEDspPRWAI".contains(&b) {
                    return Err(Fault::error(format!("bad option: -{}", char::from(b))));
                }
                options.push(b);
            }
        }
        Ok(Self {
            options,
            editor,
            args,
        })
    }
    fn select<'e>(
        &self,
        entries: &'e [history::Entry],
        active: Option<usize>,
        args: &[Vec<u8>],
    ) -> Result<Vec<&'e history::Entry>> {
        let list = self.has(b'l');
        let candidates = || entries.iter().filter(|e| Some(e.number) != active);
        let number = |s: &[u8]| -> Result<usize> {
            let text = String::from_utf8_lossy(s);
            if let Ok(i) = text.parse::<i64>() {
                if i >= 0 {
                    return Ok(i as usize);
                }
                return candidates()
                    .rev()
                    .filter(|e| !e.foreign && active.is_none_or(|n| e.number < n))
                    .nth(usize::try_from(i.unsigned_abs() - 1).unwrap_or(usize::MAX))
                    .map(|e| e.number)
                    .ok_or_else(|| Fault::error(format!("no such event: {text}")));
            }
            candidates()
                .rev()
                .find(|e| !e.foreign && e.command.starts_with(s))
                .map(|e| e.number)
                .ok_or_else(|| Fault::error(format!("event not found: {text}")))
        };
        let latest = candidates().next_back().map_or(1, |e| e.number);
        let default_first = if list {
            candidates().rev().take(16).last().map_or(1, |e| e.number)
        } else {
            candidates()
                .rev()
                .find(|e| active.is_none_or(|n| e.number < n))
                .map_or(1, |e| e.number)
        };
        let mut first = args.first().map_or(Ok(default_first), |s| number(s))?;
        let mut last = args
            .get(1)
            .map_or(Ok(if list { latest.max(first) } else { first }), |s| {
                number(s)
            })?;
        if self.has(b'r') {
            std::mem::swap(&mut first, &mut last);
        }
        if !list
            && let Some(n) = active
            && last >= n
        {
            last = n.saturating_sub(1);
            if first > last {
                return Err(Fault::error(
                    "current history line would recurse endlessly, aborted",
                ));
            }
        }
        if !list && first > last {
            return Err(Fault::error(
                "history events can't be executed backwards, aborted",
            ));
        }
        let mut selected = entries
            .iter()
            .filter(|e| (first.min(last)..=first.max(last)).contains(&e.number))
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Err(Fault::error(if first == last {
                format!("no such event: {first}")
            } else {
                "no events in that range".into()
            }));
        }
        if first > last {
            selected.reverse();
        }
        Ok(selected)
    }

    fn has(&self, b: u8) -> bool {
        self.options.contains(&b)
    }
}

fn local_stamp(start: u64, flags: &Flags) -> Option<String> {
    let (year, month, day, hour, min) = platform::local_date(start)?;
    let date = if flags.has(b'i') {
        format!("{year:04}-{month:02}-{day:02} ")
    } else if flags.has(b'E') {
        format!("{day}.{month}.{year:04} ")
    } else if flags.has(b'f') {
        format!("{month}/{day}/{year:04} ")
    } else {
        String::new()
    };
    Some(format!("{date}{hour:02}:{min:02}"))
}

impl Shell<'_> {
    fn push_history(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        if args.len() > 3 {
            return Err(Fault::error("too many arguments"));
        }
        let parse = |i: usize, key: &str, default: usize| -> Result<usize> {
            args.get(i).map_or(Ok(default), |v| {
                String::from_utf8_lossy(v)
                    .parse::<i64>()
                    .map(|n| n.max(0) as usize)
                    .map_err(|_| Fault::error(format!("{key} must be an integer")))
            })
        };
        let size = parse(
            1,
            "HISTSIZE",
            if args.is_empty() {
                30
            } else {
                self.history.settings.size
            },
        )?;
        let save = parse(
            2,
            "SAVEHIST",
            if args.len() >= 2 {
                size
            } else if args.is_empty() {
                0
            } else {
                self.history.settings.save
            },
        )?;
        let mut fresh = History::default();
        fresh.settings = self.history.settings.clone();
        fresh.settings.size = size;
        fresh.settings.save = save;
        fresh.settings.file = args
            .first()
            .filter(|s| !s.is_empty())
            .map(|v| word::native(v).map(|s| self.cwd.join(s)))
            .transpose()?;
        if let Some(path) = fresh.settings.file.clone() {
            fresh.read_file(&path, false)?;
        }
        let parameters = ["HISTFILE", "HISTSIZE", "SAVEHIST"]
            .into_iter()
            .map(|n| (n.to_string(), self.snapshot(n)))
            .collect();
        let active = self.active_event.take();
        let history = std::mem::replace(&mut self.history, fresh);
        self.history_stack.push(Context {
            history,
            parameters,
            active,
        });
        for (name, bytes) in [
            ("HISTSIZE", size.to_string().into_bytes()),
            ("SAVEHIST", save.to_string().into_bytes()),
        ] {
            self.store_param(
                name,
                Parameter {
                    data: Data::Scalar(bytes),
                    ..Default::default()
                },
                fds,
            )?;
        }
        if let Some(path) = args.first().filter(|v| !v.is_empty()) {
            self.store_param(
                "HISTFILE",
                Parameter {
                    data: Data::Scalar(path.clone()),
                    ..Default::default()
                },
                fds,
            )?;
        } else {
            self.environment.remove("HISTFILE");
            self.variables.remove("HISTFILE");
        }
        Ok(0)
    }
    pub(super) fn finish_history_event(&mut self) {
        let end = history::now();
        if let Some(n) = self.active_event.take() {
            self.history.finish(n, end);
        }
        for ctx in &mut self.history_stack {
            if let Some(n) = ctx.active.take() {
                ctx.history.finish(n, end);
            }
        }
    }
    pub(super) fn pop_history(&mut self) -> Result<i32> {
        if self.history_stack.is_empty() {
            return Err(Fault::error("no history stack"));
        }
        if self.options.contains_id(opt!("interactive")) {
            self.history.save()?;
        }
        let ctx = self.history_stack.pop().unwrap();
        self.restore(ctx.parameters);
        self.history = ctx.history;
        self.active_event = ctx.active;
        self.history_settings()?;
        Ok(0)
    }
    pub(super) fn fc(&mut self, name: &str, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let flags = Flags::parse(name, args)?;
        self.history_settings()?;
        if flags.has(b'p') {
            return self.push_history(flags.args, fds);
        }
        if flags.has(b'P') {
            if !flags.args.is_empty() {
                return Err(Fault::error("too many arguments"));
            }
            return self.pop_history();
        }
        if flags.options.iter().any(|b| b"RWA".contains(b)) {
            if flags.args.len() > 1 {
                return Err(Fault::error("too many arguments"));
            }
            let path = match flags.args.first() {
                Some(s) => Some(self.cwd.join(word::native(s)?)),
                None => self.history.settings.file.clone(),
            };
            if let Some(p) = path {
                if flags.has(b'R') {
                    self.history.read_file(&p, flags.has(b'I'))?;
                    if self
                        .active_event
                        .and_then(|n| self.history.get(n))
                        .is_some_and(|e| e.imported)
                    {
                        self.active_event = None;
                    }
                } else if self.options.contains_id(opt!("interactive")) {
                    self.history.write_file(
                        &p,
                        if flags.has(b'W') {
                            WriteMode::Replace
                        } else {
                            WriteMode::Append
                        },
                        flags.has(b'I'),
                    )?;
                }
            }
            return Ok(0);
        }
        let mut args = flags.args;
        let mut substitutions = vec![];
        while let Some((a, tail)) = args.split_first() {
            let Some(i) = a.iter().position(|&b| b == b'=') else {
                break;
            };
            if i == 0 {
                return Err(Fault::error("invalid replacement pattern"));
            }
            substitutions.push((&a[..i], &a[i + 1..]));
            args = tail;
        }
        if args.len() > 2 {
            return Err(Fault::error("too many arguments"));
        }
        let list = flags.has(b'l');
        let selected = flags.select(self.history.entries(), self.active_event, args)?;
        let mut commands = vec![];
        let mut matched = substitutions.is_empty();
        for e in selected {
            if flags.has(b'I') && e.imported {
                continue;
            }
            let mut line = e.command.clone();
            for &(old, new) in &substitutions {
                let mut rest = &line[..];
                let mut result = vec![];
                while let Some(i) = rest.windows(old.len()).position(|s| s == old) {
                    result.extend_from_slice(&rest[..i]);
                    result.extend_from_slice(new);
                    matched = true;
                    rest = &rest[i + old.len()..];
                }
                result.extend_from_slice(rest);
                line = result;
            }
            if list {
                let mut out = platform::file(fds, 1)?;
                if !flags.has(b'n') {
                    write!(out, "{:5}{} ", e.number, if e.foreign { '*' } else { ' ' })?;
                }
                if flags.options.iter().any(|b| b"dfiE".contains(b))
                    && let Some(date) = local_stamp(e.start, &flags)
                {
                    write!(out, "{date}  ")?;
                }
                if flags.has(b'D') {
                    write!(out, "{}:{:02}  ", e.elapsed / 60, e.elapsed % 60)?;
                }
                for b in line {
                    match b {
                        b'\n' => out.write_all(b"\\n")?,
                        b'\t' => out.write_all(b"\\t")?,
                        _ => out.write_all(&[b])?,
                    }
                }
                writeln!(out)?;
            } else {
                commands.push(line);
            }
        }
        if !matched {
            return Err(Fault::error("no substitutions performed"));
        }
        if list {
            return Ok(0);
        }
        self.replay(commands.join(&b'\n'), &flags, fds)
    }

    fn replay(&mut self, mut code: Vec<u8>, flags: &Flags, fds: &Descriptors) -> Result<i32> {
        let active = self.active_event;
        let editor = flags.editor.map(<[u8]>::to_vec).unwrap_or_else(|| {
            self.get("FCEDIT")
                .or_else(|| self.get("EDITOR"))
                .map_or_else(|| b"vi".into(), Data::scalar)
        });
        if !flags.has(b's') && editor != b"-" {
            let mut temp = tempfile::NamedTempFile::new()?;
            temp.write_all(&code)?;
            writeln!(temp)?;
            temp.flush()?;
            let mut command = editor;
            command.push(b' ');
            command.extend(expansion::quote_bytes(
                temp.path().as_os_str().as_encoded_bytes(),
            ));
            let status = self.evaluate(&command, self.name, fds)?;
            if status != 0 {
                return Ok(status);
            }
            code.clear();
            std::fs::File::open(temp.path())?.read_to_end(&mut code)?;
            if code.ends_with(b"\n") {
                code.pop();
            }
        }
        if self.options.contains_id(opt!("interactive")) {
            self.history.remove_current(active);
            self.active_event = self.history.record(&code, history::now());
        }
        if self.calls >= 128 {
            return Err(Fault::error("history recursion limit exceeded"));
        }
        self.calls += 1;
        let result = self.evaluate(&code, self.name, fds);
        self.calls -= 1;
        result
    }
}
