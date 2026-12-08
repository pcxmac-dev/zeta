// Follows zsh Src/lex.c; zsh's licence applies, see LICENSE.md.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DollarContext {
    Word,
    DoubleQuote,
    Arithmetic,
    HereDoc,
}

impl Lexer<'_> {
    /// Advance over one word character, escape, quoted string or substitution.
    pub fn word_part_end(mut self) -> Result<usize> {
        match self.bump() {
            Some(c @ ('\'' | '"' | '`')) => self.quote(c, false, 0)?,
            Some('$') => self.dollar(0, DollarContext::Word)?,
            Some('\\') => {
                self.bump();
            }
            _ => {}
        }
        Ok(self.pos)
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
                return Err(Error::new(self.pos - 1, format!("unmatched {quote}")));
            } else if quote == '"' && c == '$' {
                self.dollar(depth, DollarContext::DoubleQuote)?;
            } else if quote == '"' && c == '`' {
                self.quote('`', false, depth)?;
            }
        }
        Err(Error::new(self.pos, format!("unmatched {quote}")))
    }
    /// gethere scans an unquoted body like double-quoted input, except that
    /// both quote characters themselves are literal at the outermost level.
    pub fn here_expansions(&mut self) -> Result<()> {
        while let Some(c) = self.bump() {
            match c {
                '$' => self.dollar(0, DollarContext::HereDoc)?,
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
        self.check_depth(depth + 1)?;
        self.pos = (self.substitution)(Lexer {
            depth: self.depth + depth + 1,
            ..*self
        })?;
        Ok(())
    }
    fn dollar(&mut self, depth: usize, context: DollarContext) -> Result<()> {
        self.check_depth(depth)?;
        if self.rest().starts_with("((") && self.try_arithmetic(depth + 1)? {
            return Ok(());
        }
        match self.rest().chars().next() {
            Some('(') => {
                self.pos += 1;
                self.command_sub(depth)?;
            }
            Some('{') => {
                self.pos += 1;
                if context != DollarContext::Word {
                    self.quoted_parameter(depth + 1, context)?;
                } else {
                    let nest_braces = !self.options.ignore_braces
                        || self.rest().starts_with([' ', '\t', '|', '{']);
                    self.balanced('}', depth + 1, nest_braces)?;
                }
            }
            Some('[') => {
                self.pos += 1;
                self.math(']', depth + 1, None)?;
            }
            Some('\'') if context == DollarContext::Word => {
                self.pos += 1;
                self.quote('\'', true, depth + 1)?;
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn try_arithmetic(&mut self, depth: usize) -> Result<bool> {
        let mut math = *self;
        math.pos += 2;
        match math.math(')', depth, None) {
            Ok(()) if math.rest().starts_with(')') => {
                self.pos = math.pos + 1;
                Ok(true)
            }
            Err(e) if e.is_nesting_limit() => Err(e),
            _ => Ok(false),
        }
    }
    /// dquote_parse in arithmetic mode tracks parentheses and brackets.
    /// A bare quote is an arithmetic character here; quotes in a nested
    /// parameter or command substitution follow that substitution's rules.
    pub(super) fn math(
        &mut self,
        end: char,
        depth: usize,
        mut semis: Option<&mut Vec<usize>>,
    ) -> Result<()> {
        self.check_depth(depth)?;
        let (mut parens, mut brackets) = (0usize, 0usize);
        while let Some(c) = self.bump() {
            if c == end && parens == 0 && brackets == 0 {
                return Ok(());
            }
            match c {
                '\\' => {
                    self.bump();
                }
                '$' => self.dollar(depth, DollarContext::Arithmetic)?,
                '`' => self.quote(c, false, depth)?,
                '(' => parens += 1,
                '[' => brackets += 1,
                ')' if parens > 0 => parens -= 1,
                ']' if brackets > 0 => brackets -= 1,
                ')' | ']' => break,
                ';' if parens == 0 && brackets == 0 => {
                    if let Some(offsets) = semis.as_mut() {
                        offsets.push(self.pos - 1)
                    }
                }
                _ => {}
            }
        }
        Err(Error::new(self.pos, "parse error in arithmetic expression"))
    }
    fn quoted_parameter(&mut self, depth: usize, context: DollarContext) -> Result<()> {
        self.check_depth(depth)?;
        let nofork = self.rest().starts_with([' ', '\t', '|', '{']);
        let mut braces = 0usize;
        while let Some(c) = self.bump() {
            match c {
                '}' if braces == 0 => return Ok(()),
                '}' => braces -= 1,
                '{' if nofork => braces += 1,
                '\n' if context == DollarContext::DoubleQuote && self.options.csh_junkie_quotes => {
                    return Err(Error::new(self.pos - 1, "unmatched \""));
                }
                '\\' => {
                    self.bump();
                }
                '"' | '`' => self.quote(c, false, depth)?,
                '$' => self.dollar(depth, context)?,
                _ => {}
            }
        }
        if context == DollarContext::HereDoc {
            Ok(())
        } else {
            Err(Error::new(self.pos, "unmatched \""))
        }
    }
    pub(super) fn balanced(&mut self, close: char, depth: usize, nest_braces: bool) -> Result<()> {
        self.check_depth(depth)?;
        while let Some(c) = self.bump() {
            if c == close {
                return Ok(());
            }
            match c {
                '\\' => {
                    self.bump();
                }
                '\'' | '"' | '`' => self.quote(c, false, depth)?,
                '$' => self.dollar(depth, DollarContext::Word)?,
                '(' if close == ')' => self.balanced(')', depth + 1, nest_braces)?,
                '{' if close == '}' && nest_braces => self.balanced('}', depth + 1, nest_braces)?,
                '[' if close == ']' => self.balanced(']', depth + 1, nest_braces)?,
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
        let start = lexer.pos;
        let mut semis = Vec::with_capacity(2);
        lexer.math(')', 0, Some(&mut semis))?;
        let [first, second] = semis[..] else {
            return Err(Error::new(token.end - 2, "parse error near `))'"));
        };
        Ok([
            &lexer.source[start..first],
            &lexer.source[first + 1..second],
            &lexer.source[second + 1..token.end - 2],
        ])
    }
    pub(super) fn word(&mut self, context: Context, start: usize) -> Result<Token<'a>> {
        let mut braces = 0usize;
        let mut parens = 0usize;
        let mut unmatched_brace_end = None;
        while let Some(c) = self.rest().chars().next() {
            let s = self.rest();
            if s.starts_with("=(")
                && matches!(context, Context::Command | Context::Assignment)
                && self
                    .options
                    .assignment(&self.source[start..self.pos + 1])
                    .is_some_and(|(_, _, rhs)| rhs.is_empty())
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
            if let Some(len) = numeric_glob_len(s.as_bytes()) {
                self.pos += len;
                continue;
            }
            if matches!(c, ';' | '&' | '<' | '>')
                || (parens == 0 && matches!(c, ' ' | '\t' | '\n' | '|' | ')'))
            {
                break;
            }
            if c == '('
                && self.pos != start
                && (s.starts_with("()") || (self.options.sh_glob && !self.options.ksh_glob))
            {
                break;
            }
            self.bump();
            match c {
                '\\' => {
                    self.bump();
                }
                '\'' | '"' | '`' => self.quote(c, false, 0)?,
                '$' => self.dollar(0, DollarContext::Word)?,
                '(' => parens += 1,
                ')' => parens -= 1,
                '{' => braces += 1,
                '}' if braces == 0 => unmatched_brace_end = Some(self.pos),
                '}' => braces -= 1,
                _ => {}
            }
        }
        // lex.c's {foo} rule applies to the last character of a completed STRING.
        if unmatched_brace_end == Some(self.pos)
            && self.pos > start + 1
            && !self.options.ignore_braces
            && !(matches!(context, Context::Command | Context::Assignment)
                && self
                    .options
                    .assignment(&self.source[start..self.pos])
                    .is_some())
        {
            self.pos -= 1;
        }
        Ok(self.token(start, Kind::Word))
    }
}
