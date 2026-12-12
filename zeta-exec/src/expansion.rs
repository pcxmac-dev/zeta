// Follows zsh Src/subst.c (prefork, paramsubst and command substitution).
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const CAPTURE_LIMIT: u64 = 64 << 20;

// An exec redirection or a background child may keep a duplicate of stdout.
// Once evaluation ends, drain pending bytes without waiting for that alias.
struct Capture {
    done: Arc<AtomicBool>,
    reader: Option<thread::JoinHandle<io::Result<Vec<u8>>>>,
}
impl Capture {
    fn start(fds: &mut Descriptors, limit: u64) -> io::Result<Self> {
        let (mut input, output) = platform::pipe()?;
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        let reader = thread::Builder::new()
            .name("zeta-capture".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let mut buf = [0; 8192];
                loop {
                    let closing = finished.load(Ordering::Acquire);
                    let wait = if closing {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(10)
                    };
                    match platform::ready(&input, wait) {
                        Ok(false) if closing => break,
                        Ok(false) => continue,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        result => {
                            result?;
                        }
                    }
                    let n = match input.read(&mut buf) {
                        Ok(0) => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        result => result?,
                    };
                    if bytes.len() as u64 + n as u64 > limit {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "substitution output too large",
                        ));
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
                Ok(bytes)
            })?;
        fds.insert(1, Some(Arc::new(output)));
        Ok(Self {
            done,
            reader: Some(reader),
        })
    }
    fn finish(mut self) -> io::Result<Vec<u8>> {
        self.done.store(true, Ordering::Release);
        self.reader
            .take()
            .unwrap()
            .join()
            .expect("capture reader panicked")
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
    }
}

#[cfg(test)]
#[test]
fn substitution_capture_drains_a_pipe_with_a_live_duplicate_and_rejects_excess() {
    let mut fds = Descriptors::new();
    let capture = Capture::start(&mut fds, CAPTURE_LIMIT).unwrap();
    let payload = vec![b'X'; 128 << 10];
    platform::file(&fds, 1)
        .unwrap()
        .write_all(&payload)
        .unwrap();
    assert_eq!(capture.finish().unwrap(), payload);
    let capture = Capture::start(&mut fds, 4).unwrap();
    platform::file(&fds, 1)
        .unwrap()
        .write_all(b"abcde")
        .unwrap();
    assert_eq!(
        capture.finish().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(unix)]
impl Runtime {
    pub(super) fn substitution_pipe_path(
        &mut self,
        read: &std::fs::File,
        fds: &Descriptors,
    ) -> Result<Vec<u8>> {
        use std::os::fd::AsRawFd;
        let file = platform::substitution_fd(read, fds)?;
        let path = format!("/dev/fd/{}", file.as_raw_fd()).into_bytes();
        self.substitution_pipes.push(Arc::new(file));
        Ok(path)
    }

    pub(super) fn inherit_substitution_pipes(&self, fds: &mut Descriptors) -> Result<()> {
        use std::os::fd::AsRawFd;
        for file in &self.substitution_pipes {
            let fd = file.as_raw_fd();
            if fds.contains_key(&fd) {
                return Err(Fault::error(format!(
                    "descriptor {fd} is in use by process substitution"
                )));
            }
            fds.insert(fd, Some(file.clone()));
        }
        Ok(())
    }
}

fn flag_arg(it: &mut std::str::CharIndices<'_>, open: char) -> Result<String> {
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        c => c,
    };
    let mut value = String::new();
    for (_, c) in it {
        if c == close {
            return Ok(value);
        }
        value.push(c);
    }
    Err(Fault::error("error in flags"))
}

struct Padding {
    width: usize,
    repeat: Vec<Vec<u8>>,
    once: Vec<Vec<u8>>,
}

fn padding_chars(bytes: &[u8], multibyte: bool) -> Vec<Vec<u8>> {
    if !multibyte {
        return bytes.iter().map(|&b| vec![b]).collect();
    }
    let mut chars = Vec::new();
    let mut chunks = bytes.utf8_chunks().peekable();
    while let Some(chunk) = chunks.next() {
        chars.extend(chunk.valid().chars().map(|c| c.to_string().into_bytes()));
        let invalid = chunk.invalid();
        // mb_metastrlenend counts a trailing incomplete character once.
        if !invalid.is_empty()
            && chunks.peek().is_none()
            && std::str::from_utf8(invalid).is_err_and(|e| e.error_len().is_none())
        {
            chars.push(invalid.to_vec());
        } else {
            chars.extend(invalid.iter().map(|&b| vec![b]));
        }
    }
    chars
}

fn character_width(unit: &[u8], m: usize, measuring: bool) -> usize {
    if m == 0 || measuring && unit.is_ascii() {
        return 1;
    }
    let Some(c) = std::str::from_utf8(unit)
        .ok()
        .and_then(|s| s.chars().next())
    else {
        return usize::from(measuring);
    };
    let width = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    if m == 1 {
        width
    } else {
        usize::from(width > 0)
    }
}

fn measured_width(units: &[Vec<u8>], m: usize) -> usize {
    if m == 0 {
        units.len()
    } else {
        units
            .iter()
            .map(|unit| character_width(unit, m, true))
            .sum()
    }
}

// Padding consumes whole characters, including the one that crosses the
// requested column. Left clipping consumes the discarded prefix first.
fn padding_end(units: &[Vec<u8>], mut columns: usize, m: usize) -> usize {
    if m == 0 {
        return columns.min(units.len());
    }
    units
        .iter()
        .take_while(|unit| {
            if columns == 0 {
                return false;
            }
            columns = columns.saturating_sub(character_width(unit, m, false));
            true
        })
        .count()
}

impl Padding {
    fn append(
        &self,
        out: &mut Vec<u8>,
        text: &[Vec<u8>],
        text_width: usize,
        left: bool,
        m: usize,
    ) -> Result<()> {
        let gap = self.width.saturating_sub(text_width);
        if gap == 0 {
            let start = if left {
                padding_end(text, text_width - self.width, m)
            } else {
                0
            };
            let kept = padding_end(&text[start..], self.width, m);
            out.extend(text[start..start + kept].iter().flatten());
            return Ok(());
        }
        let once_width = measured_width(&self.once, m);
        let repeat = gap.saturating_sub(once_width);
        let once = if gap > once_width {
            &self.once[..]
        } else if left {
            &self.once[padding_end(&self.once, once_width - gap, m)..]
        } else {
            &self.once[..padding_end(&self.once, gap, m)]
        };
        if !left {
            out.extend(text.iter().flatten());
            out.extend(once.iter().flatten());
        }
        let size = measured_width(&self.repeat, m);
        if repeat > 0 && size > 0 {
            let rem = repeat % size;
            let block = if left {
                &self.repeat[..padding_end(&self.repeat, size, m)]
            } else {
                &self.repeat
            };
            let block = block.concat();
            let bytes = (repeat / size)
                .checked_mul(block.len())
                .ok_or_else(|| Fault::error("padding too large"))?;
            out.try_reserve(bytes)
                .map_err(|_| Fault::error("padding too large"))?;
            if left && rem > 0 {
                let start = padding_end(&self.repeat, size - rem, m);
                out.extend(self.repeat[start..].iter().flatten());
            }
            for _ in 0..repeat / size {
                out.extend_from_slice(&block);
            }
            if !left {
                out.extend(
                    self.repeat[..padding_end(&self.repeat, rem, m)]
                        .iter()
                        .flatten(),
                );
            }
        }
        if left {
            out.extend(once.iter().flatten());
            out.extend(text.iter().flatten());
        }
        Ok(())
    }
}

pub fn balanced(s: &str, open: char, close: char) -> Result<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut iter = s.char_indices();
    while let Some((i, c)) = iter.next() {
        if c == '\\' && quote != Some('\'') {
            iter.next();
            continue;
        }
        if quote == Some(c) {
            quote = None;
            continue;
        }
        if quote.is_some() {
            continue;
        }
        if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
            continue;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Ok(i + c.len_utf8());
            }
        }
    }
    Err(Fault::error("bad substitution"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode<'a> {
    Argument,
    Prompt,
    HereDoc,
    Scalar,
    ModifierReplacement(&'a [u8]),
    ParameterOperand,
    SplitOperand,
    GlobAssignment,
    Arithmetic,
    Pattern,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternUse {
    Word,
    Subscript,
    Replacement,
}

const FIELD_BYTES: usize = 16 * 1024 * 1024;
const FIELD_COUNT: usize = 100_000;

#[derive(Clone, Default)]
pub(super) struct Field {
    pub(super) bytes: Vec<u8>,
    syntax: Vec<usize>,
    keep: bool,
}
impl Field {
    fn size(&self) -> usize {
        self.bytes
            .len()
            .saturating_add(size_of_val(self.syntax.as_slice()))
    }
    fn total_size(fields: &[Self]) -> usize {
        fields.iter().map(Self::size).fold(0, usize::saturating_add)
    }
    pub(super) fn literal(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            syntax: vec![],
            keep: true,
        }
    }
    fn part(&self, range: std::ops::Range<usize>) -> Self {
        let syntax = self
            .syntax
            .iter()
            .copied()
            .filter(|i| range.contains(i))
            .map(|i| i - range.start)
            .collect();
        Self {
            bytes: self.bytes[range].to_vec(),
            syntax,
            keep: true,
        }
    }
    fn append(&mut self, other: &Field) {
        self.syntax
            .extend(other.syntax.iter().map(|i| self.bytes.len() + i));
        self.bytes.extend(&other.bytes);
    }
    fn alternatives(
        &self,
        ccl: bool,
        multibyte: bool,
    ) -> Result<Option<(usize, usize, Vec<Field>)>> {
        // Prefer the outermost choice. A comma in a nested pair belongs to that pair.
        for (index, &open) in self
            .syntax
            .iter()
            .enumerate()
            .filter(|(_, i)| self.bytes[**i] == b'{')
        {
            let mut depth = 0;
            let mut commas = vec![];
            for &at in &self.syntax[index + 1..] {
                match self.bytes[at] {
                    b'{' => depth += 1,
                    b'}' if depth > 0 => depth -= 1,
                    b',' if depth == 0 => commas.push(at),
                    b'}' => {
                        if !commas.is_empty() {
                            let mut start = open + 1;
                            let values = commas
                                .into_iter()
                                .chain([at])
                                .map(|end| {
                                    let v = self.part(start..end);
                                    start = end + 1;
                                    v
                                })
                                .collect();
                            return Ok(Some((open, at, values)));
                        }
                        if let Ok(s) = std::str::from_utf8(&self.bytes[open + 1..at])
                            && let Some((a, b)) = s.split_once("..")
                        {
                            let dot = open + 1 + a.len();
                            if self.syntax.binary_search(&dot).is_err()
                                || self.syntax.binary_search(&(dot + 1)).is_err()
                            {
                                break;
                            }
                            let (end, step) = b.split_once("..").unwrap_or((b, "1"));
                            let step_at = dot + 2 + end.len();
                            if (end.len() == b.len()
                                || [step_at, step_at + 1]
                                    .iter()
                                    .all(|i| self.syntax.binary_search(i).is_ok()))
                                && let Some(values) = numeric_range(a, end, step)?
                            {
                                return Ok(Some((open, at, values)));
                            }
                            if let (Ok(lo), Ok(hi)) = (a.parse::<char>(), b.parse::<char>()) {
                                if (lo as u32).abs_diff(hi as u32) > 100_000 {
                                    return Err(Fault::error("brace expansion too large"));
                                }
                                let mut values: Vec<_> = (lo.min(hi)..=lo.max(hi))
                                    .map(|c| Field {
                                        bytes: c.encode_utf8(&mut [0; 4]).as_bytes().into(),
                                        keep: true,
                                        syntax: vec![],
                                    })
                                    .collect();
                                if lo > hi {
                                    values.reverse();
                                }
                                return Ok(Some((open, at, values)));
                            }
                        }
                        let bytes = &self.bytes[open + 1..at];
                        if !multibyte
                            && let [a, b'.', b'.', b] = *bytes
                            && [open + 2, open + 3]
                                .iter()
                                .all(|i| self.syntax.binary_search(i).is_ok())
                        {
                            let mut values: Vec<_> = (a.min(b)..=a.max(b))
                                .map(|v| Field::literal(visible_byte(v)))
                                .collect();
                            if a > b {
                                values.reverse();
                            }
                            return Ok(Some((open, at, values)));
                        }
                        if ccl && !bytes.is_empty() {
                            let mut chars = std::collections::BTreeSet::new();
                            let mut previous = None;
                            for (i, &b) in bytes.iter().enumerate() {
                                if b == b'-'
                                    && self.syntax.binary_search(&(open + 1 + i)).is_ok()
                                    && let (Some(start), Some(&end)) = (previous, bytes.get(i + 1))
                                    && start <= end
                                {
                                    chars.extend(start..end);
                                    previous = None;
                                } else {
                                    chars.insert(b);
                                    previous = Some(b);
                                }
                            }
                            return Ok(Some((
                                open,
                                at,
                                chars.into_iter().map(|b| Field::literal(vec![b])).collect(),
                            )));
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        Ok(None)
    }
    fn pattern(&self, filename: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut group_depth = 0usize;
        for (i, &b) in self.bytes.iter().enumerate() {
            let active = self.syntax.binary_search(&i).is_ok();
            if cfg!(windows) && filename {
                // Parenthesized filename patterns match within one component.
                // A literal backslash in a branch cannot delimit a directory.
                match b {
                    b'(' if active => group_depth += 1,
                    b')' if active => group_depth = group_depth.saturating_sub(1),
                    b'\\' if group_depth == 0 && !active => {
                        out.push(b'/');
                        continue;
                    }
                    _ => {}
                }
            }
            if cfg!(windows)
                && filename
                && i == 1
                && b == b':'
                && self.bytes[0].is_ascii_alphabetic()
            {
                out.push(b);
                continue;
            }
            if pattern::META.contains(&b) && !active {
                out.push(b'\\');
            }
            out.push(b);
        }
        out
    }
    pub(super) fn assignment_pattern(&self, extended: bool) -> bool {
        self.bytes != b"[" && glob::magic(&self.pattern(true), extended)
    }
    pub(super) fn filenames(
        self,
        sh: &mut Shell<'_>,
        fds: &Descriptors,
        enabled: bool,
        group: &mut glob::Group,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<()> {
        if enabled
            && self
                .syntax
                .iter()
                .any(|&i| b"*?[(^~#<".contains(&self.bytes[i]))
            && self.bytes != b"["
        {
            let source = self.pattern(true);
            sh.generate(self.bytes, source, group, out, fds)
        } else {
            out.push(self.bytes);
            Ok(())
        }
    }
    fn expand(self, sh: &mut Shell<'_>, out: &mut Vec<Field>, used: &mut usize) -> Result<()> {
        if self.syntax.is_empty() {
            if self.keep || !self.bytes.is_empty() {
                out.push(self);
            }
            return Ok(());
        }
        let mut pending = vec![self];
        while let Some(mut field) = pending.pop() {
            if let Some((open, close, values)) = field.alternatives(
                sh.options.contains("braceccl"),
                sh.options.contains("multibyte"),
            )? {
                if pending.len() + out.len() + values.len() > FIELD_COUNT {
                    return Err(Fault::error("brace expansion too large"));
                }
                let before = field.part(0..open);
                let after = field.part(close + 1..field.bytes.len());
                // Replace this pending field with the complete batch before
                // cloning. Finished fields remain charged across alternatives.
                *used = used
                    .saturating_sub(field.size())
                    .saturating_add(Self::total_size(&values))
                    .saturating_add(
                        before
                            .size()
                            .saturating_add(after.size())
                            .saturating_mul(values.len()),
                    );
                if *used > FIELD_BYTES {
                    return Err(Fault::error("brace expansion too large"));
                }
                for value in values.into_iter().rev() {
                    let mut f = before.clone();
                    f.append(&value);
                    f.append(&after);
                    pending.push(f);
                }
            } else if field.keep || !field.bytes.is_empty() {
                let bytes = &mut field.bytes;
                if bytes.starts_with(b"=")
                    && bytes.len() > 1
                    && field.syntax.first() == Some(&0)
                    && sh.options.contains("equals")
                {
                    let end = field
                        .syntax
                        .iter()
                        .copied()
                        .find(|&i| bytes[i] == b'(')
                        .unwrap_or(bytes.len());
                    if end > 1 {
                        let name = word::native(&bytes[1..end])?;
                        if let Some(path) = sh.find_command(name, false) {
                            let replacement = word::directory_bytes(&path);
                            *used = used.saturating_sub(end).saturating_add(replacement.len());
                            if *used > FIELD_BYTES {
                                return Err(Fault::error("brace expansion too large"));
                            }
                            field.syntax.retain(|&i| i >= end);
                            for i in &mut field.syntax {
                                *i = *i - end + replacement.len();
                            }
                            bytes.splice(..end, replacement);
                        } else if sh.options.contains("nomatch") {
                            return Err(Fault::error(format!(
                                "{} not found",
                                name.to_string_lossy()
                            )));
                        }
                    }
                } else if bytes.starts_with(b"~") && field.syntax.first() == Some(&0) {
                    let end = bytes.iter().position(|&b| b == b'/').unwrap_or(bytes.len());
                    let name = &bytes[1..end];
                    let home = match name {
                        b"" => sh.get("HOME"),
                        b"+" => sh.get("PWD"),
                        b"-" => sh.get("OLDPWD"),
                        _ => sh.named_directory(name).map(Data::Scalar),
                    };
                    let Some(home) = home else {
                        if !sh.options.contains("nomatch") {
                            out.push(field);
                            continue;
                        }
                        return Err(Fault::error(format!(
                            "no such user or named directory: {}",
                            String::from_utf8_lossy(name)
                        )));
                    };
                    let home = home.scalar();
                    *used = used.saturating_sub(end).saturating_add(home.len());
                    if *used > FIELD_BYTES {
                        return Err(Fault::error("brace expansion too large"));
                    }
                    field.syntax.retain(|&i| i >= end);
                    for i in &mut field.syntax {
                        *i = *i - end + home.len();
                    }
                    bytes.splice(..end, home);
                }
                out.push(field);
            }
        }
        Ok(())
    }
}
#[cfg(test)]
#[test]
fn brace_products_count_repeated_bytes_and_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    for prefix in ["x".repeat(16384), ".".repeat(4096)] {
        let raw = format!("{prefix}{{1..1024}}");
        assert!(matches!(sh.fields(&raw, &fds, Mode::Argument),
            Err(e) if e.message == "brace expansion too large"));
    }
    assert_eq!(
        sh.expand_words(&["a{1..2}{x,y}"], &fds).unwrap(),
        [b"a1x", b"a1y", b"a2x", b"a2y"]
    );
}

#[cfg(test)]
#[test]
fn array_products_count_repeated_bytes_and_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    sh.assign("aa", Data::Array(vec![vec![b'x'; 16384]; 2]), false, &fds)
        .unwrap();
    sh.assign("bb", Data::Array(vec![b"y".to_vec(); 512]), false, &fds)
        .unwrap();
    assert!(matches!(sh.fields("${^aa}${^bb}", &fds, Mode::Argument),
        Err(e) if e.message == "array expansion too large"));
    sh.assign("aa", Data::Array(vec![vec![b'*'; 4096]; 2]), false, &fds)
        .unwrap();
    assert!(matches!(sh.fields("${^~aa}${^bb}", &fds, Mode::Argument),
        Err(e) if e.message == "array expansion too large"));
    sh.evaluate(b"aa=(a b); bb=(one two)", "test", &fds)
        .unwrap();
    assert_eq!(
        sh.expand_words(&["${^aa}${^bb}"], &fds).unwrap(),
        [b"aone", b"atwo", b"bone", b"btwo"]
    );
}

fn numeric_range(start: &str, end: &str, step: &str) -> Result<Option<Vec<Field>>> {
    let (Ok(lo), Ok(hi), Ok(stride)) = (
        start.parse::<i64>(),
        end.parse::<i64>(),
        step.parse::<i64>(),
    ) else {
        return Ok(None);
    };
    if stride == 0 {
        return Ok(None);
    }
    let width = [start, end, step]
        .iter()
        .find(|s| s.trim_start_matches('-').starts_with('0'))
        .map_or(0, |s| s.len());
    let steps = lo.abs_diff(hi) / stride.unsigned_abs();
    if steps >= FIELD_COUNT as u64 || (steps as usize + 1).saturating_mul(width) > FIELD_BYTES {
        return Err(Fault::error("brace expansion too large"));
    }
    let delta = i128::from(stride).abs() * if lo > hi { -1 } else { 1 };
    let values = (0..=steps)
        .map(|i| {
            let index = if stride < 0 { steps - i } else { i };
            let value = i128::from(lo) + i128::from(index) * delta;
            Field::literal(format!("{value:0width$}").into_bytes())
        })
        .collect();
    Ok(Some(values))
}

fn visible_byte(byte: u8) -> Vec<u8> {
    let mut out = Vec::new();
    if byte >= 128 {
        out.extend(b"\\M-");
    }
    match byte & 127 {
        0..32 => out.extend([b'^', (byte & 127) + b'@']),
        127 => out.extend(b"^?"),
        c => out.push(c),
    }
    out
}
impl Shell<'_> {
    fn name_len(&self, s: &str) -> usize {
        let posix = self.options.contains("posixidentifiers");
        if s.starts_with(['?', '#', '@', '*', '!', '$', '-']) {
            1
        } else if s.starts_with(|c: char| c.is_ascii_digit()) {
            s.bytes().take_while(u8::is_ascii_digit).count()
        } else {
            s.char_indices()
                .take_while(|(_, c)| *c == '_' || c.is_alphanumeric() && (!posix || c.is_ascii()))
                .last()
                .map_or(0, |(i, c)| i + c.len_utf8())
        }
    }
}
pub fn quote_bytes(s: &[u8]) -> Vec<u8> {
    quote_word(s, false)
}

fn needs_backslash(b: u8, initial: bool, extended: bool) -> bool {
    b.is_ascii_whitespace()
        || b"\\\"'`$&|;()<>*?[]{}".contains(&b)
        || extended && b"^#~".contains(&b)
        || initial && b"~=#".contains(&b)
}

fn minimal_quotes(word: &[u8], extended: bool) -> Vec<u8> {
    if word.is_empty() {
        return b"''".to_vec();
    }
    let mut output = Vec::new();
    for (index, part) in word.split(|b| *b == b'\'').enumerate() {
        if index != 0 {
            output.extend_from_slice(br"\'");
        }
        let quote = part
            .iter()
            .enumerate()
            .any(|(i, &b)| needs_backslash(b, index == 0 && i == 0, extended));
        if quote {
            output.push(b'\'');
        }
        output.extend_from_slice(part);
        if quote {
            output.push(b'\'');
        }
    }
    output
}

// quotedzputs quotes all nonempty runs between apostrophes once the
// word needs quoting. RC_QUOTES instead quotes the word in one piece.
pub(super) fn display_quoted(word: &[u8], extended: bool, rc_quotes: bool) -> Vec<u8> {
    if word.is_empty() {
        return b"''".to_vec();
    }
    if word.iter().any(u8::is_ascii_control) || std::str::from_utf8(word).is_err() {
        return dollar_quote(word, true);
    }
    if !word
        .iter()
        .enumerate()
        .any(|(i, &b)| needs_backslash(b, i == 0, extended))
    {
        return word.to_vec();
    }
    let mut out = Vec::new();
    if rc_quotes {
        out.push(b'\'');
        for &c in word {
            if c == b'\'' {
                out.push(c);
            }
            out.push(c);
        }
        out.push(b'\'');
    } else {
        for (i, part) in word.split(|&b| b == b'\'').enumerate() {
            if i != 0 {
                out.extend(br"\'");
            }
            if !part.is_empty() {
                out.push(b'\'');
                out.extend(part);
                out.push(b'\'');
            }
        }
    }
    out
}

fn quote_parameter(word: &[u8], extended: bool) -> Vec<u8> {
    if word.is_empty() {
        return b"''".to_vec();
    }
    let mut out = Vec::new();
    for chunk in word.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c.is_ascii_control() {
                out.extend(dollar_quote(&[c as u8], false));
            } else {
                if c.is_ascii() && needs_backslash(c as u8, out.is_empty(), extended) {
                    out.push(b'\\');
                }
                out.extend(c.encode_utf8(&mut [0; 4]).bytes());
            }
        }
        for b in chunk.invalid() {
            out.extend(format!("$'\\{b:03o}'").bytes());
        }
    }
    out
}

fn quote_word(s: &[u8], extended_glob: bool) -> Vec<u8> {
    if s.is_empty() {
        return b"''".to_vec();
    }
    let mut out = vec![];
    for (i, &b) in s.iter().enumerate() {
        if needs_backslash(b, i == 0, extended_glob) {
            out.push(b'\\');
        }
        out.push(b);
    }
    out
}

pub(super) fn dollar_quote(s: &[u8], display_control_nul: bool) -> Vec<u8> {
    let mut out = b"$'".to_vec();
    for chunk in s.utf8_chunks() {
        let valid = chunk.valid().as_bytes();
        for (i, &b) in valid.iter().enumerate() {
            match b {
                7 => out.extend(br"\a"),
                8 => out.extend(br"\b"),
                12 => out.extend(br"\f"),
                11 => out.extend(br"\v"),
                27 => out.extend(br"\e"),
                0 if display_control_nul => out.extend(br"\C-@"),
                b'\n' => out.extend(b"\\n"),
                b'\t' => out.extend(b"\\t"),
                b'\r' => out.extend(b"\\r"),
                b'\\' | b'\'' => out.extend([b'\\', b]),
                0..=31 | 127 if valid.get(i + 1).is_some_and(|c| matches!(c, b'0'..=b'7')) => {
                    out.extend(format!("\\{b:03o}").bytes())
                }
                0..=31 | 127 => out.extend(format!("\\{b:o}").bytes()),
                _ => out.push(b),
            }
        }
        for b in chunk.invalid() {
            out.extend(format!("\\{b:03o}").bytes());
        }
    }
    out.push(b'\'');
    out
}
impl Shell<'_> {
    pub fn expand_words(&mut self, words: &[&str], fds: &Descriptors) -> Result<Vec<Vec<u8>>> {
        let mut fields = vec![];
        for word in words {
            fields.extend(self.fields(word, fds, Mode::Argument)?);
        }
        let mut group = glob::Group::default();
        let mut out = Vec::new();
        for field in fields {
            field.filenames(
                self,
                fds,
                self.options.contains("glob"),
                &mut group,
                &mut out,
            )?;
        }
        group.finish()?;
        Ok(out)
    }
    pub fn scalar(&mut self, word: &str, fds: &Descriptors) -> Result<Vec<u8>> {
        self.scalar_in_mode(word, fds, Mode::Scalar)
    }
    pub(super) fn scalar_in_mode(
        &mut self,
        word: &str,
        fds: &Descriptors,
        mode: Mode<'_>,
    ) -> Result<Vec<u8>> {
        let mut fields = self.fields(word, fds, mode)?.into_iter();
        let mut value = fields.next().map(|f| f.bytes).unwrap_or_default();
        for field in fields {
            value.push(b' ');
            value.extend(field.bytes);
        }
        Ok(value)
    }
    pub fn ifs(&mut self) -> Vec<u8> {
        self.get("IFS")
            .map_or_else(|| b" \t\n\0".to_vec(), Data::scalar)
    }
    pub fn split_fields(&mut self, s: &[u8]) -> Vec<Vec<u8>> {
        field_ranges(s, &self.ifs(), &[])
            .into_iter()
            .map(|r| s[r].to_vec())
            .collect()
    }
    fn substitution_path(&mut self, kind: char, code: &[u8], fds: &Descriptors) -> Result<Vec<u8>> {
        if kind == '=' {
            let (file, path) = tempfile::NamedTempFile::new()?.into_parts();
            let mut output = fds.clone();
            output.insert(1, Some(Arc::new(file)));
            let mut child = self.subshell(false);
            child.eval_context.push("equalsubst".into());
            child.last = child.evaluate(code, self.name, &output)?;
            child.dispatch_trap("EXIT", &output);
            child.close_redirections()?;
            let name = word::directory_bytes(&path);
            self.substitution_files.push(Arc::new(path));
            return Ok(name);
        }
        #[cfg(unix)]
        if kind == '<' {
            let read = self.substitution_reader(code, fds)?;
            return self.substitution_pipe_path(&read, fds);
        }
        Err(Fault::unsupported("process substitution"))
    }

    fn capture(&mut self, code: &[u8], fds: &Descriptors) -> Result<Vec<u8>> {
        let mut cloned = fds.clone();
        let output = Capture::start(&mut cloned, CAPTURE_LIMIT)?;
        let mut child = self.subshell(false);
        child.eval_context.push("cmdsubst".into());
        let input_only = if code.trim_ascii_start().starts_with(b"<") {
            let source = zeta_parse::decode_source(code);
            zeta_parse::parse_with(&source, self.parser_options()).ok().is_some_and(|script| {
                matches!(script.list.as_slice(), [item] if item.rest.is_empty() && item.end == Terminator::Sync && item.first.prefix.is_none() &&
                    matches!(item.first.commands.as_slice(), [cmd] if matches!(&cmd.form, Form::Simple(parts) if parts.is_empty())
                        && matches!(cmd.redirections.as_slice(), [r] if r.operator == "<" && r.fd.is_none())))
            })
        } else {
            false
        };
        if input_only {
            // The file-read form of command substitution bypasses NULLCMD and READNULLCMD.
            for name in ["NULLCMD", "READNULLCMD"] {
                child.variables.remove(name);
                child.environment.remove(name);
            }
            child.options.remove("cshnullcmd");
        }
        child.last = child.evaluate(code, self.name, &cloned)?;
        child.dispatch_trap("EXIT", &cloned);
        child.close_redirections()?;
        let status = child.last;
        self.substitution_status = Some(status);
        drop(child);
        drop(cloned);
        let mut bytes = output.finish()?;
        while bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        Ok(bytes)
    }
    pub(super) fn fields(
        &mut self,
        raw: &str,
        fds: &Descriptors,
        mode: Mode,
    ) -> Result<Vec<Field>> {
        if self.expand_depth >= 64 {
            return Err(Fault::error("substitution nested too deeply"));
        }
        if matches!(mode, Mode::Argument | Mode::Scalar)
            && !raw.is_empty()
            && pattern::plain(raw.as_bytes())
        {
            return Ok(vec![Field::literal(raw.as_bytes().to_vec())]);
        }
        self.expand_depth += 1;
        let result = self.expand_inner(raw, fds, mode);
        self.expand_depth -= 1;
        result
    }
    fn expand_inner(&mut self, raw: &str, fds: &Descriptors, mode: Mode) -> Result<Vec<Field>> {
        let (fields, _) = self.word_fields(raw, fds, mode, 0)?;
        if matches!(mode, Mode::Pattern | Mode::Prompt | Mode::HereDoc) {
            return Ok(fields);
        }
        let mut out = vec![];
        let mut used = Field::total_size(&fields);
        for field in fields {
            field.expand(self, &mut out, &mut used)?;
        }
        Ok(out)
    }
    fn word_fields(
        &mut self,
        raw: &str,
        fds: &Descriptors,
        mode: Mode,
        depth: usize,
    ) -> Result<(Vec<Field>, usize)> {
        if depth >= 64 {
            return Err(Fault::error("array expansion nested too deeply"));
        }
        let split_ifs = (mode == Mode::SplitOperand).then(|| {
            let ifs = self.ifs();
            zeta_parse::decode_source(&ifs).to_string()
        });
        let single = !matches!(mode, Mode::Argument | Mode::SplitOperand);
        #[cfg(windows)]
        let native_path = mode == Mode::Argument
            && raw.split_once('\\').is_some_and(|(prefix, tail)| {
                // A drive root or a directory followed by a wildcard identifies a
                // native pathname. A leading backslash can still quote a shell '*'.
                prefix.len() == 2
                    && prefix.ends_with(':')
                    && prefix.as_bytes()[0].is_ascii_alphabetic()
                    || !prefix.is_empty()
                        && !prefix.ends_with('/')
                        && prefix != "."
                        && !prefix.contains(|c: char| c.is_whitespace() || "'\"`$".contains(c))
                        && tail.contains(['*', '?', '['])
                        && (prefix.contains(['*', '?', '[']) || self.cwd.join(prefix).is_dir())
            });
        let mut fields = vec![Field::default()];
        // An ordinary array splits the word. Only fields before that split
        // participate in a Cartesian product with an array to their left.
        let mut first_split = None;
        let literal_quotes = matches!(mode, Mode::Prompt | Mode::HereDoc);
        let mut quote = literal_quotes.then_some('"');
        let mut i = 0;
        while i < raw.len() {
            // Only split operands give letters and underscores a syntactic role (via IFS).
            if split_ifs.is_none()
                && (raw.as_bytes()[i].is_ascii_alphanumeric() || raw.as_bytes()[i] == b'_')
            {
                let start = i;
                i += 1;
                while i < raw.len()
                    && (raw.as_bytes()[i].is_ascii_alphanumeric() || raw.as_bytes()[i] == b'_')
                {
                    i += 1;
                }
                fields
                    .last_mut()
                    .unwrap()
                    .bytes
                    .extend_from_slice(&raw.as_bytes()[start..i]);
                continue;
            }
            let c = raw[i..].chars().next().unwrap();
            i += c.len_utf8();
            let tail = &raw[i..];
            let field = fields.last_mut().unwrap();
            // Only ampersands in the modifier source stand for the match.
            // Bytes produced by an expansion or inserted here stay literal.
            if let Mode::ModifierReplacement(matched) = mode {
                if c == '&' {
                    field.bytes.extend_from_slice(matched);
                    continue;
                }
                if c == '\\' && tail.starts_with(['&', '\\']) {
                    field.bytes.push(tail.as_bytes()[0]);
                    i += 1;
                    continue;
                }
            }
            if !literal_quotes && quote == Some(c) {
                if c == '\'' && tail.starts_with('\'') && self.parse_options.rc_quotes {
                    field.bytes.push(b'\'');
                    i += 1;
                    continue;
                }
                quote = None;
                continue;
            }
            if quote == Some('\'') {
                if self.parse_options.csh_junkie_quotes && c == '\\' && tail.starts_with('\n') {
                    field.bytes.push(b'\n');
                    i += 1;
                    continue;
                }
                word::push(&mut field.bytes, c, self.encoding);
                continue;
            }
            if quote.is_none() && matches!(c, '"' | '\'') {
                quote = Some(c);
                if tail.starts_with(c) {
                    field.keep = true;
                }
                continue;
            }
            #[cfg(windows)]
            if native_path && quote.is_none() && c == '\\' && !tail.starts_with(['\\', '`']) {
                field.bytes.push(b'\\');
                continue;
            }
            if c == '\\'
                && (quote.is_none()
                    || tail.starts_with(['$', '`', '\\', '\n'])
                    || mode != Mode::HereDoc && tail.starts_with('"'))
            {
                if let Some(n) = tail.chars().next() {
                    i += n.len_utf8();
                    if n != '\n' {
                        word::push(&mut field.bytes, n, self.encoding);
                    }
                }
                continue;
            }
            if c == '#'
                && mode == Mode::Arithmetic
                && quote.is_none()
                && let Some(key) = tail.strip_prefix("#\\")
            {
                let (number, used) = zeta_lex::heredoc::escaped_character(key, self.encoding)
                    .ok_or_else(|| Fault::error("bad math expression: bad character after ##"))?;
                field.bytes.extend(number.to_string().bytes());
                i += 2 + used;
                continue;
            }
            if c == '$' && quote.is_none() && tail.starts_with('\'') {
                let mut it = tail[1..].char_indices();
                while let Some((j, n)) = it.next() {
                    if n == '\\' {
                        it.next();
                    } else if n == '\'' {
                        let mut bytes =
                            zeta_lex::heredoc::dollar_quoted_bytes(&tail[1..j + 1], self.encoding);
                        if self.options.contains("posixstrings")
                            && let Some(end) = bytes.iter().position(|&b| b == 0)
                        {
                            bytes.truncate(end);
                        }
                        field.bytes.extend(bytes);
                        i += j + 2;
                        field.keep = true;
                        break;
                    }
                }
                continue;
            }
            let quoted = quote.is_some() || single;
            let mut cross = false;
            let mut glob_subst =
                matches!(c, '$' | '`') && quote.is_none() && self.options.contains("globsubst");
            let mut values = if c == '$' && tail.starts_with('(') || c == '`' {
                let content = if c == '`' {
                    let mut code = String::new();
                    let mut it = tail.char_indices().peekable();
                    while let Some((j, n)) = it.next() {
                        if n == '`' {
                            i += j + 1;
                            break;
                        }
                        if n == '\\' && it.peek().is_some_and(|(_, n)| "\\$`".contains(*n)) {
                            code.push(it.next().unwrap().1);
                        } else {
                            code.push(n);
                        }
                    }
                    self.capture(&word::bytes(&code, self.encoding), fds)?
                } else {
                    let arithmetic = tail.starts_with("((")
                        && balanced(tail, '(', ')').ok().is_some_and(|n| {
                            tail[..n].ends_with("))")
                                && balanced(&tail[1..], '(', ')').ok() == Some(n - 2)
                        });
                    if arithmetic {
                        let n = balanced(tail, '(', ')')?;
                        i += n;
                        let text = self.math_text(&tail[2..n - 2], fds)?;
                        field.bytes.extend(text.bytes());
                        continue;
                    }
                    let n = zeta_parse::command_sub_end(&tail[1..], self.encoding)
                        .map_err(|e| Fault::error(e.message))?;
                    i += 1 + n;
                    self.capture(&word::bytes(&tail[1..n], self.encoding), fds)?
                };
                if quoted {
                    vec![content]
                } else {
                    self.split_fields(&content)
                }
            } else if c == '$'
                && (tail.starts_with('{')
                    || tail.starts_with(['~', '^', '='])
                    || self.name_len(tail) > 0
                    || tail.starts_with('+'))
            {
                let braced = tail.starts_with('{');
                let (expr, n) = if braced {
                    let n = balanced(tail, '{', '}')?;
                    (&tail[1..n - 1], n)
                } else {
                    let prefix = tail
                        .bytes()
                        .take_while(|c| matches!(c, b'~' | b'^' | b'='))
                        .count()
                        + usize::from(
                            (tail.starts_with('#') || tail.starts_with('+'))
                                && self.name_len(&tail[1..]) > 0,
                        );
                    let mut n = prefix + self.name_len(&tail[prefix..]);
                    if !self.options.contains("ksharrays") && tail[n..].starts_with('[') {
                        n += balanced(&tail[n..], '[', ']')?;
                    }
                    (&tail[..n], n)
                };
                i += n;
                let expr = if let Some(name) = expr.strip_prefix("^^") {
                    name
                } else if let Some(name) = expr.strip_prefix('^') {
                    cross = mode == Mode::Argument;
                    name
                } else {
                    cross = mode == Mode::Argument && self.options.contains("rcexpandparam");
                    expr
                };
                let force_glob = expr.starts_with('~');
                let expr = if let Some(name) = expr.strip_prefix('~') {
                    glob_subst = quote.is_none();
                    name
                } else {
                    expr
                };
                if expr.starts_with('(')
                    && expr
                        .split_once(')')
                        .is_some_and(|(flags, tail)| flags.contains('~') || tail.starts_with('~'))
                {
                    glob_subst = quote.is_none();
                }
                if expr.starts_with('(')
                    && expr
                        .split_once(')')
                        .is_some_and(|(_, tail)| tail.starts_with('^'))
                {
                    cross = mode == Mode::Argument;
                }
                let mut operand = None;
                let nested_mode = if mode == Mode::SplitOperand {
                    Mode::Argument
                } else {
                    mode
                };
                let value =
                    self.parameter(expr, quote.is_some(), nested_mode, fds, &mut operand)?;
                if !force_glob
                    && !cross
                    && let Some(parts) = operand
                {
                    let mut parts = parts.into_iter();
                    if let Some(first) = parts.next() {
                        field.append(&first);
                        field.keep |= first.keep;
                        if parts.len() > 0 {
                            first_split.get_or_insert(fields.len());
                            fields.extend(parts);
                        }
                    }
                    continue;
                }
                cross &= matches!(value, Data::Array(_) | Data::Association(_));
                let words = value.fields();
                if mode == Mode::SplitOperand && quote.is_none() {
                    words.iter().flat_map(|s| self.split_fields(s)).collect()
                } else {
                    words
                }
            } else {
                if c == '<'
                    && quote.is_none()
                    && let Some(len) = zeta_lex::numeric_glob_len(&raw.as_bytes()[i - 1..])
                {
                    let range = &raw.as_bytes()[i - 1..i - 1 + len];
                    field.syntax.extend(
                        range
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| pattern::META.contains(b))
                            .map(|(offset, _)| field.bytes.len() + offset),
                    );
                    field.bytes.extend_from_slice(range);
                    i += len - 1;
                    continue;
                }
                if quote.is_none()
                    && (matches!(c, '<' | '>') || c == '=' && i == 1)
                    && mode != Mode::Pattern
                    && tail.starts_with('(')
                {
                    let n = zeta_parse::command_sub_end(&tail[1..], self.encoding)
                        .map_err(|e| Fault::error(e.message))?;
                    let code = word::bytes(&tail[1..n], self.encoding);
                    field.bytes.extend(self.substitution_path(c, &code, fds)?);
                    i += n + 1;
                    continue;
                }
                if quote.is_none() && split_ifs.as_ref().is_some_and(|s| s.contains(c)) {
                    if !c.is_whitespace() || !field.bytes.is_empty() || field.keep {
                        field.keep |= !c.is_whitespace();
                        first_split.get_or_insert(fields.len());
                        fields.push(Field::default());
                    }
                    continue;
                }
                if quote.is_none()
                    && (c == '~'
                        || c == '=' && field.bytes.is_empty() && self.options.contains("equals")
                        || matches!(
                            mode,
                            Mode::Pattern
                                | Mode::Argument
                                | Mode::SplitOperand
                                | Mode::ParameterOperand
                                | Mode::GlobAssignment
                        ) && c.is_ascii()
                            && pattern::META.contains(&(c as u8))
                        || !single
                            && ("{,}.".contains(c)
                                || c == '-' && self.options.contains("braceccl"))
                            && !self.options.contains("ignorebraces"))
                {
                    field.syntax.push(field.bytes.len());
                }
                word::push(&mut field.bytes, c, self.encoding);
                continue;
            };
            if !quoted {
                values.retain(|s| !s.is_empty());
            }
            if cross {
                let prefix = fields.pop().unwrap();
                let quoted_tail;
                let tail = if quote == Some('"') {
                    quoted_tail = format!("\"{}", &raw[i..]);
                    &quoted_tail
                } else {
                    &raw[i..]
                };
                let (mut tails, attached) = self.word_fields(tail, fds, mode, depth + 1)?;
                let rest = tails.split_off(attached);
                let count = values.len().saturating_mul(tails.len());
                if count
                    .saturating_add(rest.len())
                    .saturating_add(fields.len())
                    > FIELD_COUNT
                {
                    return Err(Fault::error("array expansion too large"));
                }
                // Each prefix and value occurs once per attached tail. An
                // active glob byte also allocates an offset in Field::syntax.
                let mut size = Field::total_size(&fields)
                    .saturating_add(Field::total_size(&rest))
                    .saturating_add(prefix.size().saturating_mul(count))
                    .saturating_add(Field::total_size(&tails).saturating_mul(values.len()));
                for value in &values {
                    let offsets = if glob_subst {
                        value.iter().filter(|b| pattern::META.contains(b)).count()
                    } else {
                        0
                    };
                    let item = value
                        .len()
                        .saturating_add(offsets.saturating_mul(size_of::<usize>()));
                    size = size.saturating_add(item.saturating_mul(tails.len()));
                }
                if size > FIELD_BYTES {
                    return Err(Fault::error("array expansion too large"));
                }
                if tails.is_empty() {
                    values.clear();
                }
                for value in values {
                    let mut item = prefix.clone();
                    if glob_subst {
                        item.syntax.extend(
                            value
                                .iter()
                                .enumerate()
                                .filter(|(_, c)| pattern::META.contains(c))
                                .map(|(i, _)| item.bytes.len() + i),
                        );
                    }
                    item.bytes.extend(value);
                    for tail in &tails {
                        let mut combined = item.clone();
                        combined.append(tail);
                        combined.keep |= tail.keep;
                        fields.push(combined);
                    }
                }
                let split = first_split.unwrap_or(fields.len()).min(fields.len());
                fields.extend(rest);
                return Ok((fields, split));
            }
            if let Some((first, rest)) = values.split_first() {
                if glob_subst {
                    field.syntax.extend(
                        first
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| pattern::META.contains(b))
                            .map(|(i, _)| i + field.bytes.len()),
                    );
                }
                field.bytes.extend(first);
                field.keep |= quoted;
                if !rest.is_empty() {
                    first_split.get_or_insert(fields.len());
                }
                for v in rest {
                    fields.push(Field {
                        bytes: v.clone(),
                        syntax: if glob_subst {
                            v.iter()
                                .enumerate()
                                .filter(|(_, b)| pattern::META.contains(b))
                                .map(|(i, _)| i)
                                .collect()
                        } else {
                            vec![]
                        },
                        keep: quoted,
                    });
                }
            }
        }
        let split = first_split.unwrap_or(fields.len());
        Ok((fields, split))
    }
}

impl Shell<'_> {
    pub fn pattern_argument(&mut self, raw: &str, fds: &Descriptors) -> Result<Vec<u8>> {
        self.parameter_pattern(raw, fds, PatternUse::Word)
            .map(|(pattern, _)| pattern)
    }

    pub(super) fn parameter_pattern<'s>(
        &mut self,
        raw: &'s str,
        fds: &Descriptors,
        mode: PatternUse,
    ) -> Result<(Vec<u8>, &'s str)> {
        if mode == PatternUse::Word {
            return Ok((
                self.fields(raw, fds, Mode::Pattern)?
                    .iter()
                    .map(|f| f.pattern(false))
                    .collect::<Vec<_>>()
                    .join(&b' '),
                "",
            ));
        }
        let mut out = Vec::new();
        let mut start = 0;
        let mut end = 0;
        while end < raw.len() {
            let tail = &raw[end..];
            if mode == PatternUse::Replacement && tail.starts_with('/') {
                break;
            }
            let quoted = tail.starts_with(['\'', '"', '\\']) || tail.starts_with("$'");
            if let Some(after) = tail.strip_prefix('$') {
                let name = self.name_len(after);
                if name > 0 && after[name..].starts_with('[') {
                    end += 1 + name + balanced(&after[name..], '[', ']')?;
                    continue;
                }
            }
            let length = zeta_parse::word_part_end(tail, self.encoding)
                .map_err(|e| Fault::error(e.message))?;
            if quoted && mode == PatternUse::Subscript {
                out.extend(self.scalar(&raw[start..end], fds)?);
                for byte in self.scalar(&tail[..length], fds)? {
                    if pattern::META.contains(&byte) && !tail.starts_with(r"\\") {
                        out.push(b'\\');
                    }
                    out.push(byte);
                }
                start = end + length;
            }
            end += length;
        }
        if mode == PatternUse::Replacement {
            out = self.pattern_argument(&raw[..end], fds)?;
        } else {
            out.extend(self.scalar(&raw[start..end], fds)?);
        }
        Ok((out, raw[end..].strip_prefix('/').unwrap_or("")))
    }
    fn nofork(&mut self, expr: &str, quoted: bool, mode: Mode, fds: &Descriptors) -> Result<Data> {
        let split = !quoted && mode == Mode::Argument && self.options.contains("shwordsplit");
        let trim_all = self.emulation != "zsh";
        let capture = expr.starts_with(char::is_whitespace);
        let (parameter, code) = if expr.starts_with('{') {
            let end = balanced(expr, '{', '}')?;
            let name = &expr[1..end - 1];
            let base = name.split('[').next().unwrap();
            let sub = &name[base.len()..];
            if !params::identifier(base)
                || !expr[end..].starts_with(char::is_whitespace)
                || !sub.is_empty() && balanced(sub, '[', ']').ok() != Some(sub.len())
            {
                return Err(Fault::error("bad substitution"));
            }
            (Some(name), &expr[end..])
        } else {
            (None, expr.strip_prefix('|').unwrap_or(expr))
        };
        // zsh parses a stdout capture as a redirected brace group. Its closing
        // delimiter also supplies the location of an incomplete command.
        let group;
        let code = if capture {
            group = format!("{{\n{code}\n;}}");
            &group
        } else {
            code
        };
        let bytes = word::bytes(code, self.encoding);
        let source = zeta_parse::decode_source(&bytes);
        let options = self.parser_options();
        let script = match zeta_parse::parse_with(&source, options) {
            Ok(script) => script,
            Err(e) => {
                let line = 1 + source[..e.offset].bytes().filter(|&b| b == b'\n').count();
                let message =
                    if capture && e.offset == source.len() && e.message == "parse error near `\\n'"
                    {
                        "parse error near `}'"
                    } else {
                        &e.message
                    };
                writeln!(platform::file(fds, 2)?, "{}:{line}: {message}", self.name)?;
                self.abort_expansion();
                self.last = 1;
                return Ok(Data::default());
            }
        };
        let mut redirected = fds.clone();
        let output = if capture {
            Some(Capture::start(&mut redirected, CAPTURE_LIMIT)?)
        } else {
            None
        };
        let mut scope = HashMap::new();
        if parameter.is_none() {
            let name = if capture { ".zsh.cmdsubst" } else { "REPLY" };
            scope.insert(name.to_owned(), self.snapshot(name));
            self.variables.remove(name);
            self.environment.remove(name);
            if capture {
                self.variables.insert(
                    name.into(),
                    Parameter {
                        readonly: true,
                        unset: true,
                        ..Default::default()
                    },
                );
            }
        }
        self.scopes.push(Shared::new(scope));
        self.eval_context.push("cmdsubst".into());
        let outer_line = self.line;
        let status =
            self.evaluate_script(&script, &source, self.name, &redirected, Some(1), options);
        self.line = outer_line;
        self.eval_context.pop();
        let reply = if !capture && parameter.is_none() {
            self.get("REPLY")
        } else {
            None
        };
        let scope = Arc::unwrap_or_clone(self.scopes.pop().unwrap().0);
        self.restore(scope);
        self.substitution_status = Some(status?);
        match self.jump {
            Some(Jump::ErrReturn { trapped }) => {
                // End this substitution. The enclosing command decides
                // whether its own status is the returned failure (assignment)
                // or comes from executing its command word.
                self.jump = None;
                self.error_handled = trapped;
            }
            Some(Jump::Return) => self.jump = None,
            _ => {}
        }
        if let Some(name) = parameter {
            return self.parameter(name, quoted, mode, fds, &mut None);
        }
        let bytes = if let Some(out) = output {
            drop(redirected);
            let mut bytes = out.finish()?;
            if trim_all {
                while bytes.last() == Some(&b'\n') {
                    bytes.pop();
                }
            } else if !quoted && bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            bytes
        } else {
            reply.unwrap_or_default().scalar()
        };
        Ok(if split {
            Data::Array(self.split_fields(&bytes))
        } else {
            Data::Scalar(bytes)
        })
    }
    fn parameter(
        &mut self,
        mut expr: &str,
        quoted: bool,
        mode: Mode,
        fds: &Descriptors,
        operand_fields: &mut Option<Vec<Field>>,
    ) -> Result<Data> {
        if self.expand_depth >= 64 {
            return Err(Fault::error("substitution nested too deeply"));
        }
        if expr.starts_with(char::is_whitespace) || expr.starts_with(['|', '{']) {
            return self.nofork(expr, quoted, mode, fds);
        }
        let explicitly_quoted = quoted;
        let quoted = quoted || mode != Mode::Argument;
        let mut flags = String::new();
        let mut join = None;
        let mut split = None;
        let mut getkeys = None;
        let mut lex_flags = String::new();
        let mut left_pad = None;
        let mut right_pad = None;
        let mut occurrence = 1;
        if expr.starts_with('(') {
            let mut it = expr[1..].char_indices();
            loop {
                let (i, c) = it.next().ok_or_else(|| Fault::error("error in flags"))?;
                if c == ')' {
                    expr = &expr[i + 2..];
                    break;
                }
                if matches!(c, 's' | 'j' | 'g' | 'Z' | 'l' | 'r' | 'I') {
                    let (_, delim) = it.next().ok_or_else(|| Fault::error("error in flags"))?;
                    let sep = flag_arg(&mut it, delim)?;
                    if c == 'I' {
                        let raw = self.scalar(&sep, fds)?;
                        occurrence = self
                            .math(&String::from_utf8_lossy(&raw))?
                            .integer()
                            .unsigned_abs()
                            .max(1);
                        flags.push(c);
                        continue;
                    }
                    if matches!(c, 'l' | 'r') {
                        let expr = self.scalar(&sep, fds)?;
                        let width = self
                            .math(&String::from_utf8_lossy(&expr))?
                            .integer()
                            .unsigned_abs();
                        let width = i32::try_from(width)
                            .map_err(|_| Fault::error("error in flags"))?
                            as usize;
                        let multi = self.options.contains("multibyte");
                        let default = padding_chars(&self.ifs(), multi)
                            .into_iter()
                            .take(1)
                            .collect::<Vec<_>>();
                        let mut next = || -> Result<Option<Vec<Vec<u8>>>> {
                            if !it.as_str().starts_with(delim) {
                                return Ok(None);
                            }
                            it.next();
                            let raw = flag_arg(&mut it, delim)?;
                            let mut bytes = word::bytes(&raw, self.encoding);
                            if flags.contains('p') {
                                let mut decoded = Vec::new();
                                output::escapes(&bytes, &mut decoded, false);
                                bytes = decoded;
                            }
                            Ok(Some(if bytes.is_empty() {
                                default.clone()
                            } else {
                                padding_chars(&bytes, multi)
                            }))
                        };
                        let repeat = next()?;
                        let once = next()?.unwrap_or_default();
                        let padding = (width > 0).then(|| Padding {
                            width,
                            repeat: repeat.unwrap_or(default),
                            once,
                        });
                        if c == 'l' {
                            left_pad = padding;
                        } else {
                            right_pad = padding;
                        }
                        flags.push(c);
                        continue;
                    }
                    if c == 'Z' {
                        if !sep.bytes().all(|f| b"cCn".contains(&f)) {
                            return Err(Fault::error("error in flags"));
                        }
                        lex_flags = sep;
                        flags.push('z');
                        continue;
                    }
                    if c == 'g' {
                        if !sep.bytes().all(|f| b"eoc".contains(&f)) {
                            return Err(Fault::error("error in flags"));
                        }
                        getkeys = Some(sep.into_bytes());
                        continue;
                    }
                    let sep = if flags.contains('p')
                        && let Some(name) = sep.strip_prefix('$').filter(|n| params::identifier(n))
                    {
                        self.get(name).unwrap_or_default().scalar()
                    } else if flags.contains('p') {
                        let mut bytes = vec![];
                        output::escapes(sep.as_bytes(), &mut bytes, false);
                        bytes
                    } else {
                        sep.into_bytes()
                    };
                    if c == 'j' {
                        join = Some(sep);
                    } else {
                        split = Some(sep);
                    }
                } else if c == 'f' {
                    split = Some(vec![b'\n']);
                } else if c == '0' {
                    split = Some(vec![0]);
                } else if c == 'F' {
                    join = Some(vec![b'\n']);
                } else if matches!(c, 'C' | 'U' | 'L') {
                    flags.retain(|flag| !matches!(flag, 'C' | 'U' | 'L'));
                    flags.push(c);
                } else if "Akv@qQXPoit%OnMRSBENzVu~paebcmwW#".contains(c)
                    || matches!(c, '+' | '-') && flags.ends_with('q')
                {
                    flags.push(c);
                } else {
                    return Err(Fault::error(format!("error in flags near {c}")));
                }
            }
        }
        expr = expr.strip_prefix('~').unwrap_or(expr);
        expr = expr.strip_prefix('^').unwrap_or(expr);
        if let Some(inner) = expr.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            expr = inner;
        }
        let mut split_words = !quoted && self.options.contains("shwordsplit");
        let mut forced_split = false;
        let suppress_split = expr.starts_with("==");
        if let Some(s) = expr.strip_prefix("==") {
            split_words = false;
            expr = s;
        } else if let Some(s) = expr.strip_prefix('=') {
            split_words = mode == Mode::Argument;
            forced_split = split_words;
            expr = s;
        }
        // In ${##} the second hash names the argument count. With a
        // following pattern, the first hash names it and the second trims it.
        let length =
            expr.starts_with('#') && expr.len() > 1 && !(expr.starts_with("##") && expr.len() > 2);
        let exists = expr.starts_with('+') && expr.len() > 1;
        if length || exists {
            expr = &expr[1..];
        }
        // Unbraced expansion has already stopped at the first dot. Inside
        // braces a namespace prefix is part of the parameter name.
        let end = expr
            .find(|c: char| c != '.' && c != '_' && !c.is_alphanumeric())
            .unwrap_or(expr.len());
        let n = if expr[..end].contains('.') && params::identifier(&expr[..end]) {
            end
        } else {
            self.name_len(expr)
        };
        let quoted_nested = expr.starts_with("\"${") || expr.starts_with("\"$(");
        if quoted_nested {
            expr = &expr[1..];
        }
        let command = expr.starts_with("$(");
        let nested = expr.starts_with("${");
        if n == 0 && !nested && !command && !expr.starts_with(":-") {
            return Err(Fault::error("bad substitution"));
        }
        let n = if nested {
            1 + balanced(&expr[1..], '{', '}')?
        } else if command {
            2 + zeta_parse::command_sub_end(&expr[2..], self.encoding)
                .map_err(|e| Fault::error(e.message))?
        } else {
            n
        };
        let name = &expr[..n];
        let mut rest = &expr[n..];
        if quoted_nested {
            rest = rest
                .strip_prefix('"')
                .ok_or_else(|| Fault::error("bad substitution"))?;
        }
        // Widget probes need one entry, even when compinit has installed
        // hundreds of functions. Flagged and whole-table subscripts use the
        // normal associative array path below.
        let keyed_table = matches!(
            name,
            "commands" | "aliases" | "functions" | "builtins" | "widgets" | "options"
        ) && rest.starts_with('[')
            && !self.variables.contains_key(name)
            && self.modules.resolve('p', name);
        let mut target = name;
        let history_lookup = name == "history"
            && rest.starts_with("[(r)")
            && !self.variables.contains_key(name)
            && self.modules.resolve('p', name);
        let mut value = if history_lookup {
            let end = balanced(rest, '[', ']')?;
            let sub = &rest[1..end - 1];
            target = &expr[..n + end];
            rest = &rest[end..];
            if params::subscript_range(&sub[3..]).is_some() {
                let values = self
                    .history
                    .entries()
                    .iter()
                    .rev()
                    .map(|e| e.command.clone())
                    .collect();
                self.subscript(Data::Array(values), sub, fds)?
            } else {
                let pattern = self
                    .parameter_pattern(&sub[3..], fds, PatternUse::Subscript)?
                    .0;
                let pat = self.compile_pattern(&pattern)?;
                self.history
                    .entries()
                    .iter()
                    .rev()
                    .find(|e| pat.matches(&e.command))
                    .map(|e| Data::Scalar(e.command.clone()))
            }
        } else if keyed_table {
            let end = balanced(rest, '[', ']')?;
            let sub = &rest[1..end - 1];
            let literal = sub.strip_prefix("(e)").filter(|_| !flags.contains('k'));
            if literal.is_none() && (sub.starts_with('(') || matches!(sub, "*" | "@")) {
                self.get(name)
            } else {
                let key = self.association_key(literal.unwrap_or(sub), fds)?;
                let entry = match name {
                    "commands" => self.command_parameter(&key),
                    "aliases" => self.aliases.get(&key).cloned(),
                    "functions" => self.functions.get(&key).map(|f| {
                        if exists && rest.len() == end {
                            vec![]
                        } else {
                            f.listing()
                        }
                    }),
                    "options" => std::str::from_utf8(&key)
                        .ok()
                        .filter(|n| crate::builtins::OPTION_NAMES.contains(n))
                        .map(|n| {
                            if self.options.contains(n) {
                                b"on".to_vec()
                            } else {
                                b"off".to_vec()
                            }
                        }),
                    "builtins" => std::str::from_utf8(&key)
                        .ok()
                        .filter(|name| {
                            crate::builtins::BUILTINS.contains(name)
                                || self.modules.available('b', name)
                        })
                        .map(|_| b"defined".to_vec()),
                    _ => std::str::from_utf8(&key).ok().and_then(|name| {
                        if let Some((base, func)) = self.completion_widgets.get(name) {
                            Some([b"completion:".as_slice(), base.as_bytes(), b":", func].concat())
                        } else if let Some(func) = self.widgets.get(name) {
                            Some([b"user:".as_slice(), func].concat())
                        } else {
                            crate::zle::builtin_widgets()
                                .any(|w| w == name)
                                .then(|| b"builtin".to_vec())
                        }
                    }),
                };
                target = &expr[..n + end];
                rest = &rest[end..];
                entry.map(|v| {
                    if flags.contains('k') {
                        if flags.contains('v') {
                            Data::Array(vec![key, v])
                        } else {
                            Data::Scalar(key)
                        }
                    } else {
                        Data::Scalar(v)
                    }
                })
            }
        } else if nested {
            self.expand_depth += 1;
            let result = self.parameter(
                &name[2..name.len() - 1],
                explicitly_quoted || quoted_nested,
                Mode::Argument,
                fds,
                &mut None,
            );
            self.expand_depth -= 1;
            Some(result?)
        } else if command {
            Some(Data::Scalar(self.scalar(name, fds)?))
        } else {
            self.get(name)
        };
        let mut separate = name == "@" || flags.contains('@');
        if !rest.starts_with('[')
            && self.options.contains("ksharrays")
            && !matches!(name, "@" | "*")
            && let Some(Data::Array(v)) = &value
        {
            value = v.first().cloned().map(Data::Scalar);
        }
        while rest.starts_with('[') {
            let end = balanced(rest, '[', ']')?;
            let sub = &rest[1..end - 1];
            separate |= sub == "@";
            rest = &rest[end..];
            target = &expr[..expr.len() - rest.len()];
            value = if sub == "*" || sub == "@" {
                value
            } else if flags.contains('k')
                && !sub.starts_with('(')
                && let Some(Data::Association(map)) = &value
            {
                let key = self.scalar(sub, fds)?;
                map.get(&key).map(|v| {
                    if flags.contains('v') {
                        Data::Array(vec![key, v.clone()])
                    } else {
                        Data::Scalar(key)
                    }
                })
            } else {
                value
                    .map(|v| self.subscript(v, sub, fds))
                    .transpose()?
                    .flatten()
            };
        }
        let keep_empty_split = quoted && forced_split && !separate;
        separate |= forced_split;
        let indirect_name;
        if flags.contains('P') {
            let key = value.unwrap_or_default().scalar();
            indirect_name = String::from_utf8_lossy(&key).into_owned();
            target = &indirect_name;
            let key = indirect_name.as_str();
            if let Some((k, index)) = key.split_once('[')
                && let Some(index) = index.strip_suffix(']')
            {
                value = self
                    .get(k)
                    .map(|v| self.subscript(v, index, fds))
                    .transpose()?
                    .flatten();
            } else {
                value = self.get(key);
            }
        }
        if exists {
            return Ok(Data::Scalar(if value.is_some() {
                b"1".into()
            } else {
                b"0".into()
            }));
        }
        let set = value.is_some();
        let mut data = value.unwrap_or_default();
        if flags.contains('k')
            && !rest.is_empty()
            && let Data::Association(map) = data
        {
            let mut keys = Vec::new();
            for (k, v) in Arc::unwrap_or_clone(map) {
                keys.push(k);
                if flags.contains('v') {
                    keys.push(v);
                }
            }
            data = Data::Array(keys);
        }
        let default_op = ["::=", ":-", ":=", ":?", ":+", "-", "=", "?", "+"]
            .into_iter()
            .find(|op| rest.starts_with(op));
        if let Some(op) = default_op {
            let empty = !set || op.starts_with(':') && data.length() == 0;
            let kind = op.as_bytes()[op.len() - 1];
            if op == "::=" || if kind == b'+' { !empty } else { empty } {
                let nested_mode = if split_words {
                    Mode::SplitOperand
                } else if mode == Mode::Argument && !suppress_split {
                    Mode::Argument
                } else {
                    Mode::ParameterOperand
                };
                let data_to_assign = if kind == b'=' && flags.contains('A') {
                    split_words = false;
                    Data::Array(
                        self.fields(
                            &rest[op.len()..],
                            fds,
                            if nested_mode == Mode::SplitOperand || suppress_split {
                                nested_mode
                            } else {
                                Mode::Argument
                            },
                        )?
                        .into_iter()
                        .map(|f| f.bytes)
                        .collect(),
                    )
                } else if matches!(kind, b'+' | b'-')
                    && !length
                    && flags.is_empty()
                    && getkeys.is_none()
                    && join.is_none()
                    && split.is_none()
                    && !explicitly_quoted
                {
                    // The selected word keeps its own quoting, even when the outer
                    // expansion enables GLOB_SUBST. An explicit ~ can override it.
                    split_words = false;
                    let parts = self.fields(&rest[op.len()..], fds, nested_mode)?;
                    let mut words: Vec<_> = parts.iter().map(|f| f.bytes.clone()).collect();
                    *operand_fields = Some(parts);
                    if words.len() <= 1 {
                        Data::Scalar(words.pop().unwrap_or_default())
                    } else {
                        Data::Array(words)
                    }
                } else {
                    Data::Scalar(self.scalar(&rest[op.len()..], fds)?)
                };
                if kind == b'?' {
                    let bytes = data_to_assign.scalar();
                    let message = if bytes.is_empty() {
                        "parameter not set".into()
                    } else {
                        String::from_utf8_lossy(&bytes)
                    };
                    if !self.options.contains("interactive") {
                        self.jump = Some(Jump::Exit);
                    }
                    return Err(Fault::error(format!("{name}: {message}")));
                }
                data = data_to_assign;
                if kind == b'=' {
                    self.assign(target, data.clone(), false, fds)?;
                    // zsh reads the result back through the parameter after
                    // assignment, including the selected slice of an array.
                    let (base, sub) = target
                        .split_once('[')
                        .map_or((target, None), |(base, sub)| (base, sub.strip_suffix(']')));
                    if let Some(stored) = self.get(base)
                        && (matches!(stored, Data::Scalar(_)) || flags.contains('A'))
                    {
                        data = if let Some(sub) = sub {
                            self.subscript(stored, sub, fds)?.unwrap_or_default()
                        } else {
                            stored
                        };
                    }
                }
            } else if kind == b'+' {
                data = Data::default();
            }
        } else if let Some(n) = rest.strip_prefix(":|").or_else(|| rest.strip_prefix(":*")) {
            let values = self.get(n).map(Data::fields).unwrap_or_default();
            let fields = if !set {
                vec![]
            } else if explicitly_quoted && !separate && !length {
                vec![data.scalar()]
            } else {
                data.fields()
            };
            data = Data::Array(
                fields
                    .into_iter()
                    .filter(|v| values.contains(v) == rest.starts_with(":*"))
                    .collect(),
            );
        } else if rest.starts_with(":gs")
            || rest.starts_with(":fs")
            || rest.starts_with(":s") && rest.len() > 2
        {
            let mut modifiers = rest;
            let array = matches!(data, Data::Array(_));
            let mut fields = data.fields();
            while let Some(raw) = modifiers.strip_prefix(':') {
                let (sub, tail) = modifiers::Substitution::parse(raw)?;
                sub.apply(self, &mut fields, fds, false)?;
                modifiers = tail;
            }
            if !modifiers.is_empty() {
                return Err(Fault::error("unrecognized modifier"));
            }
            data = if array {
                Data::Array(fields)
            } else {
                Data::Scalar(fields.concat())
            };
        } else if let Some(raw) = rest.strip_prefix(":/") {
            let (pattern, repl) = self.parameter_pattern(raw, fds, PatternUse::Replacement)?;
            let pattern = self.compile_pattern(&pattern)?;
            let array = matches!(data, Data::Array(_));
            let mut fields = data.fields();
            for value in &mut fields {
                let subject = pattern::Subject::new(value);
                if self
                    .match_at(&pattern, &subject, 0, pattern::End::Full, fds)?
                    .is_some()
                {
                    *value = self.scalar(repl, fds)?;
                }
            }
            data = if array {
                Data::Array(fields)
            } else {
                Data::Scalar(fields.concat())
            };
        } else if let Some(pat) = rest.strip_prefix(":#") {
            let p = self.pattern_argument(pat, fds)?;
            let p = self.compile_pattern(&p)?;
            let array = matches!(data, Data::Array(_));
            let mut selected = Vec::new();
            for value in data.fields() {
                if self.match_pattern(&p, &value, fds)? == flags.contains('M') {
                    selected.push(value);
                }
            }
            data = if array {
                Data::Array(selected)
            } else {
                Data::Scalar(selected.concat())
            };
        } else if rest.starts_with(':')
            && rest[1..]
                .split(':')
                .all(|m| matches!(m, "P" | "A" | "a" | "h" | "t" | "r" | "e"))
        {
            let array = matches!(data, Data::Array(_));
            let mut values = data.fields();
            for v in &mut values {
                let mut p = PathBuf::from(word::native(v)?);
                for m in rest[1..].split(':') {
                    p = match m {
                        "P" | "a" | "A" => {
                            let full = self.cwd.join(&p);
                            if matches!(m, "A" | "P") {
                                platform::physical_path(&full).unwrap_or(full)
                            } else {
                                full
                            }
                        }
                        "h" => p
                            .parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .unwrap_or(if p.has_root() {
                                &p
                            } else {
                                std::path::Path::new(".")
                            })
                            .into(),
                        "t" => p.file_name().unwrap_or_default().into(),
                        "e" => p.extension().unwrap_or_default().into(),
                        _ => {
                            p.set_extension("");
                            p
                        }
                    };
                }
                *v = p.as_os_str().as_encoded_bytes().to_vec();
                #[cfg(windows)]
                v.iter_mut()
                    .filter(|b| **b == b'\\')
                    .for_each(|b| *b = b'/');
            }
            data = if array {
                Data::Array(values)
            } else {
                Data::Scalar(values.concat())
            };
        } else if let Some(offset) = rest.strip_prefix(':') {
            let (off, len) = offset
                .split_once(':')
                .map_or((offset, None), |(o, l)| (o, Some(l)));
            let off = self.scalar(off, fds)?;
            let offset = self.math(&String::from_utf8_lossy(&off))?.integer();
            let scalar = matches!(data, Data::Scalar(_));
            let fields = if scalar {
                params::characters(&data.scalar())
            } else {
                data.fields()
            };
            let size = fields.len() as i64;
            let start = if offset < 0 {
                size.saturating_add(offset)
            } else {
                offset
            }
            .clamp(0, size);
            let stop = if let Some(l) = len {
                if l.is_empty() {
                    return Err(Fault::error("unrecognized modifier"));
                }
                let l = self.scalar(l, fds)?;
                let n = self.math(&String::from_utf8_lossy(&l))?.integer();
                if n < 0 {
                    size.saturating_add(n)
                } else {
                    start.saturating_add(n)
                }
            } else {
                size
            };
            if stop < start {
                return Err(Fault::error(format!(
                    "substring expression: {stop} < {start}"
                )));
            }
            let slice = fields[start as usize..stop.min(size) as usize].to_vec();
            data = if scalar {
                Data::Scalar(slice.concat())
            } else {
                Data::Array(slice)
            };
        } else if rest.starts_with(['#', '%', '/']) {
            let op = rest.as_bytes()[0];
            let longest = rest.as_bytes().get(1) == Some(&op);
            let pat = &rest[1 + usize::from(longest)..];
            let anchor = if op == b'/' && pat.starts_with(['#', '%']) {
                Some(pat.as_bytes()[0])
            } else {
                None
            };
            let pat = &pat[usize::from(anchor.is_some())..];
            let (pat, repl) = self.parameter_pattern(
                pat,
                fds,
                if op == b'/' {
                    PatternUse::Replacement
                } else {
                    PatternUse::Word
                },
            )?;
            let pat = self.compile_pattern(&pat)?;
            if explicitly_quoted && !separate && !length && !matches!(data, Data::Scalar(_)) {
                data = Data::Scalar(data.fields().join(self.ifs().get(..1).unwrap_or_default()));
            }
            let scalar = matches!(&data, Data::Scalar(_));
            let mut values = data.fields();
            for value in &mut values {
                let subject = pattern::Subject::new(value);
                let count = subject.len();
                let replacement_end = if flags.contains('S') {
                    pattern::End::Shortest
                } else {
                    pattern::End::Longest
                };
                if let Some(anchor) = anchor {
                    let range = if anchor == b'#' {
                        self.match_at(&pat, &subject, 0, replacement_end, fds)?
                            .map(|end| 0..end)
                    } else {
                        let mut found = None;
                        for step in 0..=count {
                            let start = if flags.contains('S') {
                                count - step
                            } else {
                                step
                            };
                            if self
                                .match_at(&pat, &subject, start, pattern::End::Full, fds)?
                                .is_some()
                            {
                                found = Some(start..count);
                                break;
                            }
                        }
                        found
                    };
                    if let Some(range) = range {
                        *value = [
                            subject.slice(0..range.start),
                            &self.scalar(repl, fds)?,
                            subject.slice(range.end..count),
                        ]
                        .concat();
                    }
                } else if op == b'/' {
                    let mut out = vec![];
                    let mut i = 0;
                    let mut skip = occurrence - 1;
                    loop {
                        if let Some(end) = self.match_at(&pat, &subject, i, replacement_end, fds)? {
                            if skip > 0 {
                                skip -= 1;
                                if i == count {
                                    break;
                                }
                                let next = if longest { end.max(i + 1) } else { i + 1 };
                                out.extend(subject.slice(i..next));
                                i = next;
                                continue;
                            }
                            out.extend(self.scalar(repl, fds)?);
                            if !longest {
                                out.extend(subject.slice(end..count));
                                break;
                            }
                            if end > i {
                                i = end;
                                if i == count {
                                    break;
                                }
                                continue;
                            }
                        }
                        if i == count {
                            break;
                        }
                        out.extend(subject.slice(i..i + 1));
                        i += 1;
                        if i == count {
                            break;
                        }
                    }
                    *value = out;
                } else {
                    let substring = flags.contains('S');
                    let end = if op == b'%' && !substring {
                        pattern::End::Full
                    } else if longest {
                        pattern::End::Longest
                    } else {
                        pattern::End::Shortest
                    };
                    let last_start = if op == b'#' && !substring { 0 } else { count };
                    let reverse = op == b'%' && (substring || !longest);
                    let mut matched = None;
                    let mut remaining = if substring { occurrence } else { 1 };
                    for offset in 0..=last_start {
                        let start = if reverse { count - offset } else { offset };
                        if let Some(stop) = self.match_at(&pat, &subject, start, end, fds)? {
                            remaining -= 1;
                            if remaining == 0 {
                                matched = Some(start..stop);
                                break;
                            }
                        }
                    }
                    let span = matched.unwrap_or(0..0);
                    let mut parts = Vec::new();
                    if flags.contains('M') {
                        parts.push(subject.slice(span.clone()).to_vec());
                    }
                    if flags.contains('R') || !flags.contains(['M', 'B', 'E', 'N']) {
                        parts.push(
                            [subject.slice(0..span.start), subject.slice(span.end..count)].concat(),
                        );
                    }
                    for (flag, index) in [
                        ('B', span.start + 1),
                        ('E', span.end + 1),
                        ('N', span.len()),
                    ] {
                        if flags.contains(flag) {
                            parts.push(index.to_string().into_bytes());
                        }
                    }
                    *value = parts.join(&b' ');
                }
            }
            data = if scalar {
                Data::Scalar(values.concat())
            } else {
                Data::Array(values)
            };
        } else if !rest.is_empty() {
            return Err(Fault::error("bad substitution"));
        } else if !set && self.options.contains("nounset") {
            return Err(Fault::error(format!("{name}: parameter not set")));
        }
        if flags.contains('#') {
            let scalar = matches!(data, Data::Scalar(_));
            let mut values = data.fields();
            for v in &mut values {
                match self.math(&String::from_utf8_lossy(v)).map(|n| n.integer()) {
                    Ok(n) if n >= 0 => {
                        if self.options.contains("multibyte")
                            && n > 127
                            && let Some(c) = char::from_u32(n as u32)
                        {
                            *v = c.to_string().into_bytes();
                        } else {
                            *v = vec![n as u8];
                        }
                    }
                    Ok(n) if !flags.contains('X') => *v = vec![n as u8],
                    Ok(_) => return Err(Fault::error("character not in range")),
                    Err(e) if flags.contains('X') => return Err(e),
                    Err(_) => v.clear(),
                }
            }
            data = if scalar {
                Data::Scalar(values.concat())
            } else {
                Data::Array(values)
            };
        }
        let multibyte = self.options.contains("multibyte");
        let width_mode = if multibyte {
            flags.matches('m').count()
        } else {
            0
        };
        if length {
            let length = if let Some(flag) = flags.chars().rev().find(|c| matches!(c, 'w' | 'W')) {
                let ifs = self.ifs();
                data.fields()
                    .iter()
                    .map(|v| word_count(v, split.as_deref(), &ifs, flag == 'W'))
                    .sum()
            } else if flags.contains('c') || matches!(data, Data::Scalar(_)) {
                let bytes = data.scalar();
                if multibyte {
                    measured_width(&padding_chars(&bytes, true), width_mode)
                } else {
                    bytes.len()
                }
            } else {
                data.length()
            };
            return Ok(Data::Scalar(length.to_string().into_bytes()));
        }
        if flags.contains('t') {
            let param = self.current(name);
            let kind = match data {
                Data::Association(_) => "association",
                Data::Array(_) => "array",
                _ => match param.number {
                    params::Numeric::None => "scalar",
                    params::Numeric::Integer(_) => "integer",
                    _ => "float",
                },
            };
            let mut text = kind.to_owned();
            if self.scopes.iter().any(|s| s.contains_key(name)) {
                text.push_str("-local");
            }
            if param.tied_to.is_some() {
                text.push_str("-tied");
            }
            if param.exported {
                text.push_str("-export");
            }
            if param.unique {
                text.push_str("-unique");
            }
            return Ok(Data::Scalar(text.into_bytes()));
        }
        if matches!(&data, Data::Association(_))
            && !quoted
            && !split_words
            && split.is_none()
            && join.is_none()
            && flags.chars().all(|f| f == 'P')
        {
            return Ok(data);
        }
        // A single-word context joins arrays, but never performs the explicit
        // field splitting that would discard delimiters and empty fields.
        if mode != Mode::Argument {
            split = None;
        }
        let mut array = !matches!(data, Data::Scalar(_)) && join.is_none()
            || split.is_some()
            || flags.contains('z')
            || split_words;
        let mut fields = match data {
            Data::Association(map) if flags.contains('k') => {
                let mut v = vec![];
                for (key, value) in Arc::unwrap_or_clone(map) {
                    v.push(key);
                    if flags.contains('v') {
                        v.push(value);
                    }
                }
                v
            }
            v => v.fields(),
        };
        if let Some(key_flags) = &getkeys {
            for field in &mut fields {
                let mut decoded = Vec::new();
                output::decode_escapes(
                    field,
                    &mut decoded,
                    output::EscapeMode::Parameter(key_flags),
                );
                *field = decoded;
            }
        }
        if flags.contains('z') {
            let mut words = vec![];
            for value in fields {
                let source = zeta_parse::decode_source(&value);
                for word in zeta_parse::parameter_words(&source, &lex_flags) {
                    words.push(word::bytes(word, source.encoding()));
                }
            }
            fields = words;
            separate = true;
        }
        if let Some(sep) = join {
            fields = vec![fields.join(sep.as_slice())];
        }
        if let Some(sep) = split {
            separate = true;
            if !flags.contains('@') {
                fields = vec![fields.join(self.ifs().get(..1).unwrap_or_default())];
            }
            fields = fields
                .into_iter()
                .flat_map(|s| {
                    if sep.is_empty() {
                        return params::characters(&s);
                    }
                    let mut start = 0;
                    let mut out = vec![];
                    while let Some(pos) = s[start..].windows(sep.len()).position(|w| w == sep) {
                        out.push(s[start..start + pos].to_vec());
                        start += pos + sep.len();
                    }
                    out.push(s[start..].to_vec());
                    out
                })
                .collect();
            if !flags.contains('@') {
                fields.retain(|s| !s.is_empty());
            }
        } else if split_words {
            fields = fields.iter().flat_map(|v| self.split_fields(v)).collect();
            if keep_empty_split && fields.is_empty() {
                fields.push(Vec::new());
            }
        }
        if flags.contains('e') {
            let mut expanded = Vec::new();
            for field in fields {
                let nested_mode = if quoted { Mode::Scalar } else { Mode::Argument };
                let words = self.fields(&String::from_utf8_lossy(&field), fds, nested_mode)?;
                array |= words.len() != 1;
                expanded.extend(words.into_iter().map(|word| word.bytes));
            }
            fields = expanded;
        }
        for field in &mut fields {
            if flags.contains('b') {
                *field = field
                    .iter()
                    .flat_map(|&b| {
                        pattern::META
                            .contains(&b)
                            .then_some(b'\\')
                            .into_iter()
                            .chain([b])
                    })
                    .collect();
            }
            if flags.contains('%') {
                let text = String::from_utf8_lossy(field);
                *field = if flags.matches('%').count() > 1 {
                    self.expand_prompt(text.into_owned(), fds)
                } else {
                    self.expand_prompt_percent(&text)
                }
                .into_bytes();
            }
            if flags.contains('C') {
                let mut out = Vec::new();
                let mut start = true;
                for chunk in field.utf8_chunks() {
                    for c in chunk.valid().chars() {
                        if c.is_alphanumeric() {
                            let letter = if start {
                                c.to_uppercase().next()
                            } else {
                                c.to_lowercase().next()
                            };
                            out.extend(letter.unwrap_or(c).encode_utf8(&mut [0; 4]).bytes());
                            start = false;
                        } else {
                            out.extend(c.encode_utf8(&mut [0; 4]).bytes());
                            if c.is_control()
                                || unicode_width::UnicodeWidthChar::width(c) != Some(0)
                            {
                                start = true;
                            }
                        }
                    }
                    if !chunk.invalid().is_empty() {
                        out.extend(chunk.invalid());
                        start = true;
                    }
                }
                *field = out;
            }
            if flags.contains('U') {
                *field = String::from_utf8_lossy(field).to_uppercase().into_bytes();
            }
            if flags.contains('L') {
                *field = String::from_utf8_lossy(field).to_lowercase().into_bytes();
            }
            if flags.contains('Q') {
                *field = unquote(field, flags.contains('X'))?;
            }
            if flags.contains('V') {
                let mut visible = vec![];
                for ch in params::characters(field) {
                    if ch.len() > 1 {
                        visible.extend(ch);
                        continue;
                    }
                    let mut b = ch[0];
                    if b >= 128 {
                        visible.extend(b"\\M-");
                        b -= 128;
                    }
                    if b < 32 || b == 127 {
                        visible.extend([b'^', if b == 127 { b'?' } else { b + 64 }]);
                    } else {
                        visible.push(b);
                    }
                }
                *field = visible;
            }
            if flags.contains("q+") {
                *field = display_quoted(
                    field,
                    self.options.contains("extendedglob"),
                    self.options.contains("rcquotes"),
                );
            } else if flags.contains("qqqq") {
                *field = dollar_quote(field, false);
            } else if flags.contains("qqq") {
                let mut quoted = vec![b'"'];
                for &b in field.iter() {
                    if b"\\\"\x60$".contains(&b) || b == b'!' && self.options.contains("banghist") {
                        quoted.push(b'\\');
                    }
                    quoted.push(b);
                }
                quoted.push(b'"');
                *field = quoted;
            } else if flags.contains("q-") {
                *field = minimal_quotes(field, self.options.contains("extendedglob"));
            } else if flags.contains("qq") {
                let mut single = vec![b'\''];
                for &b in field.iter() {
                    if b == b'\'' {
                        single.extend(b"'\\''");
                    } else {
                        single.push(b);
                    }
                }
                single.push(b'\'');
                *field = single;
            } else if flags.contains('q') {
                *field = quote_parameter(field, self.options.contains("extendedglob"));
            }
        }
        if left_pad.is_some() || right_pad.is_some() {
            for field in &mut fields {
                let text = padding_chars(field, multibyte);
                let text_width = measured_width(&text, width_mode);
                let width = left_pad.as_ref().map_or(0, |p| p.width)
                    + right_pad.as_ref().map_or(0, |p| p.width);
                if text_width == width {
                    continue;
                }
                let left_width = if left_pad.is_some() && right_pad.is_some() {
                    text_width / 2
                } else if left_pad.is_some() {
                    text_width
                } else {
                    0
                };
                let middle = match (&left_pad, &right_pad) {
                    (_, None) => text.len(),
                    (Some(pad), _) if pad.width < left_width => {
                        let skip = padding_end(&text, left_width - pad.width, width_mode);
                        skip + padding_end(&text[skip..], pad.width, width_mode)
                    }
                    _ => padding_end(&text, left_width, width_mode),
                };
                field.clear();
                if let Some(pad) = &left_pad {
                    pad.append(field, &text[..middle], left_width, true, width_mode)?;
                }
                if let Some(pad) = &right_pad {
                    pad.append(
                        field,
                        &text[middle..],
                        text_width - left_width,
                        false,
                        width_mode,
                    )?;
                }
            }
        }
        if flags.contains('u') {
            let mut seen = HashSet::new();
            fields.retain(|f| seen.insert(f.clone()));
        }
        if flags.contains(['o', 'O']) {
            if flags.contains('n') {
                fields.sort_by(|a, b| {
                    match (
                        std::str::from_utf8(a)
                            .ok()
                            .and_then(|v| v.parse::<i64>().ok()),
                        std::str::from_utf8(b)
                            .ok()
                            .and_then(|v| v.parse::<i64>().ok()),
                    ) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        _ => a.cmp(b),
                    }
                });
            } else if flags.contains('i') {
                fields.sort_by_cached_key(|s| s.to_ascii_lowercase());
            } else if !flags.contains('a') {
                fields.sort();
            }
            if flags.contains('O') {
                fields.reverse();
            }
        }
        if quoted && !separate {
            let sep = self.get("IFS").map_or_else(
                || b" ".to_vec(),
                |d| d.scalar().into_iter().take(1).collect(),
            );
            return Ok(Data::Scalar(fields.join(sep.as_slice())));
        }
        Ok(if array {
            Data::Array(fields)
        } else {
            Data::Scalar(fields.concat())
        })
    }
}
fn word_count(value: &[u8], separator: Option<&[u8]>, ifs: &[u8], count_empty: bool) -> usize {
    if let Some(sep) = separator {
        if sep.is_empty() {
            return params::characters(value).len().max(1);
        }
        let mut count = 1;
        let mut tail = value;
        while let Some(end) = tail.windows(sep.len()).position(|v| v == sep) {
            count += usize::from(end != 0 || count_empty);
            tail = &tail[end + sep.len()..];
        }
        return count;
    }
    let delimiters = params::characters(ifs);
    let chars = params::characters(value);
    let mut count = 0;
    let mut in_word = false;
    let mut after_nonwhite = false;
    for ch in &chars {
        if delimiters.contains(ch) {
            let whitespace = !count_empty
                && matches!(ch.as_slice(), b" " | b"\t" | b"\n")
                && !delimiters
                    .windows(2)
                    .any(|pair| pair[0] == *ch && pair[1] == *ch);
            if !whitespace {
                count += usize::from(count == 0 || after_nonwhite);
                after_nonwhite = true;
            }
            in_word = false;
        } else {
            count += usize::from(!in_word);
            in_word = true;
            after_nonwhite = false;
        }
    }
    count + usize::from(after_nonwhite)
}

fn unquote(s: &[u8], strict: bool) -> Result<Vec<u8>> {
    let mut out = vec![];
    let mut quote = None;
    let mut i = 0;
    while let Some(&c) = s.get(i) {
        i += 1;
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && c == b'$' && s.get(i) == Some(&b'\'') {
            i += 1;
            let start = i;
            while i < s.len() && s[i] != b'\'' {
                if s[i] == b'\\' && i + 1 < s.len() {
                    i += 1;
                }
                i += 1;
            }
            if strict && i == s.len() {
                return Err(Fault::error("unmatched '"));
            }
            let source = zeta_lex::decode_source(&s[start..i]);
            out.extend(zeta_lex::heredoc::dollar_quoted_bytes(
                &source,
                source.encoding(),
            ));
            i += usize::from(i < s.len());
        } else if quote.is_none() && matches!(c, b'\'' | b'"') {
            quote = Some(c);
        } else if c == b'\\'
            && let Some(&next) = s.get(i)
            && (quote.is_none() || quote == Some(b'"') && b"$`\"\\\n".contains(&next))
        {
            if next != b'\n' {
                out.push(next);
            }
            i += 1;
        } else {
            out.push(c);
        }
    }
    if strict && let Some(q) = quote {
        return Err(Fault::error(format!("unmatched {}", char::from(q))));
    }
    Ok(out)
}

pub fn field_ranges(s: &[u8], ifs: &[u8], escaped: &[bool]) -> Vec<std::ops::Range<usize>> {
    let delimiters = params::characters(ifs);
    let sep = |i: usize| {
        delimiters
            .iter()
            .find(|d| {
                s[i..].starts_with(d) && !(i..i + d.len()).any(|j| escaped.get(j) == Some(&true))
            })
            .map_or(0, Vec::len)
    };
    let white = |i| i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n') && sep(i) == 1;
    let mut fields = vec![];
    let mut i = 0;
    while white(i) {
        i += 1;
    }
    while i < s.len() {
        let start = i;
        while i < s.len() && sep(i) == 0 {
            i += 1;
        }
        fields.push(start..i);
        while white(i) {
            i += 1;
        }
        let width = sep(i);
        if width != 0 {
            i += width;
            while white(i) {
                i += 1;
            }
        }
    }
    fields
}
