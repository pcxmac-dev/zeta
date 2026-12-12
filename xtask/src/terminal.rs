//! Run the upstream tests with their own ztst driver, including
//! %prep, ordered stateful chunks, pattern records, expected failures and %clean.
use super::build_bins;
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, BufRead, Write},
    path::Path,
    process::{Command, Stdio},
};

const REGIONS: &str = "X04regionshift";

pub(super) fn names(arg: &OsStr) -> io::Result<Vec<String>> {
    if arg == "all" {
        return discover(&xtask::test_dir());
    }
    let mut suites = Vec::new();
    for name in arg.to_str().unwrap_or("").split(',') {
        if !(name.len() > 3
            && name.as_bytes()[0].is_ascii_uppercase()
            && name.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
            && name
                .bytes()
                .all(|b| matches!(b, b'_' | b'-') || b.is_ascii_alphanumeric()))
        {
            return Err(io::Error::other(format!("invalid suite name {name:?}")));
        }
        suites.push(name.to_string());
    }
    Ok(suites)
}

fn discover(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = xtask::suite_files(dir)?
        .into_iter()
        .map(|path| {
            path.file_stem()
                .and_then(OsStr::to_str)
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("non-UTF-8 suite name"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    names.push(REGIONS.into());
    names.sort();
    Ok(names)
}

fn shell_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
}

fn driver(source: &str) -> io::Result<String> {
    // Installed native zsh keeps its own module_path. Both shells use the
    // checkout's completions and Test/comptest. Keep run directories private.
    let mut code = source.replace("\r\n", "\n");
    for (old, new) in [
        ("ZTST_testfile=$1:a", "ZTST_testfile=$1"),
        ("ZTST_srcroot=$0:a:h:h", "ZTST_srcroot=$ZETA_TEST_ROOT"),
        (
            "ZTST_objroot=$ZSH_EXEPATH:a:h:h",
            "ZTST_objroot=$ZETA_TEST_OBJROOT",
        ),
        (
            "ZTST_zsh=$ZTST_objroot/Src/zsh",
            "ZTST_zsh=$ZETA_TEST_SHELL",
        ),
        (
            "if ! rm -rf $ZTST_rundir || ! mkdir -p $ZTST_rundir || ! chmod go-w $ZTST_rundir; then",
            "if [[ ! -d $ZTST_rundir ]]; then",
        ),
        (
            "module_path=( $ZTST_objroot/Test/Modules )",
            "if [[ -n $ZSH_EXEPATH && -d $ZSH_EXEPATH:a:h:h/Test/Modules ]]; then module_path=( $ZSH_EXEPATH:a:h:h/Test/Modules $module_path ); fi",
        ),
        (
            "ZTST_rundir=$ZTST_objroot/Test/rundirs.tmp/${${ZTST_testfile#$ZTST_srcroot/Test/}%.ztst}",
            "ZTST_rundir=$ZETA_TEST_WORK/run",
        ),
    ] {
        if !code.lines().any(|line| line == old) {
            return Err(io::Error::other(format!(
                "unrecognized ztst driver setting {old}"
            )));
        }
        code = code.replace(old, new);
    }
    // The failure report in pattern mode diffs copies of these same lines.
    // On Windows pass the original files so a missing process substitution
    // cannot hide the line that failed. The comparison above it is unchanged.
    #[cfg(windows)]
    {
        let report = r#"diff_out=$( ZTST_do_diff \
	<( print -rl - "${(@)diff_lines1}" ) \
	<( print -rl - "${(@)diff_lines2}" )
      )"#;
        code = code.replace(report, r#"diff_out=$(ZTST_do_diff "$@")"#);
    }
    Ok(code)
}

// W02 and W03 consume a line transcript with blank lines removed. ConPTY
// often replaces a newline with an absolute cursor move to column one.
fn job_output(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        let mut n = 1;
        if let Some(csi) = rest.strip_prefix(b"\x1b[")
            && let Some(end) = csi.iter().position(|c| (0x40..=0x7e).contains(c))
        {
            let arg = &csi[..end];
            let cmd = csi[end];
            if matches!(cmd, b'H' | b'f') && (arg.is_empty() || arg.ends_with(b";1")) {
                if !out.is_empty() && out.last() != Some(&b'\n') {
                    out.push(b'\n');
                }
                n = 3 + end;
            } else if matches!(
                (arg, cmd),
                (b"?9001" | b"?1004" | b"?25", b'h' | b'l') | (b"2", b'J') | (b"" | b"0", b'm')
            ) {
                n = 3 + end;
            } else {
                out.push(rest[0]);
            }
        } else if rest.starts_with(b"\x1b]0;")
            && let Some(end) = rest.iter().position(|&c| c == 7)
        {
            n = end + 1;
        } else if !rest.starts_with(b"\r\n") {
            out.push(rest[0]);
        }
        i += n;
    }
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out
}

pub(super) fn filter() -> io::Result<()> {
    use io::{Read, Write};
    let mut raw = vec![];
    io::stdin().read_to_end(&mut raw)?;
    io::stdout().write_all(&job_output(&raw))
}

fn conpty_comptest(source: &str) -> io::Result<String> {
    // The two print records are adjacent lines. ConPTY may erase the rest
    // of the first row before its CRLF when repainting after clear-screen.
    // Keep both captured buffers and every printable byte intact.
    let old = "  logs=(${(s:<WIDGET>:)log})";
    if source.matches(old).count() != 1 {
        return Err(io::Error::other("unrecognized comptest buffer records"));
    }
    Ok(source.replace(
        old,
        &format!(
            "{}\n{old}",
            r"  log=${log//$'</LBUFFER>\e[K\r\n<RBUFFER>'/$'</LBUFFER>\r\n<RBUFFER>'}"
        ),
    ))
}

pub(super) fn run(compare: bool, suites: &[String]) -> io::Result<bool> {
    let dir = fs::canonicalize(xtask::test_dir())?;
    let source = driver(&fs::read_to_string(dir.join("ztst.zsh"))?)?;
    let bins = build_bins(false)?;
    let port = bins.join(format!("zeta{}", env::consts::EXE_SUFFIX));
    // Several upstream cases inspect the basename of argv[0]. Invoke the
    // candidate through the same name that ztst uses in a built zsh tree.
    #[cfg(unix)]
    let shell_dir = tempfile::tempdir()?;
    #[cfg(unix)]
    let port = {
        let link = shell_dir.path().join("zsh");
        std::os::unix::fs::symlink(&port, &link)?;
        link
    };
    let native = env::var_os("ZETA_ORACLE_ZSH").unwrap_or_else(|| "zsh".into());
    // The host interpreter drives zpty. The executable in that pty is
    // selected separately, so a native-only pass cannot count for zeta.
    let host = if cfg!(windows) && !compare {
        port.as_os_str()
    } else {
        &native
    };
    let objroot = Path::new(&native)
        .parent()
        .filter(|p| p.ends_with("Src"))
        .and_then(Path::parent)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| dir.parent().unwrap());
    let mut passed = 0;
    let mut skipped = 0;
    for suite in suites {
        // The ztst driver stays in the upstream Test tree. Our region
        // regression runs with that driver from the zeta checkout.
        let test = if suite == REGIONS {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/suites")
        } else {
            dir.clone()
        }
        .join(format!("{suite}.ztst"));
        fs::metadata(&test)?;
        let mut ok = true;
        let mut candidate_skipped = false;
        let targets = if compare {
            vec![("native", native.as_os_str()), ("zeta", port.as_os_str())]
        } else {
            vec![("zeta", port.as_os_str())]
        };
        for (label, target) in targets {
            let work = tempfile::tempdir()?;
            fs::create_dir(work.path().join("run"))?;
            let script = work.path().join("ztst.zsh");
            let jobs = matches!(suite.as_str(), "W02jobs" | "W03jobparameters");
            if cfg!(windows) && jobs {
                let comparison = "if [[ $ZTST_flags != *d* ]] && ! $ZTST_diff $diff_out $ZTST_out $ZTST_tout; then";
                if !source.contains(comparison) {
                    return Err(io::Error::other("missing ztst stdout comparison"));
                }
                fs::write(&script, source.replace(comparison, concat!(
                    "\"$ZETA_TEST_XTASK\" conpty-job-output < $ZTST_tout > $ZTST_tout.norm || return 1\n",
                    "if [[ $ZTST_flags != *d* ]] && ! $ZTST_diff $diff_out $ZTST_out $ZTST_tout.norm; then"
                )))?;
            } else if cfg!(windows) && suite.starts_with('Y') {
                let setting = "ZTST_comptest=$ZTST_srcroot/Test/comptest";
                if !source.lines().any(|line| line == setting) {
                    return Err(io::Error::other("unrecognized ztst comptest setting"));
                }
                fs::write(
                    work.path().join("comptest"),
                    conpty_comptest(&fs::read_to_string(dir.join("comptest"))?)?,
                )?;
                fs::write(
                    &script,
                    source.replace(setting, "ZTST_comptest=$ZETA_TEST_WORK/comptest"),
                )?;
            } else {
                fs::write(&script, &source)?;
            }
            println!("{suite} ({label})");
            // In the job and completion suites the subject is the child in
            // the PTY. Other suites evaluate the test bodies in ztst itself.
            let interpreter = if jobs || suite.starts_with('Y') || suite == REGIONS {
                host
            } else {
                target
            };
            let mut child = Command::new(interpreter)
                .arg("-f")
                .arg(&script)
                .arg(shell_path(&test))
                .current_dir(work.path())
                .env("HOME", work.path())
                .env("ZDOTDIR", work.path())
                .env("LOCALAPPDATA", work.path())
                .env("XDG_CACHE_HOME", work.path())
                .env("ZETA_TEST_XTASK", shell_path(&env::current_exe()?))
                .env("ZETA_TEST_ROOT", shell_path(dir.parent().unwrap()))
                .env("ZETA_TEST_OBJROOT", shell_path(objroot))
                .env("ZETA_TEST_WORK", shell_path(work.path()))
                .env("ZETA_TEST_SHELL", shell_path(Path::new(target)))
                .env("ZTST_verbose", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut reader = io::BufReader::new(child.stdout.take().unwrap());
            let mut line = Vec::new();
            let mut last = Vec::new();
            let stdout = io::stdout();
            while reader.read_until(b'\n', &mut line)? != 0 {
                stdout.lock().write_all(&line)?;
                std::mem::swap(&mut last, &mut line);
                line.clear();
            }
            let status = child.wait()?;
            let result = outcome(status.code(), &last, &shell_path(&test));
            if result == Outcome::Failed {
                println!("{suite} ({label}) failed ({status}).");
            }
            ok &= result != Outcome::Failed;
            candidate_skipped |= label == "zeta" && result == Outcome::Skipped;
        }
        passed += usize::from(ok && !candidate_skipped);
        skipped += usize::from(ok && candidate_skipped);
    }
    println!(
        "{passed}/{} suites passed, {skipped} skipped, {} failed",
        suites.len(),
        suites.len() - passed - skipped
    );
    Ok(passed + skipped == suites.len())
}

#[derive(PartialEq, Eq, Debug)]
enum Outcome {
    Passed,
    Skipped,
    Failed,
}

fn outcome(status: Option<i32>, stdout: &[u8], test: &str) -> Outcome {
    let output = String::from_utf8_lossy(stdout);
    let last = output
        .lines()
        .last()
        .and_then(|line| line.strip_prefix(test));
    match (status, last) {
        (Some(0), Some(": all tests successful.")) => Outcome::Passed,
        (Some(2), Some(msg)) if msg.starts_with(": skipped (") && msg.ends_with(')') => {
            Outcome::Skipped
        }
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
#[test]
fn conpty_buffer_filter_precedes_upstream_record_matching() {
    let split = "  logs=(${(s:<WIDGET>:)log})";
    let comparison = r"[[ $log = *$'</LBUFFER>\r\n<RBUFFER>'* ]]";
    let source = format!("{split}\n{comparison}");
    let adapted = conpty_comptest(&source).unwrap();
    assert!(adapted.starts_with(r"  log=${log//$'</LBUFFER>\e[K\r\n<RBUFFER>'/"));
    assert!(adapted.ends_with(&source));
    assert!(conpty_comptest(comparison).is_err());
}

#[cfg(test)]
#[test]
fn conpty_job_lines_preserve_text_and_unknown_controls() {
    assert_eq!(
        job_output(b"\x1b[?9001h\x1b[2;1Hone\x1b[4;1Htwo\r\n\x1b[?25h"),
        b"one\ntwo\n"
    );
    assert_eq!(job_output(b"\x1b]0;title\x07\x1b[?25h"), b"");
    assert_eq!(job_output(b"bad\x1b[99z"), b"bad\x1b[99z\n");
}
#[cfg(test)]
#[test]
fn suite_selection_rejects_paths_and_empty_lists() {
    assert_eq!(
        names(OsStr::new("W02jobs,Y01completion")).unwrap(),
        ["W02jobs", "Y01completion"]
    );
    for bad in ["", "Y01/../foo", "W02jobs,", "../W03jobparameters"] {
        assert!(names(OsStr::new(bad)).is_err());
    }
}

#[cfg(test)]
#[test]
fn all_suites_are_discovered_in_filename_order() {
    let dir = tempfile::tempdir().unwrap();
    assert!(discover(dir.path()).is_err());
    for entry in ["Z01test.ztst", "ztst.zsh", "A01test.ztst"] {
        fs::write(dir.path().join(entry), "").unwrap();
    }
    fs::create_dir(dir.path().join("B01empty.ztst")).unwrap();
    assert_eq!(
        discover(dir.path()).unwrap(),
        ["A01test", REGIONS, "Z01test"]
    );
    assert_eq!(
        names(OsStr::new("A01test,Z01is-at-least")).unwrap(),
        ["A01test", "Z01is-at-least"]
    );
}

#[cfg(test)]
#[test]
fn driver_must_finish_to_claim_a_pass_or_skip() {
    let ok = b"s.ztst: all tests successful.\r\n";
    let skip = b"s.ztst: skipped (missing module)\n";
    assert_eq!(outcome(Some(0), ok, "s.ztst"), Outcome::Passed);
    assert_eq!(outcome(Some(2), skip, "s.ztst"), Outcome::Skipped);
    assert_eq!(
        outcome(Some(2), b"syntax error\n", "s.ztst"),
        Outcome::Failed
    );
    assert_eq!(
        outcome(Some(0), b"Test successful.\n", "s.ztst"),
        Outcome::Failed
    );
    assert_eq!(outcome(Some(0), ok, "other.ztst"), Outcome::Failed);
    assert_eq!(outcome(None, ok, "s.ztst"), Outcome::Failed);
}
