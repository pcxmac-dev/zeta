//! Canonical S-expression output for fixtures. Each argument retains its
//! original shell spelling. Only the dump's own string delimiters are escaped.
use crate::ast::*;
use std::fmt::Write;

impl Script<'_> {
    pub fn dump(&self) -> String {
        let mut d = Dump(String::new());
        d.node("script", |d| {
            d.list(&self.list);
            for h in &self.documents {
                d.node("heredoc", |d| {
                    d.atom(if h.strip_tabs { "<<-" } else { "<<" });
                    d.atom(if h.quoted { "quoted" } else { "unquoted" });
                    d.string(&h.delimiter);
                    d.string(&h.text);
                })
            }
        });
        d.0
    }
}

struct Dump(String);
impl Dump {
    fn node(&mut self, label: &str, children: impl FnOnce(&mut Self)) {
        if !self.0.is_empty() {
            self.0.push(' ')
        }
        self.0.push('(');
        self.0.push_str(label);
        children(self);
        self.0.push(')');
    }
    fn atom(&mut self, value: &str) {
        self.0.push(' ');
        self.0.push_str(value);
    }
    fn string(&mut self, value: &str) {
        self.0.push_str(" \"");
        for c in value.chars() {
            match c {
                '\\' => self.0.push_str("\\\\"),
                '"' => self.0.push_str("\\\""),
                '\n' => self.0.push_str("\\n"),
                '\r' => self.0.push_str("\\r"),
                '\t' => self.0.push_str("\\t"),
                c if c.is_control() => write!(&mut self.0, "\\u{{{:x}}}", u32::from(c)).unwrap(),
                _ => self.0.push(c),
            }
        }
        self.0.push('"');
    }
    fn strings(&mut self, values: &[&str]) {
        for value in values {
            self.string(value)
        }
    }
    fn list(&mut self, list: &List<'_>) {
        self.node("list", |d| {
            for item in list {
                d.node(
                    match item.end {
                        Terminator::Sync => "sync",
                        Terminator::Async => "async",
                        Terminator::Disown => "disown",
                    },
                    |d| {
                        d.pipeline(&item.first);
                        for (op, pipe) in &item.rest {
                            d.atom(match op {
                                Logic::And => "&&",
                                Logic::Or => "||",
                            });
                            d.pipeline(pipe);
                        }
                    },
                )
            }
        })
    }
    fn pipeline(&mut self, pipe: &Pipeline<'_>) {
        self.node("pipeline", |d| {
            if let Some(p) = &pipe.prefix {
                d.atom(match p {
                    Prefix::Not => "!",
                    Prefix::Coproc => "coproc",
                })
            }
            for (i, cmd) in pipe.commands.iter().enumerate() {
                if i > 0 {
                    d.atom(match pipe.pipes[i - 1] {
                        Pipe::Stdout => "|",
                        Pipe::StdoutStderr => "|&",
                    })
                }
                if cmd.redirections.is_empty() {
                    d.form(&cmd.form)
                } else {
                    d.node("redirected", |d| {
                        d.form(&cmd.form);
                        for r in &cmd.redirections {
                            d.node("redirect", |d| {
                                if let Some(fd) = r.fd {
                                    d.string(fd)
                                } else {
                                    d.atom("default")
                                }
                                d.atom(r.operator);
                                d.string(r.target);
                                if let Some(i) = r.document {
                                    write!(&mut d.0, " {i}").unwrap()
                                }
                            })
                        }
                    })
                }
            }
        })
    }
    fn iteration_words(&mut self, words: &Option<Vec<&str>>) {
        if let Some(words) = words {
            self.node("in", |d| d.strings(words))
        } else {
            self.atom("positional")
        }
    }
    fn form(&mut self, form: &Form<'_>) {
        match form {
            Form::Simple(parts) => self.node("simple", |d| {
                for part in parts {
                    match part {
                        Part::Word(w) => d.string(w),
                        Part::Precommand(w) => d.node("precommand", |d| d.string(w)),
                        Part::Assignment {
                            name,
                            append,
                            value,
                        } => d.node(if *append { "append" } else { "assign" }, |d| {
                            d.string(name);
                            match value {
                                Value::Scalar(s) => d.string(s),
                                Value::Array(a) => d.node("array", |d| d.strings(a)),
                            }
                        }),
                    }
                }
            }),
            Form::Group(l) => self.node("group", |d| d.list(l)),
            Form::Subshell(l) => self.node("subshell", |d| d.list(l)),
            Form::Always { body, cleanup } => self.node("always", |d| {
                d.list(body);
                d.list(cleanup)
            }),
            Form::Arithmetic(s) => self.node("arithmetic", |d| d.string(s)),
            Form::Time(pipe) => self.node("time", |d| {
                if let Some(p) = pipe {
                    d.pipeline(p)
                }
            }),
            Form::Function {
                names,
                traced,
                body,
                arguments,
            } => self.node("function", |d| {
                if *traced {
                    d.atom("-T")
                }
                d.node("names", |d| d.strings(names));
                d.list(body);
                if !arguments.is_empty() {
                    d.node("args", |d| d.strings(arguments))
                }
            }),
            Form::If {
                branches,
                otherwise,
            } => self.node("if", |d| {
                for (cond, body) in branches {
                    d.node("branch", |d| {
                        d.list(cond);
                        d.list(body)
                    })
                }
                if let Some(body) = otherwise {
                    d.node("else", |d| d.list(body))
                }
            }),
            Form::While {
                until,
                condition,
                body,
            } => self.node(if *until { "until" } else { "while" }, |d| {
                d.list(condition);
                d.list(body)
            }),
            Form::Repeat { count, body } => self.node("repeat", |d| {
                d.string(count);
                d.list(body)
            }),
            Form::For { header, body } => self.node("for", |d| {
                match header {
                    Iteration::Words { names, words } => {
                        d.node("names", |d| d.strings(names));
                        d.iteration_words(words)
                    }
                    Iteration::Arithmetic(fields) => d.node("arithmetic", |d| d.strings(fields)),
                }
                d.list(body)
            }),
            Form::Select { name, words, body } => self.node("select", |d| {
                d.string(name);
                d.iteration_words(words);
                d.list(body)
            }),
            Form::Case { subject, arms } => self.node("case", |d| {
                d.string(subject);
                for arm in arms {
                    d.node("arm", |d| {
                        d.node("patterns", |d| d.strings(&arm.patterns));
                        d.list(&arm.body);
                        d.atom(match arm.action {
                            CaseAction::Stop => ";;",
                            CaseAction::FallThrough => ";&",
                            CaseAction::Retest => ";|",
                        })
                    })
                }
            }),
            Form::Test(c) => self.node("test", |d| d.condition(c)),
        }
    }
    fn condition(&mut self, c: &Condition<'_>) {
        match c {
            Condition::Word(w) => self.string(w),
            Condition::Prefix {
                operator,
                arguments,
            } => self.node("prefix", |d| {
                d.string(operator);
                d.strings(arguments)
            }),
            Condition::Binary {
                left,
                operator,
                right,
            } => self.node("binary", |d| d.strings(&[left, operator, right])),
            Condition::Not(c) => self.node("not", |d| d.condition(c)),
            Condition::And(cs) | Condition::Or(cs) => self.node(
                if matches!(c, Condition::And(_)) {
                    "and"
                } else {
                    "or"
                },
                |d| {
                    for c in cs {
                        d.condition(c)
                    }
                },
            ),
        }
    }
}

#[test]
fn dump_fixture() {
    let script = crate::parse("a+=(one 'two') f |& cat <<-END &\n\tx\n\tEND").unwrap();
    assert_eq!(
        script.dump(),
        r#"(script (list (async (pipeline (simple (append "a" (array "one" "'two'")) "f") |& (redirected (simple "cat") (redirect default <<- "END" 0))))) (heredoc <<- unquoted "END" "x\n"))"#
    );
}
