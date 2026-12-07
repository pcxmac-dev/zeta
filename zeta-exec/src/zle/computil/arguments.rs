use super::{Specs, split_spec, unescape_spec};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default, Clone)]
struct Scope {
    set: String,
    group: String,
}
impl Scope {
    fn excluded(&self, used: &BTreeSet<&str>, name: &str, all: &str) -> bool {
        used.contains(name)
            || used.contains(all)
            || [self.set.as_str(), self.group.as_str()]
                .iter()
                .filter(|s| !s.is_empty())
                .any(|s| {
                    // "set--x" addresses option "-x" in "set", even if
                    // another group has the literal name "set--x".
                    !s.contains("--") && used.contains(*s)
                        || used.contains(format!("{s}-{name}").as_str())
                        || used.contains(format!("{s}-{all}").as_str())
                })
    }
}

#[derive(Clone)]
struct Argument {
    scope: Scope,
    description: String,
    action: String,
    optional: bool,
    restrict: usize,
    until: Option<String>,
    exclude: Vec<String>,
}

fn arguments(mut tail: &str) -> Vec<Argument> {
    let mut args = Vec::new();
    while let Some(rest) = tail.strip_prefix(':') {
        let (until, rest) = if let Some(pattern) = rest.strip_prefix('*') {
            let (pat, tail) = split_spec(pattern, ":");
            (Some(pat.to_owned()), tail.strip_prefix(':').unwrap_or(tail))
        } else {
            (None, rest)
        };
        let body = rest.trim_start_matches(':');
        let restrict = rest.len() - body.len();
        let optional = restrict > 0 && until.is_none();
        let (description, rest) = split_spec(body, ":");
        let body = rest.strip_prefix(':').unwrap_or(rest);
        let (action, next) = match body.chars().next() {
            Some(open @ ('{' | '(')) => {
                crate::expansion::balanced(body, open, if open == '{' { '}' } else { ')' })
                    .ok()
                    .map(|n| body.split_at(n))
                    .unwrap_or_else(|| split_spec(body, ":"))
            }
            _ => split_spec(body, ":"),
        };
        args.push(Argument {
            scope: Scope::default(),
            description: unescape_spec(description),
            action: action.replace("\\:", ":"),
            optional,
            restrict,
            until,
            exclude: vec![],
        });
        tail = next;
    }
    args
}

#[derive(Clone, Copy, PartialEq)]
enum Attachment {
    Next,
    Direct,
    Either,
    OptionalEquals,
    Equals,
}

#[derive(Clone)]
struct OptionRule {
    scope: Scope,
    attachment: Attachment,
    description: String,
    args: Vec<Argument>,
    hidden: bool,
    repeat: bool,
    exclude: Vec<String>,
}

impl OptionRule {
    fn bucket(&self) -> usize {
        match self.attachment {
            Attachment::Next => 0,
            Attachment::Direct => 1,
            Attachment::Either => 2,
            Attachment::OptionalEquals | Attachment::Equals => 3,
        }
    }

    fn accepts_next(&self) -> bool {
        !matches!(self.attachment, Attachment::Direct | Attachment::Equals)
    }
}

#[derive(Default, Clone)]
struct Rules {
    options: BTreeMap<String, OptionRule>,
    alternate: BTreeMap<String, Vec<OptionRule>>,
    positional: BTreeMap<usize, Argument>,
    rest: Option<Argument>,
    next: usize,
}

impl Rules {
    fn add(&mut self, s: &str, scope: &Scope, mutually_exclusive: &[String]) {
        let (exclude, s) = s
            .strip_prefix('(')
            .and_then(|s| s.split_once(')'))
            .unwrap_or(("", s));
        let hidden = s.starts_with('!');
        let s = s.strip_prefix('!').unwrap_or(s);
        let repeat = s.starts_with('*');
        let s = s.strip_prefix('*').unwrap_or(s);
        let exclude = exclude
            .split_whitespace()
            .map(str::to_owned)
            .chain(mutually_exclusive.iter().cloned())
            .collect::<Vec<_>>();
        if s.starts_with(['+', '-']) && s.len() > 1 {
            let (name, tail) = split_spec(s, "[:");
            let (description, tail) = tail
                .strip_prefix('[')
                .and_then(|tail| tail.split_once(']'))
                .unwrap_or(("", tail));
            let (name, attachment) = [
                ("=-", Attachment::Equals),
                ("=", Attachment::OptionalEquals),
                ("+", Attachment::Either),
                ("-", Attachment::Direct),
            ]
            .into_iter()
            .find_map(|(suffix, kind)| {
                name.strip_suffix(suffix)
                    .filter(|n| n.len() > 1 && !n.ends_with('\\'))
                    .map(|n| (n, kind))
            })
            .unwrap_or((name, Attachment::Next));
            let names =
                if let Some(rest) = name.strip_prefix("-+").or_else(|| name.strip_prefix("+-")) {
                    vec![format!("-{rest}"), format!("+{rest}")]
                } else {
                    vec![name.to_string()]
                };
            for name in names {
                let rule = OptionRule {
                    scope: scope.clone(),
                    attachment,
                    description: description.into(),
                    args: arguments(tail),
                    hidden,
                    repeat,
                    exclude: exclude.clone(),
                };
                let name = unescape_spec(&name);
                match self.options.entry(name) {
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        self.alternate
                            .entry(entry.key().clone())
                            .or_default()
                            .push(rule);
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(rule);
                    }
                }
            }
        } else {
            let (pos, tail) = split_spec(s, ":");
            let Some(mut arg) = arguments(tail).into_iter().next() else {
                return;
            };
            arg.scope = scope.clone();
            arg.exclude = exclude;
            if repeat {
                self.rest = Some(arg);
            } else {
                let Some(pos) = (if pos.is_empty() {
                    self.next.checked_add(1)
                } else {
                    pos.parse().ok()
                }) else {
                    return;
                };
                self.next = pos;
                self.positional.insert(pos, arg);
            }
        }
    }

    // Decode a complete option word. Prefer the full name over a possible stack.
    fn options_in<'a>(&'a self, word: &str, stacking: bool) -> Vec<(&'a str, usize)> {
        if !word.starts_with(['-', '+']) {
            return vec![];
        }
        if let Some((name, _)) = self.options.get_key_value(word) {
            return vec![(name, word.len())];
        }
        if let Some((name, _)) = self.options.iter().rev().find(|(name, rule)| {
            word.strip_prefix(name.as_str())
                .is_some_and(|rest| match rule.attachment {
                    Attachment::Direct | Attachment::Either => true,
                    Attachment::Equals | Attachment::OptionalEquals => rest.starts_with('='),
                    Attachment::Next => false,
                })
        }) {
            return vec![(name, name.len())];
        }
        let mut options = vec![];
        if stacking && !word.starts_with("--") {
            let sign = &word[..1];
            for (i, c) in word[1..].char_indices() {
                let Some((name, rule)) = self.options.get_key_value(&format!("{sign}{c}")) else {
                    return vec![];
                };
                options.push((name.as_str(), i + 1 + c.len_utf8()));
                if !rule.args.is_empty() {
                    break;
                }
            }
        }
        options
    }

    fn resolve(&self, line: &CommandLine, all: &Rules, spec: &mut Specs) -> bool {
        let CommandLine {
            words,
            current,
            prefix,
            stacking,
            terminators,
            nonarg,
        } = *line;
        let mut used = BTreeSet::new();
        let mut positional = 1;
        let mut pending: VecDeque<(Vec<u8>, String, &Argument)> = VecDeque::new();
        let mut after_option = 1;
        let mut rest_start = 1;
        let mut active = true;
        for (i, w) in words
            .iter()
            .enumerate()
            .take(current.saturating_sub(1))
            .skip(1)
        {
            if let Some((name, _, arg)) = pending.front() {
                spec.option_values
                    .entry(name.clone())
                    .or_default()
                    .push(w.clone());
                if arg.until.as_ref().is_none_or(|p| pattern_matches(p, w)) {
                    pending.pop_front();
                }
                if pending.is_empty() {
                    after_option = i + 1;
                    rest_start = after_option;
                }
                continue;
            }
            let word = String::from_utf8_lossy(w);
            if active && (terminators > 0 && word == "--" || terminators > 1 && word == "-") {
                active = false;
                continue;
            }
            let opts = if active {
                self.options_in(&word, stacking)
            } else {
                vec![]
            };
            if opts.is_empty() {
                if active && !all.options_in(&word, stacking).is_empty() {
                    return false;
                }
                if active && nonarg.is_some_and(|p| p.matches(w)) {
                    continue;
                }
                if self.positional.is_empty()
                    && self.rest.is_none()
                    && !word.starts_with(['-', '+'])
                {
                    return false;
                }
                if nonarg.is_some() {
                    active = false;
                }
                if let Some(arg) = self.positional.get(&positional).or(self.rest.as_ref()) {
                    used.extend(arg.exclude.iter().map(String::as_str));
                    if self.positional.contains_key(&positional) {
                        rest_start = i + 1;
                    }
                }
                positional += 1;
                spec.line.push(w.clone());
            }
            for (name, end) in opts {
                after_option = i + 1;
                rest_start = after_option;
                let rule = &self.options[name];
                let rule = if rule.scope.excluded(&used, name, "-") {
                    self.alternate
                        .get(name)
                        .and_then(|alts| {
                            alts.iter()
                                .find(|opt| !opt.scope.excluded(&used, name, "-"))
                        })
                        .unwrap_or(rule)
                } else {
                    rule
                };
                if !rule.repeat {
                    used.insert(name);
                }
                used.extend(rule.exclude.iter().map(String::as_str));
                let values = spec
                    .option_values
                    .entry(name.as_bytes().to_owned())
                    .or_default();
                let inline = &word[end..];
                let mut args = rule.args.iter().enumerate();
                if !inline.is_empty() && !rule.args.is_empty() {
                    args.next();
                    values.push(
                        inline
                            .strip_prefix('=')
                            .filter(|_| {
                                matches!(
                                    rule.attachment,
                                    Attachment::Equals | Attachment::OptionalEquals
                                )
                            })
                            .unwrap_or(inline)
                            .as_bytes()
                            .to_vec(),
                    );
                } else if !rule.accepts_next() {
                    continue;
                }
                pending.extend(args.map(|(i, a)| {
                    (
                        name.as_bytes().to_owned(),
                        format!("option{name}-{}", i + 1),
                        a,
                    )
                }));
            }
        }
        spec.has_positional = !self.positional.is_empty() || self.rest.is_some();
        let mut normal = true;
        let mut offer = active;
        let current_opts = self.options_in(prefix, stacking);
        if current_opts.is_empty()
            && all
                .options_in(prefix, stacking)
                .iter()
                .any(|(_, end)| *end < prefix.len())
            && pending.is_empty()
        {
            return false;
        }
        if let Some((_, tag, arg)) = pending.front() {
            spec.actions
                .push((arg.description.clone(), arg.action.clone(), tag.clone()));
            if arg.restrict > 0 {
                let end = words
                    .iter()
                    .skip(current.saturating_sub(1))
                    .position(|w| arg.until.as_ref().is_some_and(|p| pattern_matches(p, w)))
                    .map_or(words.len(), |i| current + i);
                spec.range = Some(after_option..end);
            }
            offer = arg.optional;
            normal = arg.optional;
        } else if active && let Some(&(name, end)) = current_opts.last() {
            let rule = &self.options[name];
            let direct = matches!(rule.attachment, Attachment::Direct | Attachment::Either)
                || rule.attachment == Attachment::OptionalEquals && stacking;
            let equal = matches!(
                rule.attachment,
                Attachment::Equals | Attachment::OptionalEquals
            ) && prefix[end..].starts_with('=');
            if (direct || equal)
                && let Some(arg) = rule.args.first()
            {
                spec.ignored = end + usize::from(equal);
                spec.actions.push((
                    arg.description.clone(),
                    arg.action.clone(),
                    format!("option{name}-1"),
                ));
                normal = false;
                offer = stacking;
                if stacking {
                    spec.single = Some("");
                    used.insert(name);
                }
            } else if stacking
                && current_opts.iter().all(|(n, _)| n.chars().count() == 2)
                && end == prefix.len()
            {
                spec.single = Some(if rule.args.is_empty() { "" } else { "next" });
                for (name, _) in current_opts {
                    if !self.options[name].repeat {
                        used.insert(name);
                    }
                    used.extend(self.options[name].exclude.iter().map(String::as_str));
                }
            }
        }
        let pos = self
            .positional
            .get(&positional)
            .filter(|arg| !arg.scope.excluded(&used, &positional.to_string(), ":"));
        if normal
            && let Some(arg) = pos.or_else(|| {
                self.rest
                    .as_ref()
                    .filter(|arg| !arg.scope.excluded(&used, "*", ":"))
            })
        {
            if pos.is_none() && arg.restrict > 0 {
                let start = if arg.restrict == 1 {
                    after_option
                } else {
                    rest_start
                };
                spec.range = Some(start..words.len());
                offer &= start >= current.saturating_sub(1);
            }
            let tag = if pos.is_some() {
                format!("argument-{positional}")
            } else {
                "argument-rest".into()
            };
            spec.actions
                .push((arg.description.clone(), arg.action.clone(), tag));
        }
        if offer && !used.contains("-") {
            for (name, rule) in &self.options {
                let extends =
                    spec.single.is_some() && name.len() > prefix.len() && name.starts_with(prefix);
                if !rule.hidden && (extends || !rule.scope.excluded(&used, name, "-")) {
                    let row = if rule.description.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}:{}", rule.description)
                    };
                    spec.buckets[rule.bucket()].push(row.into_bytes());
                    if let Some(arg) = rule.args.first() {
                        spec.option_actions.insert(
                            name.as_bytes().into(),
                            (
                                arg.description.clone(),
                                arg.action.clone(),
                                format!("option{name}-1"),
                            ),
                        );
                    }
                }
            }
        }
        if spec.single.is_some()
            && spec.buckets.iter().flatten().all(|row| {
                row.split(|&c| c == b':')
                    .next()
                    .is_none_or(|n| n.len() > 2 || n.first() != prefix.as_bytes().first())
            })
        {
            spec.single = None;
        }
        true
    }
}

pub(super) struct CommandLine<'a> {
    pub words: &'a [Vec<u8>],
    pub current: usize,
    pub prefix: &'a str,
    pub stacking: bool,
    pub terminators: usize,
    pub nonarg: Option<&'a crate::pattern::Pattern>,
}

pub(super) fn resolve(raw: &[Vec<u8>], line: CommandLine, spec: &mut Specs) -> crate::Result<bool> {
    let mut shared = Rules::default();
    let mut sets = vec![];
    let mut all = Rules::default();
    let mut scope = Scope::default();
    let mut exclusions = vec![];
    let mut rules = raw.iter();
    while let Some(token) = rules.next() {
        let token = super::text(token)?;
        if matches!(token, "-" | "+") {
            let Some(label) = rules.next() else {
                return Ok(false);
            };
            let label = super::text(label)?;
            let exclusive = label.strip_prefix('(').and_then(|s| s.strip_suffix(')'));
            let name = exclusive.unwrap_or(label);
            if token == "-" {
                sets.push(shared.clone());
                scope = Scope {
                    set: name.into(),
                    group: String::new(),
                };
                exclusions.clear();
            } else {
                exclusions.clear();
                scope.set.clear();
                scope.group = name.into();
            }
            if exclusive.is_some() {
                exclusions.push(name.to_string());
            }
        } else if token != ":" {
            if scope.set.is_empty() {
                shared.add(token, &scope, &exclusions);
                for set in &mut sets {
                    set.add(token, &scope, &exclusions);
                }
            } else {
                sets.last_mut().unwrap().add(token, &scope, &exclusions);
            }
            all.add(token, &scope, &exclusions);
        }
    }
    if sets.is_empty() {
        sets.push(shared);
    }
    let mut any = false;
    for set in sets.iter().rev() {
        let mut result = Specs::default();
        if !set.resolve(&line, &all, &mut result) {
            continue;
        }
        any = true;
        for (bucket, rows) in spec.buckets.iter_mut().zip(result.buckets) {
            for row in rows {
                if !bucket.contains(&row) {
                    bucket.push(row);
                }
            }
        }
        for action in result.actions {
            if !spec.actions.contains(&action) {
                spec.actions.push(action);
            }
        }
        spec.range = spec.range.take().or(result.range);
        spec.single = spec.single.or(result.single);
        spec.ignored = spec.ignored.max(result.ignored);
        spec.has_positional |= result.has_positional;
        spec.option_values.extend(result.option_values);
        spec.option_actions.extend(result.option_actions);
        spec.line = result.line;
    }
    Ok(any)
}

fn pattern_matches(pattern: &str, word: &[u8]) -> bool {
    crate::pattern::Pattern::compile(pattern.as_bytes(), true, Default::default())
        .is_ok_and(|p| p.matches(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(rules: &[&str], words: &[&str]) -> Specs {
        let bytes = |v: &[&str]| {
            v.iter()
                .map(|s| s.as_bytes().to_owned())
                .collect::<Vec<_>>()
        };
        let mut spec = Specs::default();
        let line = CommandLine {
            words: &bytes(words),
            current: words.len(),
            prefix: words.last().unwrap(),
            stacking: true,
            terminators: 1,
            nonarg: None,
        };
        assert!(resolve(&bytes(rules), line, &mut spec).unwrap());
        spec
    }

    #[test]
    fn a_stack_selects_its_set_and_excludes_options_of_either_sign() {
        let rules = [
            "-v",
            "-",
            "build",
            "(+q)-c",
            "+q",
            "-o=:[output]:_files",
            "-",
            "query",
            "-l",
        ];
        let spec = complete(&rules, &["tool", "-vc", "-"]);
        assert!(spec.buckets[0].is_empty());
        assert_eq!(spec.buckets[3], [b"-o".to_vec()]);
        let spec = complete(&rules, &["tool", "-vc", "-o=dir"]);
        assert_eq!(spec.ignored, 3);
        assert_eq!(spec.actions[0].1, "_files");
    }

    #[test]
    fn rest_action_sees_its_word_range_and_preserves_inner_colons() {
        let spec = complete(
            &["-v", "1:target:_targets", "*:::file:{print \"$a:$b\"}"],
            &["tool", "-v", "project", "a", ""],
        );
        assert_eq!(spec.range, Some(3..5));
        assert_eq!(
            spec.actions,
            [(
                "file".into(),
                "{print \"$a:$b\"}".into(),
                "argument-rest".into()
            )]
        );
    }
}
