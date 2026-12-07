// Modelled on Src/Zle/zle_hist.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

impl Editor {
    pub(super) fn visit(&mut self, h: &History, event: usize) -> bool {
        if event == self.line.event {
            return true;
        }
        let next = self.drafts.get(&event).cloned().or_else(|| {
            h.get(event)
                .map(|e| Line::new(&String::from_utf8_lossy(&e.command), event))
        });
        if let Some(next) = next {
            let old = std::mem::replace(&mut self.line, next);
            self.drafts.insert(old.event, old);
            true
        } else {
            false
        }
    }
    pub(super) fn history(&mut self, h: &History, forward: bool, prefix: Option<&str>) -> bool {
        let dir = if forward {
            Direction::Forward
        } else {
            Direction::Backward
        };
        let mut at = self.line.event;
        while let Some(e) = h.search(Some(at), prefix.unwrap_or("").as_bytes(), dir) {
            at = e.number;
            if prefix.is_none_or(|p| e.command.starts_with(p.as_bytes())) {
                return self.visit(h, at);
            }
        }
        forward && at != self.current && self.visit(h, self.current)
    }
    pub(in crate::zle) fn search(&mut self, h: &History, repeat: bool) -> bool {
        let s = self.search.as_ref().unwrap();
        if s.query.is_empty() && !repeat {
            self.line = s.origin.clone();
            self.search.as_mut().unwrap().failed = false;
            return true;
        }
        let (forward, query, origin) = (s.forward, s.query.clone(), s.origin.clone());
        let start = if repeat { self.line.clone() } else { origin };
        let anchored = query.starts_with('^');
        let needle: Vec<_> = query.strip_prefix('^').unwrap_or(&query).chars().collect();
        let same = |a: &char, b: &char| {
            a == b || !s.sensitive && !b.is_uppercase() && a.to_lowercase().eq(b.to_lowercase())
        };
        let pattern = if s.pattern {
            match crate::pattern::Pattern::compile(
                query.strip_prefix('^').unwrap_or(&query).as_bytes(),
                s.extended_glob,
                crate::pattern::Flags::search(s.sensitive),
            ) {
                Ok(p) => Some(p),
                Err(_) => {
                    self.search.as_mut().unwrap().failed = true;
                    return false;
                }
            }
        } else {
            None
        };
        let previous = s.matched.clone();
        let mut candidates: Vec<_> =
            h.entries()
                .iter()
                .map(|e| {
                    self.drafts.get(&e.number).cloned().unwrap_or_else(|| {
                        Line::new(&String::from_utf8_lossy(&e.command), e.number)
                    })
                })
                .collect();
        if let Some(draft) = self.drafts.get(&self.current) {
            candidates.push(draft.clone());
        } else {
            candidates.push(self.search.as_ref().unwrap().origin.clone());
        }
        if !forward {
            candidates.reverse();
        }
        let mut last_match = None;
        let mut seen = std::collections::HashSet::new();
        for mut line in candidates {
            let mut offsets = 0..=line.text.len();
            let find = |i: usize| {
                if anchored && i != 0 {
                    return None;
                }
                let end = if let Some(p) = &pattern {
                    p.prefix_end(&line.text, i)?
                } else {
                    let tail = line.text.get(i..i + needle.len())?;
                    if !tail.iter().zip(&needle).all(|(a, b)| same(a, b)) {
                        return None;
                    }
                    i + needle.len()
                };
                Some(i..end)
            };
            let any = offsets.clone().any(|i| find(i).is_some());
            if !any {
                continue;
            }
            let duplicate = if h.settings.find_no_dups {
                !seen.insert(line.text.clone())
            } else {
                last_match.replace(line.text.clone()).as_ref() == Some(&line.text)
            };
            if duplicate {
                continue;
            }
            if forward && line.event < start.event || !forward && line.event > start.event {
                continue;
            }
            let matched = |i: usize| {
                let r = find(i)?;
                let valid = line.event != start.event
                    || if repeat && let Some(prev) = &previous {
                        if forward {
                            i > prev.start
                        } else {
                            i < prev.start
                        }
                    } else if forward {
                        i >= start.cursor
                    } else {
                        r.end <= start.cursor
                    };
                valid.then_some(r)
            };
            let found = if forward {
                offsets.find_map(matched)
            } else {
                offsets.rev().find_map(matched)
            };
            if let Some(range) = found {
                line.cursor = if forward { range.end } else { range.start };
                self.drafts
                    .entry(s.origin.event)
                    .or_insert_with(|| s.origin.clone());
                self.line = line;
                self.search.as_mut().unwrap().matched = Some(range);
                self.search.as_mut().unwrap().failed = false;
                return true;
            }
        }
        self.search.as_mut().unwrap().failed = true;
        false
    }
    pub(in crate::zle) fn finish_vi_search(&mut self, h: &History) -> bool {
        let search = self.search.take().unwrap();
        let query = if search.query.is_empty() {
            self.memory
                .vi_search
                .as_ref()
                .map(|(q, _)| q.clone())
                .unwrap_or_default()
        } else {
            search.query
        };
        self.memory.vi_search = Some((query, search.forward));
        self.vi_search(h, false)
    }
    pub(super) fn vi_search(&mut self, h: &History, reverse: bool) -> bool {
        let Some((query, forward)) = &self.memory.vi_search else {
            return false;
        };
        let forward = *forward != reverse;
        let dir = if forward {
            Direction::Forward
        } else {
            Direction::Backward
        };
        let anchored = query.starts_with('^');
        let q = query.strip_prefix('^').unwrap_or(query).as_bytes();
        let mut at = self.line.event;
        let mut n = self.count();
        while let Some(e) = h.search(Some(at), q, dir) {
            at = e.number;
            if !anchored || e.command.starts_with(q) {
                n = n.saturating_sub(1);
                if n == 0 {
                    let ok = self.visit(h, at);
                    self.clamp_vi();
                    return ok;
                }
            }
        }
        false
    }
}
