// Stateful completion helpers follow Src/Zle/computil.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
use crate::*;
use std::collections::VecDeque;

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
#[derive(Default, Clone)]
struct Specs {
    buckets: [Vec<Vec<u8>>; 4],
    actions: Vec<(String, String, String)>,
    description: Vec<u8>,
    matcher: Vec<u8>,
    separator: Vec<u8>,
    arg_separator: Vec<u8>,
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
                for p in args.iter().skip_while(|v| v.as_slice() == b"-p") {
                    let v = self.get(text(p)?).unwrap_or_default();
                    let quote = |v: &[u8]| {
                        if v.is_empty() {
                            vec![]
                        } else {
                            expansion::quote_bytes(v)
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
                for spec in tag.split(u8::is_ascii_whitespace).filter(|s| !s.is_empty()) {
                    let (pat, label) = spec
                        .iter()
                        .position(|&b| b == b':')
                        .map_or((spec, &[][..]), |i| (&spec[..i], &spec[i..]));
                    let pattern = self.compile_pattern(pat)?;
                    for t in &all {
                        if (if matching {
                            pattern.matches(t)
                        } else {
                            t == pat
                        }) && !set.contains(t)
                        {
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
            [op, _hide, _width, rest @ ..] if op == b"-i" || op == b"-I" => {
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
                for group in rest.split(|v| v == b"--").filter(|v| !v.is_empty()) {
                    let mut d = Description::default();
                    let rows = self
                        .get(text(&group[0])?)
                        .ok_or_else(|| Fault::error("unknown description array"))?
                        .fields();
                    for row in rows {
                        let mut split = row.splitn(2, |&b| b == b':');
                        let key = split.next().unwrap();
                        d.values.push(key.into());
                        d.display.push(if let Some(desc) = split.next() {
                            [key, sep, desc].concat()
                        } else {
                            key.into()
                        });
                    }
                    let mut opts = &group[1..];
                    if let Some((a, tail)) = opts.split_first()
                        && !a.starts_with(b"-")
                    {
                        d.values = self.get(text(a)?).unwrap_or_default().fields();
                        opts = tail;
                    }
                    d.options = base.clone();
                    d.options.extend_from_slice(opts);
                    groups.push_back(d);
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
                        }
                        a = next;
                    }
                    b"-s" | b"-S" | b"-w" | b"-W" | b"-C" | b"-R" | b"-n" => a = tail,
                    _ => break,
                }
            }
            if values {
                let (descr, tail) = a
                    .split_first()
                    .ok_or_else(|| Fault::error("missing description"))?;
                a = tail;
                spec.description = descr.clone();
            }
            let words = self.get("words").unwrap_or_default().fields();
            let current = self.setting("CURRENT", "1").parse::<usize>().unwrap_or(1);
            let mut next_position = 1;
            for rule in a {
                let s = text(rule)?;
                if s == ":" || s.is_empty() {
                    continue;
                }
                let s = if s.starts_with('(') {
                    s.split_once(')').map_or(s, |(_, s)| s)
                } else {
                    s
                };
                let repeated = s.starts_with('*');
                let s = s.trim_start_matches('*');
                if values || s.starts_with(['-', '+']) {
                    let end = s.find(['[', ':']).unwrap_or(s.len());
                    let opt = &s[..end];
                    if opt.is_empty() {
                        continue;
                    }
                    let tail = &s[end..];
                    let descr = tail
                        .strip_prefix('[')
                        .and_then(|v| v.split_once(']'))
                        .map_or("", |(v, _)| v);
                    let bucket = if values {
                        if tail.contains("::") {
                            2
                        } else {
                            usize::from(tail.contains(':'))
                        }
                    } else if opt.ends_with("=-") {
                        3
                    } else if opt.ends_with('-') && opt.len() > 1 {
                        1
                    } else if opt.ends_with('+') {
                        2
                    } else {
                        0
                    };
                    let opt = opt
                        .trim_end_matches("=-")
                        .trim_end_matches(['+', '='])
                        .trim_end_matches('-');
                    if !values
                        && words[..words.len().min(current.saturating_sub(1))]
                            .iter()
                            .any(|v| v == opt.as_bytes())
                        && !rule.contains(&b'*')
                    {
                        continue;
                    }
                    let desc = if descr.is_empty() {
                        opt.into()
                    } else {
                        format!("{opt}:{descr}")
                    };
                    spec.buckets[bucket].push(desc.into_bytes());
                } else {
                    let mut fields = s.splitn(3, ':');
                    let pos = fields.next().unwrap_or("");
                    let position = if pos.is_empty() {
                        next_position
                    } else if let Ok(n) = pos.parse() {
                        n
                    } else {
                        continue;
                    };
                    next_position = usize::saturating_add(position, 1);
                    let requested = current.saturating_sub(1);
                    if position == requested || repeated && requested >= position {
                        spec.actions.push((
                            fields.next().unwrap_or("").into(),
                            fields.next().unwrap_or("").into(),
                            format!("argument-{}", current.saturating_sub(1)),
                        ));
                    }
                }
            }
            if values {
                self.utilities().values = Some(spec);
            } else {
                self.utilities().arguments = Some(spec);
            }
            return Ok(0);
        }
        let spec = (if values {
            &self.utilities().values
        } else {
            &self.utilities().arguments
        })
        .clone()
        .ok_or_else(|| Fault::error("no parsed state"))?;
        match (op.as_slice(), rest) {
            (b"-O" | b"-V", names) if names.len() == if values { 3 } else { 4 } => {
                let any = spec.buckets.iter().any(|v| !v.is_empty());
                for (n, v) in names.iter().zip(spec.buckets) {
                    self.assign(text(n)?, Data::Array(v), false, fds)?;
                }
                Ok(i32::from(!any))
            }
            (b"-s" | b"-S" | b"-M" | b"-d", [p]) => {
                if op == b"-s" && !values {
                    return Ok(1);
                }
                let v = match op.as_slice() {
                    b"-s" => spec.separator,
                    b"-S" => spec.arg_separator,
                    b"-M" => spec.matcher,
                    _ => spec.description,
                };
                self.assign(text(p)?, Data::Scalar(v), false, fds)?;
                Ok(0)
            }
            (b"-D", [d, a, c]) if !values && !spec.actions.is_empty() => {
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
            (b"-a", []) => Ok(i32::from(!spec.actions.is_empty())),
            (b"-W", [line, opts, ..]) if !values => {
                let words = self.get("words").unwrap_or_default().fields();
                let mut options = BTreeMap::new();
                let mut args = vec![];
                for w in words.into_iter().skip(1) {
                    if w.starts_with(b"-") {
                        options.insert(w, vec![]);
                    } else {
                        args.push(w);
                    }
                }
                self.assign(text(line)?, Data::Array(args), false, fds)?;
                self.store_param(
                    text(opts)?,
                    Parameter {
                        data: Data::Association(options),
                        ..self.current(text(opts)?)
                    },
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
                    for glob in globs {
                        patterns.push([base.as_slice(), skipped, glob].concat());
                    }
                }
                self.assign(text(p)?, Data::Array(patterns), false, fds)?;
                Ok(0)
            }
            _ => Err(Fault::error("unsupported compfiles operation")),
        }
    }
}
