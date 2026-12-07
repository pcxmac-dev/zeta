// Event, word and modifier parsing follows zsh Src/hist.c. See LICENSE.md.
use super::{History, words};
use std::path::Path;
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Execute,
    Print,
    Recall,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Expansion {
    pub line: Vec<u8>,
    pub action: Action,
    pub changed: bool,
}
type Result<T> = std::result::Result<T, String>;
type Substitution = (Vec<u8>, Vec<u8>);

struct Input<'a>(&'a [u8]);
impl<'a> Input<'a> {
    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }
    fn next(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }
    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.next();
            true
        } else {
            false
        }
    }
    fn take(&mut self, f: impl Fn(u8) -> bool) -> &'a [u8] {
        let n = self.0.iter().take_while(|&&b| f(b)).count();
        let (value, rest) = self.0.split_at(n);
        self.0 = rest;
        value
    }
    fn number(&mut self) -> Option<usize> {
        let digits = self.take(|b| b.is_ascii_digit());
        if digits.is_empty() {
            None
        } else {
            Some(
                std::str::from_utf8(digits)
                    .unwrap()
                    .parse()
                    .unwrap_or(usize::MAX),
            )
        }
    }
    fn field(&mut self, delimiter: u8) -> Vec<u8> {
        let mut value = vec![];
        while let Some(b) = self.next() {
            if b == delimiter {
                break;
            }
            if b == b'\\'
                && let Some(c) = self.next()
            {
                value.push(c);
            } else {
                value.push(b);
            }
        }
        value
    }
    fn index(&mut self, last: usize) -> Option<usize> {
        if self.eat(b'$') {
            Some(last)
        } else if self.eat(b'^') {
            Some(1)
        } else {
            self.number()
        }
    }
}
fn selection(
    line: &[u8],
    injected: Option<&[std::ops::Range<usize>]>,
    input: &mut Input,
) -> Result<Vec<u8>> {
    let scanned;
    let ranges = match injected {
        Some(spans) => spans,
        None => {
            scanned = words(line);
            &scanned
        }
    };
    let last = ranges.len().saturating_sub(1);
    if input.0.starts_with(b":")
        && input
            .0
            .get(1)
            .is_some_and(|c| c.is_ascii_digit() || b"^$*-".contains(c))
    {
        input.next();
    }
    let begin = input.index(last);
    let star = input.eat(b'*');
    let end = if star {
        last
    } else if input.eat(b'-') {
        input.index(last).unwrap_or(last.saturating_sub(1))
    } else {
        begin.unwrap_or(last)
    };
    let begin = begin.unwrap_or(usize::from(star));
    if star && ranges.len() <= 1 || ranges.is_empty() && begin == 0 && end == 0 {
        return Ok(vec![]);
    }
    let bad = || "no such word in event".to_owned();
    if begin == 0 && end == last {
        return Ok(line.to_vec());
    }
    if begin > end {
        return Err(bad());
    }
    Ok(line[ranges.get(begin).ok_or_else(bad)?.start..ranges.get(end).ok_or_else(bad)?.end].into())
}
fn substitute(line: &[u8], (old, new): &Substitution, global: bool) -> Result<Vec<u8>> {
    if old.is_empty() {
        return Err("no previous substitution".into());
    }
    let mut rest = line;
    let mut out = vec![];
    let mut matched = false;
    while let Some(i) = rest.windows(old.len()).position(|s| s == old) {
        matched = true;
        out.extend_from_slice(&rest[..i]);
        let mut replacement = new.iter().copied();
        while let Some(b) = replacement.next() {
            match b {
                b'&' => out.extend_from_slice(old),
                b'\\' => out.push(replacement.next().unwrap_or(b'\\')),
                _ => out.push(b),
            }
        }
        rest = &rest[i + old.len()..];
        if !global {
            break;
        }
    }
    if !matched {
        return Err("substitution failed".into());
    }
    out.extend_from_slice(rest);
    Ok(out)
}
fn quote(line: &[u8], split: bool) -> Vec<u8> {
    let mut out = vec![b'\''];
    let mut single = false;
    for (i, &b) in line.iter().enumerate() {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
            single = !single;
        } else if b.is_ascii_whitespace() && (split || !single && (i == 0 || line[i - 1] != b'\\'))
        {
            out.extend_from_slice(&[b'\'', b, b'\'']);
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}
fn path_parts(line: Vec<u8>, op: u8, count: usize) -> Result<Vec<u8>> {
    let failure = || format!("modifier failed: {}", char::from(op));
    if matches!(op, b'e' | b'r') {
        if !line
            .rsplit(|&b| b == b'/')
            .next()
            .unwrap_or_default()
            .contains(&b'.')
        {
            return Err(failure());
        }
        let dot = line.iter().rposition(|&b| b == b'.').unwrap();
        return Ok(if op == b'e' {
            line[dot + 1..].into()
        } else {
            line[..dot].into()
        });
    }
    let end = line.iter().rposition(|&b| b != b'/').map_or(0, |i| i + 1);
    let s = &line[..end];
    if s.is_empty() {
        return Err(failure());
    }
    let mut separators = s
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| (b == b'/' && (i == 0 || s[i - 1] != b'/')).then_some(i));
    if op == b'h' && count > 0 {
        return Ok(separators
            .nth(count - 1)
            .map_or(s, |i| &s[..i.max(1)])
            .into());
    }
    if op == b'h' {
        return separators
            .next_back()
            .map(|i| s[..i.max(1)].into())
            .ok_or_else(failure);
    }
    let last = separators.rev().nth(count.max(1) - 1);
    match last {
        Some(i) => Ok(s[i + s[i..].iter().take_while(|&&b| b == b'/').count()..].to_vec()),
        None if count > 0 && s.starts_with(b"/") => Ok(s.into()),
        None => Err(failure()),
    }
}
impl History {
    fn event(
        &self,
        input: &mut Input,
        default: &mut Option<usize>,
        prefix: &[u8],
    ) -> Result<Vec<u8>> {
        if input.eat(b'#') {
            return selection(prefix, None, input);
        }
        let e = if input.eat(b'!') {
            self.entries.iter().rev().find(|e| !e.foreign)
        } else if input.eat(b'?') {
            let needle = input.take(|c| c != b'?' && c != b'\n');
            input.eat(b'?');
            Some(
                self.entries
                    .iter()
                    .rev()
                    .find(|e| {
                        !e.foreign
                            && (needle.is_empty()
                                || e.command.windows(needle.len()).any(|s| s == needle))
                    })
                    .ok_or_else(|| format!("no such event: {}", String::from_utf8_lossy(needle)))?,
            )
        } else if input.eat(b'-') {
            input
                .number()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| self.entries.iter().rev().filter(|e| !e.foreign).nth(n))
        } else if let Some(n) = input.number() {
            self.get(n)
        } else if input.peek().is_some_and(|c| b":^$*".contains(&c)) {
            default.and_then(|n| self.get(n))
        } else {
            let name = input.take(|c| !c.is_ascii_whitespace() && !b":^$*%;}'\"\x60-".contains(&c));
            Some(
                self.entries
                    .iter()
                    .rev()
                    .find(|e| !e.foreign && e.command.starts_with(name))
                    .ok_or_else(|| format!("event not found: {}", String::from_utf8_lossy(name)))?,
            )
        }
        .ok_or("no such event")?;
        *default = Some(e.number);
        selection(&e.command, e.injected_words.as_deref(), input)
    }
    /// Expand a complete interactive input event without adding it to the list.
    pub fn expand(&mut self, line: &[u8], verify: bool, cwd: &Path) -> Result<Expansion> {
        self.expand_input(line, verify, cwd, false)
    }
    pub(crate) fn expand_input(
        &mut self,
        line: &[u8],
        verify: bool,
        cwd: &Path,
        comments: bool,
    ) -> Result<Expansion> {
        let mut literal =
            if line.windows(2).any(|s| s == b"<<") || comments && line.contains(&b'#') {
                zeta_parse::history_tokens(&zeta_parse::decode_source(line), comments).literal
            } else {
                vec![]
            }
            .into_iter()
            .peekable();
        let mut input = Input(line);
        let mut out = input.take(|b| b == b' ').to_vec();
        let mut changed = false;
        let mut print = false;
        let mut default = self
            .entries
            .iter()
            .rev()
            .find(|e| !e.foreign)
            .map(|e| e.number);
        let mut sub = self.substitution.clone();
        if input.eat(b'^') {
            let e = default
                .and_then(|n| self.get(n))
                .ok_or("no previous event")?;
            let replacement = (input.field(b'^'), input.field(b'^'));
            out.extend(substitute(&e.command, &replacement, false)?);
            sub = Some(replacement);
            changed = true;
        }
        let mut quote_mode = 0;
        let mut ansi = false;
        let mut parentheses = Vec::new();
        while !input.0.is_empty() {
            let at = line.len() - input.0.len();
            while literal.peek().is_some_and(|r| r.end <= at) {
                literal.next();
            }
            if let Some(range) = literal.peek()
                && range.contains(&at)
            {
                out.extend_from_slice(&line[at..range.end]);
                input.0 = &line[range.end..];
                continue;
            }
            let b = input.next().unwrap();
            if b == b'$' && quote_mode != b'\'' && input.eat(b'(') {
                parentheses.push(quote_mode);
                quote_mode = 0;
                out.extend_from_slice(b"$(");
                continue;
            }
            if quote_mode == 0 && !parentheses.is_empty() {
                if b == b'(' {
                    parentheses.push(0);
                }
                if b == b')' {
                    quote_mode = parentheses.pop().unwrap();
                    out.push(b);
                    continue;
                }
            }
            if b == b'$' && quote_mode == 0 && input.eat(b'\'') {
                ansi = true;
                quote_mode = b'\'';
                out.extend_from_slice(b"$'");
                continue;
            }
            if b == b'\\' && (quote_mode != b'\'' || ansi) {
                if !(quote_mode == b'"' && input.peek() == Some(b'!')) {
                    out.push(b);
                }
                out.extend(input.next());
                continue;
            }
            if matches!(b, b'\'' | b'"') && (quote_mode == 0 || quote_mode == b) {
                ansi = false;
                quote_mode = if quote_mode == 0 { b } else { 0 };
                out.push(b);
                continue;
            }
            if b != b'!'
                || quote_mode == b'\''
                || input
                    .peek()
                    .is_none_or(|c| c.is_ascii_whitespace() || b"=(;'\"}\x60".contains(&c))
            {
                out.push(b);
                continue;
            }
            let braces = input.eat(b'{');
            let mut value = self.event(&mut input, &mut default, &out)?;
            while input.eat(b':') {
                let global = input.eat(b'g');
                let op = input.next().ok_or("missing history modifier")?;
                if global && !matches!(op, b's' | b'&') {
                    return Err("expected s or & after g".into());
                }
                match op {
                    b'p' => print = true,
                    b'q' | b'x' => value = quote(&value, op == b'x'),
                    b'h' | b't' | b'r' | b'e' => {
                        let count = if matches!(op, b'h' | b't') {
                            input.number().unwrap_or(0)
                        } else {
                            0
                        };
                        value = path_parts(value, op, count)?;
                    }
                    b'P' => {
                        let name = crate::word::native(&value).map_err(|e| e.message)?;
                        let path = if value.starts_with(b"/") {
                            Path::new(name).to_owned()
                        } else {
                            cwd.join(name)
                        };
                        let path = crate::platform::physical_directory(&path).unwrap_or(path);
                        value = path.as_os_str().as_encoded_bytes().to_vec();
                        #[cfg(windows)]
                        for b in &mut value {
                            if *b == b'\\' {
                                *b = b'/';
                            }
                        }
                    }
                    b's' | b'&' => {
                        if op == b's' {
                            let delim = input.next().ok_or("missing substitution delimiter")?;
                            let mut old = input.field(delim);
                            let new = input.field(delim);
                            if old.is_empty() {
                                old = sub.as_ref().ok_or("no previous substitution")?.0.clone();
                            }
                            sub = Some((old, new));
                        }
                        value = substitute(
                            &value,
                            sub.as_ref().ok_or("no previous substitution")?,
                            global,
                        )?;
                    }
                    _ => return Err(format!("invalid modifier: {}", char::from(op))),
                }
            }
            if braces && !input.eat(b'}') {
                return Err("'}' expected".into());
            }
            out.extend(value);
            changed = true;
        }
        self.substitution = sub;
        Ok(Expansion {
            line: out,
            changed,
            action: if changed && verify {
                Action::Recall
            } else if print {
                Action::Print
            } else {
                Action::Execute
            },
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn events_words_and_modifiers() {
        let mut h = History::default();
        h.record(b"echo aa bb.cc '/two words' dir/a.c", 0);
        h.record(b"echo second", 0);
        for (input, want) in [
            (
                &b"!! !1:0 !-2:^ !?bb?:2:r !echo:$"[..],
                &b"echo second echo aa bb second"[..],
            ),
            (b"!1:1-2 !1:$:h !1:$:t:e", b"aa bb.cc dir c"),
            (b"echo hi !#1", b"echo hi hi"),
            (b"!1:1:gs/a/x/ !1:1:&", b"xx xa"),
            (b"^second^third", b"echo third"),
            (b"'!!' \"!!\" \\!", b"'!!' \"echo second\" \\!"),
            (b"!1:1-2:q", b"'aa' 'bb.cc'"),
            (b"!1:3:x", b"''\\''/two' 'words'\\'''"),
        ] {
            assert_eq!(h.expand(input, false, Path::new(".")).unwrap().line, want);
        }
        assert_eq!(
            h.expand(b"!!:p", false, Path::new(".")).unwrap().action,
            Action::Print
        );
        assert_eq!(
            h.expand(b"!!", true, Path::new(".")).unwrap().action,
            Action::Recall
        );
        assert!(h.expand(b"!999", false, Path::new(".")).is_err());
        h.record(b"echo one|print two", 0);
        assert_eq!(
            h.expand(b"!:$ !:2 !:*", false, Path::new("."))
                .unwrap()
                .line,
            b"two | one|print two"
        );
        assert!(h.expand(b"!!:999", false, Path::new(".")).is_err());
    }
}
