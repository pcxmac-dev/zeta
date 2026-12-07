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
) -> Result<(), (u8, String)> {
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
    if !check && !dump {
        return Err(usage());
    }
    let io_error = |e: io::Error| (1, e.to_string());
    let (name, bytes) = match args {
        [flag, source] if flag == "-c" => ("zsh".into(), source.as_encoded_bytes().to_vec()),
        [] => {
            let mut bytes = vec![];
            stdin.read_to_end(&mut bytes).map_err(io_error)?;
            ("zsh".into(), bytes)
        }
        [flag] if flag == "-c" => return Err(usage()),
        [file] => {
            let name = file.to_string_lossy();
            let bytes = fs::read(file)
                .map_err(|_| (127, format!("zrsh: can't open input file: {name}")))?;
            (name, bytes)
        }
        _ => return Err(usage()),
    };
    let source = decode_source(&bytes);
    let ast = parse(&source).map_err(|err| {
        let prefix = if args.is_empty() {
            name.into_owned()
        } else {
            let line = 1 + source[..err.offset].bytes().filter(|b| *b == b'\n').count();
            format!("{name}:{line}")
        };
        (1, format!("{prefix}: {}", err.message))
    })?;
    if dump {
        writeln!(stdout, "{}", ast.dump()).map_err(io_error)?
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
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
