use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, IsTerminal, Read, Write},
};
use zeta_parse::{decode_source, parse};

fn run(
    mut args: &[OsString],
    stdin: impl Read,
    mut stdout: impl Write,
) -> Result<i32, (u8, String)> {
    let mut check = false;
    let mut command = false;
    let mut dump = false;
    let mut interactive = false;
    let mut script_input = false;
    let mut rcs = true;
    let mut edit = true;
    let mut ignore_space = false;
    while let Some((arg, tail)) = args.split_first() {
        match arg.to_str() {
            Some("--clear-cache") => {
                let path =
                    zeta_exec::clear_cache().map_err(|e| (1, format!("zeta: clear cache: {e}")))?;
                writeln!(stdout, "{}", path.display()).map_err(|e| (1, e.to_string()))?;
                return Ok(0);
            }
            Some("--version") => {
                writeln!(
                    stdout,
                    "zsh {} [{}] (zeta {} {}-{})",
                    zeta_exec::ZSH_VERSION,
                    zeta_exec::ZSH_PATCHLEVEL,
                    env!("CARGO_PKG_VERSION"),
                    env::consts::ARCH,
                    env::consts::OS
                )
                .map_err(|e| (1, e.to_string()))?;
                return Ok(0);
            }
            Some("-n") => check = true,
            Some("--dump-ast") => dump = true,
            Some("+Z") => edit = false,
            Some("+i") => {
                interactive = false;
                script_input = true;
            }
            Some(s)
                if s.starts_with('-')
                    && s.len() > 1
                    && s[1..].bytes().all(|b| b"cfginsV".contains(&b)) =>
            {
                interactive |= s.contains('i');
                if s.contains('i') {
                    script_input = false;
                }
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
            "usage: zeta [-i] [-n] [--dump-ast] [FILE | -c STRING]".to_owned(),
        )
    };
    let io_error = |e: io::Error| (1, e.to_string());
    if !command && args.is_empty() && !(check || dump) {
        script_input |= !interactive && !io::stdin().is_terminal();
        let mut session = if script_input {
            zeta_exec::Interactive::start_script(rcs)
        } else {
            zeta_exec::Interactive::start(ignore_space, rcs)
        }
        .map_err(io_error)?;
        session.allow_process_replacement();
        if script_input {
            session.read_script_input().map_err(io_error)?;
            return session.close().map_err(io_error);
        }
        if !edit {
            session.disable_editor();
        }
        // Reading ahead here would steal data from a following shell read or child.
        let mut reader = io::BufReader::with_capacity(1, session.stdin().map_err(io_error)?);
        let mut buffer = vec![];
        while !session.exited() {
            if io::stdin().is_terminal() {
                if session.editor_enabled() && buffer.is_empty() {
                    let edited = session.edit(&mut zeta_exec::zle::Console::default());
                    return edited.and(session.close()).map_err(io_error);
                }
                session
                    .cooked_prompt(!buffer.is_empty())
                    .map_err(io_error)?;
                #[cfg(unix)]
                {
                    session.wait_for_cooked_input().map_err(io_error)?;
                    if session.exited() {
                        break;
                    }
                }
            }
            let count = reader.read_until(b'\n', &mut buffer).map_err(io_error)?;
            if count == 0 && buffer.is_empty() {
                if io::stdin().is_terminal() && !session.confirm_eof().map_err(io_error)? {
                    continue;
                }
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
                zeta_exec::InputResult::Continue => continue,
                zeta_exec::InputResult::Exit => break,
                zeta_exec::InputResult::Recall(s) | zeta_exec::InputResult::Print(s) => {
                    let mut err = io::stderr().lock();
                    err.write_all(&s).map_err(io_error)?;
                    writeln!(err).map_err(io_error)?;
                }
                zeta_exec::InputResult::Complete => {}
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
            let bytes =
                zeta_parse::read_bounded(stdin, zeta_parse::MAX_SOURCE_BYTES).map_err(io_error)?;
            ("zsh".into(), bytes, &[][..])
        }
        (true, []) => return Err(usage()),
        (false, [file, rest @ ..]) => {
            let name = file.to_string_lossy();
            let bytes = zeta_parse::read_script(std::path::Path::new(file))
                .map_err(|_| (127, format!("zeta: can't open input file: {name}")))?;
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
    if check {
        zeta_exec::check_noexec(&ast).map_err(|e| (1, format!("{name}: {e}")))?;
    }
    if dump {
        writeln!(stdout, "{}", ast.dump()).map_err(io_error)?
    }
    if check || dump {
        Ok(0)
    } else {
        Ok(zeta_exec::execute_cli_input(
            &ast,
            &source,
            &name,
            positional,
            rcs,
            interactive,
            zeta_exec::CliInvocation {
                owns_process: true,
                input: if command && args.len() == 1 {
                    zeta_exec::CliInput::CommandWithProcessName
                } else if command {
                    zeta_exec::CliInput::Command
                } else if args.is_empty() {
                    zeta_exec::CliInput::Stdin
                } else {
                    zeta_exec::CliInput::Script
                },
            },
        )
        .map_err(io_error)?
        .last)
    }
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    #[cfg(target_os = "linux")]
    if args
        .first()
        .is_some_and(|flag| flag == "--zeta-limited-exec")
    {
        eprintln!("zeta: {}", zeta_exec::limited_exec(&args[1..]));
        std::process::exit(126);
    }
    if let [flag, fd] = args.as_slice()
        && flag == "--zeta-worker"
    {
        let status = fd
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::other("invalid worker descriptor"))
            .and_then(zeta_exec::execute_worker);
        match status {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("zeta: {e}");
                std::process::exit(1);
            }
        }
    }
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
    fn version_includes_compatibility_patchlevel_and_implementation() {
        let banner = check(&["-f", "--version"], b")").unwrap();
        assert!(banner.starts_with(&format!(
            "zsh {} [{}] (zeta ",
            zeta_exec::ZSH_VERSION,
            zeta_exec::ZSH_PATCHLEVEL
        )));
        assert!(banner.ends_with(")\n"));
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
