//! Native process boundary. Files, pipes and descriptor duplicates share their
//! kernel offsets. The interpreter never changes the host's cwd or descriptors.
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
#[allow(unsafe_code)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
use windows as os;

pub(crate) use os::{Child, pipe};
pub(crate) type Descriptors = BTreeMap<i32, Option<Arc<File>>>;

pub(crate) fn inherited() -> io::Result<Descriptors> {
    os::inherited()
}

pub(crate) fn file(fds: &Descriptors, fd: i32) -> io::Result<&File> {
    fds.get(&fd)
        .and_then(Option::as_deref)
        .ok_or_else(|| io::Error::other(format!("bad file descriptor: {fd}")))
}

pub(crate) fn spawn(
    name: &OsStr,
    args: &[&OsStr],
    cwd: &Path,
    fds: &Descriptors,
) -> io::Result<Child> {
    if name.is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let path = Path::new(name);
    let dirs = if path.components().count() > 1
        || name.as_encoded_bytes().contains(&b'/')
        || cfg!(windows) && name.as_encoded_bytes().contains(&b'\\')
    {
        vec![cwd.to_owned()]
    } else {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|dir| cwd.join(dir))
            .collect()
    };
    let mut denied = None;
    for dir in dirs {
        for candidate in os::candidates(dir.join(path)) {
            match candidate.metadata() {
                Ok(meta) if !meta.is_file() => {
                    denied = Some(io::ErrorKind::PermissionDenied.into());
                    continue;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        || e.kind() == io::ErrorKind::NotADirectory =>
                {
                    continue;
                }
                Err(e) => {
                    denied = Some(e);
                    continue;
                }
                Ok(_) => {}
            }
            match os::spawn(&candidate, name, args, cwd, fds) {
                Ok(child) => return Ok(child),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => denied = Some(e),
                Err(e) => return Err(e),
            }
        }
    }
    Err(denied.unwrap_or_else(|| io::ErrorKind::NotFound.into()))
}
