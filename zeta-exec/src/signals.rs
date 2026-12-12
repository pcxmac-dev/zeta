// Trap dispatch follows Src/signals.c. Copyright (c) 1992-1997 Paul Falstad.
// See LICENSE.md. Windows uses the Linux signal vocabulary at the shell boundary.
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicU32, Ordering},
};
static PENDING: AtomicU32 = AtomicU32::new(0);
#[cfg(unix)]
pub(crate) fn clear_pending() {
    PENDING.store(0, Ordering::Relaxed);
}
pub(crate) fn pending() -> bool {
    PENDING.load(Ordering::Relaxed) != 0
}

pub(crate) fn queue(sig: i32) {
    if (1..32).contains(&sig) {
        PENDING.fetch_or(1 << sig, Ordering::Relaxed);
    }
}
pub(super) type Host = Arc<Mutex<platform::SignalHandlers>>;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Traps(Arc<BTreeMap<String, Vec<u8>>>);

impl Traps {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn contains_key(&self, sig: &str) -> bool {
        !self.0.is_empty() && self.0.contains_key(sig)
    }
    pub(super) fn get(&self, sig: &str) -> Option<&Vec<u8>> {
        if self.0.is_empty() {
            return None;
        }
        self.0.get(sig)
    }
    pub(super) fn iter(&self) -> std::collections::btree_map::Iter<'_, String, Vec<u8>> {
        self.0.iter()
    }
    pub(super) fn insert(&mut self, sig: String, body: Vec<u8>) -> Option<Vec<u8>> {
        Arc::make_mut(&mut self.0).insert(sig, body)
    }
    pub(super) fn remove(&mut self, sig: &str) -> Option<Vec<u8>> {
        if self.0.is_empty() || !self.0.contains_key(sig) {
            return None;
        }
        Arc::make_mut(&mut self.0).remove(sig)
    }
    pub(super) fn retain_by(&mut self, mut keep: impl FnMut(&str, &[u8]) -> bool) {
        if self.0.is_empty() || self.0.iter().all(|(sig, body)| keep(sig, body)) {
            return;
        }
        Arc::make_mut(&mut self.0).retain(|sig, body| keep(sig, body));
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
    #[cfg(test)]
    pub(super) fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn trap_fn_name<'a>(sig: &str, buf: &'a mut [u8; 16]) -> Option<&'a [u8]> {
    let bytes = sig.as_bytes();
    let len = 4 + bytes.len();
    if len > buf.len() {
        return None;
    }
    buf[..4].copy_from_slice(b"TRAP");
    buf[4..len].copy_from_slice(bytes);
    Some(&buf[..len])
}
pub(super) const NAMES: &[&str] = &[
    "EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV",
    "USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU",
    "URG", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "PWR", "SYS",
];
pub(super) fn listed_signals() -> impl Iterator<Item = (i32, String)> {
    let standard = NAMES
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, name)| (i as i32, (*name).into()));
    #[cfg(target_os = "linux")]
    {
        let min = libc::SIGRTMIN();
        let max = libc::SIGRTMAX();
        standard.chain((min..=max).map(move |sig| {
            let name = if sig == min {
                "RTMIN".into()
            } else if sig == max {
                "RTMAX".into()
            } else if sig - min <= max - sig {
                format!("RTMIN+{}", sig - min)
            } else {
                format!("RTMAX-{}", max - sig)
            };
            (sig, name)
        }))
    }
    #[cfg(not(target_os = "linux"))]
    standard
}
pub(super) fn number(s: &str) -> Result<i32> {
    let upper = s.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    let name = match name {
        "IOT" => "ABRT",
        "CLD" => "CHLD",
        "POLL" => "IO",
        s => s,
    };
    name.parse::<usize>()
        .ok()
        .filter(|&v| v < NAMES.len())
        .or_else(|| NAMES.iter().position(|&v| v == name))
        .map(|v| v as i32)
        .ok_or_else(|| Fault::error(format!("unknown signal: {s}")))
}
fn canonical(s: &[u8]) -> Result<&'static str> {
    let s = String::from_utf8_lossy(s);
    match s.as_ref() {
        "DEBUG" => Ok("DEBUG"),
        "ZERR" | "ERR" => Ok("ZERR"),
        _ => Ok(NAMES[number(&s)? as usize]),
    }
}
impl Shell<'_> {
    pub(super) fn child_environment(&self) -> platform::Environment {
        #[cfg(unix)]
        {
            let mut env = self.environment.clone();
            env.ignore_interrupt = self.traps.get("INT").is_some_and(Vec::is_empty);
            env.ignore_quit = self.traps.get("QUIT").is_some_and(Vec::is_empty);
            for (&sig, ignore) in &mut env.substitution_dispositions {
                *ignore = self
                    .traps
                    .get(NAMES[sig as usize])
                    .is_some_and(Vec::is_empty);
            }
            env
        }
        #[cfg(not(unix))]
        self.environment.clone()
    }
    pub(super) fn initialize_signals(&self) -> io::Result<()> {
        for sig in [
            "QUIT", "INT", "TERM", "TSTP", "TTIN", "TTOU", "CHLD", "WINCH",
        ] {
            self.sync_trap(sig)
                .map_err(|e| io::Error::other(e.message))?;
        }
        Ok(())
    }
    fn has_trap_function(&self, sig: &str) -> bool {
        if !self.functions.has_traps() {
            return false;
        }
        let mut buf = [0u8; 16];
        if let Some(name) = trap_fn_name(sig, &mut buf) {
            self.functions.contains_key(name)
        } else {
            self.functions.contains_key(format!("TRAP{sig}").as_bytes())
        }
    }
    pub(super) fn sync_trap(&self, sig: &str) -> Result<()> {
        if let Some(host) = &self.host
            && let Some(n) = NAMES.iter().position(|&s| s == sig)
            && n != 0
        {
            let interactive = self.options.contains_id(opt!("interactive"));
            let installed = self.traps.contains_key(sig) || self.has_trap_function(sig);
            let mut host = host.lock().unwrap();
            #[cfg(unix)]
            if self
                .environment
                .substitution_dispositions
                .contains_key(&(n as i32))
            {
                if !installed {
                    return Ok(host.reset(n as i32)?);
                }
                if self.traps.get(sig).is_some_and(Vec::is_empty) {
                    return Ok(host.ignore(n as i32)?);
                }
            }
            if matches!(sig, "INT" | "QUIT") && self.traps.get(sig).is_some_and(Vec::is_empty) {
                host.ignore(n as i32)?;
            } else if installed {
                host.watch(n as i32)?;
            } else if sig == "QUIT"
                || interactive && sig == "TERM"
                || self.options.contains_id(opt!("monitor"))
                    && matches!(sig, "TSTP" | "TTIN" | "TTOU")
            {
                host.ignore(n as i32)?;
            } else if interactive && matches!(sig, "INT" | "CHLD" | "WINCH") {
                host.watch(n as i32)?;
            } else {
                host.unwatch(n as i32);
            }
        }
        Ok(())
    }
    pub(super) fn install_trap(&mut self, name: &str, ignored: bool) -> Result<()> {
        if matches!(name, "KILL" | "STOP") {
            return Err(Fault::error(format!("cannot trap SIG{name}")));
        }
        if self.options.contains_id(opt!("monitor")) && matches!(name, "TSTP" | "TTIN" | "TTOU") {
            return Err(Fault::error(format!(
                "can't trap SIG{name} in interactive shells"
            )));
        }
        if let Some(host) = &self.host
            && let Some(sig) = NAMES.iter().position(|&s| s == name)
            && sig != 0
        {
            let mut host = host.lock().unwrap();
            #[cfg(unix)]
            if ignored
                && self
                    .environment
                    .substitution_dispositions
                    .contains_key(&(sig as i32))
            {
                return Ok(host.ignore(sig as i32)?);
            }
            if matches!(name, "INT" | "QUIT") && ignored {
                host.ignore(sig as i32)?;
            } else {
                host.watch(sig as i32)?;
            }
        }
        Ok(())
    }
    pub(super) fn trap_builtin(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let args = args.strip_prefix(&[b"--".to_vec()]).unwrap_or(args);
        let Some((action, rest)) = args.split_first() else {
            if !self.has_any_traps() {
                return Ok(0);
            }
            for &sig in NAMES.iter().chain(["ZERR", "DEBUG"].iter()) {
                if let Some(body) = self.traps.get(sig) {
                    let quoted = if !body.is_empty()
                        && body
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(b))
                    {
                        String::from_utf8_lossy(body).into_owned()
                    } else {
                        format!("'{}'", String::from_utf8_lossy(body).replace('\'', "'\\''"))
                    };
                    writeln!(platform::file(fds, 1)?, "trap -- {quoted} {sig}")?;
                } else if self.functions.has_traps() {
                    let mut buf = [0u8; 16];
                    let owned;
                    let name = match trap_fn_name(sig, &mut buf) {
                        Some(name) => name,
                        None => {
                            owned = format!("TRAP{sig}").into_bytes();
                            &owned
                        }
                    };
                    if let Some(f) = self.functions.get(name) {
                        let mut out = platform::file(fds, 1)?;
                        f.print_definition(name, "\t", &mut out)?;
                        writeln!(out)?;
                    }
                }
            }
            return Ok(0);
        };
        let reset = action == b"-" || action.iter().all(u8::is_ascii_digit) && !action.is_empty();
        let selected = if reset && action != b"-" { args } else { rest };
        let names = if selected.is_empty() && reset {
            NAMES.iter().copied().chain(["ZERR", "DEBUG"]).collect()
        } else {
            selected
                .iter()
                .map(|v| canonical(v))
                .collect::<Result<Vec<_>>>()?
        };
        if names.is_empty() {
            return Err(Fault::error("signal required"));
        }
        for sig in names {
            if !reset {
                self.install_trap(sig, action.is_empty())?;
            }
            if self.functions.has_traps() {
                let mut buf = [0u8; 16];
                if let Some(name) = trap_fn_name(sig, &mut buf) {
                    self.functions.remove(name);
                } else {
                    self.functions.remove(format!("TRAP{sig}").as_bytes());
                }
            }
            if reset {
                self.traps.remove(sig);
                self.sync_trap(sig)?;
            } else {
                self.traps.insert(sig.into(), action.clone());
            }
        }
        Ok(0)
    }
    pub(super) fn dispatch_trap(&mut self, sig: &str, fds: &Descriptors) -> bool {
        if self.in_trap || self.replaced || !self.has_any_traps() {
            return false;
        }
        let body = self.traps.get(sig).cloned();
        let mut fn_buf = [0u8; 16];
        let func_name = if body.is_none() {
            if !self.functions.has_traps() {
                return false;
            }
            let name = trap_fn_name(sig, &mut fn_buf);
            let exists = name.map_or_else(
                || self.functions.contains_key(format!("TRAP{sig}").as_bytes()),
                |name| self.functions.contains_key(name),
            );
            if !exists {
                return false;
            }
            name
        } else {
            None
        };
        let status = self.last;
        let pipeline = self.pipeline.clone();
        let jump = self.jump.take();
        self.in_trap = true;
        self.eval_context.push("trap".into());
        let result = if let Some(body) = body {
            self.evaluate(&body, self.name, fds)
        } else {
            let n = NAMES
                .iter()
                .position(|&s| s == sig)
                .unwrap_or(if sig == "ZERR" { 32 } else { 33 });
            let owned;
            let func = match func_name {
                Some(name) => name,
                None => {
                    owned = format!("TRAP{sig}").into_bytes();
                    &owned
                }
            };
            let r = self.call_function(func, &[n.to_string().into_bytes()], fds);
            if matches!(r, Ok(n) if n != 0) && sig != "EXIT" && self.jump.is_none() {
                self.jump = Some(Jump::Return);
            }
            r
        };
        self.eval_context.pop();
        self.in_trap = false;
        let code = result.unwrap_or_else(|e| self.report(e, fds, None));
        if matches!(self.jump, None | Some(Jump::Funcnest))
            || sig == "ZERR" && self.jump.is_some_and(Jump::is_expansion_error)
        {
            // A failed EXIT handler supplies the status on normal completion.
            // An exit already in progress keeps its chosen status.
            let explicit_exit = matches!(jump, Some(Jump::Exit | Jump::DeferredExit(_)))
                && self.explicit_exit_status.is_some();
            self.last = if sig == "EXIT"
                && self.jump == Some(Jump::Funcnest)
                && !explicit_exit
                && self.emulation != "sh"
            {
                1
            } else {
                status
            };
            self.pipeline = pipeline;
            self.jump = jump;
        } else {
            self.last = code;
        }
        true
    }
    #[cfg(windows)]
    pub(super) fn child_trap(&mut self, fds: &Descriptors) {
        if !self.in_trap && self.jobs.count() != 0 && self.jobs.completed_children() {
            self.dispatch_trap("CHLD", fds);
        }
    }
    pub(super) fn pending_signals(&mut self, fds: &Descriptors) -> Option<i32> {
        if self.host.is_none() || self.in_trap {
            return None;
        }
        #[cfg(windows)]
        self.child_trap(fds);
        if PENDING.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let bits = PENDING.swap(0, Ordering::Relaxed);
        if bits == 0 {
            return None;
        }
        let mut caught = None;
        for (n, &sig) in NAMES.iter().enumerate().skip(1) {
            if bits & (1 << n) == 0 {
                continue;
            }
            if self.traps.get(sig).is_some_and(Vec::is_empty) {
                continue;
            }
            if self.dispatch_trap(sig, fds) {
                caught = Some(n as i32);
            } else if !matches!(sig, "CHLD" | "WINCH" | "CONT" | "URG" | "QUIT")
                && !(self.options.contains_id(opt!("interactive"))
                    && matches!(sig, "TERM" | "TSTP" | "TTIN" | "TTOU"))
            {
                self.last = 128 + n as i32;
                self.jump = Some(
                    if sig == "INT" && self.options.contains_id(opt!("interactive")) {
                        Jump::Return
                    } else {
                        Jump::Exit
                    },
                );
            }
        }
        caught
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traps_mutations_preserve_sharing_when_noop() {
        let mut traps = Traps::default();
        let empty_shared = traps.clone();
        assert_eq!(traps.remove("EXIT"), None);
        assert!(traps.ptr_eq(&empty_shared));
        traps.retain_by(|_, _| false);
        assert!(traps.ptr_eq(&empty_shared));

        traps.insert("INT".into(), b"echo int".to_vec());
        let shared = traps.clone();
        assert_eq!(traps.remove("EXIT"), None);
        assert!(traps.ptr_eq(&shared));
        traps.retain_by(|sig, _| sig == "INT");
        assert!(traps.ptr_eq(&shared));

        assert_eq!(traps.remove("INT"), Some(b"echo int".to_vec()));
        assert!(!traps.ptr_eq(&shared));
        assert!(traps.is_empty());
    }

    #[test]
    fn trap_flag_and_counter_track_all_mutations_and_preserve_firing_order() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;

        assert!(!sh.has_any_traps());
        assert_eq!(sh.functions.trap_count(), 0);

        sh.evaluate(b"trap 'log+=int:' INT", "test", &fds).unwrap();
        assert!(sh.has_any_traps());
        assert_eq!(sh.functions.trap_count(), 0);

        sh.evaluate(b"trap - INT", "test", &fds).unwrap();
        assert!(!sh.has_any_traps());

        sh.evaluate(
            b"log=''; TRAPDEBUG() { log+=dbg:; }; TRAPZERR() { log+=zerr:; }; f() { setopt localtraps; trap 'log+=exit:' EXIT; false; }; f",
            "test",
            &fds,
        )
        .unwrap();
        assert!(sh.has_any_traps());
        assert_eq!(sh.functions.trap_count(), 2);
        let log = sh.get("log").unwrap().scalar();
        let log = std::str::from_utf8(&log).unwrap();
        let zerr_pos = log.find("zerr:").expect("TRAPZERR should fire");
        let exit_pos = log.find("exit:").expect("function EXIT trap should fire");
        assert!(log.starts_with("dbg:"), "expected DEBUG first, got {log:?}");
        assert!(
            zerr_pos < exit_pos,
            "expected ZERR before EXIT, got {log:?}"
        );

        sh.evaluate(b"unfunction TRAPDEBUG TRAPZERR", "test", &fds)
            .unwrap();
        assert!(!sh.has_any_traps());
        assert_eq!(sh.functions.trap_count(), 0);

        sh.evaluate(b"TRAPEXIT() { :; }", "test", &fds).unwrap();
        assert_eq!(sh.functions.trap_count(), 1);
        let child = sh.subshell(false);
        assert_eq!(sh.functions.trap_count(), 1);
        assert_eq!(child.functions.trap_count(), 0);
        assert!(!child.has_any_traps());
    }
}
