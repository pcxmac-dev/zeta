// Common prefix/suffix edits as in mkundoent, Src/Zle/zle_utils.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::{display::Region, editor::Line};

#[derive(Clone)]
pub(super) struct Change {
    pub event: usize,
    offset: usize,
    removed: Vec<char>,
    inserted: Vec<char>,
    before: (usize, usize),
    after: (usize, usize),
}
impl Change {
    pub fn between(old: &Line, new: &Line) -> Option<Self> {
        if old.event != new.event || old.text == new.text {
            return None;
        }
        let offset = old
            .text
            .iter()
            .zip(&new.text)
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = old.text[offset..]
            .iter()
            .rev()
            .zip(new.text[offset..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        Some(Self {
            event: old.event,
            offset,
            removed: old.text[offset..old.text.len() - suffix].to_vec(),
            inserted: new.text[offset..new.text.len() - suffix].to_vec(),
            before: (old.cursor, old.mark),
            after: (new.cursor, new.mark),
        })
    }
    pub fn apply(&self, line: &mut Line, regions: &mut [Region], redo: bool) -> bool {
        let (erase, insert, (cursor, mark)) = if redo {
            (&self.removed, &self.inserted, self.after)
        } else {
            (&self.inserted, &self.removed, self.before)
        };
        let span = self.offset..self.offset + erase.len();
        if line.text.get(span.clone()) != Some(erase) {
            return false;
        }
        line.splice(span, insert).shift_regions(regions);
        line.cursor = cursor.min(line.text.len());
        line.mark = mark.min(line.text.len());
        true
    }
}
