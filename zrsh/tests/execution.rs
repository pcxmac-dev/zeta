use std::{
    fs,
    process::{Command, Output},
};
use tempfile::tempdir;
const SHELL: &str = env!("CARGO_BIN_EXE_zrsh");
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
    assert_eq!(out.stdout, stdout);
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
}

#[test]
fn script_parse_only_and_execution_use_the_same_source() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("script with spaces");
    fs::write(&path, b"print ran >marker\nexit 7\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(SHELL)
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
fn native_children_preserve_argv_and_descriptor_numbers() {
    let tmp = tempdir().unwrap();
    let exe = quote(SHELL);
    let child = r#"print -rl -- 'two words' '' 'x"y' 'trail\' '$*' >&7"#;
    let code = format!(
        "{exe} -c {} 7>log && <log; {exe} -c 'exit 39'; print $?",
        quote(child)
    );
    check(
        Command::new(SHELL)
            .args(["-c", &code])
            .current_dir(tmp.path())
            .output()
            .unwrap(),
        0,
        b"two words\n\nx\"y\ntrail\\\n$*\n39\n",
    );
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
        Command::new(SHELL).arg(script).output().unwrap(),
        0,
        b"\xe9 \xc3\xa9\n\xff\xc3\xa9\n",
    );
}

#[test]
fn external_stages_stream_to_eof_without_retaining_neighbour_handles() {
    let exe = quote(SHELL);
    let tmp = tempdir().unwrap();
    let text = "x".repeat(256 * 1024);
    fs::write(tmp.path().join("in"), &text).unwrap();
    let code = format!("{exe} -c '<in' | {exe} -c '<&0' | {exe} -c '<&0'");
    check(
        Command::new(SHELL)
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
        let out = Command::new(SHELL)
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
        Command::new(SHELL)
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
    check(
        Command::new(SHELL)
            .args(["-c", "sh -c 'kill -TERM $$'; echo $?"])
            .output()
            .unwrap(),
        0,
        b"143\n",
    );
}
