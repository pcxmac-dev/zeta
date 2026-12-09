// Based on Src/Zle/zle_keymap.c. Paul Falstad's notice applies (LICENSE.md).
use super::defaults::*;
use crate::{Fault, Result};
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, LazyLock},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Binding {
    Widget(String),
    String(Vec<u8>),
}
impl Binding {
    pub fn name(name: &str) -> Self {
        Self::Widget(name.into())
    }
}
pub(super) type Map = BTreeMap<Vec<u8>, Binding>;

#[derive(Clone)]
pub(crate) struct Keymaps {
    names: crate::Shared<BTreeMap<String, usize>>,
    primary: crate::Shared<BTreeMap<usize, String>>,
    maps: crate::Shared<BTreeMap<usize, Arc<Map>>>,
}
impl Default for Keymaps {
    fn default() -> Self {
        static DEFAULTS: LazyLock<Keymaps> = LazyLock::new(Keymaps::defaults);
        DEFAULTS.clone()
    }
}
impl Keymaps {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.keys().map(String::as_str)
    }
    fn defaults() -> Self {
        let mut km = Self {
            names: Default::default(),
            primary: Default::default(),
            maps: Default::default(),
        };
        for (i, name) in [
            "emacs", "viins", "vicmd", "viopp", "visual", ".safe", "isearch", "command",
        ]
        .into_iter()
        .enumerate()
        {
            km.names.insert(name.into(), i);
            km.primary.insert(i, name.into());
            let mut map = Map::new();
            let mut bind = |key: &[u8], widget: &str| {
                if widget != "undefined-key" {
                    map.insert(key.into(), Binding::name(widget));
                }
            };
            match name {
                "emacs" | "viins" | "vicmd" => {
                    for b in 0..=255u8 {
                        let w = match name {
                            "vicmd" => VICMDBIND
                                .get(b as usize)
                                .copied()
                                .unwrap_or("undefined-key"),
                            _ => {
                                let table = if name == "emacs" {
                                    &EMACSBIND
                                } else {
                                    &VIINSBIND
                                };
                                if b == 127 {
                                    table[8]
                                } else {
                                    table.get(b as usize).copied().unwrap_or("self-insert")
                                }
                            }
                        };
                        bind(&[b], w);
                    }
                    if name == "emacs" {
                        for (i, w) in METABIND.iter().enumerate() {
                            bind(&[27, i as u8], w);
                        }
                        for (b, w) in [
                            (b'*', "expand-word"),
                            (b'g', "list-expand"),
                            (b'G', "list-expand"),
                            (14, "infer-next-history"),
                            (11, "kill-buffer"),
                            (6, "vi-find-next-char"),
                            (15, "overwrite-mode"),
                            (21, "undo"),
                            (22, "vi-cmd-mode"),
                            (10, "vi-join"),
                            (2, "vi-match-bracket"),
                            (b's', "history-incremental-search-forward"),
                            (b'r', "history-incremental-search-backward"),
                            (b'u', "undo"),
                            (24, "exchange-point-and-mark"),
                            (b'=', "what-cursor-position"),
                        ] {
                            bind(&[24, b], w);
                        }
                    }
                    if name == "vicmd" {
                        for (k, w) in [
                            ("ga", "what-cursor-position"),
                            ("ge", "vi-backward-word-end"),
                            ("gE", "vi-backward-blank-word-end"),
                            ("gg", "beginning-of-buffer-or-history"),
                            ("gu", "vi-down-case"),
                            ("gU", "vi-up-case"),
                            ("g~", "vi-oper-swap-case"),
                        ] {
                            bind(k.as_bytes(), w);
                        }
                    }
                    for intro in *b"[O" {
                        for (b, w) in [
                            (b'A', "up-line-or-history"),
                            (b'B', "down-line-or-history"),
                            (
                                b'C',
                                if name == "emacs" {
                                    "forward-char"
                                } else {
                                    "vi-forward-char"
                                },
                            ),
                            (
                                b'D',
                                if name == "emacs" {
                                    "backward-char"
                                } else {
                                    "vi-backward-char"
                                },
                            ),
                            (b'H', "beginning-of-line"),
                            (b'F', "end-of-line"),
                        ] {
                            bind(&[27, intro, b], w);
                        }
                    }
                    bind(b"\x1b[3~", "delete-char");
                    bind(b"\x1b[200~", "bracketed-paste");
                }
                "command" => {
                    bind(b"\r", "accept-line");
                    bind(b"\n", "accept-line");
                    bind(&[7], "send-break");
                }
                ".safe" => {
                    for b in 0..=255 {
                        bind(
                            &[b],
                            if matches!(b, 10 | 13) {
                                ".accept-line"
                            } else {
                                ".self-insert"
                            },
                        );
                    }
                }
                "viopp" | "visual" => {
                    for intro in *b"[O" {
                        bind(&[27, intro, b'A'], "up-line");
                        bind(&[27, intro, b'B'], "down-line");
                    }
                    if name == "visual" {
                        for (key, w) in [
                            ("o", "exchange-point-and-mark"),
                            ("p", "put-replace-selection"),
                            ("u", "vi-down-case"),
                            ("U", "vi-up-case"),
                            ("x", "vi-delete"),
                            ("~", "vi-oper-swap-case"),
                        ] {
                            bind(key.as_bytes(), w);
                        }
                    }
                    for (k, w) in [
                        ("k", "up-line"),
                        ("j", "down-line"),
                        ("aa", "select-a-shell-word"),
                        ("ia", "select-in-shell-word"),
                        ("aw", "select-a-word"),
                        ("iw", "select-in-word"),
                        ("aW", "select-a-blank-word"),
                        ("iW", "select-in-blank-word"),
                    ] {
                        bind(k.as_bytes(), w);
                    }
                    bind(
                        &[27],
                        if name == "viopp" {
                            "vi-cmd-mode"
                        } else {
                            "deactivate-region"
                        },
                    );
                }
                _ => {}
            }
            if name == "vicmd" {
                for (key, value) in [("g~~", "g~g~"), ("guu", "gugu"), ("gUU", "gUgU")] {
                    map.insert(
                        key.as_bytes().to_vec(),
                        Binding::String(value.as_bytes().to_vec()),
                    );
                }
            }
            km.maps.insert(i, Arc::new(map));
        }
        km.names.insert("main".into(), 0);
        km
    }
    pub(crate) fn complist(&mut self, loaded: bool) {
        for name in ["menuselect", "listscroll"] {
            if !loaded {
                self.names.remove(name);
                continue;
            }
            if self.names.contains_key(name) {
                continue;
            }
            let mut map = Map::new();
            for (key, widget) in [
                (&b"\t"[..], "complete-word"),
                (&b"\n"[..], "accept-line"),
                (&b"\r"[..], "accept-line"),
            ] {
                map.insert(key.into(), Binding::name(widget));
            }
            if name == "listscroll" {
                map.insert(b" ".into(), Binding::name("complete-word"));
            }
            for intro in *b"[O" {
                for (letter, widget) in [
                    (b'A', "up-line-or-history"),
                    (b'B', "down-line-or-history"),
                    (b'C', "forward-char"),
                    (b'D', "backward-char"),
                ] {
                    if name == "menuselect" || letter == b'B' {
                        map.insert(vec![27, intro, letter], Binding::name(widget));
                    }
                }
            }
            let id = self.maps.keys().next_back().copied().unwrap_or(0) + 1;
            self.maps.insert(id, Arc::new(map));
            self.primary.insert(id, name.into());
            self.names.insert(name.into(), id);
        }
        self.maps.retain(|k, _| self.names.values().any(|v| v == k));
        self.primary.retain(|k, _| self.maps.contains_key(k));
    }
    pub fn vi(&mut self) {
        let viins = self.names["viins"];
        self.names.insert("main".into(), viins);
    }
    pub(super) fn get(&self, name: &str) -> Option<&Map> {
        self.maps.get(self.names.get(name)?).map(Arc::as_ref)
    }
    fn id(&self, name: &str) -> Result<usize> {
        self.names
            .get(name)
            .copied()
            .ok_or_else(|| Fault::error(format!("no such keymap: {name}")))
    }
    pub fn command(&mut self, args: &[Vec<u8>], mut out: impl Write) -> Result<i32> {
        let mut args = args.iter().map(Vec::as_slice).peekable();
        let mut map = "main".to_owned();
        let mut op = ' ';
        let mut commands = false;
        let mut selection = None;
        while let Some(arg) = args.next_if(|s| s.starts_with(b"-") && s.len() > 1) {
            if arg == b"--" {
                break;
            }
            for &flag in &arg[1..] {
                if b"evaM".contains(&flag) && selection.replace(flag).is_some() {
                    return Err(Fault::error("incompatible keymap selection options"));
                }
                match flag {
                    b'e' | b'v' => {
                        map = if flag == b'e' { "emacs" } else { "viins" }.into();
                    }
                    b'a' => map = "vicmd".into(),
                    b'M' => {
                        map = String::from_utf8_lossy(
                            args.next()
                                .ok_or_else(|| Fault::error("keymap name required"))?,
                        )
                        .into_owned()
                    }
                    b'L' => commands = true,
                    b'l' | b'r' | b's' | b'N' | b'A' | b'D' | b'd' => {
                        if op != ' ' {
                            return Err(Fault::error("incompatible operation selection options"));
                        }
                        op = flag as char;
                    }
                    _ => return Err(Fault::error("bad bindkey option")),
                }
            }
        }
        let args: Vec<_> = args.collect();
        let arg_name = |n: usize| {
            args.get(n)
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .ok_or_else(|| Fault::error("keymap name required"))
        };
        if selection.is_some() && matches!(op, 'l' | 'N' | 'A' | 'D' | 'd') {
            return Err(Fault::error("incompatible keymap selection options"));
        }
        if matches!(selection, Some(b'e' | b'v')) {
            let id = self.id(&map)?;
            self.names.insert("main".into(), id);
            if op == ' ' && args.len() < 2 {
                return Ok(0);
            }
        }
        if match op {
            's' => args.len() < 2,
            'r' | 'D' => args.is_empty(),
            'd' => !args.is_empty(),
            'A' => args.len() != 2,
            'N' => !(1..=2).contains(&args.len()),
            _ => false,
        } {
            return Err(Fault::error(format!("wrong number of arguments for -{op}")));
        }
        match op {
            'l' => {
                let mut names = if args.is_empty() {
                    self.names.keys().cloned().collect()
                } else {
                    (0..args.len()).map(arg_name).collect::<Result<Vec<_>>>()?
                };
                if commands && args.is_empty() {
                    names.sort_by_key(|name| self.primary.get(&self.names[name]) != Some(name));
                }
                for name in names {
                    let id = self.id(&name)?;
                    if !commands {
                        writeln!(out, "{name}")?;
                        continue;
                    }
                    if name == ".safe" {
                        continue;
                    }
                    let primary = self
                        .primary
                        .get(&id)
                        .filter(|n| self.names.get(*n) == Some(&id))
                        .or_else(|| self.names.iter().find(|(_, v)| **v == id).map(|(k, _)| k))
                        .unwrap();
                    if primary == &name {
                        writeln!(out, "bindkey -N {}", shell_quote(&name))?;
                    } else {
                        writeln!(
                            out,
                            "bindkey -A {} {}",
                            shell_quote(primary),
                            shell_quote(&name)
                        )?;
                    }
                }
                return Ok(0);
            }
            'd' => {
                *self = Self::default();
                return Ok(0);
            }
            'N' | 'A' => {
                let dest = arg_name(if op == 'A' { 1 } else { 0 })?;
                if dest == ".safe" {
                    return Err(Fault::error("immutable keymap"));
                }
                let id = if op == 'A' {
                    self.id(&arg_name(0)?)?
                } else {
                    let copy = if args.len() > 1 {
                        self.maps[&self.id(&arg_name(1)?)?].clone()
                    } else {
                        Arc::default()
                    };
                    let id = self.maps.keys().next_back().copied().unwrap_or(0) + 1;
                    self.maps.insert(id, copy);
                    self.primary.insert(id, dest.clone());
                    id
                };
                self.names.insert(dest, id);
                self.maps.retain(|k, _| self.names.values().any(|v| v == k));
                self.primary.retain(|k, _| self.maps.contains_key(k));
                return Ok(0);
            }
            'D' => {
                for i in 0..args.len() {
                    let name = arg_name(i)?;
                    self.id(&name)?;
                    if name == ".safe" {
                        return Err(Fault::error("immutable keymap"));
                    }
                    self.names.remove(&name);
                }
                self.maps.retain(|k, _| self.names.values().any(|v| v == k));
                self.primary.retain(|k, _| self.maps.contains_key(k));
                return Ok(0);
            }
            _ => {}
        }
        let id = self.id(&map)?;
        let listing = args.is_empty() || args.len() == 1 && op != 'r';
        if listing {
            let table = &self.maps[&id];
            let mut show = |key: &[u8], end: Option<u8>, value: &Binding| -> Result<()> {
                let mut key = if commands {
                    command_key(key)
                } else {
                    quote(key)
                };
                if let Some(end) = end {
                    key.push('-');
                    key.push_str(&quote(&[end]));
                }
                if commands {
                    write!(
                        out,
                        "bindkey {}-M {} ",
                        if matches!(value, Binding::String(_)) {
                            "-s "
                        } else {
                            ""
                        },
                        shell_quote(&map)
                    )?;
                }
                match value {
                    Binding::Widget(w) => writeln!(
                        out,
                        "{key} {}",
                        if commands { shell_quote(w) } else { w.clone() }
                    )?,
                    Binding::String(s) => writeln!(
                        out,
                        "{key} {}",
                        if commands { command_key(s) } else { quote(s) }
                    )?,
                }
                Ok(())
            };
            if let Some(key) = args.first() {
                let key = parse_key(key);
                show(
                    &key,
                    None,
                    table.get(&key).unwrap_or(&Binding::name("undefined-key")),
                )?;
            } else {
                let mut entries = table.iter().peekable();
                while let Some((k, v)) = entries.next() {
                    let mut end = None;
                    if k.len() == 1 && !commands {
                        let mut next = k[0].checked_add(1);
                        while let Some((key, _)) = entries.next_if(|(key, value)| {
                            key.len() == 1 && next == Some(key[0]) && *value == v
                        }) {
                            end = Some(key[0]);
                            next = key[0].checked_add(1);
                        }
                    }
                    show(k, end, v)?;
                }
            }
            return Ok(0);
        }
        if Some(&id) == self.names.get(".safe") {
            return Err(Fault::error("immutable keymap"));
        }
        let table = Arc::make_mut(self.maps.get_mut(&id).unwrap());
        if op == 'r' {
            for k in args {
                table.remove(&parse_key(k));
            }
        } else {
            if !args.len().is_multiple_of(2) {
                return Err(Fault::error("uneven number of arguments"));
            }
            for pair in args.as_chunks::<2>().0 {
                let key = parse_key(pair[0]);
                if key.is_empty() {
                    return Err(Fault::error("empty key sequence"));
                }
                let binding = if op == 's' {
                    Binding::String(parse_key(pair[1]))
                } else {
                    Binding::name(&String::from_utf8_lossy(pair[1]))
                };
                table.insert(key, binding);
            }
        }
        Ok(0)
    }
}
fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return s.into();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}
// The shell reads the listing once before bindkey interprets its key escapes.
fn command_key(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut key = String::new();
    for &byte in bytes {
        if (32..127).contains(&byte) && !matches!(byte, b'\\' | b'^') {
            key.push(char::from(byte));
        } else {
            let _ = write!(key, "\\x{byte:02x}");
        }
    }
    shell_quote(&key)
}
fn quote(s: &[u8]) -> String {
    let mut out = String::from("\"");
    for &b in s {
        if b >= 128 {
            out.push_str("\\M-");
        }
        match b & 127 {
            c @ 0..=31 => {
                out.push('^');
                out.push((c + 64) as char);
            }
            127 => out.push_str("^?"),
            c => {
                if b"\\\"^$\x60".contains(&c) {
                    out.push('\\');
                }
                out.push(c as char);
            }
        }
    }
    out.push('"');
    out
}
pub(super) fn parse_key(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some((&mut_b, rest)) = s.split_first() {
        let mut b = mut_b;
        s = rest;
        let mut ctrl = false;
        let mut meta = false;
        loop {
            if b == b'^' && !s.is_empty() {
                ctrl = true;
            } else if b == b'\\' && s.starts_with(b"C-") {
                ctrl = true;
                s = &s[2..];
            } else if b == b'\\' && s.starts_with(b"M-") {
                meta = true;
                s = &s[2..];
            } else {
                break;
            }
            let Some((&c, rest)) = s.split_first() else {
                break;
            };
            b = c;
            s = rest;
        }
        if b == b'\\'
            && let Some((&c, rest)) = s.split_first()
        {
            s = rest;
            b = match c {
                b'e' | b'E' => 27,
                b'n' => 10,
                b'r' => 13,
                b't' => 9,
                b'b' => 8,
                b'a' => 7,
                b'f' => 12,
                b'v' => 11,
                b'x' | b'0'..=b'7' => {
                    let base = if c == b'x' { 16 } else { 8 };
                    let mut value = if base == 16 { 0 } else { c - b'0' };
                    for _ in 0..2 {
                        if let Some(d) = s.first().and_then(|b| (*b as char).to_digit(base)) {
                            value = value.wrapping_mul(base as u8).wrapping_add(d as u8);
                            s = &s[1..];
                        } else {
                            break;
                        }
                    }
                    value
                }
                _ => c,
            };
        }
        if ctrl {
            b = if b == b'?' { 127 } else { b & 31 };
        }
        out.push(if meta { b | 128 } else { b });
    }
    out
}
