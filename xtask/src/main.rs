use std::{
    env,
    io::{self, Write},
    process::{Command, ExitCode, Output, Stdio},
};
use xtask::corpus;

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

fn oracle() -> io::Result<bool> {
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
    let chunks = corpus()?;
    let mut differences = 0;
    for chunk in &chunks {
        let mut zsh = native();
        zsh.arg("-fn");
        let a = check(zsh, &chunk.code)?;
        let mut port = Command::new(&zrsh);
        port.arg("-n");
        let b = check(port, &chunk.code)?;
        if a.status.code() != b.status.code() || a.stderr != b.stderr || a.stdout != b.stdout {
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
    let result = match env::args().nth(1).as_deref() {
        Some("oracle") => oracle(),
        _ => Err(io::Error::other("usage: cargo run -p xtask -- oracle")),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
