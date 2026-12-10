use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant, SystemTime},
};

struct Fixture {
    home: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home
            .path()
            .join(if cfg!(windows) { "zeta/cache" } else { "zeta" });
        fs::write(home.path().join("src"), "print cached").unwrap();
        Self { home, root }
    }

    fn run(&self, args: &[&str], disabled: bool) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zeta"));
        for var in ["HOME", "ZDOTDIR", "LOCALAPPDATA", "XDG_CACHE_HOME"] {
            command.env(var, self.home.path());
        }
        let mut child = command
            .current_dir(self.home.path())
            .env("ZETA_NO_CACHE", if disabled { "1" } else { "0" })
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("shell did not exit while another process held the file");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = child.wait_with_output().unwrap();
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
