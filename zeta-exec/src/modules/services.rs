// Public interfaces of zsh's parameter, system, datetime, mathfunc and
// langinfo modules. The per-file upstream notices are in LICENSE.md.
use super::*;
use arithmetic::Number;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn format_time(format: &[u8], sec: u64, ns: u64, utc: bool) -> Result<String> {
    let stamp = sec;
    let t = platform::calendar_time(sec, utc).ok_or_else(|| Fault::error("invalid timestamp"))?;
    let (year, month, day, hour, min, sec) = (
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
    );
    let mut chars = String::from_utf8_lossy(format)
        .into_owned()
        .chars()
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let mut s = String::new();
    while let Some(c) = chars.next() {
        if c != '%' {
            s.push(c);
            continue;
        }
        let strip = chars.next_if_eq(&'-').is_some();
        let Some(c) = chars.next() else {
            s.push('%');
            break;
        };
        let value = match c {
            '%' => "%".into(),
            'Y' => format!("{year:04}"),
            'y' => format!("{:02}", year % 100),
            'm' => format!("{month:02}"),
            'd' => format!("{day:02}"),
            'H' => format!("{hour:02}"),
            'M' => format!("{min:02}"),
            'S' => format!("{sec:02}"),
            'x' => format!("{month:02}/{day:02}/{:02}", year % 100),
            'T' | 'X' => format!("{hour:02}:{min:02}:{sec:02}"),
            'F' => format!("{year:04}-{month:02}-{day:02}"),
            'e' => format!("{day:2}"),
            'k' => format!("{hour:2}"),
            'C' => format!("{:02}", year / 100),
            'D' => format!("{month:02}/{day:02}/{:02}", year % 100),
            'R' => format!("{hour:02}:{min:02}"),
            'r' => format!(
                "{:02}:{min:02}:{sec:02} {}",
                (hour + 11) % 12 + 1,
                if hour < 12 { "AM" } else { "PM" }
            ),
            'u' => (1 + (t.tm_wday + 6) % 7).to_string(),
            'n' => "\n".into(),
            't' => "\t".into(),
            's' => stamp.to_string(),
            'z' if utc => "+0000".into(),
            'Z' if utc => "UTC".into(),
            'a' => ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][t.tm_wday as usize].into(),
            'A' => [
                "Sunday",
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
            ][t.tm_wday as usize]
                .into(),
            'b' | 'h' => [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ][t.tm_mon as usize]
                .into(),
            'p' => {
                if hour < 12 {
                    "AM".into()
                } else {
                    "PM".into()
                }
            }
            'l' => format!("{:2}", (hour + 11) % 12 + 1),
            'I' => format!("{:02}", (hour + 11) % 12 + 1),
            '.' => format!("{:03}", ns / 1_000_000),
            'f' => day.to_string(),
            'K' => hour.to_string(),
            'L' => ((hour + 11) % 12 + 1).to_string(),
            'N' => format!("{ns:09}"),
            '1'..='9' if chars.next_if_eq(&'.').is_some() => {
                format!("{ns:09}")[..c.to_digit(10).unwrap() as usize].into()
            }
            _ => platform::calendar_field(&t, c).unwrap_or_else(|| format!("%{c}")),
        };
        if strip && matches!(c, 'd' | 'e' | 'm' | 'H' | 'k' | 'l' | 'M' | 'S' | 'y') {
            let digits = value.trim_start_matches([' ', '0']);
            s.push_str(if digits.is_empty() { "0" } else { digits });
        } else {
            s.push_str(&value);
        }
    }

    Ok(s)
}

fn now() -> std::time::Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
fn scalar(s: impl ToString) -> Data {
    Data::Scalar(s.to_string().into_bytes())
}
fn assoc<'a>(values: impl Iterator<Item = (&'a str, &'a str)>) -> Data {
    Data::Association(
        values
            .map(|(k, v)| (k.as_bytes().into(), v.as_bytes().into()))
            .collect(),
    )
}

// The compiled terminfo header has six little-endian 16-bit fields.
// The wide-number format changes only the width of numeric capabilities.
fn compiled_caps(data: &[u8]) -> Option<BTreeMap<Vec<u8>, Vec<u8>>> {
    let short = |i: usize| Some(u16::from_le_bytes(data.get(i..i + 2)?.try_into().ok()?));
    let width = match short(0)? {
        0x11a => 2,
        0x21e => 4,
        _ => return None,
    };
    let names = usize::from(short(2)?);
    let booleans = usize::from(short(4)?);
    let numbers = usize::from(short(6)?);
    let strings = usize::from(short(8)?);
    let table_len = usize::from(short(10)?);
    let start = (12 + names + booleans).next_multiple_of(2);
    let offsets = start + numbers * width;
    let base = offsets + 2 * strings;
    let table = data.get(base..base + table_len)?;
    let mut caps = BTreeMap::new();
    for (i, name) in [
        (1, "bel"),
        (2, "cr"),
        (5, "clear"),
        (6, "el"),
        (7, "ed"),
        (11, "cud1"),
        (12, "home"),
        (13, "civis"),
        (14, "cub1"),
        (16, "cnorm"),
        (17, "cuf1"),
        (19, "cuu1"),
        (20, "cvvis"),
        (59, "kdch1"),
        (61, "kcud1"),
        (76, "khome"),
        (77, "kich1"),
        (79, "kcub1"),
        (81, "knp"),
        (82, "kpp"),
        (83, "kcuf1"),
        (87, "kcuu1"),
        (164, "kend"),
        (26, "blink"),
        (27, "bold"),
        (34, "smso"),
        (35, "smul"),
        (39, "sgr0"),
        (43, "rmso"),
        (44, "rmul"),
    ] {
        if i >= strings {
            continue;
        }
        let offset = short(offsets + 2 * i)?;
        if offset >= 0xfffe {
            continue;
        }
        let bytes = table.get(usize::from(offset)..)?;
        let end = bytes.iter().position(|c| *c == 0)?;
        caps.insert(name.as_bytes().into(), bytes[..end].into());
    }
    Some(caps)
}

const SPECIAL_PARAMETERS: &[&str] = &[
    "PWD",
    "OLDPWD",
    "HISTCMD",
    "ZSH_SUBSHELL",
    "ZSH_EVAL_CONTEXT",
    "zsh_eval_context",
    "HISTSIZE",
    "SAVEHIST",
    "SECONDS",
    "RANDOM",
    "LINENO",
    "path",
    "fpath",
    "argv",
    "pipestatus",
];

pub(crate) struct CommandCache {
    path: Option<OsString>,
    extensions: Option<OsString>,
    relative_to: Option<PathBuf>,
    paths: Arc<BTreeMap<Vec<u8>, Vec<u8>>>,
}

impl Shell<'_> {
    pub(crate) fn parameter_names(&self) -> BTreeSet<&str> {
        self.variables
            .keys()
            .map(String::as_str)
            .chain(self.environment.names())
            .chain(SPECIAL_PARAMETERS.iter().copied())
            .collect()
    }
    pub(crate) fn command_paths(&self) -> Arc<BTreeMap<Vec<u8>, Vec<u8>>> {
        let path = self.environment.get("PATH");
        let extensions = self.environment.get("PATHEXT");
        let mut cache = self.command_cache.lock().unwrap();
        if let Some(cached) = cache.as_ref()
            && cached.path.as_deref() == path
            && cached.extensions.as_deref() == extensions
            && cached
                .relative_to
                .as_ref()
                .is_none_or(|dir| dir == &self.cwd)
        {
            return cached.paths.clone();
        }
        key_span!("scan", b"PATH");
        let paths = Arc::new(self.scan_command_paths());
        *cache = Some(CommandCache {
            path: path.map(OsString::from),
            extensions: extensions.map(OsString::from),
            relative_to: self
                .environment
                .search_path()
                .any(|dir| dir.is_relative())
                .then(|| self.cwd.clone()),
            paths: paths.clone(),
        });
        paths
    }
    fn scan_command_paths(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let mut paths = BTreeMap::new();
        #[cfg(windows)]
        let extensions = self
            .environment
            .get("PATHEXT")
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD")
            .split(';')
            .map(|ext| ext.trim_start_matches('.'))
            .collect::<Vec<_>>();
        for dir in self.environment.search_path() {
            #[cfg(windows)]
            let mut stems = BTreeMap::new();
            let Ok(entries) = self.cwd.join(&dir).read_dir() else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                #[cfg(windows)]
                {
                    let Some(rank) = p.extension().and_then(|ext| ext.to_str()).and_then(|ext| {
                        extensions
                            .iter()
                            .position(|candidate| ext.eq_ignore_ascii_case(candidate))
                    }) else {
                        continue;
                    };
                    // FindFirstFile already returned the type. Follow links before
                    // accepting a target, just as command lookup does.
                    if !e
                        .file_type()
                        .is_ok_and(|t| t.is_file() || t.is_symlink() && p.is_file())
                    {
                        continue;
                    }
                    if let Some(stem) = p.file_stem() {
                        let candidate = stems
                            .entry(stem.to_owned())
                            .or_insert_with(|| (rank, p.clone()));
                        if rank < candidate.0 {
                            *candidate = (rank, p.clone());
                        }
                    }
                }
                #[cfg(unix)]
                if !e
                    .file_type()
                    .is_ok_and(|t| t.is_file() || t.is_symlink() && p.is_file())
                    || !platform::executable(&p, &self.environment)
                {
                    continue;
                }
                paths
                    .entry(e.file_name().as_encoded_bytes().into())
                    .or_insert_with(|| p.as_os_str().as_encoded_bytes().into());
            }
            #[cfg(windows)]
            for (stem, (_, path)) in stems {
                paths
                    .entry(stem.as_encoded_bytes().into())
                    .or_insert_with(|| word::directory_bytes(&path));
            }
        }
        paths
    }
    fn binding_type(&self, name: &str, p: Option<&Parameter>, local: bool) -> String {
        if p.is_some_and(|p| p.unset) {
            return String::new();
        }
        let table = p.is_none() && name == "parameters" && self.modules.available('p', name);
        let kind = match p {
            Some(p) if p.reference_depth.is_some() => "nameref",
            Some(p) => match (&p.number, &p.data) {
                (params::Numeric::Integer(_), _) => "integer",
                (params::Numeric::Fixed(_) | params::Numeric::Scientific(_), _) => "float",
                (_, Data::Association(_)) => "association",
                (_, Data::Array(_)) => "array",
                _ => "scalar",
            },
            None if table => "association",
            None if name == "ZSH_SUBSHELL" => "integer",
            None if matches!(
                name,
                "zsh_eval_context" | "path" | "fpath" | "argv" | "pipestatus"
            ) =>
            {
                "array"
            }
            _ => "scalar",
        };
        let mut kind = kind.to_owned();
        if local {
            kind.push_str("-local");
        }
        if table || p.is_some_and(|p| p.readonly) {
            kind.push_str("-readonly");
        }
        if table || p.is_some_and(|p| p.hide_special) {
            kind.push_str("-hide");
        }
        if table || p.is_some_and(|p| p.hide_value) {
            kind.push_str("-hideval");
        }
        if table || SPECIAL_PARAMETERS.contains(&name) && !p.is_some_and(|p| p.hide_special) {
            kind.push_str("-special");
        }
        kind
    }

    pub(crate) fn module_parameter(&self, name: &str) -> Option<Data> {
        key_span!("module parameter", name.as_bytes());
        Some(match name {
            "EPOCHSECONDS" => scalar(now().as_secs()),
            "EPOCHREALTIME" => {
                let t = now();
                scalar(format!("{}.{:09}", t.as_secs(), t.subsec_nanos()))
            }
            "epochtime" => {
                let t = now();
                Data::Array(vec![
                    t.as_secs().to_string().into_bytes(),
                    t.subsec_nanos().to_string().into_bytes(),
                ])
            }
            "aliases" => Data::Association(self.aliases.clone()),
            "functions" => Data::Association(
                self.functions
                    .iter()
                    .map(|(k, v)| (k.clone(), v.listing()))
                    .collect(),
            ),
            "commands" => Data::Association((*self.command_paths()).clone()),
            "parameters" => Data::Association(
                self.parameter_names()
                    .into_iter()
                    .map(|n| {
                        let local = self.scopes.iter().any(|s| s.contains_key(n));
                        let p = self.variables.get(n);
                        let mut kind = self.binding_type(n, p, local);
                        if p.is_some_and(|p| p.reference_depth.is_some())
                            && let Ok((target, slot)) = self.reference_binding(n)
                            && target != n
                        {
                            let local = self.scopes[..slot.unwrap_or(self.scopes.len())]
                                .iter()
                                .any(|s| s.contains_key(&target));
                            let target_kind = self.binding_type(
                                &target,
                                self.binding_parameter(&target, slot),
                                local,
                            );
                            if !target_kind.is_empty() {
                                kind.push('-');
                                kind.push_str(&target_kind);
                            }
                        }
                        (n.as_bytes().into(), kind.into_bytes())
                    })
                    .collect(),
            ),
            "options" => assoc(builtins::OPTION_NAMES.iter().copied().map(|s| {
                (
                    s,
                    if self.options.contains(s) {
                        "on"
                    } else {
                        "off"
                    },
                )
            })),
            "builtins" => assoc(
                builtins::BUILTINS
                    .iter()
                    .copied()
                    .chain(self.modules.builtin_names())
                    .map(|n| (n, "defined")),
            ),
            "modules" => assoc(self.modules.loaded.keys().map(|n| (n.as_str(), "loaded"))),
            "widgets" => {
                let mut map: BTreeMap<_, _> = zle::builtin_widgets()
                    .map(|n| (n.as_bytes().to_vec(), b"builtin".to_vec()))
                    .collect();
                for (n, f) in &self.widgets {
                    map.insert(n.as_bytes().into(), [b"user:".as_slice(), f].concat());
                }
                for (n, (base, f)) in &self.completion_widgets {
                    map.insert(
                        n.as_bytes().into(),
                        [b"completion:".as_slice(), base.as_bytes(), b":", f].concat(),
                    );
                }
                Data::Association(map)
            }
            "keymaps" => Data::Array(self.keymaps.names().map(|s| s.as_bytes().into()).collect()),
            "history" => Data::Association(
                self.history
                    .entries()
                    .iter()
                    .map(|e| (e.number.to_string().into_bytes(), e.command.clone()))
                    .collect(),
            ),
            "functrace" | "funcsourcetrace" | "funcfiletrace" => Data::Array(
                self.callstack
                    .iter()
                    .rev()
                    .map(|frame| {
                        let (file, line) = if name == "functrace" {
                            &frame.caller_function
                        } else if name == "funcfiletrace" {
                            &frame.caller
                        } else {
                            &frame.source
                        };
                        format!("{file}:{line}").into_bytes()
                    })
                    .collect(),
            ),
            "funcstack" => Data::Array(
                self.callstack
                    .iter()
                    .rev()
                    .map(|f| f.name.clone())
                    .collect(),
            ),
            "jobstates" | "jobtexts" => self.jobs.parameter(name),
            "sysparams" => Data::Association(BTreeMap::from([(
                b"pid".into(),
                std::process::id().to_string().into_bytes(),
            )])),
            "langinfo" => self.locale_info(),
            "terminfo" => Data::Association(self.terminal_caps()),
            _ => return None,
        })
    }
    fn locale_info(&self) -> Data {
        #[cfg(target_os = "linux")]
        {
            Data::Association(platform::locale_info(&self.environment))
        }
        #[cfg(not(target_os = "linux"))]
        {
            assoc([("CODESET", "UTF-8")].into_iter())
        }
    }
    fn terminal_caps(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let term = self.current("TERM").data.scalar();
        if term.is_empty()
            || term == b"dumb"
            || term.contains(&b'/')
            || term.contains(&b'\\')
            || term.starts_with(b".")
        {
            return BTreeMap::new();
        }
        let mut dirs = Vec::new();
        if let Some(p) = self.environment.get("TERMINFO") {
            dirs.push(PathBuf::from(p));
        }
        if let Some(p) = self.environment.get("HOME") {
            dirs.push(PathBuf::from(p).join(".terminfo"));
        }
        if let Some(p) = self.environment.get("TERMINFO_DIRS") {
            dirs.extend(env::split_paths(p));
        }
        dirs.extend(["/etc/terminfo", "/lib/terminfo", "/usr/share/terminfo"].map(PathBuf::from));
        if let Ok(name) = std::str::from_utf8(&term) {
            for dir in dirs {
                for sub in [char::from(term[0]).to_string(), format!("{:x}", term[0])] {
                    if let Ok(data) = std::fs::read(self.cwd.join(&dir).join(sub).join(name))
                        && let Some(caps) = compiled_caps(&data)
                    {
                        return caps;
                    }
                }
            }
        }
        if ![
            b"xterm".as_slice(),
            b"screen",
            b"tmux",
            b"linux",
            b"vt",
            b"ansi",
        ]
        .iter()
        .any(|n| term.starts_with(n))
        {
            return BTreeMap::new();
        }
        [
            ("clear", "\x1b[H\x1b[2J"),
            ("el", "\x1b[K"),
            ("ed", "\x1b[J"),
            ("cuu1", "\x1b[A"),
            ("cud1", "\n"),
            ("cub1", "\x08"),
            ("cuf1", "\x1b[C"),
            ("kcuu1", "\x1bOA"),
            ("kcud1", "\x1bOB"),
            ("kcuf1", "\x1bOC"),
            ("kcub1", "\x1bOD"),
            ("khome", "\x1bOH"),
            ("kend", "\x1bOF"),
            ("kich1", "\x1b[2~"),
            ("kdch1", "\x1b[3~"),
            ("kpp", "\x1b[5~"),
            ("knp", "\x1b[6~"),
            ("bold", "\x1b[1m"),
            ("sgr0", "\x1b[0m"),
        ]
        .into_iter()
        .map(|(k, v)| (k.as_bytes().into(), v.as_bytes().into()))
        .collect()
    }
    pub(crate) fn math_function(&mut self, name: &str, args: &[Number]) -> Result<Number> {
        if !self.modules.resolve('f', name) {
            return Err(Fault::error(format!("unknown function: {name}")));
        }
        let x = args.first().copied().unwrap_or(Number::Int(0));
        let a = x.float();
        let wrong = || Fault::error(format!("wrong number of arguments: {name}"));
        if args.len() == 2 {
            let b = args[1].float();
            return Ok(Number::Float(match name {
                "atan" => a.atan2(b),
                "copysign" => a.copysign(b),
                "hypot" => a.hypot(b),
                "fmod" => a % b,
                "ldexp" => a * 2f64.powi(b as i32),
                _ => return Err(wrong()),
            }));
        }
        if args.len() != 1 {
            return Err(wrong());
        }
        Ok(Number::Float(match name {
            "abs" => match x {
                Number::Int(i) => return Ok(Number::Int(i.wrapping_abs())),
                _ => a.abs(),
            },
            "int" => return Ok(Number::Int(x.integer())),
            "isinf" => return Ok(Number::Int(a.is_infinite().into())),
            "isnan" => return Ok(Number::Int(a.is_nan().into())),
            "fabs" => a.abs(),
            "float" => a,
            "acos" => a.acos(),
            "acosh" => a.acosh(),
            "asin" => a.asin(),
            "asinh" => a.asinh(),
            "atan" => a.atan(),
            "atanh" => a.atanh(),
            "cbrt" => a.cbrt(),
            "ceil" => a.ceil(),
            "cos" => a.cos(),
            "cosh" => a.cosh(),
            "exp" => a.exp(),
            "expm1" => a.exp_m1(),
            "floor" => a.floor(),
            "log" => a.ln(),
            "log1p" => a.ln_1p(),
            "log2" => a.log2(),
            "log10" => a.log10(),
            "rint" => a.round_ties_even(),
            "sin" => a.sin(),
            "sinh" => a.sinh(),
            "sqrt" => a.sqrt(),
            "tan" => a.tan(),
            "tanh" => a.tanh(),
            _ => return Err(wrong()),
        }))
    }
    pub(crate) fn module_builtin(
        &mut self,
        name: &str,
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        match name {
            "zpty" => self.zpty(args, fds),
            "compdescribe" | "compgroups" | "comptags" | "comptry" | "compvalues"
            | "comparguments" | "compfiles" | "compquote" => self.computil(name, args, fds),
            "compadd" | "compset" => self.completion_builtin(name, args, fds),
            "zregexparse" => self.zregexparse(args, fds),
            "zformat" => self.zformat(args, fds).map_err(|e| Fault {
                builtin: Some("zformat"),
                ..e
            }),
            "zstyle" => self.zstyle(args, fds),
            "zparseopts" => self.zparseopts(args, fds),
            "strftime" => self.strftime(args, fds),
            "sysopen" => self.sysopen(args, fds),
            "sysread" | "syswrite" | "sysseek" => self.sysio(name, args, fds),
            "syserror" => {
                let [code] = args else {
                    return Err(Fault::error("errno required"));
                };
                let n = self.math(&String::from_utf8_lossy(code))?.integer();
                writeln!(
                    platform::file(fds, 2)?,
                    "{}",
                    io::Error::from_raw_os_error(n as i32)
                )?;
                Ok(0)
            }
            "echoti" => {
                let [cap] = args else {
                    return Err(Fault::error("capability name required"));
                };
                let Some(value) = self.terminal_caps().remove(cap) else {
                    return Ok(1);
                };
                platform::file(fds, 1)?.write_all(&value)?;
                Ok(0)
            }
            _ => Err(Fault::error(format!("{name}: unsupported operation"))),
        }
    }
    fn sysopen(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut opts = platform::FileOpen::default();
        let mut write = false;
        let mut read = false;
        let mut dest = None;
        while let Some((flag, tail)) = args.split_first() {
            if !flag.starts_with(b"-") {
                break;
            }
            args = tail;
            if flag == b"--" {
                break;
            }
            for &f in &flag[1..] {
                match f {
                    b'r' => read = true,
                    b'w' => write = true,
                    b'a' => {
                        opts.append = true;
                        write = true;
                    }
                    b'u' | b'o' | b'm' => {
                        let (v, tail) = args
                            .split_first()
                            .ok_or_else(|| Fault::error("missing option argument"))?;
                        args = tail;
                        let s = std::str::from_utf8(v)
                            .map_err(|_| Fault::error("invalid option argument"))?;
                        if f == b'u' {
                            dest = Some(s);
                        } else if f == b'm' {
                            let mode = u32::from_str_radix(s, 8)
                                .map_err(|_| Fault::error("invalid mode"))?;
                            opts.mode = Some(mode);
                            #[cfg(windows)]
                            {
                                if mode != 0o666 {
                                    return Err(Fault::unsupported("POSIX creation permissions"));
                                }
                            }
                        } else {
                            for key in s.split(',') {
                                match key {
                                    "creat" | "create" => {
                                        opts.create = true;
                                    }
                                    "trunc" | "truncate" => {
                                        opts.truncate = true;
                                    }
                                    "excl" => {
                                        opts.exclusive = true;
                                    }
                                    _ => {
                                        return Err(Fault::unsupported(format!(
                                            "sysopen option {key}"
                                        )));
                                    }
                                }
                            }
                        }
                    }
                    _ => return Err(Fault::error("bad sysopen option")),
                }
            }
        }
        let [path] = args else {
            return Err(Fault::error("file name required"));
        };
        let target = dest.ok_or_else(|| Fault::error("descriptor required"))?;
        let variable = params::identifier(target);
        let fd = if variable {
            self.unused_descriptor(fds)?
        } else {
            target
                .parse::<i32>()
                .ok()
                .filter(|fd| (0..=9).contains(fd))
                .ok_or_else(|| Fault::error("invalid descriptor"))?
        };
        if variable && self.current(target).readonly {
            return Err(Fault::error(format!("read-only variable: {target}")));
        }
        let path = self.cwd.join(word::native(path)?);
        opts.read = read || !write;
        opts.write = write;
        let file = opts.open(&path, &self.environment).map_err(|e| Fault {
            code: 2,
            ..Fault::path(&path.to_string_lossy(), e)
        })?;
        if variable {
            self.assign(target, scalar(fd), false, fds)?;
        }
        self.persist_descriptor(fd, Some(Arc::new(file)));
        Ok(0)
    }
    fn sysio(&mut self, name: &str, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut input = 0;
        let mut output = if name == "syswrite" { Some(1) } else { None };
        let mut size = 8192usize;
        let mut count = None;
        let mut whence = b"start".as_slice();
        let mut timeout = None;
        while let [flag, val, rest @ ..] = args {
            match flag.as_slice() {
                b"-i" | b"-u" => input = self.math(&String::from_utf8_lossy(val))?.integer() as i32,
                b"-o" => output = Some(self.math(&String::from_utf8_lossy(val))?.integer() as i32),
                b"-s" => {
                    size = std::str::from_utf8(val)
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| Fault::error("invalid size"))?
                }
                b"-c" => {
                    count = Some(
                        std::str::from_utf8(val)
                            .map_err(|_| Fault::error("invalid parameter name"))?,
                    )
                }
                b"-t" if name == "sysread" => {
                    let seconds = self.math(&String::from_utf8_lossy(val))?.float();
                    timeout = Some(
                        std::time::Duration::try_from_secs_f64(seconds)
                            .map_err(|_| Fault::error("invalid timeout"))?,
                    );
                }
                b"-w" => whence = val,
                _ => break,
            }
            args = rest;
        }
        let n = match (name, args) {
            ("syswrite", [v]) => platform::file(fds, output.unwrap())?.write(v)?,
            ("sysread", [] | [_]) => {
                if size > 64 * 1024 * 1024 {
                    return Err(Fault::error("read size too large"));
                }
                if let Some(t) = timeout
                    && !platform::ready(platform::file(fds, input)?, t)?
                {
                    return Ok(4);
                }
                let mut data = vec![0; size];
                let n = platform::file(fds, input)?.read(&mut data)?;
                data.truncate(n);
                if let Some(fd) = output {
                    platform::file(fds, fd)?.write_all(&data)?;
                } else {
                    let p = match args.first() {
                        Some(v) => std::str::from_utf8(v)
                            .map_err(|_| Fault::error("invalid parameter name"))?,
                        None => "REPLY",
                    };
                    self.assign(p, Data::Scalar(data), false, fds)?;
                }
                n
            }
            ("sysseek", [v]) => {
                let n = self.math(&String::from_utf8_lossy(v))?.integer();
                let pos = match whence {
                    b"start" => {
                        SeekFrom::Start(n.try_into().map_err(|_| Fault::error("negative offset"))?)
                    }
                    b"current" => SeekFrom::Current(n),
                    b"end" => SeekFrom::End(n),
                    _ => return Err(Fault::error("invalid seek origin")),
                };
                platform::file(fds, input)?.seek(pos)?;
                return Ok(0);
            }
            _ => return Err(Fault::error("invalid arguments")),
        };
        if let Some(p) = count {
            self.assign(p, scalar(n), false, fds)?;
        }
        Ok(if name == "sysread" && n == 0 { 5 } else { 0 })
    }
    fn strftime(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut dest = None;
        let mut newline = true;
        while let Some((a, tail)) = args.split_first() {
            match a.as_slice() {
                b"-n" => {
                    newline = false;
                    args = tail;
                }
                b"-s" => {
                    let (p, rest) = tail
                        .split_first()
                        .ok_or_else(|| Fault::error("parameter required"))?;
                    dest = Some(
                        std::str::from_utf8(p).map_err(|_| Fault::error("invalid parameter"))?,
                    );
                    args = rest;
                }
                _ => break,
            }
        }
        let [format, stamps @ ..] = args else {
            return Err(Fault::error("format required"));
        };
        if stamps.len() > 2 {
            return Err(Fault::error("too many arguments"));
        }
        let parse = |v: &Vec<u8>| {
            std::str::from_utf8(v)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| Fault::error("invalid time"))
        };
        let time = now();
        let sec = stamps
            .first()
            .map(parse)
            .transpose()?
            .unwrap_or(time.as_secs());
        let ns = stamps
            .get(1)
            .map(parse)
            .transpose()?
            .unwrap_or(if stamps.is_empty() {
                u64::from(time.subsec_nanos())
            } else {
                0
            });
        if ns >= 1_000_000_000 {
            return Err(Fault::error("invalid nanoseconds"));
        }
        let utc = self.get("TZ").is_some_and(|v| {
            matches!(
                v.scalar().as_slice(),
                b"UTC" | b"UTC0" | b"UTC+0" | b"GMT" | b"GMT0"
            )
        });
        let s = format_time(format, sec, ns, utc)?;
        if let Some(p) = dest {
            self.assign(p, scalar(s), false, fds)?;
        } else {
            let mut out = platform::file(fds, 1)?;
            out.write_all(s.as_bytes())?;
            if newline {
                writeln!(out)?;
            }
        }
        Ok(0)
    }
}
