mod execution;
mod keybench;
mod plugins;
mod runner;
mod terminal;
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Output, Stdio},
};
use xtask::{case_chunks, corpus};

/// The native zsh to compare against: `ZETA_ORACLE_ZSH` (a path inside WSL on Windows), else `zsh`.
fn native(home: &Path) -> Command {
    let zsh = env::var("ZETA_ORACLE_ZSH").unwrap_or_else(|_| "zsh".to_owned());
    let mut cmd = Command::new(if cfg!(windows) { "wsl.exe" } else { &zsh });
    runner::isolate(&mut cmd, home);
    if cfg!(windows) {
        // WSL creates its own environment. Start clean there too and obtain
        // the absolute Linux spelling of the scratch directory from the shell.
        cmd.args(["-d", "Ubuntu", "--cd"])
            .arg(home)
            .args([
                "--exec",
                "/usr/bin/env",
                "-i",
                "PATH=/usr/local/bin:/usr/bin:/bin",
                "LC_ALL=C",
            ])
            .arg(format!("ZTST_zsh={zsh}"))
            .args([
                "/bin/sh",
                "-c",
                r#"export HOME="$PWD" ZDOTDIR="$PWD" XDG_CACHE_HOME="$PWD"; exec "$@""#,
                "sh",
            ])
            .arg(&zsh);
    } else {
        cmd.env("LC_ALL", "C").env("ZTST_zsh", &zsh);
    }
    cmd
}

fn probe(flags: &str) -> io::Result<bool> {
    let home = tempfile::tempdir()?;
    let mut cmd = native(home.path());
    cmd.args([flags, "-c", ":"]).stdin(Stdio::null());
    Ok(runner::capture(&mut cmd, None)?.status.success())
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
    if !probe("-fn")? {
        return Err(io::Error::other(
            "native zsh probe failed; check access to zsh (WSL Ubuntu on Windows)",
        ));
    }
    let zeta = build_bins(false)?.join(format!("zeta{}", env::consts::EXE_SUFFIX));
    let mut differences = 0;
    for chunk in &chunks {
        let oracle_home = tempfile::tempdir()?;
        let mut zsh = native(oracle_home.path());
        zsh.arg("-fn");
        let a = runner::capture(&mut zsh, Some(&chunk.code))?;
        let port_home = tempfile::tempdir()?;
        let mut port = Command::new(&zeta);
        runner::isolate(&mut port, port_home.path());
        port.env("LC_ALL", "C").arg("-fn");
        let b = runner::capture(&mut port, Some(&chunk.code))?;
        if !mode.agrees(&a, &b) {
            differences += 1;
            println!(
                "{}  zsh {}, zeta {}",
                chunk.id,
                runner::summary(a.status, &a.stdout, &a.stderr),
                runner::summary(b.status, &b.stdout, &b.stderr)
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
    fn native_oracle_uses_the_scratch_profile_on_both_sides_of_wsl() {
        let scratch = tempfile::tempdir().unwrap();
        let cmd = native(scratch.path());
        let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        for key in ["HOME", "ZDOTDIR", "XDG_CACHE_HOME"] {
            assert_eq!(
                vars[std::ffi::OsStr::new(key)],
                Some(scratch.path().as_os_str())
            );
        }
        #[cfg(windows)]
        {
            let args: Vec<_> = cmd.get_args().collect();
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--cd" && pair[1] == scratch.path())
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "/usr/bin/env" && pair[1] == "-i")
            );
            assert!(args.iter().any(|s| {
                s.to_string_lossy()
                    .contains(r#"HOME="$PWD" ZDOTDIR="$PWD""#)
            }));
        }
    }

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
