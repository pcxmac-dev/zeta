// Follows zsh Src/parse.c (par_cond); zsh's licence applies, see LICENSE.md.
use super::*;
use zrsh_lex::Context::{Condition as Cond, Pattern};

impl<'a> Parser<'a> {
    pub(super) fn test_command(&mut self) -> Result<Form<'a>> {
        self.expect(Command, "[[")?;
        let expression = self.cond_or(0)?;
        self.expect(Cond, "]]")?;
        Ok(Form::Test(expression))
    }
    fn cond_lines(&mut self) -> Result<()> {
        while self.eat(Cond, "\n")? {}
        Ok(())
    }
    fn cond_or(&mut self, depth: usize) -> Result<Condition<'a>> {
        let first = self.cond_and(depth)?;
        if !self.eat(Cond, "||")? {
            return Ok(first);
        }
        let mut terms = vec![first];
        loop {
            terms.push(self.cond_and(depth)?);
            if !self.eat(Cond, "||")? {
                break;
            }
        }
        Ok(Condition::Or(terms))
    }
    fn cond_and(&mut self, depth: usize) -> Result<Condition<'a>> {
        let first = self.cond_atom(depth)?;
        self.cond_lines()?;
        if !self.eat(Cond, "&&")? {
            return Ok(first);
        }
        let mut terms = vec![first];
        loop {
            terms.push(self.cond_atom(depth)?);
            self.cond_lines()?;
            if !self.eat(Cond, "&&")? {
                break;
            }
        }
        Ok(Condition::And(terms))
    }
    fn cond_atom(&mut self, depth: usize) -> Result<Condition<'a>> {
        if depth + self.lex.depth > 64 {
            return Err(Error::new(self.lex.pos, "nesting too deep"));
        }
        self.cond_lines()?;
        if self.eat(Cond, "!")? {
            return Ok(Condition::Not(Box::new(self.cond_atom(depth + 1)?)));
        }
        if self.eat(Cond, "(")? {
            let expr = self.cond_or(depth + 1)?;
            self.expect(Cond, ")")?;
            return Ok(expr);
        }
        let first = self.pop(Cond)?;
        if first.kind != Kind::Word || first.raw == "]]" {
            return Err(unexpected(first));
        }
        self.cond_lines()?;
        let op = self.peek(Cond)?;
        if op.raw == "]]" || (op.kind != Kind::Word && !matches!(op.raw, "<" | ">")) {
            return Ok(Condition::Word(first.raw));
        }
        self.pop(Cond)?;
        while self.eat(Pattern, "\n")? {}
        let right = self.peek(Pattern)?;
        let unary = op.raw.starts_with('-') && op.raw.len() == 2;
        if unary {
            if first.raw.starts_with('-') && first.raw.len() > 1 {
                return Ok(Condition::Prefix {
                    operator: first.raw,
                    arguments: vec![op.raw],
                });
            }
            return Err(Error::new(
                first.start,
                format!("parse error: condition expected: {}", first.raw),
            ));
        }
        if right.kind == Kind::Word && right.raw != "]]" {
            self.pop(Pattern)?;
            if matches!(op.raw, "=" | "==" | "!=" | "=~" | "<" | ">") || op.raw.starts_with('-') {
                return Ok(Condition::Binary {
                    left: first.raw,
                    operator: op.raw,
                    right: right.raw,
                });
            }
        }
        if first.raw.starts_with('-') && first.raw.len() > 1 {
            let mut arguments = vec![op.raw];
            if right.kind == Kind::Word && right.raw != "]]" {
                arguments.push(right.raw);
                while self.peek(Cond)?.kind == Kind::Word && self.peek(Cond)?.raw != "]]" {
                    arguments.push(self.pop(Cond)?.raw);
                }
            }
            return Ok(Condition::Prefix {
                operator: first.raw,
                arguments,
            });
        }
        Err(Error::new(
            op.start,
            format!(
                "condition expected: {}",
                if right.raw == "]]" { first.raw } else { op.raw }
            ),
        ))
    }
}
