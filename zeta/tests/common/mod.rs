use std::{path::Path, process::Command};

pub fn isolate(command: &mut Command, home: &Path) {
    // Keep the platform runtime and tools needed by the CLI integration cases.
    command.env_clear();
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
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in [
        "HOME",
        "ZDOTDIR",
        "LOCALAPPDATA",
        "XDG_CACHE_HOME",
        "USERPROFILE",
        "APPDATA",
    ] {
        command.env(name, home);
    }
}
