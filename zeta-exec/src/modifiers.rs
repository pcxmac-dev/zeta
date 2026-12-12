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
        fields: &mut [Vec<u8>],
        fds: &Descriptors,
        filename: bool,
    ) -> Result<()> {
        let reuse = self.from.is_empty();
        let source = if reuse {
            shell
                .history
                .substitution
                .as_ref()
                .map(|(lhs, _)| lhs.as_slice())
                .ok_or_else(|| Fault::error("no previous substitution"))?
        } else {
            self.from.as_bytes()
        };
        let pattern = shell.options.contains_id(opt!("histsubstpattern"));
        let start = pattern && source.starts_with(b"#");
        let end = pattern && source[usize::from(start)..].starts_with(b"%");
        let prefix = usize::from(start) + usize::from(end);
        let mut lhs = source[..prefix].to_vec();
        let literal = if reuse {
            source[prefix..].to_vec()
        } else if filename {
            word::bytes(&self.from[prefix..], shell.encoding)
        } else {
            shell.scalar(&self.from[prefix..], fds)?
        };
        lhs.extend_from_slice(&literal);
        shell.history.substitution = Some((lhs, word::bytes(&self.to, shell.encoding)));
        let pat = pattern
            .then(|| shell.compile_pattern(&literal))
            .transpose()?;
        for field in fields {
            self.replace(
                shell,
                field,
                fds,
                filename,
                &literal,
                pat.as_ref().map(|p| (p, start, end)),
            )?;
        }
        Ok(())
    }

    fn replace(
        &self,
        shell: &mut Shell<'_>,
        input: &mut Vec<u8>,
        fds: &Descriptors,
        filename: bool,
        literal: &[u8],
        pattern: Option<(&pattern::Pattern, bool, bool)>,
    ) -> Result<()> {
        let matched = if literal.is_empty() {
            input.as_slice()
        } else {
            literal
        };
        let replacement = if pattern.is_some() {
            Vec::new()
        } else if filename {
            let raw = word::bytes(&self.to, shell.encoding);
            let mut bytes = raw.into_iter();
            let mut out = Vec::new();
            while let Some(b) = bytes.next() {
                match b {
                    b'&' => out.extend_from_slice(matched),
                    b'\\' => out.push(bytes.next().unwrap_or(b)),
                    _ => out.push(b),
                }
            }
            out
        } else {
            shell.scalar_in_mode(&self.to, fds, expansion::Mode::ModifierReplacement(matched))?
        };
        loop {
            let mut out = Vec::new();
            if let Some((pat, start, end)) = pattern {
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
                    literal
                };
                let mut rest = input.as_slice();
                while !needle.is_empty()
                    && let Some(i) = rest.windows(needle.len()).position(|v| v == needle)
                {
                    out.extend_from_slice(&rest[..i]);
                    out.extend_from_slice(&replacement);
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
