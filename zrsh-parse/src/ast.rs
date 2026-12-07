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
    pub source: &'a str,
    /// Here-documents following the terminator, omitted from the source slice.
    pub pending_documents: Vec<usize>,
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
    pub source: &'a str,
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
    pub source: &'a str,
    pub form: Form<'a>,
    pub redirections: Vec<Redirect<'a>>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Form<'a> {
    Simple(Vec<Part<'a>>),
    If {
        branches: Vec<(List<'a>, List<'a>)>,
        otherwise: Option<List<'a>>,
    },
    While {
        until: bool,
        condition: List<'a>,
        body: List<'a>,
    },
    Repeat {
        count: &'a str,
        body: List<'a>,
    },
    For {
        header: Iteration<'a>,
        body: List<'a>,
    },
    Select {
        name: &'a str,
        words: Option<Vec<&'a str>>,
        body: List<'a>,
    },
    Case {
        subject: &'a str,
        arms: Vec<CaseArm<'a>>,
    },
    Test(Condition<'a>),
    Group(List<'a>),
    Subshell(List<'a>),
    Always {
        body: List<'a>,
        cleanup: List<'a>,
    },
    Arithmetic(&'a str),
    Time(Option<Box<Pipeline<'a>>>),
    Function {
        /// Original definition, including call-time redirections, for dynamic evaluation.
        definition: &'a str,
        documents: std::ops::Range<usize>,
        names: Vec<&'a str>,
        traced: bool,
        body: List<'a>,
        arguments: Vec<&'a str>,
    },
}
#[derive(Debug, PartialEq, Eq)]
pub enum Iteration<'a> {
    Words {
        names: Vec<&'a str>,
        words: Option<Vec<&'a str>>,
    },
    Arithmetic([&'a str; 3]),
}
#[derive(Debug, PartialEq, Eq)]
pub struct CaseArm<'a> {
    pub patterns: Vec<&'a str>,
    pub body: List<'a>,
    pub action: CaseAction,
}
#[derive(Debug, PartialEq, Eq)]
pub enum CaseAction {
    Stop,
    FallThrough,
    Retest,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Condition<'a> {
    Word(&'a str),
    Prefix {
        operator: &'a str,
        arguments: Vec<&'a str>,
    },
    Binary {
        left: &'a str,
        operator: &'a str,
        right: &'a str,
    },
    Not(Box<Self>),
    And(Vec<Self>),
    Or(Vec<Self>),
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

// Walk owned command bodies explicitly. Rust's default recursive drop glue
// for nested branch/case vectors can exceed the Windows main thread's stack.
impl Drop for Script<'_> {
    fn drop(&mut self) {
        let mut pending = vec![Subtree::List(std::mem::take(&mut self.list))];
        while let Some(subtree) = pending.pop() {
            match subtree {
                Subtree::List(list) => {
                    for item in list {
                        enqueue_children(item.first, &mut pending);
                        for (_, pipeline) in item.rest {
                            enqueue_children(pipeline, &mut pending);
                        }
                    }
                }
                Subtree::Timed(pipe) => enqueue_children(*pipe, &mut pending),
            }
        }
    }
}

enum Subtree<'a> {
    List(List<'a>),
    Timed(Box<Pipeline<'a>>),
}

fn enqueue_children<'a>(pipeline: Pipeline<'a>, pending: &mut Vec<Subtree<'a>>) {
    for command in pipeline.commands {
        match command.form {
            Form::If {
                branches,
                otherwise,
            } => {
                for (condition, body) in branches {
                    pending.push(Subtree::List(condition));
                    pending.push(Subtree::List(body));
                }
                pending.extend(otherwise.map(Subtree::List));
            }
            Form::While {
                condition, body, ..
            } => {
                pending.push(Subtree::List(condition));
                pending.push(Subtree::List(body));
            }
            Form::Repeat { body, .. }
            | Form::For { body, .. }
            | Form::Select { body, .. }
            | Form::Function { body, .. }
            | Form::Group(body)
            | Form::Subshell(body) => {
                pending.push(Subtree::List(body));
            }
            Form::Case { arms, .. } => {
                pending.extend(arms.into_iter().map(|arm| Subtree::List(arm.body)))
            }
            Form::Always { body, cleanup } => {
                pending.push(Subtree::List(body));
                pending.push(Subtree::List(cleanup));
            }
            Form::Time(Some(pipe)) => pending.push(Subtree::Timed(pipe)),
            Form::Time(None) | Form::Arithmetic(_) | Form::Test(_) | Form::Simple(_) => {}
        }
    }
}
