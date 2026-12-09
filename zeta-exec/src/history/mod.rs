//! Shell history, following zsh Src/hist.c. Paul Falstad's notice applies (LICENSE.md).
mod expand;
mod file;
pub use expand::{Action, Expansion};
pub use file::WriteMode;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub number: usize,
    pub command: Vec<u8>,
    pub start: u64,
    pub elapsed: u64,
    injected_words: Option<Vec<Range<usize>>>,
    pub(crate) imported: bool,
    pub(crate) foreign: bool,
    written: bool,
    temporary: bool,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub size: usize,
    pub save: usize,
    pub file: Option<PathBuf>,
    pub extended: bool,
    pub append: bool,
    pub incremental: bool,
    pub share: bool,
    pub ignore_dups: bool,
    pub ignore_all_dups: bool,
    pub ignore_space: bool,
    pub reduce_blanks: bool,
    pub no_store: bool,
    pub expire_dups_first: bool,
    pub find_no_dups: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            size: 30,
            save: 0,
            file: None,
            extended: false,
            append: true,
            incremental: false,
            share: false,
            ignore_dups: false,
            ignore_all_dups: false,
            ignore_space: false,
            reduce_blanks: false,
            no_store: false,
            expire_dups_first: false,
            find_no_dups: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Direction {
    Backward,
    Forward,
}

#[derive(Default, Clone)]
pub struct History {
    pub settings: Settings,
    entries: std::sync::Arc<Vec<Entry>>,
    pub(crate) number: usize,
    pub(crate) substitution: Option<(Vec<u8>, Vec<u8>)>,
    // The last observed tail identifies our position after a sibling rewrites a shared file.
    tails: HashMap<PathBuf, file::Cursor>,
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl History {
    // A spawned subshell inherits the history list, including event numbers
    // and word boundaries. Replaying print -s would tokenize each event and
    // truncate the list using the worker's initial HISTSIZE.
    pub(crate) fn encode_entries(&self) -> std::io::Result<Vec<u8>> {
        self.encode_selected(self.entries.iter())
    }

    fn encode_selected<'a>(
        &self,
        entries: impl Iterator<Item = &'a Entry>,
    ) -> std::io::Result<Vec<u8>> {
        let mut out = (self.number as u64).to_le_bytes().to_vec();
        for e in entries {
            out.extend((e.number as u64).to_le_bytes());
            out.extend(e.start.to_le_bytes());
            out.extend(e.elapsed.to_le_bytes());
            out.push(
                u8::from(e.imported)
                    | (u8::from(e.foreign) << 1)
                    | (u8::from(e.written) << 2)
                    | (u8::from(e.temporary) << 3)
                    | (u8::from(e.injected_words.is_some()) << 4),
            );
            super::jobs::write_field(&mut out, &e.command)?;
            if let Some(words) = &e.injected_words {
                out.extend((words.len() as u64).to_le_bytes());
                for range in words {
                    out.extend((range.start as u64).to_le_bytes());
                    out.extend((range.end as u64).to_le_bytes());
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn restore_entries(&mut self, mut bytes: &[u8]) -> std::io::Result<()> {
        use std::io::{self, Read};
        fn read_time(bytes: &mut &[u8]) -> io::Result<u64> {
            let mut raw = [0; 8];
            bytes.read_exact(&mut raw)?;
            Ok(u64::from_le_bytes(raw))
        }
        fn index(bytes: &mut &[u8]) -> io::Result<usize> {
            usize::try_from(read_time(bytes)?).map_err(io::Error::other)
        }
        let last = index(&mut bytes)?;
        let mut entries = Vec::new();
        while !bytes.is_empty() {
            let number = index(&mut bytes)?;
            let start = read_time(&mut bytes)?;
            let elapsed = read_time(&mut bytes)?;
            let mut flags = [0];
            bytes.read_exact(&mut flags)?;
            let flags = flags[0];
            let command = super::jobs::read_field(&mut bytes)?.to_vec();
            let injected_words = if flags & 16 != 0 {
                let mut words = Vec::new();
                for _ in 0..index(&mut bytes)? {
                    let range = index(&mut bytes)?..index(&mut bytes)?;
                    if command.get(range.clone()).is_none() {
                        return Err(io::Error::other("invalid worker history word boundary"));
                    }
                    words.push(range);
                }
                Some(words)
            } else {
                None
            };
            entries.push(Entry {
                number,
                command,
                start,
                elapsed,
                injected_words,
                imported: flags & 1 != 0,
                foreign: flags & 2 != 0,
                written: flags & 4 != 0,
                temporary: flags & 8 != 0,
            });
        }
        self.entries = entries.into();
        self.number = last;
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn delta(&self, base: &Self) -> std::io::Result<Vec<u8>> {
        if self.number == base.number && std::sync::Arc::ptr_eq(&self.entries, &base.entries) {
            return Ok(Vec::new());
        }
        let mut removed = Vec::new();
        let mut changed = Vec::new();
        let mut old = base.entries.iter().peekable();
        for entry in self.entries.iter() {
            while let Some(e) = old.next_if(|e| e.number < entry.number) {
                removed.extend((e.number as u64).to_le_bytes());
            }
            if old.next_if(|e| e.number == entry.number) != Some(entry) {
                changed.push(entry);
            }
        }
        for entry in old {
            removed.extend((entry.number as u64).to_le_bytes());
        }
        let mut out = Vec::new();
        super::jobs::write_field(&mut out, &removed)?;
        out.extend(self.encode_selected(changed.into_iter())?);
        Ok(out)
    }

    #[cfg(windows)]
    pub(crate) fn apply_delta(&mut self, mut bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let removed = super::jobs::read_field(&mut bytes)?;
        let (numbers, tail) = removed.as_chunks::<8>();
        if !tail.is_empty() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut changed = Self::default();
        changed.restore_entries(bytes)?;
        self.number = changed.number;
        let entries = std::sync::Arc::make_mut(&mut self.entries);
        if !numbers.is_empty() {
            let mut removed = numbers.iter().map(|n| u64::from_le_bytes(*n)).peekable();
            entries.retain(|e| removed.next_if_eq(&(e.number as u64)).is_none());
        }
        for entry in std::sync::Arc::unwrap_or_clone(changed.entries) {
            match entries.binary_search_by_key(&entry.number, |e| e.number) {
                Ok(i) => entries[i] = entry,
                Err(i) => entries.insert(i, entry),
            }
        }
        Ok(())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn get(&self, number: usize) -> Option<&Entry> {
        self.entries
            .binary_search_by_key(&number, |e| e.number)
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Find a substring strictly before/after the cursor. None starts at the end/beginning.
    pub fn search<'a>(
        &'a self,
        cursor: Option<usize>,
        needle: &[u8],
        direction: Direction,
    ) -> Option<&'a Entry> {
        let mut seen = HashSet::new();
        let mut adjacent = None;
        let mut visit = |e: &&'a Entry| {
            let text = e.command.as_slice();
            let distinct = if self.settings.find_no_dups {
                seen.insert(text)
            } else {
                adjacent.replace(text) != Some(text)
            };
            distinct
                && cursor.is_none_or(|n| match direction {
                    Direction::Forward => e.number > n,
                    Direction::Backward => e.number < n,
                })
                && (needle.is_empty() || e.command.windows(needle.len()).any(|s| s == needle))
        };
        match direction {
            Direction::Forward => self.entries.iter().find(&mut visit),
            Direction::Backward => self.entries.iter().rev().find(&mut visit),
        }
    }

    /// Accept a complete input event (without its terminating newline).
    pub fn record(&mut self, command: &[u8], start: u64) -> Option<usize> {
        self.insert(command, start, false)
    }
    pub fn inject(&mut self, command: &[u8]) -> Option<usize> {
        self.insert(command, now(), true)
    }

    pub(crate) fn inject_words(&mut self, args: &[Vec<u8>]) -> Option<usize> {
        let number = self.inject(&args.join(&b' '))?;
        let mut pos = 0;
        if let Some(e) = std::sync::Arc::make_mut(&mut self.entries).last_mut() {
            e.injected_words = Some(
                args.iter()
                    .map(|s| {
                        let start = pos;
                        pos += s.len() + 1;
                        start..pos - 1
                    })
                    .collect(),
            );
        }
        Some(number)
    }
    fn discard_temporary(&mut self) {
        if self.entries.last().is_some_and(|e| e.temporary) {
            self.discard_last();
        }
    }
    fn insert(&mut self, command: &[u8], start: u64, injected: bool) -> Option<usize> {
        if command.trim_ascii().is_empty() {
            if command.starts_with(b" ") {
                self.discard_temporary();
            }
            return None;
        }
        self.discard_temporary();
        let temporary = !injected
            && (self.settings.ignore_space && command.starts_with(b" ")
                || self.settings.no_store && history_builtin(command));
        let command = if self.settings.reduce_blanks && !injected {
            let mut reduced = reduce_blanks(command);
            if self.settings.ignore_space {
                let leading = command.iter().take_while(|&&b| b == b' ').count();
                reduced.splice(..0, command[..leading].iter().copied());
            }
            reduced
        } else {
            command.to_vec()
        };
        let duplicate = !temporary
            && (self.settings.ignore_dups || self.settings.ignore_all_dups)
            && self
                .entries
                .last()
                .is_some_and(|e| equal_command(&e.command, &command));
        let written = duplicate && self.entries.last().unwrap().written;
        if duplicate {
            self.discard_last();
        }
        if self.settings.ignore_all_dups && !temporary {
            std::sync::Arc::make_mut(&mut self.entries)
                .retain(|e| !equal_command(&e.command, &command));
        }
        self.number += 1;
        std::sync::Arc::make_mut(&mut self.entries).push(Entry {
            number: self.number,
            command,
            start,
            elapsed: 0,
            injected_words: None,
            written,
            imported: false,
            foreign: false,
            temporary,
        });
        self.resize();
        Some(self.number)
    }
    pub(crate) fn remove_current(&mut self, n: Option<usize>) {
        if self.entries.last().is_some_and(|e| Some(e.number) == n) {
            self.discard_last();
        }
    }
    fn discard_last(&mut self) {
        if let Some(entry) = std::sync::Arc::make_mut(&mut self.entries).pop() {
            self.number = entry.number - 1;
        }
    }
    pub fn finish(&mut self, number: usize, end: u64) {
        if let Some(e) = std::sync::Arc::make_mut(&mut self.entries)
            .iter_mut()
            .rev()
            .find(|e| e.number == number)
        {
            e.elapsed = end.saturating_sub(e.start);
        }
    }
    pub fn resize(&mut self) {
        let mut excess = self.entries.len().saturating_sub(self.settings.size);
        if excess == 0 {
            return;
        }
        if self.settings.expire_dups_first {
            let mut seen = HashSet::new();
            let duplicates: HashSet<_> = self
                .entries
                .iter()
                .rev()
                .filter(|e| !seen.insert(reduce_blanks(&e.command)))
                .map(|e| e.number)
                .collect();
            std::sync::Arc::make_mut(&mut self.entries).retain(|e| {
                if excess > 0 && duplicates.contains(&e.number) {
                    excess -= 1;
                    false
                } else {
                    true
                }
            });
        }
        std::sync::Arc::make_mut(&mut self.entries).drain(..excess);
    }
    pub fn deduplicate(&mut self) {
        let mut seen = HashSet::new();
        std::sync::Arc::make_mut(&mut self.entries).reverse();
        std::sync::Arc::make_mut(&mut self.entries)
            .retain(|e| seen.insert(reduce_blanks(&e.command)));
        std::sync::Arc::make_mut(&mut self.entries).reverse();
    }
}

fn equal_command(a: &[u8], b: &[u8]) -> bool {
    a == b || reduce_blanks(a) == reduce_blanks(b)
}

fn history_builtin(command: &[u8]) -> bool {
    let mut args = command
        .split(u8::is_ascii_whitespace)
        .filter(|s| !s.is_empty());
    let mut first = args.next();
    if first == Some(b"builtin") {
        first = args.next();
    }
    matches!(first, Some(b"history" | b"r"))
        || first == Some(b"fc")
            && args
                .next()
                .is_some_and(|a| a.starts_with(b"-") && a.contains(&b'l'))
}

// Word references keep quote and escape spelling, including nested substitutions.
fn words(line: &[u8]) -> Vec<Range<usize>> {
    zeta_parse::history_tokens(&zeta_parse::decode_source(line), false).words
}

fn reduce_blanks(line: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut end = 0;
    let mut tokens = zeta_parse::history_tokens(&zeta_parse::decode_source(line), false);
    tokens.words.extend(tokens.literal);
    tokens.words.sort_by_key(|r| r.start);
    for range in tokens.words {
        let gap = &line[end..range.start];
        if gap.contains(&b'\n') {
            out.extend_from_slice(gap);
        } else if !out.is_empty() && !gap.is_empty() {
            out.push(b' ');
        }
        end = range.end;
        out.extend_from_slice(&line[range]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_keep_event_numbers_and_quoted_blanks() {
        let mut h = History::default();
        h.settings.reduce_blanks = true;
        h.settings.ignore_dups = true;
        h.record(b" echo  'a  b'   c", 1);
        h.record(b"echo 'a  b' c", 2);
        assert_eq!(h.entries.len(), 1);
        assert_eq!((h.entries[0].number, h.entries[0].start), (1, 2));
        assert_eq!(h.entries[0].command, b"echo 'a  b' c");
        h.settings.ignore_space = true;
        h.record(b" private", 3);
        assert!(h.get(2).unwrap().temporary);
        assert_eq!(h.get(2).unwrap().command, b" private");
        h.settings.no_store = true;
        h.record(b"fc -ln", 4);
        assert!(h.get(2).unwrap().temporary);
        h.record(b"other", 5);
        h.settings.ignore_all_dups = true;
        h.record(b"echo 'a  b' c", 6);
        assert!(h.get(1).is_none());
        assert_eq!(h.get(3).unwrap().start, 6);
    }
    #[test]
    fn expiration_and_bidirectional_search() {
        let mut h = History::default();
        h.settings.size = 4;
        for cmd in [b"a", b"b", b"c", b"b"] {
            h.record(cmd, 0);
        }
        h.settings.find_no_dups = true;
        assert_eq!(h.search(Some(4), b"b", Direction::Backward), None);
        assert_eq!(h.search(None, b"b", Direction::Forward).unwrap().number, 2);
        h.settings.expire_dups_first = true;
        h.record(b"d", 0);
        assert!(h.get(1).is_some());
        assert!(h.get(2).is_none());
    }
}

#[cfg(test)]
#[test]
fn worker_receives_history_gaps_times_and_injected_word_boundaries() {
    let mut parent = History::default();
    parent.settings.size = 400;
    for n in 1..=400 {
        parent.record(format!("echo {n}").as_bytes(), 1000 + n);
    }
    parent.settings.size = 39;
    parent.resize();
    parent.inject_words(&[b"one word".to_vec(), Vec::new(), b"three".to_vec()]);
    let mut child = History::default();
    child
        .restore_entries(&parent.encode_entries().unwrap())
        .unwrap();
    assert_eq!(child.entries(), parent.entries());
    assert_eq!(child.number, parent.number);
}

#[cfg(windows)]
#[test]
fn standby_delta_handles_eviction_edits_and_number_reuse() {
    let mut base = History::default();
    base.settings.size = 3;
    for cmd in [b"first".as_slice(), b"keep", b"last"] {
        base.record(cmd, 1);
    }
    let mut next = base.clone();
    next.finish(2, 4);
    next.remove_current(Some(3));
    next.inject_words(&[b"new words".to_vec()]);
    next.record(b"tail", 5);
    let wire = next.delta(&base).unwrap();
    assert!(base.delta(&base).unwrap().is_empty());
    base.apply_delta(&wire).unwrap();
    assert_eq!(base.entries(), next.entries());
    assert_eq!(base.number, next.number);
}
