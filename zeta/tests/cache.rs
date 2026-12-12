mod common;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::SystemTime,
};

struct Fixture {
    home: tempfile::TempDir,
    root: PathBuf,
    capture: fn(&mut Command) -> std::io::Result<Output>,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home
            .path()
            .join(if cfg!(windows) { "zeta/cache" } else { "zeta" });
        fs::write(home.path().join("src"), "print cached").unwrap();
        Self {
            home,
            root,
            capture: Command::output,
        }
    }

    fn run(&self, args: &[&str], disabled: bool) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zeta"));
        common::isolate(&mut command, self.home.path());
        // Command::output drains both pipes while waiting for a graceful exit.
        command
            .current_dir(self.home.path())
            .env("ZETA_NO_CACHE", if disabled { "1" } else { "0" })
            .args(args)
            .stdin(Stdio::null());
        let out = (self.capture)(&mut command).unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        out
    }

    fn source(&self, disabled: bool) {
        assert_eq!(
            self.run(&["-fc", "source ./src"], disabled).stdout,
            b"cached\n"
        );
    }

    fn entry(&self) -> PathBuf {
        let mut entries = self
            .root
            .read_dir()
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .flat_map(|e| e.path().read_dir().unwrap().flatten())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "ztc"));
        let entry = entries.next().unwrap();
        assert!(entries.next().is_none());
        entry
    }
}

#[test]
fn cache_fixture_uses_one_capture_for_both_pipes_and_status() {
    let mut f = Fixture::new();
    f.capture = |cmd| {
        assert_eq!(cmd.get_args().next().unwrap(), "--clear-cache");
        let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            vars[std::ffi::OsStr::new("HOME")],
            cmd.get_current_dir().map(Path::as_os_str)
        );
        Ok(Output {
            status: std::process::ExitStatus::default(),
            stdout: vec![b'x'; 256 * 1024],
            stderr: Vec::new(),
        })
    };
    assert_eq!(f.run(&["--clear-cache"], false).stdout.len(), 256 * 1024);
}

#[test]
fn busy_writer_skips_publication_until_lock_is_released() {
    let f = Fixture::new();
    f.source(true);
    f.source(false);
    let entry = f.entry();
    fs::remove_file(&entry).unwrap();
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(f.root.join(".compile-lock"))
        .unwrap();
    lock.try_lock().unwrap();
    f.source(false);
    assert!(!entry.exists());
    drop(lock);
    f.source(false);
    assert!(entry.is_file());
}

#[test]
fn replacement_while_another_process_holds_the_old_entry() {
    let f = Fixture::new();
    f.source(true);
    f.source(false);
    let entry = f.entry();
    let good = fs::read(&entry).unwrap();
    fs::write(&entry, b"interrupted").unwrap();
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(3); // FILE_SHARE_READ | FILE_SHARE_WRITE, deny deletion.
    }
    let mut held = options.open(&entry).unwrap();
    f.source(false);
    let mut old = Vec::new();
    held.read_to_end(&mut old).unwrap();
    assert_eq!(old, b"interrupted");
    #[cfg(windows)]
    assert_eq!(fs::read(&entry).unwrap(), old);
    #[cfg(unix)]
    assert_eq!(fs::read(&entry).unwrap(), good);
    drop(held);
    f.source(false);
    assert_eq!(fs::read(entry).unwrap(), good);
}

#[test]
fn pressure_and_clear_collect_temps_and_report_the_exported_root() {
    let f = Fixture::new();
    f.source(true);
    f.source(false);
    let entry = f.entry();
    let shard = entry.parent().unwrap();
    let stale = shard.join(".zeta-compile-123aBC");
    let recent = shard.join(".zeta-compile-456aBC");
    let unrelated = shard.join("keep");
    fs::File::create(&stale)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    fs::write(&recent, b"partial").unwrap();
    fs::write(&unrelated, b"keep").unwrap();
    // Simulate an interrupted counter update. The next publication reconciles it.
    fs::write(f.root.join(".compile-lock"), []).unwrap();
    fs::remove_file(&entry).unwrap();
    f.source(false);
    assert!(!stale.exists());
    assert!(recent.exists());
    let clear = f.run(&["--clear-cache"], false);
    assert_eq!(
        Path::new(std::str::from_utf8(&clear.stdout).unwrap().trim_end()),
        f.root
    );
    assert!(!recent.exists());
    assert!(!entry.exists());
    assert!(unrelated.is_file());
    f.source(false);
}
