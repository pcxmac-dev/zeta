// Follows zsh Src/builtin.c (bin_print, BIN_ECHO) and Src/utils.c
// (getkeystring). Paul Falstad's zsh notice applies; see LICENSE.md.
use crate::{Fault, Result};

pub(crate) fn output(echo: bool, mut args: &[Vec<u8>]) -> Result<Vec<u8>> {
    let (mut no_newline, mut raw, mut lines, mut escape) = (false, false, false, false);
    while let Some((arg, tail)) = args.split_first() {
        if arg == b"-" || !echo && arg == b"--" {
            args = tail;
            break;
        }
        let Some(flags) = arg.strip_prefix(b"-") else {
            break;
        };
        if flags.first().is_some_and(u8::is_ascii_digit) {
            break;
        }
        let valid = if echo { b"neE" } else { b"rnl" };
        if !flags.iter().all(|f| valid.contains(f)) {
            if echo {
                break;
            }
            return Err(Fault::unsupported(format!(
                "print option {}",
                String::from_utf8_lossy(arg)
            )));
        }
        for flag in flags {
            match flag {
                b'n' => no_newline = true,
                b'r' | b'E' => raw = true,
                b'l' => lines = true,
                b'e' => escape = true,
                _ => unreachable!(),
            }
        }
        args = tail;
    }
    let mut bytes = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            bytes.push(if lines { b'\n' } else { b' ' });
        }
        if raw && !escape {
            bytes.extend_from_slice(arg);
        } else if escapes(arg, &mut bytes, echo) {
            return Ok(bytes);
        }
    }
    if !no_newline {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn escapes(arg: &[u8], out: &mut Vec<u8>, echo: bool) -> bool {
    let mut chars = arg.iter().copied().peekable();
    let (mut control, mut meta) = (false, false);
    while let Some(c) = chars.next() {
        let byte = if c != b'\\' {
            c
        } else {
            let Some(c) = chars.next() else {
                out.push(b'\\');
                break;
            };
            match c {
                b'a' => 7,
                b'b' => 8,
                b'c' => return true,
                b'e' => 27,
                b'E' if !echo => 27,
                b'f' => 12,
                b'n' => 10,
                b'r' => 13,
                b't' => 9,
                b'v' => 11,
                b'\\' => 92,
                b'C' | b'M' if !echo => {
                    chars.next_if_eq(&b'-');
                    if c == b'C' {
                        control = true;
                    } else {
                        meta = true;
                    }
                    continue;
                }
                b'0'..=b'7' | b'x' | b'u' | b'U' if !echo || !matches!(c, b'1'..=b'7') => {
                    let (radix, max, mut n) = match c {
                        b'x' => (16, 2, 0),
                        b'u' => (16, 4, 0),
                        b'U' => (16, 8, 0),
                        _ if echo => (8, 3, 0),
                        _ => (8, 2, u32::from(c - b'0')),
                    };
                    for _ in 0..max {
                        let Some(d) = chars.peek().and_then(|&c| char::from(c).to_digit(radix))
                        else {
                            break;
                        };
                        n = n * radix + d;
                        chars.next();
                    }
                    if matches!(c, b'u' | b'U') {
                        out.extend_from_slice(
                            char::from_u32(n)
                                .unwrap_or(char::REPLACEMENT_CHARACTER)
                                .encode_utf8(&mut [0; 4])
                                .as_bytes(),
                        );
                        continue;
                    }
                    n as u8
                }
                _ => {
                    if echo {
                        out.push(b'\\');
                    }
                    c
                }
            }
        };
        let byte = if control {
            if byte == b'?' { 127 } else { byte & 0x9f }
        } else {
            byte
        };
        out.push(if meta { byte | 128 } else { byte });
        control = false;
        meta = false;
    }
    false
}
