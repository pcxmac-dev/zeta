use super::*;
use std::{
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawFd, FromRawFd},
    },
    sync::{
        Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

// Each enumeration owns a dirty flag, even when several PATH spellings or
// shell snapshots share an inode. Rearming one snapshot must not clean another.
struct Queue {
    file: File,
    flags: BTreeMap<i32, Vec<Weak<AtomicBool>>>,
}
struct Instance {
    pid: u32,
    queue: Mutex<Queue>,
}
impl Instance {
    fn get() -> Option<Arc<Self>> {
        static CURRENT: Mutex<Weak<Instance>> = Mutex::new(Weak::new());
        let mut current = CURRENT.lock().unwrap();
        let pid = std::process::id();
        if let Some(instance) = current.upgrade().filter(|instance| instance.pid == pid) {
            return Some(instance);
        }
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return None;
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let instance = Arc::new(Self {
            pid,
            queue: Mutex::new(Queue {
                file,
                flags: BTreeMap::new(),
            }),
        });
        *current = Arc::downgrade(&instance);
        Some(instance)
    }
}
impl Queue {
    fn dirty(flags: &[Weak<AtomicBool>]) {
        for flag in flags.iter().filter_map(Weak::upgrade) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn drain(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 8192];
        loop {
            let n = match self.file.read(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => other?,
            };
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut events = &buf[..n];
            while !events.is_empty() {
                let header = size_of::<libc::inotify_event>();
                if events.len() < header {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                // The kernel emits whole records. The byte buffer need not be aligned.
                let event = unsafe {
                    events
                        .as_ptr()
                        .cast::<libc::inotify_event>()
                        .read_unaligned()
                };
                events = events
                    .get(header + event.len as usize..)
                    .ok_or(io::ErrorKind::InvalidData)?;
                if event.mask & libc::IN_Q_OVERFLOW != 0 {
                    for flags in self.flags.values() {
                        Self::dirty(flags);
                    }
                } else if let Some(flags) = self.flags.get(&event.wd) {
                    Self::dirty(flags);
                    if event.mask & libc::IN_IGNORED != 0 {
                        self.flags.remove(&event.wd);
                    }
                }
            }
        }
    }
}

pub(crate) struct DirectoryWatch {
    instance: Arc<Instance>,
    wd: i32,
    dirty: Arc<AtomicBool>,
    path: PathBuf,
    identity: (u64, u64),
}
impl DirectoryWatch {
    #[cfg(test)]
    pub(super) fn new(path: &Path) -> Option<Arc<Self>> {
        Self::listing(path).map(|(watch, _)| watch)
    }

    pub(crate) fn listing(path: &Path) -> Option<(Arc<Self>, std::fs::ReadDir)> {
        let resolved = path.canonicalize().ok()?;
        if Self::windows_mount(&resolved) || Self::windows_mount(path) {
            return None;
        }
        let name = std::ffi::CString::new(resolved.as_os_str().as_bytes()).ok()?;
        let fd = unsafe {
            libc::open(
                name.as_ptr(),
                libc::O_DIRECTORY | libc::O_PATH | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return None;
        }
        let dir = unsafe { File::from_raw_fd(fd) };
        let mut fs = std::mem::MaybeUninit::uninit();
        if unsafe { libc::fstatfs(fd, fs.as_mut_ptr()) } != 0
            || !matches!(
                unsafe { fs.assume_init().f_type } as u64,
                0xef53 | 0x01021994 | 0x58465342 | 0x9123683e | 0x794c7630 | 0xf2f52010
            )
        {
            return None;
        }
        let meta = dir.metadata().ok()?;
        // Arm exactly the inode whose identity we sampled, even during a rename.
        let inode = std::ffi::CString::new(format!("/proc/self/fd/{fd}")).ok()?;
        let instance = Instance::get()?;
        let mut queue = instance.queue.lock().unwrap();
        queue.drain().ok()?;
        let mask = libc::IN_ONLYDIR
            | libc::IN_CREATE
            | libc::IN_MOVED_TO
            | libc::IN_ATTRIB
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF;
        // inotify returns the existing wd for aliases of the same inode.
        let wd = unsafe { libc::inotify_add_watch(queue.file.as_raw_fd(), inode.as_ptr(), mask) };
        if wd < 0 {
            return None;
        }
        let dirty = Arc::new(AtomicBool::new(false));
        queue
            .flags
            .entry(wd)
            .or_default()
            .push(Arc::downgrade(&dirty));
        drop(queue);
        let watch = Arc::new(Self {
            instance,
            wd,
            dirty,
            path: path.into(),
            identity: (meta.dev(), meta.ino()),
        });
        let listing = std::fs::read_dir(Path::new(OsStr::from_bytes(inode.as_bytes()))).ok()?;
        Some((watch, listing))
    }
    pub(super) fn windows_mount(path: &Path) -> bool {
        path.strip_prefix("/mnt")
            .ok()
            .and_then(|tail| tail.components().next())
            .is_some_and(|drive| {
                let name = drive.as_os_str().as_encoded_bytes();
                name.len() == 1 && name[0].is_ascii_alphabetic()
            })
    }
    pub(crate) fn changed(&self) -> bool {
        self.instance.pid != std::process::id()
            || self.dirty.load(Ordering::Relaxed)
            || self.instance.queue.lock().unwrap().drain().is_err()
            || self.dirty.load(Ordering::Relaxed)
            || self
                .path
                .metadata()
                .map_or(true, |m| (m.dev(), m.ino()) != self.identity)
    }
}
impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        if self.instance.pid != std::process::id() {
            return;
        }
        let mut queue = self.instance.queue.lock().unwrap();
        if let Some(flags) = queue.flags.get_mut(&self.wd) {
            flags.retain(|flag| flag.as_ptr() != Arc::as_ptr(&self.dirty));
            if flags.is_empty() {
                queue.flags.remove(&self.wd);
                unsafe {
                    libc::inotify_rm_watch(queue.file.as_raw_fd(), self.wd);
                }
            }
        }
    }
}

#[test]
fn aliases_share_a_descriptor_and_events_are_routed_to_the_right_snapshot() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let parent = tmp.path().join("parent");
    let bin = parent.join("bin");
    let other = tmp.path().join("other");
    let alias = tmp.path().join("alias");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir(&other).unwrap();
    symlink(&bin, &alias).unwrap();
    let one = DirectoryWatch::new(&bin).unwrap();
    let two = DirectoryWatch::new(&alias).unwrap();
    let three = DirectoryWatch::new(&other).unwrap();
    assert!(Arc::ptr_eq(&one.instance, &three.instance));
    assert_eq!(one.wd, two.wd);
    assert_ne!(one.wd, three.wd);
    std::fs::write(bin.join("tool"), []).unwrap();
    assert!(!three.changed());
    assert!(one.changed() && two.changed());
    let rearmed = DirectoryWatch::new(&alias).unwrap();
    assert!(!rearmed.changed());
    assert!(one.changed());
    std::fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(rearmed.changed());
    let original = DirectoryWatch::new(&bin).unwrap();
    std::fs::rename(&parent, tmp.path().join("old")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    assert!(original.changed());
    let replacement = DirectoryWatch::new(&bin).unwrap();
    std::fs::rename(&bin, parent.join("aside")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    assert!(replacement.changed());
}
