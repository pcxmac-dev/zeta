// Follows zsh Src/params.c (parameter tables, local levels and getindex).
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;
use std::ffi::OsString;

/// A path-compressed binary trie. Each branch records the first distinct bit
/// of its two subtrees. Snapshot writes detach only branches leading to the key.
#[derive(Default, Clone)]
pub(super) struct Variables(Option<Arc<Node>>);

#[derive(Clone)]
enum Node {
    Leaf(Arc<String>, Arc<Parameter>),
    Branch {
        bit: usize,
        children: [Arc<Node>; 2],
    },
}

// A leading one distinguishes each byte from the zero end-of-key marker.
// Left-to-right traversal consequently preserves BTreeMap's string ordering.
fn direction(name: &str, bit: usize) -> usize {
    let Some(byte) = name.as_bytes().get(bit / 9) else {
        return 0;
    };
    match bit % 9 {
        0 => 1,
        offset => usize::from((byte >> (8 - offset)) & 1),
    }
}

impl Node {
    fn leaf(&self, name: &str) -> (&String, &Arc<Parameter>) {
        let mut node = self;
        loop {
            match node {
                Self::Leaf(key, value) => return (key, value),
                Self::Branch { bit, children } => node = &children[direction(name, *bit)],
            }
        }
    }

    fn value_mut<'a>(node: &'a mut Arc<Self>, name: &str) -> &'a mut Arc<Parameter> {
        match Arc::make_mut(node) {
            Self::Leaf(_, value) => value,
            Self::Branch { bit, children } => {
                Self::value_mut(&mut children[direction(name, *bit)], name)
            }
        }
    }

    fn split(node: &mut Arc<Self>, bit: usize, side: usize, leaf: Arc<Self>) {
        if let Self::Branch { bit: next, .. } = node.as_ref()
            && *next < bit
            && let Self::Branch {
                bit: next,
                children,
            } = Arc::make_mut(node)
        {
            let Self::Leaf(key, _) = leaf.as_ref() else {
                unreachable!()
            };
            let i = direction(key, *next);
            return Self::split(&mut children[i], bit, side, leaf);
        }
        let mut children = [leaf, node.clone()];
        if side == 1 {
            children.swap(0, 1);
        }
        *node = Arc::new(Self::Branch { bit, children });
    }

    fn remove_child(node: &mut Arc<Self>, name: &str) {
        let Self::Branch { bit, children } = Arc::make_mut(node) else {
            unreachable!()
        };
        let i = direction(name, *bit);
        if matches!(children[i].as_ref(), Self::Leaf(..)) {
            *node = children[1 - i].clone();
        } else {
            Self::remove_child(&mut children[i], name);
        }
    }
}

impl Variables {
    pub(super) fn get(&self, name: &str) -> Option<&Parameter> {
        let (key, value) = self.0.as_ref()?.leaf(name);
        (key == name).then_some(value)
    }
    pub(super) fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(k, _)| k)
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &Parameter)> {
        let mut stack: Vec<_> = self.0.as_deref().into_iter().collect();
        std::iter::from_fn(move || {
            loop {
                match stack.pop()? {
                    Node::Leaf(k, v) => return Some((k.as_ref(), v.as_ref())),
                    Node::Branch { children, .. } => {
                        stack.push(&children[1]);
                        stack.push(&children[0]);
                    }
                }
            }
        })
    }
    pub(super) fn insert(&mut self, name: String, value: Parameter) {
        self.put(name, value);
    }
    fn put(&mut self, name: String, value: Parameter) -> Option<Arc<Parameter>> {
        let value = Arc::new(value);
        let Some(root) = &mut self.0 else {
            self.0 = Some(Arc::new(Node::Leaf(Arc::new(name), value)));
            return None;
        };
        let (other, _) = root.leaf(&name);
        if *other == name {
            return Some(std::mem::replace(Node::value_mut(root, &name), value));
        }
        let prefix = other
            .bytes()
            .zip(name.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let mut bit = prefix * 9;
        if let (Some(a), Some(b)) = (other.as_bytes().get(prefix), name.as_bytes().get(prefix)) {
            bit += 1 + (a ^ b).leading_zeros() as usize;
        }
        let side = direction(&name, bit);
        Node::split(root, bit, side, Arc::new(Node::Leaf(Arc::new(name), value)));
        None
    }
    pub(super) fn replace(&mut self, name: String, value: Parameter) -> Option<Parameter> {
        self.put(name, value).map(Arc::unwrap_or_clone)
    }
    pub(super) fn remove(&mut self, name: &str) {
        if !self.contains_key(name) {
            return;
        }
        let root = self.0.as_mut().unwrap();
        if matches!(root.as_ref(), Node::Leaf(..)) {
            self.0 = None;
        } else {
            Node::remove_child(root, name);
        }
    }
    pub(super) fn get_mut(&mut self, name: &str) -> Option<&mut Parameter> {
        self.get(name)?;
        Some(Arc::make_mut(Node::value_mut(self.0.as_mut()?, name)))
    }
    pub(super) fn get_or_default(&mut self, name: &str) -> &mut Parameter {
        if !self.contains_key(name) {
            self.insert(name.into(), Parameter::default());
        }
        Arc::make_mut(Node::value_mut(self.0.as_mut().unwrap(), name))
    }

    /// Skip an entire identical subtree when producing a standby delta.
    #[cfg(windows)]
    pub(super) fn changes(
        &self,
        old: &Self,
        mut visit: impl FnMut(&str, &Parameter) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let Some(root) = &self.0 else { return Ok(()) };
        let mut stack = vec![(root, old.0.as_ref())];
        while let Some((node, previous)) = stack.pop() {
            if previous.is_some_and(|p| Arc::ptr_eq(node, p)) {
                continue;
            }
            match node.as_ref() {
                Node::Leaf(k, v) => {
                    if old
                        .get(k)
                        .is_none_or(|p| !std::ptr::eq(p, v.as_ref()) && p != v.as_ref())
                    {
                        visit(k, v)?;
                    }
                }
                Node::Branch { bit, children } => {
                    let matched = previous.and_then(|p| match p.as_ref() {
                        Node::Branch { bit: n, children } if n == bit => Some(children),
                        _ => None,
                    });
                    for i in [1, 0] {
                        stack.push((&children[i], matched.map(|c| &c[i])));
                    }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn variable_snapshot_keeps_untouched_index_branches() {
    let mut vars = Variables::default();
    for key in ["bar", "b", "foo", "foobar", "food", ""] {
        vars.insert(key.into(), Parameter::default());
    }
    let old = vars.clone();
    vars.get_mut("food").unwrap().data = Data::Scalar(vec![1]);
    let left = |v: &Variables| match v.0.as_deref().unwrap() {
        Node::Branch { children, .. } => children[0].clone(),
        _ => panic!(),
    };
    assert!(Arc::ptr_eq(&left(&vars), &left(&old)));
    vars.remove("b");
    vars.remove("");
    assert_eq!(
        vars.keys().map(String::as_str).collect::<Vec<_>>(),
        ["bar", "foo", "foobar", "food"]
    );
    assert!(old.contains_key("b"));
    assert!(old.get("food") != vars.get("food"));
}

#[cfg(test)]
impl std::ops::Index<&str> for Variables {
    type Output = Parameter;
    fn index(&self, name: &str) -> &Self::Output {
        self.get(name).unwrap()
    }
}

#[derive(PartialEq, Clone, Debug)]
pub(crate) enum Data {
    Scalar(Vec<u8>),
    Array(Vec<Vec<u8>>),
    Association(Arc<BTreeMap<Vec<u8>, Vec<u8>>>),
}
impl Default for Data {
    fn default() -> Self {
        Self::Scalar(vec![])
    }
}
impl Data {
    pub(super) fn association(entries: BTreeMap<Vec<u8>, Vec<u8>>) -> Self {
        Self::Association(Arc::new(entries))
    }
    fn retain_unique(values: &mut Vec<Vec<u8>>) {
        let mut seen = HashSet::new();
        values.retain(|v| seen.insert(v.clone()));
    }
    pub fn fields(self) -> Vec<Vec<u8>> {
        match self {
            Self::Scalar(v) => vec![v],
            Self::Array(v) => v,
            Self::Association(v) => Arc::unwrap_or_clone(v).into_values().collect(),
        }
    }
    pub fn scalar(self) -> Vec<u8> {
        match self {
            Self::Scalar(bytes) => bytes,
            other => other.fields().join(&b' '),
        }
    }
    pub fn length(&self) -> usize {
        match self {
            Self::Scalar(s) => std::str::from_utf8(s).map_or(s.len(), |text| text.chars().count()),
            Self::Array(a) => a.len(),
            Self::Association(h) => h.len(),
        }
    }
}

pub(super) fn imported_integer(bytes: &[u8]) -> i64 {
    let start = bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    let (negative, digits) = match bytes {
        [sign @ (b'+' | b'-'), rest @ ..] => (*sign == b'-', rest),
        _ => (false, bytes),
    };
    let (base, digits) = match digits {
        [b'0', b'x' | b'X', rest @ ..] => (16, rest),
        [b'0', b'b' | b'B', rest @ ..] => (2, rest),
        [b'0', rest @ ..] => (8, rest),
        _ => (10, digits),
    };
    let mut n = 0u64;
    for &b in digits {
        if b == b'_' {
            continue;
        }
        let Some(digit) = char::from(b).to_digit(base) else {
            break;
        };
        let Some(next) = n
            .checked_mul(u64::from(base))
            .and_then(|n| n.checked_add(u64::from(digit)))
        else {
            break;
        };
        n = next;
    }
    if negative {
        n.wrapping_neg() as i64
    } else {
        n as i64
    }
}

pub(crate) fn characters(s: &[u8]) -> Vec<Vec<u8>> {
    match std::str::from_utf8(s) {
        Ok(text) => text.chars().map(|c| c.to_string().into_bytes()).collect(),
        Err(_) => s.iter().map(|b| vec![*b]).collect(),
    }
}

#[derive(PartialEq, Default, Clone, Copy)]
pub(crate) enum Numeric {
    #[default]
    None,
    Integer(u32),
    Fixed(usize),
    Scientific(usize),
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) struct Justification {
    pub left: bool,
    pub zero: bool,
    pub width: usize,
}

#[derive(PartialEq, Clone, Default)]
pub(crate) struct Parameter {
    pub data: Data,
    pub number: Numeric,
    pub numeric_value: Option<arithmetic::Number>,
    pub exported: bool,
    pub readonly: bool,
    // Keep the binding in scope while parameter expansion treats it as unset.
    pub unset: bool,
    pub case: Option<bool>,
    // Justification applies during substitution. Keep the stored spelling
    // for typeset -p and subsequent substring assignments.
    pub justification: Option<Justification>,
    pub tied_to: Option<(String, u8)>,
    pub unique: bool,
    pub tagged: bool,
    pub hide_special: bool,
    // Set only on the binding supplied by zsh/parameter. A local declaration
    // with the same name starts with the ordinary parameter defaults.
    pub live_options: bool,
    pub hide_value: bool,
    pub reference_depth: Option<usize>,
}

impl Runtime {
    pub(super) fn elapsed_seconds(&self) -> i64 {
        self.seconds_offset
            .wrapping_add(self.seconds.elapsed().as_secs() as i64)
    }
}

impl Shell<'_> {
    pub(super) fn integer_text(&self, value: i64, base: u32, prefix: bool) -> String {
        if base == 10 {
            return value.to_string();
        }
        let mut n = value.unsigned_abs();
        let mut digits = Vec::new();
        loop {
            digits.push(
                char::from_digit((n % u64::from(base)) as u32, base)
                    .unwrap()
                    .to_ascii_uppercase(),
            );
            n /= u64::from(base);
            if n == 0 {
                break;
            }
        }
        let sign = if value < 0 { "-" } else { "" };
        let mut text = sign.to_owned();
        if prefix {
            match (self.options.contains_id(opt!("cbases")), base) {
                (true, 8) if self.options.contains_id(opt!("octalzeroes")) => text.push('0'),
                (true, 16) => text.push_str("0x"),
                _ => text.push_str(&format!("{base}#")),
            }
        }
        text.extend(digits.into_iter().rev());
        text
    }
}

#[derive(Clone)]
pub(crate) struct Saved {
    parameter: Option<Parameter>,
    environment: Option<OsString>,
    special: Option<Special>,
}

#[derive(Clone)]
enum Special {
    Seconds(std::time::Instant, i64),
    Random(u32),
    OldPwd(Option<PathBuf>),
    Argv(Vec<Vec<u8>>),
}

pub(crate) fn identifier(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit()) && zeta_lex::base_identifier(name)
}

pub(super) fn subscript_range(sub: &str) -> Option<(&str, &str)> {
    if !sub.contains(',') {
        return None;
    }
    let mut quote = None;
    let mut depth = 0usize;
    let mut chars = sub.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' && quote != Some('\'') {
            chars.next();
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            match c {
                '\'' | '"' | '\x60' => quote = Some(c),
                '[' | '{' | '(' => depth += 1,
                ']' | '}' | ')' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => return Some((&sub[..i], &sub[i + 1..])),
                _ => {}
            }
        }
    }
    None
}

#[derive(Default)]
struct SearchFlags<'a> {
    mode: &'a str,
    exact: bool,
    count: Option<&'a str>,
    begin: Option<&'a str>,
}

impl<'a> SearchFlags<'a> {
    fn parse(mut flags: &'a str) -> Option<Self> {
        let mut search = Self::default();
        while !flags.is_empty() {
            let (letter, rest) = flags.split_at_checked(1)?;
            flags = rest;
            match letter {
                "e" => search.exact = true,
                "r" | "R" | "i" | "I" | "f" | "K" | "k" => search.mode = letter,
                "n" | "b" => {
                    let open = flags.chars().next()?;
                    let close = match open {
                        '(' => ')',
                        '[' => ']',
                        '{' => '}',
                        '<' => '>',
                        other => other,
                    };
                    let (expr, tail) = flags[open.len_utf8()..].split_once(close)?;
                    if letter == "n" {
                        search.count = Some(expr);
                    } else {
                        search.begin = Some(expr);
                    }
                    flags = tail;
                }
                _ => return None,
            }
        }
        Some(search)
    }
}

pub(super) fn subscript_flag(flag: &str) -> bool {
    SearchFlags::parse(flag).is_some()
}

pub(super) fn prompt_names(name: &str) -> &'static [&'static str] {
    match name {
        "PS1" | "PROMPT" | "prompt" => &["PS1", "PROMPT", "prompt"],
        "PS2" | "PROMPT2" => &["PS2", "PROMPT2"],
        "PS3" | "PROMPT3" => &["PS3", "PROMPT3"],
        "PS4" | "PROMPT4" => &["PS4", "PROMPT4"],
        "RPS1" | "RPROMPT" => &["RPS1", "RPROMPT"],
        "RPS2" | "RPROMPT2" => &["RPS2", "RPROMPT2"],
        _ => &[],
    }
}

pub(super) fn path_scalar(name: &str) -> Option<&'static str> {
    match name {
        "path" => Some("PATH"),
        "fpath" => Some("FPATH"),
        _ => None,
    }
}

impl Shell<'_> {
    // A local declared after the reference can hide its referent. The saved
    // binding in the first intervening scope is the one visible to the alias.
    pub(super) fn reference_binding(&self, name: &str) -> Result<(String, Option<usize>)> {
        let mut name = name.to_owned();
        let mut depth = self.scopes.len();
        let mut seen = HashSet::new();
        loop {
            let slot = (depth..self.scopes.len()).find(|&i| self.scopes[i].contains_key(&name));
            let p = self.binding_parameter(&name, slot);
            if let Some((level, target)) =
                p.and_then(|p| Some((p.reference_depth?, p.data.clone().scalar())))
                && !target.is_empty()
            {
                if !seen.insert((name, slot)) {
                    return Err(Fault::error("invalid self reference"));
                }
                name = String::from_utf8(target)
                    .map_err(|_| Fault::error("invalid named reference"))?;
                depth = level.min(self.scopes.len());
                continue;
            }
            return Ok((name, slot));
        }
    }
    pub(super) fn binding_parameter(&self, name: &str, slot: Option<usize>) -> Option<&Parameter> {
        match slot {
            Some(i) => self.scopes[i][name].parameter.as_ref(),
            None => self.variables.get(name),
        }
    }
    pub(super) fn with_reference<T>(
        &mut self,
        name: &str,
        operation: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        let (name, slot) = self.reference_binding(name)?;
        let Some(i) = slot else {
            return operation(self, &name);
        };
        let active = self.snapshot(&name);
        let saved = self.scopes[i][&name].clone();
        self.restore_one(&name, saved);
        let result = operation(self, &name);
        let updated = self.snapshot(&name);
        self.scopes[i].insert(name.clone(), updated);
        self.restore_one(&name, active);
        result
    }

    pub(crate) fn get(&mut self, name: &str) -> Option<Data> {
        if self
            .variables
            .get(name)
            .is_some_and(|p| p.reference_depth.is_some())
        {
            return self
                .with_reference(name, |s, n| Ok(s.get_direct(n)))
                .ok()
                .flatten();
        }
        self.get_direct(name)
    }

    fn get_direct(&mut self, name: &str) -> Option<Data> {
        if !prompt_names(name).is_empty() {
            let p = self.current(name);
            return (!p.unset).then(|| p.expanded_value());
        }
        if self.variables.get(name).is_some_and(|p| p.unset) {
            return None;
        }
        if let Some(p) = self.variables.get(name).filter(|p| p.hide_special) {
            return Some(p.expanded_value());
        }
        if let Some(editor) = &self.editor {
            if let Some(p) = editor.parameter(name) {
                return Some(p.data);
            }
            if name == "NUMERIC" {
                return None;
            }
        }
        if path_scalar(name).is_some() {
            return Some(self.current(name).data);
        }
        if !self.variables.contains_key(name)
            && self.modules.resolve('p', name)
            && let Some(value) = self.module_parameter(name)
        {
            return Some(value);
        }
        let scalar = match name {
            "?" | "status" => self.last.to_string(),
            "#" | "ARGC" => self.positional.len().to_string(),
            "@" | "*" | "argv" => return Some(Data::Array(self.positional.clone())),
            "0" if self.options.contains_id(opt!("posixargzero")) => {
                return Some(Data::Scalar(self.invocation_name.clone()));
            }
            "0" => return Some(Data::Scalar(self.argzero.clone())),
            "$" => self.shell_pid.to_string(),
            "EUID" | "UID" | "GID" | "EGID" => platform::identity(name).to_string(),
            "!" => self.last_pid.to_string(),
            "-" => {
                let mut flags = String::from("569F");
                if self.options.contains_id(opt!("ignorebraces")) {
                    flags.push('I');
                }
                flags.push('X');
                for (id, f) in [
                    (opt!("allexport"), 'a'),
                    (opt!("norcs"), 'f'),
                    (opt!("nounset"), 'u'),
                    (opt!("shwordsplit"), 'y'),
                ] {
                    if self.options.contains_id(id) {
                        flags.push(f);
                    }
                }
                flags
            }
            "_" => return Some(Data::Scalar(self.previous_arg.clone())),
            "pipestatus" => {
                return Some(Data::Array(
                    self.pipeline
                        .iter()
                        .map(|n| n.to_string().into_bytes())
                        .collect(),
                ));
            }
            "HISTCMD" => self
                .active_event
                .unwrap_or(self.history.number + 1)
                .to_string(),
            "HISTSIZE" | "SAVEHIST"
                if !self.variables.contains_key(name) && self.environment.get(name).is_none() =>
            {
                (if name == "HISTSIZE" { 30 } else { 0 }).to_string()
            }
            "OPTIND" if !self.variables.contains_key(name) => "1".into(),
            "ZSH_SUBSHELL" | "ZSH_EVAL_CONTEXT" | "zsh_eval_context" => {
                return Some(self.current(name).data);
            }
            "LINENO" => self.line.to_string(),
            "KEYTIMEOUT" | "WORDCHARS"
                if self.options.contains_id(opt!("interactive"))
                    && !self.variables.contains_key(name)
                    && self.environment.get(name).is_none() =>
            {
                match name {
                    "KEYTIMEOUT" => "40",
                    "WORDCHARS" => "*?_-.[]~=/&;!#$%^(){}<>",
                    _ => "",
                }
                .into()
            }
            "SECONDS" => self.elapsed_seconds().to_string(),
            "RANDOM" => {
                self.random = self.random.wrapping_mul(1103515245).wrapping_add(12345);
                ((self.random >> 16) & 32767).to_string()
            }
            "PWD" | "OLDPWD" if name == "PWD" || self.old_cwd.is_some() => {
                let dir = if name == "PWD" {
                    &self.cwd
                } else {
                    self.old_cwd.as_ref()?
                };
                return Some(Data::Scalar(word::directory_bytes(dir)));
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
                    .map(Parameter::expanded_value)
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
        let storage = path_scalar(name).unwrap_or(name);
        Saved {
            parameter: if prompt_names(name).is_empty() {
                self.variables.get(storage).cloned()
            } else {
                Some(self.current(name))
            },
            environment: self.environment.get(storage).map(OsString::from),
            special: match name {
                "SECONDS" => Some(Special::Seconds(self.seconds, self.seconds_offset)),
                "RANDOM" => Some(Special::Random(self.random)),
                "OLDPWD" => Some(Special::OldPwd(self.old_cwd.clone())),
                "argv" => Some(Special::Argv(self.positional.clone())),
                _ => None,
            },
        }
    }
    pub fn restore_one(&mut self, name: &str, entry: Saved) {
        self.restore_entry(std::borrow::Cow::Borrowed(name), entry);
    }
    pub fn restore(&mut self, saved: HashMap<String, Saved>) {
        for (name, entry) in saved {
            self.restore_entry(std::borrow::Cow::Owned(name), entry);
        }
    }
    fn restore_entry(&mut self, name: std::borrow::Cow<'_, str>, entry: Saved) {
        let storage = match path_scalar(&name) {
            Some(storage) => std::borrow::Cow::Borrowed(storage),
            None => name,
        };
        match entry.special {
            Some(Special::Seconds(start, offset)) => {
                self.seconds = start;
                self.seconds_offset = offset;
            }
            Some(Special::Random(seed)) => self.random = seed,
            Some(Special::OldPwd(path)) => self.old_cwd = path,
            Some(Special::Argv(args)) => self.positional = args,
            None => {}
        }
        if let Some(v) = entry.environment {
            self.environment.set(&storage, &v);
        } else if self.environment.get(&storage).is_some() {
            self.environment.remove(&storage);
        }
        if let Some(v) = entry.parameter {
            self.update_prompt_peers(&storage, &v);
            self.variables.insert(storage.into_owned(), v);
        } else if self.variables.contains_key(&storage) {
            self.variables.remove(&storage);
        }
    }

    pub(super) fn set_option_entry(&mut self, key: &[u8], value: &[u8], fds: &Descriptors) {
        let key = String::from_utf8_lossy(key);
        let result = match value {
            b"on" => self.option(&key, true),
            b"off" => self.option(&key, false),
            _ => Err(Fault::error(format!(
                "invalid value: {}",
                String::from_utf8_lossy(value)
            ))),
        };
        if let Err(warning) = result {
            self.report_at(warning, fds, self.line);
        }
    }
    pub fn store_param(
        &mut self,
        name: &str,
        mut param: Parameter,
        fds: &Descriptors,
    ) -> Result<()> {
        param.unset = false;
        if param.live_options
            && !param.hide_special
            && self.modules.resolve('p', name)
            && let Data::Association(map) = &param.data
        {
            for (key, value) in map.iter() {
                self.set_option_entry(key, value, fds);
            }
            return Ok(());
        }
        if matches!(name, "PATH" | "FPATH")
            && param.unique
            && let Data::Scalar(value) = &mut param.data
        {
            let paths = env::split_paths(word::native(value)?);
            let mut seen = HashSet::new();
            let unique = paths.filter(|p| seen.insert(p.as_os_str().to_owned()));
            *value = env::join_paths(unique)
                .map_err(|e| Fault::error(e.to_string()))?
                .as_encoded_bytes()
                .into();
        }
        if name == "PATH" {
            self.command_cache = Default::default();
        }
        if name == "argv" {
            self.positional = param.data.fields();
            return Ok(());
        }
        let state = &mut *self.state;
        if !param.hide_special
            && let Some(editor) = &mut state.editor
            && let Some(result) = editor.set(name, &param.data, &state.history)
        {
            return result;
        }
        if let Some(storage) = path_scalar(name) {
            let components = param.data.fields();
            let paths: Result<Vec<_>> = components.iter().map(|s| word::native(s)).collect();
            let joined = env::join_paths(paths?).map_err(|e| Fault::error(e.to_string()))?;
            let mut upper = self.current(storage);
            upper.unique = param.unique;
            upper.data = Data::Scalar(joined.as_encoded_bytes().into());
            return self.store_param(storage, upper, fds);
        }
        if param.unique
            && let Data::Array(vals) = &mut param.data
        {
            Data::retain_unique(vals);
        }
        if let Some((peer, sep)) = &param.tied_to {
            // The tie belongs to one scope. A local with the peer's name can
            // hide its binding without breaking the tie in the outer scope.
            let depth = self
                .scopes
                .iter()
                .rposition(|s| s.contains_key(name))
                .map_or(0, |i| i + 1);
            let hidden = self.scopes[depth..]
                .iter()
                .position(|s| s.contains_key(peer))
                .map(|i| depth + i);
            let other = match hidden {
                Some(i) => self.scopes[i][peer].parameter.clone(),
                None => self.variables.get(peer).cloned(),
            };
            if let Some(mut other) = other
                && other.tied_to.as_ref().is_some_and(|(n, _)| n == name)
            {
                other.data = match &mut param.data {
                    Data::Scalar(v) => {
                        let mut fields: Vec<_> =
                            v.split(|c| c == sep).map(<[u8]>::to_vec).collect();
                        if param.unique || other.unique {
                            Data::retain_unique(&mut fields);
                            *v = fields.join(sep);
                        }
                        Data::Array(fields)
                    }
                    Data::Array(v) => {
                        if other.unique {
                            Data::retain_unique(v);
                        }
                        Data::Scalar(v.join(sep))
                    }
                    _ => return Err(Fault::error("invalid tied parameter type")),
                };
                other.unset = false;
                if let Some(i) = hidden {
                    let saved = self.scopes[i].get_mut(peer).unwrap();
                    if other.exported
                        && let Data::Scalar(bytes) = &other.data
                    {
                        saved.environment = Some(word::native(bytes)?.to_owned());
                    }
                    saved.parameter = Some(other);
                } else {
                    self.store_single(peer, other)?;
                }
            }
        }
        self.store_single(name, param)
    }
    pub(super) fn store_single(&mut self, name: &str, param: Parameter) -> Result<()> {
        if param.exported && !param.unset && matches!(param.data, Data::Scalar(_)) {
            let mut bytes = param.data.clone().scalar();
            match param.case {
                Some(true) => bytes.make_ascii_uppercase(),
                Some(false) => bytes.make_ascii_lowercase(),
                None => {}
            }
            if bytes.contains(&0) {
                return Err(Fault::error("NUL in exported parameter"));
            }
            self.environment.set(name, word::native(&bytes)?);
        } else if !(cfg!(windows)
            && param.tied_to.as_ref().is_some_and(|(peer, _)| {
                peer.eq_ignore_ascii_case(name)
                    && self
                        .variables
                        .get(peer)
                        .is_some_and(|p| p.exported && !p.unset)
            }))
        {
            // On Windows an array named "outer" shares an environment slot
            // with the exported scalar "OUTER". Only its scalar owns the slot.
            self.environment.remove(name);
        }
        self.update_prompt_peers(name, &param);
        self.variables.insert(name.to_owned(), param);
        Ok(())
    }
    // The prompt names expose the same text but each binding keeps its own flags.
    fn update_prompt_peers(&mut self, name: &str, param: &Parameter) {
        if !param.hide_special {
            for &peer in prompt_names(name) {
                if peer != name {
                    let mut p = self.current(peer);
                    if !p.hide_special {
                        p.data.clone_from(&param.data);
                        self.variables.insert(peer.into(), p);
                    }
                }
            }
        }
    }
    pub fn current(&self, name: &str) -> Parameter {
        let prompts = prompt_names(name);
        if let Some(&storage) = prompts.first() {
            return self.variables.get(name).cloned().unwrap_or_else(|| {
                let default = match storage {
                    "PS1" if self.options.contains_id(opt!("interactive")) => "%m%# ",
                    "PS2" if self.options.contains_id(opt!("interactive")) => "%_> ",
                    "PS3" => "?# ",
                    "PS4" => "+%N:%i> ",
                    _ => "",
                };
                let inherited = self.environment.get(name).is_some();
                let bytes = prompts
                    .iter()
                    .find_map(|key| self.environment.get(key))
                    .map_or(default.as_bytes(), |value| value.as_encoded_bytes());
                Parameter {
                    data: Data::Scalar(bytes.into()),
                    unset: storage.starts_with('R') && !inherited,
                    exported: inherited,
                    ..Default::default()
                }
            });
        }
        if let Some(p) = self.variables.get(name).filter(|p| p.hide_special) {
            return p.clone();
        }
        let dynamic = match name {
            "options"
                if !self.variables.contains_key(name) && self.modules.available('p', name) =>
            {
                return Parameter {
                    data: self
                        .module_parameter(name)
                        .expect("options is an association"),
                    live_options: true,
                    ..Default::default()
                };
            }
            "ZSH_SUBSHELL" => Some(Data::Scalar(self.subshell_level.to_string().into_bytes())),
            "ZSH_EVAL_CONTEXT" => Some(Data::Scalar(self.eval_context.join(":").into_bytes())),
            "zsh_eval_context" => Some(Data::Array(
                self.eval_context
                    .iter()
                    .map(|s| s.as_bytes().into())
                    .collect(),
            )),
            _ => None,
        };
        if let Some(data) = dynamic {
            return Parameter {
                data,
                readonly: true,
                number: if name == "ZSH_SUBSHELL" {
                    Numeric::Integer(10)
                } else {
                    Numeric::None
                },
                ..Default::default()
            };
        }
        if name == "argv" {
            return Parameter {
                data: Data::Array(self.positional.clone()),
                ..Default::default()
            };
        }
        if let Some(editor) = &self.editor
            && !self.variables.get(name).is_some_and(|p| p.hide_special)
        {
            if let Some(p) = editor.parameter(name) {
                return p;
            }
            if name == "NUMERIC" {
                return Parameter {
                    number: Numeric::Integer(10),
                    ..Default::default()
                };
            }
        }
        if let Some(storage) = path_scalar(name) {
            let mut p = self.current(storage);
            let value = p.data.scalar();
            p.data = Data::Array(if value.is_empty() {
                vec![]
            } else {
                word::native(&value)
                    .ok()
                    .into_iter()
                    .flat_map(env::split_paths)
                    .map(|p| p.as_os_str().as_encoded_bytes().into())
                    .collect()
            });
            return p;
        }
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
        data: Data,
        append: bool,
        fds: &Descriptors,
    ) -> Result<()> {
        let base = target.split('[').next().unwrap();
        if self
            .variables
            .get(base)
            .is_some_and(|p| p.reference_depth.is_some())
        {
            return self.with_reference(base, |s, n| {
                if s.variables
                    .get(n)
                    .is_some_and(|p| p.reference_depth.is_some())
                {
                    return s.set_reference(n, data, s.current(n), fds);
                }
                s.assign_direct(&format!("{n}{}", &target[base.len()..]), data, append, fds)
            });
        }
        self.assign_direct(target, data, append, fds)
    }

    pub(super) fn set_reference(
        &mut self,
        name: &str,
        value: Data,
        mut p: Parameter,
        fds: &Descriptors,
    ) -> Result<()> {
        let Data::Scalar(target) = &value else {
            return Err(Fault::error("invalid named reference"));
        };
        if !target.is_empty() && !std::str::from_utf8(target).is_ok_and(identifier) {
            return Err(Fault::error(format!(
                "invalid variable name: {}",
                String::from_utf8_lossy(target)
            )));
        }
        if p.reference_depth == Some(self.scopes.len())
            && let Ok(target_name) = std::str::from_utf8(target)
            && (self.variables.contains_key(target_name)
                || self.environment.get(target_name).is_some()
                || self.modules.resolve('p', target_name))
        {
            let scope = self
                .scopes
                .iter()
                .rposition(|s| s.contains_key(target_name));
            p.reference_depth = Some(scope.map_or(0, |i| {
                if target_name == name && self.scopes[i][name].parameter.is_some() {
                    i
                } else {
                    i + 1
                }
            }));
        }
        p.data = value;
        let saved = self.snapshot(name);
        self.store_param(name, p, fds)?;
        if let Err(e) = self.with_reference(name, |_, _| Ok(())) {
            self.restore_one(name, saved);
            return Err(e);
        }
        Ok(())
    }

    fn assign_direct(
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
        if index.is_none()
            && let Ok(i) = name.parse::<usize>()
        {
            let slot = if i == 0 {
                if self.options.contains_id(opt!("posixargzero")) {
                    return Err(Fault::error("read-only variable: 0"));
                }
                &mut self.argzero
            } else if i <= 1_000_000 {
                if self.positional.len() < i {
                    self.positional.resize(i, vec![]);
                }
                &mut self.positional[i - 1]
            } else {
                return Err(Fault::error("invalid positional parameter"));
            };
            if append {
                slot.extend(data.scalar());
            } else {
                *slot = data.scalar();
            }
            return Ok(());
        }
        if !identifier(name) {
            return Err(Fault::error(format!("not an identifier: {target}")));
        }
        // A simple subscript cannot run commands or rebind the array. Update
        // an ordinary stored association without copying every unrelated entry.
        if let Some(key) = index.map(|s| s.strip_prefix("(e)").unwrap_or(s))
            && !key.is_empty()
            && key
                .trim_start_matches('$')
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !key.strip_prefix('$').is_some_and(|n| {
                self.variables
                    .get(n)
                    .is_some_and(|p| p.reference_depth.is_some())
            })
            && !matches!(data, Data::Array(_))
            && !self.options.contains_id(opt!("allexport"))
            && let Some(p) = self.variables.get(name)
            && !p.readonly
            && !p.unset
            && !p.live_options
            && !p.exported
            && p.tied_to.is_none()
            && matches!(p.data, Data::Association(_))
            && prompt_names(name).is_empty()
            && path_scalar(name).is_none()
            && !matches!(
                name,
                "argv"
                    | "LINENO"
                    | "status"
                    | "ARGC"
                    | "ZSH_SUBSHELL"
                    | "ZSH_EVAL_CONTEXT"
                    | "zsh_eval_context"
            )
            && self
                .editor
                .as_ref()
                .is_none_or(|editor| editor.parameter(name).is_none())
        {
            let key = self.association_key(key, fds)?;
            let Data::Association(map) = &mut self.variables.get_mut(name).unwrap().data else {
                unreachable!()
            };
            let map = Arc::make_mut(map);
            if append {
                map.entry(key).or_default().extend(data.scalar());
            } else {
                map.insert(key, data.scalar());
            }
            return Ok(());
        }
        let mut param = self.current(name);
        if matches!(name, "HISTSIZE" | "SAVEHIST") {
            param.number = Numeric::Integer(10);
            if append && param.numeric_value.is_none() {
                let previous = self.get(name).map(Data::scalar).unwrap_or_default();
                param.numeric_value = Some(arithmetic::Number::Int(
                    String::from_utf8_lossy(&previous).parse().unwrap_or(0),
                ));
            }
        }
        param.exported |= self.options.contains_id(opt!("allexport"));
        if param.readonly && param.unset {
            return Err(Fault::error(format!(
                "{name}: can't modify read-only parameter"
            )));
        }
        if param.readonly || matches!(name, "LINENO" | "status" | "ARGC") {
            return Err(Fault::error(format!("read-only variable: {name}")));
        }
        if index.is_none()
            && matches!(param.data, Data::Association(_))
            && matches!(data, Data::Scalar(_))
            && !param.live_options
            && !self.options.contains_id(opt!("ksharrays"))
        {
            param.data = Data::default();
        }
        let index = match (&param.data, index) {
            (Data::Array(_), Some("@" | "*")) => {
                data = Data::Array(data.fields());
                None
            }
            (Data::Array(_), None)
                if matches!(data, Data::Scalar(_))
                    && self.options.contains_id(opt!("ksharrays")) =>
            {
                Some("0")
            }
            _ => index,
        };
        if let Some(index) = index {
            match &mut param.data {
                Data::Association(map) => {
                    let map = Arc::make_mut(map);
                    if matches!(index, "*" | "@")
                        || matches!(data, Data::Array(_))
                        || index
                            .strip_prefix('(')
                            .and_then(|s| s.split_once(')'))
                            .is_some_and(|(flags, _)| {
                                flags.contains(['i', 'I', 'r', 'R', 'k', 'K'])
                            })
                    {
                        return Err(Fault::error(format!(
                            "{name}: attempt to set slice of associative array"
                        )));
                    }
                    let key =
                        self.association_key(index.strip_prefix("(e)").unwrap_or(index), fds)?;
                    if param.live_options && !param.hide_special {
                        let mut value = if append {
                            map.remove(&key).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        value.extend(data.scalar());
                        self.set_option_entry(&key, &value, fds);
                        return Ok(());
                    }
                    let value = map.entry(key).or_default();
                    if !append {
                        value.clear();
                    }
                    value.extend(data.scalar());
                }
                current => {
                    let scalar = matches!(current, Data::Scalar(_)) && self.get(name).is_some();
                    let array_rhs = matches!(data, Data::Array(_));
                    if scalar && array_rhs {
                        return Err(Fault::error(format!(
                            "{name}: attempt to assign array value to non-array"
                        )));
                    }
                    if append && !matches!(param.number, Numeric::None) {
                        return Err(Fault::error(
                            "attempt to add to slice of a numeric variable",
                        ));
                    }
                    let mut values = if scalar {
                        characters(&current.clone().scalar())
                    } else if matches!(current, Data::Array(_)) {
                        current.clone().fields()
                    } else {
                        vec![]
                    };
                    let (mut start, end) = self.indices(index, values.len())?;
                    if start < 0 && end < 0 && index.trim_start().starts_with('-') {
                        values.splice(0..0, data.fields());
                        *current = if scalar {
                            Data::Scalar(values.concat())
                        } else {
                            Data::Array(values)
                        };
                        return self.store_param(name, param, fds);
                    }
                    if append {
                        // += addresses the end of the slice even if its start follows its end.
                        start = end.max(0);
                    }
                    if index.contains(',') && end >= 0 {
                        start = start.max(0);
                    }
                    if !(0..=1_000_000).contains(&start) {
                        return Err(Fault::error(format!(
                            "{name}: assignment to invalid subscript range"
                        )));
                    }
                    let start = start as usize;
                    if start > values.len() {
                        values.resize(start, vec![]);
                    }
                    let stop = end
                        .saturating_add(1)
                        .clamp(start as i64, values.len() as i64)
                        as usize;
                    let mut replacement = data.fields();
                    if append && array_rhs {
                        values.splice(stop..stop, replacement);
                    } else {
                        if append && let Some(first) = replacement.first_mut() {
                            first.splice(0..0, values[start..stop].concat());
                        }
                        values.splice(start..stop, replacement);
                    }
                    *current = if scalar {
                        Data::Scalar(values.concat())
                    } else {
                        Data::Array(values)
                    };
                }
            }
        } else {
            if matches!(data, Data::Array(_)) && !matches!(param.number, Numeric::None) {
                param.number = Numeric::None;
                param.numeric_value = None;
            }
            if let Data::Association(old) = &param.data {
                let pairs = data.fields();
                if !pairs.len().is_multiple_of(2) {
                    return Err(Fault::error(
                        "bad set of key/value pairs for associative array",
                    ));
                }
                let mut map = if append && !param.live_options {
                    (**old).clone()
                } else {
                    BTreeMap::new()
                };
                for pair in pairs.as_chunks::<2>().0 {
                    map.insert(pair[0].clone(), pair[1].clone());
                }
                data = Data::association(map);
            } else if matches!(param.number, Numeric::None) && append {
                data = match (&param.data, data) {
                    (Data::Scalar(old), Data::Scalar(new)) => {
                        Data::Scalar([old.as_slice(), &new].concat())
                    }
                    (_, new @ Data::Array(_)) if self.get(name).is_none() => new,
                    (old, new) => Data::Array([old.clone().fields(), new.fields()].concat()),
                };
            }
            if !matches!(param.number, Numeric::None) {
                let bytes = data.scalar();
                let mut n = self.math(&String::from_utf8_lossy(&bytes))?;
                if append {
                    n = n.binary(
                        "+",
                        param.numeric_value.unwrap_or(arithmetic::Number::Int(0)),
                    )?;
                }
                param.numeric_value = Some(match param.number {
                    Numeric::Integer(_) => arithmetic::Number::Int(n.integer()),
                    _ => arithmetic::Number::Float(n.float()),
                });
                let value = match param.number {
                    Numeric::Integer(base) => self.integer_text(n.integer(), base, true),
                    Numeric::Fixed(_) | Numeric::Scientific(_) if !n.float().is_finite() => {
                        n.text()
                    }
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
            match name {
                "HISTSIZE" | "SAVEHIST" => {
                    let n = param
                        .numeric_value
                        .unwrap_or(arithmetic::Number::Int(0))
                        .integer()
                        .max(i64::from(name == "HISTSIZE"));
                    param.numeric_value = Some(arithmetic::Number::Int(n));
                    data = Data::Scalar(n.to_string().into_bytes());
                    if name == "HISTSIZE" {
                        self.history.settings.size = n as usize;
                        self.history.resize();
                    }
                }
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
                "OLDPWD" => {
                    self.old_cwd = Some(PathBuf::from(word::native(&data.clone().scalar())?))
                }
                _ => {}
            }
            param.data = data;
        }
        if let Some(Justification {
            width: width @ 0, ..
        }) = &mut param.justification
            && let Data::Scalar(v) = &param.data
        {
            *width = characters(v).len();
        }
        self.store_param(name, param, fds)
    }

    pub(super) fn indices(&mut self, sub: &str, len: usize) -> Result<(i64, i64)> {
        let (first, last) = subscript_range(sub).map_or((sub, None), |(a, b)| (a, Some(b)));
        if first.trim().is_empty() || last.is_some_and(|s| s.trim().is_empty()) {
            return Err(Fault::error("invalid subscript"));
        }
        let ksh = self.options.contains_id(opt!("ksharrays"));
        let zero = self.options.contains_id(opt!("kshzerosubscript"));
        let index = |n: i64| {
            if n < 0 {
                (len as i64).saturating_add(n)
            } else if ksh {
                n
            } else if zero && n == 0 {
                0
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
    pub(super) fn association_key(&mut self, sub: &str, fds: &Descriptors) -> Result<Vec<u8>> {
        // A subscript consumes escapes for paired delimiters and substitutions.
        // Other escaped characters, including wildcards, keep their backslash.
        if !sub.contains('\\') {
            return self.scalar(sub, fds);
        }
        let mut spelling = String::new();
        let mut chars = sub.chars();
        while let Some(c) = chars.next() {
            spelling.push(c);
            if c == '\\'
                && let Some(next) = chars.next()
            {
                if !"[]{}()\\$\x60\n".contains(next) {
                    spelling.push('\\');
                }
                spelling.push(next);
            }
        }
        self.scalar(&spelling, fds)
    }

    pub fn subscript(&mut self, data: Data, sub: &str, fds: &Descriptors) -> Result<Option<Data>> {
        if matches!(sub, "@" | "*") {
            return Ok(Some(data));
        }
        self.subscript_part(data, sub, fds, false, false)
    }

    fn subscript_part(
        &mut self,
        data: Data,
        sub: &str,
        fds: &Descriptors,
        endpoint: bool,
        index_only: bool,
    ) -> Result<Option<Data>> {
        let whole = sub;
        let (flags, sub) = if sub.starts_with('(') {
            let end = expansion::balanced(sub, '(', ')')?;
            let flags = SearchFlags::parse(&sub[1..end - 1])
                .ok_or_else(|| Fault::error("invalid subscript flags"))?;
            (flags, &sub[end..])
        } else {
            (SearchFlags::default(), sub)
        };
        let flag = flags.mode;
        if flag == "f" || subscript_range(sub).is_some_and(|(_, end)| end.starts_with("(f)")) {
            let (first, end) = subscript_range(sub).map_or((sub, None), |(a, b)| (a, Some(b)));
            if let Data::Scalar(value) = &data {
                let lines = expansion::field_ranges(value, b"\n", &[]);
                let chars = characters(value);
                let mut offset = 0;
                let chars: Vec<_> = chars
                    .iter()
                    .map(|c| {
                        let start = offset;
                        offset += c.len();
                        start..offset
                    })
                    .collect();
                let mut locate = |expr: &str,
                                  line: bool|
                 -> Result<Option<std::ops::Range<usize>>> {
                    let ranges = if line { &lines } else { &chars };
                    let text = self.scalar(expr, fds)?;
                    let (index, _) = self.indices(&String::from_utf8_lossy(&text), ranges.len())?;
                    Ok(usize::try_from(index)
                        .ok()
                        .and_then(|i| ranges.get(i))
                        .cloned())
                };
                let Some(start) = locate(first, flag == "f")? else {
                    return Ok(None);
                };
                let last = if let Some(end) = end {
                    let expr = end.strip_prefix("(f)");
                    locate(expr.unwrap_or(end), expr.is_some())?.map_or(value.len(), |r| r.end)
                } else {
                    start.end
                };
                return Ok(Some(Data::Scalar(
                    value.get(start.start..last).unwrap_or_default().to_vec(),
                )));
            }
            let subscript = match end {
                Some(end) => format!("{first},{}", end.strip_prefix("(f)").unwrap_or(end)),
                None => first.to_owned(),
            };
            return self.subscript(data, &subscript, fds);
        }
        if !index_only
            && !matches!(data, Data::Association(_))
            && let Some((left, right)) = subscript_range(sub)
            && (!flag.is_empty() || right.starts_with('('))
        {
            let first = &whole[..whole.len() - sub.len() + left.len()];
            let mut index = |expr: &str, endpoint| -> Result<String> {
                if !expr.starts_with('(') {
                    return Ok(expr.to_owned());
                }
                let value = self
                    .subscript_part(data.clone(), expr, fds, endpoint, true)?
                    .unwrap_or_default()
                    .scalar();
                Ok(String::from_utf8_lossy(&value).into_owned())
            };
            let range = format!("{},{}", index(first, false)?, index(right, true)?);
            return self.subscript(data, &range, fds);
        }
        let key = if flags.exact && !flag.is_empty() {
            let mut key = Vec::new();
            for c in self.scalar(sub, fds)? {
                key.push(b'\\');
                key.push(c);
            }
            key
        } else if matches!(flag, "" | "k" | "K") && matches!(data, Data::Association(_)) {
            self.association_key(sub, fds)?
        } else if flag.is_empty() {
            self.scalar(sub, fds)?
        } else {
            self.parameter_pattern(sub, fds, expansion::PatternUse::Subscript)?
                .0
        };
        if let Data::Association(map) = data {
            if flag.is_empty() {
                return Ok(map.get(&key).cloned().map(Data::Scalar));
            }
            if matches!(flag, "k" | "K") {
                let mut selected = BTreeMap::new();
                for (k, v) in map.iter() {
                    let hit = if pattern::plain(k) {
                        k == &key
                    } else {
                        self.compile_pattern(k).is_ok_and(|pat| pat.matches(&key))
                    };
                    if hit {
                        selected.insert(k.clone(), v.clone());
                        if flag == "k" {
                            break;
                        }
                    }
                }
                return Ok(Some(Data::association(selected)));
            }
            let pattern = self.compile_pattern(&key)?;
            if flag.eq_ignore_ascii_case("r") {
                let mut selected = BTreeMap::new();
                for (k, v) in Arc::unwrap_or_clone(map) {
                    if pattern.matches(&v) {
                        selected.insert(k, v);
                        if flag == "r" {
                            break;
                        }
                    }
                }
                return Ok((!selected.is_empty()).then_some(Data::association(selected)));
            }
            let mut found = vec![];
            for (field, _) in Arc::unwrap_or_clone(map) {
                if pattern.matches(&field) {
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
            let mut key = key;
            if scalar && endpoint {
                key.insert(0, b'*');
            } else if scalar {
                key.push(b'*');
            }
            let pattern = self.compile_pattern(&key)?;
            let count = match flags.count {
                Some(expr) => self.math(expr)?.integer(),
                None => 1,
            };
            let reverse = matches!(flag, "I" | "R") ^ (count < 0);
            let skip = count.unsigned_abs().max(1) - 1;
            let len = fields.len() as i64;
            let start = match flags.begin {
                Some(expr) => match self.math(expr)?.integer() {
                    n if n < 0 => len.saturating_add(n),
                    n => (n - 1).max(0),
                },
                None if reverse => len - 1,
                None => 0,
            };
            let test = |&i: &usize| {
                if scalar && endpoint {
                    pattern.matches(&fields[..=i].concat())
                } else if scalar {
                    pattern.matches(&fields[i..].concat())
                } else {
                    pattern.matches(&fields[i])
                }
            };
            let found = if reverse {
                (0..start.saturating_add(1).clamp(0, len) as usize)
                    .rev()
                    .filter(test)
                    .nth(skip as usize)
            } else {
                (start.clamp(0, len) as usize..fields.len())
                    .filter(test)
                    .nth(skip as usize)
            };
            let found = found.or_else(|| {
                (flag == "R"
                    && self.options.contains_id(opt!("kshzerosubscript"))
                    && !fields.is_empty())
                .then_some(0)
            });
            return Ok(if index_only || flag.eq_ignore_ascii_case("i") {
                Some(Data::Scalar(
                    found
                        .map_or(if reverse { 0 } else { fields.len() + 1 }, |i| i + 1)
                        .to_string()
                        .into_bytes(),
                ))
            } else {
                found.map(|i| Data::Scalar(fields[i].clone()))
            });
        }
        let (first, last) = self.indices(&String::from_utf8_lossy(&key), fields.len())?;
        if subscript_range(sub).is_none() {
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

pub(super) fn declaration_word(bytes: &[u8]) -> Vec<u8> {
    if !bytes.is_empty()
        && bytes
            .iter()
            .all(|b| !b.is_ascii_control() && !b" \t\n\\'\"`$*?[](){}|;&<>!#~^=".contains(b))
    {
        return bytes.to_vec();
    }
    if bytes == b"'" {
        return b"\\'".into();
    }
    let mut out = vec![b'\''];
    for &b in bytes {
        if b == b'\'' {
            out.extend(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}
impl Parameter {
    fn expanded_value(&self) -> Data {
        let Data::Scalar(raw) = &self.data else {
            return self.data.clone();
        };
        let mut value = raw.clone();
        if let Some(Justification { left, zero, width }) = self.justification {
            let chars = characters(raw);
            let width = if width == 0 { chars.len() } else { width };
            if left {
                let skip = chars
                    .iter()
                    .take_while(|c| {
                        if zero {
                            c.as_slice() == b"0"
                        } else {
                            matches!(c.as_slice(), b" " | b"\t")
                        }
                    })
                    .count();
                let keep = width.min(chars.len() - skip);
                value = chars[skip..skip + keep].concat();
                value.extend(std::iter::repeat_n(b' ', width - keep));
            } else if chars.len() > width {
                value = chars[chars.len() - width..].concat();
            } else if chars.len() < width {
                let mut prefix = 0;
                if zero {
                    prefix = raw.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
                    if !matches!(self.number, Numeric::None) && raw.get(prefix) == Some(&b'-') {
                        prefix += 1;
                    }
                    if matches!(self.number, Numeric::Integer(_)) {
                        if let Some(i) = raw.iter().position(|&b| b == b'#') {
                            prefix = i + 1;
                        } else if raw[prefix..].starts_with(b"0x") {
                            prefix += 2;
                        }
                    }
                }
                let zero = zero
                    && raw.get(prefix).is_some_and(|b| {
                        b.is_ascii_digit() || !matches!(self.number, Numeric::None)
                    });
                value.splice(
                    prefix..prefix,
                    std::iter::repeat_n(if zero { b'0' } else { b' ' }, width - chars.len()),
                );
            }
        }
        if let Some(upper) = self.case {
            let text = String::from_utf8_lossy(&value);
            value = if upper {
                text.to_uppercase()
            } else {
                text.to_lowercase()
            }
            .into_bytes();
        }
        Data::Scalar(value)
    }
    pub fn type_description(&self, name: &str, local: bool) -> String {
        let mut words = vec![];
        match self.number {
            Numeric::Integer(base) => {
                words.push("integer".to_owned());
                if base != 10 {
                    words.push(base.to_string());
                }
            }
            Numeric::Fixed(_) | Numeric::Scientific(_) => words.push("float".to_owned()),
            Numeric::None => {}
        }
        for (enabled, attr) in [
            (matches!(self.data, Data::Array(_)), "array"),
            (matches!(self.data, Data::Association(_)), "association"),
            (local, "local"),
            (self.hide_special, "hide"),
            (self.case == Some(false), "lowercase"),
            (self.case == Some(true), "uppercase"),
            (self.readonly, "readonly"),
            (
                self.exported && (local || !matches!(self.data, Data::Scalar(_))),
                "exported",
            ),
            (self.unique, "unique"),
            (self.tagged, "tagged"),
            (self.tied_to.is_some(), "tied"),
            (self.reference_depth.is_some(), "nameref"),
        ] {
            if enabled {
                words.push(attr.into());
            }
        }
        if let Some(j) = self.justification {
            if j.left || !j.zero {
                words.push(format!(
                    "{} justified {}",
                    if j.left { "left" } else { "right" },
                    j.width
                ));
            }
            if j.zero {
                words.push(format!("zero filled {}", j.width));
            }
        }
        if let Some((other, _)) = &self.tied_to {
            words.push(other.clone());
        }
        words.push(name.into());
        words.join(" ")
    }
    pub fn declaration(
        &self,
        name: &str,
        one_per_line: bool,
        command: &str,
        peer: Option<&Parameter>,
    ) -> Vec<u8> {
        let mut flags = String::new();
        match self.data {
            Data::Array(_) => flags.push('a'),
            Data::Association(_) => flags.push('A'),
            _ => {}
        }
        if self.reference_depth.is_some() {
            flags.push('n');
        }
        if self.readonly && command != "readonly" {
            flags.push('r');
        }
        if let Some(case) = self.case {
            flags.push(if case { 'u' } else { 'l' });
        }
        if self.hide_special {
            flags.push('h');
        }
        if self.hide_value {
            flags.push('H');
        }
        if self.tagged {
            flags.push('t');
        }
        if self.unique {
            flags.push('U');
        }
        if self.exported && command != "export" {
            flags.push('x');
        }
        if peer.is_some() {
            flags.push('T');
        }
        match self.number {
            Numeric::Integer(base) => {
                flags.push('i');
                if base != 10 {
                    flags.push_str(&base.to_string());
                }
            }
            Numeric::Fixed(_) => flags.push('F'),
            Numeric::Scientific(_) => flags.push('E'),
            _ => {}
        }
        let mut out = command.as_bytes().to_vec();
        out.push(b' ');
        if let Some(j) = self.justification {
            out.push(b'-');
            if matches!(self.number, Numeric::Fixed(_) | Numeric::Scientific(_)) {
                out.push(flags.pop().unwrap() as u8);
            }
            if j.left {
                out.push(b'L');
            }
            if j.zero || !j.left {
                out.push(if j.zero { b'Z' } else { b'R' });
            }
            out.extend(format!("{} ", j.width).bytes());
        }
        if !flags.is_empty() {
            out.push(b'-');
            out.extend(flags.bytes());
            out.push(b' ');
        }
        if let (Some(other), Some((peer_name, sep))) = (peer, &self.tied_to) {
            let (scalar, array_name, array) = if matches!(self.data, Data::Array(_)) {
                (peer_name.as_str(), name, self)
            } else {
                (name, peer_name.as_str(), other)
            };
            out.extend(scalar.bytes());
            out.push(b' ');
            out.extend(array.assignment_text(array_name, one_per_line, false));
            if *sep != b':' {
                out.push(b' ');
                out.extend(declaration_word(if *sep == 0 {
                    &[]
                } else {
                    std::slice::from_ref(sep)
                }));
            }
        } else {
            out.extend(self.assignment_text(name, one_per_line, false));
        }
        out
    }
    pub fn assignment_text(&self, name: &str, one_per_line: bool, display: bool) -> Vec<u8> {
        let mut out = name.as_bytes().to_vec();
        if self.unset {
            return out;
        }
        out.push(b'=');
        if matches!(self.number, Numeric::Integer(_))
            && let Some(n) = self.numeric_value
        {
            out.extend(n.integer().to_string().bytes());
            return out;
        }
        let word = |v: &[u8]| {
            if display && v.contains(&0) {
                return expansion::dollar_quote(v, true);
            }
            let quoted = declaration_word(v);
            if !display {
                return quoted;
            }
            let mut text = vec![];
            for b in quoted {
                match b {
                    b'\t' => text.extend(b"\\t"),
                    b'\n' => text.extend(b"\\n"),
                    127 => text.extend(b"^?"),
                    0..32 => text.extend([b'^', b + 64]),
                    _ => text.push(b),
                }
            }
            text
        };
        let items = match &self.data {
            Data::Scalar(v) => {
                out.extend(word(v));
                return out;
            }
            Data::Array(v) => v.iter().map(|v| word(v)).collect::<Vec<_>>(),
            Data::Association(map) => {
                let mut items: Vec<_> = map.iter().collect();
                if display {
                    items.sort_by_key(|(k, _)| k.first().is_some_and(u8::is_ascii_control));
                }
                items
                    .into_iter()
                    .map(|(k, v)| [&b"["[..], &word(k), b"]=", &word(v)].concat())
                    .collect()
            }
        };
        out.push(b'(');
        for item in &items {
            out.extend(if one_per_line { &b"\n  "[..] } else { b" " });
            out.extend(item);
        }
        if !items.is_empty() {
            out.push(if one_per_line { b'\n' } else { b' ' });
        }
        out.push(b')');
        out
    }
}
