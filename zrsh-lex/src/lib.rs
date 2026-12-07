// Follows zsh Src/lex.c and Src/zsh.h; zsh's licence applies, see LICENSE.md.
pub mod heredoc;
mod word;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub interactive: bool,
    pub interactive_comments: bool,
    pub sh_glob: bool,
    pub ksh_glob: bool,
    pub ignore_braces: bool,
    pub ignore_close_braces: bool,
    pub csh_junkie_quotes: bool,
    pub csh_junkie_loops: bool,
    pub rc_quotes: bool,
    pub short_loops: bool,
    pub short_repeat: bool,
    pub multi_func_def: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            interactive: false,
            interactive_comments: false,
            sh_glob: false,
            ksh_glob: false,
            ignore_braces: false,
            ignore_close_braces: false,
            csh_junkie_quotes: false,
            csh_junkie_loops: false,
            rc_quotes: false,
            short_loops: true,
            short_repeat: false,
            multi_func_def: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Command,
    Argument,
    Assignment,
    Pattern,
    Condition,
    Case,
    Delimiter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    Array,
    Arithmetic,
    Redirection,
    Operator,
    Newline,
    End,
}

#[derive(Clone, Copy, Debug)]
pub struct Token<'a> {
    pub kind: Kind,
    pub raw: &'a str,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub message: String,
}
impl Error {
    pub fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
/// Parse through the matching right parenthesis, returning the next byte offset.
pub type Substitution = fn(&str, usize, Options, usize) -> Result<usize>;

#[derive(Clone, Copy)]
pub struct Lexer<'a> {
    pub source: &'a str,
    pub pos: usize,
    pub options: Options,
    pub depth: usize,
    pub substitution: Substitution,
}

pub fn identifier(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c == '_' || c.is_alphanumeric())
}

pub fn assignment(s: &str) -> Option<(&str, bool, &str)> {
    let prefix = s.find(|c| ['[', '+', '='].contains(&c))?;
    let mut end = prefix;
    if !identifier(&s[..prefix]) {
        return None;
    }
    if s[end..].starts_with('[') {
        end += s[end..].rfind("]=").or_else(|| s[end..].rfind("]+="))? + 1;
    }
    let append = s[end..].starts_with('+');
    Some((
        &s[..end],
        append,
        s[end + usize::from(append)..].strip_prefix('=')?,
    ))
}

const REDIRS: &[&str] = &[
    ">>&!", ">>&|", "&>>!", "&>>|", ">>&", ">>!", ">>|", "&>>", "&>!", "&>|", ">&!", ">&|", "<<<",
    "<<-", ">>", ">&", ">!", ">|", "&>", "<<", "<&", "<>", "<", ">",
];

fn number_range(s: &str) -> Option<usize> {
    let body = s.strip_prefix('<')?.split_once('>')?.0;
    let (a, b) = body.split_once('-')?;
    (a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())).then_some(body.len() + 2)
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.pos..]
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.rest().chars().next()?;
        self.pos += c.len_utf8();
        Some(c)
    }
    fn token(&self, start: usize, kind: Kind) -> Token<'a> {
        Token {
            kind,
            raw: &self.source[start..self.pos],
            start,
            end: self.pos,
        }
    }
    fn take(&mut self, start: usize, n: usize, kind: Kind) -> Token<'a> {
        self.pos += n;
        self.token(start, kind)
    }
    pub fn next(&mut self, context: Context) -> Result<Token<'a>> {
        loop {
            let s = self.rest();
            if s.starts_with([' ', '\t']) {
                self.pos += 1;
            } else if s.starts_with("\\\n") {
                self.pos += 2;
            } else if s.starts_with('#')
                && (!self.options.interactive || self.options.interactive_comments)
            {
                self.pos += s.find('\n').unwrap_or(s.len());
            } else {
                break;
            }
        }
        let start = self.pos;
        let s = self.rest();
        if s.is_empty() {
            return Ok(self.token(start, Kind::End));
        }
        if s.starts_with('\n') {
            return Ok(self.take(start, 1, Kind::Newline));
        }
        let fd = if s.as_bytes()[0].is_ascii_digit() && s[1..].starts_with(['<', '>']) {
            1
        } else if !self.options.ignore_braces
            && let Some((name, tail)) = s.strip_prefix('{').and_then(|v| v.split_once('}'))
            && identifier(name)
            && tail.starts_with(['<', '>'])
        {
            name.len() + 2
        } else {
            0
        };
        let rest = &s[fd..];
        if !rest.starts_with("<(")
            && !rest.starts_with(">(")
            && number_range(rest).is_none()
            && let Some(op) = REDIRS.iter().find(|op| rest.starts_with(**op))
        {
            let len = if rest.starts_with("<<(") || rest.starts_with(">>(") {
                1
            } else {
                op.len()
            };
            return Ok(self.take(start, fd + len, Kind::Redirection));
        }
        if s.starts_with("((") && context == Context::Command {
            let mut math = *self;
            math.pos += 2;
            if math.balanced(')', 0).is_ok() && math.rest().starts_with(')') {
                self.pos = math.pos + 1;
                return Ok(self.token(start, Kind::Arithmetic));
            }
        }
        for op in [
            ";|", ";&", ";;", "&&", "||", "|&", "&!", "&|", "()", ";", "&", "|", ")",
        ] {
            if s.starts_with(op) && !(op == "||" && context == Context::Case) {
                return Ok(self.take(start, op.len(), Kind::Operator));
            }
        }
        if s.starts_with('(')
            && (matches!(
                context,
                Context::Command | Context::Condition | Context::Case
            ) || self.options.sh_glob)
        {
            return Ok(self.take(start, 1, Kind::Operator));
        }
        if s.starts_with('{')
            && context == Context::Command
            && !self.options.ignore_braces
            && !s[1..]
                .split([' ', '\t', '\n', ';', '|', '&', '(', ')'])
                .next()
                .unwrap_or("")
                .contains(['}', ','])
        {
            return Ok(self.take(start, 1, Kind::Word));
        }
        self.word(context, start)
    }
}

#[cfg(test)]
mod tests;
