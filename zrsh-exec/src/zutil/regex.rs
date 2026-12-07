// zregexparse grammar and matching semantics follow Src/Modules/zutil.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
use super::*;
use pattern::{End, Flags, Pattern, Subject};

enum Node<'a> {
    Branch(Vec<usize>),
    Action(&'a [u8], usize),
    Match {
        pattern: Option<Pattern>,
        look: Option<Pattern>,
        guard: Option<&'a [u8]>,
        fail: Option<&'a [u8]>,
        cut: u8,
        next: usize,
    },
    Accept,
}

struct Grammar<'a> {
    nodes: Vec<Node<'a>>,
    tokens: &'a [Vec<u8>],
}
impl<'a> Grammar<'a> {
    fn push(&mut self, node: Node<'a>) -> usize {
        let i = self.nodes.len();
        self.nodes.push(node);
        i
    }
    fn prefixed(&mut self, prefix: u8) -> Option<&'a [u8]> {
        let (word, tail) = self.tokens.split_first()?;
        let arg = word.strip_prefix(&[prefix])?;
        self.tokens = tail;
        Some(arg)
    }
    // Each fragment ends in an epsilon branch which its caller connects.
    fn parse(&mut self, depth: usize) -> Result<(usize, usize)> {
        if depth > 64 {
            return Err(Fault::error("regex nested too deeply"));
        }
        let start = self.push(Node::Branch(vec![]));
        let end = self.push(Node::Branch(vec![]));
        loop {
            let seq = self.push(Node::Branch(vec![]));
            if let Node::Branch(v) = &mut self.nodes[start] {
                v.push(seq);
            }
            let mut tail = seq;
            while let Some((token, rest)) = self.tokens.split_first() {
                if matches!(token.as_slice(), b"|" | b")") {
                    break;
                }
                self.tokens = rest;
                let (entry, exit) = if token == b"(" {
                    let sub = self.parse(depth + 1)?;
                    if self.prefixed(b')') != Some(&[][..]) {
                        return Err(Fault::error("missing ')'"));
                    }
                    sub
                } else if let Some(action) =
                    token.strip_prefix(b"{").and_then(|s| s.strip_suffix(b"}"))
                {
                    let exit = self.push(Node::Branch(vec![]));
                    (self.push(Node::Action(action, exit)), exit)
                } else {
                    let cut = *token.last().unwrap_or(&0);
                    let raw = if matches!(cut, b'+' | b'-') {
                        &token[..token.len() - 1]
                    } else {
                        token.as_slice()
                    };
                    let raw = raw
                        .strip_prefix(b"/")
                        .and_then(|s| s.strip_suffix(b"/"))
                        .ok_or_else(|| Fault::error("invalid regex element"))?;
                    let pat = |s: &[u8]| Pattern::compile(s, true, Flags::default());
                    let pattern = if raw == b"[]" { None } else { Some(pat(raw)?) };
                    let look = self
                        .prefixed(b'%')
                        .map(|s| {
                            pat(s
                                .strip_suffix(b"%")
                                .ok_or_else(|| Fault::error("invalid lookahead"))?)
                        })
                        .transpose()?;
                    let guard = self.prefixed(b'-');
                    let fail = self.prefixed(b':');
                    let exit = self.push(Node::Branch(vec![]));
                    (
                        self.push(Node::Match {
                            pattern,
                            look,
                            guard,
                            fail,
                            cut,
                            next: exit,
                        }),
                        exit,
                    )
                };
                let repeat = self.tokens.first().is_some_and(|a| a == b"#");
                if let Node::Branch(v) = &mut self.nodes[tail] {
                    v.push(entry);
                    if repeat {
                        v.push(exit);
                    }
                }
                if repeat {
                    if let Node::Branch(v) = &mut self.nodes[exit] {
                        v.push(entry);
                    }
                    while self.tokens.first().is_some_and(|a| a == b"#") {
                        self.tokens = &self.tokens[1..];
                    }
                }
                tail = exit;
            }
            if let Node::Branch(v) = &mut self.nodes[tail] {
                v.push(end);
            }
            if self.tokens.first().is_none_or(|t| t != b"|") {
                break;
            }
            self.tokens = &self.tokens[1..];
        }
        Ok((start, end))
    }
    fn frontier(&self, start: usize) -> Vec<(usize, Vec<&'a [u8]>)> {
        let mut stack = vec![(start, vec![])];
        let mut seen = HashSet::new();
        let mut out = vec![];
        while let Some((i, mut actions)) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            match &self.nodes[i] {
                Node::Branch(to) => stack.extend(to.iter().rev().map(|&j| (j, actions.clone()))),
                Node::Action(a, next) => {
                    actions.push(*a);
                    stack.push((*next, actions));
                }
                _ => out.push((i, actions)),
            }
        }
        out
    }
}
impl Shell<'_> {
    pub(crate) fn zregexparse(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let comp = args.first().is_some_and(|v| v == b"-c");
        let [p1, p2, subject, tokens @ ..] = &args[usize::from(comp)..] else {
            return Err(Fault::error("not enough arguments"));
        };
        let mut grammar = Grammar {
            nodes: vec![],
            tokens,
        };
        let (mut state, end) = match grammar.parse(0) {
            Ok(s) if grammar.tokens.is_empty() => s,
            _ => return Ok(3),
        };
        grammar.nodes[end] = Node::Accept;
        let (p1, p2) = (text(p1)?, text(p2)?);
        let subject = Subject::new(subject);
        let mut pos = 0;
        for n in [p1, p2] {
            self.assign(n, Data::Scalar(b"0".into()), false, fds)?;
        }
        let mut failures = vec![];
        let mut empty = HashSet::new();
        let mut previous = None;
        loop {
            let frontier = grammar.frontier(state);
            // Completion actions belong to every alternative since the last
            // cut, including alternatives after the first successful match.
            failures.extend(
                frontier
                    .iter()
                    .filter_map(|(i, _)| match &grammar.nodes[*i] {
                        Node::Match { fail, .. } => *fail,
                        _ => None,
                    }),
            );
            let mut transition = None;
            let mut terminal = false;
            let mut accept = None;
            for (i, actions) in frontier {
                let Node::Match {
                    pattern,
                    look,
                    guard,
                    cut,
                    next,
                    ..
                } = &grammar.nodes[i]
                else {
                    accept = Some(actions);
                    continue;
                };
                terminal = true;
                let Some(pat) = pattern else {
                    continue;
                };
                let Some(len) = self.match_at(
                    pat,
                    &Subject::new(subject.slice(pos..subject.len())),
                    0,
                    End::Longest,
                    fds,
                )?
                else {
                    continue;
                };
                let after = pos + len;
                if let Some(look) = look
                    && self
                        .match_at(
                            look,
                            &Subject::new(subject.slice(after..subject.len())),
                            0,
                            End::Longest,
                            fds,
                        )?
                        .is_none()
                {
                    continue;
                }
                if len == 0 && !empty.insert(i) {
                    continue;
                }
                let value = subject.slice(pos..after).to_vec();
                self.assign("match", Data::Array(vec![value.clone()]), false, fds)?;
                if let Some(g) = guard
                    && self.evaluate(g, "zregexparse-guard", fds, None)? != 0
                {
                    continue;
                }
                if let Some(old) = previous {
                    self.assign("match", Data::Array(vec![old]), false, fds)?;
                }
                for a in actions {
                    self.evaluate(a, "zregexparse-action", fds, None)?;
                }
                self.assign("match", Data::Array(vec![value.clone()]), false, fds)?;
                previous = Some(value);
                if len > 0 {
                    empty.clear();
                }
                pos = after;
                self.assign(p2, Data::Scalar(pos.to_string().into_bytes()), false, fds)?;
                if *cut == b'-' || *cut == b'/' && len > 0 {
                    failures.clear();
                    self.assign(p1, Data::Scalar(pos.to_string().into_bytes()), false, fds)?;
                }
                transition = Some(*next);
                break;
            }
            if let Some(next) = transition {
                state = next;
                continue;
            }
            if !comp
                && pos == subject.len()
                && let Some(actions) = accept
            {
                for a in actions {
                    self.evaluate(a, "zregexparse-action", fds, None)?;
                }
                return Ok(0);
            }
            for f in failures {
                self.evaluate(f, "zregexparse-action", fds, None)?;
            }
            return Ok(if terminal { 1 } else { 2 });
        }
    }
}
