use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, IsTerminal, Read, Write},
};
use zrsh_parse::{decode_source, parse};

fn run(
    mut args: &[OsString],
    mut stdin: impl Read,
    mut stdout: impl Write,
) -> Result<i32, (u8, String)> {
    let mut check = false;
    let mut command = false;
    let mut dump = false;
    let mut interactive = false;
    let mut rcs = true;
    let mut ignore_space = false;
    while let Some((arg, tail)) = args.split_first() {
        match arg.to_str() {
            Some("-n") => check = true,
            Some("--dump-ast") => dump = true,
            Some("+Z") => {}
            Some(s)
                if s.starts_with('-')
                    && s.len() > 1
                    && s[1..].bytes().all(|b| b"cfgins".contains(&b)) =>
            {
                interactive |= s.contains('i');
                rcs &= !s.contains('f');
                ignore_space |= s.contains('g');
                check |= s.contains('n');
                command = s.contains('c');
            }
            _ => break,
        }
        args = tail;
        if command {
            break;
        }
    }
    let usage = || {
        (
            2,
            "usage: zrsh [-i] [-n] [--dump-ast] [FILE | -c STRING]".to_owned(),
        )
    };
    let io_error = |e: io::Error| (1, e.to_string());
    if !command && args.is_empty() && (interactive || io::stdin().is_terminal()) && !(check || dump)
    {
        let mut session = zrsh_exec::Interactive::start(ignore_space, rcs).map_err(io_error)?;
        if io::stdin().is_terminal() {
            let edited = session.edit(&mut zrsh_exec::zle::Console::default());
            let closed = session.close();
            return edited.and(closed).map_err(io_error);
        }
        // Reading ahead here would steal data from a following shell read or child.
        let mut reader = io::BufReader::with_capacity(1, session.stdin().map_err(io_error)?);
        let mut buffer = vec![];
        while !session.exited() {
            let count = reader.read_until(b'\n', &mut buffer).map_err(io_error)?;
            if count == 0 && buffer.is_empty() {
                break;
            }
            if buffer.ends_with(b"\r\n") {
                buffer.truncate(buffer.len() - 2);
                buffer.push(b'\n');
            }
            match session
                .submit_with(&buffer, count == 0, |line| {
                    let mut err = io::stderr().lock();
                    if err.is_terminal() {
                        err.write_all(line)?;
                        writeln!(err)?;
                    }
                    Ok(())
                })
                .map_err(io_error)?
            {
                zrsh_exec::InputResult::Continue => continue,
                zrsh_exec::InputResult::Exit => break,
                zrsh_exec::InputResult::Recall(s) | zrsh_exec::InputResult::Print(s) => {
                    let mut err = io::stderr().lock();
                    err.write_all(&s).map_err(io_error)?;
                    writeln!(err).map_err(io_error)?;
                }
                zrsh_exec::InputResult::Complete => {}
            }
            buffer.clear();
        }
        return session.close().map_err(io_error);
    }
    let (name, bytes, positional) = match (command, args) {
        (true, [source, rest @ ..]) => (
            rest.first()
                .map_or_else(|| "zsh".into(), |s| s.to_string_lossy()),
            source.as_encoded_bytes().to_vec(),
            rest.get(1..).unwrap_or_default(),
        ),
        (false, []) => {
            let mut bytes = vec![];
            stdin.read_to_end(&mut bytes).map_err(io_error)?;
            ("zsh".into(), bytes, &[][..])
        }
        (true, []) => return Err(usage()),
        (false, [file, rest @ ..]) => {
            let name = file.to_string_lossy();
            let bytes = zrsh_parse::read_script(std::path::Path::new(file))
                .map_err(|_| (127, format!("zrsh: can't open input file: {name}")))?;
            (name, bytes, rest)
        }
    };
    let source = decode_source(&bytes);
    let ast = parse(&source).map_err(|err| {
        let prefix = if args.is_empty() {
            name.to_string()
        } else {
            let line = 1 + source[..err.offset].bytes().filter(|b| *b == b'\n').count();
            format!("{name}:{line}")
        };
        (1, format!("{prefix}: {}", err.message))
    })?;
    if dump {
        writeln!(stdout, "{}", ast.dump()).map_err(io_error)?
    }
    if check || dump {
        Ok(0)
    } else {
        Ok(
            zrsh_exec::execute_cli(&ast, &source, &name, positional, rcs, interactive)
                .map_err(io_error)?
                .last,
        )
    }
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args, io::stdin(), io::stdout()) {
        Ok(status) => std::process::exit(status),
        Err((code, msg)) => {
            eprintln!("{msg}");
            std::process::exit(i32::from(code))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(args: &[&str], input: &[u8]) -> Result<String, (u8, String)> {
        let mut output = vec![];
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        run(&args, input, &mut output)?;
        Ok(String::from_utf8(output).unwrap())
    }
    #[test]
    fn check_without_execution() {
        assert_eq!(
            check(&["-n", "-c", "missing_command"], b""),
            Ok(String::new())
        );
        assert_eq!(
            check(&["-n", "-c", "echo\n)"], b"").unwrap_err(),
            (1, "zsh:2: parse error near `)'".into())
        );
        assert_eq!(
            check(&["-n"], b"'").unwrap_err(),
            (1, "zsh: unmatched '".into())
        );
        assert_eq!(check(&["-n", "-c"], b"").unwrap_err().0, 2);
        assert_eq!(check(&["-finc", "echo )"], b"").unwrap_err().0, 1);
    }
    #[test]
    fn compares_cooked_delimiters_to_the_original_body_bytes() {
        // An unmatched delimiter consumes the apparent syntax error as body text.
        let input = b"cat <<$'\\xe9'\n\xc3\xa9\n)\n";
        assert!(check(&["-n"], input).is_ok());
        let ast = check(&["--dump-ast"], input).unwrap();
        assert!(ast.contains(r#"(heredoc << quoted "é" "é\n)\n")"#));

        for input in [
            &b"#\xff\ncat <<$'\xc3\xa9'\n\xc3\xa9\n)\n"[..],
            b"#\xff\ncat <<$'\\u00e9'\n\xc3\xa9\n)\n",
            b"cat <<$'\\xe9'\n\xe9\n)\n",
            b"#\xff\necho $(cat <<$'\\u00e9'\n\xc3\xa9\n|)\n",
        ] {
            assert_eq!(check(&["-n"], input).unwrap_err().0, 1);
        }
        assert!(check(&["-n"], b"#\xff\ncat <<$'\\u00e9'\n\xe9\n)\n").is_ok());
    }
    #[test]
    fn stable_output() {
        assert_eq!(
            check(&["--dump-ast", "-c", "echo raw"], b"").unwrap(),
            "(script (list (sync (pipeline (simple \"echo\" \"raw\")))))\n"
        );
        assert_eq!(
            check(&["--dump-ast"], b"echo raw").unwrap(),
            check(&["-n", "--dump-ast", "-c", "echo raw"], b"").unwrap()
        );
    }
}
