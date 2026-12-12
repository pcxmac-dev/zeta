//! Shared process boundary for the explicit comparison and plugin harnesses.
use std::{
    env,
    io::{self, Read, Write},
    path::Path,
    process::{Command, ExitStatus, Output, Stdio},
    thread,
};

pub(super) fn isolate(command: &mut Command, home: &Path) {
    command.current_dir(home).env_clear();
    // Shell tests use external utilities. Forward their search path and the
    // platform runtime variables, never shell settings or trace destinations.
    for name in [
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "TMP",
        "TEMP",
        "TMPDIR",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in [
        "HOME",
        "ZDOTDIR",
        "XDG_CACHE_HOME",
        "LOCALAPPDATA",
        "USERPROFILE",
        "APPDATA",
    ] {
        command.env(name, home);
    }
}

pub(super) fn summary(status: impl std::fmt::Display, stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "{status}, stdout {} bytes, stderr {} bytes",
        stdout.len(),
        stderr.len()
    )
}

pub(super) fn read_output(mut reader: impl Read) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    reader.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        // Do not strand the child in write(2) or compare a truncated transcript.
        io::copy(&mut reader, &mut io::sink())?;
        return Err(io::Error::other("harness output exceeded 8 MiB per stream"));
    }
    Ok(bytes)
}

fn collect(
    stdout: impl Read + Send,
    stderr: impl Read + Send,
    input: Option<(impl Write, &[u8])>,
    wait: impl FnOnce() -> io::Result<ExitStatus>,
) -> io::Result<Output> {
    thread::scope(|scope| {
        let out = scope.spawn(move || read_output(stdout));
        let err = scope.spawn(move || read_output(stderr));
        let write = input.map_or(Ok(()), |(mut writer, bytes)| writer.write_all(bytes));
        // The stdin handle has closed. Reap even after a write or read error.
        let status = wait()?;
        if let Err(e) = write
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(e);
        }
        Ok(Output {
            status,
            stdout: out.join().unwrap()?,
            stderr: err.join().unwrap()?,
        })
    })
}

/// With no input buffer the caller supplies null stdin or a fixture file.
pub(super) fn capture(command: &mut Command, input: Option<&[u8]>) -> io::Result<Output> {
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    collect(
        child.stdout.take().unwrap(),
        child.stderr.take().unwrap(),
        child.stdin.take().zip(input),
        || child.wait(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_and_oracle_commands_discard_inherited_settings_and_output() {
        let mut cmd = Command::new("fixture");
        cmd.env("HISTFILE", "sentinel")
            .env("ZETA_TRACE_KEYS", "sentinel")
            .env("FPATH", "sentinel")
            .env("HOME", "sentinel");
        let scratch = tempfile::tempdir().unwrap();
        isolate(&mut cmd, scratch.path());
        assert_eq!(cmd.get_current_dir(), Some(scratch.path()));
        assert!(cmd.get_envs().all(|(_, v)| v != Some("sentinel".as_ref())));
        assert_eq!(
            summary(1, b"sentinel", b"sentinel"),
            "1, stdout 8 bytes, stderr 8 bytes"
        );
    }

    #[test]
    fn oversized_streams_are_drained_before_failure() {
        let mut stream = io::repeat(0).take(9 * 1024 * 1024);
        let error = read_output(&mut stream).expect_err("oversize output accepted");
        assert_eq!(stream.limit(), 0);
        assert_eq!(
            error.to_string(),
            "harness output exceeded 8 MiB per stream"
        );
    }

    #[test]
    fn failed_input_still_closes_and_waits() {
        struct Failed<'a>(&'a std::cell::Cell<bool>);
        impl Write for Failed<'_> {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WriteZero.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl Drop for Failed<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let closed = std::cell::Cell::new(false);
        let mut waited = false;
        let result = collect(
            io::empty(),
            io::empty(),
            Some((Failed(&closed), b"input")),
            || {
                assert!(closed.get());
                waited = true;
                Ok(ExitStatus::default())
            },
        );
        assert!(waited);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WriteZero);
    }
}
