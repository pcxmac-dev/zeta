// Follows zsh Src/builtin.c (bin_print, BIN_ECHO) and Src/utils.c
// (getkeystring). Paul Falstad's zsh notice applies; see LICENSE.md.
use crate::{Data, Descriptors, Fault, Result, Shell, expansion, platform};
use std::io::Write;

fn expand_tabs(
    bytes: &[u8],
    width: usize,
    all: bool,
    column: &mut usize,
    out: &mut Vec<u8>,
) -> Result<()> {
    let mut leading = true;
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c == '\t' {
                let spaces = width - *column % width;
                if all || leading {
                    out.try_reserve(spaces)
                        .map_err(|_| Fault::error("print output too large"))?;
                    out.extend(std::iter::repeat_n(b' ', spaces));
                } else {
                    out.push(b'\t');
                }
                *column += spaces;
            } else {
                out.extend(c.encode_utf8(&mut [0; 4]).bytes());
                leading = matches!(c, '\n' | '\r');
                if leading {
                    *column = 0;
                } else {
                    *column += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                }
            }
        }
        if !chunk.invalid().is_empty() {
            out.extend(chunk.invalid());
            *column += chunk.invalid().len();
            leading = false;
        }
    }
    Ok(())
}

pub(crate) fn output(echo: bool, mut args: &[Vec<u8>]) -> Result<Vec<u8>> {
    let (mut no_newline, mut raw, mut lines, mut escape) = (false, false, false, false);
    while let Some((arg, tail)) = args.split_first() {
        if arg == b"-" || !echo && arg == b"--" {
            args = tail;
            break;
        }
        let Some(flags) = arg.strip_prefix(b"-") else {
            break;
        };
        if flags.first().is_some_and(u8::is_ascii_digit) {
            break;
        }
        let valid = if echo { b"neE" } else { b"rnl" };
        if !flags.iter().all(|f| valid.contains(f)) {
            if echo {
                break;
            }
            return Err(Fault::unsupported(format!(
                "print option {}",
                String::from_utf8_lossy(arg)
            )));
        }
        for flag in flags {
            match flag {
                b'n' => no_newline = true,
                b'r' | b'E' => raw = true,
                b'l' => lines = true,
                b'e' => escape = true,
                _ => unreachable!(),
            }
        }
        args = tail;
    }
    let mut bytes = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            bytes.push(if lines { b'\n' } else { b' ' });
        }
        if raw && !escape {
            bytes.extend_from_slice(arg);
        } else if escapes(arg, &mut bytes, echo) {
            return Ok(bytes);
        }
    }
    if !no_newline {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

pub(super) fn escapes(arg: &[u8], out: &mut Vec<u8>, echo: bool) -> bool {
    decode_escapes(
        arg,
        out,
        if echo {
            EscapeMode::Echo
        } else {
            EscapeMode::Print
        },
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EscapeMode<'a> {
    Print,
    Echo,
    PercentB,
    Parameter(&'a [u8]),
}

pub(super) fn decode_escapes(arg: &[u8], out: &mut Vec<u8>, mode: EscapeMode<'_>) -> bool {
    let echo = mode == EscapeMode::Echo;
    let flags = if let EscapeMode::Parameter(flags) = mode {
        Some(flags)
    } else {
        None
    };
    let octal = flags.map_or(!echo, |f| f.contains(&b'o'));
    let emacs = flags.map_or(!echo, |f| f.contains(&b'e'));
    let mut chars = arg.iter().copied().peekable();
    let (mut control, mut meta) = (false, false);
    while let Some(c) = chars.next() {
        if c == b'^'
            && !control
            && flags.is_some_and(|f| f.contains(&b'c'))
            && chars.peek().is_some()
        {
            control = true;
            continue;
        }
        let byte = if c != b'\\' {
            c
        } else {
            let Some(c) = chars.next() else {
                out.push(b'\\');
                break;
            };
            match c {
                b'a' => 7,
                b'b' => 8,
                b'c' if flags.is_none() => return true,
                b'e' => 27,
                b'E' if !echo => 27,
                b'f' => 12,
                b'n' => 10,
                b'r' => 13,
                b't' => 9,
                b'v' => 11,
                b'\\' => 92,
                b'C' | b'M' if emacs => {
                    chars.next_if_eq(&b'-');
                    if c == b'C' {
                        control = true;
                    } else {
                        meta = true;
                    }
                    continue;
                }
                b'0'..=b'7' | b'x' | b'u' | b'U' if octal || !matches!(c, b'1'..=b'7') => {
                    let (radix, max, mut n) = match c {
                        b'x' => (16, 2, 0),
                        b'u' => (16, 4, 0),
                        b'U' => (16, 8, 0),
                        _ if !octal || mode == EscapeMode::PercentB && c == b'0' => (8, 3, 0),
                        _ => (8, 2, u32::from(c - b'0')),
                    };
                    for _ in 0..max {
                        let Some(d) = chars.peek().and_then(|&c| char::from(c).to_digit(radix))
                        else {
                            break;
                        };
                        n = n * radix + d;
                        chars.next();
                    }
                    if matches!(c, b'u' | b'U') {
                        out.extend_from_slice(
                            char::from_u32(n)
                                .unwrap_or(char::REPLACEMENT_CHARACTER)
                                .encode_utf8(&mut [0; 4])
                                .as_bytes(),
                        );
                        continue;
                    }
                    n as u8
                }
                _ => {
                    if echo || flags.is_some() {
                        out.push(b'\\');
                    }
                    c
                }
            }
        };
        let byte = if control {
            if byte == b'?' { 127 } else { byte & 0x9f }
        } else {
            byte
        };
        out.push(if meta { byte | 128 } else { byte });
        control = false;
        meta = false;
    }
    false
}

fn format_position(fmt: &[u8], i: &mut usize, available: usize) -> Result<Option<usize>> {
    let start = *i;
    let digits = fmt[start..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 || fmt.get(start + digits) != Some(&b'$') {
        return Ok(None);
    }
    let text = std::str::from_utf8(&fmt[start..start + digits]).unwrap();
    let n = text.parse::<usize>().unwrap_or(usize::MAX);
    if n == 0 || n > available {
        return Err(Fault {
            builtin: Some("printf"),
            ..Fault::error(format!("{text}: argument specifier out of range"))
        });
    }
    *i = start + digits + 1;
    Ok(Some(n - 1))
}
fn general_float(f: f64, precision: usize, alternate: bool, upper: bool) -> String {
    let precision = precision.max(1);
    let scientific = format!("{:.*e}", precision - 1, f);
    let (mantissa, e) = scientific.split_once('e').unwrap();
    let exp = e.parse::<i32>().unwrap();
    let compact = |s: String| {
        if !alternate && s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s
        }
    };
    if exp < -4 || exp >= precision as i32 {
        format!(
            "{}{}{exp:+03}",
            compact(mantissa.into()),
            if upper { 'E' } else { 'e' }
        )
    } else {
        compact(format!("{:.*}", (precision as i32 - 1 - exp) as usize, f))
    }
}
impl Shell<'_> {
    pub fn print_formatted(
        &mut self,
        name: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let mut fd = 1;
        let mut explicit_fd = false;
        let mut prompt = false;
        let mut coprocess = None;
        let mut mode = vec![];
        let mut fmt = None;
        let mut sort = false;
        let mut reverse = false;
        let mut insensitive = false;
        let mut nul = false;
        let mut columns = None;
        let mut tab_stops = None;
        let mut across = false;
        let mut abbreviate = false;
        let mut pattern = None;
        let mut destination = None;
        let mut history = false;
        let mut editor_stack = false;
        let mut status = 0;
        if name == "printf" {
            if let [flag, key, rest @ ..] = args
                && flag == b"-v"
            {
                destination = Some(key);
                args = rest;
            }
            if args.first().is_some_and(|a| a == b"--") {
                args = &args[1..];
            }
            let (f, a) = args
                .split_first()
                .ok_or_else(|| Fault::error("format string required"))?;
            fmt = Some(f.as_slice());
            args = a;
        } else {
            while let Some((arg, tail)) = args.split_first() {
                if arg.starts_with(b"-") && arg.iter().all(|&c| c == b'-') {
                    args = tail;
                    break;
                }
                let Some(flags) = arg.strip_prefix(b"-") else {
                    break;
                };
                if flags.first().is_some_and(u8::is_ascii_digit) {
                    break;
                }
                args = tail;
                for (i, &flag) in flags.iter().enumerate() {
                    match flag {
                        b'n' | b'l' | b'r' => mode.push(flag),
                        b'R' => mode.push(b'r'),
                        b'p' => coprocess = Some(self.coprocess_fd(true)?),
                        b'N' => nul = true,
                        b'a' => across = true,
                        b'C' | b'x' | b'X' => {
                            let mut count = &flags[i + 1..];
                            if count.is_empty() {
                                let (v, t) = args.split_first().ok_or_else(|| {
                                    Fault::error(format!("argument expected: -{}", flag as char))
                                })?;
                                count = v;
                                args = t;
                            }
                            if flag == b'C' {
                                columns = Some(count);
                            } else if flag == b'X' || tab_stops.is_none() {
                                tab_stops = Some((count, flag == b'X'));
                            }
                            break;
                        }
                        b's' => history = true,
                        b'z' => editor_stack = true,
                        b'o' => sort = true,
                        b'O' => {
                            sort = true;
                            reverse = true;
                        }
                        b'i' => insensitive = true,
                        b'D' => abbreviate = true,
                        b'P' => prompt = true,
                        b'u' => {
                            coprocess = None;
                            explicit_fd = true;
                            let remaining = &flags[i + 1..];
                            let digits = if !remaining.is_empty() {
                                remaining
                            } else {
                                let (v, t) = args
                                    .split_first()
                                    .ok_or_else(|| Fault::error("descriptor required"))?;
                                args = t;
                                v
                            };
                            fd = std::str::from_utf8(digits)
                                .ok()
                                .and_then(|v| v.parse().ok())
                                .ok_or_else(|| Fault {
                                    builtin: Some("print"),
                                    ..Fault::error(format!(
                                        "number expected after -u: {}",
                                        String::from_utf8_lossy(digits)
                                    ))
                                })?;
                            break;
                        }
                        b'f' | b'm' | b'v' => {
                            let (v, t) = args.split_first().ok_or_else(|| Fault {
                                builtin: Some("print"),
                                ..Fault::error(format!("argument expected: -{}", flag as char))
                            })?;
                            args = t;
                            if flag == b'f' {
                                fmt = Some(v.as_slice());
                            } else if flag == b'v' {
                                destination = Some(v);
                            } else {
                                pattern = Some(v);
                            }
                        }
                        _ => {
                            return Err(Fault::unsupported(format!(
                                "print option -{}",
                                flag as char
                            )));
                        }
                    }
                }
            }
        }
        let mut values = args.to_vec();
        if let Some(p) = pattern {
            let pattern = self.compile_pattern(p)?;
            values.retain(|s| pattern.matches(s));
            if values.is_empty() {
                return Ok(0);
            }
        }
        if sort {
            if insensitive {
                values.sort_by_key(|s| s.to_ascii_lowercase());
            } else {
                values.sort();
            }
            if reverse {
                values.reverse();
            }
        }
        if explicit_fd && coprocess.is_none() && platform::file(fds, fd).is_err() {
            return Err(Fault {
                builtin: Some("print"),
                ..Fault::error(format!("bad file number: {fd}"))
            });
        }
        if prompt {
            for value in &mut values {
                if !mode.contains(&b'r') {
                    let mut decoded = vec![];
                    escapes(value, &mut decoded, false);
                    *value = decoded;
                }
                *value = self
                    .expand_prompt(String::from_utf8_lossy(value).into_owned(), fds)
                    .into_bytes();
            }
            mode.push(b'r');
        }
        if abbreviate {
            self.abbreviate_home(&mut values);
        }
        if history && fmt.is_none() {
            if !mode.contains(&b'r') {
                for v in &mut values {
                    let mut decoded = vec![];
                    escapes(v, &mut decoded, false);
                    *v = decoded;
                }
            }
            self.history_settings()?;
            let event = self.history.inject_words(&values);
            if event == self.active_event {
                self.active_event = None;
            }
            return Ok(0);
        }
        let mode_no_newline = mode.contains(&b'n');
        let bytes = if let Some(fmt) = fmt {
            let mut bytes = vec![];
            let result = self.printf(fmt, &values, fds, &mut bytes);
            if let Ok(code) = result {
                status = code;
            } else if let Err(e) = result {
                if destination.is_none() {
                    coprocess
                        .as_deref()
                        .map_or_else(|| platform::file(fds, fd), Ok)?
                        .write_all(&bytes)?;
                }
                return Err(e);
            }
            bytes
        } else if let Some(count) = columns {
            let count = String::from_utf8_lossy(count);
            let cols = count
                .parse::<i32>()
                .map_err(|_| Fault::error(format!("number expected after -C: {count}")))?;
            if cols <= 0 {
                return Err(Fault::error(format!("invalid number of columns: {count}")));
            }
            for value in &mut values {
                if !mode.contains(&b'r') {
                    let mut decoded = vec![];
                    escapes(value, &mut decoded, false);
                    *value = decoded;
                }
            }
            let widths: Vec<_> = values
                .iter()
                .map(|v| unicode_width::UnicodeWidthStr::width(String::from_utf8_lossy(v).as_ref()))
                .collect();
            let cols = cols as usize;
            let rows = values.len().div_ceil(cols);
            let width = widths
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    if across {
                        i % cols + 1 < cols
                    } else {
                        i / rows + 1 < cols
                    }
                })
                .map(|(_, w)| *w)
                .max()
                .unwrap_or(0)
                + 2;
            let mut out = Vec::new();
            for row in 0..rows {
                for col in 0..cols {
                    let i = if across {
                        row * cols + col
                    } else {
                        col * rows + row
                    };
                    let Some(v) = values.get(i) else { break };
                    out.extend(v);
                    if col + 1 < cols && (across || i + rows < values.len()) {
                        out.extend(std::iter::repeat_n(b' ', width - widths[i]));
                    }
                }
                out.push(if nul { 0 } else { b'\n' });
            }
            out
        } else if let Some((width, all)) = tab_stops {
            let width = String::from_utf8_lossy(width);
            let width = width
                .parse::<i32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    Fault::error(format!("positive integer expected after -x: {width}"))
                })? as usize;
            let mut column = 0;
            let mut out = Vec::new();
            let mut terminated = false;
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    if mode.contains(&b'l') {
                        out.push(b'\n');
                        column = 0;
                    } else if nul {
                        out.push(0);
                    } else {
                        out.push(b' ');
                        column += 1;
                    }
                }
                let mut decoded = Vec::new();
                let bytes = if mode.contains(&b'r') {
                    value
                } else {
                    terminated = escapes(value, &mut decoded, false);
                    &decoded
                };
                expand_tabs(bytes, width, all, &mut column, &mut out)?;
                if terminated {
                    break;
                }
            }
            if !mode_no_newline && !terminated {
                out.push(if nul { 0 } else { b'\n' });
            }
            out
        } else if nul {
            let mut out = vec![];
            for arg in &values {
                if mode.contains(&b'r') {
                    out.extend(arg);
                } else if escapes(arg, &mut out, false) {
                    break;
                }
                out.push(0);
            }
            if mode.contains(&b'n') {
                out.pop();
            }
            out
        } else {
            let mut argv = vec![];
            if !mode.is_empty() {
                mode.insert(0, b'-');
                argv.push(mode);
            }
            argv.push(b"--".into());
            argv.extend(values);
            output(false, &argv)?
        };
        if history {
            self.history_settings()?;
            let event = self.history.inject(&bytes);
            if event == self.active_event {
                self.active_event = None;
            }
        } else if editor_stack || destination.is_some() {
            let mut v = bytes;
            if fmt.is_none() && !mode_no_newline && v.last() == Some(&b'\n') {
                v.pop();
            }
            if editor_stack {
                let cursor = String::from_utf8_lossy(&v).chars().count();
                self.line_stack().push((v, cursor));
            } else if let Some(key) = destination {
                self.assign(&String::from_utf8_lossy(key), Data::Scalar(v), false, fds)?;
            }
        } else if let Ok(mut out) = coprocess
            .as_deref()
            .map_or_else(|| platform::file(fds, fd), Ok)
        {
            out.write_all(&bytes)?;
        } else if !bytes.is_empty()
            && self
                .permanent_fds
                .get(&fd)
                .is_some_and(|(_, file)| file.is_none())
        {
            self.report_at(
                Fault::error("write error: bad file descriptor"),
                fds,
                self.line,
            );
        }
        Ok(status)
    }
    fn printf(
        &mut self,
        fmt: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
        out: &mut Vec<u8>,
    ) -> Result<i32> {
        let mut status = 0;
        let mut offset = 0;
        loop {
            let begin = out.len();
            let mut i = 0;
            let mut next = 0;
            let mut used = 0;
            let remaining = &args[offset..];
            while i < fmt.len() {
                if fmt[i] != b'%' {
                    let n = fmt[i..]
                        .iter()
                        .position(|&b| b == b'%')
                        .unwrap_or(fmt.len() - i);
                    if escapes(&fmt[i..i + n], out, false) {
                        return Ok(status);
                    }
                    i += n;
                    continue;
                }
                i += 1;
                if fmt.get(i) == Some(&b'%') {
                    out.push(b'%');
                    i += 1;
                    continue;
                }
                let position = format_position(fmt, &mut i, remaining.len())?;
                let mut flags = vec![];
                while fmt.get(i).is_some_and(|b| b"-+0 #'".contains(b)) {
                    flags.push(fmt[i]);
                    i += 1;
                }
                let mut size = |i: &mut usize| -> Result<i64> {
                    if fmt.get(*i) == Some(&b'*') {
                        *i += 1;
                        let field = format_position(fmt, i, remaining.len())?.unwrap_or(next);
                        next = field + 1;
                        used = used.max(field + 1);
                        let value = remaining.get(field).map_or(&[][..], Vec::as_slice);
                        return self
                            .math(&String::from_utf8_lossy(value))
                            .map(|v| v.integer());
                    }
                    let start = *i;
                    while fmt.get(*i).is_some_and(u8::is_ascii_digit) {
                        *i += 1;
                    }
                    Ok(std::str::from_utf8(&fmt[start..*i])
                        .unwrap()
                        .parse()
                        .unwrap_or(0))
                };
                let width = size(&mut i)?;
                let precision = if fmt.get(i) == Some(&b'.') {
                    i += 1;
                    usize::try_from(size(&mut i)?).ok()
                } else {
                    None
                };
                if width.unsigned_abs() > 1_000_000 || precision.is_some_and(|p| p > 1_000_000) {
                    return Err(Fault::error("format width or precision too large"));
                }
                let spec = *fmt.get(i).filter(|&&c| c != 0).ok_or_else(|| Fault {
                    builtin: Some("printf"),
                    ..Fault::error("%: invalid directive")
                })?;
                i += 1;
                let field = position.unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                used = used.max(field + 1);
                let arg = remaining.get(field).map_or(&[][..], Vec::as_slice);
                let mut stop = false;
                let mut text = match spec {
                    b's' => arg.to_vec(),
                    b'q' => expansion::quote_bytes(arg),
                    b'b' => {
                        let mut out = vec![];
                        stop = decode_escapes(arg, &mut out, EscapeMode::PercentB);
                        out
                    }
                    b'c' => vec![arg.first().copied().unwrap_or(0)],
                    b'n' => {
                        self.assign(
                            &String::from_utf8_lossy(arg),
                            Data::Scalar((out.len() - begin).to_string().into_bytes()),
                            false,
                            fds,
                        )?;
                        continue;
                    }
                    b'd' | b'i' | b'u' | b'o' | b'X' | b'x' | b'f' | b'F' | b'e' | b'E' | b'g'
                    | b'G' => {
                        let n = if arg.first().is_some_and(|&b| matches!(b, b'\'' | b'"')) {
                            crate::arithmetic::Number::Int(i64::from(*arg.get(1).unwrap_or(&0)))
                        } else if matches!(spec, b'f' | b'F' | b'e' | b'E' | b'g' | b'G')
                            && let Ok(constant) =
                                String::from_utf8_lossy(arg).trim_start().parse::<f64>()
                        {
                            crate::arithmetic::Number::Float(constant)
                        } else {
                            self.math(&String::from_utf8_lossy(arg))
                                .unwrap_or_else(|e| {
                                    status = self.report_at(e, fds, self.line);
                                    crate::arithmetic::Number::Int(0)
                                })
                        };
                        let d = n.integer();
                        let f = n.float();
                        let p = precision.unwrap_or(6);
                        let mut s = match spec {
                            b'd' | b'i' => d.to_string(),
                            b'u' => (d as u64).to_string(),
                            b'o' => format!("{d:o}"),
                            b'x' => format!("{d:x}"),
                            b'X' => format!("{d:X}"),
                            _ if !f.is_finite() => {
                                if spec.is_ascii_uppercase() {
                                    f.to_string().to_ascii_uppercase()
                                } else {
                                    f.to_string().to_ascii_lowercase()
                                }
                            }
                            b'g' | b'G' => general_float(f, p, flags.contains(&b'#'), spec == b'G'),
                            b'f' | b'F' => format!("{f:.p$}"),
                            _ => {
                                let s = format!("{f:.p$e}");
                                if let Some((m, e)) = s.split_once('e') {
                                    format!(
                                        "{m}{}{:+03}",
                                        spec as char,
                                        e.parse::<i32>().unwrap_or(0)
                                    )
                                } else {
                                    s
                                }
                            }
                        };
                        if let Some(p) = precision
                            && b"diuoxX".contains(&spec)
                        {
                            let prefix = usize::from(s.starts_with('-'));
                            let digits = s.len() - prefix;
                            if p == 0 && d == 0 {
                                s.clear();
                            } else {
                                s.insert_str(prefix, &"0".repeat(p.saturating_sub(digits)));
                            }
                        }
                        if flags.contains(&b'#') && d != 0 {
                            match spec {
                                b'x' => s.insert_str(0, "0x"),
                                b'X' => s.insert_str(0, "0X"),
                                b'o' => s.insert(0, '0'),
                                _ => {}
                            }
                        }
                        if !s.starts_with('-') && b"difFeEgG".contains(&spec) {
                            if flags.contains(&b'+') {
                                s.insert(0, '+');
                            } else if flags.contains(&b' ') {
                                s.insert(0, ' ');
                            }
                        }
                        s.into_bytes()
                    }
                    _ => {
                        return Err(Fault {
                            builtin: Some("printf"),
                            ..Fault::error(format!("%{}: invalid directive", spec as char))
                        });
                    }
                };
                let mut length = text.len();
                if matches!(spec, b's' | b'b') {
                    let limit = precision.unwrap_or(usize::MAX);
                    if self.options.contains_id(opt!("multibyte"))
                        && (width != 0 || precision.is_some())
                    {
                        let units = text.utf8_chunks().flat_map(|chunk| {
                            chunk
                                .valid()
                                .chars()
                                .map(char::len_utf8)
                                .chain(std::iter::repeat_n(1, chunk.invalid().len()))
                        });
                        let (chars, bytes) = units
                            .take(limit)
                            .fold((0, 0), |(n, bytes), size| (n + 1, bytes + size));
                        text.truncate(bytes);
                        length = chars;
                    } else {
                        text.truncate(limit);
                        length = text.len();
                    }
                }
                let padding = (width.unsigned_abs() as usize).saturating_sub(length);
                if width < 0 || flags.contains(&b'-') {
                    text.resize(text.len() + padding, b' ');
                } else if precision.is_none()
                    && flags.contains(&b'0')
                    && b"diuoxXfFeEgG".contains(&spec)
                {
                    let at = usize::from(text.starts_with(b"-") || text.starts_with(b"+"));
                    text.splice(at..at, std::iter::repeat_n(b'0', padding));
                } else {
                    out.extend(std::iter::repeat_n(b' ', padding));
                }
                out.extend(text);
                if stop {
                    return Ok(status);
                }
            }
            if used == 0 || used >= remaining.len() {
                break;
            }
            offset += used;
        }
        Ok(status)
    }
}
