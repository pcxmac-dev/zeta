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
        self.paste_limited(t, trigger, 1024 * 1024)
    }
    fn paste_limited(
        &mut self,
        t: &mut impl Terminal,
        trigger: &[u8],
        limit: usize,
    ) -> io::Result<String> {
        const END: &[u8] = b"\x1b[201~";
        let mut data = Vec::new();
        let mut matched = 0;
        let mut oversized = false;
        loop {
            match self.raw(t, None).inspect_err(|_| {
                if !oversized {
                    self.push(&data);
                    self.push(trigger);
                }
            })? {
                Input::Byte(b) => {
                    // Drain oversized pastes all the way through the closing
                    // sequence. Never interpret their tail as editor commands.
                    matched = if b == END[matched] {
                        matched + 1
                    } else {
                        usize::from(b == END[0])
                    };
                    if !oversized {
                        data.push(b);
                        oversized = data.len() - matched > limit;
                    }
                    if matched == END.len() {
                        if !oversized {
                            data.truncate(data.len() - END.len());
                        }
                        break;
                    }
                }
                Input::Eof => break,
                _ => {}
            }
        }
        if oversized || data.len() > limit {
            // Reject this paste without turning a size limit into a terminal
            // failure that would end the interactive session.
            t.write(b"\x07")?;
            return Ok(String::new());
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
            let interrupted = csi && !matches!(seq.last(), Some(0x20..=0x7e));
            if interrupted {
                csi = false;
            } else if csi && matches!(seq.last(), Some(0x40..=0x7e)) {
                return Ok(Key::Bound(seq, Binding::name("undefined-key")));
            }
            if !longer(base) && !local.is_some_and(longer) && !(csi && seq.len() < 128) {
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

#[test]
fn oversized_paste_drains_through_the_delimiter_and_never_replays() {
    struct Bytes(&'static [u8]);
    impl Terminal for Bytes {
        fn enter(&mut self) -> io::Result<()> {
            unreachable!()
        }
        fn restore(&mut self) -> io::Result<()> {
            unreachable!()
        }
        fn size(&self) -> io::Result<(usize, usize)> {
            unreachable!()
        }
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            assert_eq!(bytes, b"\x07");
            Ok(())
        }
        fn read(&mut self, _: Option<Duration>) -> io::Result<Input> {
            let (&b, rest) = self.0.split_first().ok_or(io::ErrorKind::UnexpectedEof)?;
            self.0 = rest;
            Ok(Input::Byte(b))
        }
    }
    let mut decoder = Decoder::default();
    let mut t = Bytes(b"12345\r\x1b\x1b[201~Z");
    assert!(
        decoder
            .paste_limited(&mut t, b"start", 4)
            .unwrap()
            .is_empty()
    );
    assert_eq!(t.0, b"Z");
    assert_eq!(
        decoder
            .paste_limited(&mut Bytes(b"1234\x1b[201~"), b"start", 4)
            .unwrap(),
        "1234"
    );
    assert!(
        decoder
            .paste_limited(&mut Bytes(b"1234567"), b"start", 4)
            .is_err()
    );
    assert_eq!(decoder.queued(), 0);
}
