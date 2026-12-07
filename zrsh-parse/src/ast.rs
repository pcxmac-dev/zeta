// Follows zsh Src/parse.c; zsh's licence applies, see LICENSE.md.
use zrsh_lex::heredoc::HereDoc;

#[derive(Debug, PartialEq, Eq)]
pub struct Script<'a> {
    pub list: List<'a>,
    /// Here-documents in lexical order. Redirections refer to their index.
    pub documents: Vec<HereDoc>,
}

pub type List<'a> = Vec<ListItem<'a>>;
#[derive(Debug, PartialEq, Eq)]
pub struct ListItem<'a> {
    pub first: Pipeline<'a>,
    pub rest: Vec<(Logic, Pipeline<'a>)>,
    pub end: Terminator,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Logic {
    And,
    Or,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Terminator {
    Sync,
    Async,
    Disown,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Pipeline<'a> {
    pub prefix: Option<Prefix>,
    pub commands: Vec<Command<'a>>,
    pub pipes: Vec<Pipe>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Prefix {
    Not,
    Coproc,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Pipe {
    Stdout,
    StdoutStderr,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Command<'a> {
    pub form: Form<'a>,
    pub redirections: Vec<Redirect<'a>>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Form<'a> {
    Simple(Vec<Part<'a>>),
    Group(List<'a>),
    Subshell(List<'a>),
    Always {
        body: List<'a>,
        cleanup: List<'a>,
    },
    Arithmetic(&'a str),
    Time(Box<Pipeline<'a>>),
    Function {
        names: Vec<&'a str>,
        traced: bool,
        body: List<'a>,
        arguments: Vec<&'a str>,
    },
}
/// TODO(expansion): decode parameter flags and compile glob qualifiers from the raw word.
#[derive(Debug, PartialEq, Eq)]
pub enum Part<'a> {
    Word(&'a str),
    Precommand(&'a str),
    Assignment {
        name: &'a str,
        append: bool,
        value: Value<'a>,
    },
}
#[derive(Debug, PartialEq, Eq)]
pub enum Value<'a> {
    Scalar(&'a str),
    Array(Vec<&'a str>),
}
#[derive(Debug, PartialEq, Eq)]
pub struct Redirect<'a> {
    pub fd: Option<&'a str>,
    pub operator: &'a str,
    pub target: &'a str,
    pub document: Option<usize>,
}
