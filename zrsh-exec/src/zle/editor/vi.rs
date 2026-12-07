// Modelled on Src/Zle/zle_vi.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

impl Editor {
    pub(in crate::zle) fn clamp_vi(&mut self) {
        let l = &mut self.line;
        if self.map == "vicmd" && l.cursor == l.eol(l.cursor) && l.cursor > l.bol(l.cursor) {
            l.cursor -= 1;
        }
    }
    pub(super) fn operate(&mut self, op: &str, mut range: Range<usize>, whole: bool) {
        let copy = op == "vi-yank";
        self.goal_col = None;
        if op == "vi-indent" || op == "vi-unindent" {
            let start = self.line.bol(range.start);
            let end = self.line.eol(range.end);
            let mut lines = vec![start];
            lines.extend(
                (start..end)
                    .filter(|i| self.line.text[*i] == '\n')
                    .map(|i| i + 1),
            );
            for i in lines.into_iter().rev() {
                if op == "vi-indent" && self.line.text.get(i).is_some_and(|c| *c != '\n') {
                    self.line.splice(i..i, &['\t']);
                }
                if op == "vi-unindent" && self.line.text.get(i) == Some(&'\t') {
                    self.line.splice(i..i + 1, &[]);
                }
            }
            self.line.cursor = self.line.first_nonblank(start);
            self.visual = None;
            return;
        }
        if matches!(op, "vi-up-case" | "vi-down-case" | "vi-oper-swap-case") {
            if whole {
                range = self.line.bol(range.start)..self.line.eol(range.end);
            }
            for c in &mut self.line.text[range.clone()] {
                *c = if op == "vi-up-case" || op == "vi-oper-swap-case" && c.is_lowercase() {
                    c.to_uppercase().next().unwrap()
                } else {
                    c.to_lowercase().next().unwrap()
                };
            }
            self.line.cursor = range.start;
            self.visual = None;
            return;
        }
        if op == "vi-change" {
            self.begin_insert();
        }
        if whole {
            range = self.line.bol(range.start)..self.line.eol(range.end);
            self.save_cut(range.clone(), true, copy);
            if !copy {
                if op != "vi-change" {
                    if range.end < self.line.text.len() {
                        range.end += 1;
                    } else {
                        range.start = range.start.saturating_sub(1);
                    }
                }
                self.line.cursor = range.start;
                self.cut(range, false, false, false);
                self.line.cursor = self.line.first_nonblank(self.line.cursor);
            }
        } else {
            self.line.cursor = range.start;
            self.cut(range, true, false, copy);
        }
        if op == "vi-change" {
            self.insert_start = self.line.cursor;
        }
        self.visual = None;
    }
    pub(in crate::zle) fn literal(&mut self, w: &str, c: char) -> bool {
        let l = &mut self.line;
        let p = l.cursor;
        let n = self.count();
        match w {
            "quoted-insert" | "vi-quoted-insert" => self.insert(&c.to_string()),
            "vi-set-mark" => {
                self.marks.insert(c, p);
            }
            "vi-set-buffer" => self.register = Some(c),
            "vi-goto-mark" | "vi-goto-mark-line" => {
                let Some(&i) = self.marks.get(&c) else {
                    return false;
                };
                self.marks.insert('`', p);
                let i = i.min(self.line.text.len());
                self.line.cursor = if w.ends_with("-line") {
                    self.line.first_nonblank(i)
                } else {
                    i
                };
            }
            "vi-replace-chars" => {
                let l = &mut self.line;
                if let Some(whole) = self.visual.take() {
                    let start = p.min(l.mark);
                    let end = p.max(l.mark);
                    let range = if whole {
                        l.bol(start)..l.eol(end)
                    } else {
                        start..(end + 1).min(l.text.len())
                    };
                    l.text[range.clone()].fill(c);
                    l.cursor = range.end.saturating_sub(1);
                    return true;
                }
                if p + n > l.eol(p) {
                    return false;
                }
                l.text[p..p + n].fill(c);
                l.cursor = (p + n).saturating_sub(1);
            }
            _ => {
                let forward = w.contains("next");
                let skip = w.ends_with("skip");
                let l = &mut self.line;
                let mut i = p;
                for _ in 0..n {
                    let found = if forward {
                        (i + 1..l.eol(p)).find(|j| l.text[*j] == c)
                    } else {
                        (l.bol(p)..i).rev().find(|j| l.text[*j] == c)
                    };
                    let Some(j) = found else { return false };
                    i = j;
                }
                l.cursor = if skip && forward {
                    i - 1
                } else if skip {
                    i + 1
                } else {
                    i
                };
                self.last_find = Some((w.into(), c));
                if let Some(op) = self.find_operator.take() {
                    let end = self.line.cursor;
                    self.operate(
                        &op,
                        p.min(end)..(p.max(end) + usize::from(forward)).min(self.line.text.len()),
                        false,
                    );
                    self.clamp_vi();
                }
            }
        }
        true
    }
}
