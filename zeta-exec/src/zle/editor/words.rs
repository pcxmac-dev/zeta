// Word runs follow Src/Zle/zle_word.c. Text objects follow Src/Zle/textobjects.c.
// Paul Falstad's and Oliver Kiddle's notices apply. See LICENSE.md.
use super::{Editor, Range};

fn shell_words(text: &[char]) -> Vec<Range<usize>> {
    let s: String = text.iter().collect();
    let mut offsets: Vec<_> = s.char_indices().map(|(byte, _)| byte).collect();
    offsets.push(s.len());
    zeta_parse::history_tokens(&zeta_parse::decode_source(s.as_bytes()), false)
        .words
        .into_iter()
        .filter_map(|r| {
            Some(offsets.binary_search(&r.start).ok()?..offsets.binary_search(&r.end).ok()?)
        })
        .collect()
}
impl Editor {
    pub(super) fn word_object(&self, w: &str, count: usize) -> Option<Range<usize>> {
        let l = &self.line;
        let text = &l.text;
        let grow = self.visual.is_some() && l.cursor != l.mark;
        let back = grow && l.cursor < l.mark;
        let all = w.starts_with("select-a-");
        let blank = |c: char| matches!(c, ' ' | '\t');
        if w.ends_with("shell-word") {
            let words = shell_words(text);
            let i = words
                .iter()
                .position(|r| r.end > l.cursor.saturating_sub(1))?;
            let first = (i + 1).saturating_sub(count.max(1));
            let mut span = words[first].start..words[i].end;
            if all {
                while span.start > 0 && blank(text[span.start - 1]) {
                    span.start -= 1;
                }
            } else if span.len() >= 2 {
                let dollar = text[span.start] == '$';
                let ch = text[span.start + usize::from(dollar)];
                let end = match (dollar, ch) {
                    (true, '{') => '}',
                    (true, '(') => ')',
                    (_, '\'' | '"' | '\x60') => ch,
                    _ => '\0',
                };
                if end != '\0' && text[span.end - 1] == end {
                    span.start += 1 + usize::from(dollar);
                    span.end -= 1;
                }
            }
            return Some(span);
        }
        let mut p = if grow {
            l.cursor.checked_add_signed(if back { -1 } else { 1 })?
        } else {
            l.cursor
        };
        if p >= text.len() {
            return None;
        }
        if grow && !back && text[p] == '\n' && p + 1 < text.len() {
            p += 1;
        }
        let bol = l.bol(p);
        let eol = l.eol(p);
        let class = |c: char| {
            if blank(c) {
                0
            } else if w.ends_with("blank-word") || c.is_alphanumeric() || c == '_' {
                1
            } else {
                2
            }
        };
        let mut start = p;
        let mut end = p;
        if back {
            for _ in 0..count {
                let leading = blank(text[start]) || text[start] == '\n';
                if all && leading {
                    while start > 0 && text[start - 1] != '\n' {
                        start -= 1;
                        if !blank(text[start]) {
                            break;
                        }
                    }
                } else if !all && text[start] == '\n' && start > 0 && text[start - 1] != '\n' {
                    start -= 1;
                }
                let k = class(text[start]);
                while start > 0
                    && text[start] != '\n'
                    && text[start - 1] != '\n'
                    && class(text[start - 1]) == k
                {
                    start -= 1;
                }
                if all && !leading {
                    while start > 1 && blank(text[start - 1]) && text[start - 2] != '\n' {
                        start -= 1;
                    }
                }
                if start == 0 {
                    break;
                }
            }
            return Some(start..p + 1);
        }
        while start > bol && class(text[start - 1]) == class(text[p]) {
            start -= 1;
        }
        let mut took_blanks = false;
        for _ in 0..count {
            if end >= eol {
                break;
            }
            let k = class(text[end]);
            while end < eol && class(text[end]) == k {
                end += 1;
            }
            took_blanks = false;
            if all && end < eol && (k == 0 || class(text[end]) == 0) {
                let next = class(text[end]);
                while end < eol && class(text[end]) == next {
                    end += 1;
                }
                took_blanks = true;
            }
        }
        if all && !took_blanks && !blank(text[p]) {
            let mut left = start;
            while left > bol && blank(text[left - 1]) {
                left -= 1;
            }
            if left > bol {
                start = left;
            }
        }
        Some(start..end)
    }
    pub(super) fn edit_words(&mut self, w: &str, chars: &str) -> bool {
        let p = self.line.cursor;
        if w == "copy-prev-shell-word" || w == "copy-prev-word" {
            let text = &self.line.text[..p];
            let range = if w == "copy-prev-shell-word" {
                shell_words(text).pop()
            } else {
                let end = text.iter().rposition(|c| !c.is_whitespace()).map(|i| i + 1);
                end.map(|end| {
                    text[..end]
                        .iter()
                        .rposition(|c| c.is_whitespace())
                        .map_or(0, |i| i + 1)..end
                })
            };
            let Some(r) = range else { return false };
            let word: String = text[r].iter().collect();
            self.insert(&word);
            return true;
        }
        let word = |c: char| c.is_alphanumeric() || chars.contains(c);
        let line = &mut self.line;
        let bol = line.bol(p);
        let eol = line.eol(p);
        let mut runs = Vec::new();
        let mut at = bol;
        while at < eol {
            if !word(line.text[at]) {
                at += 1;
                continue;
            }
            let start = at;
            while at < eol && word(line.text[at]) {
                at += 1;
            }
            runs.push(start..at);
        }
        if runs.len() < 2 {
            return false;
        }
        let i = runs
            .iter()
            .position(|r| r.end > p)
            .unwrap_or(runs.len() - 1)
            .max(1);
        let a = &runs[i - 1];
        let b = &runs[i];
        let mut swap = line.text[b.clone()].to_vec();
        swap.extend(&line.text[a.end..b.start]);
        swap.extend(&line.text[a.clone()]);
        line.splice(a.start..b.end, &swap);
        line.cursor = b.end;
        true
    }
}
