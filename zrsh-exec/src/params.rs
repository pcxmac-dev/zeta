// Follows zsh Src/params.c (parameter tables, local levels and getindex).
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;
use std::ffi::OsString;

#[derive(Clone, Debug)]
pub(crate) enum Data {
    Scalar(Vec<u8>),
    Array(Vec<Vec<u8>>),
    Association(BTreeMap<Vec<u8>, Vec<u8>>),
}
impl Default for Data {
    fn default() -> Self {
        Self::Scalar(vec![])
    }
}
impl Data {
    pub fn fields(self) -> Vec<Vec<u8>> {
        match self {
            Self::Scalar(v) => vec![v],
            Self::Array(v) => v,
            Self::Association(v) => v.into_values().collect(),
        }
    }
    pub fn scalar(self) -> Vec<u8> {
        self.fields().join(&b' ')
    }
    pub fn length(&self) -> usize {
        match self {
            Self::Scalar(s) => characters(s).len(),
            Self::Array(a) => a.len(),
            Self::Association(h) => h.len(),
        }
    }
}

pub(crate) fn characters(s: &[u8]) -> Vec<Vec<u8>> {
    match std::str::from_utf8(s) {
        Ok(text) => text.chars().map(|c| c.to_string().into_bytes()).collect(),
        Err(_) => s.iter().map(|b| vec![*b]).collect(),
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) enum Numeric {
    #[default]
    None,
    Integer,
    Fixed(usize),
    Scientific(usize),
}

#[derive(Clone, Default)]
pub(crate) struct Parameter {
    pub data: Data,
    pub number: Numeric,
    pub exported: bool,
    pub readonly: bool,
    pub case: Option<bool>,
}

pub(crate) type Saved = (Option<Parameter>, Option<OsString>);

pub(crate) fn identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.as_bytes()[0].is_ascii_digit()
        && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}

impl Shell<'_> {
    pub(crate) fn get(&mut self, name: &str) -> Option<Data> {
        let scalar = match name {
            "?" | "status" => self.last.to_string(),
            "#" | "ARGC" => self.positional.len().to_string(),
            "@" | "*" | "argv" => return Some(Data::Array(self.positional.clone())),
            "0" => return Some(Data::Scalar(self.argzero.clone())),
            "$" => std::process::id().to_string(),
            "!" => "0".into(),
            "-" => "569X".into(),
            "_" => return Some(Data::Scalar(self.previous_arg.clone())),
            "pipestatus" => {
                return Some(Data::Array(
                    self.pipeline
                        .iter()
                        .map(|n| n.to_string().into_bytes())
                        .collect(),
                ));
            }
            "LINENO" => self.line.to_string(),
            "SECONDS" => self
                .seconds_offset
                .wrapping_add(self.seconds.elapsed().as_secs() as i64)
                .to_string(),
            "RANDOM" => {
                self.random = self.random.wrapping_mul(1103515245).wrapping_add(12345);
                ((self.random >> 16) & 32767).to_string()
            }
            "PWD" => return Some(Data::Scalar(self.cwd.as_os_str().as_encoded_bytes().into())),
            "OLDPWD" if self.old_cwd.is_some() => {
                return Some(Data::Scalar(
                    self.old_cwd.as_ref()?.as_os_str().as_encoded_bytes().into(),
                ));
            }
            _ if name.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty() => {
                return self
                    .positional
                    .get(name.parse::<usize>().ok()?.checked_sub(1)?)
                    .cloned()
                    .map(Data::Scalar);
            }
            _ => {
                return self
                    .variables
                    .get(name)
                    .map(|p| p.data.clone())
                    .or_else(|| {
                        self.environment
                            .get(name)
                            .map(|s| Data::Scalar(s.as_encoded_bytes().into()))
                    });
            }
        };
        Some(Data::Scalar(scalar.into_bytes()))
    }

    pub fn snapshot(&self, name: &str) -> Saved {
        (
            self.variables.get(name).cloned(),
            self.environment.get(name).map(OsString::from),
        )
    }
    pub fn restore(&mut self, saved: HashMap<String, Saved>) {
        for (name, (parameter, env)) in saved {
            if let Some(v) = env {
                self.environment.set(&name, &v);
            } else {
                self.environment.remove(&name);
            }
            if let Some(v) = parameter {
                self.variables.insert(name, v);
            } else {
                self.variables.remove(&name);
            }
        }
    }

    pub fn store_param(&mut self, name: &str, param: Parameter) -> Result<()> {
        if param.exported && matches!(param.data, Data::Scalar(_)) {
            let bytes = param.data.clone().scalar();
            if bytes.contains(&0) {
                return Err(Fault::error("NUL in exported parameter"));
            }
            self.environment.set(name, word::native(&bytes)?);
        } else {
            self.environment.remove(name);
        }
        self.variables.insert(name.to_owned(), param);
        Ok(())
    }
    pub fn current(&self, name: &str) -> Parameter {
        self.variables.get(name).cloned().unwrap_or_else(|| {
            let env = self.environment.get(name);
            Parameter {
                data: Data::Scalar(env.map_or_else(Vec::new, |s| s.as_encoded_bytes().to_vec())),
                exported: env.is_some(),
                ..Default::default()
            }
        })
    }

    pub fn assign(
        &mut self,
        target: &str,
        mut data: Data,
        append: bool,
        fds: &Descriptors,
    ) -> Result<()> {
        let (name, index) = if let Some((name, sub)) = target.split_once('[') {
            (
                name,
                Some(
                    sub.strip_suffix(']')
                        .ok_or_else(|| Fault::error("invalid subscript"))?,
                ),
            )
        } else {
            (target, None)
        };
        if !identifier(name) {
            return Err(Fault::error(format!("not an identifier: {target}")));
        }
        let mut param = self.current(name);
        if param.readonly || matches!(name, "LINENO" | "status" | "ARGC") {
            return Err(Fault::error(format!("read-only variable: {name}")));
        }
        if let Some(index) = index {
            match &mut param.data {
                Data::Association(map) => {
                    if matches!(index, "*" | "@") {
                        return Err(Fault::error(format!(
                            "{name}: attempt to set slice of associative array"
                        )));
                    }
                    let key = self.scalar(index, fds)?;
                    let value = map.entry(key).or_default();
                    if !append {
                        value.clear();
                    }
                    value.extend(data.scalar());
                }
                current => {
                    let scalar = matches!(current, Data::Scalar(_)) && self.get(name).is_some();
                    let mut values = if scalar {
                        characters(&current.clone().scalar())
                    } else if matches!(current, Data::Array(_)) {
                        current.clone().fields()
                    } else {
                        vec![]
                    };
                    let (start, end) = self.indices(index, values.len())?;
                    if !(0..=1_000_000).contains(&start) || end < start {
                        return Err(Fault::error(format!(
                            "{name}: assignment to invalid subscript range"
                        )));
                    }
                    let start = start as usize;
                    if start >= values.len() {
                        values.resize(start + 1, vec![]);
                    }
                    let stop = (end as usize).saturating_add(1).min(values.len());
                    let mut replacement = data.fields();
                    if append && let Some(first) = replacement.first_mut() {
                        first.splice(0..0, values[start..stop].concat());
                    }
                    values.splice(start..stop, replacement);
                    *current = if scalar {
                        Data::Scalar(values.concat())
                    } else {
                        Data::Array(values)
                    };
                }
            }
        } else {
            if let Data::Association(old) = &param.data {
                let pairs = data.fields();
                if !pairs.len().is_multiple_of(2) {
                    return Err(Fault::error(
                        "bad set of key/value pairs for associative array",
                    ));
                }
                let mut map = if append { old.clone() } else { BTreeMap::new() };
                for pair in pairs.as_chunks::<2>().0 {
                    map.insert(pair[0].clone(), pair[1].clone());
                }
                data = Data::Association(map);
            } else if matches!(param.number, Numeric::None) && append {
                data = match (&param.data, data) {
                    (Data::Scalar(old), Data::Scalar(new)) => {
                        Data::Scalar([old.as_slice(), &new].concat())
                    }
                    (old, new) => Data::Array([old.clone().fields(), new.fields()].concat()),
                };
            }
            if !matches!(param.number, Numeric::None) {
                let bytes = data.scalar();
                let mut n = self.math(&String::from_utf8_lossy(&bytes))?;
                if append {
                    n = n.binary(
                        "+",
                        self.math(&String::from_utf8_lossy(&param.data.scalar()))?,
                    )?;
                }
                let value = match param.number {
                    Numeric::Integer => n.integer().to_string(),
                    Numeric::Fixed(p) => format!("{:.*}", p, n.float()),
                    Numeric::Scientific(p) => {
                        let s = format!("{:.*e}", p.saturating_sub(1), n.float());
                        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
                        format!("{mantissa}e{:+03}", exp.parse::<i32>().unwrap_or(0))
                    }
                    Numeric::None => unreachable!(),
                };
                data = Data::Scalar(value.into_bytes());
            }
            if let Some(upper) = param.case
                && let Data::Scalar(v) = &mut data
            {
                let s = String::from_utf8_lossy(v);
                *v = if upper {
                    s.to_uppercase()
                } else {
                    s.to_lowercase()
                }
                .into_bytes();
            }
            match name {
                "SECONDS" => {
                    self.seconds_offset = self
                        .math(&String::from_utf8_lossy(&data.scalar()))?
                        .integer();
                    self.seconds = std::time::Instant::now();
                    return Ok(());
                }
                "RANDOM" => {
                    self.random = self
                        .math(&String::from_utf8_lossy(&data.scalar()))?
                        .integer() as u32;
                    return Ok(());
                }
                "argv" => {
                    self.positional = data.fields();
                    return Ok(());
                }
                "OLDPWD" => {
                    self.old_cwd = Some(PathBuf::from(word::native(&data.clone().scalar())?))
                }
                _ => {}
            }
            param.data = data;
        }
        self.store_param(name, param)
    }

    fn indices(&mut self, sub: &str, len: usize) -> Result<(i64, i64)> {
        let (first, last) = sub
            .split_once(',')
            .map_or((sub, None), |(a, b)| (a, Some(b)));
        if first.trim().is_empty() || last.is_some_and(|s| s.trim().is_empty()) {
            return Err(Fault::error("invalid subscript"));
        }
        let index = |n: i64| {
            if n < 0 {
                (len as i64).saturating_add(n)
            } else {
                n - 1
            }
        };
        let start = index(self.math(first)?.integer());
        let end = if let Some(s) = last {
            index(self.math(s)?.integer())
        } else {
            start
        };
        Ok((start, end))
    }
    pub fn subscript(&mut self, data: Data, sub: &str, fds: &Descriptors) -> Result<Option<Data>> {
        if matches!(sub, "@" | "*") {
            return Ok(Some(data));
        }
        let (flag, sub) = if let Some(flags) = sub.strip_prefix('(') {
            let (flag, sub) = flags
                .split_once(')')
                .ok_or_else(|| Fault::error("invalid subscript flags"))?;
            if !matches!(flag, "r" | "i" | "R" | "I") {
                return Err(Fault::error("invalid subscript flags"));
            }
            (flag, sub)
        } else {
            ("", sub)
        };
        if !flag.is_empty()
            && let Some((left, right)) = sub.split_once(",(")
        {
            let backwards = if flag == "R" { "I" } else { "i" };
            let start = self
                .subscript(data.clone(), &format!("({backwards}){left}"), fds)?
                .unwrap_or_default()
                .scalar();
            let (endflag, pat) = right
                .split_once(')')
                .ok_or_else(|| Fault::error("invalid subscript"))?;
            let end = self
                .subscript(
                    data.clone(),
                    &format!("({}){pat}", if endflag == "R" { "I" } else { "i" }),
                    fds,
                )?
                .unwrap_or_default()
                .scalar();
            return self.subscript(
                data,
                &format!(
                    "{},{}",
                    String::from_utf8_lossy(&start),
                    String::from_utf8_lossy(&end)
                ),
                fds,
            );
        }
        let key = self.scalar(sub, fds)?;
        if let Data::Association(map) = data {
            if flag.is_empty() {
                return Ok(map.get(&key).cloned().map(Data::Scalar));
            }
            let mut found = vec![];
            for (k, v) in map {
                let field = if flag.eq_ignore_ascii_case("i") { k } else { v };
                if crate::expansion::matches(&key, &field) {
                    found.push(field);
                    if matches!(flag, "i" | "r") {
                        break;
                    }
                }
            }
            return Ok((!found.is_empty()).then_some(Data::Array(found)));
        }
        let scalar = matches!(&data, Data::Scalar(_));
        let mut fields = if scalar {
            characters(&data.scalar())
        } else {
            data.fields()
        };
        if !flag.is_empty() {
            let test = |i: usize| {
                if scalar {
                    let mut pattern = key.clone();
                    pattern.push(b'*');
                    crate::expansion::matches(&pattern, &fields[i..].concat())
                } else {
                    crate::expansion::matches(&key, &fields[i])
                }
            };
            let range = 0..fields.len();
            let found = if matches!(flag, "I" | "R") {
                range.rev().find(|&i| test(i))
            } else {
                range.into_iter().find(|&i| test(i))
            };
            return Ok(if flag.eq_ignore_ascii_case("i") {
                Some(Data::Scalar(
                    found
                        .map_or(if flag == "I" { 0 } else { fields.len() + 1 }, |i| i + 1)
                        .to_string()
                        .into_bytes(),
                ))
            } else {
                found.map(|i| Data::Scalar(fields[i].clone()))
            });
        }
        let (first, last) = self.indices(&String::from_utf8_lossy(&key), fields.len())?;
        if !sub.contains(',') {
            return Ok(usize::try_from(first)
                .ok()
                .and_then(|i| fields.get_mut(i))
                .map(std::mem::take)
                .map(Data::Scalar));
        }
        let slice = fields
            .get(
                first.max(0) as usize
                    ..last.saturating_add(1).clamp(0, fields.len() as i64) as usize,
            )
            .unwrap_or_default()
            .to_vec();
        Ok(Some(if scalar {
            Data::Scalar(slice.concat())
        } else {
            Data::Array(slice)
        }))
    }
}
