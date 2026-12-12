// Prompt escapes and virtual/physical lines follow Src/prompt.c and Src/Zle/zle_refresh.c.
// Paul Falstad's zsh notice applies (LICENSE.md).
use super::terminal::Terminal;
use std::io;
use std::{fmt::Write, iter::Peekable, str::Chars};
use unicode_width::UnicodeWidthChar;

#[derive(Default)]
pub(super) struct Prompt<'a> {
    pub cwd: &'a str,
    pub named: Option<(&'a [u8], usize)>,
    pub script: &'a str,
    pub source: &'a str,
    pub context: &'a [&'static str],
    pub line: usize,
    pub event: usize,
    pub home: &'a str,
    pub user: &'a str,
    pub host: &'a str,
    pub status: i32,
    pub jobs: usize,
    pub stack_depth: usize,
    pub source_line: usize,
    pub tty: &'a str,
    pub utc: bool,
    pub highlights: Option<&'a std::collections::BTreeMap<Vec<u8>, Vec<u8>>>,
    pub ids: Option<(u32, u32)>,
    pub level: usize,
    pub elapsed: i64,
    pub psvar: Vec<Vec<u8>>,
    pub continuation: bool,
    pub columns: usize,
}
impl Prompt<'_> {
    fn directory(&self) -> String {
        if let Some((name, len)) = self.named
            && (len >= self.home.len() || !std::path::Path::new(self.cwd).starts_with(self.home))
        {
            return format!("~{}{}", String::from_utf8_lossy(name), &self.cwd[len..]);
        }
        let cwd = std::path::Path::new(self.cwd);
        if !self.home.is_empty()
            && let Ok(tail) = cwd.strip_prefix(self.home)
        {
            if tail.as_os_str().is_empty() {
                return "~".into();
            }
            return format!("~/{}", tail.to_string_lossy().replace('\\', "/"));
        }
        self.cwd.into()
    }
    pub fn expand(&self, fmt: &str) -> String {
        self.part(&mut fmt.chars().peekable(), None, 0)
    }
    fn part(&self, it: &mut Peekable<Chars<'_>>, stop: Option<char>, depth: usize) -> String {
        let mut s = String::new();
        let mut truncation: Option<Truncation> = None;
        while let Some(c) = it.next() {
            if Some(c) == stop {
                break;
            }
            if c != '%' {
                s.push(c);
                continue;
            }
            let minus = it.next_if_eq(&'-').is_some();
            let mut num = None::<usize>;
            while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
                it.next();
                num = Some(
                    num.unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(d as usize),
                );
            }
            match it.next() {
                Some(c @ ('%' | ')')) => s.push(c),
                Some('h' | '!') => {
                    let _ = write!(s, "{}", self.event);
                }
                Some('j') => {
                    let _ = write!(s, "{}", self.jobs);
                }
                Some('L') => {
                    let _ = write!(s, "{}", self.level);
                }
                Some('_') => s.push_str(
                    &self.context[self.context.len().saturating_sub(num.unwrap_or(usize::MAX))..]
                        .join(" "),
                ),
                Some('e') => {
                    let _ = write!(s, "{}", self.stack_depth);
                }
                Some('I') => {
                    let _ = write!(s, "{}", self.source_line);
                }
                Some('^') => {
                    let count = num
                        .filter(|n| *n > 0 && !minus)
                        .unwrap_or(self.context.len());
                    s.push_str(
                        &self
                            .context
                            .iter()
                            .rev()
                            .take(count)
                            .copied()
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
                Some('i') => {
                    let _ = write!(s, "{}", self.line);
                }
                Some('v') => {
                    let n = num.unwrap_or(1).max(1);
                    let index = if minus {
                        self.psvar.len().checked_sub(n)
                    } else {
                        Some(n - 1)
                    };
                    if let Some(value) = index.and_then(|i| self.psvar.get(i)) {
                        s.push_str(&String::from_utf8_lossy(value));
                    }
                }
                Some(kind @ ('~' | '/' | 'd' | 'c' | '.' | 'C' | 'N' | 'x')) => {
                    let num = num.or(matches!(kind, 'c' | '.' | 'C').then_some(1));
                    let path = if kind == 'N' {
                        self.script.into()
                    } else if kind == 'x' {
                        self.source.into()
                    } else if matches!(kind, '~' | '.' | 'c') {
                        self.directory()
                    } else {
                        self.cwd.into()
                    };
                    let components: Vec<_> = path.split('/').filter(|s| !s.is_empty()).collect();
                    match num {
                        Some(n) if n > 0 && n < components.len() => {
                            if minus {
                                s.push_str(&components[..n].join("/"));
                            } else {
                                s.push_str(&components[components.len() - n..].join("/"));
                            }
                        }
                        Some(1) if components.len() == 1 && !minus => s.push_str(components[0]),
                        _ => s.push_str(&path),
                    }
                }
                Some('n') => s.push_str(self.user),
                Some('m') => {
                    let parts: Vec<_> = self.host.split('.').collect();
                    let count = num.unwrap_or(1).max(1).min(parts.len());
                    s.push_str(
                        &if minus {
                            &parts[parts.len() - count..]
                        } else {
                            &parts[..count]
                        }
                        .join("."),
                    );
                }
                Some(kind @ ('l' | 'y')) => {
                    let tty = self.tty.strip_prefix("/dev/").unwrap_or(self.tty);
                    s.push_str(if tty.is_empty() {
                        "()"
                    } else if kind == 'l' {
                        tty.strip_prefix("tty").unwrap_or(tty)
                    } else {
                        tty
                    });
                }
                Some(kind @ ('t' | '@' | 'T' | '*' | 'w' | 'W' | 'D')) => {
                    let format = match kind {
                        't' | '@' => "%l:%M%p".into(),
                        'T' => "%K:%M".into(),
                        '*' => "%K:%M:%S".into(),
                        'w' => "%a %f".into(),
                        'W' => "%m/%d/%y".into(),
                        _ if it.next_if_eq(&'{').is_some() => prompt_delimiter(it, '}'),
                        _ => "%y-%m-%d".into(),
                    };
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default();
                    if let Ok(value) = crate::modules::format_time(
                        format.as_bytes(),
                        now.as_secs(),
                        now.subsec_nanos().into(),
                        self.utc,
                    ) {
                        s.push_str(&value);
                    }
                }
                Some('M') => s.push_str(self.host),
                Some('#') => s.push(if self.ids.is_some_and(|(uid, _)| uid == 0) {
                    '#'
                } else {
                    '%'
                }),
                Some('?') => {
                    let _ = write!(s, "{}", self.status);
                }
                Some('B') => s.push_str("\x1b[1m"),
                Some('b') => s.push_str("\x1b[22m"),
                Some('f') => s.push_str("\x1b[39m"),
                Some('E') => s.push_str("\x1b[K"),
                Some('S') => s.push_str("\x1b[7m"),
                Some('s') => s.push_str("\x1b[27m"),
                Some('U') => s.push_str("\x1b[4m"),
                Some('u') => s.push_str("\x1b[24m"),
                Some('k') => s.push_str("\x1b[49m"),
                Some('H') => {
                    if it.next_if_eq(&'{').is_some() {
                        let group = prompt_delimiter(it, '}');
                        if let Some(style) =
                            self.highlights.and_then(|map| map.get(group.as_bytes()))
                            && let Some(sgr) = highlight_sgr(style)
                        {
                            s.push_str(&sgr);
                        }
                    } else {
                        s.push_str("\x1b[0m");
                    }
                }
                Some(kind @ ('K' | 'F')) => {
                    let palette = if kind == 'F' { 30 } else { 40 };
                    let color = if it.next_if_eq(&'{').is_some() {
                        it.by_ref().take_while(|c| *c != '}').collect::<String>()
                    } else {
                        num.unwrap_or(0).to_string()
                    };
                    if let Some(n) = [
                        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
                    ]
                    .iter()
                    .position(|n| *n == color)
                    {
                        let _ = write!(s, "\x1b[{}m", palette + n);
                    } else if let Ok(n) = color.parse::<u8>() {
                        if n < 8 {
                            let _ = write!(s, "\x1b[{}m", palette + usize::from(n));
                        } else {
                            let _ = write!(s, "\x1b[{};5;{n}m", palette + 8);
                        }
                    } else if let Some(hex) = color.strip_prefix('#')
                        && hex.len() == 6
                        && let Ok(rgb) = u32::from_str_radix(hex, 16)
                    {
                        let _ = write!(
                            s,
                            "\x1b[{};2;{};{};{}m",
                            palette + 8,
                            rgb >> 16,
                            (rgb >> 8) & 255,
                            rgb & 255
                        );
                    } else {
                        let _ = write!(s, "\x1b[{}m", palette + 9);
                    }
                }
                Some(delimiter @ ('<' | '>' | '[')) => {
                    if let Some(previous) = truncation.take() {
                        previous.apply(&mut s);
                    }
                    let mut width = num.unwrap_or(0);
                    let (left, marker) = if delimiter == '[' {
                        while let Some(digit) = it.peek().and_then(|c| c.to_digit(10)) {
                            it.next();
                            width = width.saturating_mul(10).saturating_add(digit as usize);
                        }
                        let left = it.next_if_eq(&'<').is_some();
                        if !left {
                            it.next_if_eq(&'>');
                        }
                        let marker = prompt_delimiter(it, ']');
                        (
                            left,
                            if marker.is_empty() {
                                "<".into()
                            } else {
                                marker
                            },
                        )
                    } else {
                        if minus {
                            let mut layout = Layout::new(self.columns.max(1));
                            layout.prompt(&s);
                            width = self
                                .columns
                                .saturating_sub(layout.col)
                                .saturating_sub(width)
                                .max(1);
                        }
                        (delimiter == '<', prompt_delimiter(it, delimiter))
                    };
                    if width > 0 {
                        truncation = Some(Truncation {
                            start: s.len(),
                            width,
                            left,
                            marker,
                        });
                    }
                }
                Some('(') if depth < 32 => {
                    let mut n = if it.peek().is_some_and(char::is_ascii_digit) {
                        0
                    } else {
                        num.unwrap_or(usize::from(minus))
                    };
                    while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
                        it.next();
                        n = n.saturating_mul(10).saturating_add(d as usize);
                    }
                    let condition = it.next();
                    let delim = it.next();
                    let pass = match condition {
                        Some('?') => usize::try_from(self.status) == Ok(n),
                        Some('#') => self.ids.is_some_and(|(uid, _)| uid as usize == n),
                        Some('g') => self.ids.is_some_and(|(_, gid)| gid as usize == n),
                        Some('!') => self.ids.is_some_and(|(uid, _)| uid == 0),
                        Some('L') => self.level >= n,
                        Some('S') => {
                            u64::try_from(self.elapsed).is_ok_and(|seconds| seconds >= n as u64)
                        }
                        Some('v') => self.psvar.len() >= n,
                        Some('V') => self
                            .psvar
                            .get(n.saturating_sub(1))
                            .is_some_and(|s| !s.is_empty()),
                        Some('e') => self.stack_depth >= n,
                        Some('j') => self.jobs >= n,
                        Some('_') => usize::from(self.continuation) >= n,
                        Some('l') => {
                            let mut layout = Layout::new(usize::MAX);
                            layout.prompt(&s);
                            (if minus {
                                self.columns.saturating_sub(layout.col)
                            } else {
                                layout.col
                            }) >= n
                        }
                        Some(test @ ('t' | 'T' | 'd' | 'D' | 'w')) => {
                            local_calendar(test, self.utc) == Some(n)
                        }
                        Some(test @ ('/' | 'C' | 'c' | '.' | '~')) => {
                            let path = if matches!(test, '/' | 'C') {
                                self.cwd.into()
                            } else {
                                self.directory()
                            };
                            path.split(['/', '\\']).filter(|s| !s.is_empty()).count() >= n
                        }
                        _ => false,
                    };
                    let yes = self.part(it, delim, depth + 1);
                    let no = self.part(it, Some(')'), depth + 1);
                    s.push_str(if pass { &yes } else { &no });
                }
                Some('{' | '}' | 'G' | 'r' | 'R') => {}
                Some(c) => {
                    s.push('%');
                    s.push(c);
                }
                None => s.push('%'),
            }
        }
        if let Some(t) = truncation {
            t.apply(&mut s);
        }
        s
    }
}

struct Truncation {
    start: usize,
    width: usize,
    left: bool,
    marker: String,
}

impl Truncation {
    fn apply(self, prompt: &mut String) {
        let text = &prompt[self.start..];
        let mut cells = vec![];
        let mut columns = 0;
        let mut chars = text.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            let escape = c == '\x1b' && chars.next_if(|(_, c)| *c == '[').is_some();
            if escape {
                for (_, c) in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            let end = chars.peek().map_or(text.len(), |(i, _)| *i);
            let width = if escape { 0 } else { c.width().unwrap_or(0) };
            cells.push((start..end, columns, width, escape));
            columns += width;
        }
        if columns <= self.width {
            return;
        }
        let keep = self
            .width
            .saturating_sub(unicode_width::UnicodeWidthStr::width(self.marker.as_str()));
        let mut result = String::new();
        if self.left {
            result.push_str(&self.marker);
        }
        for (range, col, width, escape) in cells {
            if escape
                || if self.left {
                    col >= columns - keep
                } else {
                    col + width <= keep
                }
            {
                result.push_str(&text[range]);
            }
        }
        if !self.left {
            result.push_str(&self.marker);
        }
        prompt.truncate(self.start);
        prompt.push_str(&result);
    }
}

fn prompt_delimiter(it: &mut Peekable<Chars<'_>>, end: char) -> String {
    let mut text = String::new();
    while let Some(c) = it.next() {
        if c == end {
            break;
        }
        text.push(if c == '\\' { it.next().unwrap_or(c) } else { c });
    }
    text
}

fn local_calendar(field: char, utc: bool) -> Option<usize> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let tm = crate::platform::calendar_time(now.as_secs(), utc)?;
    usize::try_from(match field {
        't' => tm.tm_min,
        'T' => tm.tm_hour,
        'd' => tm.tm_mday,
        'D' => tm.tm_mon,
        _ => tm.tm_wday,
    })
    .ok()
}
#[derive(Default)]
struct Frame {
    rows: Vec<String>,
    cursor: (usize, usize),
    width: usize,
    right_prompt_row: Option<usize>,
}
// Split a rendered row at glyph and complete SGR boundaries. A row with
// cursor-moving control sequences needs a full repaint after the edit.
fn styled_spans(mut row: &str) -> Option<Vec<(&str, usize)>> {
    let mut spans = Vec::new();
    while !row.is_empty() {
        let (length, width) = if let Some(csi) = row.strip_prefix("\x1b[") {
            let n = csi.find(|c: char| ('@'..='~').contains(&c))? + 3;
            if !row[..n].ends_with('m') {
                return None;
            }
            (n, 0)
        } else {
            let ch = row.chars().next()?;
            let width = ch.width()?;
            if width == 0 {
                return None;
            }
            (ch.len_utf8(), width)
        };
        spans.push((&row[..length], width));
        row = &row[length..];
    }
    Some(spans)
}

// A stationary suffix keeps its old cells if the changed spans leave the
// same attributes in force. Replay just its final styling for the next row.
fn styled_suffix(prefix: &str, old: &str, new: &str) -> Option<(usize, usize, String)> {
    fn apply(state: &mut String, spans: &[(&str, usize)]) {
        for &(s, width) in spans {
            if matches!(s, "\x1b[m" | "\x1b[0m") {
                state.clear();
            } else if width == 0 {
                state.push_str(s);
            }
        }
    }

    let old = styled_spans(old)?;
    let new = styled_spans(new)?;
    let count = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if count == 0 {
        return None;
    }
    let (before, mut suffix) = new.split_at(new.len() - count);
    // Keep inherited terminal attributes distinct from an explicit reset.
    let mut prior = String::from("inherited");
    apply(&mut prior, &styled_spans(prefix)?);
    let mut next = prior.clone();
    apply(&mut prior, &old[..old.len() - count]);
    apply(&mut next, before);
    if prior != next {
        let reset = suffix
            .iter()
            .position(|(s, _)| matches!(*s, "\x1b[m" | "\x1b[0m"))?;
        apply(&mut next, &suffix[..reset]);
        suffix = &suffix[reset..];
    }
    let mut final_state = next.clone();
    apply(&mut final_state, suffix);
    let mut trailing = String::new();
    if final_state != next {
        for &(s, width) in suffix {
            if matches!(s, "\x1b[m" | "\x1b[0m") {
                trailing.clear();
            }
            if width == 0 {
                trailing.push_str(s);
            }
        }
    }
    Some((
        suffix.iter().map(|(s, _)| s.len()).sum(),
        suffix.iter().map(|(_, w)| w).sum(),
        trailing,
    ))
}

struct Layout {
    rows: Vec<String>,
    col: usize,
    width: usize,
}
impl Layout {
    fn new(width: usize) -> Self {
        Self {
            rows: vec![String::new()],
            col: 0,
            width,
        }
    }
    fn newline(&mut self) {
        self.rows.push(String::new());
        self.col = 0;
    }
    fn glyph(&mut self, c: char) {
        if c == '\n' {
            self.newline();
            return;
        }
        if c == '\t' {
            for _ in 0..(8 - self.col % 8) {
                self.glyph(' ');
            }
            return;
        }
        if c.is_control() {
            self.glyph('^');
            self.glyph(if c == '\x7f' {
                '?'
            } else {
                ((c as u32 & 31) as u8 + 64) as char
            });
            return;
        }
        let width = c.width().unwrap_or(0);
        if width > 0 && self.col > 0 && self.col + width > self.width {
            self.newline();
        }
        self.rows.last_mut().unwrap().push(c);
        self.col += width;
    }
    fn prompt(&mut self, s: &str) {
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\x1b' && it.next_if_eq(&'[').is_some() {
                let row = self.rows.last_mut().unwrap();
                row.push_str("\x1b[");
                for k in it.by_ref() {
                    row.push(k);
                    if ('@'..='~').contains(&k) {
                        break;
                    }
                }
            } else {
                self.glyph(c);
            }
        }
    }
    fn pos(&self) -> (usize, usize) {
        if self.col >= self.width {
            (self.rows.len(), 0)
        } else {
            (self.rows.len() - 1, self.col)
        }
    }
}
#[derive(Clone)]
pub(super) struct Region {
    predisplay: bool,
    pub(super) start: isize,
    pub(super) end: isize,
    rest: Vec<u8>,
    sgr: Option<String>,
}
impl Region {
    pub(super) fn parse(raw: &[u8]) -> Self {
        let predisplay = raw.starts_with(b"P");
        let mut rest = &raw[usize::from(predisplay)..];
        let start = region_offset(&mut rest);
        let end = region_offset(&mut rest);
        Self {
            predisplay,
            start,
            end,
            rest: rest.to_vec(),
            sgr: highlight_sgr(rest),
        }
    }

    pub(super) fn parameter(&self) -> Vec<u8> {
        let flag = if self.predisplay { "P" } else { "" };
        let mut spec = format!("{flag}{} {}", self.start, self.end).into_bytes();
        spec.extend_from_slice(&self.rest);
        spec
    }
}

// set_region_highlight accepts signed decimal offsets separated by blanks.
// Leave the suffix (including its whitespace and memo word) intact for read-back.
fn region_offset(rest: &mut &[u8]) -> isize {
    let first = rest
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(rest.len());
    let number = &rest[first..];
    let sign = usize::from(matches!(number.first(), Some(b'+' | b'-')));
    let digits = number[sign..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 {
        return -1;
    }
    let (offset, tail) = number.split_at(sign + digits);
    *rest = tail;
    std::str::from_utf8(offset).unwrap().parse().unwrap_or(-1)
}

fn highlight_sgr(raw: &[u8]) -> Option<String> {
    // Decode only the style word. A following memo may contain arbitrary bytes.
    let style = raw
        .split(u8::is_ascii_whitespace)
        .find(|word| !word.is_empty())?;
    let style = std::str::from_utf8(style).ok()?;
    let mut codes = vec![];
    for attr in style.split(',').filter(|a| !a.is_empty()) {
        let code = match attr {
            "none" => "0".into(),
            "bold" => "1".into(),
            "faint" => "2".into(),
            "italic" => "3".into(),
            "underline" => "4".into(),
            "standout" | "reverse" => "7".into(),
            _ => {
                let (kind, color) = attr.split_once('=')?;
                let (base, ext) = match kind {
                    "fg" => (30, 38),
                    "bg" => (40, 48),
                    "memo" => continue,
                    _ => return None,
                };
                if let Some(idx) = [
                    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
                ]
                .iter()
                .position(|n| *n == color)
                {
                    (idx + base).to_string()
                } else if let Some(hex) = color.strip_prefix('#') {
                    if hex.len() != 6 {
                        return None;
                    }
                    let rgb = u32::from_str_radix(hex, 16).ok()?;
                    format!("{ext};2;{};{};{}", rgb >> 16, (rgb >> 8) & 255, rgb & 255)
                } else {
                    format!("{ext};5;{}", color.parse::<u8>().ok()?)
                }
            }
        };
        codes.push(code);
    }
    Some(format!("\x1b[{}m", codes.join(";")))
}
impl Frame {
    fn build(
        left: &str,
        right: &str,
        buf: &[char],
        cursor: usize,
        status: &str,
        (width, height): (usize, usize),
        regions: &[Region],
    ) -> Self {
        let width = width.max(1);
        let mut grid = Layout::new(width);
        grid.prompt(left);
        let mut pos = grid.pos();
        let prompt_row = pos.0;
        // A colored prompt may leave attributes active. After a highlighted
        // glyph the explicit reset makes a following "none" region redundant.
        let mut default_attributes = !left.contains('\x1b');
        for (i, c) in buf.iter().enumerate() {
            if i == cursor {
                pos = grid.pos();
            }
            // P offsets include PREDISPLAY. Its length is currently zero in zeta.
            let highlighted = regions
                .iter()
                .rev()
                .filter(|r| (r.start..r.end).contains(&(i as isize)))
                .find_map(|r| r.sgr.as_deref());
            let row = grid.rows.len() - 1;
            let offset = grid.rows[row].len();
            grid.glyph(*c);
            if let Some(sgr) = highlighted
                && !(default_attributes && matches!(sgr, "\x1b[0m" | "\x1b[m"))
            {
                for (j, line) in grid.rows[row..].iter_mut().enumerate() {
                    let begin = if j == 0 { offset } else { 0 };
                    if line.len() > begin {
                        line.insert_str(begin, sgr);
                        line.push_str("\x1b[0m");
                        default_attributes = true;
                    }
                }
            }
        }
        if cursor >= buf.len() {
            pos = grid.pos();
        }
        while grid.rows.len() <= pos.0 {
            grid.newline();
        }
        if !status.is_empty() {
            grid.newline();
            grid.prompt(status);
        }
        let top = pos.0.saturating_add(1).saturating_sub(height.max(1));
        Self {
            width,
            right_prompt_row: if right.is_empty() || right.contains('\t') {
                None
            } else {
                prompt_row.checked_sub(top)
            },
            rows: grid
                .rows
                .into_iter()
                .skip(top)
                .take(height.max(1))
                .collect(),
            cursor: (pos.0 - top, pos.1),
        }
    }

    fn with_right_prompt(mut self, right: &str, indent: usize) -> Self {
        if let Some(row) = self.right_prompt_row {
            let mut r = Layout::new(self.width);
            r.prompt(right);
            let mut occupied = Layout::new(self.width);
            occupied.prompt(&self.rows[row]);
            let start = self.width.saturating_sub(indent).saturating_sub(r.col);
            if r.rows.len() == 1 && occupied.col < start {
                self.rows[row].extend(std::iter::repeat_n(' ', start - occupied.col));
                self.rows[row].push_str(&r.rows[0]);
            }
        }
        self
    }
}

#[derive(Default)]
pub(super) struct Display {
    last: Frame,
    pub(super) at: (usize, usize),
    pub(super) rprompt_indent: Option<usize>,
    invalidated: bool,
}
impl Display {
    fn go(&mut self, out: &mut String, (row, col): (usize, usize)) {
        let (r, c) = self.at;
        if r != row {
            let _ = write!(
                out,
                "\x1b[{}{}",
                r.abs_diff(row),
                if r > row { 'A' } else { 'B' }
            );
        }
        if c != col || r != row {
            out.push('\r');
            if col > 0 {
                let _ = write!(out, "\x1b[{col}C");
            }
        }
        self.at = (row, col);
    }
    pub fn draw(
        &mut self,
        term: &mut dyn Terminal,
        (left, right): (&str, &str),
        buf: &[char],
        cursor: usize,
        status: &str,
        regions: &[Region],
    ) -> io::Result<()> {
        let next = Frame::build(left, right, buf, cursor, status, term.size()?, regions);
        let mut out = String::new();
        let next = next.with_right_prompt(right, self.rprompt_indent.unwrap_or(1));
        let same_width = !std::mem::take(&mut self.invalidated) && self.last.width == next.width;
        for i in 0..self.last.rows.len().max(next.rows.len()) {
            let new = next.rows.get(i);
            if same_width && self.last.rows.get(i) == new {
                continue;
            }
            let line = new.map_or("", String::as_str);
            if i > 0 && i >= self.last.rows.len() {
                self.go(&mut out, (i - 1, 0));
                out.push_str("\r\n");
                self.at = (i, 0);
            }
            // Reuse unchanged cells on the current physical row.
            let mut prefix = 0;
            let mut col = 0;
            let old_width = self.last.rows.get(i).map_or(0, |row| {
                let mut layout = Layout::new(self.last.width.max(1));
                layout.prompt(row);
                layout.col
            });
            let mut metrics = Layout::new(next.width);
            metrics.prompt(line);
            let mut end = line.len();
            let mut end_col = metrics.col;
            let mut attributes = String::new();
            let mut final_attributes = String::new();
            if same_width
                && let Some(old) = self.last.rows.get(i)
                && (line.contains('\x1b') || old.contains('\x1b'))
            {
                // Advance only over whole, identical SGR sequences. Restart the
                // current attributes at the edit point before writing new text.
                while prefix < line.len() && prefix < old.len() {
                    let text = &line[prefix..];
                    if let Some(csi) = text.strip_prefix("\x1b[") {
                        let Some(n) = csi.find(|c: char| ('@'..='~').contains(&c)).map(|n| n + 3)
                        else {
                            break;
                        };
                        let seq = &text[..n];
                        if !seq.ends_with('m') || !old[prefix..].starts_with(seq) {
                            break;
                        }
                        if matches!(seq, "\x1b[m" | "\x1b[0m") {
                            attributes.clear();
                        } else {
                            attributes.push_str(seq);
                        }
                        prefix += n;
                    } else {
                        let c = text.chars().next().unwrap();
                        if c.is_control() || !old[prefix..].starts_with(c) {
                            break;
                        }
                        col += c.width().unwrap_or(0);
                        prefix += c.len_utf8();
                    }
                }
                attributes.insert_str(0, "\x1b[0m");
                if old_width == end_col
                    && let Some((bytes, cols, trailing)) =
                        styled_suffix(&line[..prefix], &old[prefix..], &line[prefix..])
                {
                    end -= bytes;
                    end_col -= cols;
                    final_attributes = trailing;
                }
            }
            if same_width
                && !line.contains('\x1b')
                && let Some(old) = self.last.rows.get(i)
                && !old.contains('\x1b')
            {
                for (a, b) in old.chars().zip(line.chars()) {
                    if a != b {
                        break;
                    }
                    prefix += a.len_utf8();
                    col += a.width().unwrap_or(0);
                }
                // A suffix at the same cell offset includes a stationary right prompt.
                if old_width == end_col {
                    for (a, b) in old[prefix..]
                        .chars()
                        .rev()
                        .zip(line[prefix..].chars().rev())
                    {
                        if a != b || a.width() == Some(0) {
                            break;
                        }
                        end -= a.len_utf8();
                        end_col -= a.width().unwrap_or(0);
                    }
                }
            }
            self.go(&mut out, (i, col));
            out.push_str(&attributes);
            out.push_str(&line[prefix..end]);
            out.push_str(&final_attributes);
            self.at = (i, end_col);
            if old_width > metrics.col && metrics.col < next.width {
                out.push_str("\x1b[K");
            }
            // The last column wraps or sticks. CR returns to column 0 of this
            // row before the next relative move, as zsh does for indent 0.
            if end_col >= next.width {
                out.push('\r');
                self.at = (i, 0);
            }
        }
        self.go(&mut out, next.cursor);
        self.last = next;
        if !out.is_empty() {
            key_span!("write", b"");
            term.write(out.as_bytes())?;
        }
        Ok(())
    }
    pub fn with_indent(indent: usize) -> Self {
        Self {
            rprompt_indent: Some(indent),
            ..Self::default()
        }
    }
    pub fn invalidate(&mut self) {
        // Preserve cursor and row extents so a shorter prompt erases stale cells.
        self.invalidated = true;
    }
    pub fn finish(&mut self, term: &mut dyn Terminal) -> io::Result<()> {
        let mut out = String::new();
        self.go(&mut out, (self.last.rows.len().saturating_sub(1), 0));
        out.push_str("\r\n");
        term.write(out.as_bytes())
    }
}

#[cfg(test)]
#[test]
fn region_offsets_are_decimal_and_the_style_suffix_round_trips_as_bytes() {
    // zle_refresh.c set_region_highlight, lines 526-553.
    let region = Region::parse(b"P \t+01  3\t fg=red   memo=\xff ");
    assert_eq!(region.parameter(), b"P1 3\t fg=red   memo=\xff ");
    assert_eq!(region.sgr.as_deref(), Some("\x1b[31m"));

    let missing = Region::parse(b" 2\tbold");
    assert_eq!((missing.start, missing.end), (2, -1));
    assert_eq!(missing.parameter(), b"2 -1\tbold");
    let empty = Region::parse(b"P");
    assert_eq!(empty.parameter(), b"P-1 -1");
}

#[cfg(test)]
#[test]
fn default_highlight_preserves_cells_and_resets_an_active_prompt() {
    let plain = |left, regions: &[Region]| {
        Frame::build(left, "", &['a', 'b'], 2, "", (20, 2), regions).rows
    };
    let red = || Region::parse(b"0 1 fg=red");
    let none = || Region::parse(b"1 2 none");
    assert_eq!(plain("", &[red(), none()]), plain("", &[red()]));
    assert_ne!(plain("\x1b[31m", &[none()]), plain("\x1b[31m", &[]));
}

#[cfg(test)]
#[test]
fn repainting_one_suggested_letter_leaves_the_styled_tail_in_place() {
    let gray = "\x1b[38;5;8m";
    let reset = "\x1b[0m";
    let tail = format!("{gray}t{reset}{gray}o{reset}");
    let old = format!("{gray}s{reset}{tail}");
    let new = format!("s{tail}");
    assert_eq!(
        styled_suffix(reset, &old, &new),
        Some((tail.len(), 2, String::new()))
    );
    assert_eq!(styled_suffix("\x1b[4m", &old, &new).unwrap().1, 1);
}
