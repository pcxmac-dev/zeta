// Styles and option descriptions follow Src/Modules/zutil.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
use super::*;
mod format;
mod regex;

#[derive(Clone)]
pub(super) struct Style {
    context: String,
    name: String,
    weight: (usize, usize),
    values: Vec<Vec<u8>>,
    eval: bool,
}

fn quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || "_-/:.".contains(c))
    {
        s.into()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
fn text(v: &[u8]) -> Result<&str> {
    std::str::from_utf8(v).map_err(|_| Fault::error("invalid UTF-8 name"))
}

impl Shell<'_> {
    pub(super) fn zstyle(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let (mode, args) = match args.split_first() {
            Some((m, tail)) if m.starts_with(b"-") => (text(m)?, tail),
            _ => ("", args),
        };
        if mode == "-d" {
            self.styles.retain(|s| {
                args.first().is_some_and(|a| a != s.context.as_bytes())
                    || args.len() > 1 && !args[1..].iter().any(|a| a == s.name.as_bytes())
            });
            return Ok(0);
        }
        if mode == "-g" {
            let Some((p, filter)) = args.split_first() else {
                return Err(Fault::error("parameter required"));
            };
            let mut values = vec![];
            for s in &self.styles {
                match filter {
                    [] => values.push(s.context.as_bytes().to_vec()),
                    [ctx] if ctx == s.context.as_bytes() => values.push(s.name.as_bytes().to_vec()),
                    [ctx, n] if ctx == s.context.as_bytes() && n == s.name.as_bytes() => {
                        values.extend(s.values.clone())
                    }
                    _ => {}
                }
            }
            if filter.len() < 2 {
                values.sort();
                values.dedup();
            }
            self.assign(text(p)?, Data::Array(values), false, fds)?;
            return Ok(0);
        }
        if mode == "-L" || args.is_empty() && mode.is_empty() {
            let mut previous = "";
            let mut out = platform::file(fds, 1)?;
            for s in &self.styles {
                if args.first().is_some_and(|c| c != s.context.as_bytes())
                    || args.get(1).is_some_and(|n| n != s.name.as_bytes())
                {
                    continue;
                }
                if mode == "-L" {
                    write!(
                        out,
                        "zstyle {}{} {}",
                        if s.eval { "-e " } else { "" },
                        quote(&s.context),
                        quote(&s.name)
                    )?;
                } else {
                    if s.name != previous {
                        writeln!(out, "{}", s.name)?;
                        previous = &s.name;
                    }
                    write!(
                        out,
                        "{}{}",
                        if s.eval { "(eval)  " } else { "        " },
                        s.context
                    )?;
                }
                for v in &s.values {
                    write!(out, " {}", quote(&String::from_utf8_lossy(v)))?;
                }
                writeln!(out)?;
            }
            return Ok(0);
        }
        let [ctx, name, values @ ..] = args else {
            return Err(Fault::error("context and style required"));
        };
        let ctx = text(ctx)?;
        let name = text(name)?;
        if matches!(mode, "" | "-e" | "--") {
            self.compile_pattern(ctx.as_bytes())?;
            let weight = (
                ctx.split(':').count(),
                ctx.split(':')
                    .map(|part| {
                        if part == "*" {
                            0
                        } else if part.contains(['*', '?', '[', '(', '|', '<']) {
                            1
                        } else {
                            2
                        }
                    })
                    .sum(),
            );
            let style = Style {
                context: ctx.into(),
                name: name.into(),
                weight,
                eval: mode == "-e",
                values: values.to_vec(),
            };
            if let Some(s) = self
                .styles
                .iter_mut()
                .find(|s| s.name == name && s.context == ctx)
            {
                *s = style;
            } else {
                self.styles.push(style);
            }
            self.styles
                .sort_by(|a, b| a.name.cmp(&b.name).then(b.weight.cmp(&a.weight)));
            return Ok(0);
        }
        let mut found = None;
        for s in &self.styles {
            if s.name == name
                && self
                    .compile_pattern(s.context.as_bytes())?
                    .matches(ctx.as_bytes())
            {
                found = Some(s.clone());
                break;
            }
        }
        let exists = found.is_some();
        let val = if let Some(s) = found {
            if s.eval {
                let saved = self.snapshot("reply");
                self.variables.remove("reply");
                let result = self.evaluate(&s.values.join(&b' '), "(zstyle)", fds, None);
                let reply = self.get("reply").map(Data::fields).unwrap_or_default();
                self.restore(HashMap::from([("reply".into(), saved)]));
                result?;
                reply
            } else {
                s.values
            }
        } else {
            vec![]
        };
        let truth = val.len() == 1 && matches!(val[0].as_slice(), b"yes" | b"true" | b"on" | b"1");
        let matches = if values.is_empty() {
            truth
        } else {
            values.iter().any(|v| val.contains(v))
        };
        match mode {
            "-t" | "-T" => Ok(if !exists {
                if mode == "-T" { 0 } else { 2 }
            } else {
                i32::from(!matches)
            }),
            "-m" if values.len() == 1 => {
                let pat = self.compile_pattern(&values[0])?;
                Ok(i32::from(!val.iter().any(|v| pat.matches(v))))
            }
            "-b" | "-s" | "-a" if !values.is_empty() => {
                let data = match mode {
                    "-b" => Data::Scalar(if truth {
                        b"yes".to_vec()
                    } else {
                        b"no".to_vec()
                    }),
                    "-a" => Data::Array(val),
                    _ => Data::Scalar(val.join(values.get(1).map_or(&b" "[..], Vec::as_slice))),
                };
                self.assign(text(&values[0])?, data, false, fds)?;
                Ok(i32::from(!exists))
            }
            _ => Err(Fault::error("invalid zstyle arguments")),
        }
    }

    pub(super) fn zparseopts(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut array = None;
        let mut assoc = None;
        let mut source = None;
        let mut flags = String::new();
        while let Some((a, tail)) = args.split_first() {
            if !a.starts_with(b"-") {
                break;
            }
            args = tail;
            match a.as_slice() {
                b"-" | b"--" => break,
                b"-A" | b"-a" | b"-v" => {
                    let (p, rest) = args
                        .split_first()
                        .ok_or_else(|| Fault::error("missing parameter name"))?;
                    let target = Some(text(p)?);
                    match a.as_slice() {
                        b"-A" => assoc = target,
                        b"-a" => array = target,
                        _ => source = target,
                    }
                    args = rest;
                }
                _ if a.starts_with(b"-") && a[1..].iter().all(|b| b"DFEK".contains(b)) => {
                    flags.push_str(text(&a[1..])?)
                }
                _ => return Err(Fault::error("invalid zparseopts option")),
            }
        }
        self.parse_option_specs(
            args.iter().map(Vec::as_slice),
            array,
            assoc,
            source,
            &flags,
            fds,
        )
    }
    fn parse_option_specs<'v>(
        &mut self,
        specs: impl Iterator<Item = &'v [u8]>,
        array: Option<&str>,
        assoc: Option<&str>,
        source: Option<&str>,
        flags: &str,
        fds: &Descriptors,
    ) -> Result<i32> {
        let mut table = BTreeMap::new();
        let mut arrays = BTreeMap::new();
        if let Some(p) = array {
            arrays.insert(p, vec![]);
        }
        for spec in specs {
            let s = text(spec)?;
            let (s, dest) = s.split_once('=').map_or((s, array), |(s, p)| (s, Some(p)));
            let (key, suffix) = s.split_at(s.find(['+', ':']).unwrap_or(s.len()));
            if !key.is_empty() && dest.is_none() && assoc.is_none() {
                return Err(Fault::error(format!("no default array defined: {key}")));
            }
            if let Some(p) = dest {
                arrays.insert(p, vec![]);
            }
            table.insert(key, (suffix, dest));
        }
        if table.is_empty() {
            return Err(Fault::error("missing option descriptions"));
        }
        let argv = if let Some(p) = source {
            match self.get(p) {
                Some(Data::Array(v)) => v,
                _ => return Err(Fault::error(format!("no such array: {p}"))),
            }
        } else {
            self.positional.clone()
        };
        let mut kept = vec![];
        let mut parsed = vec![];
        let mut i = 0;
        while i < argv.len() {
            let start = i;
            let word = text(&argv[i])?;
            i += 1;
            if matches!(word, "-" | "--") {
                if flags.contains('E') {
                    kept.push(argv[start].clone());
                }
                kept.extend_from_slice(&argv[i..]);
                break;
            }
            let mut opt = word.strip_prefix('-').unwrap_or("");
            let mut group = vec![];
            let mut valid = !opt.is_empty();
            while !opt.is_empty() {
                let head = &opt[..opt.chars().next().unwrap().len_utf8()];
                let key = if table.contains_key(opt) { opt } else { head };
                let Some(&(suffix, dest)) = table.get(key) else {
                    if flags.contains('F') {
                        return Err(Fault::error(format!("bad option: -{key}")));
                    }
                    valid = false;
                    break;
                };
                opt = &opt[key.len()..];
                let mut value = None;
                if suffix.contains(':') {
                    if !opt.is_empty() {
                        value = Some(opt.as_bytes().to_vec());
                        opt = "";
                    } else if !suffix.contains("::")
                        || argv.get(i).is_some_and(|v| !v.starts_with(b"-"))
                    {
                        value = Some(
                            argv.get(i)
                                .ok_or_else(|| {
                                    Fault::error(format!("missing argument for -{key}"))
                                })?
                                .clone(),
                        );
                        i += 1;
                    }
                }
                group.push((format!("-{key}"), value, suffix, dest));
            }
            if valid {
                for item in group {
                    if !item.2.contains('+') {
                        parsed.retain(
                            |(k, _, _, _): &(String, Option<Vec<u8>>, &str, Option<&str>)| {
                                k != &item.0
                            },
                        );
                    }
                    parsed.push(item);
                }
            } else {
                kept.push(argv[start].clone());
                if !flags.contains('E') {
                    kept.extend_from_slice(&argv[start + 1..]);
                    break;
                }
                i = start + 1;
            }
        }
        let local_options = assoc == Some("options")
            && !self.scopes.is_empty()
            && self.current("options").live_options;
        let mut map = if !local_options
            && flags.contains('K')
            && let Some(Data::Association(m)) = assoc.and_then(|n| self.get(n))
        {
            m
        } else {
            BTreeMap::new()
        };
        for (k, v, suffix, dest) in parsed {
            let key = k.into_bytes();
            if let Some(p) = dest {
                let a = arrays.get_mut(p).unwrap();
                if let Some(v) = &v
                    && (suffix.ends_with('-') || suffix.contains("::"))
                {
                    a.push([key.as_slice(), v].concat());
                } else {
                    a.push(key.clone());
                    if let Some(v) = &v {
                        a.push(v.clone());
                    }
                }
            }
            map.insert(key, v.unwrap_or_default());
        }
        for (p, vals) in arrays {
            if !vals.is_empty() || !flags.contains('K') {
                self.assign(p, Data::Array(vals), false, fds)?;
            }
        }
        if let Some(p) = assoc {
            let parameter = if local_options {
                let saved = self.snapshot(p);
                self.scopes
                    .last_mut()
                    .unwrap()
                    .entry(p.into())
                    .or_insert(saved);
                Parameter::default()
            } else {
                self.current(p)
            };
            self.store_param(
                p,
                Parameter {
                    data: Data::Association(map),
                    ..parameter
                },
                fds,
            )?;
        }
        if flags.contains('D') {
            if let Some(p) = source {
                self.assign(p, Data::Array(kept), false, fds)?;
            } else {
                self.positional = kept;
            }
        }
        Ok(0)
    }
}
