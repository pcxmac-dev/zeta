mod common;
use std::{
    fs,
    process::{Command, Output},
};
use tempfile::tempdir;
const SHELL: &str = env!("CARGO_BIN_EXE_zeta");
fn shell_command() -> Command {
    thread_local! { static HOME: tempfile::TempDir = tempdir().unwrap(); }
    HOME.with(|home| {
        let mut command = Command::new(SHELL);
        common::isolate(&mut command, home.path());
        command
    })
}

#[test]
fn cli_fixture_discards_parent_history_trace_and_startup_settings() {
    let home = tempdir().unwrap();
    let parent = tempdir().unwrap();
    let mut cmd = Command::new(SHELL);
    for name in [
        "HISTFILE",
        "ZETA_TRACE_KEYS",
        "FPATH",
        "ZETA_FPATH",
        "ZDOTDIR",
    ] {
        cmd.env(name, parent.path());
    }
    cmd.env("SAVEHIST", "10");
    common::isolate(&mut cmd, home.path());
    let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
    for name in [
        "HISTFILE",
        "SAVEHIST",
        "ZETA_TRACE_KEYS",
        "FPATH",
        "ZETA_FPATH",
    ] {
        assert!(!vars.contains_key(std::ffi::OsStr::new(name)), "{name}");
    }
    for name in ["HOME", "ZDOTDIR", "XDG_CACHE_HOME", "LOCALAPPDATA"] {
        assert_eq!(
            vars[std::ffi::OsStr::new(name)],
            Some(home.path().as_os_str())
        );
    }
}
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
fn check(out: Output, status: i32, stdout: &[u8]) {
    assert_eq!(
        out.status.code(),
        Some(status),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout,
        stdout,
        "stderr: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
}

#[test]
fn script_parse_only_and_execution_use_the_same_source() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("script with spaces");
    fs::write(&path, b"print ran >marker\nexit 7\n").unwrap();
    let run = |args: &[&str]| {
        shell_command()
            .args(args)
            .arg(&path)
            .current_dir(tmp.path())
            .output()
            .unwrap()
    };
    check(run(&["-n"]), 0, b"");
    assert!(!tmp.path().join("marker").exists());
    check(run(&[]), 7, b"");
    assert_eq!(fs::read(tmp.path().join("marker")).unwrap(), b"ran\n");
}

#[test]
fn funcnest_stops_command_script_stdin_and_sh_emulation() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("recursion");
    let code = "FUNCNEST=2; f() { f; echo lost; }; f\necho lost\n";
    fs::write(&path, code).unwrap();
    let sh = format!("emulate sh; {code}");
    for output in [
        shell_command().args(["-f", "-c", code]).output(),
        shell_command().arg("-f").arg(&path).output(),
        shell_command()
            .arg("-f")
            .stdin(fs::File::open(&path).unwrap())
            .output(),
        shell_command().args(["-f", "-c", &sh]).output(),
    ] {
        let out = output.unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr)
                .matches("maximum nested function level reached")
                .count(),
            1
        );
    }
}

#[test]
fn native_children_preserve_argv_and_descriptor_numbers() {
    let tmp = tempdir().unwrap();
    let exe = quote(SHELL);
    let child = format!(
        r#"[[ $0 = {} ]] || exit 9; print -rl -- 'two words' '' 'x"y' 'trail\' '$*' >&7"#,
        quote(&format!("-{SHELL}"))
    );
    let code = format!(
        "- {exe} -c {} 7>log && <log; {exe} -c 'exit 39'; print $?",
        quote(&child)
    );
    check(
        shell_command()
            .args(["-c", &code])
            .env_remove("ARGV0")
            .current_dir(tmp.path())
            .output()
            .unwrap(),
        0,
        b"two words\n\nx\"y\ntrail\\\n$*\n39\n",
    );
}

#[test]
fn named_descriptors_skip_live_substitution_pipes() {
    // Reserve a slot before creating the pipe, then free it to force a second
    // allocation even when the runner has no extra descriptors open.
    let setup = r#"exec {gap}>/dev/null || exit 1
    advance() {
        local x=0 previous limit=$1
        exec {gap}>&- || return 1
        repeat $limit {
            previous=$x
            exec {x}>/dev/null || return 1
            (( x <= previous || x >= limit )) && break
        }
        (( x > limit )) || {
            print -u2 "named descriptor $x failed to advance past pipe $limit"
            return 1
        }
    }"#;
    #[cfg(unix)]
    let probe = r#"f() { advance ${1:t} && cat "$1"; }; f <(print collide)"#;
    // Windows supports process substitution as an input redirect, without /dev/fd.
    #[cfg(windows)]
    let probe = r#"exec {pipe}< <(print collide)
        advance $pipe && read -r value <&$pipe && print "$value""#;
    let code = format!("{setup}\n{probe}");
    check(
        shell_command().args(["-f", "-c", &code]).output().unwrap(),
        0,
        b"collide\n",
    );
}

#[cfg(unix)]
#[test]
fn external_cat_inherits_substitution_pipes_directly_and_through_a_function() {
    for code in ["cat <(print hi)", r#"f() { cat "$1"; }; f <(print hi)"#] {
        check(
            shell_command().args(["-f", "-c", code]).output().unwrap(),
            0,
            b"hi\n",
        );
    }
}

#[cfg(unix)]
#[test]
fn later_children_see_the_original_descriptor_table() {
    if !std::path::Path::new("/proc/self/fd").is_dir() {
        return;
    }
    let dir = tempdir().unwrap();
    let code = r#"ls -1 /proc/self/fd >before
        cat <(print direct) && ls -1 /proc/self/fd >after_direct
        f() { cat "$1"; }; f <(print function) && ls -1 /proc/self/fd >after_function"#;
    check(
        shell_command()
            .args(["-f", "-c", code])
            .current_dir(dir.path())
            .output()
            .unwrap(),
        0,
        b"direct\nfunction\n",
    );
    let before = fs::read(dir.path().join("before")).unwrap();
    assert!(!before.is_empty());
    for name in ["after_direct", "after_function"] {
        assert_eq!(fs::read(dir.path().join(name)).unwrap(), before, "{name}");
    }
}

#[test]
fn script_literals_and_heredocs_preserve_source_bytes() {
    let dir = tempdir().unwrap();
    let script = dir.path().join("bytes.zsh");
    fs::write(
        &script,
        b"print -r -- '\xe9' $'\\xc3\\xa9'; <<'E'\n\xff\xc3\xa9\nE\n",
    )
    .unwrap();
    check(
        shell_command().arg(script).output().unwrap(),
        0,
        b"\xe9 \xc3\xa9\n\xff\xc3\xa9\n",
    );
}

#[test]
fn background_job_owns_file_substitutions_until_wait() {
    let dir = tempdir().unwrap();
    // Use the shell binary as a portable external reader. The parent opens
    // the gate only after the background launch and its expansion have returned.
    let code = r#"zeta -f -c 'repeat 10000; do [[ -e ready ]] && break; done
        print -r -- "$1" >name
        <"$1"' reader =(print bg) &
        : >ready
        wait $! || exit 1
        read -r saved <name && [[ -n $saved && ! -e $saved ]]"#;
    check(
        shell_command()
            .args(["-f", "-c", code])
            .env("PATH", std::path::Path::new(SHELL).parent().unwrap())
            .current_dir(dir.path())
            .output()
            .unwrap(),
        0,
        b"bg\n",
    );
}

#[test]
fn background_file_substitution_is_cleaned_after_the_launching_shell_exits() {
    let dir = tempdir().unwrap();
    let code = r#"zeta -f -c 'repeat 10000; do [[ -e ready ]] && break; done
        [[ -e ready ]] || { print -u2 "ready not seen: $(print -r -- *)"; exit 1 }
        print -r -- "$1" >name; <"$1"' reader =(print bg) &"#;
    let mut shell = shell_command()
        .args(["-f", "-c", code])
        .env("PATH", std::path::Path::new(SHELL).parent().unwrap())
        .current_dir(dir.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    assert!(shell.wait().unwrap().success());
    fs::write(dir.path().join("ready"), "").unwrap();
    check(shell.wait_with_output().unwrap(), 0, b"bg\n");
    let saved = fs::read_to_string(dir.path().join("name")).unwrap();
    assert!(!saved.trim_end().is_empty());
    assert!(!std::path::Path::new(saved.trim_end()).exists());
}

#[test]
fn embedded_native_job_retains_expanded_files_without_a_worker() {
    let dir = tempdir().unwrap();
    let path = |p: &std::path::Path| quote(&p.to_string_lossy().replace('\\', "/"));
    let code = format!(
        r#"cd {}; path=({})
        zeta -f -c 'repeat 10000; do [[ -e ready ]] && break; done
            print -r -- "$1" >name; <"$1" >content' reader =(print bg) &
        : >ready
        wait $!"#,
        path(dir.path()),
        path(std::path::Path::new(SHELL).parent().unwrap())
    );
    let script = zeta_parse::parse(code.as_str()).unwrap();
    let status = zeta_exec::execute(&script, code.as_str(), "zsh").unwrap();
    assert_eq!(status.last, 0);
    assert_eq!(fs::read(dir.path().join("content")).unwrap(), b"bg\n");
    let saved = fs::read_to_string(dir.path().join("name")).unwrap();
    assert!(!std::path::Path::new(saved.trim_end()).exists());
}

#[test]
fn unsupported_arguments_fail_before_truncating_output() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("keep"), b"original").unwrap();
    let out = shell_command()
        .current_dir(dir.path())
        .args(["-c", "echo ${x:?missing value} >keep; echo lost"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing value"));
    assert_eq!(fs::read(dir.path().join("keep")).unwrap(), b"original");
}

#[test]
fn external_stages_stream_to_eof_without_retaining_neighbour_handles() {
    let exe = quote(SHELL);
    let tmp = tempdir().unwrap();
    let text = "x".repeat(256 * 1024);
    fs::write(tmp.path().join("in"), &text).unwrap();
    let code = format!("{exe} -c '<in' | {exe} -c '<&0' | {exe} -c '<&0'");
    check(
        shell_command()
            .args(["-c", &code])
            .current_dir(tmp.path())
            .output()
            .unwrap(),
        0,
        text.as_bytes(),
    );
}

#[test]
fn lookup_returns_126_and_127() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("plain.txt"), b"plain text").unwrap();
    for (name, code) in [("./missing", 127), ("./plain.txt", 126)] {
        let out = shell_command()
            .args(["-c", name])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code));
        assert!(!out.stderr.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn pathext_uses_shell_cwd_and_native_executables() {
    let dir = tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(SHELL, bin.join("tool.custom")).unwrap();
    check(
        shell_command()
            .args(["-c", "cd bin; tool -c 'echo found'"])
            .current_dir(dir.path())
            .env("PATH", ".")
            .env("PATHEXT", ".CUSTOM;.EXE")
            .output()
            .unwrap(),
        0,
        b"found\n",
    );
}

#[cfg(unix)]
#[test]
fn signal_death_is_reported_in_shell_status() {
    #[cfg(target_os = "linux")]
    let (script, stdout) = (
        "trap '' INT
         sh -c 'kill -INT $$; echo survived; kill -TERM $$'; echo $?
         (sh -c 'kill -INT $$; echo survived'); echo st=$?
         print x$(sh -c 'kill -INT $$; echo survived')
         sh -c 'kill -INT $$; echo pipeline' | cat
         cat < <(sh -c 'kill -INT $$; echo procsubst')",
        &b"survived\n143\nst=130\nx\npipeline\nprocsubst\n"[..],
    );
    #[cfg(not(target_os = "linux"))]
    let (script, stdout) = ("sh -c 'kill -TERM $$'; echo $?", &b"143\n"[..]);
    check(
        shell_command().args(["-c", script]).output().unwrap(),
        0,
        stdout,
    );
}

#[cfg(windows)]
#[test]
fn batch_lookup_inherits_numbered_descriptors_and_shell_environment() {
    let dir = tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("helper.cmd"),
        b"@echo off\r\necho %T61VALUE% [%~1]>&5\r\nexit /b 33\r\n",
    )
    .unwrap();
    let out = shell_command()
        .args([
            "-c",
            "cd bin; for T61VALUE in first second; do helper 'two words' 5>>f; done; print $?; <f",
        ])
        .env("PATH", ".")
        .env("PATHEXT", ".CMD")
        .env("T61VALUE", "old")
        .current_dir(dir.path())
        .output()
        .unwrap();
    check(out, 0, b"33\nfirst [two words]\r\nsecond [two words]\r\n");
}

#[cfg(windows)]
#[test]
fn native_cmd_receives_ordinary_switches_and_exit_arguments() {
    check(
        shell_command()
            .args(["-c", "cmd /d /c exit 37"])
            .output()
            .unwrap(),
        37,
        b"",
    );
}

#[test]
fn exported_values_follow_the_dynamic_function_scope_into_a_nested_shell() {
    let dir = tempdir().unwrap();
    let code = r#"export T62CHILD=outer; f() { local -x T62CHILD='two words'; zeta -c 'print -r -- "$T62CHILD"; exit 41'; }; f; print $?; zeta -c 'print -r -- "$T62CHILD"'; unset T62CHILD; zeta -c 'print ${T62CHILD:-absent}'"#;
    let bin = std::path::Path::new(SHELL).parent().unwrap();
    check(
        shell_command()
            .args(["-c", code])
            .current_dir(dir.path())
            .env("PATH", bin)
            .output()
            .unwrap(),
        0,
        b"two words\n41\nouter\nabsent\n",
    );
}

#[cfg(windows)]
#[test]
fn batch_forwards_tricky_arguments_and_native_status() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("argv.zsh"),
        b"print -rl -- \"$@\"\nexit 38\n",
    )
    .unwrap();
    let paths =
        std::env::join_paths([dir.path(), std::path::Path::new(SHELL).parent().unwrap()]).unwrap();
    for ext in ["bat", "cmd"] {
        fs::write(
            dir.path().join(format!("args.{ext}")),
            b"@echo off\r\nzeta.exe argv.zsh %*\r\nexit /b %errorlevel%\r\n",
        )
        .unwrap();
        let code = format!(
            r#"args.{ext} 'two words' 'x"y' 'a&b' '%T62VALUE%' 'a^b' '' >out; print $?; <out"#
        );
        check(
            shell_command()
                .args(["-c", &code])
                .env("PATH", &paths)
                .env("T62VALUE", "expanded")
                .current_dir(dir.path())
                .output()
                .unwrap(),
            0,
            b"38\ntwo words\nx\"y\na&b\n%T62VALUE%\na^b\n\n",
        );
    }
}

#[cfg(windows)]
#[test]
fn powershell_pipes_redirects_and_returns_its_status() {
    let dir = tempdir().unwrap();
    let script = r#"print -n 'shell input' | powershell -NoProfile -Command '[Console]::Out.Write([Console]::In.ReadToEnd().ToUpperInvariant()); exit 37' >result; print $pipestatus; powershell -NoProfile -Command '[Console]::Out.Write([Console]::In.ReadToEnd()); exit 29' <result | { <&0; }; print " $pipestatus""#;
    check(
        shell_command()
            .args(["-c", script])
            .current_dir(dir.path())
            .output()
            .unwrap(),
        0,
        b"0 37\nSHELL INPUT 29 0\n",
    );
}

#[cfg(windows)]
#[test]
fn native_exit_codes_survive_pipelines_and_the_cli() {
    check(
        shell_command()
            .args([
                "-c",
                "cmd /d /c exit 513 | true; print $pipestatus; cmd /d /c exit 514",
            ])
            .output()
            .unwrap(),
        514,
        b"513 0\n",
    );
}
