// Follows zsh Src/subst.c (prefork, paramsubst and command substitution).
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;
use std::io::{Read, Seek};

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

// Only parameter patterns use wildcard matching. Filename generation is a later step.
pub fn matches(pattern: &[u8], input: &[u8]) -> bool {
    let mut row = vec![false; input.len() + 1];
    row[0] = true;
    let mut p = 0;
    while p < pattern.len() {
        let c = pattern[p];
        p += 1;
        if c == b'*' {
            for i in 1..row.len() {
                row[i] |= row[i - 1];
            }
            continue;
        }
        let mut literal = c;
        let escaped = c == b'\\' && p < pattern.len();
        if escaped {
            literal = pattern[p];
            p += 1;
        }
        let class = if c == b'[' {
            pattern[p..].iter().position(|&b| b == b']').map(|n| {
                let cls = &pattern[p..p + n];
                p += n + 1;
                cls
            })
        } else {
            None
        };
        for i in (1..row.len()).rev() {
            let b = input[i - 1];
            let hit = if let Some(class) = class {
                let neg = class.starts_with(b"^") || class.starts_with(b"!");
                let mut items = &class[usize::from(neg)..];
                let mut found = false;
                while let Some((&first, rest)) = items.split_first() {
                    if rest.len() >= 2 && rest[0] == b'-' {
                        found |= (first..=rest[1]).contains(&b);
                        items = &rest[2..];
                    } else {
                        found |= first == b;
                        items = rest;
                    }
                }
                found != neg
            } else {
                (!escaped && c == b'?') || b == literal
            };
            row[i] = row[i - 1] && hit;
        }
        row[0] = false;
    }
    row[input.len()]
}

#[derive(Clone, Default)]
struct Field {
    bytes: Vec<u8>,
    syntax: Vec<usize>,
    keep: bool,
}
impl Field {
    fn expand(self, out: &mut Vec<Vec<u8>>) -> Result<()> {
        let mut pending = vec![self];
        while let Some(field) = pending.pop() {
            let mut opens = vec![];
            let mut choice = None;
            for &at in &field.syntax {
                match field.bytes[at] {
                    b'{' => opens.push(at),
                    b'}' => {
                        if let Some(start) = opens.pop() {
                            let inner = &field.bytes[start + 1..at];
                            let commas: Vec<_> = field
                                .syntax
                                .iter()
                                .copied()
                                .filter(|&i| i > start && i < at && field.bytes[i] == b',')
                                .collect();
                            if !commas.is_empty() {
                                let mut values = vec![];
                                let mut lo = start + 1;
                                for hi in commas.into_iter().chain(std::iter::once(at)) {
                                    values.push(field.bytes[lo..hi].to_vec());
                                    lo = hi + 1;
                                }
                                choice = Some((start, at, values));
                                break;
                            }
                            if let Ok(s) = std::str::from_utf8(inner)
                                && let Some((a, b)) = s.split_once("..")
                                && field.syntax.iter().any(|&i| i == start + 1 + a.len())
                                && let (Ok(lo), Ok(hi)) = (a.parse::<i64>(), b.parse::<i64>())
                            {
                                let size = lo.abs_diff(hi);
                                if size > 100_000 {
                                    return Err(Fault::error("brace expansion too large"));
                                }
                                let width = if a.starts_with('0') || b.starts_with('0') {
                                    a.len().max(b.len())
                                } else {
                                    0
                                };
                                let values = (0..=size)
                                    .map(|n| {
                                        format!(
                                            "{:0width$}",
                                            if lo <= hi {
                                                lo + n as i64
                                            } else {
                                                lo - n as i64
                                            }
                                        )
                                        .into_bytes()
                                    })
                                    .collect();
                                choice = Some((start, at, values));
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some((lo, hi, values)) = choice {
                if pending.len() + out.len() + values.len() > 100_000 {
                    return Err(Fault::error("brace expansion too large"));
                }
                for v in values.into_iter().rev() {
                    let syntax = field
                        .syntax
                        .iter()
                        .filter_map(|&i| {
                            if i < lo {
                                Some(i)
                            } else if i > hi {
                                Some(i - (hi + 1 - lo) + v.len())
                            } else {
                                None
                            }
                        })
                        .collect();
                    pending.push(Field {
                        bytes: [&field.bytes[..lo], &v, &field.bytes[hi + 1..]].concat(),
                        syntax,
                        keep: true,
                    });
                }
            } else if field.keep || !field.bytes.is_empty() {
                out.push(field.bytes);
            }
        }
        Ok(())
    }
}
fn name_len(s: &str) -> usize {
    if s.starts_with(['?', '#', '@', '*', '!', '$', '-']) {
        1
    } else if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.bytes().take_while(u8::is_ascii_digit).count()
    } else {
        s.char_indices()
            .take_while(|(_, c)| *c == '_' || c.is_alphanumeric())
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8())
    }
}
pub fn quote_bytes(s: &[u8]) -> Vec<u8> {
    if s.is_empty() {
        return b"''".to_vec();
    }
    let mut out = vec![];
    for (i, &b) in s.iter().enumerate() {
        if b.is_ascii_whitespace()
            || b"\\\"'`$&|;()<>*?[]{}".contains(&b)
            || i == 0 && b"~= #".contains(&b)
        {
            out.push(b'\\');
        }
        out.push(b);
    }
    out
}
impl Shell<'_> {
    pub fn expand_words(&mut self, words: &[&str], fds: &Descriptors) -> Result<Vec<Vec<u8>>> {
        let mut fields = vec![];
        for word in words {
            fields.extend(self.expand(word, fds, false)?);
        }
        Ok(fields)
    }
    pub fn scalar(&mut self, word: &str, fds: &Descriptors) -> Result<Vec<u8>> {
        Ok(self.expand(word, fds, true)?.join(&b' '))
    }
    pub fn split_fields(&mut self, s: &[u8]) -> Vec<Vec<u8>> {
        let ifs = self
            .get("IFS")
            .map_or_else(|| b" \t\n\0".to_vec(), Data::scalar);
        if ifs.is_empty() {
            return vec![s.to_vec()];
        }
        let mut fields = vec![];
        let mut start = 0;
        for (i, &b) in s.iter().enumerate() {
            if ifs.contains(&b) {
                if i > start || !b.is_ascii_whitespace() {
                    fields.push(s[start..i].to_vec());
                }
                start = i + 1;
            }
        }
        if start < s.len() {
            fields.push(s[start..].to_vec());
        }
        fields
    }
    fn capture(&mut self, code: &[u8], fds: &Descriptors) -> Result<Vec<u8>> {
        let file = Arc::new(tempfile::tempfile()?);
        let mut cloned = fds.clone();
        cloned.insert(1, Some(file.clone()));
        let mut child = self.clone();
        let status = child.evaluate(code, self.name, &cloned, None)?;
        self.substitution_status = Some(status);
        let mut f = &*file;
        f.rewind()?;
        let mut bytes = vec![];
        f.read_to_end(&mut bytes)?;
        while bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        Ok(bytes)
    }
    pub fn expand(&mut self, raw: &str, fds: &Descriptors, single: bool) -> Result<Vec<Vec<u8>>> {
        if self.expand_depth >= 64 {
            return Err(Fault::error("substitution nested too deeply"));
        }
        self.expand_depth += 1;
        let result = self.expand_inner(raw, fds, single);
        self.expand_depth -= 1;
        result
    }
    fn expand_inner(&mut self, raw: &str, fds: &Descriptors, single: bool) -> Result<Vec<Vec<u8>>> {
        let mut fields = vec![Field::default()];
        let mut quote = None;
        let mut i = 0;
        while i < raw.len() {
            let start = i;
            let c = raw[i..].chars().next().unwrap();
            i += c.len_utf8();
            let tail = &raw[i..];
            let field = fields.last_mut().unwrap();
            if quote == Some(c) {
                quote = None;
                continue;
            }
            if quote == Some('\'') {
                word::push(&mut field.bytes, c, self.encoding);
                continue;
            }
            if quote.is_none() && matches!(c, '"' | '\'') {
                quote = Some(c);
                if !(tail.starts_with("$@\"") || tail.starts_with("${(@)")) {
                    field.keep = true;
                }
                continue;
            }
            if c == '\\' && (quote.is_none() || tail.starts_with(['$', '`', '"', '\\', '\n'])) {
                if let Some(n) = tail.chars().next() {
                    i += n.len_utf8();
                    if n != '\n' {
                        word::push(&mut field.bytes, n, self.encoding);
                    }
                }
                continue;
            }
            if c == '$' && quote.is_none() && tail.starts_with('\'') {
                let mut it = tail[1..].char_indices();
                while let Some((j, n)) = it.next() {
                    if n == '\\' {
                        it.next();
                    } else if n == '\'' {
                        field.bytes.extend(zrsh_lex::heredoc::dollar_quoted_bytes(
                            &tail[1..j + 1],
                            self.encoding,
                        ));
                        i += j + 2;
                        field.keep = true;
                        break;
                    }
                }
                continue;
            }
            let quoted = quote.is_some() || single;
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
                    let end = zrsh_parse::command_sub_end(&tail[1..], self.encoding);
                    let arithmetic = tail.starts_with("((")
                        && balanced(tail, '(', ')').ok().is_some_and(|n| {
                            tail[..n].ends_with("))")
                                && balanced(&tail[1..], '(', ')').ok() == Some(n - 2)
                        });
                    if arithmetic {
                        let n = balanced(tail, '(', ')')?;
                        i += n;
                        let expression = self.scalar(&tail[2..n - 2], fds)?;
                        let value = self.math(&String::from_utf8_lossy(&expression))?;
                        field.bytes.extend(value.text().bytes());
                        continue;
                    }
                    let n = end.map_err(|e| Fault::error(e.message))?;
                    i += 1 + n;
                    self.capture(&word::bytes(&tail[1..n], self.encoding), fds)?
                };
                if quoted {
                    vec![content]
                } else {
                    self.split_fields(&content)
                }
            } else if c == '$'
                && (tail.starts_with('{') || name_len(tail) > 0 || tail.starts_with('+'))
            {
                let braced = tail.starts_with('{');
                let (expr, n) = if braced {
                    let n = balanced(tail, '{', '}')?;
                    (&tail[1..n - 1], n)
                } else {
                    let prefix = usize::from(
                        (tail.starts_with('#') || tail.starts_with('+'))
                            && name_len(&tail[1..]) > 0,
                    );
                    let mut n = prefix + name_len(&tail[prefix..]);
                    if tail[n..].starts_with('[') {
                        n += balanced(&tail[n..], '[', ']')?;
                    }
                    (&tail[..n], n)
                };
                i += n;
                self.parameter(expr, quoted, fds)?.fields()
            } else if c == '~' && start == 0 && quote.is_none() {
                let n = tail.find('/').unwrap_or(tail.len());
                let key = match &tail[..n] {
                    "" => "HOME",
                    "+" => "PWD",
                    "-" => "OLDPWD",
                    user => {
                        return Err(Fault::error(format!(
                            "no such user or named directory: {user}"
                        )));
                    }
                };
                i += n;
                vec![
                    self.get(key)
                        .or_else(|| self.get("USERPROFILE"))
                        .unwrap_or_default()
                        .scalar(),
                ]
            } else {
                if quote.is_none() && matches!(c, '=' | '<' | '>') && tail.starts_with('(') {
                    return Err(Fault::unsupported("process substitution"));
                }
                if quote.is_none()
                    && !single
                    && "{,}.".contains(c)
                    && !self.options.contains("ignorebraces")
                {
                    field.syntax.push(field.bytes.len());
                }
                word::push(&mut field.bytes, c, self.encoding);
                continue;
            };
            if !quoted {
                values.retain(|s| !s.is_empty());
            }
            if let Some((first, rest)) = values.split_first() {
                field.bytes.extend(first);
                field.keep |= quoted;
                for v in rest {
                    fields.push(Field {
                        bytes: v.clone(),
                        syntax: vec![],
                        keep: quoted,
                    });
                }
            }
        }
        let mut out = vec![];
        for field in fields {
            field.expand(&mut out)?;
        }
        Ok(out)
    }
}

impl Shell<'_> {
    fn parameter(&mut self, mut expr: &str, quoted: bool, fds: &Descriptors) -> Result<Data> {
        let mut flags = String::new();
        let mut join = None;
        let mut split = None;
        if expr.starts_with('(') {
            let mut it = expr[1..].char_indices();
            loop {
                let (i, c) = it.next().ok_or_else(|| Fault::error("error in flags"))?;
                if c == ')' {
                    expr = &expr[i + 2..];
                    break;
                }
                if matches!(c, 's' | 'j') {
                    let (_, delim) = it.next().ok_or_else(|| Fault::error("error in flags"))?;
                    let closing = match delim {
                        '(' => ')',
                        '[' => ']',
                        '{' => '}',
                        '<' => '>',
                        d => d,
                    };
                    let mut sep = String::new();
                    loop {
                        let (_, ch) = it.next().ok_or_else(|| Fault::error("error in flags"))?;
                        if ch == closing {
                            break;
                        }
                        sep.push(ch);
                    }
                    if c == 'j' {
                        join = Some(sep.into_bytes());
                    } else {
                        split = Some(sep.into_bytes());
                    }
                } else if "ULfFkv@qQPoit".contains(c) {
                    flags.push(c);
                } else {
                    return Err(Fault::error(format!("error in flags near {c}")));
                }
            }
        }
        let mut split_words = self.options.contains("shwordsplit");
        if let Some(s) = expr.strip_prefix("==") {
            split_words = false;
            expr = s;
        } else if let Some(s) = expr.strip_prefix('=') {
            split_words = true;
            expr = s;
        }
        let length = expr.starts_with('#') && expr.len() > 1;
        let exists = expr.starts_with('+') && expr.len() > 1;
        if length || exists {
            expr = &expr[1..];
        }
        let n = name_len(expr);
        let nested = expr.starts_with("${");
        if n == 0 && !nested {
            return Err(Fault::error("bad substitution"));
        }
        let n = if nested {
            1 + balanced(&expr[1..], '{', '}')?
        } else {
            n
        };
        let name = &expr[..n];
        let mut rest = &expr[n..];
        let mut value = if nested {
            Some(self.parameter(&name[2..name.len() - 1], false, fds)?)
        } else {
            self.get(name)
        };
        if flags.contains('P') {
            let key = value.unwrap_or_default().scalar();
            value = self.get(&String::from_utf8_lossy(&key));
        }
        let mut separate = name == "@" || flags.contains('@');
        let mut target = name;
        if rest.starts_with('[') {
            let end = balanced(rest, '[', ']')?;
            let sub = &rest[1..end - 1];
            separate |= sub == "@";
            target = &expr[..n + end];
            rest = &rest[end..];
            value = if sub == "*" || sub == "@" {
                value
            } else {
                value
                    .map(|v| self.subscript(v, sub, fds))
                    .transpose()?
                    .flatten()
            };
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
        let default_op = ["::=", ":-", ":=", ":?", ":+", "-", "=", "?", "+"]
            .into_iter()
            .find(|op| rest.starts_with(op));
        if let Some(op) = default_op {
            let empty = !set || op.starts_with(':') && data.length() == 0;
            let kind = op.as_bytes()[op.len() - 1];
            if op == "::=" || if kind == b'+' { !empty } else { empty } {
                let bytes = self.scalar(&rest[op.len()..], fds)?;
                if kind == b'?' {
                    let message = if bytes.is_empty() {
                        "parameter not set".into()
                    } else {
                        String::from_utf8_lossy(&bytes)
                    };
                    return Err(Fault::error(format!("{name}: {message}")));
                }
                data = Data::Scalar(bytes);
                if kind == b'=' {
                    self.assign(target, data.clone(), false, fds)?;
                }
            } else if kind == b'+' {
                data = Data::default();
            }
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
            let (pat, repl) = if op == b'/' {
                pat.split_once('/').unwrap_or((pat, ""))
            } else {
                (pat, "")
            };
            let pat = self.scalar(pat, fds)?;
            let repl = self.scalar(repl, fds)?;
            let scalar = matches!(&data, Data::Scalar(_));
            let mut values = data.fields();
            for value in &mut values {
                if op == b'/' {
                    let mut out = vec![];
                    let mut i = 0;
                    while i < value.len() {
                        if let Some(end) = (i + 1..=value.len())
                            .rev()
                            .find(|&j| matches(&pat, &value[i..j]))
                        {
                            out.extend(&repl);
                            i = end;
                            if !longest {
                                out.extend(&value[i..]);
                                break;
                            }
                        } else {
                            out.push(value[i]);
                            i += 1;
                        }
                    }
                    *value = out;
                } else {
                    let check = |&n: &usize| {
                        matches(
                            &pat,
                            if op == b'#' {
                                &value[..n]
                            } else {
                                &value[value.len() - n..]
                            },
                        )
                    };
                    let range = 0..=value.len();
                    let size = if longest {
                        range.rev().find(check)
                    } else {
                        range.into_iter().find(check)
                    };
                    if let Some(n) = size {
                        if op == b'#' {
                            value.drain(..n);
                        } else {
                            value.truncate(value.len() - n);
                        }
                    }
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
        if length {
            return Ok(Data::Scalar(data.length().to_string().into_bytes()));
        }
        if flags.contains('t') {
            let kind = match data {
                Data::Association(_) => "association",
                Data::Array(_) => "array",
                _ => match self.current(name).number {
                    params::Numeric::None => "scalar",
                    params::Numeric::Integer => "integer",
                    _ => "float",
                },
            };
            let mut text = kind.to_owned();
            if self.scopes.iter().any(|s| s.contains_key(name)) {
                text.push_str("-local");
            }
            if self.current(name).exported {
                text.push_str("-export");
            }
            return Ok(Data::Scalar(text.into_bytes()));
        }
        let array = !matches!(data, Data::Scalar(_)) && join.is_none()
            || split.is_some()
            || flags.contains('f')
            || (!quoted && split_words);
        let mut fields = match data {
            Data::Association(map) if flags.contains('k') => {
                let mut v = vec![];
                for (key, value) in map {
                    v.push(key);
                    if flags.contains('v') {
                        v.push(value);
                    }
                }
                v
            }
            v => v.fields(),
        };
        if flags.contains('F') {
            join = Some(vec![b'\n']);
        }
        if let Some(sep) = join {
            fields = vec![fields.join(sep.as_slice())];
        }
        if flags.contains('f') {
            split = Some(vec![b'\n']);
        }
        if let Some(sep) = split {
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
        } else if !quoted && split_words {
            fields = fields.iter().flat_map(|v| self.split_fields(v)).collect();
        }
        for field in &mut fields {
            if flags.contains('U') {
                *field = String::from_utf8_lossy(field).to_uppercase().into_bytes();
            }
            if flags.contains('L') {
                *field = String::from_utf8_lossy(field).to_lowercase().into_bytes();
            }
            if flags.contains('Q') {
                *field = unquote(field);
            }
            if flags.contains('q') {
                *field = quote_bytes(field);
            }
        }
        if flags.contains('o') {
            fields.sort();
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
fn unquote(s: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut quote = None;
    let mut it = s.iter().copied();
    while let Some(c) = it.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, b'\'' | b'"') {
            quote = Some(c);
        } else if c == b'\\' && quote != Some(b'\'') {
            out.extend(it.next());
        } else {
            out.push(c);
        }
    }
    out
}
