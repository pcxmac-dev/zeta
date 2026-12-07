use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn run(args: &[String]) -> Result<(), (u8, String)> {
    let mut args = args;
    let mut dump = false;
    let mut check = false;
    while let Some((arg, tail)) = args.split_first() {
        match arg.as_str() {
            "--dump-ast" => dump = true,
            "-n" => check = true,
            _ => break,
        }
        args = tail;
    }
    let usage = || {
        (
            2,
            "usage: zrsh [-n] [--dump-ast] FILE | -c STRING".to_owned(),
        )
    };
    if !check && !dump {
        return Err(usage());
    }
    let (name, input) = match args {
        [c, s] if c == "-c" => ("zsh", s.clone()),
        [] => {
            let mut bytes = vec![];
            io::stdin()
                .read_to_end(&mut bytes)
                .map_err(|e| (1, e.to_string()))?;
            ("zsh", zrsh_parse::decode_source(&bytes).into_owned())
        }
        [file] => (
            file.as_str(),
            zrsh_parse::decode_source(
                &fs::read(file)
                    .map_err(|_| (127, format!("zrsh: can't open input file: {file}")))?,
            )
            .into_owned(),
        ),
        _ => return Err(usage()),
    };
    let ast = zrsh_parse::parse(&input).map_err(|e| {
        let line = 1 + input[..e.offset].bytes().filter(|b| *b == b'\n').count();
        let prefix = if args.is_empty() {
            name.to_owned()
        } else {
            format!("{name}:{line}")
        };
        (1, format!("{prefix}: {}", e.message))
    })?;
    if dump {
        println!("{ast:#?}")
    }
    Ok(())
}
fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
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
    #[test]
    fn check_without_execution() {
        assert!(run(&["-n".into(), "-c".into(), "missing_command".into()]).is_ok());
        assert_eq!(
            run(&["-n".into(), "-c".into(), "echo\n)".into()]).unwrap_err(),
            (1, "zsh:2: parse error near `)'".into())
        );
    }
}
