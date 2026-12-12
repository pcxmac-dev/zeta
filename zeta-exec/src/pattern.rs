//! Rust pattern implementation modelled on zsh Src/pattern.c. See LICENSE.md.
use crate::{Data, Descriptors, Fault, Result, Runtime, Shell};
use std::{collections::HashSet, ops::Range};

pub(crate) const META: &[u8] = b"*?[]\\()|^~#!-:@+<";

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Case {
    #[default]
    Exact,
    Fold,
    Lower,
    Filesystem,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct Flags {
    case: Case,
    capture: bool,
    whole_match: bool,
    approximate: usize,
    pub(super) ksh: bool,
    pub(super) posix_identifiers: bool,
}
impl Flags {
    pub fn search(sensitive: bool) -> Self {
        Self {
            case: if sensitive { Case::Exact } else { Case::Lower },
            ..Default::default()
        }
    }
    pub fn filename() -> Self {
        Self {
            case: if cfg!(windows) {
                Case::Filesystem
            } else {
                Case::Exact
            },
            ..Self::default()
        }
    }
    pub fn exclusion(self) -> Self {
        Self {
            approximate: 0,
            capture: false,
            ..self
        }
    }
    pub fn scan_literals(self) -> bool {
        matches!(self.case, Case::Fold | Case::Lower) || self.approximate != 0
    }
}

enum Member {
    Range(char, char),
    Class(String),
    ShellCharacters(Vec<char>),
}
enum Atom {
    Literal(char),
    Any,
    Class(bool, Vec<Member>),
}
enum Node {
    Atom(Atom, Flags),
    Anchor(bool),
    DecimalRange(u64, Option<u64>),
    Star,
    Sequence(Vec<Node>),
    Alternatives(Vec<Node>),
    LiteralChoices {
        words: std::collections::HashMap<Vec<char>, usize>,
        longest: usize,
    },
    Exclude(Box<Node>, Vec<Node>),
    Not(Box<Node>),
    Repeat(Box<Node>, bool),
    Counted(Box<Node>, u64, Option<u64>),
    Group(Box<Node>, Option<usize>),
}

#[derive(Clone)]
pub(crate) struct Pattern {
    root: std::sync::Arc<Node>,
    captures: usize,
    pub(super) flags: Flags,
}
struct Parser<'a> {
    shell: Option<&'a Runtime>,
    chars: Vec<char>,
    at: usize,
    extended: bool,
    captures: usize,
    end_flags: Flags,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }
    fn take(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expression(&mut self, flags: Flags, depth: usize) -> Option<Node> {
        if depth > 64 {
            return None;
        }
        let mut branches = vec![];
        loop {
            let mut flags = flags;
            let base = self.sequence(&mut flags, depth)?;
            if depth == 0 {
                self.end_flags = flags;
            }
            let mut except = vec![];
            while self.exclusion() {
                self.at += 1;
                let mut exclude_flags = flags.exclusion();
                except.push(self.sequence(&mut exclude_flags, depth)?);
            }
            branches.push(if except.is_empty() {
                base
            } else {
                Node::Exclude(Box::new(base), except)
            });
            if !self.eat('|') {
                break;
            }
        }
        Some(if branches.len() == 1 {
            branches.pop()?
        } else {
            Node::alternatives(branches)
        })
    }
    fn exclusion(&self) -> bool {
        self.extended
            && self.peek() == Some('~')
            && !matches!(self.chars.get(self.at + 1), None | Some(')' | '|'))
    }
    fn sequence(&mut self, flags: &mut Flags, depth: usize) -> Option<Node> {
        if depth > 64 {
            return None;
        }
        let mut seq = vec![];
        while !matches!(self.peek(), None | Some(')' | '|')) && !self.exclusion() {
            let c = self.take()?;
            let mut node = match c {
                '@' if flags.ksh
                    && self.extended
                    && self.chars[self.at..].starts_with(&['(', '#']) =>
                {
                    continue;
                }
                '@' | '!' | '+' | '*' | '?' if flags.ksh && self.eat('(') => {
                    let group = flags.capture.then(|| {
                        self.captures += 1;
                        self.captures - 1
                    });
                    let inner = self.expression(*flags, depth + 1)?;
                    if !self.eat(')') {
                        return None;
                    }
                    let body = Box::new(Node::Group(Box::new(inner), group.filter(|n| *n < 9)));
                    match c {
                        '!' => Node::Not(body),
                        '+' | '*' => Node::Repeat(body, c == '+'),
                        '?' => Node::Counted(body, 0, Some(1)),
                        _ => *body,
                    }
                }
                '(' if self.extended && self.eat('#') => {
                    while !self.eat(')') {
                        match self.take()? {
                            'i' => flags.case = Case::Fold,
                            'l' => flags.case = Case::Lower,
                            'I' => flags.case = Case::Exact,
                            'b' => flags.capture = true,
                            'B' => flags.capture = false,
                            's' => seq.push(Node::Anchor(false)),
                            'e' => seq.push(Node::Anchor(true)),
                            'm' => flags.whole_match = true,
                            'M' => flags.whole_match = false,
                            'a' => flags.approximate = usize::try_from(self.decimal()?).ok()?,
                            _ => return None,
                        }
                    }
                    continue;
                }
                '(' => {
                    let group = flags.capture.then(|| {
                        self.captures += 1;
                        self.captures - 1
                    });
                    let inner = self.expression(*flags, depth + 1)?;
                    if !self.eat(')') {
                        return None;
                    }
                    Node::Group(Box::new(inner), group.filter(|n| *n < 9))
                }
                '^' if self.extended => Node::Not(Box::new(self.sequence(flags, depth + 1)?)),
                '*' => {
                    while self.eat('*') {}
                    Node::Star
                }
                '?' => Node::Atom(Atom::Any, *flags),
                '<' if self.peek().is_some_and(|c| c == '-' || c.is_ascii_digit()) => {
                    let low = self.decimal();
                    if !self.eat('-') {
                        return None;
                    }
                    let high = self.decimal();
                    if !self.eat('>') {
                        return None;
                    }
                    Node::DecimalRange(low.unwrap_or(0), high)
                }
                '[' => Node::Atom(self.class()?, *flags),
                '#' if self.extended => return None,
                '\\' => Node::Atom(Atom::Literal(self.take().unwrap_or('\\')), *flags),
                c => Node::Atom(Atom::Literal(c), *flags),
            };
            if self.extended && self.eat('#') {
                node = Node::Repeat(Box::new(node), self.eat('#'));
            } else if self.extended && self.chars[self.at..].starts_with(&['(', '#', 'c']) {
                self.at += 3;
                let min = self.decimal();
                let max = if self.eat(',') {
                    self.decimal()
                } else {
                    Some(min?)
                };
                if min.is_none() && max.is_none()
                    || max.is_some_and(|n| n < min.unwrap_or(0))
                    || !self.eat(')')
                {
                    return None;
                }
                node = Node::Counted(Box::new(node), min.unwrap_or(0), max);
            }
            seq.push(node);
        }
        Some(Node::Sequence(seq))
    }
    fn class_char(&mut self) -> Option<char> {
        let c = self.take()?;
        if c == '\\' { self.take() } else { Some(c) }
    }
    fn decimal(&mut self) -> Option<u64> {
        let mut value: Option<u64> = None;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            value = Some(
                value
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(u64::from(digit)),
            );
            self.at += 1;
        }
        value
    }
    fn shell_characters(&self, class: &str) -> Vec<char> {
        let (name, default): (_, &[u8]) = if class == "WORD" {
            ("WORDCHARS", b"*?_-.[]~=/&;!#$%^(){}<>")
        } else {
            ("IFS", b" \t\n\0")
        };
        let bytes = self
            .shell
            .and_then(|state| {
                if let Some(param) = state.variables.get(name) {
                    return match &param.data {
                        Data::Scalar(bytes) if !param.unset => Some(bytes.as_slice()),
                        _ => None,
                    };
                }
                state
                    .environment
                    .get(name)
                    .map(|value| value.as_encoded_bytes())
            })
            .unwrap_or(default);
        let values = chars(bytes);
        if class != "IFSSPACE" {
            return values;
        }
        let mut whitespace = Vec::new();
        let mut it = values.into_iter().peekable();
        while let Some(c) = it.next() {
            if matches!(c, ' ' | '\n' | '\t') && it.next_if_eq(&c).is_none() {
                whitespace.push(c);
            }
        }
        whitespace
    }

    fn class(&mut self) -> Option<Atom> {
        let negated = self.eat('^') || self.eat('!');
        let mut members = vec![];
        loop {
            if self.peek() == Some(']')
                && (!members.is_empty() || !self.chars[self.at + 1..].contains(&']'))
                && self.eat(']')
            {
                break;
            }
            if self.chars[self.at..].starts_with(&['[', ':'])
                && let Some(len) = self.chars[self.at + 2..]
                    .windows(2)
                    .position(|s| s == [':', ']'])
            {
                let name: String = self.chars[self.at + 2..self.at + 2 + len].iter().collect();
                if matches!(name.as_str(), "IFS" | "IFSSPACE" | "WORD") {
                    members.push(Member::ShellCharacters(self.shell_characters(&name)));
                }
                if !matches!(name.as_str(), "IFS" | "IFSSPACE") {
                    members.push(Member::Class(name));
                }
                self.at += len + 4;
            } else {
                let start = self.class_char()?;
                let end = if self.peek() == Some('-') && self.chars.get(self.at + 1) != Some(&']') {
                    self.at += 1;
                    self.class_char()?
                } else {
                    start
                };
                members.push(Member::Range(start, end));
            }
        }
        Some(Atom::Class(negated, members))
    }
}

fn class_contains(name: &str, c: char) -> bool {
    match name {
        "alnum" => c.is_alphanumeric(),
        "alpha" => c.is_alphabetic(),
        "blank" => matches!(c, ' ' | '\t'),
        "cntrl" => c.is_control(),
        "digit" => c.is_ascii_digit(),
        "graph" => !c.is_control() && !c.is_whitespace(),
        "lower" => c.is_lowercase(),
        "print" => !c.is_control(),
        "punct" => c.is_ascii_punctuation(),
        "space" => c.is_whitespace(),
        "upper" => c.is_uppercase(),
        "xdigit" => c.is_ascii_hexdigit(),
        "word" => c == '_' || c.is_alphanumeric(),
        "ascii" => c.is_ascii(),
        _ => false,
    }
}
impl Atom {
    fn accepts(&self, c: char, flags: Flags) -> bool {
        let case = flags.case;
        let lower = |c: char| c.to_lowercase().next().unwrap();
        let in_range = |a: char, b: char| {
            (a..=b).contains(&c)
                || (matches!(case, Case::Fold | Case::Filesystem)
                    || matches!(case, Case::Lower) && a.is_lowercase() && b.is_lowercase())
                    && (lower(a)..=lower(b)).contains(&lower(c))
        };
        match self {
            Self::Any => true,
            Self::Literal(p) => in_range(*p, *p),
            Self::Class(negated, set) => {
                *negated
                    != set.iter().any(|m| match m {
                        Member::Range(a, b) => {
                            (*a..=*b).contains(&c)
                                || matches!(case, Case::Filesystem) && in_range(*a, *b)
                        }
                        Member::ShellCharacters(chars) => chars.contains(&c),
                        Member::Class(name) if name == "WORD" => {
                            c.is_alphanumeric()
                                || !c.is_ascii()
                                    && unicode_width::UnicodeWidthChar::width(c) == Some(0)
                                    && !c.is_control()
                        }
                        Member::Class(name) if name == "IDENT" => {
                            c == '_'
                                || c.is_alphanumeric() && (!flags.posix_identifiers || c.is_ascii())
                        }
                        Member::Class(name) => class_contains(name, c),
                    })
            }
        }
    }
}

#[derive(Clone)]
struct State {
    pos: usize,
    protect_dot: bool,
    edits: usize,
    // A transposition consumed the second character first. The next atom
    // must consume the first before normal matching can resume.
    pending: bool,
    groups: Vec<Option<Range<usize>>>,
}
impl State {
    fn key(&self) -> (usize, usize, bool) {
        (self.pos, self.edits, self.pending)
    }
    fn at(&self, pos: usize) -> Self {
        Self {
            pos,
            ..self.clone()
        }
    }
}
fn unique(states: &mut Vec<State>) {
    let mut seen = HashSet::new();
    states.retain(|s| seen.insert(s.key()));
}

struct MatchBudget(usize);
impl MatchBudget {
    fn new(captures: usize) -> Self {
        let state_bytes = size_of::<State>() + captures * size_of::<Option<Range<usize>>>();
        Self(1_000_000.min(64 * 1024 * 1024 / state_bytes))
    }
    fn charge(&mut self, count: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(count)
            .ok_or_else(|| Fault::error("pattern match too large"))?;
        Ok(())
    }
}
#[cfg(test)]
#[test]
fn approximate_transitions_emit_each_state_once() {
    let atom = Node::Atom(
        Atom::Literal('a'),
        Flags {
            approximate: 64,
            ..Default::default()
        },
    );
    let initial = State {
        pos: 0,
        protect_dot: false,
        edits: 0,
        pending: false,
        groups: vec![],
    };
    let states = atom
        .advance(&['a'; 64], initial.clone(), &mut MatchBudget(512))
        .unwrap();
    let keys: HashSet<_> = states.iter().map(State::key).collect();
    assert_eq!(states.len(), keys.len());
    assert!(keys.contains(&(64, 63, false)));
    assert!(keys.contains(&(1, 1, true)));
    let result = atom.advance(&['a'; 64], initial, &mut MatchBudget(32));
    assert!(matches!(result, Err(e) if e.message == "pattern match too large"));
}

#[cfg(test)]
#[test]
fn compdump_indexes_distinct_literal_branches() {
    let p = Pattern::compile(b"_a|_ab|_abc|_b|_c|_d|_e|_f", true, Flags::default()).unwrap();
    assert!(matches!(*p.root, Node::LiteralChoices { ref words, .. } if words.len() == 8));
    assert!(p.matches(b"_ab") && !p.matches(b"_abcd"));
}

impl Node {
    fn alternatives(branches: Vec<Node>) -> Self {
        // compdump joins hundreds of function names into a single pattern.
        // Index exact literal branches once while retaining their match order.
        if branches.len() >= 8 {
            let mut words = std::collections::HashMap::new();
            let mut longest = 0;
            for (i, branch) in branches.iter().enumerate() {
                let Self::Sequence(nodes) = branch else {
                    return Self::Alternatives(branches);
                };
                let mut word = Vec::new();
                for node in nodes {
                    match node {
                        Self::Atom(Atom::Literal(c), flags)
                            if flags.case == Case::Exact && flags.approximate == 0 =>
                        {
                            word.push(*c)
                        }
                        _ => return Self::Alternatives(branches),
                    }
                }
                longest = longest.max(word.len());
                words.entry(word).or_insert(i);
            }
            Self::LiteralChoices { words, longest }
        } else {
            Self::Alternatives(branches)
        }
    }
    fn advance(&self, input: &[char], s: State, work: &mut MatchBudget) -> Result<Vec<State>> {
        work.charge(1)?;
        let initial_dot = s.protect_dot && s.pos == 0;
        Ok(match self {
            Self::Star | Self::Not(_) if initial_dot => vec![],
            Self::DecimalRange(low, high) => {
                let mut value = 0u64;
                let mut out = vec![];
                if !s.pending {
                    for (offset, c) in input[s.pos..].iter().enumerate() {
                        let Some(digit) = c.to_digit(10) else { break };
                        value = value.saturating_mul(10).saturating_add(u64::from(digit));
                        if high.is_some_and(|hi| value > hi) {
                            break;
                        }
                        if value >= *low {
                            work.charge(1)?;
                            out.push(s.at(s.pos + offset + 1));
                        }
                    }
                }
                out.reverse();
                out
            }
            Self::Atom(atom, _) if initial_dot && !matches!(atom, Atom::Literal('.')) => vec![],
            Self::Atom(atom, flags) => {
                let pos = s.pos;
                let accepts = |i| input.get(i).is_some_and(|&c| atom.accepts(c, *flags));
                if s.pending {
                    return Ok(if matches!(atom, Atom::Literal(_)) && accepts(pos - 1) {
                        vec![State {
                            pending: false,
                            ..s.at(pos + 1)
                        }]
                    } else {
                        vec![]
                    });
                }
                let mut out = vec![];
                if accepts(pos) {
                    out.push(s.at(pos + 1));
                }
                let budget = flags.approximate.saturating_sub(s.edits);
                if budget > 0 && !initial_dot {
                    // Skip extra input before this atom, then try the remaining
                    // literal edits. Character classes only accept members.
                    let last = budget.min(input.len() - pos);
                    work.charge(last + 1)?;
                    let mut emitted_tails = false;
                    for skipped in 0..=last {
                        let at = pos + skipped;
                        let state = State {
                            edits: s.edits + skipped,
                            ..s.at(at)
                        };
                        // End position and edit count depend only on skipped
                        // + extra. The first accepting position covers the
                        // entire suffix reachable from all later accepts.
                        if !emitted_tails && accepts(at) {
                            emitted_tails = true;
                            let tail = (budget - skipped).min(input.len() - at - 1);
                            work.charge(tail + 1)?;
                            for extra in usize::from(skipped == 0)..=tail {
                                out.push(State {
                                    edits: state.edits + extra,
                                    ..state.at(at + 1 + extra)
                                });
                            }
                        }
                        if skipped < budget && matches!(atom, Atom::Literal(_)) {
                            work.charge(3)?;
                            let edit = State {
                                edits: state.edits + 1,
                                ..state
                            };
                            out.push(edit.clone());
                            if at < input.len() {
                                out.push(edit.at(at + 1));
                            }
                            if accepts(at + 1) {
                                out.push(State {
                                    pending: true,
                                    ..edit.at(at + 1)
                                });
                            }
                        }
                    }
                }
                out
            }
            Self::Anchor(end) => (s.pos == if *end { input.len() } else { 0 })
                .then_some(s)
                .into_iter()
                .collect(),
            Self::Star => {
                work.charge(input.len() - s.pos + 1)?;
                (s.pos..=input.len()).rev().map(|pos| s.at(pos)).collect()
            }
            Self::Sequence(seq) => {
                let mut states = vec![s];
                for item in seq {
                    if matches!(item, Self::Star) {
                        // Every star reaches a suffix of the same endpoints. Visit
                        // each endpoint once and retain the first (greedy) captures.
                        let mut limits = std::collections::HashMap::new();
                        let mut next = vec![];
                        for s in states {
                            if s.pending || s.protect_dot && s.pos == 0 {
                                continue;
                            }
                            let limit = limits.entry(s.edits).or_insert(input.len() + 1);
                            work.charge(limit.saturating_sub(s.pos))?;
                            next.extend((s.pos..*limit).rev().map(|pos| s.at(pos)));
                            *limit = (*limit).min(s.pos);
                        }
                        states = next;
                    } else {
                        states = item.advance_all(input, states, work)?;
                    }
                    if states.is_empty() {
                        break;
                    }
                }
                states
            }
            Self::LiteralChoices { words, longest } => {
                let mut ends = vec![];
                if s.pending {
                    // The first literal completes a transposition begun by the
                    // previous atom. Empty branches leave it pending.
                    work.charge(words.len())?;
                    for (word, &order) in words {
                        if let Some((first, tail)) = word.split_first() {
                            if input.get(s.pos - 1) == Some(first)
                                && input[s.pos + 1..].starts_with(tail)
                            {
                                ends.push((
                                    order,
                                    State {
                                        pending: false,
                                        ..s.at(s.pos + word.len())
                                    },
                                ));
                            }
                        } else {
                            ends.push((order, s.clone()));
                        }
                    }
                } else {
                    work.charge((*longest).min(input.len() - s.pos) + 1)?;
                    for len in 0..=(*longest).min(input.len() - s.pos) {
                        if let Some(order) = words.get(&input[s.pos..s.pos + len]) {
                            ends.push((*order, s.at(s.pos + len)));
                        }
                    }
                }
                ends.sort_unstable_by_key(|&(order, _)| order);
                ends.into_iter().map(|(_, state)| state).collect()
            }
            Self::Alternatives(branches) => {
                let mut out = vec![];
                let mut seen = HashSet::new();
                for branch in branches {
                    out.extend(
                        branch
                            .advance(input, s.clone(), work)?
                            .into_iter()
                            .filter(|s| seen.insert(s.key())),
                    );
                }
                out
            }
            Self::Group(inner, group) => {
                let start = s.pos;
                let mut states = inner.advance(input, s, work)?;
                if let Some(group) = group {
                    for end in &mut states {
                        end.groups[*group] = Some(start..end.pos);
                    }
                }
                states
            }
            Self::Repeat(inner, required) => {
                let mut out = if *required {
                    inner.advance(input, s, work)?
                } else {
                    vec![s]
                };
                unique(&mut out);
                let mut seen: HashSet<_> = out.iter().map(State::key).collect();
                let mut i = 0;
                while i < out.len() {
                    for next in inner.advance(input, out[i].clone(), work)? {
                        if seen.insert(next.key()) {
                            out.push(next);
                        }
                    }
                    i += 1;
                }
                out.sort_by_key(|s| std::cmp::Reverse(s.pos));
                out
            }
            Self::Counted(inner, min, max) => {
                let mut frontier = vec![s];
                let mut out = vec![];
                let mut accepted = HashSet::new();
                let mut count = 0;
                loop {
                    if count >= *min {
                        work.charge(frontier.len())?;
                        out.extend(
                            frontier
                                .iter()
                                .filter(|s| accepted.insert(s.key()))
                                .cloned(),
                        );
                    }
                    if Some(count) == *max || frontier.is_empty() {
                        break;
                    }
                    let next = inner.advance_all(input, frontier.iter().cloned(), work)?;
                    // A nullable pattern can repeat without consuming input.
                    // Once its endpoints stabilize, larger counts add no matches.
                    if next
                        .iter()
                        .map(State::key)
                        .eq(frontier.iter().map(State::key))
                    {
                        if count < *min {
                            out.extend(next);
                        }
                        break;
                    }
                    frontier = next;
                    count += 1;
                }
                out.sort_by_key(|s| std::cmp::Reverse(s.pos));
                out
            }
            Self::Exclude(base, except) => {
                let mut ends = HashSet::new();
                for n in except {
                    ends.extend(
                        n.advance(input, s.clone(), work)?
                            .into_iter()
                            .map(|s| s.pos),
                    );
                }
                base.advance(input, s, work)?
                    .into_iter()
                    .filter(|s| !ends.contains(&s.pos))
                    .collect()
            }
            Self::Not(inner) => {
                let ends: HashSet<_> = inner
                    .advance(input, s.clone(), work)?
                    .into_iter()
                    .map(|s| s.pos)
                    .collect();
                work.charge(input.len() - s.pos + 1)?;
                (s.pos..=input.len())
                    .rev()
                    .filter(|p| !ends.contains(p))
                    .map(|p| s.at(p))
                    .collect()
            }
        })
    }

    fn advance_all(
        &self,
        input: &[char],
        states: impl IntoIterator<Item = State>,
        work: &mut MatchBudget,
    ) -> Result<Vec<State>> {
        let mut seen = HashSet::new();
        let mut next = vec![];
        for state in states {
            next.extend(
                self.advance(input, state, work)?
                    .into_iter()
                    .filter(|s| seen.insert(s.key())),
            );
        }
        Ok(next)
    }
}

fn chars(bytes: &[u8]) -> Vec<char> {
    std::str::from_utf8(bytes).map_or_else(
        |_| bytes.iter().copied().map(char::from).collect(),
        |s| s.chars().collect(),
    )
}
pub(super) struct Subject<'a> {
    bytes: &'a [u8],
    chars: Vec<char>,
    offsets: Vec<usize>,
}
impl<'a> Subject<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        let offsets = match std::str::from_utf8(bytes) {
            Ok(s) => s
                .char_indices()
                .map(|(i, _)| i)
                .chain([bytes.len()])
                .collect(),
            Err(_) => (0..=bytes.len()).collect(),
        };
        Self {
            bytes,
            chars: chars(bytes),
            offsets,
        }
    }
    pub fn len(&self) -> usize {
        self.chars.len()
    }
    pub fn slice(&self, range: Range<usize>) -> &[u8] {
        &self.bytes[self.offsets[range.start]..self.offsets[range.end]]
    }
}
#[derive(Clone, Copy)]
pub(super) enum End {
    Full,
    Longest,
    Shortest,
}

#[derive(Default)]
pub(super) struct Cache {
    groups: std::collections::HashMap<(bool, Flags), std::collections::HashMap<Vec<u8>, Pattern>>,
    count: usize,
}

/// These bytes have their literal meaning in every shell pattern mode.
pub(super) fn plain(source: &[u8]) -> bool {
    source
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(b))
}

impl Pattern {
    pub fn compile(source: &[u8], extended: bool, flags: Flags) -> Result<Self> {
        Self::compile_in(source, extended, flags, None)
    }
    pub(super) fn compile_in(
        source: &[u8],
        extended: bool,
        flags: Flags,
        shell: Option<&Runtime>,
    ) -> Result<Self> {
        // Dynamic character classes embed the current IFS or WORDCHARS. Avoid
        // caching bracket classes containing a named class when a shell is present.
        let Some(shell) =
            shell.filter(|_| source.len() <= 1024 && !source.windows(2).any(|s| s == b"[:"))
        else {
            return Self::parse(source, extended, flags, shell);
        };
        let mut cache = shell.pattern_cache.lock().unwrap();
        let group = (extended, flags);
        if let Some(pat) = cache.groups.get(&group).and_then(|m| m.get(source)) {
            return Ok(pat.clone());
        }
        let pat = Self::parse(source, extended, flags, Some(shell))?;
        if cache.count >= 256 {
            cache.groups.clear();
            cache.count = 0;
        }
        cache
            .groups
            .entry(group)
            .or_default()
            .insert(source.into(), pat.clone());
        cache.count += 1;
        Ok(pat)
    }
    fn parse(source: &[u8], extended: bool, flags: Flags, shell: Option<&Runtime>) -> Result<Self> {
        key_span!(PatternCompile);
        let mut parser = Parser {
            shell,
            chars: chars(source),
            at: 0,
            extended,
            captures: 0,
            end_flags: flags,
        };
        let root = parser
            .expression(flags, 0)
            .filter(|_| parser.peek().is_none())
            .ok_or_else(|| {
                Fault::error(format!("bad pattern: {}", String::from_utf8_lossy(source)))
            })?;
        Ok(Self {
            root: root.into(),
            captures: parser.captures.min(9),
            flags: parser.end_flags,
        })
    }
    fn matched(
        &self,
        input: &[char],
        start: usize,
        end: End,
        edits: usize,
        protect_dot: bool,
    ) -> Result<Option<State>> {
        let initial = State {
            pos: start,
            protect_dot,
            edits,
            pending: false,
            groups: vec![None; self.captures],
        };
        Ok(self
            .root
            .advance(input, initial, &mut MatchBudget::new(self.captures))?
            .into_iter()
            .filter(|s| !s.pending && (!matches!(end, End::Full) || s.pos == input.len()))
            .min_by_key(|s| {
                (
                    s.edits,
                    match end {
                        End::Full => 0,
                        End::Shortest => s.pos,
                        End::Longest => input.len() - s.pos,
                    },
                )
            }))
    }
    pub fn filename_match(
        &self,
        input: &[u8],
        edits: usize,
        protect_dot: bool,
    ) -> Result<Option<usize>> {
        Ok(self
            .matched(&chars(input), 0, End::Full, edits, protect_dot)?
            .map(|s| s.edits))
    }
    pub fn matches(&self, input: &[u8]) -> bool {
        matches!(self.filename_match(input, 0, false), Ok(Some(_)))
    }
    pub fn prefix_end(&self, input: &[char], start: usize) -> Option<usize> {
        self.matched(input, start, End::Longest, 0, false)
            .ok()?
            .map(|state| state.pos)
    }
}

impl Shell<'_> {
    pub fn compile_pattern(&self, pat: &[u8]) -> Result<Pattern> {
        key_span!(Pattern);
        Pattern::compile_in(
            pat,
            self.options.contains("extendedglob"),
            Flags {
                ksh: self.options.contains("kshglob"),
                posix_identifiers: self.options.contains("posixidentifiers"),
                ..Default::default()
            },
            Some(self),
        )
    }
    pub(super) fn match_word_pattern(
        &mut self,
        raw: &str,
        subject: &[u8],
        fds: &Descriptors,
    ) -> Result<bool> {
        if plain(raw.as_bytes()) {
            return Ok(raw.as_bytes() == subject);
        }
        let source = self.pattern_argument(raw, fds)?;
        if plain(&source) {
            return Ok(source == subject);
        }
        let pattern = self.compile_pattern(&source)?;
        self.match_pattern(&pattern, subject, fds)
    }
    pub fn match_pattern(
        &mut self,
        pat: &Pattern,
        input: &[u8],
        fds: &Descriptors,
    ) -> Result<bool> {
        Ok(self
            .match_at(pat, &Subject::new(input), 0, End::Full, fds)?
            .is_some())
    }
    pub fn match_at(
        &mut self,
        pat: &Pattern,
        input: &Subject<'_>,
        start: usize,
        end: End,
        fds: &Descriptors,
    ) -> Result<Option<usize>> {
        let Some(state) = pat.matched(&input.chars, start, end, 0, false)? else {
            return Ok(None);
        };
        if pat.flags.whole_match {
            let base = usize::from(!self.options.contains("ksharrays"));
            for (name, value) in [
                ("MATCH", input.slice(start..state.pos).to_vec()),
                ("MBEGIN", (start + base).to_string().into_bytes()),
                (
                    "MEND",
                    ((state.pos + base) as isize - 1).to_string().into_bytes(),
                ),
            ] {
                self.assign(name, Data::Scalar(value), false, fds)?;
            }
        }
        if !state.groups.is_empty() {
            let mut matches = vec![];
            let mut begins = vec![];
            let mut ends = vec![];
            let base = usize::from(!self.options.contains("ksharrays"));
            for group in state.groups {
                if let Some(range) = group {
                    begins.push((range.start + base).to_string().into_bytes());
                    ends.push(((range.end + base) as isize - 1).to_string().into_bytes());
                    matches.push(input.slice(range).to_vec());
                } else {
                    begins.push(b"-1".to_vec());
                    ends.push(b"-1".to_vec());
                    matches.push(vec![]);
                }
            }
            for (name, values) in [("match", matches), ("mbegin", begins), ("mend", ends)] {
                self.assign(name, Data::Array(values), false, fds)?;
            }
        }
        Ok(Some(state.pos))
    }
}

#[cfg(test)]
#[test]
fn cached_patterns_follow_lexical_options_and_live_character_classes() {
    let dir = tempfile::tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    let a = sh.compile_pattern(b"^abc").unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &a.root,
        &sh.compile_pattern(b"^abc").unwrap().root
    ));
    assert!(!a.matches(b"xyz"));
    sh.options.insert("extendedglob");
    assert!(sh.compile_pattern(b"^abc").unwrap().matches(b"xyz"));
    sh.evaluate(b"IFS=:", "test", &fds).unwrap();
    assert!(sh.compile_pattern(b"[[:IFS:]]").unwrap().matches(b":"));
    sh.evaluate(b"IFS=,", "test", &fds).unwrap();
    assert!(!sh.compile_pattern(b"[[:IFS:]]").unwrap().matches(b":"));
}
