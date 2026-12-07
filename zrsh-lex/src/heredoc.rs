// Follows zsh Src/exec.c (gethere); zsh's licence applies, see LICENSE.md.
#[derive(Debug, PartialEq, Eq)]
pub struct HereDoc {
    pub delimiter: String,
    pub quoted: bool,
    pub strip_tabs: bool,
    pub text: String,
}

impl HereDoc {
    pub fn new(raw: &str, strip_tabs: bool) -> Self {
        let mut delimiter = String::new();
        let mut quote = None;
        let mut quoted = false;
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Some(q), c) if q == c => quote = None,
                (None, '\'' | '"') => {
                    quote = Some(c);
                    quoted = true;
                }
                (None, '\\') => {
                    if let Some(c) = chars.next()
                        && c != '\n'
                    {
                        delimiter.push(c);
                        quoted = true;
                    }
                }
                (Some('"'), '\\') if chars.peek().is_some_and(|c| "$`\"\\\n".contains(*c)) => {
                    let escaped = chars.next().unwrap();
                    if escaped != '\n' {
                        delimiter.push(escaped)
                    }
                }
                _ => delimiter.push(c),
            }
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
        while pos < source.len() {
            let rest = &source[pos..];
            let end = rest.find('\n').unwrap_or(rest.len());
            let physical = &rest[..end];
            let physical = if self.strip_tabs {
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
        }
        self.text.push_str(&line);
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_and_tab_stripped() {
        let mut h = HereDoc::new("'E'OF", true);
        let src = "\t$HOME\\\n\tEOF\nrest";
        assert_eq!(&src[h.read(src, 0)..], "rest");
        assert_eq!(h.text, "$HOME\\\n");
        assert!(h.quoted);
    }
}
