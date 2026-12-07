// Modelled on Src/Zle/zle_move.c and zle_word.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

impl Editor {
    pub(super) fn motion(&mut self, w: &str, words: &str, count: usize, operator: bool) -> bool {
        let l = &mut self.line;
        let mut p = l.cursor;
        let len = l.text.len();
        let class = |c: char| {
            if matches!(c, ' ' | '\t') {
                0
            } else if c == '\n' {
                3
            } else if w.contains("blank-word") || c.is_alphanumeric() || c == '_' {
                1
            } else {
                2
            }
        };
        let word = |c: char| c.is_alphanumeric() || words.contains(c);
        for _ in 0..count {
            match w {
                "backward-char" => p = p.saturating_sub(1),
                "forward-char" => p = (p + 1).min(len),
                "vi-backward-char" => p = p.saturating_sub(1).max(l.bol(p)),
                "vi-forward-char" => p = (p + 1).min(l.eol(p)),
                "beginning-of-line" | "vi-beginning-of-line" | "vi-digit-or-beginning-of-line" => {
                    p = l.bol(p)
                }
                "vi-first-non-blank" => p = l.first_nonblank(p),
                "end-of-line" | "vi-end-of-line" => p = l.eol(p),
                "forward-word" => {
                    while p < len && word(l.text[p]) {
                        p += 1;
                    }
                    while p < len && !word(l.text[p]) {
                        p += 1;
                    }
                }
                "emacs-forward-word" => {
                    while p < len && !word(l.text[p]) {
                        p += 1;
                    }
                    while p < len && word(l.text[p]) {
                        p += 1;
                    }
                }
                "backward-word" | "emacs-backward-word" => {
                    while p > 0 && !word(l.text[p - 1]) {
                        p -= 1;
                    }
                    while p > 0 && word(l.text[p - 1]) {
                        p -= 1;
                    }
                }
                "vi-forward-word" | "vi-forward-blank-word" => {
                    if p < len {
                        let k = class(l.text[p]);
                        while p < len
                            && class(l.text[p]) == k
                            && (!w.contains("blank-word") || !l.text[p].is_whitespace())
                        {
                            p += 1;
                        }
                        let mut newlines = usize::from(l.text.get(p) == Some(&'\n'));
                        while p < len && newlines < 2 && l.text[p].is_whitespace() {
                            p += 1;
                            newlines += usize::from(l.text.get(p) == Some(&'\n'));
                        }
                    }
                }
                "vi-backward-word" | "vi-backward-blank-word" => {
                    let mut newlines = 0;
                    while p > 0 && l.text[p - 1].is_whitespace() {
                        newlines += usize::from(l.text[p - 1] == '\n');
                        if newlines == 2 {
                            break;
                        }
                        p -= 1;
                    }
                    if p > 0 && !l.text[p - 1].is_whitespace() {
                        let k = class(l.text[p - 1]);
                        while p > 0 && class(l.text[p - 1]) == k {
                            p -= 1;
                        }
                    }
                }
                "vi-forward-word-end" | "vi-forward-blank-word-end" => {
                    p = (p + 1).min(len);
                    while p < len && l.text[p].is_whitespace() {
                        p += 1;
                    }
                    if p < len {
                        let k = class(l.text[p]);
                        while p + 1 < len && class(l.text[p + 1]) == k {
                            p += 1;
                        }
                    }
                }
                "vi-backward-word-end" | "vi-backward-blank-word-end" => {
                    let k = l.text.get(p).copied().map(class);
                    while p > 0
                        && Some(class(l.text[p - 1])) == k
                        && !matches!(l.text[p - 1], ' ' | '\t')
                    {
                        p -= 1;
                    }
                    while p > 0
                        && (matches!(l.text[p - 1], ' ' | '\t')
                            || w.contains("blank-word") && l.text[p - 1] == '\n')
                    {
                        p -= 1;
                    }
                    p = p.saturating_sub(1);
                }
                "vi-match-bracket" => {
                    let Some(at) = (p..l.eol(p)).find(|i| "()[]{}".contains(l.text[*i])) else {
                        return false;
                    };
                    let c = l.text[at];
                    let n = "()[]{}".find(c).unwrap();
                    let mate = b"()[]{}"[n ^ 1] as char;
                    let mut depth = 1;
                    let mut i = at;
                    loop {
                        if n.is_multiple_of(2) {
                            i += 1;
                            if i >= len {
                                return false;
                            }
                        } else if i > 0 {
                            i -= 1;
                        } else {
                            return false;
                        }
                        if l.text[i] == c {
                            depth += 1;
                        } else if l.text[i] == mate {
                            depth -= 1;
                            if depth == 0 {
                                p = i;
                                break;
                            }
                        }
                    }
                }
                "vi-goto-column" => {
                    p = (l.bol(p) + count.saturating_sub(1)).min(l.eol(p));
                    break;
                }
                _ => return false,
            }
        }
        l.cursor = p;
        if !operator {
            self.clamp_vi();
        }
        true
    }
}
