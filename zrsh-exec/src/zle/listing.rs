// Match groups and list colors follow Src/Zle/compresult.c and complist.c.
// Copyright (c) 1999 Sven Wischnowsky. See LICENSE.md.
use std::{collections::HashMap, path::Path};

#[derive(Clone)]
pub(super) struct Candidate {
    pub word: String,
    pub quoted: bool,
    pub ignored_suffix: String,
    pub display: String,
    pub kind: &'static str,
    pub add_space: bool,
    pub auto_slash: bool,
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
    pub fn finish(&mut self, colors: &str) -> (Vec<Candidate>, String) {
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
                g.entries.sort_by(|a, b| a.display.cmp(&b.display));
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
                text.push_str(&s.replace("%%", "%"));
                if !text.ends_with('\n') {
                    text.push('\n');
                }
            }
            let mut listed = std::collections::HashSet::new();
            for m in &g.entries {
                if seen.insert(m.word.clone()) {
                    words.push(m.clone());
                }
                if g.hidden || !listed.insert(&m.display) {
                    continue;
                }
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push_str(if g.lines { "\n" } else { "  " });
                }
                if let Some(style) = colors.get(m.kind).or_else(|| colors.get("no")) {
                    let left = colors.get("lc").copied().unwrap_or("\x1b[");
                    let right = colors.get("rc").copied().unwrap_or("m");
                    text.push_str(left);
                    text.push_str(style);
                    text.push_str(right);
                    text.push_str(&m.display);
                    if let Some(end) = colors.get("ec") {
                        text.push_str(&end.replace("\\n", "\n"));
                    } else {
                        text.push_str(left);
                        text.push_str(colors.get("no").copied().unwrap_or("0"));
                        text.push_str(right);
                    }
                } else {
                    text.push_str(&m.display);
                }
                if g.lines && !text.ends_with('\n') {
                    text.push('\n');
                }
            }
        }
        (words, text)
    }
}
