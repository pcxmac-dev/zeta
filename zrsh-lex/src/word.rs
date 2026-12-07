// Follows zsh Src/lex.c; zsh's licence applies, see LICENSE.md.
use super::*;

impl Lexer<'_> {
    fn check_depth(&self, depth: usize) -> Result<()> {
        if depth + self.depth > 96 {
            Err(Error::new(self.pos, "nesting too deep"))
        } else {
            Ok(())
        }
    }
    fn quote(&mut self, quote: char, ansi: bool, depth: usize) -> Result<()> {
        self.check_depth(depth)?;
        while let Some(c) = self.bump() {
            if c == quote {
                if quote == '\'' && !ansi && self.options.rc_quotes && self.rest().starts_with('\'')
                {
                    self.pos += 1;
                    continue;
                }
                return Ok(());
            }
            if c == '\\' && (quote != '\'' || ansi) {
                self.bump();
            } else if c == '\n' && self.options.csh_junkie_quotes {
                if quote == '\'' && self.source[..self.pos - 1].ends_with('\\') {
                    continue;
                }
                break;
            } else if quote == '"' && c == '$' {
                self.dollar(depth + 1, true)?;
            } else if quote == '"' && c == '`' {
                self.quote('`', false, depth + 1)?;
            }
        }
        Err(Error::new(self.pos, format!("unmatched {quote}")))
    }
    /// gethere scans an unquoted body like double-quoted input, except that
    /// both quote characters themselves are literal at the outermost level.
    pub fn here_expansions(&mut self) -> Result<()> {
        while let Some(c) = self.bump() {
            match c {
                '$' => self.dollar(0, true)?,
                '`' => self.quote('`', false, 0)?,
                '\\' => {
                    self.bump();
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn command_sub(&mut self, depth: usize) -> Result<()> {
        self.check_depth(depth)?;
        self.pos =
            (self.substitution)(self.source, self.pos, self.options, self.depth + depth + 1)?;
        Ok(())
    }
    fn dollar(&mut self, depth: usize, quoted: bool) -> Result<()> {
        self.check_depth(depth)?;
        if self.rest().starts_with("((") {
            let mut math = *self;
            math.pos += 2;
            if math.balanced(')', depth + 1).is_ok() && math.rest().starts_with(')') {
                self.pos = math.pos + 1;
                return Ok(());
            }
        }
        match self.rest().chars().next() {
            Some('(') => {
                self.pos += 1;
                self.command_sub(depth)?;
            }
            Some('{') => {
                self.pos += 1;
                self.balanced('}', depth + 1)?;
            }
            Some('[') => {
                self.pos += 1;
                self.balanced(']', depth + 1)?;
            }
            Some('\'') if !quoted => {
                self.pos += 1;
                self.quote('\'', true, depth + 1)?;
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn balanced(&mut self, close: char, depth: usize) -> Result<()> {
        self.check_depth(depth)?;
        while let Some(c) = self.bump() {
            if c == close {
                return Ok(());
            }
            match c {
                '\\' => {
                    self.bump();
                }
                '\'' | '"' | '`' => self.quote(c, false, depth + 1)?,
                '$' => self.dollar(depth + 1, false)?,
                '(' if close == ')' => self.balanced(')', depth + 1)?,
                '{' if close == '}' => self.balanced('}', depth + 1)?,
                '[' if close == ']' => self.balanced(']', depth + 1)?,
                _ => {}
            }
        }
        Err(Error::new(
            self.pos,
            match close {
                '}' => "closing brace expected",
                _ => "parse error near `\\n'",
            },
        ))
    }
}

impl<'a> Lexer<'a> {
    /// Split a DINPAR header at the two outer semicolons, skipping quoted
    /// text and substitutions with the same rules as arithmetic scanning.
    pub fn for_clauses(&self, token: Token<'a>) -> Result<[&'a str; 3]> {
        let mut lexer = *self;
        lexer.pos = token.start + 2;
        let mut start = lexer.pos;
        let end = token.end - 2;
        let mut fields = Vec::with_capacity(3);
        while lexer.pos < end {
            let c = lexer.bump().unwrap();
            match c {
                ';' => {
                    fields.push(&lexer.source[start..lexer.pos - 1]);
                    start = lexer.pos;
                }
                '\\' => {
                    lexer.bump();
                }
                '$' => lexer.dollar(0, false)?,
                '(' => lexer.balanced(')', 0)?,
                '\'' | '"' | '`' => lexer.quote(c, false, 0)?,
                _ => {}
            }
        }
        fields.push(&lexer.source[start..end]);
        fields
            .try_into()
            .map_err(|_| Error::new(end, "parse error near `))'"))
    }
    pub(super) fn word(&mut self, context: Context, start: usize) -> Result<Token<'a>> {
        let mut braces = 0usize;
        while let Some(c) = self.rest().chars().next() {
            let s = self.rest();
            if s.starts_with("=(")
                && matches!(context, Context::Command | Context::Assignment)
                && assignment(&self.source[start..self.pos + 1]).is_some()
            {
                self.pos += 2;
                return Ok(self.token(start, Kind::Array));
            }
            if s.starts_with("<(")
                || s.starts_with(">(")
                || (s.starts_with("=(")
                    && (self.pos == start || self.source[start..self.pos].ends_with('=')))
            {
                self.pos += 2;
                self.command_sub(0)?;
                continue;
            }
            if let Some(len) = number_range(s) {
                self.pos += len;
                continue;
            }
            if matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | ')') {
                break;
            }
            if c == '('
                && self.pos != start
                && (s.starts_with("()") || (self.options.sh_glob && !self.options.ksh_glob))
            {
                break;
            }
            if c == '}'
                && self.pos != start
                && braces == 0
                && !self.options.ignore_braces
                && s[1..]
                    .chars()
                    .next()
                    .is_none_or(|n| " \t\n;|&)".contains(n))
            {
                break;
            }
            self.bump();
            match c {
                '\\' => {
                    self.bump();
                }
                '\'' | '"' | '`' => self.quote(c, false, 0)?,
                '$' => self.dollar(0, false)?,
                '(' => self.balanced(')', 0)?,
                '{' => braces += 1,
                '}' => braces = braces.saturating_sub(1),
                _ => {}
            }
        }
        Ok(self.token(start, Kind::Word))
    }
}
