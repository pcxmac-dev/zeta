// Editing, word motion, kill buffers and vi operators follow Src/Zle/zle_{misc,move,word,vi,utils}.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::{display::Region, undo::Change};
use crate::{
    Data, Fault, Parameter, Result,
    history::{Direction, History},
    params::Numeric,
};
mod history;
mod motion;
mod vi;
mod widgets;
mod words;
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
};

pub(super) struct Edit {
    at: usize,
    removed: usize,
    inserted: usize,
}

impl Edit {
    pub(super) fn shift_regions(self, regions: &mut [Region]) {
        // zle_utils.c: shiftchars closes the gap, then spaceinline opens it.
        // P coordinates use the same origin while PREDISPLAY has length zero.
        let at = self.at as isize;
        for region in regions {
            for point in [&mut region.start, &mut region.end] {
                if *point >= at {
                    *point = (*point - self.removed as isize)
                        .max(at)
                        .saturating_add(self.inserted as isize);
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Line {
    pub text: Vec<char>,
    pub cursor: usize,
    pub mark: usize,
    pub event: usize,
}
impl Line {
    fn new(text: &str, event: usize) -> Self {
        let text: Vec<_> = text.chars().collect();
        Self {
            cursor: text.len(),
            text,
            event,
            mark: 0,
        }
    }
    fn bol(&self, p: usize) -> usize {
        self.text[..p]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1)
    }
    fn eol(&self, p: usize) -> usize {
        self.text[p..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(self.text.len(), |i| i + p)
    }
    fn first_nonblank(&self, p: usize) -> usize {
        let bol = self.bol(p);
        bol + self.text[bol..self.eol(p)]
            .iter()
            .take_while(|c| c.is_whitespace())
            .count()
    }
    pub(super) fn splice(&mut self, r: Range<usize>, s: &[char]) -> Edit {
        let adjust = |p: usize| {
            if p < r.start {
                p
            } else {
                r.start + s.len() + p.saturating_sub(r.end)
            }
        };
        self.cursor = adjust(self.cursor);
        if self.mark > r.start {
            self.mark = adjust(self.mark);
        }
        let edit = Edit {
            at: r.start,
            removed: r.len(),
            inserted: s.len(),
        };
        self.text.splice(r, s.iter().copied());
        edit
    }
}
#[derive(Default, Clone)]
pub(super) struct Memory {
    ring: VecDeque<(Vec<char>, bool)>,
    pub next: Option<usize>,
    pub stack: Vec<(Vec<u8>, usize)>,
    vi_search: Option<(String, bool)>,
    pub last_search: String,
    registers: BTreeMap<char, (Vec<char>, bool)>,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Outcome {
    #[default]
    Editing,
    Accept,
    Interrupt,
    Eof,
}
#[derive(Clone)]
pub(super) struct Search {
    pub origin: Line,
    pub query: String,
    pub forward: bool,
    pub failed: bool,
    pub vi: bool,
    pub original_direction: bool,
    pattern: bool,
    extended_glob: bool,
    pub matched: Option<Range<usize>>,
    sensitive: bool,
}
#[derive(Clone)]
pub(crate) struct Editor {
    pub(super) line: Line,
    pub(super) map: String,
    pub(super) last: String,
    pub(super) widget: String,
    pub(super) keys: Vec<u8>,
    pub(super) terminal_pending: (usize, fn() -> usize),
    pub(super) queued: usize,
    pub(super) pushed_keys: Vec<Vec<u8>>,
    pub(super) prebuffer: String,
    pub(super) numeric: Option<i32>,
    pub(super) result: Outcome,
    pub(super) memory: Memory,
    pub(super) pending: Option<String>,
    pub(super) search: Option<Search>,
    pub(super) named: Option<String>,
    pub(super) last_named: String,
    pub(super) operator: Option<(String, usize)>,
    force_line: Option<bool>,
    find_operator: Option<String>,
    pub(super) visual: Option<bool>,
    pub(super) redraw: bool,
    pub(super) clear_screen: bool,
    pub(super) message: String,
    pub(super) postdisplay: String,
    pub(super) regions: Vec<Region>,
    pub(super) menu: Option<super::completion::Menu>,
    pub(super) auto_suffix: Option<(usize, char)>,
    pub(super) matches: Option<super::listing::Matches>,
    pub(super) listing: String,
    pub(super) computil: super::computil::State,
    undo: Vec<Change>,
    redo: Vec<Change>,
    drafts: BTreeMap<usize, Line>,
    current: usize,
    pub(super) overwrite: bool,
    insert_start: usize,
    vi_group: Option<Line>,
    recording: Option<ViChange>,
    previous: Option<ViChange>,
    replaying: bool,
    vi_undo_start: usize,
    last_yank: Option<Yank>,
    register: Option<char>,
    marks: BTreeMap<char, usize>,
    last_find: Option<(String, char)>,
    goal_col: Option<usize>,
}
#[derive(Clone)]
struct ViChange {
    keys: Vec<u8>,
    count: Option<i32>,
    register: Option<char>,
}
#[derive(Clone)]
struct Yank {
    span: Range<usize>,
    cursor: usize,
    index: usize,
    after: bool,
    vi: bool,
}
impl Editor {
    pub(super) fn new(
        initial: &str,
        prebuffer: &str,
        event: usize,
        memory: Memory,
        vi: bool,
        overwrite: bool,
    ) -> Self {
        let line = Line::new(initial, event);
        Self {
            vi_group: vi.then(|| line.clone()),
            recording: vi.then(|| ViChange {
                keys: if overwrite {
                    b"R".to_vec()
                } else if initial.is_empty() {
                    b"o".to_vec()
                } else {
                    b"a".to_vec()
                },
                count: None,
                register: None,
            }),
            previous: None,
            replaying: false,
            line,
            map: "main".into(),
            last: String::new(),
            widget: String::new(),
            keys: vec![],
            prebuffer: prebuffer.into(),
            terminal_pending: (0, || 0),
            queued: 0,
            pushed_keys: vec![],
            numeric: None,
            result: Outcome::Editing,
            memory,
            pending: None,
            search: None,
            named: None,
            last_named: String::new(),
            operator: None,
            force_line: None,
            find_operator: None,
            visual: None,
            redraw: false,
            clear_screen: false,
            message: String::new(),
            postdisplay: String::new(),
            regions: vec![],
            menu: None,
            auto_suffix: None,
            matches: None,
            listing: String::new(),
            computil: Default::default(),
            undo: Vec::new(),
            vi_undo_start: 0,
            redo: vec![],
            drafts: BTreeMap::new(),
            current: event,
            overwrite,
            insert_start: 0,
            last_yank: None,
            register: None,
            marks: BTreeMap::new(),
            last_find: None,
            goal_col: None,
        }
    }
    pub(super) fn remember(&mut self, old: Line) {
        if let Some(change) = Change::between(&old, &self.line) {
            self.redo.clear();
            self.undo.push(change);
        }
    }
    pub(super) fn record_keys(&mut self, w: &str) {
        if self.operator.is_some()
            && (w == "digit-argument"
                || w == "vi-digit-or-beginning-of-line" && self.numeric.is_some())
        {
            return;
        }
        if self.recording.is_none()
            && self.map == "vicmd"
            && (matches!(
                w,
                "vi-add-next"
                    | "vi-add-eol"
                    | "vi-insert"
                    | "vi-insert-bol"
                    | "vi-change"
                    | "vi-change-eol"
                    | "vi-change-whole-line"
                    | "vi-open-line-above"
                    | "vi-open-line-below"
                    | "vi-delete"
                    | "vi-delete-char"
                    | "vi-backward-delete-char"
                    | "vi-kill-eol"
                    | "vi-indent"
                    | "vi-unindent"
                    | "vi-replace"
                    | "vi-replace-chars"
                    | "vi-substitute"
                    | "vi-put-after"
                    | "vi-put-before"
                    | "vi-join"
                    | "vi-oper-swap-case"
                    | "vi-swap-case"
                    | "vi-up-case"
                    | "vi-down-case"
            ))
        {
            self.recording = Some(ViChange {
                keys: vec![],
                count: self.numeric,
                register: self.register,
            });
        }
        if let Some(change) = &mut self.recording {
            change.keys.extend(&self.keys);
        }
    }
    pub(super) fn record_literal(&mut self, keys: &[u8]) {
        if let Some(change) = &mut self.recording {
            change.keys.extend(keys);
        }
    }
    pub(super) fn finish_change(&mut self, ok: bool) {
        if self.map == "vicmd" && self.operator.is_none() && self.pending.is_none() {
            self.replaying = false;
            if let Some(change) = self.recording.take()
                && ok
            {
                self.previous = Some(change);
            }
        }
    }
    pub(super) fn repeat_change(&mut self) -> Option<Vec<u8>> {
        if self.operator.take().is_some() {
            self.recording = None;
            return None;
        }
        let change = self.previous.as_mut()?;
        if let Some(count) = self.numeric {
            change.count = Some(count);
        }
        if let Some(reg) = self.register {
            change.register = Some(reg);
        } else if let Some(c @ '1'..='8') = change.register {
            change.register = char::from_u32(c as u32 + 1);
        }
        self.numeric = change.count;
        self.register = change.register;
        self.replaying = true;
        Some(change.keys.clone())
    }
    pub(crate) fn parameter(&self, name: &str) -> Option<Parameter> {
        let l = &self.line;
        let s: String = match name {
            "POSTDISPLAY" => self.postdisplay.clone(),
            "PENDING" => (self.terminal_pending.0 + (self.terminal_pending.1)()).to_string(),
            "KEYS_QUEUED_COUNT" => {
                (self.queued + self.pushed_keys.iter().map(Vec::len).sum::<usize>()).to_string()
            }
            "region_highlight" => {
                return Some(Parameter {
                    data: Data::Array(self.regions.iter().map(Region::parameter).collect()),
                    ..Default::default()
                });
            }
            "BUFFER" => l.text.iter().collect(),
            "LBUFFER" => l.text[..l.cursor].iter().collect(),
            "RBUFFER" => l.text[l.cursor..].iter().collect(),
            "CURSOR" => l.cursor.to_string(),
            "MARK" => l.mark.to_string(),
            "HISTNO" => l.event.to_string(),
            "NUMERIC" => self.numeric?.to_string(),
            "PREBUFFER" => self.prebuffer.clone(),
            "WIDGET" => self.widget.clone(),
            "LASTWIDGET" => self.last.clone(),
            "KEYMAP" => self.map.clone(),
            "KEYS" => {
                return Some(Parameter {
                    data: Data::Scalar(self.keys.clone()),
                    readonly: true,
                    ..Default::default()
                });
            }
            _ => return None,
        };
        let num = matches!(name, "CURSOR" | "MARK" | "HISTNO" | "NUMERIC");
        Some(Parameter {
            numeric_value: if num {
                s.parse().ok().map(crate::arithmetic::Number::Int)
            } else {
                None
            },
            data: Data::Scalar(s.into_bytes()),
            readonly: matches!(name, "WIDGET" | "LASTWIDGET" | "PREBUFFER" | "KEYMAP"),
            number: if num {
                Numeric::Integer(10)
            } else {
                Numeric::None
            },
            ..Default::default()
        })
    }
    pub(crate) fn set(&mut self, name: &str, value: &Data, h: &History) -> Option<Result<()>> {
        if name == "POSTDISPLAY" {
            self.postdisplay = String::from_utf8_lossy(&value.clone().scalar()).into();
            return Some(Ok(()));
        }
        if name == "region_highlight" {
            self.regions = value
                .clone()
                .fields()
                .iter()
                .map(|raw| Region::parse(raw))
                .collect();
            return Some(Ok(()));
        }
        if !matches!(
            name,
            "BUFFER" | "LBUFFER" | "RBUFFER" | "CURSOR" | "MARK" | "NUMERIC" | "HISTNO"
        ) {
            return None;
        }
        let bytes = value.clone().scalar();
        let s = String::from_utf8_lossy(&bytes);
        let n = s.parse::<i32>().unwrap_or(0);
        let p = n.max(0) as usize;
        let l = &mut self.line;
        match name {
            "BUFFER" => {
                l.text = s.chars().collect();
                l.cursor = l.cursor.min(l.text.len());
                l.mark = l.mark.min(l.text.len());
            }
            "LBUFFER" => {
                l.splice(0..l.cursor, &s.chars().collect::<Vec<_>>());
            }
            "RBUFFER" => {
                let at = l.cursor;
                l.splice(at..l.text.len(), &s.chars().collect::<Vec<_>>());
                l.cursor = at;
            }
            "CURSOR" => l.cursor = p.min(l.text.len()),
            "MARK" => l.mark = p.min(l.text.len()),
            "NUMERIC" => self.numeric = Some(n),
            "HISTNO" => {
                if !self.visit(h, p) {
                    return Some(Err(Fault::error("no such history event")));
                }
            }
            _ => unreachable!(),
        }
        Some(Ok(()))
    }
    fn count(&self) -> usize {
        self.numeric.unwrap_or(1).unsigned_abs().min(1_000_000) as usize
    }
    fn vertical(&mut self, down: bool) -> bool {
        let l = &mut self.line;
        let bol = l.bol(l.cursor);
        let col = *self.goal_col.get_or_insert(l.cursor - bol);
        let target = if down {
            let e = l.eol(l.cursor);
            if e == l.text.len() {
                return false;
            }
            e + 1
        } else {
            if bol == 0 {
                return false;
            }
            l.bol(bol - 1)
        };
        l.cursor = (target + col).min(l.eol(target));
        true
    }
    pub(super) fn splice(&mut self, range: Range<usize>, text: &[char]) {
        self.line
            .splice(range, text)
            .shift_regions(&mut self.regions);
    }

    fn cut(&mut self, r: Range<usize>, kill: bool, whole: bool, copy: bool) {
        if kill {
            self.save_cut(r.clone(), whole, copy);
        }
        if !copy {
            self.splice(r, &[]);
        }
    }
    fn save_cut(&mut self, r: Range<usize>, whole: bool, copy: bool) {
        let text = self.line.text[r.clone()].to_vec();
        let reg = self.register.take();
        if reg != Some('_') {
            if let Some(reg) = reg {
                let entry = self
                    .memory
                    .registers
                    .entry(reg.to_ascii_lowercase())
                    .or_default();
                if reg.is_uppercase() {
                    if whole && !entry.0.is_empty() {
                        entry.0.push('\n');
                    }
                    entry.0.extend(&text);
                } else {
                    entry.0 = text.clone();
                }
                entry.1 = whole;
            }
            let consecutive = self.last.contains("kill")
                && self.widget.contains("kill")
                && !self.widget.starts_with("vi-");
            if consecutive && let Some((top, _)) = self.memory.ring.front_mut() {
                if r.end <= self.line.cursor {
                    top.splice(0..0, text);
                } else {
                    top.extend(text);
                }
            } else {
                self.memory.ring.push_front((text, whole));
                self.memory.ring.truncate(35);
            }
            if let Some(buf) = self.memory.ring.front() {
                if !copy {
                    for key in ('1'..='8').rev() {
                        if let Some(prev) = self.memory.registers.remove(&key) {
                            self.memory
                                .registers
                                .insert(char::from(key as u8 + 1), prev);
                        }
                    }
                }
                self.memory
                    .registers
                    .insert(if copy { '0' } else { '1' }, buf.clone());
            }
        }
    }
    fn begin_insert(&mut self) {
        self.map = "viins".into();
        self.insert_start = self.line.cursor;
        if self.vi_group.is_none() {
            self.vi_group = Some(self.line.clone());
            self.vi_undo_start = self.undo.len();
        }
    }
    fn paste(&mut self, after: bool, vi: bool) -> bool {
        if self.register == Some('_') {
            self.register = None;
            return true;
        }
        let item = if let Some(reg) = self.register.take() {
            self.memory
                .registers
                .get(&reg.to_ascii_lowercase())
                .cloned()
        } else {
            self.memory.ring.front().cloned()
        };
        let Some((text, whole)) = item else {
            return false;
        };
        if let Some(linewise) = self.visual.take() {
            let start = self.line.cursor.min(self.line.mark);
            let end = self.line.cursor.max(self.line.mark);
            let range = if linewise {
                self.line.bol(start)..self.line.eol(end)
            } else {
                start..(end + 1).min(self.line.text.len())
            };
            let mut at = range.start;
            self.save_cut(range.clone(), linewise, false);
            let mut replacement = text;
            if !linewise && whole {
                if range.end < self.line.text.len() {
                    replacement.push('\n');
                }
                if at > 0 {
                    replacement.insert(0, '\n');
                    at += 1;
                }
            }
            let n = replacement.len();
            self.splice(range, &replacement);
            self.line.cursor = if whole {
                self.line.first_nonblank(at)
            } else {
                (at + n).saturating_sub(1)
            };
            self.clamp_vi();
            return true;
        }
        self.paste_item(text, whole, after, vi, 0);
        true
    }
    fn paste_item(
        &mut self,
        mut text: Vec<char>,
        whole: bool,
        after: bool,
        vi: bool,
        index: usize,
    ) {
        let cursor = self.line.cursor;
        let l = &mut self.line;
        let start = if vi && whole {
            if after {
                let at = l.eol(l.cursor);
                text.insert(0, '\n');
                at
            } else {
                text.push('\n');
                l.bol(l.cursor)
            }
        } else {
            (l.cursor + usize::from(vi && after && l.cursor < l.eol(l.cursor))).min(l.text.len())
        };
        l.splice(start..start, &text)
            .shift_regions(&mut self.regions);
        l.cursor = start + text.len();
        if vi {
            l.cursor = if whole {
                l.first_nonblank(start + usize::from(after))
            } else {
                l.cursor.saturating_sub(1)
            };
        }
        self.last_yank = Some(Yank {
            span: start..start + text.len(),
            cursor,
            index,
            after,
            vi,
        });
    }
    pub(super) fn insert(&mut self, text: &str) {
        let chars: Vec<_> = text.chars().collect();
        let at = self.line.cursor;
        let end = if self.overwrite {
            (at + chars.len()).min(self.line.eol(at))
        } else {
            at
        };
        let mut edit = self.line.splice(at..end, &chars);
        // doinsert writes over existing positions and opens only the extra space at the cursor.
        edit.inserted -= edit.removed;
        edit.removed = 0;
        edit.shift_regions(&mut self.regions);
    }
}
