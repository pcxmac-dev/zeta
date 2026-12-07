use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    process::ExitCode,
};
use zrsh_parse::{decode_source, parse};

fn run(
    mut args: &[OsString],
    mut stdin: impl Read,
    mut stdout: impl Write,
) -> Result<u8, (u8, String)> {
    let mut check = false;
    let mut dump = false;
    while let Some((arg, tail)) = args.split_first() {
        match arg.to_str() {
            Some("-n") => check = true,
            Some("--dump-ast") => dump = true,
            _ => break,
        }
        args = tail;
    }
    let usage = || {
        (
            2,
            "usage: zrsh [-n] [--dump-ast] [FILE | -c STRING]".to_owned(),
        )
    };
    let io_error = |e: io::Error| (1, e.to_string());
    let (name, bytes, positional) = match args {
        [flag, source, rest @ ..] if flag == "-c" => (
            rest.first()
                .map_or_else(|| "zsh".into(), |s| s.to_string_lossy()),
            source.as_encoded_bytes().to_vec(),
            rest.get(1..).unwrap_or_default(),
        ),
        [] => {
            let mut bytes = vec![];
            stdin.read_to_end(&mut bytes).map_err(io_error)?;
            ("zsh".into(), bytes, &[][..])
        }
        [flag] if flag == "-c" => return Err(usage()),
        [file, rest @ ..] => {
            let name = file.to_string_lossy();
            let bytes = fs::read(file)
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
            zrsh_exec::execute_with_args(&ast, &source, &name, positional)
                .map_err(io_error)?
                .last as u8,
        )
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args, io::stdin(), io::stdout()) {
        Ok(status) => ExitCode::from(status),
        Err((code, msg)) => {
            eprintln!("{msg}");
            ExitCode::from(code)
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
