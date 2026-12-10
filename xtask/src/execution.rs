// Follows zsh Test/ztst.zsh's %test status and stream records. See LICENSE.md.
use super::{build_bins, native};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;
use xtask::{case_chunks, test_dir};

#[derive(Default, Debug, PartialEq, Eq)]
struct Streams {
    status: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}
impl From<Output> for Streams {
    fn from(out: Output) -> Self {
        #[cfg(unix)]
        let status = {
            use std::os::unix::process::ExitStatusExt;
            out.status
                .code()
                .unwrap_or_else(|| 128 + out.status.signal().unwrap_or(0))
        };
        #[cfg(windows)]
        let status = out.status.code().unwrap_or(1);
        Self {
            status,
            stdout: out.stdout,
            stderr: out.stderr,
        }
    }
}
struct Case {
    id: String,
    title: String,
    code: String,
    expected: Streams,
    stdin: Vec<u8>,
    any_stderr: bool,
    stderr_patterns: BTreeMap<usize, Vec<u8>>,
}

// Some upstream timing records mix stable text with measured values. Only
// accept the simple '*' syntax here. Reject other zsh pattern operators.
fn stars_match(pattern: &[u8], line: &[u8]) -> bool {
    let mut parts = pattern.split(|&b| b == b'*');
    let first = parts.next().unwrap_or_default();
    let Some(last) = parts.next_back() else {
        return line == first;
    };
    let Some(mut remaining) = line.strip_prefix(first).and_then(|v| v.strip_suffix(last)) else {
        return false;
    };
    for part in parts.filter(|p| !p.is_empty()) {
        let Some(at) = remaining.windows(part.len()).position(|p| p == part) else {
            return false;
        };
        remaining = &remaining[at + part.len()..];
    }
    true
}
impl Case {
    fn matches_stderr(&self, output: &[u8]) -> bool {
        if self.any_stderr {
            return true;
        }
        if self.stderr_patterns.is_empty() {
            return self.expected.stderr == output;
        }
        let mut actual = output.split_inclusive(|&b| b == b'\n');
        for (n, expected) in self
            .expected
            .stderr
            .split_inclusive(|&b| b == b'\n')
            .enumerate()
        {
            let Some(line) = actual.next() else {
                return false;
            };
            if let Some(pattern) = self.stderr_patterns.get(&n) {
                if !line
                    .strip_suffix(b"\n")
                    .is_some_and(|s| stars_match(pattern, s))
                {
                    return false;
                }
            } else if line != expected {
                return false;
            }
        }
        actual.next().is_none()
    }
}

fn suite(name: &str, data: &[u8], titles: &[&str]) -> io::Result<Vec<Case>> {
    let mut cases = vec![];
    let mut lines = data
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .enumerate()
        .peekable();
    let mut active = false;
    let mut code = Vec::new();
    let mut start = 0;
    while let Some((index, line)) = lines.next() {
        if line.starts_with(b"#") {
            continue;
        }
        if line.starts_with(b"%") {
            active = line == b"%test";
        }
        if !active {
            continue;
        }
        if matches!(line.first(), Some(b' ' | b'\t')) && !line.trim_ascii().is_empty() {
            if code.is_empty() {
                start = index + 1;
            }
            code.push(line);
            continue;
        }
        if let Some((status, title)) = std::str::from_utf8(line)
            .ok()
            .and_then(|s| s.split_once(':'))
            && titles.contains(&title.trim())
        {
            let mut case = Case {
                id: format!("{name}:{start}"),
                title: title.trim().into(),
                code: String::from_utf8(code.join(&b'\n')).map_err(io::Error::other)?,
                expected: Streams {
                    status: status.parse().map_err(|_| {
                        io::Error::other(format!("unsupported status record: {status}:{title}"))
                    })?,
                    ..Streams::default()
                },
                stdin: vec![],
                any_stderr: false,
                stderr_patterns: BTreeMap::new(),
            };
            while let Some((_, record)) = lines.peek().copied() {
                let target = match record.first() {
                    Some(b'>') => &mut case.expected.stdout,
                    Some(b'?') => &mut case.expected.stderr,
                    Some(b'<') => &mut case.stdin,
                    Some(b'#') | Some(b'F')
                        if record.starts_with(b"#") || record.starts_with(b"F:") =>
                    {
                        lines.next();
                        continue;
                    }
                    Some(b'*') if record == b"*?*" => {
                        case.any_stderr = true;
                        lines.next();
                        continue;
                    }
                    Some(b'*')
                        if record.starts_with(b"*?")
                            && record[2..]
                                .iter()
                                .all(|b| b.is_ascii_alphanumeric() || b"* /:.-".contains(b)) =>
                    {
                        let pattern = &record[2..];
                        let n = case.expected.stderr.iter().filter(|&&b| b == b'\n').count();
                        case.stderr_patterns.insert(n, pattern.into());
                        case.expected.stderr.extend_from_slice(pattern);
                        case.expected.stderr.push(b'\n');
                        lines.next();
                        continue;
                    }
                    Some(b'*') => {
                        return Err(io::Error::other(
                            "pattern expectation in literal execution corpus",
                        ));
                    }
                    _ => break,
                };
                target.extend_from_slice(&record[1..]);
                target.push(b'\n');
                lines.next();
            }
            if code.is_empty() {
                return Err(io::Error::other(format!("missing source for {title}")));
            }
            // The upstream driver opens ZTST_fd for progress messages. In an
            // isolated execution chunk it is unset, so native zsh takes the
            // next print operand as the descriptor and diagnoses it on stderr.
            if name == "C03traps.ztst"
                && case.title == "waiting for trapped signal"
                && case.expected.stderr.is_empty()
            {
                case.expected.stderr =
                    b"(eval):print:1: number expected after -u: Another\n".into();
            }
            cases.push(case);
        }
        code.clear();
    }
    for title in titles {
        if cases.iter().filter(|c| c.title == *title).count() != 1 {
            return Err(io::Error::other(format!(
                "{name}: missing or ambiguous execution case {title}"
            )));
        }
    }
    Ok(cases)
}

fn corpus() -> io::Result<Vec<Case>> {
    let mut selected = BTreeMap::<&str, Vec<&str>>::new();
    let mut name = "";
    for line in include_str!("../tests/exec-scope.txt").lines() {
        if let Some(suite) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            name = suite;
        } else if !line.starts_with('#') && !line.is_empty() {
            if let Some(title) = line.strip_prefix("@linux ") {
                if cfg!(target_os = "linux") {
                    selected.entry(name).or_default().push(title);
                }
            } else {
                selected.entry(name).or_default().push(line);
            }
        }
    }
    let mut cases = vec![];
    for (name, titles) in selected {
        cases.extend(suite(name, &fs::read(test_dir().join(name))?, &titles)?);
    }
    Ok(cases)
}

fn fixture(bin: &Path, name: &str, dir: &Path) -> io::Result<()> {
    let dest = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    // build and temp directories can be on different filesystems.
    fs::copy(bin, dest)?;
    Ok(())
}

fn collect(mut cmd: Command, case: &Case, cwd: &Path) -> io::Result<Streams> {
    use std::io::{Seek, Write};
    let mut input = tempfile::tempfile()?;
    input.write_all(&case.stdin)?;
    input.rewind()?;
    // Each shell sees an independent fresh work directory. This A04 case
    // explicitly consumes the two files from "setup multio for input".
    if case.title == "read multio input with pipe" {
        fs::write(cwd.join("out1"), b"This is out1\n")?;
        fs::write(cwd.join("out2"), b"This is out2\n")?;
    }
    let suite = case.id.split(':').next().unwrap_or_default();
    if suite == "B06fc.ztst" {
        fs::write(cwd.join("fcl"), b"fc -l foo\n")?;
    }
    if suite == "E01options.ztst" {
        fs::create_dir(cwd.join("tmpcd"))?;
        fs::create_dir(cwd.join("homedir"))?;
        for f in ["tmpfile1", "tmpfile2"] {
            fs::write(cwd.join(f), b"")?;
        }
    }
    if suite == "D02glob.ztst" {
        let root = cwd.join("glob.tmp");
        for dir in ["dir1", "dir2", "dir3/subdir", "dir4"] {
            fs::create_dir_all(root.join(dir))?;
        }
        for dir in ["", "dir1", "dir2"] {
            for name in ["a", "b", "c"] {
                fs::write(root.join(dir).join(name), b"")?;
            }
        }
        if case.title.starts_with("Optimisation to squeeze") {
            fs::create_dir(root.join("ra=1.0_et=3.5"))?;
        }
    }
    // ztst evaluates each test chunk. Recreate only its shell prerequisites
    // in the fresh directory, keeping line numbers relative to the test body.
    let mut setup = String::from(match suite {
        "C03traps.ztst" => "setopt localtraps;",
        "V04features.ztst"
            if case.title == "Module unloaded"
                || case.title.starts_with("Successfully unloaded") =>
        {
            "zmodload zsh/datetime;"
        }
        "V04features.ztst" if case.title.starts_with("Testing ") => {
            "zmodload -F zsh/datetime p:EPOCHSECONDS;"
        }
        "V03mathfunc.ztst" => "zmodload zsh/mathfunc;",
        "V13zformat.ztst" => {
            r#"zmodload zsh/zutil; zformat_and_print_s() { zformat -f REPLY "$1" "s:$2"; print -r - ${(qq)REPLY}; };"#
        }
        "V02zregexparse.ztst" => "zmodload zsh/zutil;",
        "V05styles.ztst" => "zmodload zsh/zutil;",
        "V09datetime.ztst" => "zmodload zsh/datetime; TZ=UTC+0; LC_TIME=C;",
        "X03zlebindkey.ztst" if case.title == "deleting keymaps" => "bindkey -N testmap emacs;",
        "X03zlebindkey.ztst" => "ZSH_TEST_LANG=C.UTF-8;",
        "D02glob.ztst" => "setopt extendedglob;",
        "D05array.ztst" => "foo=(a b c d e f g); arr=(foo bar baz);",
        "D06subscript.ztst" => concat!(
            "s='Twinkle, twinkle, little *, [how] I [wonder] what?  You are!'; ",
            r"a=('1' ']' '?' '\2' '\]' '\?' '\\3' '\\]' '\\?' '\\\4' '\\\]' '\\\?'); ",
            "typeset -g -A A; A=($a); ",
            "typeset -a empty; array=(one two three four); ",
            "string=\"Why, if it isn't Officer Dibble\";",
        ),
        "D04parameter.ztst" => concat!(
            "foo='the first parameter'; bar='the second parameter'; ",
            "set1=set1v; null1=;",
        ),
        "D08cmdsubst.ztst" if case.title == "Nested $(...)" => r#"fnify() { print \"$*\"; };"#,
        "D08cmdsubst.ztst" if case.title == "Nested quoted $(...)" => {
            r#"fructify() { print \'$*\'; };"#
        }
        _ => "",
    });
    if suite == "D06subscript.ztst" {
        match case.title.as_str() {
            "Can set element zero if KSH_ZERO_SUBSCRIPT is on." => {
                setup.push_str("setopt kshzerosubscript;")
            }
            "(R) yuckily returns the first element on failure with KSH_ZERO_SUBSCRIPT" => {
                setup.push_str("setopt kshzerosubscript; array[0]=fimble;")
            }
            _ => {}
        }
    }
    if suite == "X06termquery.ztst" {
        let source = fs::read_to_string(test_dir().join(suite))?;
        let prep = source
            .split_once("%prep")
            .and_then(|(_, s)| s.split_once("%test"))
            .ok_or_else(|| io::Error::other("missing terminal test setup"))?
            .0;
        setup.push_str(&prep.replace("\r\n", "\n"));
        setup.push('\n');
    }
    if case.title == "Basic ksharray substitution" {
        setup.push_str("array1=(the first array); array2=(the second array);");
    }
    let wrapped =
        if suite.ends_with(".ztst") && (!suite.starts_with('A') || case.title == "CLOBBER_EMPTY") {
            setup.push_str("eval '");
            setup.push_str(&case.code.replace('\'', "'\\''"));
            setup.push('\'');
            setup.as_str()
        } else {
            &case.code
        };
    cmd.current_dir(cwd).args(["-c", wrapped]);
    if case.title == "FUNCTION_ARGZERO option" {
        cmd.arg("(anon)");
    }
    Ok(cmd.stdin(input).output()?.into())
}

pub(super) fn run(compare: bool, custom: Option<PathBuf>) -> io::Result<bool> {
    let cases = if let Some(path) = custom {
        case_chunks(&path.to_string_lossy(), &fs::read(&path)?)
            .into_iter()
            .map(|chunk| {
                Ok(Case {
                    id: chunk.id,
                    title: String::new(),
                    code: String::from_utf8(chunk.code).map_err(io::Error::other)?,
                    expected: Streams::default(),
                    stdin: vec![],
                    any_stderr: false,
                    stderr_patterns: BTreeMap::new(),
                })
            })
            .collect::<io::Result<_>>()?
    } else {
        corpus()?
    };
    if cases.is_empty() {
        return Err(io::Error::other("no execution cases found"));
    }
    if compare && !native().args(["-f", "-c", ":"]).status()?.success() {
        return Err(io::Error::other("native zsh probe failed"));
    }
    let bins = build_bins(true)?;
    let zeta = bins.join(format!("zeta{}", env::consts::EXE_SUFFIX));
    let helper = bins.join(format!("exec-fixture{}", env::consts::EXE_SUFFIX));
    let utilities = tempdir()?;
    let path = if cfg!(windows) {
        for name in ["rm", "cat", "sed", "touch", "mkdir", "grep"] {
            fixture(&helper, name, utilities.path())?;
        }
        env::join_paths(
            std::iter::once(utilities.path().to_owned())
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )
        .map_err(io::Error::other)?
    } else {
        env::var_os("PATH").unwrap_or_default()
    };
    let mut passed = 0;
    let mut counts = BTreeMap::new();
    for case in &cases {
        let working = tempdir()?;
        let mut port = Command::new(&zeta);
        for name in ["HOME", "ZDOTDIR", "LOCALAPPDATA", "XDG_CACHE_HOME"] {
            port.env(name, working.path());
        }
        port.arg("-f");
        port.env("PATH", &path)
            .env("LC_ALL", "C")
            .env("ZTST_zsh", zeta.to_string_lossy().replace('\\', "/"));
        if case.title == "./prog execution" {
            fixture(&helper, "tstcmd", working.path())?;
        }
        let result = collect(port, case, working.path())?;
        let oracle;
        let expected = if compare {
            let working = tempdir()?;
            if case.title == "./prog execution" {
                // Native zsh uses the shebang fixture from the upstream %prep.
                let path = working.path().join("tstcmd");
                fs::write(&path, b"#!/bin/sh\necho This is top\n")?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
                }
            }
            let mut zsh = native();
            zsh.arg("-f");
            oracle = collect(zsh, case, working.path())?;
            &oracle
        } else {
            &case.expected
        };
        let count = counts
            .entry(case.id.split(':').next().unwrap_or_default())
            .or_insert((0, 0));
        count.1 += 1;
        if result.status == expected.status
            && result.stdout == expected.stdout
            && (case.any_stderr
                || if case.stderr_patterns.is_empty() {
                    result.stderr == expected.stderr
                } else {
                    case.matches_stderr(&result.stderr)
                        && (!compare || case.matches_stderr(&expected.stderr))
                })
        {
            count.0 += 1;
            passed += 1;
        } else {
            eprintln!(
                "{} {}: expected status {}, stdout {:?}, stderr {:?}; got status {}, stdout {:?}, stderr {:?}",
                case.id,
                case.title,
                expected.status,
                String::from_utf8_lossy(&expected.stdout),
                String::from_utf8_lossy(&expected.stderr),
                result.status,
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
    for (suite, (passed, total)) in counts {
        println!("{suite} {passed}/{total}");
    }
    println!("{passed}/{} execution chunks passed", cases.len());
    Ok(passed == cases.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_trap_case_requires_the_native_descriptor_diagnostic() {
        let title = "waiting for trapped signal";
        let input = format!("%test\n  print -u $ZTST_fd Another message\n0:{title}\n>done\n");
        let case = suite("C03traps.ztst", input.as_bytes(), &[title])
            .unwrap()
            .pop()
            .unwrap();
        assert!(case.matches_stderr(b"(eval):print:1: number expected after -u: Another\n"));
        assert!(!case.matches_stderr(b""));
        assert_eq!(case.expected.stdout, b"done\n");
        assert!(suite("other.ztst", input.as_bytes(), &[title]).unwrap()[0].matches_stderr(b""));
    }
    #[test]
    fn timing_patterns_require_every_record_in_order() {
        let case = suite(
            "file",
            b"%test\n  time x=1\n0:timing\n*?shell*user*\n*?children*\n",
            &["timing"],
        )
        .unwrap()
        .pop()
        .unwrap();
        assert!(case.matches_stderr(b"shell 0.01s user\nchildren 0.00s\n"));
        for wrong in [
            b"shell x\nchildren\n".as_slice(),
            b"shell user\n",
            b"shell user\nchildren\nextra\n",
        ] {
            assert!(!case.matches_stderr(wrong));
        }
    }
    #[test]
    fn extracts_only_selected_complete_tests_and_their_exact_streams() {
        let input = b"%prep\n  ignored\n%test\n  first\n  second\n#comment\n7: selected \n<in\n>out\n>\n?err\n\n  skipped\xff\n0:other\n%clean\n  clean\n";
        let cases = suite("file", input, &["selected"]).unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(
            (&*cases[0].id, &*cases[0].code),
            ("file:4", "  first\n  second")
        );
        assert_eq!(cases[0].stdin, b"in\n");
        assert_eq!(
            cases[0].expected,
            Streams {
                status: 7,
                stdout: b"out\n\n".to_vec(),
                stderr: b"err\n".to_vec()
            }
        );
        assert!(suite("file", input, &["missing"]).is_err());
    }
    #[test]
    fn oracle_checks_every_stream_and_status_independently() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        use std::process::ExitStatus;
        let status = |code| ExitStatus::from_raw(if cfg!(unix) { code << 8 } else { code });
        let out = Output {
            status: status(7),
            stdout: b"out\n".to_vec(),
            stderr: b"err\n".to_vec(),
        };
        let expected = Streams {
            status: 7,
            stdout: b"out\n".to_vec(),
            stderr: b"err\n".to_vec(),
        };
        assert_eq!(Streams::from(out.clone()), expected);
        for different in [
            Output {
                status: status(1),
                ..out.clone()
            },
            Output {
                stdout: vec![],
                ..out.clone()
            },
            Output {
                stderr: vec![],
                ..out.clone()
            },
        ] {
            assert_ne!(Streams::from(different), expected);
        }
        // Native zsh may exec its final process; zeta waits and returns 128+n.
        #[cfg(unix)]
        assert_eq!(
            Streams::from(Output {
                status: ExitStatus::from_raw(15),
                ..out
            })
            .status,
            143
        );
    }
}
