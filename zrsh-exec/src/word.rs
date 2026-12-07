//! Quote removal precedes execution. Do not pass active shell syntax to a
//! platform shell. Only the previous status is available at this stage.
use crate::{Fault, Result};

fn parameter(c: char) -> bool {
    c.is_alphanumeric() || "_{([*@#$?!-'".contains(c)
}
pub(crate) fn literal(raw: &str, last: i32) -> Result<String> {
    let unsupported = || Fault::unsupported(format!("expansion in {raw}"));
    let mut result = String::new();
    let mut quote = None;
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (Some('\''), c) => result.push(c),
            (_, '\\')
                if quote.is_none()
                    || chars
                        .peek()
                        .is_some_and(|(_, c)| "$\u{60}\"\\\n".contains(*c)) =>
            {
                if let Some((_, c)) = chars.next()
                    && c != '\n'
                {
                    result.push(c);
                }
            }
            (_, '$') if chars.next_if(|(_, c)| *c == '?').is_some() => {
                result.push_str(&last.to_string())
            }
            (_, '$') if chars.peek().is_some_and(|(_, c)| parameter(*c)) => {
                return Err(unsupported());
            }
            (_, '\u{60}') => return Err(unsupported()),
            (None, '*' | '?' | '[' | '(' | ')' | '|') => return Err(unsupported()),
            (None, '~' | '=') if i == 0 && (c == '~' || chars.peek().is_some()) => {
                return Err(unsupported());
            }
            (None, '{')
                if raw[i..].contains('}')
                    && (raw[i..].contains(',') || raw[i..].contains("..")) =>
            {
                return Err(unsupported());
            }
            (None, '<') if raw[i..].contains('>') => return Err(unsupported()),
            _ => result.push(c),
        }
    }
    Ok(result)
}

pub(crate) fn document(text: &str, quoted: bool) -> Result<String> {
    if quoted {
        return Ok(text.to_owned());
    }
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|c| "\\$\u{60}".contains(*c)) {
            out.push(chars.next().unwrap());
        } else if c == '\u{60}' || c == '$' && chars.peek().is_some_and(|&c| parameter(c)) {
            return Err(Fault::unsupported("here-document expansion"));
        } else {
            out.push(c);
        }
    }
    Ok(out)
}
