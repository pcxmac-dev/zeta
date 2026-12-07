// Follows zsh Src/exec.c (gethere) and Src/utils.c (getkeystring); zsh's licence applies, see LICENSE.md.
#[derive(Debug, PartialEq, Eq)]
pub struct HereDoc {
    pub delimiter: String,
    pub quoted: bool,
    pub strip_tabs: bool,
    pub text: String,
}

impl HereDoc {
    pub fn new(raw: &str, strip_tabs: bool, rc_quotes: bool) -> Self {
        let mut delimiter = Vec::new();
        let mut quote = None;
        let mut quoted = false;
        let mut ansi = false;
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Some('\''), '\'') if !ansi && rc_quotes && chars.next_if_eq(&'\'').is_some() => {
                    delimiter.push(b'\'')
                }
                (Some(q), c) if q == c => {
                    quote = None;
                    ansi = false;
                }
                (None, '$') if chars.next_if_eq(&'\'').is_some() => {
                    ansi = true;
                    quoted = true;
                    quote = Some('\'');
                }
                (Some('\''), '\\') if ansi => ansi_escape(&mut chars, &mut delimiter),
                (None, '\'' | '"') => {
                    quote = Some(c);
                    quoted = true;
                }
                (None, '\\') => {
                    if let Some(c) = chars.next()
                        && c != '\n'
                    {
                        push_char(&mut delimiter, c);
                        quoted = true;
                    }
                }
                (Some('"'), '\\') if chars.peek().is_some_and(|c| "$`\"\\\n".contains(*c)) => {
                    let escaped = chars.next().unwrap();
                    if escaped != '\n' {
                        push_char(&mut delimiter, escaped)
                    }
                }
                _ => push_char(&mut delimiter, c),
            }
        }
        let mut delimiter = super::decode_source(&delimiter).into_owned();
        if strip_tabs {
            delimiter.drain(..delimiter.len() - delimiter.trim_start_matches('\t').len());
        }
        Self {
            delimiter,
            quoted,
            strip_tabs,
            text: String::new(),
        }
    }

    pub fn read(&mut self, source: &str, mut pos: usize) -> usize {
        let mut line = String::new();
        let mut continued = false;
        while pos < source.len() {
            let rest = &source[pos..];
            let end = rest.find('\n').unwrap_or(rest.len());
            let physical = &rest[..end];
            let physical = if self.strip_tabs && !continued {
                physical.trim_start_matches('\t')
            } else {
                physical
            };
            let newline = end < rest.len();
            pos += end + usize::from(newline);
            line.push_str(physical);
            if !self.quoted
                && newline
                && physical.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
            {
                continued = true;
                line.pop();
                continue;
            }
            if line == self.delimiter {
                return pos;
            }
            self.text.push_str(&line);
            if newline {
                self.text.push('\n')
            }
            line.clear();
            continued = false;
        }
        self.text.push_str(&line);
        pos
    }
}

fn push_char(bytes: &mut Vec<u8>, c: char) {
    bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes())
}

fn ansi_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut Vec<u8>) {
    let Some(mut c) = chars.next() else { return };
    let (mut control, mut meta) = (false, false);
    while matches!(c, 'C' | 'M') {
        if c == 'C' {
            control = true
        } else {
            meta = true
        }
        chars.next_if_eq(&'-');
        let Some(next) = chars.next() else { return };
        if next != '\\' {
            let byte = next as u8;

            out.push(byte);
            apply_modifiers(out, control, meta);
            return;
        }
        let Some(next) = chars.next() else { return };
        c = next;
    }

    let value = match c {
        'a' => '\x07',
        'b' => '\x08',
        'e' | 'E' => '\x1b',
        'f' => '\x0c',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\x0b',
        '\\' | '\'' => c,
        '0'..='7' | 'x' | 'u' | 'U' => {
            let (radix, digits, mut code) = match c {
                'x' => (16, 2, 0),
                'u' => (16, 4, 0),
                'U' => (16, 8, 0),
                _ => (8, 2, c.to_digit(8).unwrap()),
            };
            for _ in 0..digits {
                let Some(digit) = chars.peek().and_then(|c| c.to_digit(radix)) else {
                    break;
                };
                chars.next();
                code = code * radix + digit;
            }
            if radix == 8 || c == 'x' {
                out.push(code as u8);
                apply_modifiers(out, control, meta);
                return;
            }
            char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
        }
        _ => c,
    };
    push_char(out, value);
    apply_modifiers(out, control, meta)
}

fn apply_modifiers(bytes: &mut [u8], control: bool, meta: bool) {
    if let Some(byte) = bytes.last_mut() {
        if control {
            *byte = if *byte == b'?' { 0x7f } else { *byte & 0x9f };
        }
        if meta {
            *byte |= 0x80;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_and_tab_stripped() {
        let mut h = HereDoc::new("'E'OF", true, false);
        let src = "\t$HOME\\\n\tEOF\nrest";
        assert_eq!(&src[h.read(src, 0)..], "rest");
        assert_eq!(h.text, "$HOME\\\n");
        assert!(h.quoted);
    }
}
