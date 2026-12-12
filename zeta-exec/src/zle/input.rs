// Longest binding, pushback and KEYTIMEOUT follow Src/Zle/zle_keymap.c.
// Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::{
    keymap::{Binding, Map},
    terminal::{Input, Terminal},
};
use std::{collections::VecDeque, io, time::Duration};

#[derive(Default)]
pub(super) struct Decoder {
    queue: VecDeque<u8>,
    macros: usize,
    pub signal_aware: bool,
}
pub(super) enum Key {
    Bound(Vec<u8>, Binding),
    Resize,
    Poll,
    Eof,
}
impl Decoder {
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
    pub fn push(&mut self, s: &[u8]) {
        for &b in s.iter().rev() {
            self.queue.push_front(b);
        }
    }
    pub fn expand(&mut self, s: &[u8]) -> bool {
        self.macros += 1;
        if self.macros > 20 {
            self.queue.clear();
            false
        } else {
            self.push(s);
            true
        }
    }
    fn read(&mut self, t: &mut impl Terminal, wait: Option<Duration>) -> io::Result<Input> {
        if let Some(b) = self.queue.pop_front() {
            return Ok(Input::Byte(b));
        }
        let start = std::time::Instant::now();
        let input = loop {
            let slice = if self.signal_aware {
                if crate::signals::pending() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let quantum = Duration::from_millis(25);
                Some(wait.map_or(quantum, |d| d.saturating_sub(start.elapsed()).min(quantum)))
            } else {
                wait
            };
            match t.read(slice) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Ok(Input::Timeout)
                    if self.signal_aware && wait.is_none_or(|d| start.elapsed() < d) =>
                {
                    continue;
                }
                result => break result?,
            }
        };
        if matches!(input, Input::Byte(_)) {
            self.macros = 0;
        }
        Ok(input)
    }
    pub fn raw(&mut self, t: &mut impl Terminal, wait: Option<Duration>) -> io::Result<Input> {
        loop {
            let i = self.read(t, wait)?;
            if i != Input::Resize {
                return Ok(i);
            }
        }
    }
    pub fn character(
        &mut self,
        t: &mut impl Terminal,
        b: u8,
        wait: Option<Duration>,
    ) -> io::Result<Vec<u8>> {
        let mut bytes = vec![b];
        let n = match b {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 1,
        };
        while bytes.len() < n {
            let next = self.raw(t, wait).inspect_err(|_| self.push(&bytes))?;
            if let Input::Byte(c) = next {
                if c & 0xc0 != 0x80 {
                    self.queue.push_front(c);
                    break;
                }
                bytes.push(c);
            } else {
                break;
            }
        }
        Ok(bytes)
    }
    pub fn paste(&mut self, t: &mut impl Terminal, trigger: &[u8]) -> io::Result<String> {
        let mut data = Vec::new();
        loop {
            match self.raw(t, None).inspect_err(|_| {
                self.push(&data);
                self.push(trigger);
            })? {
                Input::Byte(b) => {
                    data.push(b);
                    if data.ends_with(b"\x1b[201~") {
                        data.truncate(data.len() - 6);
                        break;
                    }
                }
                Input::Eof => break,
                _ => {}
            }
        }
        Ok(String::from_utf8_lossy(&data)
            .replace("\r\n", "\n")
            .replace('\r', "\n"))
    }
    pub fn key(
        &mut self,
        t: &mut impl Terminal,
        base: &Map,
        local: Option<&Map>,
        wait: Option<Duration>,
        poll: Option<Duration>,
    ) -> io::Result<Key> {
        let b = loop {
            match self.read(t, poll)? {
                Input::Byte(b) => break b,
                Input::Eof => return Ok(Key::Eof),
                Input::Resize => return Ok(Key::Resize),
                Input::Timeout if poll.is_some() => return Ok(Key::Poll),
                Input::Timeout => {}
            }
        };
        let mut seq = vec![b];
        let mut best = None;
        let mut csi = false;
        loop {
            let get = |m: &Map| m.get(&seq).cloned();
            let longer = |m: &Map| {
                m.range(seq.clone()..)
                    .take_while(|(k, _)| k.starts_with(&seq))
                    .any(|(k, _)| k.len() > seq.len())
            };
            if let Some(binding) = local.and_then(get).or_else(|| get(base)) {
                best = Some((seq.len(), binding));
            }
            if best.as_ref().is_some_and(|(n, _)| *n > 2) {
                csi = false;
            }
            // A finished CSI is one key unless these bytes prefix a longer
            // binding. The longer one still uses the KEYTIMEOUT wait below.
            let prefix = longer(base) || local.is_some_and(longer);
            let interrupted = csi && !matches!(seq.last(), Some(0x20..=0x7e));
            if interrupted {
                csi = false;
            } else if csi && matches!(seq.last(), Some(0x40..=0x7e)) {
                csi = false;
                if !prefix {
                    return Ok(Key::Bound(seq, Binding::name("undefined-key")));
                }
                if best.is_none() {
                    best = Some((seq.len(), Binding::name("undefined-key")));
                }
            }
            if !prefix && !(csi && seq.len() < 128) {
                if interrupted {
                    self.queue.push_front(seq.pop().unwrap());
                }
                break;
            }
            csi |= seq == b"\x1b[";
            match self
                .raw(
                    t,
                    if best.is_some() || seq[0] == 27 {
                        wait
                    } else {
                        None
                    },
                )
                .inspect_err(|_| self.push(&seq))?
            {
                Input::Byte(b) => seq.push(b),
                _ => break,
            }
        }
        let (n, value) = best.unwrap_or_else(|| (seq.len(), Binding::name("undefined-key")));
        self.push(&seq[n..]);
        seq.truncate(n);
        if n == 1 && b >= 0x80 && matches!(&value,Binding::Widget(w) if w=="self-insert") {
            seq = self.character(t, b, wait)?;
        }
        Ok(Key::Bound(seq, value))
    }
}
