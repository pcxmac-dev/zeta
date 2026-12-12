// Follows zsh Src/lex.c and Src/zsh.h; zsh's licence applies, see LICENSE.md.
pub mod heredoc;
mod word;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub posix_identifiers: bool,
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
            posix_identifiers: false,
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

const KEYWORDS: &[&str] = &[
    "!",
    "[[",
    "]]",
    "{",
    "}",
    "case",
    "coproc",
    "declare",
    "do",
    "done",
    "elif",
    "else",
    "end",
    "esac",
    "export",
    "fi",
    "float",
    "for",
    "foreach",
    "function",
    "if",
    "integer",
    "local",
    "nocorrect",
    "readonly",
    "repeat",
    "select",
    "then",
    "time",
    "typeset",
    "until",
    "while",
    "in",
    "always",
];

pub fn reserved_word(s: &str) -> bool {
    KEYWORDS.contains(&s) && !matches!(s, "in" | "always" | "]]")
}

impl<'a> Token<'a> {
    /// Grammar spelling after line-continuation removal. The AST keeps raw
    /// source spelling for words in ordinary argument positions.
    pub fn syntax(self) -> &'a str {
        if self.kind == Kind::Operator && self.raw.starts_with('(') && self.raw.ends_with(')') {
            return "()";
        }
        if self.kind == Kind::Word && self.raw.contains("\\\n") {
            let joined = self.raw.replace("\\\n", "");
            if let Some(&keyword) = KEYWORDS.iter().find(|k| **k == joined) {
                return keyword;
            }
        }
        self.raw
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub message: String,
}
impl Error {
    pub fn is_nesting_limit(&self) -> bool {
        self.message == "nesting too deep"
    }

    pub fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
/// Parse through the matching right parenthesis, returning the next byte offset.
pub type Substitution = fn(Lexer<'_>) -> Result<usize>;

#[derive(Clone, Copy)]
pub struct Lexer<'a> {
    pub source: &'a str,
    pub encoding: SourceEncoding,
    pub pos: usize,
    pub options: Options,
    pub depth: usize,
    pub depth_limit: usize,
    pub substitution: Substitution,
}

pub fn base_identifier(s: &str) -> bool {
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        return s.bytes().all(|b| b.is_ascii_digit());
    }
    let s = s.strip_prefix('.').unwrap_or(s);
    let mut parts = s.split('.');
    parts.clone().count() <= 2
        && parts.all(|p| !p.is_empty() && p.chars().all(|c| c == '_' || c.is_alphanumeric()))
}

fn name_end(s: &str) -> Option<usize> {
    let prefix = s.find(['[', '+', '=']).unwrap_or(s.len());
    let mut end = prefix;
    if !base_identifier(&s[..prefix]) {
        return None;
    }
    if s[end..].starts_with('[') {
        let mut nesting = 0;
        let mut quote = None;
        let mut escaped = false;
        let mut closing = None;
        for (i, c) in s[end..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' && quote != Some('\'') {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if q == c {
                    quote = None
                }
                continue;
            }
            match c {
                '\'' | '"' | '`' => quote = Some(c),
                '[' => nesting += 1,
                ']' => {
                    nesting -= 1;
                    if nesting == 0 {
                        closing = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        end += closing?;
    }
    Some(end)
}

pub fn identifier(s: &str) -> bool {
    name_end(s) == Some(s.len())
}

impl Options {
    pub fn assignment(self, s: &str) -> Option<(&str, bool, &str)> {
        let end = name_end(s)?;
        if self.posix_identifiers && !s[..end].split('[').next()?.is_ascii() {
            return None;
        }
        let append = s[end..].starts_with('+');
        Some((
            &s[..end],
            append,
            s[end + usize::from(append)..].strip_prefix('=')?,
        ))
    }
}

pub fn assignment(s: &str) -> Option<(&str, bool, &str)> {
    Options::default().assignment(s)
}

const REDIRS: &[&str] = &[
    ">>&!", ">>&|", "&>>!", "&>>|", ">>&", ">>!", ">>|", "&>>", "&>!", "&>|", ">&!", ">&|", "<<<",
    "<<-", ">>", ">&", ">!", ">|", "&>", "<<", "<&", "<>", "<", ">",
];

/// Redirection operator at a token boundary, excluding process substitutions
/// and numeric glob ranges. The caller handles an optional descriptor.
pub fn redirection_operator(s: &str) -> Option<&str> {
    if s.starts_with("<(") || s.starts_with(">(") || numeric_glob_len(s.as_bytes()).is_some() {
        return None;
    }
    if s.starts_with("<<(") || s.starts_with(">>(") {
        return Some(&s[..1]);
    }
    REDIRS.iter().copied().find(|op| s.starts_with(op))
}

/// Byte length of the leading numeric filename pattern, including both angle brackets.
pub fn numeric_glob_len(s: &[u8]) -> Option<usize> {
    let digits = |b: &[u8]| b.iter().take_while(|n| n.is_ascii_digit()).count();
    let lower = s.strip_prefix(b"<")?;
    let upper = lower[digits(lower)..].strip_prefix(b"-")?;
    let rest = &upper[digits(upper)..];
    rest.starts_with(b">").then(|| s.len() - rest.len() + 1)
}

impl<'a> Lexer<'a> {
    pub fn check_depth(&self, extra: usize) -> Result<()> {
        if self.depth + extra > self.depth_limit {
            Err(Error::new(self.pos, "nesting too deep"))
        } else {
            Ok(())
        }
    }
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
        let fd = if s.as_bytes()[0].is_ascii_digit()
            && (s[1..].starts_with(['<', '>']) || s[1..].starts_with("&>"))
        {
            1
        } else {
            0
        };
        let rest = &s[fd..];
        if let Some(op) = redirection_operator(rest) {
            return Ok(self.take(start, fd + op.len(), Kind::Redirection));
        }
        if s.starts_with("((") && context == Context::Command && self.try_arithmetic(1)? {
            return Ok(self.token(start, Kind::Arithmetic));
        }
        for op in [
            ";|", ";&", ";;", "&&", "||", "|&", "&!", "&|", "()", ";", "&", "|", ")",
        ] {
            if s.starts_with(op) && !(op == "||" && context == Context::Case) {
                return Ok(self.take(start, op.len(), Kind::Operator));
            }
        }
        if s.starts_with('(')
            && (matches!(context, Context::Command | Context::Condition) || self.options.sh_glob)
        {
            return Ok(self.take(start, 1, Kind::Operator));
        }
        if s.starts_with('{') && context == Context::Command && !self.options.ignore_braces {
            return Ok(self.take(start, 1, Kind::Word));
        }
        self.word(context, start)
    }
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceEncoding {
    Utf8,
    SingleByte,
}

/// Read shell source using native text line endings on Windows.
pub fn read_script(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    read_script_from(std::fs::File::open(path)?)
}
/// Read from the same handle whose permissions the caller inspected.
pub fn read_script_from(file: std::fs::File) -> std::io::Result<Vec<u8>> {
    Ok(normalize_script(read_bounded(file, MAX_SOURCE_BYTES)?))
}

pub const MAX_SOURCE_BYTES: u64 = 64 << 20;

/// Read one byte past the limit to distinguish EOF from truncated input.
/// A metadata length check alone misses growing files and pipes.
pub fn read_bounded(reader: impl std::io::Read, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{self, Read};
    let mut bytes = vec![];
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "input exceeds byte limit",
        ));
    }
    Ok(bytes)
}

#[test]
fn bounded_reads_stop_at_first_excess_byte() {
    let mut input = &b"abcdef"[..];
    assert_eq!(
        read_bounded(&mut input, 3).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(input, b"ef");
    assert_eq!(read_bounded(input, 2).unwrap(), b"ef");
}

pub fn normalize_script(bytes: Vec<u8>) -> Vec<u8> {
    #[cfg(windows)]
    if bytes.windows(2).any(|p| p == b"\r\n") {
        return bytes
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| (!(b == b'\r' && bytes.get(i + 1) == Some(&b'\n'))).then_some(b))
            .collect();
    }
    bytes
}

pub struct DecodedSource<'a>(std::borrow::Cow<'a, str>);

impl std::ops::Deref for DecodedSource<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl DecodedSource<'_> {
    pub fn encoding(&self) -> SourceEncoding {
        match &self.0 {
            std::borrow::Cow::Borrowed(_) => SourceEncoding::Utf8,
            std::borrow::Cow::Owned(_) => SourceEncoding::SingleByte,
        }
    }
}

/// Shell syntax is ASCII. For legacy single-byte scripts preserve every byte
/// as a distinct character when the file has no valid UTF-8 representation.
pub fn decode_source(bytes: &[u8]) -> DecodedSource<'_> {
    DecodedSource(match std::str::from_utf8(bytes) {
        Ok(s) => s.into(),
        Err(_) => bytes
            .iter()
            .map(|&b| char::from(b))
            .collect::<String>()
            .into(),
    })
}

/// Text and its byte representation for here-document delimiter comparison.
pub trait ParseSource {
    /// Byte offsets of newlines in a repeatedly evaluated source, when indexed.
    fn newline_offsets(&self) -> Option<&[usize]> {
        None
    }
    fn source(&self) -> (&str, SourceEncoding);
}

impl<T: AsRef<str> + ?Sized> ParseSource for T {
    fn source(&self) -> (&str, SourceEncoding) {
        (self.as_ref(), SourceEncoding::Utf8)
    }
}

impl ParseSource for DecodedSource<'_> {
    fn source(&self) -> (&str, SourceEncoding) {
        (self, self.encoding())
    }
}
