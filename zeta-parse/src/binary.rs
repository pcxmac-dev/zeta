//! Version 1 parse-tree payload. Borrowed strings are (offset, length) pairs in
//! the decoded source, including command/definition spans used for line numbers.
//! Field order and variant tags below are part of the format.
use crate::ast::*;
use std::ops::Range;
use zeta_lex::{SourceEncoding, heredoc::HereDoc};

pub const VERSION: u8 = 1;
type Result<T> = std::result::Result<T, Invalid>;
#[derive(Debug, PartialEq)]
enum Invalid {
    Data,
    Depth,
}

struct Writer<'a> {
    source: &'a str,
    bytes: Vec<u8>,
    doc_base: usize,
    depth: usize,
}
struct Reader<'a, 'b> {
    source: &'a str,
    bytes: &'b [u8],
    span: Range<usize>,
    docs: Range<usize>,
    depth: usize,
}
impl Writer<'_> {
    fn number(&mut self, mut value: usize) {
        while value >= 128 {
            self.bytes.push(value as u8 | 128);
            value >>= 7;
        }
        self.bytes.push(value as u8);
    }
    fn blob(&mut self, data: &[u8]) {
        self.number(data.len());
        self.bytes.extend(data);
    }
}
impl<'b> Reader<'_, 'b> {
    fn byte(&mut self) -> Result<u8> {
        let (&b, rest) = self.bytes.split_first().ok_or(Invalid::Data)?;
        self.bytes = rest;
        Ok(b)
    }
    fn number(&mut self) -> Result<usize> {
        let mut n = 0usize;
        for shift in (0..usize::BITS).step_by(7) {
            let b = self.byte()?;
            let digit = usize::from(b & 127);
            if digit > usize::MAX >> shift {
                return Err(Invalid::Data);
            }
            n |= digit << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        Err(Invalid::Data)
    }
    fn blob(&mut self) -> Result<&'b [u8]> {
        let len = self.number()?;
        let (data, rest) = self.bytes.split_at_checked(len).ok_or(Invalid::Data)?;
        self.bytes = rest;
        Ok(data)
    }
}
trait Wire<'a>: Sized {
    fn put(&self, w: &mut Writer<'_>) -> Result<()>;
    fn get(r: &mut Reader<'a, '_>) -> Result<Self>;
}
impl<'a> Wire<'a> for &'a str {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        let offset = (self.as_ptr() as usize)
            .checked_sub(w.source.as_ptr() as usize)
            .filter(|&i| i <= w.source.len() && self.len() <= w.source.len() - i);
        // The parser also uses a static empty word.
        w.number(match offset {
            Some(i) => i,
            None if self.is_empty() => 0,
            None => return Err(Invalid::Data),
        });
        w.number(self.len());
        Ok(())
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        let start = r.number()?;
        let end = start.checked_add(r.number()?).ok_or(Invalid::Data)?;
        if !(start == 0 && end == 0) && (start < r.span.start || end > r.span.end) {
            return Err(Invalid::Data);
        }
        r.source.get(start..end).ok_or(Invalid::Data)
    }
}
// usize fields in the grammar are here-document indices. Subtrees can be
// lifted into independent function definitions by changing the document base.
impl Wire<'_> for usize {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        w.number(self.checked_sub(w.doc_base).ok_or(Invalid::Data)?);
        Ok(())
    }
    fn get(r: &mut Reader<'_, '_>) -> Result<Self> {
        let i = r.number()?;
        r.docs.contains(&i).then_some(i).ok_or(Invalid::Data)
    }
}
impl Wire<'_> for Range<usize> {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        self.start.put(w)?;
        self.end.put(w)
    }
    fn get(r: &mut Reader<'_, '_>) -> Result<Self> {
        let range = r.number()?..r.number()?;
        (r.docs.start <= range.start && range.start <= range.end && range.end <= r.docs.end)
            .then_some(range)
            .ok_or(Invalid::Data)
    }
}
impl Wire<'_> for bool {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        w.bytes.push(u8::from(*self));
        Ok(())
    }
    fn get(r: &mut Reader<'_, '_>) -> Result<Self> {
        match r.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Invalid::Data),
        }
    }
}
impl<'a, T: Wire<'a>> Wire<'a> for Vec<T> {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        w.number(self.len());
        for item in self {
            item.put(w)?;
        }
        Ok(())
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        let n = r.number()?;
        if n > r.bytes.len() {
            return Err(Invalid::Data);
        }
        let mut items = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            items.push(T::get(r)?);
        }
        Ok(items)
    }
}
impl<'a, T: Wire<'a>> Wire<'a> for Option<T> {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        self.is_some().put(w)?;
        if let Some(v) = self {
            v.put(w)?;
        }
        Ok(())
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        bool::get(r)?.then(|| T::get(r)).transpose()
    }
}
impl<'a, T: Wire<'a>> Wire<'a> for Box<T> {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        (**self).put(w)
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        T::get(r).map(Box::new)
    }
}
impl<'a, A: Wire<'a>, B: Wire<'a>> Wire<'a> for (A, B) {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        self.0.put(w)?;
        self.1.put(w)
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        Ok((A::get(r)?, B::get(r)?))
    }
}
impl<'a> Wire<'a> for [&'a str; 3] {
    fn put(&self, w: &mut Writer<'_>) -> Result<()> {
        for s in self {
            s.put(w)?;
        }
        Ok(())
    }
    fn get(r: &mut Reader<'a, '_>) -> Result<Self> {
        Ok([Wire::get(r)?, Wire::get(r)?, Wire::get(r)?])
    }
}

macro_rules! record {
    ($ty:ty { $($field:ident),+ } $(where $valid:ident)?) => {
        impl<'a> Wire<'a> for $ty {
            fn put(&self, w: &mut Writer<'_>) -> Result<()> {
                let Self { $($field),+ } = self;
                $($field.put(w)?;)+ Ok(())
            }
            fn get(r: &mut Reader<'a,'_>) -> Result<Self> {
                let record = Self { $($field: Wire::get(r)?),+ };
                $(if !$valid(&record) { return Err(Invalid::Data); })?
                Ok(record)
            }
        }
    }
}
macro_rules! variants {
    ($ty:ty { $($tag:literal = $variant:ident $(($item:ident))? $({$($field:ident),+})?),+ $(,)? }) => {
        impl<'a> Wire<'a> for $ty {
            fn put(&self, w: &mut Writer<'_>) -> Result<()> {
                w.depth = w.depth.checked_sub(1).ok_or(Invalid::Depth)?;
                match self { $(Self::$variant $(($item))? $({$($field),+})? => {
                    w.bytes.push($tag);
                    $($item.put(w)?;)? $($($field.put(w)?;)+)?
                }),+ }
                w.depth += 1;
                Ok(())
            }
            fn get(r: &mut Reader<'a,'_>) -> Result<Self> {
                r.depth = r.depth.checked_sub(1).ok_or(Invalid::Depth)?;
                let value = match r.byte()? {
                    $($tag => variants!(@variant r $variant $(($item))? $({$($field),+})?)),+,
                    _ => return Err(Invalid::Data),
                };
                r.depth += 1;
                Ok(value)
            }
        }
    };
    (@variant $r:ident Function {$($field:ident),+}) => { read_function($r)? };
    (@variant $r:ident $variant:ident ($item:ident)) => { Self::$variant(Wire::get($r)?) };
    (@variant $r:ident $variant:ident {$($field:ident),+}) => { Self::$variant { $($field: Wire::get($r)?),+ } };
    (@variant $r:ident $variant:ident) => { Self::$variant };
}
record!(ListItem<'a> { source, pending_documents, first, rest, end });
record!(Pipeline<'a> { source, prefix, commands, pipes } where valid_pipeline);
record!(Command<'a> { source, form, redirections } where valid_command);
record!(CaseArm<'a> { patterns, body, action });
record!(Redirect<'a> { fd, operator, target, document });
variants!(Logic { 0=And, 1=Or });
variants!(Terminator { 0=Sync, 1=Async, 2=Disown });
variants!(Prefix { 0=Not, 1=Coproc });
variants!(Pipe { 0=Stdout, 1=StdoutStderr });
variants!(CaseAction { 0=Stop, 1=FallThrough, 2=Retest });
variants!(Form<'a> {
    0=Simple(parts), 1=If { branches, otherwise }, 2=While { until, condition, body },
    3=Repeat { count, body }, 4=For { header, body }, 5=Select { name, words, body },
    6=Case { subject, arms }, 7=Test(cond), 8=Group(body), 9=Subshell(body),
    10=Always { body, cleanup }, 11=Arithmetic(expr), 12=Time(pipe),
    13=Function { definition, documents, names, traced, body, arguments }
});
variants!(Iteration<'a> { 0=Words { names, words }, 1=Arithmetic(parts) });
variants!(Condition<'a> { 0=Word(word), 1=Prefix { operator, arguments }, 2=Binary { left, operator, right }, 3=Not(term), 4=And(terms), 5=Or(terms) });
variants!(Part<'a> { 0=Word(word), 1=Precommand(word), 2=Assignment { name, append, value } });
variants!(Value<'a> { 0=Scalar(word), 1=Array(words) });

// A detached function borrows only its own definition text and document
// range. Narrow both bounds while reading every nested word and command.
fn read_function<'a>(r: &mut Reader<'a, '_>) -> Result<Form<'a>> {
    let definition = <&str>::get(r)?;
    let documents = Range::get(r)?;
    if definition.is_empty() {
        return Err(Invalid::Data);
    }
    let start = definition.as_ptr() as usize - r.source.as_ptr() as usize;
    let span = std::mem::replace(&mut r.span, start..start + definition.len());
    let docs = std::mem::replace(&mut r.docs, documents.clone());
    let form = Form::Function {
        definition,
        documents,
        names: Wire::get(r)?,
        traced: Wire::get(r)?,
        body: Wire::get(r)?,
        arguments: Wire::get(r)?,
    };
    r.span = span;
    r.docs = docs;
    Ok(form)
}

fn valid_pipeline(p: &Pipeline<'_>) -> bool {
    if !p.commands.is_empty() {
        return p.commands.len() - 1 == p.pipes.len();
    }
    let prefix = match p.prefix {
        Some(Prefix::Not) => "!",
        Some(Prefix::Coproc) => "coproc",
        None => return false,
    };
    // A prefix can stand alone or precede a simple command containing only
    // nocorrect precommands. Use the lexer's spelling rules for continuations.
    let mut lex = zeta_lex::Lexer {
        source: p.source,
        encoding: SourceEncoding::Utf8,
        pos: 0,
        options: Default::default(),
        depth: 0,
        depth_limit: 0,
        substitution: crate::substitution,
    };
    let command = zeta_lex::Context::Command;
    if !p.pipes.is_empty()
        || !lex
            .next(command)
            .is_ok_and(|t| t.start == 0 && t.syntax() == prefix)
    {
        return false;
    }
    while lex.pos < p.source.len() {
        if !lex.next(command).is_ok_and(|t| t.raw == "nocorrect") {
            return false;
        }
    }
    true
}

fn valid_command(c: &Command<'_>) -> bool {
    let mut next = c.source.as_ptr() as usize;
    let end = next + c.source.len();
    for r in &c.redirections {
        for token in r.fd.into_iter().chain([r.operator, r.target]) {
            let start = token.as_ptr() as usize;
            if token.is_empty() || start < next || start + token.len() > end {
                return false;
            }
            next = start + token.len();
        }
        if zeta_lex::redirection_operator(r.operator) != Some(r.operator)
            || matches!(r.operator, "<<" | "<<-") != r.document.is_some()
        {
            return false;
        }
    }
    match &c.form {
        Form::Function {
            definition,
            documents,
            ..
        } => {
            definition.as_ptr() == c.source.as_ptr()
                && definition.trim_end().len() == c.source.len()
                && c.redirections
                    .iter()
                    .filter_map(|r| r.document)
                    .all(|i| documents.contains(&i))
        }
        Form::For {
            header: Iteration::Words { names, .. },
            ..
        } => !names.is_empty(),
        Form::If { branches, .. } => !branches.is_empty(),
        _ => true,
    }
}

fn with_stack<T: Send>(work: impl Fn(usize) -> Result<T> + Sync) -> Option<T> {
    match work(8) {
        Err(Invalid::Depth) => crate::deep_stack(|| work(crate::MAX_NESTING + 8))
            .ok()?
            .ok(),
        result => result.ok(),
    }
}
pub fn encode(source: &str, tree: &Script<'_>) -> Option<Vec<u8>> {
    with_stack(|depth| {
        let mut w = Writer {
            source,
            bytes: vec![],
            doc_base: 0,
            depth,
        };
        w.number(tree.documents.len());
        for doc in &tree.documents {
            let (raw, encoding) = doc.raw_delimiter();
            w.blob(raw);
            (encoding == SourceEncoding::SingleByte).put(&mut w)?;
            doc.quoted.put(&mut w)?;
            doc.strip_tabs.put(&mut w)?;
            doc.terminated.put(&mut w)?;
            w.blob(doc.text.as_bytes());
        }
        tree.list.put(&mut w)?;
        Ok(w.bytes)
    })
}
pub fn decode<'a>(source: &'a str, bytes: &[u8]) -> Option<Script<'a>> {
    with_stack(|depth| {
        let mut r = Reader {
            source,
            bytes,
            span: 0..source.len(),
            docs: 0..0,
            depth,
        };
        r.docs = 0..r.number()?;
        let mut documents = Vec::new();
        for _ in r.docs.clone() {
            let raw = r.blob()?;
            let enc = if bool::get(&mut r)? {
                SourceEncoding::SingleByte
            } else {
                SourceEncoding::Utf8
            };
            let quoted = bool::get(&mut r)?;
            let strip_tabs = bool::get(&mut r)?;
            let terminated = bool::get(&mut r)?;
            let text = std::str::from_utf8(r.blob()?).map_err(|_| Invalid::Data)?;
            documents.push(HereDoc::from_compiled(
                raw, enc, quoted, strip_tabs, terminated, text,
            ));
        }
        let list = Wire::get(&mut r)?;
        if !r.bytes.is_empty() {
            return Err(Invalid::Data);
        }
        Ok(Script { list, documents })
    })
}

/// Detach an already parsed command, rebasing its source spans and heredocs.
pub fn detach_function<'a>(
    command: &Command<'_>,
    source: &'a str,
    docs: &[HereDoc],
) -> Option<Script<'a>> {
    let Form::Function {
        definition,
        documents,
        ..
    } = &command.form
    else {
        return None;
    };
    with_stack(|depth| {
        let mut w = Writer {
            source: definition,
            bytes: vec![],
            doc_base: documents.start,
            depth,
        };
        command.put(&mut w)?;
        let mut r = Reader {
            source,
            bytes: &w.bytes,
            span: 0..source.len(),
            docs: 0..docs.len(),
            depth,
        };
        let command = Command::get(&mut r)?;
        Ok(Script {
            list: vec![ListItem {
                source,
                pending_documents: vec![],
                first: Pipeline {
                    source,
                    prefix: None,
                    commands: vec![command],
                    pipes: vec![],
                },
                rest: vec![],
                end: Terminator::Sync,
            }],
            documents: docs.to_vec(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reject(source: &str, change: impl FnOnce(&mut Pipeline<'_>)) {
        let mut tree = crate::parse(source).unwrap();
        change(&mut tree.list[0].first);
        assert!(decode(source, &encode(source, &tree).unwrap()).is_none());
    }

    #[test]
    fn rejects_invalid_pipeline_redirection_and_loop_shapes() {
        reject("a | b", |p| p.pipes.clear());
        reject("a", |p| p.commands.clear());
        reject("! nocorrect echo", |p| p.commands.clear());
        reject("coproc nocorrect", |p| p.prefix = Some(Prefix::Not));
        reject("a <<E\nx\nE\n", |p| {
            p.commands[0].redirections[0].document = None
        });
        reject("a >x >y", |p| p.commands[0].redirections.swap(0, 1));
        reject("a >x", |p| p.commands[0].source = &p.source[..1]);
        reject("for a in b; do :; done", |p| {
            let Form::For {
                header: Iteration::Words { names, .. },
                ..
            } = &mut p.commands[0].form
            else {
                unreachable!()
            };
            names.clear();
        });
    }

    #[test]
    fn function_body_must_fit_its_source_and_document_bounds() {
        let source = "f() { cat <<E\nx\nE\n}; print outside";
        let mut tree = crate::parse(source).unwrap();
        let outside = tree.list[1].source;
        let Form::Function { body, .. } = &mut tree.list[0].first.commands[0].form else {
            unreachable!()
        };
        body[0].source = outside;
        assert!(decode(source, &encode(source, &tree).unwrap()).is_none());
        reject(source, |p| {
            let Form::Function { documents, .. } = &mut p.commands[0].form else {
                unreachable!()
            };
            documents.end = documents.start;
        });
    }
}
