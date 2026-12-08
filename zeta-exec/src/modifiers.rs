//! The :s modifier used by parameter expansion and filename generation (zsh Src/hist.c).
use super::*;

pub(super) struct Substitution {
    from: String,
    to: String,
    global: bool,
    repeat: bool,
}

impl Substitution {
    pub fn parse(text: &str) -> Result<(Self, &str)> {
        let (global, repeat, raw) = if let Some(s) = text.strip_prefix("gs") {
            (true, false, s)
        } else if let Some(s) = text.strip_prefix("fs") {
            (false, true, s)
        } else {
            (
                false,
                false,
                text.strip_prefix('s')
                    .ok_or_else(|| Fault::error("unrecognized modifier"))?,
            )
        };
        let delim = raw
            .chars()
            .next()
            .ok_or_else(|| Fault::error("invalid substitution modifier"))?;
        let field = |s: &str| {
            let mut escaped = false;
            s.char_indices().find_map(|(i, c)| {
                let end = !escaped && c == delim;
                escaped = !escaped && c == '\\';
                end.then_some(i)
            })
        };
        let raw = &raw[delim.len_utf8()..];
        let end = field(raw).ok_or_else(|| Fault::error("invalid substitution modifier"))?;
        let from = raw[..end].to_owned();
        let raw = &raw[end + delim.len_utf8()..];
        let (to, rest) =
            field(raw).map_or((raw, ""), |i| (&raw[..i], &raw[i + delim.len_utf8()..]));
        Ok((
            Self {
                from,
                to: to.into(),
                global,
                repeat,
            },
            rest,
        ))
    }

    pub fn apply(
        &self,
        shell: &mut Shell<'_>,
        input: &mut Vec<u8>,
        fds: &Descriptors,
        filename: bool,
    ) -> Result<()> {
        let pattern = shell.options.contains("histsubstpattern");
        let start = pattern && self.from.starts_with('#');
        let from = if start { &self.from[1..] } else { &self.from };
        let end = pattern && from.starts_with('%');
        let from = if end { &from[1..] } else { from };
        let literal = if filename {
            word::bytes(from, shell.encoding)
        } else {
            shell.scalar(from, fds)?
        };
        let pat = if pattern {
            Some(shell.compile_pattern(&literal)?)
        } else {
            None
        };
        let replacement = if pattern {
            None
        } else if filename {
            Some(word::bytes(&self.to, shell.encoding))
        } else {
            Some(shell.scalar(&self.to, fds)?)
        };
        loop {
            let mut out = Vec::new();
            if let Some(pat) = &pat {
                let subject = pattern::Subject::new(input);
                let mut copied = 0;
                let mut i = 0;
                while i <= subject.len() {
                    let how = if end {
                        pattern::End::Full
                    } else {
                        pattern::End::Longest
                    };
                    if let Some(stop) = shell.match_at(pat, &subject, i, how, fds)? {
                        out.extend(subject.slice(copied..i));
                        out.extend(shell.scalar(&self.to, fds)?);
                        copied = stop;
                        if !self.global || start || stop == subject.len() {
                            break;
                        }
                        i = stop.max(i + 1);
                    } else if start {
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.extend(subject.slice(copied..subject.len()));
            } else {
                let needle = if literal.is_empty() {
                    input.as_slice()
                } else {
                    &literal
                };
                let mut rest = input.as_slice();
                while !needle.is_empty()
                    && let Some(i) = rest.windows(needle.len()).position(|v| v == needle)
                {
                    out.extend_from_slice(&rest[..i]);
                    let mut chars = replacement.as_deref().unwrap_or_default().iter().copied();
                    while let Some(c) = chars.next() {
                        match c {
                            b'&' => out.extend_from_slice(needle),
                            b'\\' => out.push(chars.next().unwrap_or(c)),
                            _ => out.push(c),
                        }
                    }
                    rest = &rest[i + needle.len()..];
                    if !self.global {
                        break;
                    }
                }
                out.extend_from_slice(rest);
            }
            if out == *input {
                break;
            }
            *input = out;
            if !self.repeat {
                break;
            }
        }
        Ok(())
    }
}
