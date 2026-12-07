//! Run the upstream interactive tests with their own ztst driver, including
//! %prep, ordered stateful chunks, pattern records, expected failures and %clean.
use super::build_bins;
use std::{env, ffi::OsStr, fs, io, path::Path, process::Command};

pub(super) fn names(arg: &OsStr) -> io::Result<Vec<String>> {
    let mut suites = Vec::new();
    for name in arg.to_str().unwrap_or("").split(',') {
        if !(matches!(name, "W02jobs" | "W03jobparameters")
            || name.starts_with('Y')
                && name.len() > 3
                && name.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
                && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric()))
        {
            return Err(io::Error::other(format!("unknown terminal suite {name:?}")));
        }
        suites.push(name.to_string());
    }
    Ok(suites)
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
        ("ZTST_srcroot=$0:a:h:h", "ZTST_srcroot=$ZRSH_TEST_ROOT"),
        (
            "ZTST_objroot=$ZSH_EXEPATH:a:h:h",
            "ZTST_objroot=$ZRSH_TEST_WORK",
        ),
        (
            "ZTST_zsh=$ZTST_objroot/Src/zsh",
            "ZTST_zsh=$ZRSH_TEST_SHELL",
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
            "ZTST_rundir=$ZRSH_TEST_WORK/run",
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
    let port = bins.join(format!("zrsh{}", env::consts::EXE_SUFFIX));
    let native = env::var_os("ZRSH_ORACLE_ZSH").unwrap_or_else(|| "zsh".into());
    // The host interpreter drives zpty. The executable in that pty is
    // selected separately, so a native-only pass cannot count for zrsh.
    let host = if cfg!(windows) && !compare {
        port.as_os_str()
    } else {
        &native
    };
    let mut passed = 0;
    for suite in suites {
        let test = dir.join(format!("{suite}.ztst"));
        fs::metadata(&test)?;
        let mut ok = true;
        let targets = if compare {
            vec![("native", native.as_os_str()), ("zrsh", port.as_os_str())]
        } else {
            vec![("zrsh", port.as_os_str())]
        };
        for (label, target) in targets {
            let work = tempfile::tempdir()?;
            fs::create_dir(work.path().join("run"))?;
            let script = work.path().join("ztst.zsh");
            if cfg!(windows) && suite.starts_with('W') {
                let comparison = "if [[ $ZTST_flags != *d* ]] && ! $ZTST_diff $diff_out $ZTST_out $ZTST_tout; then";
                if !source.contains(comparison) {
                    return Err(io::Error::other("missing ztst stdout comparison"));
                }
                fs::write(&script, source.replace(comparison, concat!(
                    "\"$ZRSH_TEST_XTASK\" conpty-job-output < $ZTST_tout > $ZTST_tout.norm || return 1\n",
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
                    source.replace(setting, "ZTST_comptest=$ZRSH_TEST_WORK/comptest"),
                )?;
            } else {
                fs::write(&script, &source)?;
            }
            println!("{suite} ({label})");
            let status = Command::new(host)
                .arg("-f")
                .arg(&script)
                .arg(shell_path(&test))
                .current_dir(work.path())
                .env("ZRSH_TEST_XTASK", shell_path(&env::current_exe()?))
                .env("ZRSH_TEST_ROOT", shell_path(dir.parent().unwrap()))
                .env("ZRSH_TEST_WORK", shell_path(work.path()))
                .env("ZRSH_TEST_SHELL", shell_path(Path::new(target)))
                .env("ZTST_verbose", "1")
                .status()?;
            if !status.success() {
                println!("{suite} ({label}) exited with {status}");
            }
            ok &= status.success();
        }
        passed += usize::from(ok);
    }
    println!("{passed}/{} terminal suites passed", suites.len());
    Ok(passed == suites.len())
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
