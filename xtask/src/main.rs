use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::{Command, ExitCode, Output, Stdio},
};
use xtask::{case_chunks, corpus};

/// The native zsh to compare against: `ZRSH_ORACLE_ZSH` (a path inside WSL on Windows), else `zsh`.
fn native() -> Command {
    let zsh = env::var("ZRSH_ORACLE_ZSH").unwrap_or_else(|_| "zsh".to_owned());
    if cfg!(windows) {
        let mut cmd = Command::new("wsl.exe");
        cmd.args(["-d", "Ubuntu", "--exec", "env", "LC_ALL=C", &zsh]);
        cmd
    } else {
        let mut cmd = Command::new(&zsh);
        cmd.env("LC_ALL", "C");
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
    Upstream,
    Cases(PathBuf),
}

impl Oracle {
    fn from_args(args: &[OsString]) -> io::Result<Self> {
        match args {
            [cmd] if cmd == "oracle" => Ok(Self::Upstream),
            [cmd, flag, path] if cmd == "oracle" && flag == "--cases" => {
                Ok(Self::Cases(path.into()))
            }
            _ => Err(io::Error::other(
                "usage: cargo run -p xtask -- oracle [--cases FILE]",
            )),
        }
    }
    fn agrees(&self, a: &Output, b: &Output) -> bool {
        a.status == b.status
            && (matches!(self, Self::Cases(_)) || (a.stderr == b.stderr && a.stdout == b.stdout))
    }
}

fn oracle(mode: Oracle) -> io::Result<bool> {
    let chunks = match &mode {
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
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let target = root.join("target");
    let build = Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["build", "-p", "zrsh", "--target-dir"])
        .arg(&target)
        .status()?;
    if !build.success() {
        return Err(io::Error::other("could not build the candidate parser"));
    }
    let zrsh = target
        .join("debug")
        .join(format!("zrsh{}", env::consts::EXE_SUFFIX));
    let mut differences = 0;
    for chunk in &chunks {
        let mut zsh = native();
        zsh.arg("-fn");
        let a = check(zsh, &chunk.code)?;
        let mut port = Command::new(&zrsh);
        port.arg("-n");
        let b = check(port, &chunk.code)?;
        if !mode.agrees(&a, &b) {
            differences += 1;
            println!(
                "{}  zsh status {:?} stderr {:?} stdout {:?}, zrsh status {:?} stderr {:?} stdout {:?}",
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
