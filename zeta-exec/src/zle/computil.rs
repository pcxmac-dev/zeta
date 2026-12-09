// Stateful completion helpers follow Src/Zle/computil.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
mod arguments;
use crate::*;
use std::collections::{BTreeSet, VecDeque};

#[derive(Clone, Default)]
pub(super) struct State {
    tags: BTreeMap<usize, Tags>,
    last: usize,
    groups: Vec<Vec<u8>>,
    descriptions: VecDeque<Description>,
    arguments: Option<Specs>,
    values: Option<Specs>,
}
#[derive(Clone, Default)]
struct Tags {
    context: Vec<u8>,
    offered: Vec<Vec<u8>>,
    sets: VecDeque<Vec<Vec<u8>>>,
    started: bool,
    label: Vec<u8>,
    index: usize,
}
#[derive(Default, Clone)]
struct Description {
    options: Vec<Vec<u8>>,
    values: Vec<Vec<u8>>,
    display: Vec<Vec<u8>>,
}

fn described_word(row: &[u8]) -> (Vec<u8>, &[u8]) {
    let mut key = vec![];
    let mut bytes = row.iter();
    while let Some(&c) = bytes.next() {
        match c {
            b':' => return (key, bytes.as_slice()),
            b'\\' => key.push(bytes.next().copied().unwrap_or(c)),
            _ => key.push(c),
        }
    }
    (key, &[])
}
#[derive(Default, Clone)]
struct Specs {
    buckets: [Vec<Vec<u8>>; 4],
    actions: Vec<(String, String, String)>,
    has_positional: bool,
    single: Option<&'static str>,
    ignored: usize,
    range: Option<std::ops::Range<usize>>,
    line: Vec<Vec<u8>>,
    option_values: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    option_actions: BTreeMap<Vec<u8>, (String, String, String)>,
    description: Vec<u8>,
    matcher: Vec<u8>,
    separator: Vec<u8>,
    arg_separator: Vec<u8>,
    value_args: BTreeMap<Vec<u8>, Vec<u8>>,
}

fn split_spec<'a>(s: &'a str, delimiters: &str) -> (&'a str, &'a str) {
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if delimiters.contains(c) {
            return s.split_at(i);
        }
    }
    (s, "")
}

fn unescape_spec(s: &str) -> String {
    let mut chars = s.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    out
}

impl Shell<'_> {
    fn value_rules(
        &mut self,
        spec: &mut Specs,
        rules: &[Vec<u8>],
        scan_words: bool,
        fds: &Descriptors,
    ) -> Result<()> {
        let sep = text(&spec.separator)?;
        let argsep = text(&spec.arg_separator)?;
        let prefix = self.setting("PREFIX", "");
        let (previous, current) = if sep.is_empty() {
            ("", prefix.as_str())
        } else {
            prefix
                .rfind(sep)
                .map_or(("", prefix.as_str()), |n| prefix.split_at(n + sep.len()))
        };
        let mut used = BTreeSet::new();
        let mut record = |word: &str| {
            let mut add = |s: &str| {
                if s.is_empty() {
                    return;
                }
                let (name, arg) = if argsep.is_empty() {
                    (s, "")
                } else {
                    s.split_once(argsep).unwrap_or((s, ""))
                };
                used.insert(name.to_owned());
                spec.value_args
                    .insert(name.as_bytes().into(), arg.as_bytes().into());
            };
            if sep.is_empty() {
                add(word);
            } else {
                word.split(sep).for_each(add);
            }
        };
        record(previous);
        if scan_words {
            let current = self.setting("CURRENT", "1").parse::<usize>().unwrap_or(1);
            for (i, word) in self
                .get("words")
                .unwrap_or_default()
                .fields()
                .iter()
                .enumerate()
                .skip(1)
            {
                if i + 1 != current {
                    record(text(word)?);
                }
            }
        }
        let mut choices = vec![];
        let mut excluded = BTreeSet::new();
        let (arg_name, arg_prefix) = if argsep.is_empty() {
            (current, None)
        } else {
            current
                .split_once(argsep)
                .map_or((current, None), |(n, v)| (n, Some(v)))
        };
        for rule in rules {
            let mut rule = text(rule)?;
            let mut conflicts = "";
            if let Some(rest) = rule.strip_prefix('(') {
                let (list, after) = split_spec(rest, ")");
                conflicts = list;
                rule = after.strip_prefix(')').unwrap_or("");
            }
            let repeat = rule.starts_with('*');
            rule = rule.trim_start_matches('*');
            let hidden = rule.starts_with('!');
            let (key, tail) = split_spec(rule.trim_start_matches('!'), "[:");
            let key = unescape_spec(key);
            if key.is_empty() {
                continue;
            }
            if used.contains(&key) {
                excluded.extend(conflicts.split_whitespace().map(unescape_spec));
                if !repeat {
                    excluded.insert(key.clone());
                }
            }
            let (desc, tail) = if let Some(body) = tail.strip_prefix('[') {
                let (d, next) = split_spec(body, "]");
                (unescape_spec(d), next.strip_prefix(']').unwrap_or(""))
            } else {
                (String::new(), tail)
            };
            let bucket = if tail.starts_with("::") {
                2
            } else {
                usize::from(tail.starts_with(':'))
            };
            if arg_prefix.is_some() && key == arg_name && bucket != 0 {
                let (descr, action) = split_spec(&tail[bucket..], ":");
                spec.actions.push((
                    unescape_spec(descr),
                    action.strip_prefix(':').unwrap_or("").replace("\\:", ":"),
                    key.clone(),
                ));
            }
            if !hidden {
                let mut row = key.replace('\\', "\\\\").replace(':', "\\:");
                if !desc.is_empty() {
                    row.push(':');
                    row.push_str(&desc);
                }
                choices.push((key, bucket, row));
            }
        }
        let remaining = if spec.actions.is_empty() {
            current
        } else {
            arg_prefix.unwrap_or(current)
        };
        let consumed = prefix.len() - remaining.len();
        if consumed != 0 {
            let ignored = format!("{}{}", self.setting("IPREFIX", ""), &prefix[..consumed]);
            self.assign("IPREFIX", Data::Scalar(ignored.into_bytes()), false, fds)?;
            self.assign(
                "PREFIX",
                Data::Scalar(remaining.as_bytes().into()),
                false,
                fds,
            )?;
        }
        for (key, bucket, row) in choices {
            if !excluded.contains(&key) {
                spec.buckets[bucket].push(row.into_bytes());
            }
        }
        Ok(())
    }
}
fn text(s: &[u8]) -> Result<&str> {
    std::str::from_utf8(s).map_err(|_| Fault::error("invalid parameter name"))
}
impl Shell<'_> {
    fn utilities(&mut self) -> &mut State {
        &mut self.editor.as_mut().unwrap().computil
    }
    pub(crate) fn computil(
        &mut self,
        name: &str,
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return Err(Fault::error(format!(
                "{name}: can only be called from completion function"
            )));
        }
        match name {
            "compgroups" => {
                self.utilities().groups.extend_from_slice(args);
                Ok(0)
            }
            "comptags" | "comptry" => self.completion_tags(name, args, fds),
            "compdescribe" => self.describe(args, fds),
            "compvalues" | "comparguments" => self.completion_specs(name, args, fds),
            "compfiles" => self.compfiles(args, fds),
            "compquote" => {
                let context = self.get("compstate").and_then(|v| match v {
                    Data::Association(map) => map
                        .get(b"quote".as_slice())
                        .and_then(|v| v.first())
                        .copied(),
                    _ => None,
                });
                for p in args.iter().skip_while(|v| v.as_slice() == b"-p") {
                    let v = self.get(text(p)?).unwrap_or_default();
                    let quote = |v: &[u8]| {
                        if let Some(q) = context {
                            let mut out = vec![];
                            for &c in v {
                                if q == b'\'' && c == q {
                                    out.extend(b"'\\''");
                                } else {
                                    if q == b'"' && b"\\`$\"".contains(&c) {
                                        out.push(b'\\');
                                    }
                                    out.push(c);
                                }
                            }
                            out
                        } else {
                            super::listing::quote_filename(v)
                        }
                    };
                    let data = match v {
                        Data::Scalar(v) => Data::Scalar(quote(&v)),
                        _ => Data::Array(v.fields().iter().map(|v| quote(v)).collect()),
                    };
                    self.assign(text(p)?, data, false, fds)?;
                }
                Ok(0)
            }
            _ => unreachable!(),
        }
    }
    fn completion_tags(&mut self, name: &str, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        if name == "comptry" {
            let level = self.utilities().last;
            let Some(tags) = self.utilities().tags.get(&level) else {
                return Err(Fault::error("no tags registered"));
            };
            let all = tags.offered.clone();
            let mut set = vec![];
            let matching = args.first().is_some_and(|s| s == b"-m");
            for tag in &args[usize::from(matching)..] {
                if !matching {
                    if all.contains(tag) && !set.contains(tag) {
                        set.push(tag.clone());
                    }
                    continue;
                }
                for spec in tag.split(u8::is_ascii_whitespace).filter(|s| !s.is_empty()) {
                    let (pat, label) = spec
                        .iter()
                        .position(|&b| b == b':')
                        .map_or((spec, &[][..]), |i| (&spec[..i], &spec[i..]));
                    let pattern = self.compile_pattern(pat)?;
                    for t in &all {
                        if pattern.matches(t) && !set.contains(t) {
                            set.push([t.as_slice(), label].concat());
                        }
                    }
                }
            }
            if !set.is_empty() {
                self.utilities()
                    .tags
                    .get_mut(&level)
                    .unwrap()
                    .sets
                    .push_back(set);
            }
            return Ok(0);
        }
        let (option, rest) = args
            .split_first()
            .ok_or_else(|| Fault::error("tag operation required"))?;
        let level = self
            .calls
            .saturating_sub(usize::from(option.ends_with(b"-")));
        let op = option.get(1).copied().unwrap_or(0);
        if op == b'i' {
            let (ctx, tags) = rest
                .split_first()
                .ok_or_else(|| Fault::error("context required"))?;
            self.utilities().last = level;
            self.utilities().tags.insert(
                level,
                Tags {
                    context: ctx.clone(),
                    offered: tags.into(),
                    ..Default::default()
                },
            );
            return Ok(0);
        }
        let t = self
            .utilities()
            .tags
            .get_mut(&level)
            .ok_or_else(|| Fault::error("no tags registered"))?;
        match (op, rest) {
            (b'N', []) => {
                if t.started {
                    t.sets.pop_front();
                }
                t.started = true;
                t.index = 0;
                t.label.clear();
                Ok(i32::from(t.sets.is_empty()))
            }
            (b'T', []) => Ok(i32::from(t.sets.is_empty())),
            (b'C', [var]) => {
                let val = t.context.clone();
                self.assign(text(var)?, Data::Scalar(val), false, fds)?;
                Ok(0)
            }
            (b'S', [var]) => {
                let Some(set) = t.sets.front().cloned() else {
                    return Ok(1);
                };
                self.assign(text(var)?, Data::Array(set), false, fds)?;
                Ok(0)
            }
            (b'R', [tag]) => Ok(i32::from(!t.sets.front().is_some_and(|s| {
                s.iter()
                    .any(|x| x.split(|&b| b == b':').next() == Some(tag))
            }))),
            (b'A', [tag, var, extra @ ..]) if extra.len() <= 1 => {
                if &t.label != tag {
                    t.label = tag.clone();
                    t.index = 0;
                }
                let Some(set) = t.sets.front() else {
                    return Ok(1);
                };
                let Some((index, s)) = set
                    .iter()
                    .enumerate()
                    .skip(t.index)
                    .find(|(_, s)| s.split(|&b| b == b':').next() == Some(tag))
                else {
                    t.label.clear();
                    return Ok(1);
                };
                t.index = index + 1;
                let label = s.get(tag.len() + 1..).unwrap_or(tag);
                let val = if label.starts_with(b"-") {
                    [tag.as_slice(), label].concat()
                } else {
                    label.into()
                };
                let spec = s.clone();
                self.assign(text(var)?, Data::Scalar(val), false, fds)?;
                if let Some(p) = extra.first() {
                    self.assign(text(p)?, Data::Scalar(spec), false, fds)?;
                }
                Ok(0)
            }
            _ => Err(Fault::error("invalid comptags arguments")),
        }
    }
    fn describe(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        match args {
            [op, csl, opts, matches, display] if op == b"-g" => {
                let Some(group) = self.utilities().descriptions.pop_front() else {
                    return Ok(1);
                };
                for (name, data) in [
                    (csl, Data::default()),
                    (opts, Data::Array(group.options)),
                    (matches, Data::Array(group.values)),
                    (display, Data::Array(group.display)),
                ] {
                    self.assign(text(name)?, data, false, fds)?;
                }
                Ok(0)
            }
            [op, hide, width, rest @ ..] if op == b"-i" || op == b"-I" => {
                let (sep, base, rest) = if op == b"-I" {
                    let [sep, opt, rest @ ..] = rest else {
                        return Err(Fault::error("description options required"));
                    };
                    (
                        sep.as_slice(),
                        self.get(text(opt)?).unwrap_or_default().fields(),
                        rest,
                    )
                } else {
                    (&[][..], vec![], rest)
                };
                let rest = if rest.first().is_some_and(|a| a == b"-g") {
                    &rest[1..]
                } else {
                    rest
                };
                let mut groups = VecDeque::new();
                let screen_width: usize = self.setting("COLUMNS", "80").parse().unwrap_or(80);
                for group in rest.split(|v| v == b"--").filter(|v| !v.is_empty()) {
                    let rows = self
                        .get(text(&group[0])?)
                        .ok_or_else(|| Fault::error("unknown description array"))?
                        .fields();
                    let mut opts = &group[1..];
                    let replacements = if let Some((a, tail)) = opts.split_first()
                        && !a.starts_with(b"-")
                    {
                        opts = tail;
                        self.get(text(a)?).unwrap_or_default().fields()
                    } else {
                        vec![]
                    };
                    let mut plain = Description {
                        options: [base.as_slice(), opts].concat(),
                        ..Default::default()
                    };
                    let mut described = plain.clone();
                    described.options.push(b"-l".into());
                    let rows: Vec<_> = rows.iter().map(|s| described_word(s)).collect();
                    let display_key =
                        |key: &[u8]| key.strip_prefix(hide.as_slice()).unwrap_or(key).to_vec();
                    let columns = |key: &[u8]| {
                        unicode_width::UnicodeWidthStr::width(String::from_utf8_lossy(key).as_ref())
                    };
                    let max = rows
                        .iter()
                        .filter(|(_, desc)| !desc.is_empty())
                        .map(|(k, _)| columns(&display_key(k)))
                        .max()
                        .unwrap_or(0);
                    let width = text(width)?.parse().ok().filter(|&n| n > 0).unwrap_or(max);
                    for (i, (key, desc)) in rows.into_iter().enumerate() {
                        let mut display = display_key(&key);
                        let value = replacements.get(i).cloned().unwrap_or(key);
                        if desc.is_empty() || sep.is_empty() {
                            plain.display.push(display);
                            plain.values.push(value);
                        } else {
                            let padding = max.min(width).saturating_sub(columns(&display)) + 2;
                            display.extend(std::iter::repeat_n(b' ', padding));
                            display.extend_from_slice(sep);
                            let mut available =
                                screen_width.saturating_sub(columns(&display) + columns(sep) + 1);
                            for c in unescape_spec(text(desc)?).chars() {
                                let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                                if w > available {
                                    break;
                                }
                                available -= w;
                                display.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
                            }
                            described.display.push(display);
                            described.values.push(value);
                        }
                    }
                    groups.extend(
                        [described, plain]
                            .into_iter()
                            .filter(|g| !g.values.is_empty()),
                    );
                }
                self.utilities().descriptions = groups;
                Ok(0)
            }
            _ => Err(Fault::error("invalid compdescribe arguments")),
        }
    }
    fn completion_specs(&mut self, name: &str, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let values = name == "compvalues";
        let (op, rest) = args
            .split_first()
            .ok_or_else(|| Fault::error("operation required"))?;
        if op == b"-i" {
            let mut spec = Specs {
                arg_separator: b"=".into(),
                ..Default::default()
            };
            let mut a = rest;
            let mut scan_words = false;
            let mut stacking = false;
            let mut nonarg = None;
            let mut terminators = 0;
            if !values {
                a = a.get(1..).ok_or_else(|| Fault::error("missing format"))?;
            }
            while let Some((key, tail)) = a.split_first() {
                match key.as_slice() {
                    b"-s" if values => {
                        let (sep, next) = tail
                            .split_first()
                            .ok_or_else(|| Fault::error("missing separator"))?;
                        spec.separator = sep.clone();
                        a = next;
                    }
                    b"-S" if values => {
                        let (sep, next) = tail
                            .split_first()
                            .ok_or_else(|| Fault::error("missing separator"))?;
                        spec.arg_separator = sep.clone();
                        a = next;
                    }
                    b"-M" | b"-A" if !values => {
                        let (val, next) = tail
                            .split_first()
                            .ok_or_else(|| Fault::error("missing argument"))?;
                        if key == b"-M" {
                            spec.matcher = val.clone();
                        } else {
                            nonarg = Some(self.compile_pattern(val)?);
                        }
                        a = next;
                    }
                    v if !values && v.starts_with(b"-A") && v.len() > 2 => {
                        nonarg = Some(self.compile_pattern(&v[2..])?);
                        a = tail;
                    }
                    v if !values && v.starts_with(b"-M") && v.len() > 2 => {
                        spec.matcher = v[2..].into();
                        a = tail;
                    }
                    b"-s" if !values => {
                        stacking = true;
                        a = tail;
                    }
                    b"-S" if !values => {
                        terminators += 1;
                        a = tail;
                    }
                    b"-w" if values => {
                        scan_words = true;
                        a = tail;
                    }
                    b"-s" | b"-S" | b"-w" | b"-W" | b"-C" | b"-R" | b"-n" => a = tail,
                    _ => break,
                }
            }
            if values {
                let (descr, tail) = a
                    .split_first()
                    .ok_or_else(|| Fault::error("missing description"))?;
                spec.description = descr.clone();
                self.value_rules(&mut spec, tail, scan_words, fds)?;
                self.utilities().values = Some(spec);
                return Ok(0);
            }
            let words = self.get("words").unwrap_or_default().fields();
            let current = self.setting("CURRENT", "1").parse::<usize>().unwrap_or(1);
            let line = arguments::CommandLine {
                words: &words,
                current,
                prefix: &self.setting("PREFIX", ""),
                stacking,
                terminators,
                nonarg: nonarg.as_ref(),
            };
            if !arguments::resolve(a, line, &mut spec)? {
                return Ok(1);
            }
            self.utilities().arguments = Some(spec);
            return Ok(0);
        }
        let mut spec = (if values {
            &self.utilities().values
        } else {
            &self.utilities().arguments
        })
        .clone()
        .ok_or_else(|| Fault::error("no parsed state"))?;
        let (op, rest) = if let (b"-L", [name, outputs @ ..]) = (op.as_slice(), rest) {
            let Some(action) = spec.option_actions.remove(name) else {
                return Ok(1);
            };
            spec.actions = vec![action];
            spec.range = None;
            spec.ignored = 0;
            (b"-D".as_slice(), outputs)
        } else {
            (op.as_slice(), rest)
        };
        match (op, rest) {
            (b"-O" | b"-V", names) if names.len() == if values { 3 } else { 4 } => {
                let any = spec.buckets.iter().any(|v| !v.is_empty());
                for (n, v) in names.iter().zip(spec.buckets) {
                    self.assign(text(n)?, Data::Array(v), false, fds)?;
                }
                Ok(i32::from(!any))
            }
            (b"-s", [p]) if !values => {
                let Some(single) = spec.single else {
                    return Ok(1);
                };
                self.assign(text(p)?, Data::Scalar(single.as_bytes().into()), false, fds)?;
                Ok(0)
            }
            (b"-s" | b"-S" | b"-M" | b"-d", [p]) => {
                if op == b"-s" && spec.separator.is_empty() {
                    return Ok(1);
                }
                let v = match op {
                    b"-s" => spec.separator,
                    b"-S" => spec.arg_separator,
                    b"-M" => spec.matcher,
                    _ => spec.description,
                };
                self.assign(text(p)?, Data::Scalar(v), false, fds)?;
                Ok(0)
            }
            (b"-D", [d, a]) if values && !spec.actions.is_empty() => {
                let (descr, action, _) = &spec.actions[0];
                self.assign(text(d)?, Data::Scalar(descr.as_bytes().into()), false, fds)?;
                self.assign(text(a)?, Data::Scalar(action.as_bytes().into()), false, fds)?;
                Ok(0)
            }
            (b"-C", [p]) if values && !spec.actions.is_empty() => {
                self.assign(
                    text(p)?,
                    Data::Scalar(spec.actions[0].2.as_bytes().into()),
                    false,
                    fds,
                )?;
                Ok(0)
            }
            (b"-v", [p]) if values => {
                self.store_param(
                    text(p)?,
                    Parameter {
                        data: Data::association(spec.value_args),
                        ..self.current(text(p)?)
                    },
                    fds,
                )?;
                Ok(0)
            }
            (b"-D", [d, a, c]) if !values && !spec.actions.is_empty() => {
                if let Some(range) = spec.range {
                    let words = self.get("words").unwrap_or_default().fields();
                    if let Some(slice) = words.get(range.clone()) {
                        let current = self
                            .setting("CURRENT", "1")
                            .parse::<usize>()
                            .unwrap_or(1)
                            .saturating_sub(range.start);
                        self.assign(
                            "CURRENT",
                            Data::Scalar(current.to_string().into_bytes()),
                            false,
                            fds,
                        )?;
                        self.assign("words", Data::Array(slice.into()), false, fds)?;
                    }
                }
                if spec.ignored > 0 {
                    let prefix = self.setting("PREFIX", "");
                    if let Some((ignored, remaining)) = prefix.split_at_checked(spec.ignored) {
                        let before = self.setting("IPREFIX", "") + ignored;
                        self.assign("IPREFIX", Data::Scalar(before.into_bytes()), false, fds)?;
                        self.assign(
                            "PREFIX",
                            Data::Scalar(remaining.as_bytes().into()),
                            false,
                            fds,
                        )?;
                    }
                }
                for (n, vals) in [
                    (
                        d,
                        spec.actions
                            .iter()
                            .map(|v| v.0.as_bytes().to_vec())
                            .collect(),
                    ),
                    (
                        a,
                        spec.actions
                            .iter()
                            .map(|v| v.1.as_bytes().to_vec())
                            .collect(),
                    ),
                    (
                        c,
                        spec.actions
                            .iter()
                            .map(|v| v.2.as_bytes().to_vec())
                            .collect(),
                    ),
                ] {
                    self.assign(text(n)?, Data::Array(vals), false, fds)?;
                }
                Ok(0)
            }
            (b"-a", []) => Ok(i32::from(!spec.has_positional)),
            (b"-W", [line, opts, mode @ ..]) if !values => {
                let nul = mode.first().is_some_and(|v| v == b"1");
                let options = spec
                    .option_values
                    .into_iter()
                    .map(|(name, values)| {
                        let mut result = vec![];
                        for (i, value) in values.iter().enumerate() {
                            if i > 0 {
                                result.push(if nul { 0 } else { b':' });
                            }
                            for &b in value {
                                if !nul && matches!(b, b':' | b'\\') {
                                    result.push(b'\\');
                                }
                                result.push(b);
                            }
                        }
                        (name, result)
                    })
                    .collect();
                self.assign(text(line)?, Data::Array(spec.line), false, fds)?;
                self.store_param(
                    text(opts)?,
                    Parameter {
                        data: Data::association(options),
                        ..self.current(text(opts)?)
                    },
                    fds,
                )?;
                Ok(0)
            }
            (b"-D" | b"-L", _) => Ok(1),
            (b"-n", [p]) => {
                self.assign(text(p)?, Data::Scalar(b"1".into()), false, fds)?;
                Ok(0)
            }
            _ => Err(Fault::error(format!(
                "{name}: unsupported operation {}",
                text(op)?
            ))),
        }
    }
    fn compfiles(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        match args {
            [op, p, prefix] if op == b"-r" => {
                let mut names = self.get(text(p)?).unwrap_or_default().fields();
                if let Some(i) = prefix.iter().position(|&b| b == b'/')
                    && names.iter().any(|n| n.starts_with(&prefix[..=i]))
                {
                    names.retain(|n| n.starts_with(&prefix[..=i]));
                }
                let ambiguous = names.windows(2).any(|p| {
                    p[0].split(|&b| b == b'/').next() != p[1].split(|&b| b == b'/').next()
                });
                self.assign(text(p)?, Data::Array(names), false, fds)?;
                Ok(ambiguous.into())
            }
            [
                op,
                p,
                _exact,
                skipped,
                _matcher,
                _sdirs,
                _parents,
                globs @ ..,
            ] if matches!(op.as_slice(), b"-p" | b"-P" | b"-p-" | b"-P-") => {
                let mut patterns = vec![];
                let bases = self.get(text(p)?).unwrap_or_default().fields();
                let dirs = [b"*(-/)".to_vec()];
                let globs = if op.starts_with(b"-P") {
                    &dirs[..]
                } else {
                    globs
                };
                for base in bases {
                    // The directory returned by the previous expansion is a
                    // literal pathname. Only the appended glob is a pattern.
                    let mut path = vec![];
                    for b in base {
                        if b"\\*?[]()|^~#<>".contains(&b) {
                            path.push(b'\\');
                        }
                        path.push(b);
                    }
                    for glob in globs {
                        patterns.push([path.as_slice(), skipped, glob].concat());
                    }
                }
                self.assign(text(p)?, Data::Array(patterns), false, fds)?;
                Ok(0)
            }
            _ => Err(Fault::error("unsupported compfiles operation")),
        }
    }
}
