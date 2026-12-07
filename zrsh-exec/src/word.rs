//! Quote removal precedes execution. Do not pass active shell syntax to a
//! platform shell. Only the previous status is available at this stage.
use crate::{Fault, Result};
use std::ffi::OsStr;
use zrsh_lex::{SourceEncoding, heredoc::dollar_quoted_bytes};

pub(crate) fn native(bytes: &[u8]) -> Result<&OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        std::str::from_utf8(bytes)
            .map(OsStr::new)
            .map_err(|_| Fault::unsupported("non-Unicode Windows path or argument"))
    }
}

fn push(out: &mut Vec<u8>, c: char, encoding: SourceEncoding) {
    match encoding {
        SourceEncoding::Utf8 => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        SourceEncoding::SingleByte => out.push(c as u8),
    }
}

fn parameter(c: char) -> bool {
    c.is_alphanumeric() || "_{([*@#$?!-+^=~".contains(c)
}
pub(crate) fn literal(raw: &str, last: i32, encoding: SourceEncoding) -> Result<Vec<u8>> {
    let unsupported = || Fault::unsupported(format!("expansion in {raw}"));
    let mut result = Vec::new();
    let mut braces = Vec::new();
    let mut quote = None;
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (Some('\''), c) => push(&mut result, c, encoding),
            (None, '$') if chars.next_if(|(_, c)| *c == '\'').is_some() => {
                let start = i + 2;
                while let Some((end, c)) = chars.next() {
                    if c == '\\' {
                        chars.next();
                    } else if c == '\'' {
                        result.extend(dollar_quoted_bytes(&raw[start..end], encoding));
                        break;
                    }
                }
            }
            (_, '\\')
                if quote.is_none()
                    || chars
                        .peek()
                        .is_some_and(|(_, c)| "$\u{60}\"\\\n".contains(*c)) =>
            {
                if let Some((_, c)) = chars.next()
                    && c != '\n'
                {
                    push(&mut result, c, encoding);
                }
            }
            (_, '$') if chars.next_if(|(_, c)| *c == '?').is_some() => {
                result.extend_from_slice(last.to_string().as_bytes())
            }
            (_, '$') if chars.peek().is_some_and(|(_, c)| parameter(*c)) => {
                return Err(unsupported());
            }
            (_, '\u{60}') => return Err(unsupported()),
            (None, '*' | '?' | '[' | '(' | ')' | '|') => return Err(unsupported()),
            (None, '~' | '=') if i == 0 && (c == '~' || chars.peek().is_some()) => {
                return Err(unsupported());
            }
            (None, '{') => {
                braces.push(false);
                result.push(b'{');
            }
            (None, ',' | '.') => {
                if let Some(active) = braces.last_mut() {
                    *active |= c == ',' || raw[i..].starts_with("..");
                }
                result.push(c as u8);
            }
            (None, '}') => {
                if braces.pop() == Some(true) {
                    return Err(unsupported());
                }
                result.push(b'}');
            }
            (None, '<') if raw[i..].contains('>') => return Err(unsupported()),
            _ => push(&mut result, c, encoding),
        }
    }
    Ok(result)
}

pub(crate) fn document(text: &str, quoted: bool, encoding: SourceEncoding) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !quoted && c == '\\' && chars.peek().is_some_and(|c| "\\$\u{60}".contains(*c)) {
            push(&mut out, chars.next().unwrap(), encoding);
        } else if !quoted
            && (c == '\u{60}' || c == '$' && chars.peek().is_some_and(|&c| parameter(c)))
        {
            return Err(Fault::unsupported("here-document expansion"));
        } else {
            push(&mut out, c, encoding);
        }
    }
    Ok(out)
}
