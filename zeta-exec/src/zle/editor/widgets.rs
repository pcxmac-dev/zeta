// Modelled on Src/Zle/zle_misc.c and zle_vi.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

impl Editor {
    pub(in crate::zle) fn builtin(
        &mut self,
        w: &str,
        args: &[Vec<u8>],
        h: &History,
        words: &str,
        extended_glob: bool,
    ) -> bool {
        let n = self.count();
        let p = self.line.cursor;
        let len = self.line.text.len();
        let bol = self.line.bol(p);
        let eol = self.line.eol(p);
        if w == "digit-argument" || w == "vi-digit-or-beginning-of-line" && self.numeric.is_some() {
            let digit = self
                .keys
                .last()
                .copied()
                .unwrap_or(b'0')
                .saturating_sub(b'0') as i32;
            if digit > 9 {
                return false;
            }
            let old = self.numeric.unwrap_or(0);
            self.numeric = Some(if self.last == "neg-argument" {
                -digit
            } else {
                old.saturating_mul(10)
                    .saturating_add(if old < 0 { -digit } else { digit })
            });
            return true;
        }
        let w = if self.numeric.is_some_and(|n| n < 0) {
            match w {
                "forward-char" => "backward-char",
                "backward-char" => "forward-char",
                "vi-forward-char" => "vi-backward-char",
                "vi-backward-char" => "vi-forward-char",
                "forward-word" => "backward-word",
                "backward-word" => "forward-word",
                "emacs-forward-word" => "emacs-backward-word",
                "emacs-backward-word" => "emacs-forward-word",
                "kill-word" => "backward-kill-word",
                "backward-kill-word" => "kill-word",
                "delete-char" => "backward-delete-char",
                "backward-delete-char" => "delete-char",
                "up-line-or-history" => "down-line-or-history",
                "down-line-or-history" => "up-line-or-history",
                "up-history" => "down-history",
                "down-history" => "up-history",
                other => other,
            }
        } else {
            w
        };
        if !w.contains("line-or-history")
            && !matches!(
                w,
                "up-line" | "down-line" | "vi-yank" | "vi-delete" | "vi-change"
            )
        {
            self.goal_col = None;
        }
        if let Some((op, m)) = self.operator.take() {
            let count = n.saturating_mul(m).min(1_000_000);
            if let Some(change) = &mut self.recording
                && (self.numeric.is_some() || m != 1)
            {
                change.count = Some(count as i32);
            }
            if matches!(w, "visual-mode" | "visual-line-mode") {
                self.force_line = Some(w == "visual-line-mode");
                self.operator = Some((op, m));
                return true;
            }
            if w.starts_with("vi-find-") {
                self.pending = Some(w.into());
                self.find_operator = Some(op);
                self.numeric = Some(count as i32);
                return true;
            }
            let line_motion = w == op
                || matches!(
                    w,
                    "down-line-or-history"
                        | "up-line-or-history"
                        | "down-line"
                        | "up-line"
                        | "vi-up-line-or-history"
                        | "vi-down-line-or-history"
                );
            let whole = self.force_line.take().unwrap_or(line_motion);
            if w.starts_with("select-") {
                let Some(range) = self.word_object(w, count) else {
                    return false;
                };
                self.operate(&op, range, whole);
                self.clamp_vi();
                return true;
            }
            if line_motion && w != op {
                for _ in 0..count {
                    if !self.vertical(w.contains("down")) {
                        break;
                    }
                }
                self.clamp_vi();
            } else if w == op {
                for _ in 1..count {
                    if !self.vertical(true) {
                        break;
                    }
                }
            } else if !self.motion(w, words, count, true) {
                return false;
            }
            let mut end = self.line.cursor;
            if w.starts_with("vi-") && w.ends_with("line-or-history") {
                end = self.line.first_nonblank(end);
            }
            if op == "vi-change"
                && matches!(w, "vi-forward-word" | "vi-forward-blank-word")
                && p < len
                && !self.line.text[p].is_whitespace()
            {
                while end > p + 1 && self.line.text[end - 1].is_whitespace() {
                    end -= 1;
                }
            }
            let inclusive = w.contains("word-end") || w == "vi-match-bracket";
            let mut range = p.min(end)..(p.max(end) + usize::from(inclusive)).min(len);
            if !whole && !range.is_empty() && self.line.text[range.end - 1] == '\n' {
                range.end -= 1;
            }
            if whole && op == "vi-yank" {
                self.line.cursor = range.start;
            }
            self.operate(&op, range, whole);
            self.clamp_vi();
            return true;
        }
        if n > 0 && self.motion(w, words, n, false) {
            return true;
        }
        match w {
            "self-insert" | "self-insert-unmeta" => {
                let k = if w.ends_with("unmeta") {
                    self.keys
                        .last_chunk::<1>()
                        .map(|v| v.as_slice())
                        .unwrap_or_default()
                } else {
                    &self.keys
                };
                let s = String::from_utf8_lossy(k).replace('\r', "\n");
                for _ in 0..n {
                    self.insert(&s);
                }
            }
            "accept-line" | "accept-line-and-down-history" | "accept-and-hold" => {
                if w == "accept-and-hold" {
                    self.memory
                        .stack
                        .push((self.line.text.iter().collect::<String>().into_bytes(), p));
                }
                if w == "accept-line-and-down-history" {
                    self.memory.next = h
                        .search(Some(self.line.event), b"", Direction::Forward)
                        .map(|e| e.number);
                }
                self.result = Outcome::Accept;
            }
            "send-break" => self.result = Outcome::Interrupt,
            "push-line" | "push-line-or-edit" | "push-input" => {
                self.memory
                    .stack
                    .push((self.line.text.iter().collect::<String>().into_bytes(), p));
                self.line.splice(0..len, &[]);
            }
            "get-line" => {
                let Some((s, _)) = self.memory.stack.pop() else {
                    return false;
                };
                self.insert(&String::from_utf8_lossy(&s));
            }
            "quote-line" | "quote-region" => {
                let span = if w == "quote-line" {
                    0..len
                } else {
                    p.min(self.line.mark)..p.max(self.line.mark)
                };
                let text: String = self.line.text[span.clone()].iter().collect();
                let quoted: Vec<_> = format!("'{}'", text.replace('\'', "'\\''"))
                    .chars()
                    .collect();
                let start = span.start;
                if w == "quote-line" {
                    // quoteline replaces the whole line in place.
                    self.line.splice(span, &quoted);
                } else {
                    self.splice(span, &quoted);
                }
                self.line.cursor = start + quoted.len();
            }
            "copy-prev-word" | "copy-prev-shell-word" | "transpose-words" => {
                for _ in 0..n {
                    if !self.edit_words(w, words) {
                        return false;
                    }
                }
            }
            "insert-last-word" => {
                let Some(entry) = h.search(Some(self.line.event), b"", Direction::Backward) else {
                    return false;
                };
                let ranges =
                    zeta_parse::history_tokens(&zeta_parse::decode_source(&entry.command), false)
                        .words;
                let Some(r) = self
                    .numeric
                    .and_then(|n| ranges.get(n.saturating_sub(1) as usize))
                    .or_else(|| ranges.last())
                else {
                    return false;
                };
                self.insert(&String::from_utf8_lossy(&entry.command[r.clone()]));
            }
            "pound-insert" | "vi-pound-insert" => {
                if self.line.text.first() == Some(&'#') {
                    self.splice(0..1, &[]);
                } else {
                    self.splice(0..0, &['#']);
                }
                if w.starts_with("vi-") {
                    self.result = Outcome::Accept;
                }
            }
            "clear-screen" => {
                self.clear_screen = true;
                self.redraw = true;
            }
            "redisplay" => self.redraw = true,
            "set-mark-command" => self.line.mark = p,
            "what-cursor-position" => {
                let ch = self.line.text.get(p).map_or_else(
                    || "EOF".to_owned(),
                    |&c| {
                        let name = match c {
                            ' ' => "SPC".into(),
                            '\t' => "TAB".into(),
                            '\n' => "LFD".into(),
                            _ => c.to_string(),
                        };
                        let code = u32::from(c);
                        format!("Char: {name} (0{code:o}, {code}, 0x{code:x})")
                    },
                );
                let percent = p.saturating_mul(100).checked_div(len).unwrap_or(0);
                self.message = format!(
                    "{ch}  point {} of {}({percent}%)  column {}",
                    p + 1,
                    len + 1,
                    p - bol
                );
            }
            "exchange-point-and-mark" => std::mem::swap(&mut self.line.cursor, &mut self.line.mark),
            "overwrite-mode" => self.overwrite = !self.overwrite,
            "undo" | "redo" => {
                for _ in 0..n {
                    let redo = w == "redo";
                    let stack = if redo { &mut self.redo } else { &mut self.undo };
                    let Some(change) = stack.last() else {
                        return false;
                    };
                    if change.event != self.line.event {
                        let event = change.event;
                        return self.visit(h, event);
                    }
                    if !change.apply(&mut self.line, &mut self.regions, redo) {
                        return false;
                    }
                    let change = stack.pop().unwrap();
                    if redo {
                        self.undo.push(change);
                    } else {
                        self.redo.push(change);
                    }
                }
            }
            "split-undo" => {
                if let Some(old) = self.vi_group.replace(self.line.clone()) {
                    self.undo.truncate(self.vi_undo_start);
                    self.remember(old);
                    self.vi_undo_start = self.undo.len();
                }
            }
            "kill-region" | "copy-region-as-kill" => self.cut(
                p.min(self.line.mark)..p.max(self.line.mark),
                true,
                false,
                w.starts_with("copy"),
            ),
            "kill-line" | "vi-kill-eol" | "vi-change-eol" => {
                if self.visual.is_some() && w.starts_with("vi-") {
                    self.operate(
                        if w == "vi-change-eol" {
                            "vi-change"
                        } else {
                            "vi-delete"
                        },
                        p.min(self.line.mark)..p.max(self.line.mark),
                        true,
                    );
                    return true;
                }
                self.cut(
                    p..if p == eol && w == "kill-line" {
                        (eol + 1).min(len)
                    } else {
                        eol
                    },
                    true,
                    false,
                    false,
                );
                if w == "vi-change-eol" {
                    self.begin_insert();
                }
            }
            "kill-buffer" => self.cut(0..len, true, false, false),
            "kill-whole-line" => self.cut(bol..(eol + 1).min(len), true, true, false),
            "backward-kill-line" | "vi-kill-line" => self.cut(bol..p, true, false, false),
            "backward-delete-char" | "vi-backward-delete-char" => {
                let start = p.saturating_sub(n);
                self.cut(
                    if w.starts_with("vi-") {
                        start.max(bol)
                    } else {
                        start
                    }..p,
                    w == "vi-backward-delete-char" && self.map == "vicmd",
                    false,
                    false,
                );
            }
            "delete-char" | "vi-delete-char" | "delete-char-or-list" | "vi-substitute" => {
                if len == 0 && w == "delete-char-or-list" {
                    self.result = Outcome::Eof;
                } else {
                    let end = if w.starts_with("vi-") { eol } else { len };
                    self.cut(p..(p + n).min(end), w.starts_with("vi-"), false, false);
                    if w == "vi-substitute" {
                        self.begin_insert();
                    }
                }
            }
            "backward-kill-word"
            | "vi-backward-kill-word"
            | "backward-delete-word"
            | "kill-word"
            | "delete-word" => {
                self.motion(
                    if w.starts_with("vi-") {
                        "vi-backward-word"
                    } else if w.contains("backward") {
                        "backward-word"
                    } else {
                        "emacs-forward-word"
                    },
                    words,
                    n,
                    true,
                );
                let end = self.line.cursor;
                self.line.cursor = p;
                self.cut(p.min(end)..p.max(end), w.contains("kill"), false, false);
            }
            "transpose-chars" | "gosmacs-transpose-chars" => {
                if len < 2 || p == 0 {
                    return false;
                }
                let i = if w == "gosmacs-transpose-chars" {
                    p.saturating_sub(1)
                } else {
                    p.min(len - 1)
                };
                if i == 0 {
                    return false;
                }
                self.line.text.swap(i, i - 1);
                self.line.cursor = i + 1;
            }
            "up-case-word" | "down-case-word" | "capitalize-word" => {
                self.motion("emacs-forward-word", words, n, true);
                let end = self.line.cursor;
                let mut first = true;
                let s = self.line.text[p..end]
                    .iter()
                    .map(|c| {
                        let upper = w == "up-case-word" || w == "capitalize-word" && first;
                        first = !(c.is_alphanumeric() || words.contains(*c));
                        if upper {
                            c.to_uppercase().collect::<String>()
                        } else {
                            c.to_lowercase().collect()
                        }
                    })
                    .collect::<String>();
                self.line.splice(p..end, &s.chars().collect::<Vec<_>>());
            }
            "yank" | "vi-put-after" | "vi-put-before" | "put-replace-selection" => {
                for _ in 0..n {
                    if !self.paste(w.ends_with("after"), w.starts_with("vi-")) {
                        return false;
                    }
                }
            }
            "yank-pop" => {
                if !matches!(
                    self.last.as_str(),
                    "yank" | "yank-pop" | "vi-put-before" | "vi-put-after"
                ) {
                    return false;
                }
                let Some(last) = self.last_yank.clone() else {
                    return false;
                };
                if self.memory.ring.len() < 2 || last.span.end > self.line.text.len() {
                    return false;
                }
                let index = (last.index + 1) % self.memory.ring.len();
                let (text, whole) = self.memory.ring[index].clone();
                self.splice(last.span, &[]);
                self.line.cursor = last.cursor.min(self.line.text.len());
                self.paste_item(text, whole, last.after, last.vi, index);
            }
            "up-line"
            | "down-line"
            | "up-line-or-history"
            | "down-line-or-history"
            | "vi-up-line-or-history"
            | "vi-down-line-or-history"
            | "up-history"
            | "down-history" => {
                let down = w.contains("down");
                for _ in 0..n {
                    if w.contains("line") && self.vertical(down) {
                        continue;
                    }
                    if !w.ends_with("history") || !self.history(h, down, None) {
                        return false;
                    }
                }
            }
            "beginning-of-buffer-or-history" if bol > 0 => self.line.cursor = 0,
            "infer-next-history" | "accept-and-infer-next-history" => {
                let start = if w.starts_with("accept") {
                    self.current
                } else {
                    self.line.event
                };
                let events = h.entries();
                let before = events.partition_point(|e| e.number < start);
                let text: String = self.line.text.iter().collect();
                let Some(next) = events[..before]
                    .windows(2)
                    .rev()
                    .find(|pair| pair[0].command == text.as_bytes())
                    .map(|pair| pair[1].number)
                else {
                    return false;
                };
                if w.starts_with("accept") {
                    self.memory.next = Some(next);
                    self.result = Outcome::Accept;
                } else {
                    return self.visit(h, next);
                }
            }
            "end-of-buffer-or-history" if eol < len => self.line.cursor = len,
            "beginning-of-history" | "beginning-of-buffer-or-history" => {
                if let Some(e) = h.entries().first() {
                    self.visit(h, e.number);
                }
            }
            "end-of-history" | "end-of-buffer-or-history" | "vi-fetch-history" => {
                self.visit(
                    h,
                    if w == "vi-fetch-history" {
                        self.numeric.map_or(self.current, |v| v.max(0) as usize)
                    } else {
                        self.current
                    },
                );
            }
            "history-beginning-search-backward" | "history-beginning-search-forward" => {
                let prefix: String = self.line.text[..p].iter().collect();
                for _ in 0..n {
                    if !self.history(h, w.ends_with("forward"), Some(&prefix)) {
                        return false;
                    }
                }
                self.line.cursor = p.min(self.line.text.len());
            }
            "history-search-backward" | "history-search-forward" => {
                let head = args.first().map_or_else(
                    || {
                        self.line
                            .text
                            .iter()
                            .take(
                                self.line
                                    .text
                                    .iter()
                                    .position(|c| c.is_whitespace())
                                    .map_or(len, |p| p + 1),
                            )
                            .collect()
                    },
                    |s| String::from_utf8_lossy(s).into_owned(),
                );
                for _ in 0..n {
                    if !self.history(h, w.ends_with("forward"), Some(&head)) {
                        return false;
                    }
                }
            }
            "history-incremental-search-backward"
            | "history-incremental-search-forward"
            | "history-incremental-pattern-search-backward"
            | "history-incremental-pattern-search-forward"
            | "vi-history-search-backward"
            | "vi-history-search-forward" => {
                self.search = Some(Search {
                    origin: self.line.clone(),
                    query: args
                        .first()
                        .map(|s| String::from_utf8_lossy(s).into_owned())
                        .unwrap_or_default(),
                    forward: w.ends_with("forward"),
                    failed: false,
                    vi: w.starts_with("vi-"),
                    original_direction: w.ends_with("forward"),
                    pattern: w.contains("-pattern-"),
                    extended_glob,
                    matched: None,
                    sensitive: self.numeric.is_some(),
                });
                if !w.starts_with("vi-") {
                    self.search(h, false);
                }
            }
            "vi-repeat-search" | "vi-rev-repeat-search" => {
                return self.vi_search(h, w == "vi-rev-repeat-search");
            }
            "vi-cmd-mode" => {
                self.map = "vicmd".into();
                self.overwrite = false;
                if p > bol {
                    self.line.cursor -= 1;
                }
                if let Some(old) = self.vi_group.take() {
                    self.undo.truncate(self.vi_undo_start);
                    if let Some(change) = Change::between(&old, &self.line) {
                        self.undo.push(change);
                    }
                }
                self.visual = None;
            }
            "vi-insert" | "vi-add-next" | "vi-insert-bol" | "vi-add-eol" | "vi-replace" => {
                self.line.cursor = match w {
                    "vi-add-next" => (p + 1).min(eol),
                    "vi-insert-bol" => self.line.first_nonblank(p),
                    "vi-add-eol" => eol,
                    _ => p,
                };
                self.begin_insert();
                self.overwrite = w == "vi-replace";
            }
            "vi-open-line-above" | "vi-open-line-below" => {
                self.begin_insert();
                let at = if w.ends_with("above") { bol } else { eol };
                self.splice(at..at, &['\n']);
                self.line.cursor = at + usize::from(w.ends_with("below"));
            }
            "vi-join" => {
                for _ in 0..n.saturating_sub(1).max(1) {
                    let i = self.line.eol(self.line.cursor);
                    if i == self.line.text.len() {
                        break;
                    }
                    let end = self.line.first_nonblank(i + 1);
                    self.splice(i..end, &[' ']);
                    self.line.cursor = i;
                }
            }
            "vi-change-whole-line" | "vi-yank-whole-line" => self.operate(
                if w.contains("change") {
                    "vi-change"
                } else {
                    "vi-yank"
                },
                bol..eol,
                true,
            ),
            "vi-delete" | "vi-change" | "vi-yank" | "vi-indent" | "vi-unindent" | "vi-up-case"
            | "vi-down-case" | "vi-oper-swap-case" => {
                if let Some(linewise) = self.visual {
                    if len == 0 {
                        return false;
                    }
                    self.operate(
                        w,
                        p.min(self.line.mark)
                            ..(p.max(self.line.mark) + usize::from(!linewise)).min(len),
                        linewise,
                    );
                } else {
                    self.operator = Some((w.into(), n));
                }
            }
            "visual-mode" | "visual-line-mode" => {
                self.visual = if self.visual.is_some() {
                    None
                } else {
                    self.line.mark = p;
                    Some(w == "visual-line-mode")
                };
            }
            "deactivate-region" => self.visual = None,
            _ if w.starts_with("select-") && self.visual.is_some() => {
                let Some(range) = self.word_object(w, n) else {
                    return false;
                };
                if w.ends_with("shell-word") {
                    self.line.mark = range.start;
                    self.line.cursor = range.end.saturating_sub(1);
                } else if p >= self.line.mark {
                    self.line.mark = self.line.mark.min(range.start);
                    self.line.cursor = range.end.saturating_sub(1);
                } else {
                    self.line.mark = self.line.mark.max(range.end.saturating_sub(1));
                    self.line.cursor = range.start;
                }
            }
            "vi-swap-case" => {
                if p == eol {
                    return false;
                }
                let end = (p + n).min(eol);
                for c in &mut self.line.text[p..end] {
                    *c = if c.is_uppercase() {
                        c.to_lowercase().next().unwrap()
                    } else {
                        c.to_uppercase().next().unwrap()
                    };
                }
                self.line.cursor = end;
            }
            "vi-repeat-find" | "vi-rev-repeat-find" => {
                let Some((mut find, c)) = self.last_find.clone() else {
                    return false;
                };
                if w == "vi-rev-repeat-find" {
                    find = if find.contains("next") {
                        find.replace("next", "prev")
                    } else {
                        find.replace("prev", "next")
                    };
                }
                return self.literal(&find, c);
            }
            "vi-replace-chars" if self.visual.is_none() && p + n > eol && !self.replaying => {
                return false;
            }
            "quoted-insert"
            | "vi-quoted-insert"
            | "vi-set-mark"
            | "vi-set-buffer"
            | "vi-goto-mark"
            | "vi-goto-mark-line"
            | "vi-replace-chars"
            | "vi-find-next-char"
            | "vi-find-prev-char"
            | "vi-find-next-char-skip"
            | "vi-find-prev-char-skip" => self.pending = Some(w.into()),
            "execute-named-cmd" => self.named = Some(String::new()),
            "neg-argument" => self.numeric = Some(-1),
            "universal-argument" => {
                self.numeric = Some(self.numeric.unwrap_or(1).saturating_mul(4))
            }
            _ => return false,
        }
        self.clamp_vi();
        true
    }
}
