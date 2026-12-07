// Follows zsh Src/parse.c (par_if, par_for, par_while, par_repeat, par_case); zsh's licence applies, see LICENSE.md.
use super::*;

impl<'a> Parser<'a> {
    pub(super) fn if_command(&mut self) -> Result<Form<'a>> {
        let mut branches = vec![];
        let mut otherwise = None;
        self.expect(Command, "if")?;
        loop {
            let condition = self.list(&["then"])?;
            let braced = self.peek(Command)?.raw == "{";
            let body = if self.eat(Command, "then")? {
                self.list(&["elif", "else", "fi"])?
            } else if braced {
                self.braces()?
            } else if self.lex.options.short_loops {
                branches.push((condition, self.sublist()?.into_iter().collect()));
                break;
            } else {
                return Err(unexpected(self.peek(Command)?));
            };
            branches.push((condition, body));
            if self.eat(Command, "elif")? {
                continue;
            }
            if self.eat(Command, "else")? {
                self.separators()?;
                otherwise = Some(if braced && self.peek(Command)?.raw == "{" {
                    self.braces()?
                } else {
                    let body = self.list(&["fi"])?;
                    self.expect(Command, "fi")?;
                    body
                });
            } else if !braced {
                self.expect(Command, "fi")?;
            }
            break;
        }
        Ok(Form::If {
            branches,
            otherwise,
        })
    }
    fn loop_body(&mut self, foreach: bool, short_repeat: bool) -> Result<List<'a>> {
        self.separators()?;
        if self.eat(Command, "do")? {
            let body = self.list(&["done"])?;
            self.expect(Command, "done")?;
            Ok(body)
        } else if self.peek(Command)?.raw == "{" {
            self.braces()
        } else if foreach || self.lex.options.csh_junkie_loops {
            let body = self.list(&["end"])?;
            self.expect(Command, "end")?;
            Ok(body)
        } else if self.lex.options.short_loops || short_repeat {
            self.short_body()
        } else {
            Err(unexpected(self.peek(Command)?))
        }
    }
    pub(super) fn while_loop(&mut self) -> Result<Form<'a>> {
        let until = self.pop(Command)?.syntax() == "until";
        let stops: &[&str] = if self.lex.options.csh_junkie_loops {
            &["do", "end"]
        } else {
            &["do"]
        };
        let condition = self.list(stops)?;
        Ok(Form::While {
            until,
            condition,
            body: self.loop_body(false, false)?,
        })
    }
    pub(super) fn repeat(&mut self) -> Result<Form<'a>> {
        self.pop(Command)?;
        let count = self.word(Argument)?;
        Ok(Form::Repeat {
            count,
            body: self.loop_body(false, self.lex.options.short_repeat)?,
        })
    }
    pub(super) fn for_loop(&mut self) -> Result<Form<'a>> {
        let keyword = self.pop(Command)?.syntax();
        if keyword == "for" && self.peek(Command)?.kind == Kind::Arithmetic {
            let t = self.pop(Command)?;
            let header = Iteration::Arithmetic(self.lex.for_clauses(t)?);
            return Ok(Form::For {
                header,
                body: self.loop_body(false, false)?,
            });
        }
        let first = self.pop(Argument)?;
        if first.kind != Kind::Word || !zeta_lex::base_identifier(first.raw) {
            return Err(unexpected(first));
        }
        let mut names = vec![first.raw];
        if keyword != "select" {
            loop {
                let t = self.peek(Command)?;
                if t.kind != Kind::Word || t.raw == "in" || zeta_lex::reserved_word(t.syntax()) {
                    break;
                }
                if !zeta_lex::base_identifier(t.raw) {
                    return Err(unexpected(t));
                }
                names.push(self.pop(Command)?.raw);
            }
        }
        let newline = self.peek(Command)?.kind == Kind::Newline;
        while self.eat(Command, "\n")? {}
        let words = if self.eat(Command, "in")? {
            let words = self.words(false)?;
            if !matches!(self.peek(Command)?.raw, "\n" | ";") {
                return Err(unexpected(self.peek(Command)?));
            }
            Some(words)
        } else if !newline && self.eat(Command, "(")? {
            let words = self.words(true)?;
            self.expect(Argument, ")")?;
            Some(words)
        } else {
            None
        };
        let body = self.loop_body(keyword == "foreach", false)?;
        if keyword == "select" {
            Ok(Form::Select {
                name: first.raw,
                words,
                body,
            })
        } else {
            Ok(Form::For {
                header: Iteration::Words { names, words },
                body,
            })
        }
    }
    pub(super) fn case_command(&mut self) -> Result<Form<'a>> {
        use Context::Case;
        self.pop(Command)?;
        let subject = self.word(Argument)?;
        self.separators()?;
        let close = if self.eat(Command, "{")? {
            "}"
        } else {
            self.expect(Command, "in")?;
            "esac"
        };
        let mut arms = vec![];
        loop {
            while matches!(self.peek(Case)?.raw, "\n" | ";") {
                self.pop(Case)?;
            }
            if self.eat(Case, close)? {
                break;
            }
            self.eat(Case, "(")?;
            let mut patterns = vec![];
            loop {
                let t = self.peek(Case)?;
                let pattern = if t.kind == Kind::Word {
                    self.pop(Case)?.raw
                } else if t.raw == "|" || (t.raw == ")" && !patterns.is_empty()) {
                    ""
                } else {
                    return Err(unexpected(t));
                };
                if patterns.is_empty()
                    && pattern.starts_with('(')
                    && pattern.ends_with(')')
                    && !matches!(self.peek(Case)?.raw, "|" | ")")
                {
                    patterns.push(&pattern[1..pattern.len() - 1]);
                    break;
                }
                patterns.push(pattern);
                if self.eat(Case, ")")? {
                    break;
                }
                self.expect(Case, "|")?;
            }
            let body = self.list(&[close, ";;", ";&", ";|"])?;
            let t = self.peek(Command)?;
            let action = match t.raw {
                ";;" => CaseAction::Stop,
                ";&" => CaseAction::FallThrough,
                ";|" => CaseAction::Retest,
                s if s == close => CaseAction::Stop,
                _ => return Err(unexpected(t)),
            };
            arms.push(CaseArm {
                patterns,
                body,
                action,
            });
            self.pop(Command)?;
            if t.raw == close {
                break;
            }
        }
        Ok(Form::Case { subject, arms })
    }
}
