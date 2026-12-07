// Follows zsh Src/builtin.c (bin_print, BIN_ECHO) and Src/utils.c
// (getkeystring). Paul Falstad's zsh notice applies; see LICENSE.md.
use crate::{Fault, Result};

pub(crate) fn output(name: &str, mut args: &[String]) -> Result<Vec<u8>> {
    let echo = name == "echo";
    let (mut no_newline, mut raw, mut lines) = (false, false, false);
    while let Some((arg, tail)) = args.split_first() {
        if arg == "-" || !echo && arg == "--" {
            args = tail;
            break;
        }
        let Some(flags) = arg.strip_prefix('-') else {
            break;
        };
        let valid = if echo { "neE" } else { "rnl" };
        if !flags.chars().all(|f| valid.contains(f)) {
            if echo {
                break;
            }
            return Err(Fault::unsupported(format!("print option {arg}")));
        }
        for flag in flags.chars() {
            match flag {
                'n' => no_newline = true,
                'r' | 'E' => raw = true,
                'l' => lines = true,
                'e' => raw = false,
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
        if raw {
            bytes.extend_from_slice(arg.as_bytes());
        } else if escapes(arg, &mut bytes) {
            return Ok(bytes);
        }
    }
    if !no_newline {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn escapes(arg: &str, out: &mut Vec<u8>) -> bool {
    let mut chars = arg.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let Some(c) = chars.next() else {
            out.push(b'\\');
            break;
        };
        let byte = match c {
            'a' => 7,
            'b' => 8,
            'c' => return true,
            'e' => 27,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            '\\' => 92,
            '0' | 'x' | 'u' | 'U' => {
                let (radix, max) = match c {
                    '0' => (8, 3),
                    'x' => (16, 2),
                    'u' => (16, 4),
                    _ => (16, 8),
                };
                let mut n = 0;
                for _ in 0..max {
                    let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) else {
                        break;
                    };
                    n = n * radix + d;
                    chars.next();
                }
                if matches!(c, 'u' | 'U') {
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
                out.push(b'\\');
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                continue;
            }
        };
        out.push(byte);
    }
    false
}
