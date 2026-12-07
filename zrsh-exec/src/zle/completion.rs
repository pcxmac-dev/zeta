// Completion parameters, compadd and insertion follow Src/Zle/complete.c,
// compcore.c and compresult.c. Copyright (c) 1999 Sven Wischnowsky.
// See LICENSE.md.
use super::editor::Line;
use super::listing::{Candidate, Group, Matches, file_kind};
use crate::*;
use std::collections::BTreeSet;
use std::ops::Range;

pub(super) fn widget(w: &str) -> bool {
    matches!(
        w,
        "complete-word"
            | "expand-or-complete"
            | "expand-or-complete-prefix"
            | "menu-complete"
            | "menu-expand-or-complete"
            | "reverse-menu-complete"
            | "list-choices"
            | "delete-char-or-list"
            | "menu-select"
    )
}
#[derive(Clone)]
pub(super) struct Menu {
    original: Option<Line>,
    pending: bool,
    values: Vec<Candidate>,
    index: usize,
    range: Range<usize>,
    line: Vec<char>,
    cursor: usize,
}

impl Menu {
    pub(super) fn selecting(&self) -> bool {
        self.original.is_some()
    }
    fn advance(&mut self, line: &mut Line, forward: bool) {
        let count = self.values.len();
        self.index = (self.index + if forward { 1 } else { count - 1 }) % count;
        let replacement = self.values[self.index].word.chars().collect::<Vec<_>>();
        line.splice(self.range.clone(), &replacement);
        self.range.end = self.range.start + replacement.len();
        self.line = line.text.clone();
        self.cursor = line.cursor;
    }
    fn listing(&self) -> String {
        self.values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if self.index == i {
                    format!("[{}]", v.display)
                } else {
                    v.display.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    }
}
impl super::Editor {
    pub(super) fn menu_key(&mut self, widget: &str) -> bool {
        if !self.menu.as_ref().is_some_and(|m| m.original.is_some()) {
            return false;
        }
        let mut menu = self.menu.take().unwrap();
        match widget.trim_start_matches('.') {
            "accept-line" => true,
            "send-break" | "undo" => {
                self.line = menu.original.take().unwrap();
                true
            }
            "forward-char"
            | "down-line-or-history"
            | "down-line"
            | "menu-complete"
            | "expand-or-complete"
            | "menu-select"
            | "backward-char"
            | "up-line-or-history"
            | "up-line"
            | "reverse-menu-complete" => {
                let forward = !matches!(
                    widget.trim_start_matches('.'),
                    "backward-char" | "up-line-or-history" | "up-line" | "reverse-menu-complete"
                );
                menu.advance(&mut self.line, forward);
                self.auto_suffix = menu.values[menu.index]
                    .auto_slash
                    .then_some((self.line.cursor, '/'));
                self.message = menu.listing();
                self.menu = Some(menu);
                true
            }
            _ => false,
        }
    }
}
#[derive(Default)]
struct Matchers {
    // The first matching rule determines which spelling is inserted.
    pairs: Vec<(char, char, bool)>,
    anchors: Vec<(pattern::Pattern, bool)>,
    skip_left: bool,
    empty_matches: Vec<(char, bool)>,
    leading: Vec<(pattern::Pattern, bool)>,
    initial_runs: Vec<(pattern::Pattern, bool)>,
}

fn letters(raw: &str) -> Option<Vec<char>> {
    let mut chars = raw.chars().peekable();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        if chars.peek() == Some(&'-') {
            chars.next();
            let last = chars.next()?;
            if last < c || last as u32 - c as u32 > 1024 {
                return None;
            }
            out.extend(c..=last);
        } else {
            out.push(c);
        }
    }
    Some(out)
}

impl Matchers {
    fn add(&mut self, shell: &Shell<'_>, spec: &str) -> Result<()> {
        let invalid = || Fault::error(format!("unsupported match specification: {spec}"));
        let Some((kind, patterns)) = spec.split_once(':') else {
            return Err(invalid());
        };
        if !matches!(
            kind,
            "m" | "M" | "r" | "R" | "l" | "L" | "b" | "B" | "e" | "E"
        ) {
            let c = kind.chars().next().unwrap_or(':');
            return Err(Fault::error(format!(
                "unknown match specification character `{c}'"
            )));
        }
        if patterns.is_empty() {
            return Err(Fault::error("missing patterns"));
        }
        if patterns
            .split('=')
            .any(|p| p.starts_with('{') && !p.ends_with('}'))
        {
            return Err(Fault::error("unterminated character class"));
        }
        if !patterns.contains('=') {
            return Err(Fault::error("missing word pattern"));
        }
        if let Some(rule) = spec.strip_prefix("m:").or_else(|| spec.strip_prefix("M:")) {
            let (left, right) = rule.split_once('=').ok_or_else(invalid)?;
            if right.is_empty() && left.chars().count() == 1 {
                self.empty_matches
                    .push((left.chars().next().unwrap(), kind == "M"));
                return Ok(());
            }
            let chars = |s: &str| {
                let inner = s.strip_prefix('{')?.strip_suffix('}')?;
                letters(inner)
            };
            let (a, b) = if left.starts_with('{') || right.starts_with('{') {
                (
                    chars(left).ok_or_else(invalid)?,
                    chars(right).ok_or_else(invalid)?,
                )
            } else {
                if left.chars().count() != 1 || right.chars().count() != 1 {
                    return Err(invalid());
                }
                (left.chars().collect(), right.chars().collect())
            };
            if a.len() != b.len() || a.is_empty() {
                return Err(invalid());
            }
            self.pairs.extend(
                a.into_iter()
                    .zip(b)
                    .map(|(l, r)| (l, r, spec.starts_with('M'))),
            );
        } else if matches!(kind, "b" | "B") && patterns.ends_with('=') && patterns.len() > 1 {
            self.initial_runs.push((
                shell.compile_pattern(&patterns.as_bytes()[..patterns.len() - 1])?,
                kind == "B",
            ));
        } else if matches!(kind, "l" | "L") && patterns.starts_with('|') && patterns.ends_with('=')
        {
            self.leading.push((
                shell.compile_pattern(&patterns.as_bytes()[1..patterns.len() - 1])?,
                kind == "L",
            ));
        } else if spec == "l:|=*" {
            self.skip_left = true;
        } else if let Some((pat, stars)) = spec.strip_prefix("r:|").and_then(|s| s.rsplit_once('='))
        {
            if !matches!(stars, "*" | "**") {
                return Err(invalid());
            }
            if !pat.is_empty() {
                self.anchors
                    .push((shell.compile_pattern(pat.as_bytes())?, stars == "**"));
            }
        } else {
            return Err(invalid());
        }
        Ok(())
    }

    fn spelling(&self, line: char, word: char) -> Option<char> {
        if line == word {
            return Some(word);
        }
        self.pairs
            .iter()
            .find(|&&(l, r, _)| l == line && r == word)
            .map(|&(_, _, keep)| if keep { line } else { word })
    }

    fn complete(&self, prefix: &str, suffix: &str, word: &str) -> Option<String> {
        if let Some(result) = self.complete_body(prefix, suffix, word) {
            return Some(result);
        }
        if !self.initial_runs.is_empty() {
            let mut rest = prefix;
            let mut kept = String::new();
            while let Some(c) = rest.chars().next() {
                if let Some((_, keep)) = self.empty_matches.iter().find(|(ch, _)| *ch == c) {
                    if *keep {
                        kept.push(c);
                    }
                    rest = &rest[c.len_utf8()..];
                } else if let Some((end, keep)) =
                    self.initial_runs.iter().find_map(|(pattern, keep)| {
                        rest.char_indices()
                            .map(|(n, c)| n + c.len_utf8())
                            .find(|&end| pattern.matches(&rest.as_bytes()[..end]))
                            .map(|end| (end, *keep))
                    })
                {
                    if keep {
                        kept.push_str(&rest[..end]);
                    }
                    rest = &rest[end..];
                } else {
                    break;
                }
                if let Some(value) = self.complete_body(rest, suffix, word) {
                    return Some(kept + &value);
                }
            }
        }
        for (pattern, keep) in &self.leading {
            for (i, c) in prefix.char_indices().rev() {
                let (start, rest) = prefix.split_at(i + c.len_utf8());
                if pattern.matches(start.as_bytes())
                    && let Some(value) = self.complete_body(rest, suffix, word)
                {
                    return Some(if *keep {
                        format!("{start}{value}")
                    } else {
                        value
                    });
                }
            }
        }
        None
    }

    fn complete_body(&self, prefix: &str, suffix: &str, word: &str) -> Option<String> {
        let mut rest = word;
        let mut result = String::new();
        for (index, line) in prefix.chars().enumerate() {
            let mut found = None;
            for (i, c) in rest.char_indices() {
                if let Some(spelling) = self.spelling(line, c) {
                    found = Some((i, c, spelling));
                    break;
                }
                let accepts = |p: &pattern::Pattern, c: char| {
                    p.matches(c.encode_utf8(&mut [0; 4]).as_bytes())
                };
                if !(index == 0 && self.skip_left
                    || self
                        .anchors
                        .iter()
                        .any(|(p, many)| accepts(p, line) && (*many || !accepts(p, c))))
                {
                    break;
                }
            }
            if found.is_none()
                && let Some((_, keep)) = self.empty_matches.iter().find(|(c, _)| *c == line)
            {
                if *keep {
                    result.push(line);
                }
                continue;
            }
            let (i, c, spelling) = found?;
            result.push_str(&rest[..i]);
            result.push(spelling);
            rest = &rest[i + c.len_utf8()..];
        }
        let mut ending = Vec::new();
        for line in suffix.chars().rev() {
            let c = rest.chars().next_back()?;
            ending.push(self.spelling(line, c)?);
            rest = &rest[..rest.len() - c.len_utf8()];
        }
        result.push_str(rest);
        result.extend(ending.into_iter().rev());
        Some(result)
    }
}

fn common_prefix<'a>(mut words: impl Iterator<Item = &'a str>) -> &'a str {
    let Some(mut common) = words.next() else {
        return "";
    };
    for word in words {
        let len = common
            .chars()
            .zip(word.chars())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum();
        common = &common[..len];
    }
    common
}

struct Context {
    words: Vec<String>,
    current: usize,
    range: Range<usize>,
    prefix: String,
    suffix: String,
    quote: Option<char>,
}

fn unquote(chars: &[char]) -> String {
    let mut result = String::new();
    let mut quote = None;
    let mut chars = chars.iter().copied().peekable();
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if c == '\\'
            && quote != Some('\'')
            && chars.peek().is_some_and(|c| {
                !cfg!(windows) || c.is_whitespace() || "'\"\\$*?[]()|;&<>!#".contains(*c)
            })
        {
            result.push(chars.next().unwrap());
        } else {
            result.push(c);
        }
    }
    result
}
impl Context {
    fn new(line: &Line) -> Self {
        let buf = &line.text;
        let cursor = line.cursor;
        let mut ranges = vec![];
        let mut start = None;
        let mut quote = None;
        let mut escape = false;
        let mut cmd_start = 0;
        for (i, &c) in buf.iter().enumerate() {
            if escape {
                escape = false;
                continue;
            }
            if c == '\\' && quote != Some('\'') {
                start.get_or_insert(i);
                escape = true;
                continue;
            }
            if quote == Some(c) {
                quote = None;
                continue;
            }
            if quote.is_none() {
                if c.is_whitespace() || "|;&".contains(c) {
                    if let Some(s) = start.take() {
                        ranges.push(s..i);
                    }
                    if "|;&\n".contains(c) {
                        if i < cursor {
                            cmd_start = ranges.len();
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                if matches!(c, '\'' | '"') {
                    quote = Some(c);
                }
            }
            start.get_or_insert(i);
        }
        if let Some(s) = start {
            ranges.push(s..buf.len());
        }
        let mut ranges = ranges.split_off(cmd_start);
        let current = if let Some(idx) = ranges
            .iter()
            .position(|r| r.start <= cursor && cursor <= r.end)
        {
            idx
        } else {
            let idx = ranges.partition_point(|r| r.end < cursor);
            ranges.insert(idx, cursor..cursor);
            idx
        };
        let range = ranges[current].clone();
        let words = ranges
            .iter()
            .map(|r| unquote(&buf[r.clone()]))
            .collect::<Vec<_>>();
        let quote = buf
            .get(range.start)
            .copied()
            .filter(|c| matches!(c, '\'' | '"'));
        let prefix = unquote(&buf[range.start..cursor]);
        let suffix = unquote(&buf[cursor..range.end]);
        // zsh's function files split paths on '/'. Windows accepts the same
        // separator when the completed argument is submitted to a child.
        #[cfg(windows)]
        let (words, prefix, suffix) = if prefix.contains('\\') && !prefix.starts_with('$') {
            let mut words = words;
            words[current] = words[current].replace('\\', "/");
            (words, prefix.replace('\\', "/"), suffix.replace('\\', "/"))
        } else {
            (words, prefix, suffix)
        };
        Self {
            words,
            current,
            range,
            prefix,
            suffix,
            quote,
        }
    }
    fn render(&self, s: &str) -> String {
        if let Some(q) = self.quote {
            let value = if q == '\'' {
                s.replace('\'', "'\\''")
            } else {
                s.replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$")
            };
            return format!("{q}{value}{q}");
        }
        let parameter = self.prefix.starts_with('$');
        let mut result = String::new();
        for c in s.chars() {
            if c.is_whitespace() || "'\"*?[]()|;&<>!#".contains(c) || c == '$' && !parameter {
                result.push('\\');
            }
            result.push(c);
        }
        result
    }
}

impl Shell<'_> {
    pub(crate) fn with_completion_parameters(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<i32>,
    ) -> Result<i32> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return run(self);
        }
        let saved = [
            "words",
            "CURRENT",
            "PREFIX",
            "SUFFIX",
            "IPREFIX",
            "ISUFFIX",
            "QIPREFIX",
            "QISUFFIX",
            "compquote",
            "redirections",
        ]
        .into_iter()
        .map(|name| (name.to_owned(), self.snapshot(name)))
        .collect();
        let key = b"restore".to_vec();
        let prior = self.variables.get_mut("compstate").and_then(|p| {
            if let Data::Association(map) = &mut p.data {
                map.insert(key.clone(), b"auto".to_vec())
            } else {
                None
            }
        });
        let status = run(self);
        if let Some(p) = self.variables.get_mut("compstate")
            && let Data::Association(map) = &mut p.data
        {
            let restore = map.remove(&key);
            if let Some(prior) = prior {
                map.insert(key, prior);
            }
            if restore.as_deref() == Some(b"auto") {
                self.restore(saved);
            }
        }
        status
    }
    fn default_matches(&self, ctx: &Context) -> Vec<String> {
        let p = &ctx.prefix;
        if let Some(rest) = p.strip_prefix('$') {
            let braced = rest.starts_with('{');
            let prefix = rest.trim_start_matches('{');
            return self
                .parameter_names()
                .into_iter()
                .filter(|n| n.starts_with(prefix))
                .map(|n| {
                    if braced {
                        format!("${{{n}}}")
                    } else {
                        format!("${n}")
                    }
                })
                .collect();
        }
        if ctx.current == 0 && !p.contains(['/', '\\']) {
            let mut cmds: BTreeSet<_> = builtins::BUILTINS
                .iter()
                .copied()
                .chain(self.modules.builtin_names())
                .map(str::to_owned)
                .collect();
            cmds.extend(
                self.functions
                    .keys()
                    .map(|k| String::from_utf8_lossy(k).into_owned()),
            );
            cmds.extend(
                self.command_paths()
                    .into_keys()
                    .map(|s| String::from_utf8_lossy(&s).into_owned()),
            );
            return cmds
                .into_iter()
                .filter(|s| s.starts_with(p) && s.ends_with(&ctx.suffix))
                .collect();
        }
        let split = p
            .rfind(|c| c == '/' || cfg!(windows) && c == '\\')
            .map_or(0, |i| i + 1);
        let (prefix, name) = p.split_at(split);
        let path = if let Some(tail) = prefix.strip_prefix("~/") {
            self.cwd
                .join(word::native(&self.current("HOME").data.scalar()).unwrap_or_default())
                .join(tail)
        } else {
            self.cwd.join(prefix)
        };
        let mut files = vec![];
        if let Ok(entries) = path.read_dir() {
            for e in entries.flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') && file.starts_with('.') {
                    continue;
                }
                let starts = if cfg!(windows) {
                    file.to_lowercase().starts_with(&name.to_lowercase())
                } else {
                    file.starts_with(name)
                };
                if starts && file.ends_with(&ctx.suffix) {
                    let slash = if e.path().is_dir() {
                        if prefix.ends_with('\\') { "\\" } else { "/" }
                    } else {
                        ""
                    };
                    files.push(format!("{prefix}{file}{slash}"));
                }
            }
        }
        files
    }

    pub(super) fn complete(
        &mut self,
        base: &str,
        function: Option<&[u8]>,
        fds: &Descriptors,
    ) -> Result<i32> {
        let automenu = self.options.contains("automenu");
        let autolist = self.options.contains("autolist");
        let editor = self.editor.as_mut().unwrap();
        if base == "delete-char-or-list" && editor.line.cursor < editor.line.text.len() {
            let i = editor.line.cursor;
            editor.line.splice(i..i + 1, &[]);
            return Ok(0);
        }
        let mut cycling = base.contains("menu");
        let mut automenu_started = false;
        if let Some(mut menu) = editor.menu.take()
            && (cycling || automenu && matches!(base, "complete-word" | "expand-or-complete"))
            && menu.line == editor.line.text
            && menu.cursor == editor.line.cursor
        {
            if menu.pending && function.is_some() {
                // zsh calls the completion function again when entering automenu.
                cycling = true;
                automenu_started = true;
            } else {
                menu.advance(&mut editor.line, base != "reverse-menu-complete");
                editor.auto_suffix = menu.values[menu.index]
                    .auto_slash
                    .then_some((editor.line.cursor, '/'));
                editor.menu = Some(menu);
                return Ok(0);
            }
        }
        let mut ctx = Context::new(&editor.line);
        let mut insert = String::from("unambiguous");
        let mut list = autolist;
        let (mut matches, listing) = if let Some(f) = function {
            let mut saved = HashMap::new();
            let var = if ctx.quote != Some('\'') {
                ctx.prefix
                    .strip_prefix("${")
                    .map(|n| ("${", n))
                    .or_else(|| ctx.prefix.strip_prefix('$').map(|n| ("$", n)))
            } else {
                None
            };
            let var = var.filter(|(_, n)| n.chars().all(|c| c == '_' || c.is_alphanumeric()));
            let (iprefix, prefix) = var.unwrap_or(("", &ctx.prefix));
            let state = BTreeMap::from([
                (
                    b"context".to_vec(),
                    if var.is_some() {
                        b"parameter".to_vec()
                    } else {
                        b"command".to_vec()
                    },
                ),
                (
                    b"insert".to_vec(),
                    if matches!(base, "list-choices" | "delete-char-or-list") {
                        vec![]
                    } else if cycling {
                        b"menu".to_vec()
                    } else {
                        b"unambiguous".to_vec()
                    },
                ),
                (
                    b"list".to_vec(),
                    if autolist || base == "list-choices" {
                        b"list".to_vec()
                    } else {
                        vec![]
                    },
                ),
                (b"nmatches".to_vec(), b"0".to_vec()),
            ]);
            for (n, data) in [
                (
                    "words",
                    Data::Array(ctx.words.iter().map(|w| w.as_bytes().into()).collect()),
                ),
                (
                    "CURRENT",
                    Data::Scalar((ctx.current + 1).to_string().into_bytes()),
                ),
                ("PREFIX", Data::Scalar(prefix.as_bytes().into())),
                ("SUFFIX", Data::Scalar(ctx.suffix.as_bytes().into())),
                ("IPREFIX", Data::Scalar(iprefix.as_bytes().into())),
                ("ISUFFIX", Data::default()),
                ("QIPREFIX", Data::default()),
                ("QISUFFIX", Data::default()),
                ("compstate", Data::Association(state)),
                ("compquote", Data::default()),
            ] {
                saved.insert(n.into(), self.snapshot(n));
                self.store_param(
                    n,
                    Parameter {
                        data,
                        ..Default::default()
                    },
                )?;
            }
            let outer = self
                .editor
                .as_mut()
                .unwrap()
                .matches
                .replace(Matches::default());
            let utils = std::mem::take(&mut self.editor.as_mut().unwrap().computil);
            let persistent = self.permanent_fds.clone();
            let revision = self.fd_revision;
            let result = self.call_function(f, &[], fds);
            if let Some(Data::Association(state)) = self.get("compstate") {
                if let Some(mode) = state.get(b"insert".as_slice()) {
                    insert = String::from_utf8_lossy(mode).into_owned();
                }
                if let Some(mode) = state.get(b"list".as_slice()) {
                    list = !mode.is_empty();
                }
            }
            let mut matches = std::mem::replace(&mut self.editor.as_mut().unwrap().matches, outer)
                .unwrap_or_default();
            self.editor.as_mut().unwrap().computil = utils;
            self.permanent_fds = persistent;
            self.fd_revision = revision;
            self.restore(saved);
            result?;
            matches.finish(&self.setting("ZLS_COLORS", ""))
        } else {
            let mut matches = self.default_matches(&ctx);
            matches.sort();
            matches.dedup();
            let listing = matches.join("  ");
            (
                matches
                    .into_iter()
                    .map(|word| Candidate {
                        ignored_suffix: String::new(),
                        quoted: false,
                        auto_slash: word.ends_with('/'),
                        add_space: !word.ends_with(['/', '\\']),
                        display: word.clone(),
                        kind: "no",
                        word,
                    })
                    .collect(),
                listing,
            )
        };
        let editor = self.editor.as_mut().unwrap();
        // _prefix moves the right buffer to ISUFFIX. Keep those original
        // characters in the editor, including during common-prefix insertion.
        if !ctx.suffix.is_empty() && matches.iter().all(|m| m.ignored_suffix == ctx.suffix) {
            ctx.range.end = editor.line.cursor;
            for m in &mut matches {
                m.word.truncate(m.word.len() - m.ignored_suffix.len());
            }
        }
        if matches.is_empty() {
            if list {
                editor.listing = listing;
            }
            return Ok(1);
        }
        if matches!(base, "list-choices" | "delete-char-or-list") || insert.is_empty() {
            if list || base == "list-choices" {
                editor.listing = listing;
            }
            return Ok(0);
        }
        cycling |= insert == "menu";
        let unique = matches.len() == 1;
        let selected = insert
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < matches.len());
        let index = if base == "reverse-menu-complete" {
            matches.len() - 1
        } else {
            selected.unwrap_or(0)
        };
        let menu_values = || {
            matches
                .iter()
                .cloned()
                .map(|mut m| {
                    if !m.quoted {
                        m.word = ctx.render(&m.word);
                    }
                    m
                })
                .collect()
        };
        let word = if unique || cycling || selected.is_some() {
            matches[index].word.clone()
        } else {
            let common = common_prefix(matches.iter().map(|m| m.word.as_str())).to_owned();
            if common.len() <= ctx.prefix.len() {
                if list {
                    editor.listing = listing;
                }
                if automenu {
                    editor.menu = Some(Menu {
                        original: None,
                        pending: true,
                        index: matches.len() - 1,
                        range: ctx.range.clone(),
                        values: menu_values(),
                        line: editor.line.text.clone(),
                        cursor: editor.line.cursor,
                    });
                }
                return Ok(0);
            }
            common
        };
        let mut value = if matches[index].quoted {
            word
        } else {
            ctx.render(&word)
        };
        let add_space = unique
            && matches[index].add_space
            && editor
                .line
                .text
                .get(ctx.range.end)
                .is_none_or(|c| !c.is_whitespace());
        if add_space {
            value.push(' ');
        }
        let chars: Vec<_> = value.chars().collect();
        let original = (base == "menu-select" && !unique).then(|| editor.line.clone());
        editor.line.splice(ctx.range.clone(), &chars);
        let end = ctx.range.start + chars.len();
        editor.line.cursor = end;
        editor.auto_suffix = if add_space {
            Some((end, ' '))
        } else {
            ((unique || cycling || selected.is_some()) && matches[index].auto_slash)
                .then_some((end, '/'))
        };
        editor.message.clear();
        if cycling && !unique {
            if list && base != "menu-select" && insert == "menu" && !automenu_started {
                editor.listing = listing;
            }
            let menu = Menu {
                original,
                pending: false,
                range: ctx.range.start..end,
                values: menu_values(),
                index,
                line: editor.line.text.clone(),
                cursor: end,
            };
            if menu.original.is_some() {
                editor.message = menu.listing();
            }
            editor.menu = Some(menu);
        }
        Ok(0)
    }
    pub(crate) fn completion_condition(
        &mut self,
        name: &str,
        args: &[&str],
        fds: &Descriptors,
    ) -> Result<bool> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return Ok(false);
        }
        if matches!(name, "after" | "between") {
            let (start, end) = match (name, args) {
                ("after", [a]) => (*a, None),
                ("between", [a, b]) => (*a, Some(*b)),
                _ => return Err(Fault::error("incorrect number of condition arguments")),
            };
            let words = self.get("words").unwrap_or_default().fields();
            let current = self
                .setting("CURRENT", "1")
                .parse::<usize>()
                .unwrap_or(1)
                .saturating_sub(1);
            if current >= words.len() {
                return Ok(false);
            }
            let before = &words[..current];
            let pat = self.pattern_argument(start, fds)?;
            let pattern = self.compile_pattern(&pat)?;
            let Some(marker) = before.iter().rposition(|w| pattern.matches(w)) else {
                return Ok(false);
            };
            if let Some(end) = end {
                let pat = self.pattern_argument(end, fds)?;
                let pattern = self.compile_pattern(&pat)?;
                if words[marker + 1..=current]
                    .iter()
                    .any(|w| pattern.matches(w))
                {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        let (nth, raw) = match args {
            [raw] => (1, *raw),
            [n, raw] => (
                self.math_word(n, fds)?.integer().unsigned_abs() as usize,
                *raw,
            ),
            _ => return Err(Fault::error("incorrect number of condition arguments")),
        };
        let pat = self.pattern_argument(raw, fds)?;
        let pattern = self.compile_pattern(&pat)?;
        let value = self.setting(if name == "prefix" { "PREFIX" } else { "SUFFIX" }, "");
        let matches = if value.is_empty() {
            usize::from(pattern.matches(b""))
        } else {
            value
                .char_indices()
                .filter(|(i, c)| {
                    let bytes = if name == "prefix" {
                        &value.as_bytes()[..i + c.len_utf8()]
                    } else {
                        &value.as_bytes()[*i..]
                    };
                    pattern.matches(bytes)
                })
                .count()
        };
        Ok(nth > 0 && matches >= nth)
    }
    pub(crate) fn completion_builtin(
        &mut self,
        name: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return Err(Fault::error(format!(
                "{name}: can only be called from completion function"
            )));
        }
        let mut prefix = self.setting("PREFIX", "");
        let mut suffix = self.setting("SUFFIX", "");
        if name == "compset" {
            let [flag, pat] = args else {
                return Err(Fault::error("compset: option and argument required"));
            };
            let pattern = self.compile_pattern(pat)?;
            let (value, pname, iname, from_end) = match flag.as_slice() {
                b"-P" | b"-p" => (&mut prefix, "PREFIX", "IPREFIX", false),
                b"-S" | b"-s" => (&mut suffix, "SUFFIX", "ISUFFIX", true),
                _ => return Err(Fault::error("unsupported compset option")),
            };
            let chars: Vec<_> = value
                .char_indices()
                .map(|(i, _)| i)
                .chain([value.len()])
                .collect();
            let cut = if flag[1].is_ascii_lowercase() {
                let n = String::from_utf8_lossy(pat)
                    .parse::<usize>()
                    .map_err(|_| Fault::error("invalid count"))?;
                if n >= chars.len() {
                    return Ok(1);
                }
                chars[if from_end { chars.len() - 1 - n } else { n }]
            } else if from_end {
                let Some(i) = chars
                    .iter()
                    .copied()
                    .find(|&i| pattern.matches(&value.as_bytes()[i..]))
                else {
                    return Ok(1);
                };
                i
            } else {
                let Some(i) = chars
                    .iter()
                    .copied()
                    .rev()
                    .find(|&i| pattern.matches(&value.as_bytes()[..i]))
                else {
                    return Ok(1);
                };
                i
            };
            let (a, b) = value.split_at(cut);
            let old = self.setting(iname, "");
            let (rest, ignored) = if from_end {
                (a, format!("{b}{old}"))
            } else {
                (b, format!("{old}{a}"))
            };
            self.assign(pname, Data::Scalar(rest.as_bytes().into()), false, fds)?;
            self.assign(iname, Data::Scalar(ignored.into_bytes()), false, fds)?;
            return Ok(0);
        }
        let mut arrays = false;
        let mut keys = false;
        let mut prequoted = false;
        let mut explanation = None;
        let mut group = Group::default();
        let mut filenames = false;
        let mut directory = self.cwd.clone();
        let mut displays = vec![];
        let mut filters = vec![];
        let mut explicit_suffix = false;
        let mut matching = true;
        let mut matchers = Matchers::default();
        let mut match_prefix = String::new();
        let mut match_suffix = String::new();
        let mut before = self.setting("IPREFIX", "");
        let ignored_suffix = self.setting("ISUFFIX", "");
        let mut after = String::new();
        let mut output = None;
        while let Some((arg, tail)) = args.split_first() {
            if !arg.starts_with(b"-") {
                break;
            }
            args = tail;
            if arg == b"--" || arg == b"-" {
                break;
            }
            let mut flags = arg[1..].iter().copied();
            while let Some(f) = flags.next() {
                match f {
                    b'a' => arrays = true,
                    b'k' => keys = true,
                    b'U' => matching = false,
                    b'Q' => prequoted = true,
                    b'f' => filenames = true,
                    b'n' => group.hidden = true,
                    b'l' => group.lines = true,
                    b'e' | b'q' | b'1' | b'2' => {}
                    b'o' | b'M' | b'P' | b'S' | b'p' | b's' | b'i' | b'I' | b'J' | b'V' | b'X'
                    | b'x' | b'd' | b'D' | b'O' | b'A' | b'F' | b'W' | b'r' | b'R' => {
                        let value: Vec<u8> = if flags.len() > 0 {
                            flags.by_ref().collect()
                        } else {
                            let (v, rest) = args
                                .split_first()
                                .ok_or_else(|| Fault::error("compadd: missing option argument"))?;
                            args = rest;
                            v.clone()
                        };
                        let s = String::from_utf8_lossy(&value);
                        match f {
                            b'M' => {
                                for spec in s.split_ascii_whitespace() {
                                    matchers.add(self, spec).map_err(|e| Fault {
                                        builtin: Some("compadd"),
                                        ..e
                                    })?;
                                }
                            }
                            b'p' => {
                                match_prefix.push_str(&s);
                                before.push_str(&s);
                            }
                            b's' => {
                                match_suffix.insert_str(0, &s);
                                after.insert_str(0, &s);
                            }
                            b'P' | b'i' => before.push_str(&s),
                            b'S' | b'I' => {
                                explicit_suffix |= f == b'S';
                                after.insert_str(0, &s);
                            }
                            b'J' | b'V' => {
                                group.name = s.into_owned();
                                group.unsorted |= f == b'V';
                            }
                            b'o' => {
                                group.unsorted |= s == "nosort";
                                group.reverse |= s.split(',').any(|v| v == "reverse");
                            }
                            b'd' => displays = self.get(&s).unwrap_or_default().fields(),
                            b'W' => directory = self.cwd.join(word::native(&value)?),
                            b'D' => filters.push(s.into_owned()),
                            b'A' | b'O' => output = Some((f, s.into_owned())),
                            b'x' | b'X' => explanation = Some((s.into_owned(), f == b'x')),
                            _ => {}
                        }
                    }
                    _ => return Err(Fault::error(format!("compadd: bad option: {}", f as char))),
                }
            }
        }
        let mut values = vec![];
        for v in args {
            if keys {
                if let Some(Data::Association(m)) = self.get(&String::from_utf8_lossy(v)) {
                    values.extend(m.into_keys());
                }
            } else if arrays {
                if let Some(a) = self.get(&String::from_utf8_lossy(v)) {
                    values.extend(a.fields());
                }
            } else {
                values.push(v.clone());
            }
        }
        let mut indices = vec![];
        for (i, v) in values.iter().enumerate() {
            let word = String::from_utf8_lossy(v);
            let word = if prequoted {
                std::borrow::Cow::Owned(unquote(&word.chars().collect::<Vec<_>>()))
            } else {
                word
            };
            let core = if !matching {
                word.into_owned()
            } else if let Some(rendered) = matchers.complete(
                &prefix,
                &suffix,
                &format!("{match_prefix}{word}{match_suffix}"),
            ) {
                let start = match_prefix.chars().count();
                rendered
                    .chars()
                    .skip(start)
                    .take(
                        rendered
                            .chars()
                            .count()
                            .saturating_sub(start + match_suffix.chars().count()),
                    )
                    .collect()
            } else {
                continue;
            };
            indices.push(i);
            let source = String::from_utf8_lossy(v);
            let insertion = if prequoted
                && (!matching || unquote(&source.chars().collect::<Vec<_>>()) == core)
            {
                source.as_ref()
            } else {
                &core
            };
            let mut word = format!("{before}{insertion}{after}");
            let mut kind = "no";
            let mut auto_slash = false;
            if filenames {
                let path = directory.join(format!("{before}{core}"));
                kind = file_kind(&path);
                if !explicit_suffix && path.is_dir() && !word.ends_with('/') {
                    word.push('/');
                    auto_slash = true;
                }
            }
            word.push_str(&ignored_suffix);
            let display = displays
                .get(i)
                .map_or(core, |s| String::from_utf8_lossy(s).into_owned());
            group.entries.push(Candidate {
                quoted: prequoted,
                ignored_suffix: ignored_suffix.clone(),
                add_space: !explicit_suffix && !auto_slash,
                auto_slash,
                word,
                display,
                kind,
            });
        }
        let status = i32::from(indices.is_empty());
        if !filters.is_empty() || output.is_some() {
            for p in filters {
                let Some(Data::Array(original)) = self.get(&p) else {
                    continue;
                };
                let kept = indices
                    .iter()
                    .filter_map(|&i| original.get(i).cloned())
                    .collect();
                self.assign(&p, Data::Array(kept), false, fds)?;
            }
            if let Some((flag, p)) = output {
                let kept = if flag == b'O' {
                    indices.iter().map(|&i| values[i].clone()).collect()
                } else {
                    group
                        .entries
                        .into_iter()
                        .map(|m| m.word.into_bytes())
                        .collect()
                };
                self.assign(&p, Data::Array(kept), false, fds)?;
            }
        } else {
            group.explanation =
                explanation.and_then(|(s, always)| (always || status == 0).then_some(s));
            let editor = self.editor.as_mut().unwrap();
            let m = editor.matches.as_mut().unwrap();
            m.add(group);
            let n = m.words().count();
            if n > 0 {
                let pos = Context::new(&editor.line).range.start
                    + common_prefix(m.words()).chars().count();
                self.assign(
                    "compstate[insert_positions]",
                    Data::Scalar(pos.to_string().into_bytes()),
                    false,
                    fds,
                )?;
            }
            self.assign(
                "compstate[nmatches]",
                Data::Scalar(n.to_string().into_bytes()),
                false,
                fds,
            )?;
        }
        Ok(status)
    }
}
