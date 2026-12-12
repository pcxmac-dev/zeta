//! Filename generation follows zsh Src/glob.c. Paul Falstad's notice applies (LICENSE.md).
use super::{
    Data, Descriptors, Fault, Result, Shell,
    pattern::{Flags, Pattern},
    word,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Default)]
pub(super) struct Group {
    matched: bool,
    missed: bool,
    budget: ScanBudget,
}

struct ScanBudget {
    visits: usize,
    pending: usize,
    retained: usize,
    results: usize,
}

impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            visits: 1_000_000,
            pending: 64 * 1024 * 1024,
            retained: 64 * 1024 * 1024,
            results: 100_000,
        }
    }
}

fn charge(remaining: &mut usize, amount: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(amount)
        .ok_or_else(|| Fault::error("glob expansion too large"))?;
    Ok(())
}

impl ScanBudget {
    fn enqueue(&mut self, todo: &mut Vec<Cursor>, cursor: Cursor) -> Result<()> {
        charge(&mut self.visits, 1)?;
        charge(&mut self.pending, cursor.size())?;
        todo.push(cursor);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn recursive_globs_limit_work_before_result_selection() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("b.txt"), b"").unwrap();
    fs::write(sub.join("a.txt"), b"").unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let mut out = vec![];
    let pattern = b"**/*.txt([1])";
    for budget in [
        ScanBudget {
            visits: 1,
            ..Default::default()
        },
        ScanBudget {
            pending: 1,
            ..Default::default()
        },
        ScanBudget {
            retained: 1,
            ..Default::default()
        },
        ScanBudget {
            results: 1,
            ..Default::default()
        },
    ] {
        let mut group = Group {
            budget,
            ..Default::default()
        };
        let error = session
            .shell
            .generate(
                pattern.to_vec(),
                pattern.to_vec(),
                &mut group,
                &mut out,
                &fds,
            )
            .unwrap_err();
        assert_eq!(error.message, "glob expansion too large");
        assert!(out.is_empty());
    }
    let mut group = Group::default();
    group.budget.results = 2;
    let pattern = b"**/*.txt";
    session
        .shell
        .generate(
            pattern.to_vec(),
            pattern.to_vec(),
            &mut group,
            &mut out,
            &fds,
        )
        .unwrap();
    assert_eq!(out, [b"sub/a.txt", b"sub/b.txt"]);
}
impl Group {
    pub fn finish(self) -> Result<()> {
        if self.missed && !self.matched {
            Err(Fault::error("no match"))
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
struct Qualifiers {
    access: Vec<(u8, u32, bool)>,
    types: Vec<(u8, bool)>,
    null: bool,
    dots: bool,
    by_time: bool,
    reverse_sort: bool,
    mark_dirs: bool,
    before: Vec<Vec<u8>>,
    after: Vec<Vec<u8>>,
    follow_links: bool,
    alternatives: Vec<Qualifiers>,
    sizes: Vec<(std::cmp::Ordering, u64, bool)>,
    subscript: Option<String>,
    modifiers: Vec<Modifier>,
    tests: Vec<(Vec<u8>, bool)>,
}

enum Modifier {
    Path(u8),
    Substitute(super::modifiers::Substitution),
}

fn unquote(s: &[u8]) -> Vec<u8> {
    let mut iter = s.iter().copied();
    let mut out = vec![];
    while let Some(c) = iter.next() {
        out.push(if c == b'\\' {
            iter.next().unwrap_or(c)
        } else {
            c
        });
    }
    out
}

// Only a final, unescaped parenthesis pair without alternation or nested
// groups is a bare qualifier. Slash inside the pair is a file-type test.
fn qualifier_start(s: &[u8], bare: bool, extended: bool, ksh: bool) -> Option<usize> {
    let mut open = None;
    let mut nested = 0;
    let mut explicit = false;
    let mut ksh_operator = false;
    let mut escaped = false;
    for (i, &b) in s.iter().enumerate() {
        if escaped {
            escaped = false;
            ksh_operator = false;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'(' if explicit => nested += 1,
            b'(' => {
                open = (!ksh_operator).then_some(i);
                explicit = extended && s[i + 1..].starts_with(b"#q");
            }
            b')' if nested > 0 => nested -= 1,
            b'|' if explicit => {}
            b'|' => open = None,
            b')' if i + 1 == s.len() => {
                return open.filter(|&j| {
                    bare && s[j + 1] != b'#' || extended && s[j + 1..].starts_with(b"#q")
                });
            }
            b')' => {
                open = None;
                explicit = false;
            }
            _ => {}
        }
        ksh_operator = ksh && b"@+!?*".contains(&b);
    }
    None
}
impl Qualifiers {
    fn parse(mut s: &[u8], mut dots: bool, mut null: bool) -> Result<Self> {
        let mut q = Self::default();
        let mut negate = false;
        let mut alternatives = vec![];
        let mut mark_dirs = false;
        let mut by_time = false;
        let mut reverse_sort = false;
        while let Some((&b, rest)) = s.split_first() {
            s = rest;
            match b {
                b',' => {
                    alternatives.push(std::mem::take(&mut q));
                    negate = false;
                }
                b'.' | b'/' | b'@' | b'*' | b'F' => q.types.push((b, negate)),
                b'-' => q.follow_links = !q.follow_links,
                b'M' => mark_dirs = !negate,
                b'N' => null = !negate,
                b'e' | b'P' => {
                    let (&open, tail) = s
                        .split_first()
                        .ok_or_else(|| Fault::error("missing end of string"))?;
                    let close = match open {
                        b'(' => b')',
                        b'[' => b']',
                        b'{' => b'}',
                        b'<' => b'>',
                        b => b,
                    };
                    let end = tail
                        .iter()
                        .position(|&b| b == close)
                        .ok_or_else(|| Fault::error("missing end of string"))?;
                    let word = tail[..end].to_vec();
                    if b == b'e' {
                        q.tests.push((word, negate));
                    } else if negate {
                        q.after.push(word);
                    } else {
                        q.before.push(word);
                    }
                    s = &tail[end + 1..];
                }
                b'^' => negate = !negate,
                b'o' if s.starts_with(b"N") => s = &s[1..],
                b'u' | b'g' => {
                    let id = if s.starts_with(b":") {
                        let end = s[1..]
                            .iter()
                            .position(|&c| c == b':')
                            .ok_or_else(|| Fault::error("unterminated owner qualifier"))?
                            + 1;
                        let id = super::platform::identity_name(&s[1..end], b == b'g');
                        s = &s[end + 1..];
                        id.unwrap_or(u32::MAX)
                    } else {
                        let len = s.iter().take_while(|c| c.is_ascii_digit()).count();
                        let id = std::str::from_utf8(&s[..len])
                            .ok()
                            .and_then(|v| v.parse().ok())
                            .ok_or_else(|| Fault::error("invalid owner qualifier"))?;
                        s = &s[len..];
                        id
                    };
                    q.access.push((b, id, negate));
                }
                b'f' if s.starts_with(b":") => {
                    let end = s[1..]
                        .iter()
                        .position(|&c| c == b':')
                        .ok_or_else(|| Fault::error("unterminated mode qualifier"))?
                        + 1;
                    let mode = &s[1..end];
                    let sep = mode
                        .iter()
                        .position(|&c| c == b'+')
                        .ok_or_else(|| Fault::error("invalid mode qualifier"))?;
                    let (class, bits) = (&mode[..sep], &mode[sep + 1..]);
                    let mut mask = 0;
                    for c in class {
                        let shift = match c {
                            b'u' => 6,
                            b'g' => 3,
                            b'o' => 0,
                            _ => return Err(Fault::error("invalid permission class")),
                        };
                        for p in bits {
                            mask |= match p {
                                b'r' => 4 << shift,
                                b'w' => 2 << shift,
                                b'x' => 1 << shift,
                                b's' if *c == b'g' => 0o2000,
                                b's' if *c == b'u' => 0o4000,
                                _ => return Err(Fault::error("invalid permission")),
                            };
                        }
                    }
                    q.access.push((b, mask, negate));
                    s = &s[end + 1..];
                }
                b'D' => dots = !negate,
                b'o' if s.starts_with(b"n") || s.starts_with(b"m") => {
                    by_time = s[0] == b'm';
                    reverse_sort = negate;
                    s = &s[1..];
                }
                b'L' => {
                    let comparison = match s.first() {
                        Some(b'+') => std::cmp::Ordering::Greater,
                        Some(b'-') => std::cmp::Ordering::Less,
                        _ => std::cmp::Ordering::Equal,
                    };
                    if comparison != std::cmp::Ordering::Equal {
                        s = &s[1..];
                    }
                    let len = s.iter().take_while(|c| c.is_ascii_digit()).count();
                    q.sizes.push((
                        comparison,
                        std::str::from_utf8(&s[..len])
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(|| Fault::error("invalid size qualifier"))?,
                        negate,
                    ));
                    s = &s[len..];
                }
                b'[' => {
                    let end = s
                        .iter()
                        .position(|&c| c == b']')
                        .ok_or_else(|| Fault::error("invalid glob subscript"))?;
                    q.subscript = Some(
                        std::str::from_utf8(&s[..end])
                            .map_err(|_| Fault::error("invalid glob subscript"))?
                            .to_owned(),
                    );
                    s = &s[end + 1..];
                }
                b':' if s.starts_with(b"s") || s.starts_with(b"gs") || s.starts_with(b"fs") => {
                    let raw = zeta_parse::decode_source(s);
                    let (sub, tail) = super::modifiers::Substitution::parse(&raw)?;
                    let used = raw[..raw.len() - tail.len()].chars().count();
                    s = match raw.encoding() {
                        zeta_lex::SourceEncoding::SingleByte => &s[used..],
                        zeta_lex::SourceEncoding::Utf8 => &s[raw.len() - tail.len()..],
                    };
                    q.modifiers.push(Modifier::Substitute(sub));
                }
                b':' if s.first().is_some_and(|c| b"threP".contains(c)) => {
                    q.modifiers.push(Modifier::Path(s[0]));
                    s = &s[1..];
                }
                _ => {
                    return Err(Fault::error(format!(
                        "unknown file attribute: {}",
                        char::from(b)
                    )));
                }
            }
        }
        if !alternatives.is_empty() {
            alternatives.push(std::mem::take(&mut q));
            for group in &mut alternatives {
                if group.subscript.is_some() {
                    q.subscript = group.subscript.take();
                }
                q.modifiers.append(&mut group.modifiers);
                q.before.append(&mut group.before);
                q.after.append(&mut group.after);
            }
            q.alternatives = alternatives;
        }
        q.dots = dots;
        q.null = null;
        q.mark_dirs = mark_dirs;
        q.by_time = by_time;
        q.reverse_sort = reverse_sort;
        Ok(q)
    }
    fn accepts(
        &self,
        path: &Path,
        meta: &fs::Metadata,
        _shell: &Shell<'_>,
        access: &mut [Option<(u32, u32, u32)>; 2],
    ) -> Result<bool> {
        let followed;
        let meta = if self.follow_links && meta.is_symlink() {
            let Ok(target) = fs::metadata(path) else {
                return Ok(false);
            };
            followed = target;
            &followed
        } else {
            meta
        };
        if !self.access.is_empty() {
            let slot = &mut access[usize::from(self.follow_links)];
            let (uid, gid, mode) = match *slot {
                Some(value) => value,
                None => {
                    let value = super::platform::file_access(path, meta, self.follow_links)?;
                    *slot = Some(value);
                    value
                }
            };
            for &(kind, value, negate) in &self.access {
                if (match kind {
                    b'u' => uid == value,
                    b'g' => gid == value,
                    _ => mode & value == value,
                }) == negate
                {
                    return Ok(false);
                }
            }
        }
        Ok(self
            .sizes
            .iter()
            .all(|&(cmp, n, negate)| (meta.len().cmp(&n) == cmp) != negate)
            && self.types.iter().all(|&(b, negate)| {
                (match b {
                    b'.' => meta.is_file(),
                    b'/' => meta.is_dir(),
                    b'@' => meta.is_symlink(),
                    b'F' => {
                        meta.is_dir()
                            && fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
                    }
                    b'*' => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            meta.is_file() && meta.permissions().mode() & 0o111 != 0
                        }
                        #[cfg(windows)]
                        {
                            meta.is_file() && super::platform::executable(path, &_shell.environment)
                        }
                    }
                    _ => false,
                }) != negate
            }))
    }
}
fn modify(
    mut name: Vec<u8>,
    mods: &[Modifier],
    shell: &mut Shell<'_>,
    fds: &Descriptors,
) -> Result<Vec<u8>> {
    for modifier in mods {
        let m = match modifier {
            Modifier::Path(m) => m,
            Modifier::Substitute(sub) => {
                sub.apply(shell, std::slice::from_mut(&mut name), fds, true)?;
                continue;
            }
        };
        while name.len() > 1 && name.ends_with(b"/") {
            name.pop();
        }
        let tail = name.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
        let dot = name[tail..]
            .iter()
            .rposition(|&b| b == b'.')
            .map(|i| i + tail);
        match m {
            b'P' => {
                name = word::directory_bytes(&super::platform::physical_path(
                    &shell.cwd.join(word::native(&name)?),
                )?)
            }
            b't' => {
                name.drain(..tail);
            }
            b'h' => {
                if tail == 0 {
                    name = b".".to_vec();
                } else {
                    name.truncate((tail - 1).max(1));
                }
            }
            b'r' => {
                if let Some(i) = dot {
                    name.truncate(i);
                }
            }
            b'e' => {
                name = dot.map_or_else(Vec::new, |i| name[i + 1..].to_vec());
            }
            _ => unreachable!(),
        }
    }
    Ok(name)
}

// Compare digit runs as integers without overflowing on long filenames.
fn numeric_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let lexical = a.cmp(b);
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let start = a[..common]
        .iter()
        .rposition(|c| !c.is_ascii_digit())
        .map_or(0, |i| i + 1);
    let digits = |s: &[u8]| {
        let end = s[start..].iter().take_while(|c| c.is_ascii_digit()).count() + start;
        let significant = s[start..end]
            .iter()
            .position(|c| *c != b'0')
            .map_or(end, |i| start + i);
        significant..end
    };
    if !a.get(start).is_some_and(u8::is_ascii_digit)
        || !b.get(start).is_some_and(u8::is_ascii_digit)
    {
        return lexical;
    }
    let x = digits(a);
    let y = digits(b);
    x.len()
        .cmp(&y.len())
        .then_with(|| a[x].cmp(&b[y]))
        .then(lexical)
}

pub(super) fn magic(s: &[u8], extended: bool) -> bool {
    let mut iter = s.iter().copied().enumerate();
    while let Some((i, c)) = iter.next() {
        if c == b'\\' {
            iter.next();
        } else if b"*?[(".contains(&c)
            || c == b'<' && zeta_lex::numeric_glob_len(&s[i..]).is_some()
            || extended && (b"#^".contains(&c) || c == b'~' && i > 0 && i + 1 < s.len())
        {
            return true;
        }
    }
    false
}
// An exclusion after the path matches its complete spelling, including slashes.
fn exclusions(source: &[u8], extended: bool) -> Vec<&[u8]> {
    if !extended {
        return vec![source];
    }
    let mut parts = vec![];
    let (mut start, mut depth, mut class) = (0, 0usize, false);
    let mut bytes = source.iter().copied().enumerate();
    while let Some((i, b)) = bytes.next() {
        match b {
            b'\\' => {
                bytes.next();
            }
            b']' if class => class = false,
            _ if class => {}
            b'[' => class = true,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'~' if depth == 0 && i > start && i + 1 < source.len() => {
                parts.push(&source[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&source[start..]);
    parts
}
enum Segment {
    Literal(Vec<u8>),
    Wild(Pattern),
    Recursive(bool),
}

enum ScanError {
    Pattern(Fault),
    Other(Fault),
}

type GlobMatch = (Vec<u8>, Option<SystemTime>);

impl From<Fault> for ScanError {
    fn from(error: Fault) -> Self {
        Self::Other(error)
    }
}

#[derive(Clone)]
struct Cursor {
    path: PathBuf,
    name: Vec<u8>,
    segment: usize,
    ancestors: Vec<PathBuf>,
    #[cfg(windows)]
    metadata: Option<fs::Metadata>,
    edited: usize,
}
impl Cursor {
    fn size(&self) -> usize {
        size_of::<Self>()
            + self.path.capacity()
            + self.name.capacity()
            + self.ancestors.capacity() * size_of::<PathBuf>()
            + self.ancestors.iter().map(PathBuf::capacity).sum::<usize>()
    }

    fn child(&self, name: &[u8]) -> Result<Self> {
        let mut child = self.clone();
        child.path.push(word::native(name)?);
        if !child.name.is_empty()
            && !child.name.ends_with(b"/")
            && !(cfg!(windows) && child.name.len() == 2 && child.name[1] == b':')
        {
            child.name.push(b'/');
        }
        child.name.extend(name);
        Ok(child)
    }
}
fn hidden(entry: &fs::DirEntry) -> bool {
    let dot = entry.file_name().as_encoded_bytes().starts_with(b".");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        dot || entry.metadata().is_ok_and(|m| m.file_attributes() & 2 != 0)
    }
    #[cfg(unix)]
    dot
}

impl Shell<'_> {
    /// Receives the expanded bytes and their escaped pattern spelling. Only a
    /// syntactically active pattern contributes to CSH_NULL_GLOB's group.
    pub(super) fn generate(
        &mut self,
        bytes: Vec<u8>,
        source: Vec<u8>,
        group: &mut Group,
        out: &mut Vec<Vec<u8>>,
        fds: &Descriptors,
    ) -> Result<()> {
        let ext = self.options.contains("extendedglob");
        let start = qualifier_start(
            &source,
            self.options.contains("bareglobqual"),
            ext,
            self.options.contains("kshglob"),
        );
        if start.is_none() && !magic(&source, ext) {
            out.push(bytes);
            return Ok(());
        }
        let mut source = source.as_slice();
        let dots = self.options.contains("globdots");
        let null = self.options.contains("nullglob");
        let q = if let Some(start) = start {
            let spec = &source[start + 1..source.len() - 1];
            let q = Qualifiers::parse(
                &unquote(spec.strip_prefix(b"#q").unwrap_or(spec)),
                dots,
                null,
            )?;
            source = &source[..start];
            q
        } else {
            Qualifiers {
                dots,
                null,
                ..Qualifiers::default()
            }
        };
        let mut matches = match self.scan(source, &q, ext, fds, &mut group.budget) {
            Ok(matches) => matches,
            Err(ScanError::Pattern(_)) if !self.options.contains("badpattern") => {
                out.push(bytes);
                return Ok(());
            }
            Err(ScanError::Pattern(e) | ScanError::Other(e)) => return Err(e),
        };
        let numeric = self.options.contains("numericglobsort");
        matches.sort_by(|a, b| {
            let order = if q.by_time {
                b.1.cmp(&a.1)
            } else if numeric {
                numeric_cmp(&a.0, &b.0)
            } else {
                a.0.cmp(&b.0)
            };
            let order = if q.reverse_sort {
                order.reverse()
            } else {
                order
            };
            order.then_with(|| a.0.cmp(&b.0))
        });
        if matches.is_empty() {
            if q.null {
                return Ok(());
            }
            if self.options.contains("cshnullglob") {
                group.missed = true;
                return Ok(());
            }
            if self.options.contains("nomatch") {
                return Err(Fault::error(format!(
                    "no matches found: {}",
                    String::from_utf8_lossy(&bytes)
                )));
            }
            out.push(bytes);
        } else {
            group.matched = true;
            let range = if let Some(sub) = &q.subscript {
                let (first, last) = self.indices(sub, matches.len())?;
                let limit = matches.len() as i64;
                let start = first.clamp(0, limit) as usize;
                let end = last.saturating_add(1).clamp(start as i64, limit) as usize;
                start..end
            } else {
                0..matches.len()
            };
            // Qualifier words are multiplied by the selected range. Check the
            // entire batch before appending even its first argument.
            let extra = q.before.iter().chain(&q.after).map(Vec::len).sum::<usize>();
            charge(
                &mut group.budget.results,
                (q.before.len() + q.after.len()).saturating_mul(range.len()),
            )?;
            charge(
                &mut group.budget.retained,
                extra.saturating_mul(range.len()),
            )?;
            for (name, _) in matches.drain(range) {
                out.extend(q.before.iter().cloned());
                out.push(name);
                out.extend(q.after.iter().cloned());
            }
        }
        Ok(())
    }

    fn qualified_names(
        &mut self,
        group: &Qualifiers,
        name: &[u8],
        fds: &Descriptors,
    ) -> Result<Vec<Vec<u8>>> {
        let mut values = vec![name.to_vec()];
        for (code, negate) in &group.tests {
            if self
                .eval_context
                .iter()
                .filter(|s| *s == "globqual")
                .count()
                >= 16
            {
                return Err(Fault::error("glob qualifier nested too deeply"));
            }
            self.variables.remove("reply");
            self.environment.remove("reply");
            self.variables.remove("REPLY");
            self.assign("REPLY", Data::Scalar(name.into()), false, fds)?;
            let last = self.last;
            let jump = self.jump.take();
            self.eval_context.push("globqual".into());
            let result = self.evaluate(code, self.name, fds);
            self.eval_context.pop();
            self.last = last;
            if self.jump.is_none() || self.jump.is_some_and(super::Jump::is_expansion_error) {
                self.jump = jump;
            }
            if (result? == 0) == *negate {
                return Ok(vec![]);
            }
            values = self
                .get("reply")
                .or_else(|| self.get("REPLY"))
                .map_or_else(|| vec![name.into()], Data::fields);
        }
        Ok(values)
    }

    fn scan(
        &mut self,
        source: &[u8],
        q: &Qualifiers,
        ext: bool,
        fds: &Descriptors,
        budget: &mut ScanBudget,
    ) -> std::result::Result<Vec<GlobMatch>, ScanError> {
        let sections = exclusions(source, ext);
        let mut source = sections[0];
        let mut flags = Flags::filename();
        flags.ksh = self.options.contains("kshglob");
        flags.posix_identifiers = self.options.contains("posixidentifiers");
        // Flags before an absolute path apply from its root.
        if ext
            && source.starts_with(b"(#")
            && let Some(end) = source.windows(2).position(|s| s == b")/")
            && !source[..end].contains(&b')')
        {
            flags = Pattern::compile_in(&source[..=end], true, flags, Some(self))
                .map_err(ScanError::Pattern)?
                .flags;
            source = &source[end + 1..];
        }
        let mut prefix = vec![];
        if cfg!(windows)
            && source.len() >= 2
            && source[0].is_ascii_alphabetic()
            && source[1] == b':'
        {
            prefix.extend(&source[..2]);
            source = &source[2..];
        }
        let rooted = source.iter().take_while(|&&b| b == b'/').count();
        prefix.extend_from_slice(&source[..rooted]);
        let path = self.cwd.join(word::native(&prefix)?);
        let trailing = source.ends_with(b"/");
        let parts: Vec<_> = source[rooted..]
            .split(|&b| b == b'/')
            .filter(|s| !s.is_empty())
            .collect();
        let mut segments = vec![];
        for (i, part) in parts.iter().enumerate() {
            let segment = if (i + 1 < parts.len() || trailing) && matches!(*part, b"**" | b"***") {
                Segment::Recursive(*part == b"***")
            } else if magic(part, ext) || flags.scan_literals() {
                let pat = Pattern::compile_in(part, ext, flags, Some(self))
                    .map_err(ScanError::Pattern)?;
                flags = pat.flags;
                Segment::Wild(pat)
            } else {
                Segment::Literal(unquote(part))
            };
            segments.push(segment);
        }
        let except = sections[1..]
            .iter()
            .map(|s| Pattern::compile_in(s, ext, flags.exclusion(), Some(self)))
            .collect::<Result<Vec<_>>>()
            .map_err(ScanError::Pattern)?;
        let mut todo = vec![];
        budget.enqueue(
            &mut todo,
            Cursor {
                path,
                name: prefix,
                segment: 0,
                ancestors: vec![],
                #[cfg(windows)]
                metadata: None,
                edited: 0,
            },
        )?;
        let mut matches = vec![];
        let mut names = HashSet::new();
        'scan: while let Some(mut here) = todo.pop() {
            budget.pending += here.size();
            let Some(segment) = segments.get(here.segment) else {
                #[cfg(windows)]
                let metadata = here
                    .metadata
                    .take()
                    .map_or_else(|| fs::symlink_metadata(&here.path), Ok);
                #[cfg(unix)]
                let metadata = fs::symlink_metadata(&here.path);
                let Ok(meta) = metadata else {
                    continue;
                };
                if trailing && !here.path.is_dir() {
                    continue;
                }
                if (trailing || q.mark_dirs && here.path.is_dir()) && !here.name.ends_with(b"/") {
                    if here.name.is_empty() {
                        here.name.push(b'.');
                    }
                    here.name.push(b'/');
                }
                for (p, pat) in except.iter().zip(&sections[1..]) {
                    let candidate = if cfg!(windows)
                        && pat.starts_with(b"/")
                        && here.name.get(1) == Some(&b':')
                    {
                        &here.name[2..]
                    } else {
                        &here.name
                    };
                    if p.filename_match(candidate, 0, false)?.is_some() {
                        continue 'scan;
                    }
                }
                if names.contains(&here.name) {
                    continue;
                }
                charge(&mut budget.retained, here.name.len() + size_of::<Vec<u8>>())?;
                names.insert(here.name.clone());
                let groups = if q.alternatives.is_empty() {
                    std::slice::from_ref(q)
                } else {
                    &q.alternatives
                };
                let mut access = [None; 2];
                for group in groups {
                    if group.accepts(&here.path, &meta, self, &mut access)? {
                        let values = self.qualified_names(group, &here.name, fds)?;
                        if values.is_empty() {
                            // A user qualifier may have changed the candidate's permissions.
                            access = [None; 2];
                            continue;
                        }
                        for value in values {
                            charge(&mut budget.results, 1)?;
                            let name = modify(value, &q.modifiers, self, fds)?;
                            charge(
                                &mut budget.retained,
                                name.capacity() + size_of::<GlobMatch>(),
                            )?;
                            matches.push((
                                name,
                                if q.by_time {
                                    meta.modified().ok()
                                } else {
                                    None
                                },
                            ));
                        }
                        break;
                    }
                }
                continue;
            };
            if let Segment::Literal(name) = segment {
                let mut child = here.child(name)?;
                child.segment += 1;
                child.ancestors.clear();
                budget.enqueue(&mut todo, child)?;
                continue;
            }
            let recursive = matches!(segment, Segment::Recursive(_));
            if recursive {
                if matches!(segment, Segment::Recursive(true)) {
                    let Ok(real) = here.path.canonicalize() else {
                        continue;
                    };
                    if here.ancestors.contains(&real) {
                        continue;
                    }
                    here.ancestors.push(real);
                }
                let mut next = here.clone();
                next.segment += 1;
                next.ancestors.clear();
                budget.enqueue(&mut todo, next)?;
            }
            let Ok(entries) = fs::read_dir(&here.path) else {
                continue;
            };
            for entry in entries {
                charge(&mut budget.visits, 1)?;
                let Ok(entry) = entry else { continue };
                let name = entry.file_name();
                let dot = !q.dots && name.as_encoded_bytes().starts_with(b".");
                if !q.dots && hidden(&entry) && (recursive || !dot) {
                    continue;
                }
                let mut edited = here.edited;
                match segment {
                    Segment::Recursive(follow) => {
                        let directory = if *follow {
                            entry.path().is_dir()
                        } else {
                            entry.file_type().is_ok_and(|t| t.is_dir())
                        };
                        if !directory {
                            continue;
                        }
                    }
                    Segment::Wild(pat) => {
                        let Some(cost) =
                            pat.filename_match(name.as_encoded_bytes(), edited, dot)?
                        else {
                            continue;
                        };
                        edited = cost;
                    }
                    _ => {}
                }
                let mut child = here.child(name.as_encoded_bytes())?;
                child.edited = edited;
                if !recursive {
                    child.segment += 1;
                    #[cfg(windows)]
                    if child.segment == segments.len() {
                        child.metadata = entry.metadata().ok();
                    }
                }
                budget.enqueue(&mut todo, child)?;
            }
        }
        Ok(matches)
    }
}
