// Match groups and list colors follow Src/Zle/compresult.c and complist.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
use std::{collections::HashMap, path::Path};

#[derive(Clone)]
pub(super) struct Alignment {
    pub parts: Vec<(Option<char>, String)>,
    pub leading_anchors: String,
    pub gaps: Vec<usize>,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub alignment: Option<Alignment>,
    pub word: String,
    pub quoted: bool,
    pub ignored_suffix: String,
    pub display: String,
    pub explicit_display: bool,
    pub kind: &'static str,
    pub add_space: bool,
    pub auto_slash: bool,
}

pub(super) fn quote_filename(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, &c) in value.iter().enumerate() {
        if c.is_ascii_whitespace()
            || b"\\'\"`$*?[](){}|;&<>!#".contains(&c)
            || i == 0 && b"~=".contains(&c)
        {
            out.push(b'\\');
        }
        out.push(c);
    }
    out
}

pub(super) fn file_kind(path: &Path) -> &'static str {
    let Ok(meta) = path.symlink_metadata() else {
        return "fi";
    };
    if meta.is_symlink() {
        return "ln";
    }
    if meta.is_dir() {
        return "di";
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let ty = meta.file_type();
        if ty.is_socket() {
            return "so";
        }
        if ty.is_fifo() {
            return "pi";
        }
        if ty.is_block_device() {
            return "bd";
        }
        if ty.is_char_device() {
            return "cd";
        }
        if meta.permissions().mode() & 0o111 != 0 {
            return "ex";
        }
    }
    "fi"
}

#[derive(Default, Clone)]
pub(super) struct Group {
    pub name: String,
    pub unsorted: bool,
    pub reverse: bool,
    pub numeric: bool,
    pub sort_match: bool,
    pub explanation: Option<String>,
    pub hidden: bool,
    pub lines: bool,
    pub entries: Vec<Candidate>,
}

#[derive(Default, Clone)]
pub(super) struct Matches {
    pub groups: Vec<Group>,
}
impl Matches {
    pub fn add(&mut self, group: Group) {
        if let Some(existing) = self.groups.iter_mut().find(|g| {
            g.name == group.name
                && g.unsorted == group.unsorted
                && g.reverse == group.reverse
                && g.numeric == group.numeric
                && g.sort_match == group.sort_match
                && g.explanation == group.explanation
                && g.hidden == group.hidden
                && g.lines == group.lines
        }) {
            existing.entries.extend(group.entries);
        } else {
            self.groups.push(group);
        }
    }
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.groups
            .iter()
            .flat_map(|g| g.entries.iter().map(|m| m.word.as_str()))
    }
    pub fn list_lines(&self, columns: usize) -> usize {
        self.groups
            .iter()
            .map(|g| {
                let explanation = g.explanation.as_ref().map_or(0, |s| s.lines().count());
                if g.hidden {
                    return explanation;
                }
                let entries: std::collections::HashSet<_> = g
                    .entries
                    .iter()
                    .map(|m| (&m.display, m.explicit_display.then_some(&m.word)))
                    .collect();
                let width = entries
                    .iter()
                    .map(|(s, _)| unicode_width::UnicodeWidthStr::width(s.as_str()))
                    .max()
                    .unwrap_or(0);
                let per_row = if g.lines {
                    1
                } else {
                    (columns.saturating_add(2) / (width + 2)).max(1)
                };
                explanation + entries.len().div_ceil(per_row)
            })
            .sum()
    }
    pub fn finish(
        &mut self,
        colors: &str,
        prompt: &super::display::Prompt<'_>,
    ) -> (Vec<Candidate>, String) {
        let colors: HashMap<_, _> = colors
            .split(':')
            .filter_map(|entry| entry.split_once('='))
            .collect();
        let mut words = vec![];
        let mut text = String::new();
        let mut seen = std::collections::HashSet::new();
        let mut explanations = std::collections::HashSet::new();
        for g in &mut self.groups {
            if !g.unsorted {
                g.entries.sort_by(|a, b| {
                    let (a, b) = if g.sort_match {
                        (&a.word, &b.word)
                    } else {
                        (&a.display, &b.display)
                    };
                    if g.numeric {
                        numeric_order(a.as_bytes(), b.as_bytes())
                    } else {
                        a.cmp(b)
                    }
                });
                if g.reverse {
                    g.entries.reverse();
                }
            }
            if let Some(s) = &g.explanation
                && explanations.insert((&g.name, g.unsorted, g.reverse, s))
            {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&prompt.expand(s));
                if !text.ends_with('\n') {
                    text.push('\n');
                }
            }
            let mut listed = std::collections::HashSet::new();
            for m in &g.entries {
                if seen.insert(m.word.clone()) {
                    words.push(m.clone());
                }
                if g.hidden || !listed.insert((&m.display, m.explicit_display.then_some(&m.word))) {
                    continue;
                }
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push_str(if g.lines { "\n" } else { "  " });
                }
                let escaped;
                let display = if m.kind != "no" && !m.explicit_display {
                    escaped = quote_filename(m.display.as_bytes());
                    std::str::from_utf8(&escaped).unwrap()
                } else {
                    &m.display
                };
                let display = super::display::visible(display);
                if let Some(style) = colors.get(m.kind).or_else(|| colors.get("no")) {
                    let left = colors.get("lc").copied().unwrap_or("\x1b[");
                    let right = colors.get("rc").copied().unwrap_or("m");
                    text.push_str(left);
                    text.push_str(style);
                    text.push_str(right);
                    text.push_str(&display);
                    if let Some(end) = colors.get("ec") {
                        text.push_str(&end.replace("\\n", "\n"));
                    } else {
                        text.push_str(left);
                        text.push_str(colors.get("no").copied().unwrap_or("0"));
                        text.push_str(right);
                    }
                } else {
                    text.push_str(&display);
                }
                if g.lines && !text.ends_with('\n') {
                    text.push('\n');
                }
            }
        }
        (words, text)
    }
}

fn numeric_order(mut a: &[u8], mut b: &[u8]) -> std::cmp::Ordering {
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (an, tail) = a.split_at(a.iter().take_while(|n| n.is_ascii_digit()).count());
            a = tail;
            let (bn, tail) = b.split_at(b.iter().take_while(|n| n.is_ascii_digit()).count());
            b = tail;
            let digits = |n: &&u8| **n == b'0';
            let an = &an[an.iter().take_while(digits).count()..];
            let bn = &bn[bn.iter().take_while(digits).count()..];
            let cmp = an.len().cmp(&bn.len()).then_with(|| an.cmp(bn));
            if !cmp.is_eq() {
                return cmp;
            }
        } else {
            if x != y {
                return x.cmp(&y);
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}
