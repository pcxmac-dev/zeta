mod execution;
mod keybench;
mod plugins;
mod terminal;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::{Command, ExitCode, Output, Stdio},
};
use xtask::{case_chunks, corpus};

/// The native zsh to compare against: `ZETA_ORACLE_ZSH` (a path inside WSL on Windows), else `zsh`.
fn native() -> Command {
    let zsh = env::var("ZETA_ORACLE_ZSH").unwrap_or_else(|_| "zsh".to_owned());
    if cfg!(windows) {
        let mut cmd = Command::new("wsl.exe");
        cmd.args(["-d", "Ubuntu", "--exec", "env", "LC_ALL=C"])
            .arg(format!("ZTST_zsh={zsh}"))
            .arg(&zsh);
        cmd
    } else {
        let mut cmd = Command::new(&zsh);
        cmd.env("LC_ALL", "C").env("ZTST_zsh", &zsh);
        cmd
    }
}

fn check(mut command: Command, code: &[u8]) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = child.stdin.take().unwrap().write_all(code);
    let output = child.wait_with_output()?;
    if let Err(e) = result
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(e);
    }
    Ok(output)
}

#[derive(Debug, PartialEq, Eq)]
enum Oracle {
    Keybench,
    Plugins,
    Upstream,
    Cases(PathBuf),
    Exec(Option<PathBuf>),
    ExecCorpus,
    Suites { compare: bool, names: Vec<String> },
}

impl Oracle {
    fn from_args(args: &[OsString]) -> io::Result<Self> {
        match args {
            [cmd, flag, names] if cmd == "exec-corpus" && flag == "--suites" => Ok(Self::Suites {
                compare: false,
                names: terminal::names(names)?,
            }),
            [cmd, exec, flag, names]
                if cmd == "oracle" && exec == "--exec" && flag == "--suites" =>
            {
                Ok(Self::Suites {
                    compare: true,
                    names: terminal::names(names)?,
                })
            }
            [cmd] if cmd == "keybench" => Ok(Self::Keybench),
            [cmd] if cmd == "plugins" => Ok(Self::Plugins),
            [cmd] if cmd == "exec-corpus" => Ok(Self::ExecCorpus),
            [cmd, flag] if cmd == "oracle" && flag == "--exec" => Ok(Self::Exec(None)),
            [cmd, flag, cases, path]
                if cmd == "oracle" && flag == "--exec" && cases == "--cases" =>
            {
                Ok(Self::Exec(Some(path.into())))
            }
            [cmd] if cmd == "oracle" => Ok(Self::Upstream),
            [cmd, flag, path] if cmd == "oracle" && flag == "--cases" => {
                Ok(Self::Cases(path.into()))
            }
            _ => Err(io::Error::other(
                "usage: cargo run -p xtask -- {keybench | plugins | exec-corpus | oracle [--exec] [--cases FILE] | {exec-corpus | oracle --exec} --suites all|SUITE,...}",
            )),
        }
    }
    fn agrees(&self, a: &Output, b: &Output) -> bool {
        a.status == b.status
            && (matches!(self, Self::Cases(_)) || (a.stderr == b.stderr && a.stdout == b.stdout))
    }
}

fn build_bins(fixtures: bool) -> io::Result<PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let target = root.join("target");
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(root).args(["build", "-p", "zeta"]);
    if fixtures {
        cargo.args(["-p", "xtask", "--bin", "exec-fixture", "--bin", "zeta"]);
    }
    let build = cargo.arg("--target-dir").arg(&target).status()?;
    if !build.success() {
        return Err(io::Error::other("could not build the candidate binaries"));
    }
    Ok(target.join("debug"))
}
fn oracle(mode: Oracle) -> io::Result<bool> {
    let chunks = match &mode {
        Oracle::Suites { compare, names } => return terminal::run(*compare, names),
        Oracle::Exec(custom) => return execution::run(true, custom.clone()),
        Oracle::ExecCorpus => return execution::run(false, None),
        Oracle::Plugins => return plugins::run(),
        Oracle::Keybench => return keybench::run(),
        Oracle::Upstream => corpus()?,
        Oracle::Cases(path) => case_chunks(&path.to_string_lossy(), &fs::read(path)?),
    };
    if chunks.is_empty() {
        return Err(io::Error::other("no oracle cases found"));
    }
    let probe = native().args(["-fn", "-c", ":"]).output()?;
    if !probe.status.success() {
        return Err(io::Error::other(
            "native zsh probe failed; check access to zsh (WSL Ubuntu on Windows)",
        ));
    }
    let zeta = build_bins(false)?.join(format!("zeta{}", env::consts::EXE_SUFFIX));
    let mut differences = 0;
    for chunk in &chunks {
        let mut zsh = native();
        zsh.arg("-fn");
        let a = check(zsh, &chunk.code)?;
        let mut port = Command::new(&zeta);
        port.env("LC_ALL", "C").arg("-fn");
        let b = check(port, &chunk.code)?;
        if !mode.agrees(&a, &b) {
            differences += 1;
            println!(
                "{}  zsh status {:?} stderr {:?} stdout {:?}, zeta status {:?} stderr {:?} stdout {:?}",
                chunk.id,
                a.status.code(),
                String::from_utf8_lossy(&a.stderr),
                String::from_utf8_lossy(&a.stdout),
                b.status.code(),
                String::from_utf8_lossy(&b.stderr),
                String::from_utf8_lossy(&b.stdout)
            );
        }
    }
    println!("{differences} differences in {} chunks", chunks.len());
    Ok(differences == 0)
}
fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.as_slice() == [OsString::from("conpty-job-output")] {
        return match terminal::filter() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    let result = Oracle::from_args(&args).and_then(oracle);
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    use std::process::ExitStatus;

    #[test]
    fn cases_compare_only_exit_status() {
        assert_eq!(
            Oracle::from_args(&["oracle".into(), "--exec".into()]).unwrap(),
            Oracle::Exec(None)
        );
        assert_eq!(
            Oracle::from_args(&[
                "oracle".into(),
                "--exec".into(),
                "--cases".into(),
                "extra".into()
            ])
            .unwrap(),
            Oracle::Exec(Some("extra".into()))
        );
        let mode = Oracle::from_args(&["oracle".into(), "--cases".into(), "some cases.txt".into()])
            .unwrap();
        assert_eq!(mode, Oracle::Cases("some cases.txt".into()));
        let a = Output {
            status: ExitStatus::default(),
            stdout: vec![],
            stderr: vec![],
        };
        let mut b = a.clone();
        b.stderr = b"different diagnostic".to_vec();
        assert!(mode.agrees(&a, &b));
        assert!(!Oracle::Upstream.agrees(&a, &b));
        b.status = ExitStatus::from_raw(256);
        assert!(!mode.agrees(&a, &b));
        assert!(Oracle::from_args(&["oracle".into(), "--cases".into()]).is_err());
    }
}
