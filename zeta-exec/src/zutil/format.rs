// zformat follows Src/Modules/zutil.c. Copyright (c) 1999 Sven Wischnowsky.
// See LICENSE.md.
use super::*;
use std::iter::Peekable;
use std::str::Chars;

fn digits(input: &mut Peekable<Chars<'_>>) -> Option<usize> {
    let mut value = None;
    while let Some(c) = input.next_if(char::is_ascii_digit) {
        value =
            Some((value.unwrap_or(0usize) * 10 + c.to_digit(10).unwrap() as usize).min(1_000_000));
    }
    value
}
struct Formatter<'a> {
    specs: BTreeMap<char, (&'a str, bool)>,
    length: bool,
    quote_literal: bool,
}
impl Formatter<'_> {
    fn part(
        &self,
        input: &mut Peekable<Chars<'_>>,
        stop: Option<char>,
        sh: &mut Shell<'_>,
        depth: usize,
    ) -> Result<String> {
        if depth > 64 {
            return Err(Fault::error("format nested too deeply"));
        }
        let mut out = String::new();
        while let Some(c) = input.next() {
            if Some(c) == stop {
                return Ok(out);
            }
            if c != '%' {
                out.push(c);
                continue;
            }
            let original = input.clone();
            let right = input.next_if_eq(&'-').is_some();
            let width = digits(input);
            let precision = if input.next_if_eq(&'.').is_some() {
                digits(input)
            } else {
                None
            };
            match input.next() {
                Some('(') if input.peek().is_none() => out.push_str("%("),
                Some('(') => {
                    let negative = input.next_if_eq(&'-').is_some() || right;
                    let limit = digits(input).or(width).unwrap_or(0) as i64;
                    let key = input
                        .next()
                        .ok_or_else(|| Fault::error("missing conditional key"))?;
                    let sep = input
                        .next()
                        .ok_or_else(|| Fault::error("missing separator"))?;
                    let value = self.specs.get(&key).map_or("", |s| s.0);
                    let yes = if self.length {
                        let n = value.chars().count() as i64;
                        if negative { n <= limit } else { n > limit }
                    } else {
                        sh.math(value)?.integer() == if negative { -limit } else { limit }
                    };
                    let left = self.part(input, Some(sep), sh, depth + 1)?;
                    let other = self.part(input, Some(')'), sh, depth + 1)?;
                    out.push_str(if yes { &left } else { &other });
                }
                Some(key) if self.specs.contains_key(&key) => {
                    let (value, quoted) = self.specs[&key];
                    let value: String = value
                        .chars()
                        .take(precision.unwrap_or(usize::MAX))
                        .collect();
                    let pad = " ".repeat(width.unwrap_or(0).saturating_sub(value.chars().count()));
                    if right {
                        out.push_str(&pad);
                    }
                    if quoted {
                        out.push_str(&value.replace('%', "%%"));
                    } else {
                        out.push_str(&value);
                    }
                    if !right {
                        out.push_str(&pad);
                    }
                }
                Some(c @ ('%' | ')')) if width.is_none() && !right => {
                    out.push(c);
                    if c == '%' && self.quote_literal {
                        out.push(c);
                    }
                }
                _ => {
                    out.push('%');
                    *input = original;
                }
            }
        }
        if stop.is_some() {
            return Err(Fault::error("unterminated format conditional"));
        }
        Ok(out)
    }
}
impl Shell<'_> {
    pub(crate) fn zformat(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let (opt, rest) = args
            .split_first()
            .ok_or_else(|| Fault::error("one of -afF expected"))?;
        let flags = text(opt)?
            .strip_prefix('-')
            .ok_or_else(|| Fault::error("one of -afF expected"))?;
        let modes: HashSet<_> = flags.chars().filter(|c| "afF".contains(*c)).collect();
        if modes.len() != 1 {
            return Err(Fault::error(if modes.is_empty() {
                "one of -afF expected"
            } else {
                "only one of -afF allowed"
            }));
        }
        let [p, fmt, specs @ ..] = rest else {
            return Err(Fault::error("not enough arguments"));
        };
        let p = text(p)?;
        let single_byte = std::str::from_utf8(fmt).is_err()
            || specs.iter().any(|v| std::str::from_utf8(v).is_err());
        let decode = |s: &[u8]| {
            if single_byte {
                s.iter().copied().map(char::from).collect()
            } else {
                String::from_utf8_lossy(s).into_owned()
            }
        };
        let format = decode(fmt);
        let fmt = format.as_str();
        if flags.contains('a') {
            if flags.contains(['q', 'Q']) {
                return Err(Fault::error("-qQ not allowed with -a"));
            }
            let mut items = vec![];
            let mut width = 0;
            for v in specs {
                let mut key = String::new();
                let mut chars = text(v)?.chars();
                let mut tail = None;
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        key.push(chars.next().unwrap_or(c));
                    } else if c == ':' {
                        tail = Some(chars.as_str().to_owned());
                        break;
                    } else {
                        key.push(c);
                    }
                }
                if tail.is_some() {
                    width = width.max(key.chars().count());
                }
                items.push((key, tail));
            }
            let values = items
                .into_iter()
                .map(|(mut k, v)| {
                    if let Some(v) = v {
                        k.push_str(&" ".repeat(width - k.chars().count()));
                        k.push_str(fmt);
                        k.push_str(&v);
                    }
                    k.into_bytes()
                })
                .collect();
            self.assign(p, Data::Array(values), false, fds)?;
        } else {
            if flags.contains('q') && flags.contains('Q') {
                return Err(Fault::error("only one of -qQ allowed"));
            }
            let mut formatter = Formatter {
                specs: BTreeMap::new(),
                length: flags.contains('F'),
                quote_literal: flags.contains('q'),
            };
            let specs: Vec<_> = specs.iter().map(|s| decode(s)).collect();
            for s in &specs {
                let split = s
                    .trim_start_matches('%')
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .unwrap_or(0)
                    + s.bytes().take_while(|&b| b == b'%').count();
                let (key, tail) = s.split_at(split);
                let value = tail
                    .strip_prefix(':')
                    .ok_or_else(|| Fault::error(format!("invalid spec: {s}")))?;
                let n = key.bytes().take_while(|&b| b == b'%').count();
                let mut chars = key[n..].chars();
                let Some(key) = chars.next().filter(|c| {
                    !c.is_ascii_digit() && !"%-.)".contains(*c) && chars.next().is_none()
                }) else {
                    return Err(Fault::error(format!("invalid spec: {s}")));
                };
                formatter
                    .specs
                    .insert(key, (value, n == 1 || n == 0 && flags.contains(['q', 'Q'])));
            }
            let value = formatter
                .part(&mut fmt.chars().peekable(), None, self, 0)
                .map_err(|_| Fault::error(format!("malformed format string: {fmt}")))?;
            let bytes = if single_byte {
                value.chars().map(|c| c as u8).collect()
            } else {
                value.into_bytes()
            };
            self.assign(p, Data::Scalar(bytes), false, fds)?;
        }
        Ok(0)
    }
}
