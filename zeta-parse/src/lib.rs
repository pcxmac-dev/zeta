// Follows zsh Src/parse.c; zsh's licence applies, see LICENSE.md.
pub mod ast;
pub mod binary;
mod compound;
mod condition;
mod dump;
use ast::*;
use zeta_lex::{
    Context,
    Context::{Argument, Assignment, Command, Delimiter},
    Kind, Lexer, Token,
    heredoc::HereDoc,
};
pub use zeta_lex::{
    DecodedSource, Error, MAX_SOURCE_BYTES, Options, ParseSource, Result, SourceEncoding,
    decode_source, read_bounded, read_script,
};

pub fn parse(source: &(impl ParseSource + ?Sized)) -> Result<Script<'_>> {
    parse_with(source, Options::default())
}

pub fn parse_with(source: &(impl ParseSource + ?Sized), options: Options) -> Result<Script<'_>> {
    let (source, encoding) = source.source();
    // Ordinary scripts use the caller's stack. Retry deep input on a stack
    // sized for the full recursive grammar, including unoptimized builds.
    let parse_at_limit = |depth_limit| {
        parse_script(Lexer {
            source,
            pos: 0,
            options,
            depth: 0,
            depth_limit,
            encoding,
            substitution,
        })
    };
    match parse_at_limit(16) {
        Err(e) if e.is_nesting_limit() => deep_stack(|| parse_at_limit(MAX_NESTING))
            .map_err(|err| Error::new(e.offset, err.to_string()))?,
        result => result,
    }
}
fn deep_stack<T: Send>(work: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        Ok(std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn_scoped(scope, work)?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

pub const MAX_NESTING: usize = 1024;

fn parse_script(lex: Lexer<'_>) -> Result<Script<'_>> {
    let mut p = Parser::new(lex);
    let list = p.list_items(&[], true)?;
    let t = p.peek(Command)?;
    if t.kind != Kind::End {
        return Err(unexpected(t));
    }
    Ok(Script {
        list,
        documents: p.documents,
    })
}

/// Original byte ranges for interactive history. Quoted words and nested substitutions
/// retain their spelling. Here-document bodies and comments bypass bang expansion.
#[derive(Default)]
pub struct HistoryTokens {
    pub words: Vec<std::ops::Range<usize>>,
    pub literal: Vec<std::ops::Range<usize>>,
}

pub fn history_tokens(source: &DecodedSource<'_>, comments: bool) -> HistoryTokens {
    let mut lex = Lexer {
        source,
        encoding: source.encoding(),
        pos: 0,
        options: Options {
            interactive: true,
            interactive_comments: comments,
            ..Default::default()
        },
        depth: 0,
        depth_limit: 16,
        substitution,
    };
    let len = |s: &str| match source.encoding() {
        SourceEncoding::Utf8 => s.len(),
        SourceEncoding::SingleByte => s.chars().count(),
    };
    let mut result = HistoryTokens::default();
    let mut context = Command;
    let mut byte = 0;
    let mut delimiter = None;
    let mut pending = Vec::<HereDoc>::new();
    while lex.pos < source.len() {
        let previous = lex.pos;
        let token = match lex.next(context) {
            Ok(token) => token,
            Err(_) => {
                // !# and explicitly injected history can end in a partial word.
                let rest = &source[previous..];
                let raw = rest.trim_start_matches([' ', '\t']);
                if !raw.is_empty() {
                    let end = byte + len(rest);
                    result.words.push(end - len(raw)..end);
                }
                break;
            }
        };
        let gap = &source[previous..token.start];
        let start = byte + len(gap);
        if comments && let Some(i) = gap.find('#') {
            result.literal.push(byte + len(&gap[..i])..start);
        }
        byte = start + len(token.raw);
        if token.kind == Kind::End {
            break;
        }
        if token.kind == Kind::Newline {
            for mut doc in pending.drain(..) {
                let end = doc.read(source, lex.pos);
                let stop = byte + len(&source[lex.pos..end]);
                result.literal.push(byte..stop);
                byte = stop;
                lex.pos = end;
            }
        } else {
            result.words.push(start..byte);
            if let Some(tabs) = delimiter.take() {
                pending.push(HereDoc::with_encoding(token.raw, tabs, false, lex.encoding));
            }
            if token.kind == Kind::Redirection {
                delimiter = match token.raw.trim_start_matches(|c: char| c.is_ascii_digit()) {
                    "<<" => Some(false),
                    "<<-" => Some(true),
                    _ => None,
                };
            }
        }
        context = if matches!(token.kind, Kind::Operator | Kind::Newline) {
            Command
        } else {
            Argument
        };
    }
    result
}

/// Lex parameter (z)/(Z) words, preserving quoting and incomplete input.
pub fn parameter_words<'a>(source: &'a DecodedSource<'_>, flags: &str) -> Vec<&'a str> {
    let mut lexer = Lexer {
        source,
        encoding: source.encoding(),
        pos: 0,
        options: Options {
            interactive: true,
            ..Default::default()
        },
        depth: 0,
        depth_limit: 16,
        substitution,
    };
    let mut words = Vec::new();
    let mut context = Command;
    let mut after_operand = None;
    let mut array = false;
    let mut for_header = false;
    loop {
        let tail = &source[lexer.pos..];
        let raw = tail.trim_start_matches([' ', '\t']);
        lexer.pos += tail.len() - raw.len();
        if raw.is_empty() {
            break;
        }
        if raw.starts_with('#') && flags.contains(['c', 'C']) {
            let end = raw.find('\n').unwrap_or(raw.len());
            if !flags.contains('C') {
                words.push(&raw[..end]);
            }
            lexer.pos += end;
            continue;
        }
        let math_for = for_header && raw.starts_with("((");
        let Ok(token) = lexer.next(if math_for { Command } else { context }) else {
            words.push(raw);
            break;
        };
        if token.kind == Kind::End {
            break;
        }
        if token.kind == Kind::Arithmetic && math_for {
            if let Ok(parts) = lexer.for_clauses(token) {
                words.push("((");
                for (i, part) in parts.into_iter().enumerate() {
                    let start = part.as_ptr() as usize - source.as_ptr() as usize;
                    words.push(source[start..start + part.len() + usize::from(i < 2)].trim_start());
                }
                words.push("))");
            } else {
                words.push(token.raw);
            }
        } else if token.kind == Kind::Newline {
            if !flags.contains('n') {
                words.push(";");
            }
        } else if token.raw == "(" && raw.starts_with("((") && !raw.contains(')') {
            words.push(raw);
            break;
        } else {
            words.push(token.raw);
        }
        for_header = context == Command && token.raw == "for";
        if token.kind == Kind::Redirection
            || for_header
            || context == Command && token.raw == "repeat"
        {
            after_operand = Some(context);
            context = Argument;
        } else if let Some(previous) = after_operand.take() {
            context = previous;
        } else if token.kind == Kind::Array {
            array = true;
            context = Argument;
        } else if token.raw == ")" {
            context = if array { Command } else { Argument };
            array = false;
        } else if matches!(token.kind, Kind::Operator | Kind::Newline)
            || context == Command
                && (matches!(token.raw, "{" | "do" | "then" | "else" | "elif")
                    || lexer.options.assignment(token.raw).is_some())
        {
            context = Command;
        } else {
            context = Argument;
        }
    }
    words
}

/// Return the byte offset immediately after a command substitution's closing parenthesis.
pub fn command_sub_end(source: &str, encoding: SourceEncoding) -> Result<usize> {
    word_boundary(source, encoding, substitution)
}

/// End of one lexical part, including any quoted or nested substitutions.
pub fn word_part_end(source: &str, encoding: SourceEncoding) -> Result<usize> {
    word_boundary(source, encoding, |lex| lex.word_part_end())
}

fn word_boundary(
    source: &str,
    encoding: SourceEncoding,
    scan: fn(Lexer<'_>) -> Result<usize>,
) -> Result<usize> {
    let at_limit = |depth_limit| {
        scan(Lexer {
            source,
            pos: 0,
            options: Options::default(),
            depth: 0,
            depth_limit,
            encoding,
            substitution,
        })
    };
    match at_limit(16) {
        Err(e) if e.is_nesting_limit() => deep_stack(|| at_limit(MAX_NESTING))
            .map_err(|err| Error::new(e.offset, err.to_string()))?,
        result => result,
    }
}

fn substitution(lex: Lexer<'_>) -> Result<usize> {
    let mut p = Parser::new(lex);
    p.list_items(&[")"], true)?;
    p.expect(Command, ")")?;
    Ok(p.lex.pos)
}

fn unexpected(t: Token<'_>) -> Error {
    let raw = t.raw.split('\n').next().unwrap_or("");
    let mut near: String = raw.chars().take(20).collect();
    if near.chars().count() == 20 {
        near.push_str("...")
    }
    if near.is_empty() {
        near = "\\n".into()
    }
    Error::new(t.start, format!("parse error near `{near}'"))
}

struct Parser<'a> {
    lex: Lexer<'a>,
    cache: Option<(Context, Token<'a>)>,
    in_time: bool,
    documents: Vec<HereDoc>,
    pending: Vec<usize>,
}
impl<'a> Parser<'a> {
    fn new(lex: Lexer<'a>) -> Self {
        Self {
            lex,
            cache: None,
            in_time: false,
            documents: vec![],
            pending: vec![],
        }
    }
    fn peek(&mut self, c: Context) -> Result<Token<'a>> {
        if let Some((context, t)) = self.cache
            && context == c
        {
            return Ok(t);
        }
        let t = {
            let mut lex = self.lex;
            lex.next(c)?
        };
        self.cache = Some((c, t));
        Ok(t)
    }
    fn pop(&mut self, c: Context) -> Result<Token<'a>> {
        let t = self.peek(c)?;
        self.lex.pos = t.end;
        self.cache = None;
        if t.kind == Kind::Newline {
            for i in self.pending.drain(..) {
                let doc = &mut self.documents[i];
                self.lex.pos = doc.read(self.lex.source, self.lex.pos);
                if !doc.quoted {
                    let mut body = Lexer {
                        source: &doc.text,
                        pos: 0,
                        ..self.lex
                    };
                    body.here_expansions()
                        .map_err(|err| Error::new(self.lex.pos, err.message))?;
                }
            }
        }
        Ok(t)
    }
    fn eat(&mut self, c: Context, raw: &str) -> Result<bool> {
        if self.peek(c)?.syntax() == raw {
            self.pop(c)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn expect(&mut self, c: Context, raw: &str) -> Result<()> {
        let t = self.pop(c)?;
        if t.syntax() == raw {
            Ok(())
        } else {
            Err(unexpected(t))
        }
    }
    fn word(&mut self, c: Context) -> Result<&'a str> {
        let t = self.pop(c)?;
        if t.kind == Kind::Word {
            Ok(t.raw)
        } else {
            Err(unexpected(t))
        }
    }
    fn separators(&mut self) -> Result<()> {
        while matches!(self.peek(Command)?.raw, "\n" | ";") {
            self.pop(Command)?;
        }
        Ok(())
    }
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.lex.check_depth(1)?;
        self.lex.depth += 1;
        let result = parse(self);
        self.lex.depth -= 1;
        result
    }
    fn list(&mut self, stops: &[&str]) -> Result<List<'a>> {
        self.list_items(stops, false)
    }
    fn list_items(&mut self, stops: &[&str], event: bool) -> Result<List<'a>> {
        let mut list = vec![];
        loop {
            self.separators()?;
            let t = self.peek(Command)?;
            if t.kind == Kind::End || stops.contains(&t.syntax()) {
                break;
            }
            let Some(mut item) = self.sublist()? else {
                if event {
                    return Err(unexpected(t));
                }
                self.separators()?;
                break;
            };
            let end = self.peek(Command)?.raw;
            item.end = match end {
                "&" => Terminator::Async,
                "&!" | "&|" => Terminator::Disown,
                _ => Terminator::Sync,
            };
            list.push(item);
            if !matches!(end, "&" | "&!" | "&|" | ";" | "\n") {
                break;
            }
            self.pop(Command)?;
        }
        Ok(list)
    }
    fn sublist(&mut self) -> Result<Option<ListItem<'a>>> {
        let start = self.peek(Command)?.start;
        let first_doc = self.documents.len();
        let Some(first) = self.pipeline()? else {
            return Ok(None);
        };
        let mut rest = vec![];
        while matches!(self.peek(Command)?.raw, "&&" | "||") {
            let op = self.pop(Command)?;
            self.separators()?;
            if !self.can_start()? {
                break;
            }
            let Some(next) = self.pipeline()? else { break };
            rest.push((
                if op.raw == "&&" {
                    Logic::And
                } else {
                    Logic::Or
                },
                next,
            ));
        }
        Ok(Some(ListItem {
            source: &self.lex.source[start..self.lex.pos],
            pending_documents: self
                .pending
                .iter()
                .copied()
                .filter(|i| *i >= first_doc)
                .collect(),
            first,
            rest,
            end: Terminator::Sync,
        }))
    }
    fn can_start(&mut self) -> Result<bool> {
        let t = self.peek(Command)?;
        Ok(match t.kind {
            Kind::Word => !reserved_end(t.syntax()),
            Kind::Operator => matches!(t.syntax(), "(" | "()"),
            Kind::End | Kind::Newline => false,
            _ => true,
        })
    }
    fn short_body(&mut self) -> Result<List<'a>> {
        if self.can_start()? {
            Ok(self.sublist()?.into_iter().collect())
        } else {
            Ok(vec![])
        }
    }
    fn pipeline(&mut self) -> Result<Option<Pipeline<'a>>> {
        let start = self.peek(Command)?.start;
        let prefix = match self.peek(Command)?.syntax() {
            "!" => Some(Prefix::Not),
            "coproc" => Some(Prefix::Coproc),
            _ => None,
        };
        if prefix.is_some() {
            self.pop(Command)?;
        }
        let mut commands = vec![];
        let mut pipes = vec![];
        if prefix.is_none() || self.can_start()? {
            if let Some(command) = self.command()? {
                commands.push(command);
            }
            while !commands.is_empty() && matches!(self.peek(Command)?.raw, "|" | "|&") {
                pipes.push(if self.pop(Command)?.raw == "|" {
                    Pipe::Stdout
                } else {
                    Pipe::StdoutStderr
                });
                self.separators()?;
                let Some(next) = self.command()? else {
                    return Err(unexpected(self.peek(Command)?));
                };
                commands.push(next);
            }
        }
        if commands.is_empty() && prefix.is_none() {
            return Ok(None);
        }
        Ok(Some(Pipeline {
            source: &self.lex.source[start..self.lex.pos],
            prefix,
            commands,
            pipes,
        }))
    }
    fn command(&mut self) -> Result<Option<ast::Command<'a>>> {
        let start = self.peek(Command)?.start;
        let first_document = self.documents.len();
        let mut redirections = vec![];
        while self.peek(Command)?.kind == Kind::Redirection {
            redirections.push(self.redirect(Command)?);
        }
        let t = self.peek(Command)?;
        let mut form = match t.syntax() {
            "for" | "foreach" | "select" => self.nested(Self::for_loop)?,
            "while" | "until" => self.nested(Self::while_loop)?,
            "repeat" => self.nested(Self::repeat)?,
            "if" => self.nested(Self::if_command)?,
            "case" => self.nested(Self::case_command)?,
            "[[" => self.nested(Self::test_command)?,
            "(" => {
                self.pop(Command)?;
                let list = self.nested(|p| p.list(&[")"]))?;
                self.expect(Command, ")")?;
                Form::Subshell(list)
            }
            "{" => {
                let body = self.nested(Self::braces)?;
                if self.eat(Command, "always")? {
                    self.separators()?;
                    Form::Always {
                        body,
                        cleanup: self.nested(Self::braces)?,
                    }
                } else {
                    Form::Group(body)
                }
            }
            "time" if !self.in_time => {
                self.pop(Command)?;
                self.in_time = true;
                let timed = if self.can_start()? {
                    self.nested(Self::pipeline)?.map(Box::new)
                } else {
                    None
                };
                self.in_time = false;
                Form::Time(timed)
            }
            "function" => {
                self.pop(Command)?;
                self.function(None)?
            }
            "()" => {
                self.pop(Command)?;
                self.function(Some(vec![]))?
            }
            _ if t.kind == Kind::Arithmetic => {
                self.pop(Command)?;
                Form::Arithmetic(&t.raw[2..t.raw.len() - 2])
            }
            _ => self.simple(&mut redirections)?,
        };
        loop {
            let t = self.peek(Argument)?;
            if t.kind == Kind::Redirection {
                redirections.push(self.redirect(Argument)?);
            } else if let Form::Function {
                names, arguments, ..
            } = &mut form
                && names.is_empty()
                && t.kind == Kind::Word
                && !self.closing_brace(t.raw)
            {
                arguments.push(self.pop(Argument)?.raw);
            } else {
                break;
            }
        }
        // par_simple leaves isnull set when it consumed only NOCORRECT.
        if redirections.is_empty()
            && matches!(&form, Form::Simple(parts)
            if parts.iter().all(|p| matches!(p, Part::Precommand("nocorrect"))))
        {
            return Ok(None);
        }
        if let Form::Function {
            definition,
            documents,
            ..
        } = &mut form
        {
            *definition = &self.lex.source[start..self.lex.pos];
            *documents = first_document..self.documents.len();
        }
        Ok(Some(ast::Command {
            source: self.lex.source[start..self.lex.pos].trim_end(),
            form,
            redirections,
        }))
    }
    fn braces(&mut self) -> Result<List<'a>> {
        self.expect(Command, "{")?;
        let body = self.list(&["}"])?;
        self.expect(Command, "}")?;
        Ok(body)
    }
    fn redirect(&mut self, c: Context) -> Result<Redirect<'a>> {
        let t = self.pop(c)?;
        let i = t.raw.find(['<', '>', '&']).unwrap();
        let operator = &t.raw[i..];
        let target = self.pop(if matches!(operator, "<<" | "<<-") {
            Delimiter
        } else {
            Argument
        })?;
        if target.kind != Kind::Word
            || self.closing_brace(target.raw)
            || (operator == "<" && target.raw.starts_with(">("))
            || (matches!(operator, ">" | ">!" | ">|") && target.raw.starts_with("<("))
            || (matches!(operator, "<<" | "<<-") && target.raw.replace("\\\n", "").contains('\n'))
        {
            return Err(unexpected(target));
        }
        let target = target.raw;
        let document = if matches!(operator, "<<" | "<<-") {
            let i = self.documents.len();
            self.documents.push(HereDoc::with_encoding(
                target,
                operator == "<<-",
                self.lex.options.rc_quotes,
                self.lex.encoding,
            ));
            self.pending.push(i);
            Some(i)
        } else {
            None
        };
        Ok(Redirect {
            fd: (i != 0).then_some(&t.raw[..i]),
            operator,
            target,
            document,
        })
    }
    fn words(&mut self, newlines: bool) -> Result<Vec<&'a str>> {
        let mut words = vec![];
        loop {
            let t = self.peek(Argument)?;
            if newlines && matches!(t.raw, ";" | "\n") {
                self.pop(Argument)?;
            } else if t.kind == Kind::Word && !self.closing_brace(t.raw) {
                words.push(self.pop(Argument)?.raw);
            } else {
                break;
            }
        }
        Ok(words)
    }
    fn function(&mut self, names: Option<Vec<&'a str>>) -> Result<Form<'a>> {
        self.nested(|p| p.function_body(names))
    }
    fn function_body(&mut self, names: Option<Vec<&'a str>>) -> Result<Form<'a>> {
        let parens_form = names.is_some();
        let mut traced = false;
        let names = if let Some(names) = names {
            names
        } else {
            traced = self.eat(Argument, "-T")?;
            self.eat(Argument, "--")?;
            let mut names = vec![];
            while self.peek(Argument)?.kind == Kind::Word && self.peek(Argument)?.raw != "{" {
                names.push(self.pop(Argument)?.raw);
            }
            self.eat(Argument, "()")?;
            names
        };
        self.separators()?;
        let body = if self.peek(Command)?.raw == "{" {
            self.braces()?
        } else if parens_form {
            let start = self.peek(Command)?.start;
            let Some(command) = self.command()? else {
                return Err(unexpected(self.peek(Command)?));
            };
            vec![ListItem {
                source: &self.lex.source[start..self.lex.pos],
                pending_documents: vec![],
                first: Pipeline {
                    source: &self.lex.source[start..self.lex.pos],
                    prefix: None,
                    commands: vec![command],
                    pipes: vec![],
                },
                rest: vec![],
                end: Terminator::Sync,
            }]
        } else if self.lex.options.short_loops {
            self.short_body()?
        } else {
            return Err(unexpected(self.peek(Command)?));
        };
        let arguments = vec![];
        Ok(Form::Function {
            definition: "",
            documents: 0..0,
            names,
            traced,
            body,
            arguments,
        })
    }
    fn closing_brace(&self, s: &str) -> bool {
        s == "}" && !self.lex.options.ignore_close_braces && !self.lex.options.ignore_braces
    }
    fn simple(&mut self, redirections: &mut Vec<Redirect<'a>>) -> Result<Form<'a>> {
        let mut parts = vec![];
        let mut head = true;
        let mut declaration = false;
        loop {
            let c = if head {
                Command
            } else if declaration {
                Assignment
            } else {
                Argument
            };
            let t = self.peek(c)?;
            if t.kind == Kind::Redirection {
                redirections.push(self.redirect(c)?);
                continue;
            }
            if t.syntax() == "()" {
                if !parts
                    .iter()
                    .all(|p| matches!(p, Part::Word(_) | Part::Precommand(_)))
                    || (!self.lex.options.multi_func_def && parts.len() > 1)
                {
                    return Err(unexpected(t));
                }
                self.pop(c)?;
                return self.function(Some(
                    parts
                        .into_iter()
                        .filter_map(|p| match p {
                            Part::Word(w) | Part::Precommand(w) => Some(w),
                            _ => None,
                        })
                        .collect(),
                ));
            }
            if t.kind == Kind::Array {
                self.pop(c)?;
                let (name, append, _) = self
                    .lex
                    .options
                    .assignment(&t.raw[..t.raw.len() - 1])
                    .unwrap();
                let words = self.words(true)?;
                self.expect(Argument, ")")?;
                parts.push(Part::Assignment {
                    name,
                    append,
                    value: Value::Array(words),
                });
                continue;
            }
            if t.kind != Kind::Word
                || (head
                    && zeta_lex::reserved_word(t.syntax())
                    && !matches!(
                        t.syntax(),
                        "nocorrect"
                            | "typeset"
                            | "local"
                            | "integer"
                            | "float"
                            | "export"
                            | "readonly"
                            | "declare"
                    )
                    && !(self.in_time && t.syntax() == "time"))
                || self.closing_brace(t.raw)
            {
                break;
            }
            let descriptor = t.raw.trim_end_matches("\\\n");
            if !head
                && !self.lex.options.ignore_braces
                && let Some(name) = descriptor
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                && !name.is_empty()
                && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            {
                self.pop(c)?;
                let next = self.peek(c)?;
                if next.kind == Kind::Redirection && next.raw.starts_with(['<', '>', '&']) {
                    let mut redirect = self.redirect(c)?;
                    redirect.fd = Some(descriptor);
                    redirections.push(redirect);
                } else {
                    parts.push(Part::Word(t.raw));
                }
                continue;
            }
            if (head || declaration)
                && let Some((name, append, value)) = self.lex.options.assignment(t.raw)
            {
                parts.push(Part::Assignment {
                    name,
                    append,
                    value: Value::Scalar(value),
                });
            } else if head
                && matches!(
                    t.raw,
                    "nocorrect" | "noglob" | "builtin" | "command" | "exec" | "-"
                )
            {
                parts.push(Part::Precommand(t.raw));
                // Only nocorrect changes parsing. Other modifiers are builtins.
                head = t.raw == "nocorrect";
            } else {
                if head {
                    declaration = matches!(
                        t.raw,
                        "typeset"
                            | "local"
                            | "integer"
                            | "float"
                            | "export"
                            | "readonly"
                            | "declare"
                    )
                }
                head = false;
                parts.push(Part::Word(t.raw))
            }
            self.pop(c)?;
        }
        if head && matches!(self.peek(Command)?.raw, "&" | "&!" | "&|") {
            return Err(unexpected(self.peek(Command)?));
        }
        if parts.is_empty() && redirections.is_empty() {
            return Err(unexpected(self.peek(Command)?));
        }
        Ok(Form::Simple(parts))
    }
}
fn reserved_end(s: &str) -> bool {
    matches!(
        s,
        "then" | "elif" | "else" | "fi" | "do" | "done" | "end" | "esac" | "}"
    )
}
