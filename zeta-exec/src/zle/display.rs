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
                Some('N') => s.push_str(self.script),
                Some('x') => s.push_str(self.source),
                Some('i') => {
                    let _ = write!(s, "{}", self.line);
                }
                Some('v') => {
                    if let Some(value) = self.psvar.get(num.unwrap_or(1).saturating_sub(1)) {
                        s.push_str(&String::from_utf8_lossy(value));
                    }
                }
                Some(kind @ ('~' | '/' | 'd')) => {
                    let path = if kind == '~' {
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
                Some('m') => s.push_str(self.host.split('.').next().unwrap_or("")),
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
                Some('F') => {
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
                        let _ = write!(s, "\x1b[{}m", 30 + n);
                    } else if let Ok(n) = color.parse::<u8>() {
                        let _ = write!(s, "\x1b[38;5;{n}m");
                    } else if let Some(hex) = color.strip_prefix('#')
                        && hex.len() == 6
                        && let Ok(rgb) = u32::from_str_radix(hex, 16)
                    {
                        let _ = write!(
                            s,
                            "\x1b[38;2;{};{};{}m",
                            rgb >> 16,
                            (rgb >> 8) & 255,
                            rgb & 255
                        );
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
                        Some('e') => n == 0,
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
                            local_calendar(test) == Some(n)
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
                Some('{' | '}') => {}
                Some(c) => {
                    s.push('%');
                    s.push(c);
                }
                None => s.push('%'),
            }
        }
        s
    }
}

#[allow(unsafe_code)]
fn local_calendar(field: char) -> Option<usize> {
    let mut tm = std::mem::MaybeUninit::uninit();
    // Both reentrant conversions initialize tm on success.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        #[cfg(windows)]
        let ok = libc::localtime_s(tm.as_mut_ptr(), &now) == 0;
        #[cfg(unix)]
        let ok = !libc::localtime_r(&now, tm.as_mut_ptr()).is_null();
        if !ok {
            return None;
        }
        tm.assume_init()
    };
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
struct Region {
    range: std::ops::Range<usize>,
    sgr: String,
}
impl Region {
    fn parse(raw: &[u8]) -> Option<Self> {
        let mut words = std::str::from_utf8(raw).ok()?.split_ascii_whitespace();
        let start = words.next()?.parse().ok()?;
        let end = words.next()?.parse().ok()?;
        let mut codes = vec![];
        for attr in words.next()?.split(',').filter(|a| !a.is_empty()) {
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
        Some(Self {
            range: start..end,
            sgr: format!("\x1b[{}m", codes.join(";")),
        })
    }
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
        for (i, c) in buf.iter().enumerate() {
            if i == cursor {
                pos = grid.pos();
            }
            let highlighted = regions.iter().rev().find(|r| r.range.contains(&i));
            let row = grid.rows.len() - 1;
            let offset = grid.rows[row].len();
            grid.glyph(*c);
            if let Some(region) = highlighted {
                for (j, line) in grid.rows[row..].iter_mut().enumerate() {
                    let begin = if j == 0 { offset } else { 0 };
                    if line.len() > begin {
                        line.insert_str(begin, &region.sgr);
                        line.push_str("\x1b[0m");
                    }
                }
            }
        }
        if cursor >= buf.len() {
            pos = grid.pos();
        }
        if !right.is_empty() && !right.contains('\t') {
            let mut r = Layout::new(width);
            r.prompt(right);
            let mut first = Layout::new(width);
            first.prompt(&grid.rows[0]);
            if r.rows.len() == 1 && first.col + r.col + 1 < width {
                grid.rows[0].extend(std::iter::repeat_n(' ', width - 1 - first.col - r.col));
                grid.rows[0].push_str(&r.rows[0]);
            }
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
            rows: grid
                .rows
                .into_iter()
                .skip(top)
                .take(height.max(1))
                .collect(),
            cursor: (pos.0 - top, pos.1),
        }
    }
}

#[derive(Default)]
pub(super) struct Display {
    last: Frame,
    regions: Vec<Region>,
    pub(super) at: (usize, usize),
}
impl Display {
    pub fn set_regions(&mut self, regions: &[Vec<u8>]) {
        self.regions = regions
            .iter()
            .filter_map(|raw| Region::parse(raw))
            .collect();
    }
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
        term: &mut impl Terminal,
        left: &str,
        right: &str,
        buf: &[char],
        cursor: usize,
        status: &str,
    ) -> io::Result<()> {
        let next = Frame::build(
            left,
            right,
            buf,
            cursor,
            status,
            term.size()?,
            &self.regions,
        );
        let mut out = String::new();
        for i in 0..self.last.rows.len().max(next.rows.len()) {
            let new = next.rows.get(i);
            if self.last.rows.get(i) == new && self.last.width == next.width {
                continue;
            }
            let line = new.map_or("", String::as_str);
            if i > 0 && i >= self.last.rows.len() {
                self.go(&mut out, (i - 1, 0));
                out.push_str("\r\n");
                self.at = (i, 0);
            }
            // Common plain-text prefixes need no repaint. Replay prompt attributes
            // from the start when a row contains control sequences.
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
            if self.last.width == next.width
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
            out.push_str(&line[prefix..end]);
            self.at = (i, end_col);
            if old_width > metrics.col && metrics.col < next.width {
                out.push_str("\x1b[K");
            }
        }
        self.go(&mut out, next.cursor);
        self.last = next;
        if !out.is_empty() {
            term.write(out.as_bytes())?;
        }
        Ok(())
    }
    pub fn finish(&mut self, term: &mut impl Terminal) -> io::Result<()> {
        let mut out = String::new();
        self.go(&mut out, (self.last.rows.len().saturating_sub(1), 0));
        out.push_str("\r\n");
        term.write(out.as_bytes())
    }
}
