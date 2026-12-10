use super::*;
use crate::{new_runtime, tests::eval_in};
use std::{
    ffi::OsStr,
    time::{Duration, UNIX_EPOCH},
};

fn run(home: &Path, prelude: &str, code: &str) -> (crate::Status, String, String) {
    let mut runtime = new_runtime("zsh", home.into(), &[]);
    for key in ["HOME", "ZDOTDIR", "XDG_CACHE_HOME", "LOCALAPPDATA"] {
        runtime.environment.set(key, home.as_os_str());
    }
    runtime.environment.set("ZETA_NO_CACHE", OsStr::new("0"));
    eval_in(&format!("{prelude}\n{code}"), runtime)
}

#[test]
fn file_and_autoload_semantics_across_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::write(home.join("library"), "\nwrap() {\n emulate -L zsh\n print -r -- ARG $LINENO $funcfiletrace[1] $functions_source[wrap]\n}\nreturn 17\nprint unreachable\n").unwrap();
    fs::write(
        home.join("hello"),
        "print -r -- ARG $LINENO $funcfiletrace[1]",
    )
    .unwrap();
    fs::write(home.join("reload"), "print autoload-X").unwrap();
    fs::write(home.join("bad"), "\n\nif then").unwrap();
    fs::write(
        home.join("failure"),
        "broken() {\n print ${not_set:?cache-test-error}\n}\nbroken",
    )
    .unwrap();
    for (code, expected) in [
        (
            "alias -g ARG=expanded; source ./library; print status=$?; functions -c wrap saved; wrap() { print new; }; saved; wrap",
            "status=17\nexpanded",
        ),
        ("alias -g ARG=second; . ./library; wrap", "second"),
        (
            "fpath=(.); alias -g ARG=expanded; autoload -Uz hello; autoload +X hello; hello",
            "ARG",
        ),
        ("fpath=(.); reload() { autoload -X; }; reload", "autoload-X"),
        ("emulate sh; source ./library; wrap", "ARG"),
        (
            "print old > edited; print 'print first' > edited; source ./edited; print 'print other' > edited; . ./edited",
            "first\nother",
        ),
        ("source ./bad; print error=$?", "error=1"),
        ("source ./failure", "broken:1: not_set: cache-test-error"),
        ("source ./library; wrap; source ./bad", "ARG"),
    ] {
        let baseline = run(home, "unsetopt ZETA_COMPILE_CACHE", code);
        assert!(
            baseline.1.contains(expected) || baseline.2.contains(expected),
            "{code}: {baseline:?}"
        );
        let root = root(|_| Some(home.into())).unwrap();
        if root.exists() {
            prune(&root, 0).unwrap();
        }
        HITS.set(0);
        assert_eq!(
            run(home, "setopt ZETA_COMPILE_CACHE", code),
            baseline,
            "{code} cold"
        );
        assert_eq!(HITS.get(), 0, "{code}");
        assert_eq!(
            run(home, "setopt ZETA_COMPILE_CACHE", code),
            baseline,
            "{code} warm"
        );
        if !code.starts_with("source ./bad") {
            assert!(HITS.get() > 0, "{code} missed");
        }
        HITS.set(0);
        assert_eq!(
            run(home, "ZETA_NO_CACHE=1", code),
            baseline,
            "{code} disabled"
        );
        assert_eq!(HITS.get(), 0);
    }
}
fn fixture(root: &Path, value: u8) -> Entry {
    let key = blake3::hash(&[value]);
    let hex = key.to_hex();
    Entry {
        root: root.into(),
        path: root.join(&hex[..2]).join(format!("{}.ztc", &hex[2..])),
        key,
    }
}

#[test]
fn parse_state_and_raw_source_select_distinct_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fs::write(home.join("src"), "print ARG\n").unwrap();
    for (setup, expected_hits, expected) in [
        ("alias -g ARG=one", 0, "one"),
        ("alias -g ARG=one", 1, "one"),
        ("alias -g ARG=two", 0, "two"),
        ("alias -g ARG=two; setopt KSH_ARRAYS", 0, "two"),
        ("alias -g ARG=two; setopt SH_GLOB", 0, "two"),
        ("alias -g ARG=two; setopt RC_QUOTES", 0, "two"),
        ("emulate ksh; alias -g ARG=two", 0, "two"),
    ] {
        HITS.set(0);
        let (status, out, err) = run(home, setup, "source ./src");
        assert_eq!((status.last, out.trim(), err.as_str()), (0, expected, ""));
        assert_eq!(HITS.get(), expected_hits, "{setup}");
    }
    fs::write(home.join("src"), "print ARG\r\n").unwrap();
    HITS.set(0);
    run(home, "alias -g ARG=one", "source ./src");
    assert_eq!(HITS.get(), 0);
}

#[test]
fn startup_files_use_the_cache_before_commands_run() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(".zshenv"), "alias -g ARG=env").unwrap();
    fs::write(
        tmp.path().join(".zshrc"),
        "seen=before; f() { print ARG; }; seen=after",
    )
    .unwrap();
    for (disable, expected_hits) in [(true, 0), (false, 0), (false, 2)] {
        let mut session =
            crate::Interactive::with_io(tmp.path().into(), crate::Descriptors::new(), false)
                .unwrap();
        for key in ["HOME", "ZDOTDIR", "XDG_CACHE_HOME", "LOCALAPPDATA"] {
            session.shell.environment.set(key, tmp.path().as_os_str());
        }
        session
            .shell
            .environment
            .set("ZETA_NO_CACHE", if disable { "1" } else { "0" }.as_ref());
        HITS.set(0);
        session.shell.startup(&mut session.fds).unwrap();
        assert_eq!(HITS.get(), expected_hits);
        let (status, out, err) = eval_in("print $seen; f", (*session.shell.state).clone());
        assert_eq!(
            (status.last, out.as_str(), err.as_str()),
            (0, "after\nenv\n", "")
        );
    }
}

#[cfg(windows)]
#[test]
fn writable_windows_shard_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let e = fixture(&tmp.path().join("cache"), 1);
    e.store(b"ok").unwrap();
    let shard = e.path.parent().unwrap();
    fs::remove_file(&e.path).unwrap();
    fs::remove_dir(shard).unwrap();
    platform::fixture_directory(shard, "FW");
    assert!(e.load().is_none());
    assert!(e.store(b"unsafe").is_err());
    assert!(!e.path.exists());
}
#[test]
fn truncated_foreign_corrupt_and_concurrent_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let e = fixture(&tmp.path().join("cache"), 1);
    e.store(b"tree").unwrap();
    let original = fs::read(&e.path).unwrap();
    for index in [0, 8, 9, 41, HEADER] {
        let mut invalid = original.clone();
        invalid[index] ^= 1;
        fs::write(&e.path, invalid).unwrap();
        assert!(e.load().is_none());
    }
    fs::write(&e.path, &original[..HEADER - 1]).unwrap();
    assert!(e.load().is_none());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                e.store(b"complete").unwrap();
                assert_eq!(e.load().unwrap().1, b"complete");
            });
        }
    });
}
#[test]
fn pruning_uses_hit_order_and_preserves_unrelated_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("cache");
    let (first, second) = (fixture(&root, 1), fixture(&root, 2));
    for (epoch, e) in [(1, &first), (2, &second)] {
        e.store(b"x").unwrap();
        fs::File::options()
            .write(true)
            .open(&e.path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(epoch))
            .unwrap();
    }
    fs::write(root.join("unrelated"), b"keep").unwrap();
    hit(first.load().unwrap().0);
    prune(&root, (HEADER + 1) as u64).unwrap();
    assert!(first.path.exists());
    assert!(!second.path.exists());
    prune(&root, 0).unwrap();
    assert!(!first.path.exists());
    assert_eq!(fs::read(root.join("unrelated")).unwrap(), b"keep");
}
#[cfg(unix)]
#[test]
fn insecure_modes_and_symlinks_are_misses() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let e = fixture(&tmp.path().join("cache"), 1);
    e.store(b"x").unwrap();
    assert_eq!(
        fs::metadata(&e.root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::set_permissions(&e.path, fs::Permissions::from_mode(0o662)).unwrap();
    assert!(e.load().is_none());
    e.store(b"safe").unwrap();
    assert_eq!(e.load().unwrap().1, b"safe");
    let target = tmp.path().join("outside");
    fs::rename(&e.path, &target).unwrap();
    symlink(&target, &e.path).unwrap();
    assert!(e.load().is_none());
    e.store(b"new").unwrap();
    assert!(fs::read(&target).unwrap().ends_with(b"safe"));
}
