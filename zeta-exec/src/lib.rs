// Follows zsh Src/exec.c (execlist, execpline, execpline2) and Src/jobs.c
// (storepipestats). Paul Falstad's zsh notice applies; see LICENSE.md.
#[cfg(feature = "trace-keys")]
mod keytrace;
macro_rules! key_span {
    ($category:expr, $label:expr) => {
        #[cfg(feature = "trace-keys")]
        let _span = crate::keytrace::span($category, $label);
    };
}
macro_rules! opt {
    ($name:literal) => {
        const { crate::builtins::OptionId::from_name($name) }
    };
}
mod arithmetic;
mod builtins;
mod cache;
pub use cache::clear_cache;
mod commands;
mod expansion;
mod fc;
mod fpath;
mod functions;
mod modules;
mod session;
mod zutil;
pub use session::{InputResult, Interactive};
mod glob;
mod jobs;
mod modifiers;
mod zpty;
pub use jobs::execute_worker;
pub mod history;
#[cfg(target_os = "linux")]
mod limits;
mod noexec;
mod output;
pub use noexec::check_noexec;
mod params;
mod pattern;
mod platform;
#[cfg(feature = "pty-driver")]
pub use platform::drive_pty;
mod redirect;
#[cfg(target_os = "linux")]
pub use limits::limited_exec;
mod signals;
#[cfg(test)]
mod tests;
mod timing;
mod word;
pub mod zle;

use params::{Data, Parameter, Saved};
use platform::Descriptors;
use redirect::{Connected, Direction, Redirections};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fmt,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    thread,
};
use zeta_parse::{ParseSource, SourceEncoding, ast::*};

pub const ZSH_VERSION: &str = "5.9.999.3-test";
pub const ZSH_PATCHLEVEL: &str = "zsh-5.9.0.3-test-534-ga37653f";

#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    pub last: i32,
    /// Stage statuses in source order, before applying a leading '!'.
    pub pipeline: Vec<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Jump {
    Exit,
    DeferredExit(i32),
    ExpansionExit,
    Funcnest,
    EndEval,
    EndInput,
    Return,
    ErrReturn { trapped: bool },
    Break(usize),
    Continue(usize),
    Unsupported,
}
impl Jump {
    fn is_expansion_error(self) -> bool {
        matches!(
            self,
            Self::ExpansionExit | Self::Funcnest | Self::EndEval | Self::EndInput
        )
    }
}
enum Stage {
    Finished(i32),
    Running(platform::Child),
}
#[derive(Debug)]
struct Fault {
    code: i32,
    message: String,
    fatal: bool,
    builtin: Option<&'static str>,
}
type Result<T> = std::result::Result<T, Fault>;
impl Fault {
    fn error(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
            fatal: false,
            builtin: None,
        }
    }
    fn unsupported(what: impl fmt::Display) -> Self {
        Self {
            fatal: true,
            ..Self::error(format!("{what}: not yet supported"))
        }
    }
    fn path(path: &str, e: io::Error) -> Self {
        let msg = match e.kind() {
            io::ErrorKind::AlreadyExists => "file exists".into(),
            io::ErrorKind::NotFound => "no such file or directory".into(),
            io::ErrorKind::PermissionDenied => "permission denied".into(),
            io::ErrorKind::NotADirectory => "not a directory".into(),
            _ => e.to_string(),
        };
        Self::error(format!("{msg}: {path}"))
    }
}
impl From<io::Error> for Fault {
    fn from(e: io::Error) -> Self {
        let code = if e.kind() == io::ErrorKind::BrokenPipe {
            141
        } else {
            1
        };
        Self {
            code,
            ..Self::error(e.to_string())
        }
    }
}

#[derive(Clone)]
struct Shell<'a> {
    script: &'a Script<'a>,
    source: &'a str,
    line_index: Option<(usize, &'a [usize])>,
    first_line: usize,
    parse_options: zeta_parse::Options,
    encoding: SourceEncoding,
    name: &'a str,
    state: ShellState<'a>,
    widget_refresh: Option<zle::Refresh<'a>>,
}

// Evaluating another script in the same shell borrows its bindings. Only a
// subshell needs an independent snapshot of the runtime.
enum ShellState<'a> {
    Owned(Box<Runtime>),
    Borrowed(&'a mut Runtime),
}
impl std::ops::Deref for ShellState<'_> {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        match self {
            Self::Owned(state) => state,
            Self::Borrowed(state) => state,
        }
    }
}
impl std::ops::DerefMut for ShellState<'_> {
    fn deref_mut(&mut self) -> &mut Runtime {
        match self {
            Self::Owned(state) => state,
            Self::Borrowed(state) => state,
        }
    }
}
impl Clone for ShellState<'_> {
    fn clone(&self) -> Self {
        Self::Owned(Box::new((**self).clone()))
    }
}

type SourceLocation = (Arc<str>, usize);

#[derive(Clone)]
struct CallFrame {
    name: Vec<u8>,
    source: SourceLocation,
    caller: SourceLocation,
    caller_function: SourceLocation,
}

#[derive(Clone)]
struct Definition {
    location: SourceLocation,
    no_alias: bool,
    parse_options: zeta_parse::Options,
    definition: Arc<[u8]>,
    tree: functions::FunctionCode,
}

/// Runtime maps shared by subshells and an idle worker's immutable snapshot.
type SharedMap<K, V> = Shared<BTreeMap<K, V>>;

#[derive(Clone, PartialEq)]
struct Shared<T>(Arc<T>);
impl<T: Default> Default for Shared<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}
impl<T> Shared<T> {
    fn new(value: T) -> Self {
        Self(Arc::new(value))
    }
}
impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: Clone> std::ops::DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone)]
struct Runtime {
    compile_dirs: Arc<cache::Directories>,
    pattern_cache: Arc<std::sync::Mutex<pattern::Cache>>,
    command_cache: commands::CommandTable,
    automatic_fpath: Arc<HashSet<PathBuf>>,
    source_trace_fd: Option<Arc<std::fs::File>>,
    prompt_context: Vec<&'static str>,
    named_dirs: SharedMap<Vec<u8>, Vec<u8>>,
    ptys: Shared<BTreeMap<Vec<u8>, Arc<std::sync::Mutex<zpty::Session>>>>,
    pipeline_result: Option<Arc<std::fs::File>>,
    coprocess: Option<[Arc<std::fs::File>; 2]>,
    in_pipeline: bool,
    inherited_jobs: bool,
    fd_handlers: Shared<BTreeMap<i32, (Vec<u8>, bool)>>,
    host: Option<signals::Host>,
    traps: signals::Traps,
    in_trap: bool,
    replaced: bool,
    owns_process: bool,
    suppress_error: ErrorSuppression,
    error_handled: bool,
    jobs: jobs::Table,
    substitutions: jobs::Table,
    substitution_files: Vec<Arc<tempfile::TempPath>>,
    #[cfg(unix)]
    substitution_pipes: Vec<Arc<std::fs::File>>,
    last_pid: u32,
    worker: Option<PathBuf>,
    #[cfg(windows)]
    standby: std::collections::VecDeque<Arc<jobs::Standby>>,
    #[cfg(windows)]
    launching_substitutions: Vec<Arc<jobs::LaunchingSubstitution>>,
    job_warning_delay: u8,
    modules: modules::Modules,
    persistent_relays: Arc<redirect::PersistentRelays>,
    permanent_fds: SharedMap<i32, (u64, Option<Arc<std::fs::File>>)>,
    fd_revision: u64,
    styles: Shared<Vec<zutil::Style>>,
    keymaps: zle::Keymaps,
    widgets: Shared<BTreeMap<String, Vec<u8>>>,
    completion_widgets: Shared<BTreeMap<String, (String, Vec<u8>)>>,
    editor: Option<Shared<zle::Editor>>,
    // Width and height last reported by the terminal. Reset-prompt expands
    // against this after a widget unsets COLUMNS.
    terminal_size: Option<(usize, usize)>,
    // Previous keymap when a main-loop builtin changed it and the hook has
    // not run yet. Widget code runs the hook before it returns.
    pending_keymap: Option<String>,
    buffer_stack: Vec<(Vec<u8>, usize)>,
    cwd: PathBuf,
    old_cwd: Option<PathBuf>,
    functions: functions::Functions,
    callstack: Shared<Vec<CallFrame>>,
    aliases: SharedMap<Vec<u8>, Vec<u8>>,
    global_aliases: SharedMap<Vec<u8>, Vec<u8>>,
    active_aliases: HashSet<Vec<u8>>,
    no_alias: bool,
    optchar: usize,
    emulation: &'static str,
    sticky: Option<Arc<functions::Emulation>>,
    local_trace: bool,
    history: history::History,
    history_stack: Vec<fc::Context>,
    active_event: Option<usize>,
    variables: params::Variables,
    scopes: Vec<Shared<HashMap<String, Saved>>>,
    positional: Vec<Vec<u8>>,
    argzero: Vec<u8>,
    invocation_name: Vec<u8>,
    shell_pid: u32,
    previous_arg: Vec<u8>,
    line: usize,
    options: builtins::ShellOptions,
    seconds: std::time::Instant,
    seconds_offset: i64,
    math_depth: usize,
    math_calls: usize,
    math_functions: Shared<BTreeMap<String, functions::MathFunction>>,
    math_fds: Descriptors,
    last_math: arithmetic::Number,
    expand_depth: usize,
    random: u32,
    substitution_status: Option<i32>,
    environment: platform::Environment,
    last: i32,
    pipeline: Vec<i32>,
    jump: Option<Jump>,
    depth: usize,
    calls: usize,
    // A function entered since the last subshell boundary defers explicit exit.
    defer_exit: bool,
    // The exit builtin's chosen status survives execution of an EXIT trap.
    explicit_exit_status: Option<i32>,
    // A return or exit suspended while an always block runs.
    cleanup_status: Option<CleanupStatus>,
    in_eval: bool,
    eval_line: Option<usize>,
    eval_context: Vec<std::borrow::Cow<'static, str>>,
    subshell_level: u32,
    loops: usize,
    ancestor_loops: bool,
}

#[derive(Clone, Copy)]
enum CleanupStatus {
    Exit(i32),
    Return(i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorSuppression {
    None,
    Exit,
    ExitAndReturn,
}

fn empty_scope() -> Shared<HashMap<String, Saved>> {
    static EMPTY: std::sync::OnceLock<Shared<HashMap<String, Saved>>> =
        std::sync::OnceLock::new();
    EMPTY.get_or_init(Shared::default).clone()
}

impl Runtime {
    fn has_any_traps(&self) -> bool {
        !self.traps.is_empty() || self.functions.has_traps()
    }

    fn trap_functions(&self) -> impl Iterator<Item = (&Vec<u8>, &Arc<functions::Function>)> {
        use std::ops::Bound::{Excluded, Included};
        self.functions
            .range::<[u8], _>((Included(b"TRAP".as_slice()), Excluded(b"TRAQ".as_slice())))
    }

    fn parser_options(&self) -> zeta_parse::Options {
        zeta_parse::Options {
            ksh_glob: self.options.contains_id(opt!("kshglob")),
            rc_quotes: self.options.contains_id(opt!("rcquotes")),
            posix_identifiers: self.options.contains_id(opt!("posixidentifiers")),
            csh_junkie_loops: self.options.contains_id(opt!("cshjunkieloops")),
            csh_junkie_quotes: self.options.contains_id(opt!("cshjunkiequotes")),
            ignore_braces: self.options.contains_id(opt!("ignorebraces")),
            ignore_close_braces: self.options.contains_id(opt!("ignoreclosebraces")),
            ..Default::default()
        }
    }
}

impl std::ops::Deref for Shell<'_> {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        &self.state
    }
}
impl std::ops::DerefMut for Shell<'_> {
    fn deref_mut(&mut self) -> &mut Runtime {
        &mut self.state
    }
}

pub fn execute(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
) -> io::Result<Status> {
    execute_with_args(script, source, name, &[])
}

pub fn execute_with_args(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
) -> io::Result<Status> {
    execute_with_worker(script, source, name, args, None)
}

/// Supply the zeta executable when an embedded shell needs to run shell code
/// in a background process, a process substitution, or a pseudoterminal.
pub fn execute_with_worker(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
    worker: Option<&std::path::Path>,
) -> io::Result<Status> {
    let cwd = env::current_dir()?;
    let fds = platform::inherited()?;
    let mut state = new_runtime(name, cwd, args);
    state.worker = worker.map(std::path::Path::to_path_buf);
    Ok(run(script, source, name, &mut state, fds))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CliInput {
    Stdin,
    Script,
    Command,
    CommandWithProcessName,
}

/// Select process replacement only when the caller owns the entire process.
pub struct CliInvocation {
    pub input: CliInput,
    pub owns_process: bool,
}

impl From<CliInput> for CliInvocation {
    fn from(input: CliInput) -> Self {
        Self {
            input,
            owns_process: false,
        }
    }
}

/// CLI startup shares the same state as the command or script it precedes.
pub fn execute_cli(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
    rcs: bool,
    interactive: bool,
) -> io::Result<Status> {
    execute_cli_input(
        script,
        source,
        name,
        args,
        rcs,
        interactive,
        CliInput::Stdin,
    )
}

pub fn execute_cli_input(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    args: &[std::ffi::OsString],
    rcs: bool,
    interactive: bool,
    invocation: impl Into<CliInvocation>,
) -> io::Result<Status> {
    let CliInvocation {
        input,
        owns_process,
    } = invocation.into();
    let mut fds = platform::inherited()?;
    let (src, encoding) = source.source();
    let process_name = (input == CliInput::CommandWithProcessName)
        .then(|| env::args_os().next())
        .flatten();
    let argzero = process_name.as_deref().map(|s| s.to_string_lossy());
    let mut state = new_runtime(
        argzero.as_deref().unwrap_or(name),
        env::current_dir()?,
        args,
    );
    let mut shell = Shell {
        script,
        source: src,
        line_index: None,
        first_line: 1,
        parse_options: Default::default(),
        encoding,
        name,
        state: ShellState::Borrowed(&mut state),
        widget_refresh: None,
    };
    if !rcs {
        shell.options.insert_id(opt!("norcs"));
    }
    if interactive {
        shell.options.insert_id(opt!("interactive"));
        shell.options.insert_id(opt!("hashdirs"));
    }
    shell.worker = Some(env::current_exe()?);
    shell.host = Some(Default::default());
    shell.owns_process = owns_process;
    if interactive {
        shell.initialize_signals()?;
    }
    let input_parameter = match input {
        CliInput::Command | CliInput::CommandWithProcessName => {
            Some(("ZSH_EXECUTION_STRING", word::bytes(src, encoding)))
        }
        CliInput::Script => Some(("ZSH_SCRIPT", name.as_bytes().to_vec())),
        CliInput::Stdin => None,
    };
    if let Some((key, value)) = input_parameter {
        let mut p = shell.current(key);
        p.data = Data::Scalar(value);
        shell
            .store_param(key, p, &fds)
            .map_err(|e| io::Error::other(e.message))?;
    }
    shell.startup(&mut fds)?;
    if matches!(input, CliInput::Command | CliInput::CommandWithProcessName) {
        shell.eval_context = vec!["cmdarg".into()];
    }
    Ok(run(script, source, name, &mut shell.state, fds))
}
fn run(
    script: &Script<'_>,
    source: &(impl ParseSource + ?Sized),
    name: &str,
    state: &mut Runtime,
    mut fds: Descriptors,
) -> Status {
    let (source, encoding) = source.source();
    let mut shell = Shell {
        script,
        source,
        line_index: None,
        first_line: 1,
        parse_options: state.parser_options(),
        encoding,
        name,
        state: ShellState::Borrowed(state),
        widget_refresh: None,
    };
    if !matches!(shell.jump, Some(Jump::Exit | Jump::ExpansionExit)) {
        let revision = shell.fd_revision;
        if shell.global_aliases.is_empty() {
            shell.list(&script.list, &fds);
        } else {
            // Startup files and worker state can define global aliases after
            // the caller has parsed the command. Reparse only on substitution.
            match shell.alias_input(&word::bytes(source, encoding)) {
                Ok(std::borrow::Cow::Owned(expanded)) => {
                    let input = zeta_parse::decode_source(&expanded);
                    let opts = shell.parser_options();
                    let result = zeta_parse::parse_with(&input, opts)
                        .map_err(|err| Fault::error(err.message))
                        .and_then(|ast| {
                            shell.evaluate_script(&ast, &input, name, &fds, Some(1), opts)
                        });
                    if let Err(err) = result {
                        shell.last = shell.report_at(err, &fds, 1);
                    }
                }
                Ok(_) => {
                    shell.list(&script.list, &fds);
                }
                Err(err) => {
                    shell.last = shell.report_at(err, &fds, 1);
                }
            }
        }
        shell.update_descriptors(revision, &mut fds);
    }
    shell.dispatch_trap("EXIT", &fds);
    shell.hangup_jobs(&fds);
    drop(fds);
    let last = if shell.close_redirections().is_err() {
        1
    } else {
        shell.last
    };
    Status {
        last,
        pipeline: std::mem::take(&mut shell.pipeline),
    }
}

fn new_runtime(name: &str, cwd: PathBuf, args: &[std::ffi::OsString]) -> Runtime {
    let environment = platform::Environment::inherited();
    #[cfg(test)]
    let environment = {
        let mut e = environment;
        e.set("ZETA_NO_CACHE", "1".as_ref());
        e
    };
    runtime_from_environment(name, cwd, args, environment)
}

fn runtime_from_environment(
    name: &str,
    cwd: PathBuf,
    args: &[std::ffi::OsString],
    mut environment: platform::Environment,
) -> Runtime {
    #[cfg(windows)]
    if environment.get("HOME").is_none()
        && !env::args_os().next().is_some_and(|arg| {
            std::path::Path::new(&arg)
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("sh"))
        })
        && let Some(home) = environment
            .get("USERPROFILE")
            .map(std::ffi::OsStr::to_owned)
    {
        environment.set("HOME", home.to_string_lossy().replace('\\', "/").as_ref());
    }
    #[cfg(windows)]
    if let Some(user) = environment.get("USERNAME").map(std::ffi::OsStr::to_owned) {
        for key in ["USER", "LOGNAME"] {
            if environment.get(key).is_none() {
                environment.set(key, &user);
            }
        }
    }
    environment.set("PWD", cwd.as_os_str());
    let mut variables = params::Variables::default();
    let os = match env::consts::OS {
        "macos" => "darwin",
        "linux" if cfg!(target_env = "gnu") => "linux-gnu",
        os => os,
    };
    for (key, value) in [
        ("ZSH_NAME", "zsh"),
        ("ZSH_VERSION", ZSH_VERSION),
        ("ZSH_PATCHLEVEL", ZSH_PATCHLEVEL),
        ("ZSH_ARGZERO", name),
        ("ZETA_VERSION", env!("CARGO_PKG_VERSION")),
        ("MACHTYPE", env::consts::ARCH),
        ("CPUTYPE", env::consts::ARCH),
        ("OSTYPE", os),
    ] {
        let exported = environment.get(key).is_some();
        if exported {
            environment.set(key, value.as_ref());
        }
        variables.insert(
            key.into(),
            Parameter {
                data: Data::Scalar(value.as_bytes().into()),
                exported,
                ..Default::default()
            },
        );
    }
    for (key, value) in [
        (
            "HOST",
            zle::host_name(
                &environment
                    .get("COMPUTERNAME")
                    .unwrap_or_default()
                    .to_string_lossy(),
            ),
        ),
        (
            "USERNAME",
            environment
                .get("USER")
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ),
    ] {
        if environment.get(key).is_none() {
            variables.insert(
                key.into(),
                Parameter {
                    data: Data::Scalar(value.into_bytes()),
                    ..Default::default()
                },
            );
        }
    }
    // Integer imports consume a numeric prefix without evaluating shell arithmetic.
    let level = params::imported_integer(
        environment
            .get("SHLVL")
            .unwrap_or_default()
            .as_encoded_bytes(),
    ) as i32;
    let level = level.wrapping_add(1);
    let text = level.to_string();
    environment.set("SHLVL", text.as_ref());
    variables.insert(
        "SHLVL".into(),
        Parameter {
            data: Data::Scalar(text.into_bytes()),
            number: params::Numeric::Integer(10),
            numeric_value: Some(arithmetic::Number::Int(i64::from(level))),
            exported: true,
            ..Default::default()
        },
    );
    let mut automatic_fpath = HashSet::new();
    if environment.get("FPATH").is_none() {
        let value = environment
            .get("fpath")
            .map(std::ffi::OsStr::to_owned)
            .or_else(|| env::var_os("ZETA_FPATH"))
            .unwrap_or_else(|| {
                let path = fpath::discovered();
                if !path.is_empty() {
                    automatic_fpath.extend(env::split_paths(path));
                }
                path.clone()
            });
        variables.insert(
            "FPATH".into(),
            Parameter {
                data: Data::Scalar(value.as_encoded_bytes().into()),
                ..Default::default()
            },
        );
    }
    Runtime {
        compile_dirs: Default::default(),
        pattern_cache: Default::default(),
        command_cache: Default::default(),
        automatic_fpath: Arc::new(automatic_fpath),
        named_dirs: Default::default(),
        prompt_context: vec![],
        source_trace_fd: None,
        ptys: Default::default(),
        pipeline_result: None,
        coprocess: None,
        in_pipeline: false,
        inherited_jobs: false,
        fd_handlers: Default::default(),
        host: None,
        traps: Default::default(),
        in_trap: false,
        replaced: false,
        owns_process: false,
        suppress_error: ErrorSuppression::None,
        error_handled: false,
        jobs: jobs::Table::default(),
        substitutions: jobs::Table::default(),
        substitution_files: Vec::new(),
        #[cfg(unix)]
        substitution_pipes: Vec::new(),
        last_pid: 0,
        worker: None,
        #[cfg(windows)]
        standby: Default::default(),
        #[cfg(windows)]
        launching_substitutions: Vec::new(),
        job_warning_delay: 0,
        modules: Default::default(),
        persistent_relays: Default::default(),
        permanent_fds: Default::default(),
        fd_revision: 0,
        styles: Default::default(),
        keymaps: zle::Keymaps::default(),
        widgets: Default::default(),
        completion_widgets: Default::default(),
        editor: None,
        terminal_size: None,
        pending_keymap: None,
        buffer_stack: vec![],
        history: history::History::default(),
        history_stack: vec![],
        active_event: None,
        cwd,
        old_cwd: env::var_os("OLDPWD").map(PathBuf::from),
        functions: Default::default(),
        callstack: Default::default(),
        aliases: Default::default(),
        global_aliases: Default::default(),
        active_aliases: HashSet::new(),
        no_alias: false,
        optchar: 0,
        emulation: "zsh",
        sticky: None,
        local_trace: false,
        variables,
        scopes: vec![],
        positional: args.iter().map(|s| s.as_encoded_bytes().to_vec()).collect(),
        argzero: name.as_bytes().to_vec(),
        invocation_name: name.as_bytes().to_vec(),
        shell_pid: std::process::id(),
        previous_arg: vec![],
        line: 1,
        options: {
            let mut opts = builtins::ShellOptions::default();
            for (i, &key) in builtins::OPTION_NAMES.iter().enumerate() {
                if key != "hashdirs" && builtins::option_default(key, "zsh") {
                    opts.insert_id(builtins::OptionId::from_index(i));
                }
            }
            opts
        },
        seconds: std::time::Instant::now(),
        seconds_offset: 0,
        math_depth: 0,
        math_calls: 0,
        math_functions: Default::default(),
        math_fds: Descriptors::new(),
        last_math: arithmetic::Number::Int(0),
        expand_depth: 0,
        random: std::process::id()
            ^ std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos(),
        substitution_status: None,
        environment,
        last: 0,
        pipeline: vec![0],
        jump: None,
        depth: 0,
        calls: 0,
        defer_exit: false,
        explicit_exit_status: None,
        cleanup_status: None,
        in_eval: false,
        eval_line: None,
        subshell_level: 0,
        eval_context: vec!["toplevel".into()],
        loops: 0,
        ancestor_loops: false,
    }
}

impl<'a> Shell<'a> {
    fn subshell(&self, keep_traps: bool) -> Self {
        key_span!("copy", b"subshell");
        let mut child = self.clone();
        child.widget_refresh = None;
        child.math_fds.clear();
        #[cfg(windows)]
        {
            child.standby.clear();
        }
        child.subshell_level += 1;
        child.defer_exit = false;
        child.explicit_exit_status = None;
        // entersubsh resets exit_val to zero but inherits exit_pending.
        child.cleanup_status = match self.cleanup_status {
            Some(CleanupStatus::Exit(_)) => Some(CleanupStatus::Exit(0)),
            _ => None,
        };
        child.host = None;
        child.owns_process = false;
        child.inherited_jobs = true;
        child.ancestor_loops |= child.loops != 0;
        child.loops = 0;
        child.pipeline_result = None;
        if keep_traps {
            child.traps.remove("EXIT");
        } else {
            child
                .traps
                .retain_by(|sig, _| sig == "ZERR" || sig == "DEBUG");
        }
        child.functions.remove(b"TRAPEXIT".as_slice());
        child.options.remove_id(opt!("monitor"));
        child
    }
    fn startup(&mut self, fds: &mut Descriptors) -> io::Result<()> {
        for file in [".zshenv", ".zshrc"] {
            if self.options.contains_id(opt!("norcs"))
                || matches!(self.jump, Some(Jump::Exit | Jump::ExpansionExit))
                || file == ".zshrc" && !self.options.contains_id(opt!("interactive"))
            {
                break;
            }
            let Some(dir) = self.get("ZDOTDIR").or_else(|| self.get("HOME")) else {
                continue;
            };
            let dir = dir.scalar();
            let path = self
                .cwd
                .join(word::native(&dir).map_err(|e| io::Error::other(e.message))?)
                .join(file);
            let source = match std::fs::read(&path) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let revision = self.fd_revision;
            let outer = std::mem::take(&mut self.eval_context);
            let result = self.evaluate_file(
                source,
                &path.to_string_lossy(),
                &word::directory_bytes(&path),
                fds,
            );
            self.eval_context = outer;
            if let Err(f) = result {
                self.report(f, fds, None);
            }
            self.update_descriptors(revision, fds);
            if !matches!(self.jump, Some(Jump::Exit | Jump::ExpansionExit)) {
                self.jump = None;
            }
        }
        Ok(())
    }
    fn evaluate_file(
        &mut self,
        source: Vec<u8>,
        path: &str,
        argzero: &[u8],
        fds: &Descriptors,
    ) -> Result<i32> {
        key_span!("source", path.as_bytes());
        let saved = self.argzero.clone();
        if self.options.contains_id(opt!("functionargzero")) {
            self.argzero = argzero.into();
        }
        self.push_frame(path.as_bytes(), (path.into(), 0));
        self.eval_context.push("file".into());
        let result = (|| {
            let file = self.compile_file(source, path, false)?;
            match file.tree {
                Ok(tree) => self.run_tree(&tree, self.parser_options(), path, fds, Some(1)),
                Err(e) => {
                    writeln!(platform::file(fds, 2)?, "{path}:{}: {}", e.line, e.message)?;
                    Ok(1)
                }
            }
        })();
        self.eval_context.pop();
        self.callstack.pop();
        self.argzero = saved;
        if self.jump == Some(Jump::Funcnest) {
            self.jump = None;
            return Ok(126);
        }
        result
    }
    fn evaluate(&mut self, bytes: &[u8], name: &str, fds: &Descriptors) -> Result<i32> {
        let bytes = self.alias_input(bytes)?;
        let source = zeta_parse::decode_source(&bytes);
        let options = self.parser_options();
        let parsed = {
            key_span!("parse", name.as_bytes());
            zeta_parse::parse_with(&source, options)
        };
        let script = match parsed {
            Ok(script) => script,
            Err(error) => {
                let line = 1 + source[..error.offset]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                writeln!(platform::file(fds, 2)?, "{name}:{line}: {}", error.message)?;
                return Ok(1);
            }
        };
        let line = self.line;
        let start = if self.in_trap
            && self
                .eval_context
                .last()
                .is_some_and(|s| s.as_ref() == "trap")
        {
            self.line
        } else {
            1
        };
        let result = self.evaluate_script(&script, &source, name, fds, Some(start), options);
        self.line = line;
        result
    }
    fn evaluate_script(
        &mut self,
        script: &Script<'_>,
        source: &impl ParseSource,
        name: &str,
        fds: &Descriptors,
        start_line: Option<usize>,
        parse_options: zeta_parse::Options,
    ) -> Result<i32> {
        let newlines = source.newline_offsets();
        let (source, encoding) = source.source();
        // Multiline evals (including worker preludes) look up a line for every
        // command. Index the source once, as for compiled functions.
        let offsets;
        let newlines = if newlines.is_none() && script.list.len() > 1 && source.len() >= 1024 {
            offsets = source
                .match_indices('\n')
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            Some(offsets.as_slice())
        } else {
            newlines
        };
        let mut nested = Shell {
            script,
            source,
            line_index: newlines.map(|v| (source.as_ptr() as usize, v)),
            first_line: start_line.unwrap_or(0),
            parse_options,
            encoding,
            name,
            state: ShellState::Borrowed(&mut self.state),
            widget_refresh: self.widget_refresh.clone(),
        };
        let context = std::mem::take(&mut nested.prompt_context);
        let result = (|| {
            if start_line.is_none() {
                let cmd = &script.list[0].first.commands[0];
                let Form::Function {
                    definition, body, ..
                } = &cmd.form
                else {
                    return Err(Fault::error("invalid function definition"));
                };
                nested.source = definition;
                if cmd.redirections.is_empty() {
                    Ok(nested.list(body, fds))
                } else {
                    let mut io = Redirections::new(fds.clone(), Connected::new());
                    let result = io.apply(&mut nested, &cmd.redirections).map(|()| {
                        let owner = nested.owns_process;
                        nested.owns_process &= !io.has_relays();
                        let code = nested.list(body, &io.fds);
                        nested.owns_process = owner;
                        code
                    });
                    io.finish()?;
                    result
                }
            } else {
                Ok(nested.list(&script.list, fds))
            }
        })();
        nested.prompt_context = context;
        result
    }
    fn source_line(&self, word: &str) -> Option<usize> {
        if let Some(line) = self.eval_line {
            return Some(line);
        }
        let offset = (word.as_ptr() as usize).checked_sub(self.source.as_ptr() as usize)?;
        let prefix = self.source.get(..offset)?;
        let lines = if let Some((base, newlines)) = self.line_index {
            let start = (self.source.as_ptr() as usize).checked_sub(base)?;
            newlines.partition_point(|&i| i < start + offset)
                - newlines.partition_point(|&i| i < start)
        } else {
            prefix.bytes().filter(|&c| c == b'\n').count()
        };
        Some(self.first_line + lines)
    }
    fn report(&mut self, e: Fault, fds: &Descriptors, token: Option<&str>) -> i32 {
        let line = token.and_then(|w| self.source_line(w)).unwrap_or(1);
        self.report_at(e, fds, line)
    }
    fn report_at(&mut self, e: Fault, fds: &Descriptors, line: usize) -> i32 {
        if e.code == 141 {
            self.jump = Some(Jump::Exit);
            return e.code;
        }
        if let Ok(mut err) = platform::file(fds, 2) {
            if self.options.contains_id(opt!("interactive")) && self.name == "zsh" {
                let _ = writeln!(err, "{}: {}", e.builtin.unwrap_or(self.name), e.message);
                if e.fatal {
                    self.jump = Some(Jump::Unsupported);
                }
                return e.code;
            }
            let _ = write!(err, "{}:", self.name);
            if let Some(builtin) = e.builtin {
                let _ = write!(err, "{builtin}:");
            }
            if line == 0
                || self.editor.is_some()
                    && e.builtin.is_some()
                    && self.options.contains_id(opt!("interactive"))
            {
                let _ = writeln!(err, " {}", e.message);
            } else {
                let _ = writeln!(err, "{line}: {}", e.message);
            }
        }
        if e.fatal {
            self.jump = Some(Jump::Unsupported);
        }
        e.code
    }

    fn list(&mut self, list: &'a List<'a>, fds: &Descriptors) -> i32 {
        self.depth += 1;
        // The parser accepts deeply nested ASTs. Grow the evaluation stack in
        // segments on demand; ordinary lists stay on the caller's thread.
        // A user math function also keeps its caller's expression parser on
        // the stack. Start the next segment earlier for these larger frames.
        let segment = if self.math_calls == 0
            && !self
                .eval_context
                .iter()
                .any(|c| matches!(c.as_ref(), "globqual" | "equalsubst"))
        {
            24
        } else {
            4
        };
        let status = if self.depth.is_multiple_of(segment) {
            key_span!("stack", b"grow evaluation stack");
            thread::scope(|scope| {
                thread::Builder::new()
                    .spawn_scoped(scope, || self.list_items(list, fds))
                    .map(|worker| worker.join().expect("shell evaluation panicked"))
            })
            .unwrap_or_else(|e| self.report(e.into(), fds, None))
        } else {
            self.list_items(list, fds)
        };
        self.depth -= 1;
        self.last = status;
        status
    }

    fn unused_descriptor(&self, fds: &Descriptors) -> Result<i32> {
        (10..i32::MAX)
            .find(|fd| {
                #[cfg(unix)]
                if self.substitution_pipes.iter().any(|pipe| {
                    use std::os::fd::AsRawFd;
                    pipe.as_raw_fd() == *fd
                }) {
                    return false;
                }
                fds.get(fd).is_none_or(Option::is_none)
            })
            .ok_or_else(|| Fault::error("no available descriptor"))
    }

    fn persist_descriptor(&mut self, fd: i32, file: Option<Arc<std::fs::File>>) {
        self.fd_revision += 1;
        let revision = self.fd_revision;
        self.permanent_fds.insert(fd, (revision, file));
    }
    fn leave_loop(&mut self) -> bool {
        self.jump = match self.jump {
            None => return false,
            Some(Jump::Continue(1)) => {
                self.jump = None;
                return false;
            }
            Some(Jump::Break(1)) => None,
            Some(Jump::Break(n)) => Some(Jump::Break(n - 1)),
            Some(Jump::Continue(n)) => Some(Jump::Continue(n - 1)),
            jump => jump,
        };
        true
    }
    fn close_redirections(&mut self) -> io::Result<()> {
        if !self.permanent_fds.is_empty() {
            self.permanent_fds = Shared::default();
        }
        self.persistent_relays.reap_closed()
    }
    fn update_descriptors(&mut self, revision: u64, effective: &mut Descriptors) {
        for (&fd, (change, file)) in self.permanent_fds.iter() {
            if *change > revision {
                effective.insert(fd, file.clone());
            }
        }
        if let Err(error) = self.persistent_relays.reap_closed() {
            self.last = self.report(error.into(), effective, None);
        }
    }
    fn list_items(&mut self, list: &'a List<'a>, inherited: &Descriptors) -> i32 {
        if list.is_empty() {
            return 0;
        }
        let mut owned: Option<Descriptors> = None;
        let mut revision = self.fd_revision;
        // Keep the quoting mode fixed within each input event, including
        // multiline compound commands and commands separated by semicolons.
        let top_level = std::ptr::eq(list, &self.script.list);
        let mut previous_end = 0;
        for item in list {
            if top_level
                && let Some(start) =
                    (item.source.as_ptr() as usize).checked_sub(self.source.as_ptr() as usize)
                && let Some(gap) = self.source.get(previous_end..start)
            {
                if gap.contains('\n') {
                    self.parse_options.rc_quotes = self.options.contains_id(opt!("rcquotes"));
                }
                previous_end = start + item.source.len();
            }
            if !self.options.contains_id(opt!("exec")) {
                let checked = noexec::check_item(item, |name| self.get(name).is_none());
                let effective = owned.as_ref().unwrap_or(inherited);
                self.last = checked.map_or_else(
                    |msg| self.report(Fault::error(msg), effective, Some(item.source)),
                    |()| 0,
                );
                if self.last != 0 {
                    break;
                }
                continue;
            }
            let before = self.options.contains_id(opt!("debugbeforecmd"));
            if before
                && !self.in_trap
                && self.has_any_traps()
                && (self.traps.contains_key("DEBUG")
                    || self.functions.has_traps()
                        && self.functions.contains_key(b"TRAPDEBUG".as_slice()))
            {
                self.line = self.source_line(item.source).unwrap_or(self.line);
                let errexit = self.options.remove_id(opt!("errexit"));
                let command = functions::debug_command(item, self.script, self.encoding);
                let previous = self.variables.replace(
                    "ZSH_DEBUG_CMD".into(),
                    Parameter {
                        data: Data::Scalar(command),
                        ..Default::default()
                    },
                );
                self.dispatch_trap("DEBUG", owned.as_ref().unwrap_or(inherited));
                if let Some(previous) = previous {
                    self.variables.insert("ZSH_DEBUG_CMD".into(), previous);
                } else {
                    self.variables.remove("ZSH_DEBUG_CMD");
                }
                let skip = self.options.remove_id(opt!("errexit"));
                if errexit {
                    self.options.insert_id(opt!("errexit"));
                }
                if self.jump.is_some() {
                    break;
                }
                if skip {
                    continue;
                }
            }
            if item.end != Terminator::Sync {
                let effective = owned.as_ref().unwrap_or(inherited);
                self.last = match self.background(item, effective) {
                    Ok(()) => 0,
                    Err(e) => self.report(e, effective, None),
                };
                self.pipeline = vec![self.last];
                continue;
            }
            for (i, (op, pipe)) in std::iter::once((None, &item.first))
                .chain(item.rest.iter().map(|(op, p)| (Some(op), p)))
                .enumerate()
            {
                if self.jump.is_some() {
                    break;
                }
                if op.is_none_or(|op| (self.last == 0) == (*op == Logic::And)) {
                    let suppress = self.suppress_error;
                    if i < item.rest.len() || pipe.prefix == Some(Prefix::Not) {
                        self.suppress_error = ErrorSuppression::ExitAndReturn;
                    }
                    self.error_handled = false;
                    let effective = owned.as_ref().unwrap_or(inherited);
                    let checked_in_body = self.eval_pipeline(pipe, effective);
                    if !before {
                        self.dispatch_trap("DEBUG", effective);
                    }
                    self.pending_signals(effective);
                    let funcnest = self.jump == Some(Jump::Funcnest);
                    if self.last != 0
                        && !checked_in_body
                        && self.suppress_error != ErrorSuppression::ExitAndReturn
                        && (!self.in_trap || funcnest)
                        && !self.error_handled
                        && (self.jump.is_none()
                            || self.jump.is_some_and(Jump::is_expansion_error)
                            || self.jump == Some(Jump::Return)
                                && self.options.contains_id(opt!("errexit")))
                    {
                        let allow_exit = self.suppress_error == ErrorSuppression::None;
                        let trapped = allow_exit && self.dispatch_trap("ZERR", effective);
                        // Let the caller check source's status 126 unless ZERR
                        // already handled the failing function call.
                        self.error_handled = !funcnest || trapped;
                        if allow_exit
                            && self.options.contains_id(opt!("errexit"))
                            && matches!(self.jump, None | Some(Jump::Return | Jump::Funcnest))
                        {
                            if funcnest && let Some(status) = self.explicit_exit_status {
                                self.last = status;
                            } else if self.jump != Some(Jump::Return)
                                && let Some(
                                    CleanupStatus::Exit(status) | CleanupStatus::Return(status),
                                ) = self.cleanup_status
                            {
                                self.last = status;
                            }
                            self.jump = Some(Jump::Exit);
                        } else if self.jump.is_none() && self.options.contains_id(opt!("errreturn"))
                        {
                            self.jump = Some(if !self.scopes.is_empty() {
                                Jump::ErrReturn { trapped }
                            } else {
                                Jump::Exit
                            });
                        }
                    }
                    self.suppress_error = suppress;
                    if revision != self.fd_revision {
                        let effective = owned.get_or_insert_with(|| inherited.clone());
                        self.update_descriptors(revision, effective);
                        revision = self.fd_revision;
                    }
                }
            }
            if self.jump.is_some() {
                break;
            }
        }
        self.last
    }

    fn eval_pipeline(&mut self, pipe: &'a Pipeline<'a>, fds: &Descriptors) -> bool {
        let mut checked_in_body = false;
        let result = match (&pipe.prefix, pipe.commands.as_slice()) {
            (Some(Prefix::Coproc), _) => self.start_coprocess(pipe, fds),
            (_, []) => Ok(vec![0]),
            (_, [cmd]) => {
                let (code, checked) = self.command(cmd, fds.clone(), Connected::new(), false);
                checked_in_body = checked;
                Ok(vec![code])
            }
            _ if self.monitor_foreground()
                && self.script.documents.is_empty()
                && pipe.commands.last().is_some_and(|cmd| self.group_tail(cmd)) =>
            {
                self.foreground_pipeline(pipe, fds)
            }
            _ => {
                let nested = std::mem::replace(&mut self.in_pipeline, true);
                let result = self.stages(pipe, fds);
                self.in_pipeline = nested;
                result
            }
        };
        self.pipeline = match result {
            Ok(statuses) => statuses,
            Err(e) => vec![self.report(e, fds, None)],
        };
        let last = if self.options.contains_id(opt!("pipefail")) {
            self.pipeline
                .iter()
                .rev()
                .copied()
                .find(|&v| v != 0)
                .unwrap_or(0)
        } else {
            *self.pipeline.last().unwrap()
        };
        self.last = if self.jump == Some(Jump::Unsupported) {
            1
        } else if pipe.prefix == Some(Prefix::Not) && self.jump.is_none() {
            i32::from(last == 0)
        } else {
            last
        };
        checked_in_body
    }

    fn stages(&mut self, pipe: &'a Pipeline<'a>, inherited: &Descriptors) -> Result<Vec<i32>> {
        thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut input = None;
            let mut last = 0;
            for (i, cmd) in pipe.commands.iter().enumerate() {
                let mut fds = inherited.clone();
                let mut connected = Connected::new();
                if let Some(reader) = input.take() {
                    fds.insert(0, Some(reader));
                    connected.insert(0, Direction::Input);
                }
                if let Some(link) = pipe.pipes.get(i) {
                    let (reader, writer) = platform::pipe()?;
                    input = Some(Arc::new(reader));
                    fds.insert(1, Some(Arc::new(writer)));
                    connected.insert(1, Direction::Output);
                    let mut child = self.subshell(true);
                    workers.push(thread::Builder::new().spawn_scoped(scope, move || {
                        let (code, _) =
                            child.command(cmd, fds, connected, *link == Pipe::StdoutStderr);
                        child.close_redirections()?;
                        Ok::<_, io::Error>((platform::process_status(code), child.jump))
                    })?);
                } else {
                    (last, _) = self.command(cmd, fds, connected, false);
                }
            }
            let mut statuses = Vec::with_capacity(pipe.commands.len());
            for worker in workers {
                let (code, jump) = worker.join().expect("pipeline stage panicked")?;
                if jump == Some(Jump::Unsupported) {
                    self.jump = jump;
                }
                statuses.push(code);
            }
            statuses.push(last);
            Ok(statuses)
        })
    }

    fn abort_expansion(&mut self) {
        self.jump = Some(if self.options.contains_id(opt!("interactive")) {
            Jump::EndInput
        } else if self.in_eval {
            Jump::EndEval
        } else {
            Jump::ExpansionExit
        });
    }

    fn command(
        &mut self,
        cmd: &'a Command<'a>,
        fds: Descriptors,
        connected: Connected,
        pipe_err: bool,
    ) -> (i32, bool) {
        let files = self.substitution_files.len();
        #[cfg(unix)]
        let pipes = self.substitution_pipes.len();
        let result = self.command_inner(cmd, fds, connected, pipe_err);
        self.substitution_files.truncate(files);
        #[cfg(unix)]
        self.substitution_pipes.truncate(pipes);
        result
    }

    fn command_inner(
        &mut self,
        cmd: &'a Command<'a>,
        fds: Descriptors,
        connected: Connected,
        pipe_err: bool,
    ) -> (i32, bool) {
        // Resolve arguments before opening files. An unsupported expansion
        // must not truncate a file as a side effect of the failed command.
        // Named functions save their redirections and open them at call time.
        let defining = matches!(&cmd.form, Form::Function { names, .. } if !names.is_empty());
        let trap_fds =
            (self.host.is_some() && ((!defining && !cmd.redirections.is_empty()) || pipe_err))
                .then(|| fds.clone());
        let mut io = Redirections::new(fds, connected);
        let token = match &cmd.form {
            Form::Simple(parts) => parts
                .iter()
                .find_map(|p| match p {
                    Part::Word(w) => Some(*w),
                    Part::Assignment { name, .. } => Some(*name),
                    _ => None,
                })
                .or_else(|| cmd.redirections.first().map(|r| r.target)),
            Form::Arithmetic(expr) => Some(*expr),
            _ => None,
        };
        if let Some(line) = token.and_then(|w| self.source_line(w)) {
            self.line = line;
        }
        let mut temporary = HashMap::new();
        let mut temporary_hash = None;
        let mut external = false;
        let owner = self.owns_process;
        let math_fds = std::mem::take(&mut self.math_fds);
        if !self.math_functions.is_empty() {
            self.math_fds = io.fds.clone();
        }
        let result = (|| {
            let mut words = match &cmd.form {
                Form::Simple(parts) => Some(
                    self.prepare(parts, &io.fds, &mut temporary, &mut temporary_hash)
                        .inspect_err(|e| {
                            if !e.fatal && self.jump.is_none() {
                                self.abort_expansion();
                            }
                        })?,
                ),
                _ => None,
            };
            if matches!(
                self.jump,
                Some(
                    Jump::Exit
                        | Jump::DeferredExit(_)
                        | Jump::ErrReturn { .. }
                        | Jump::EndEval
                        | Jump::ExpansionExit
                        | Jump::Funcnest
                        | Jump::EndInput
                        | Jump::Unsupported
                )
            ) {
                return Ok(Stage::Finished(self.last));
            }
            if let Some(prepared) = &mut words
                && prepared.nullcmd
            {
                let nullcmd = self.get("NULLCMD").map(Data::scalar);
                if self.options.contains_id(opt!("cshnullcmd"))
                    || nullcmd.as_ref().is_some_and(Vec::is_empty)
                {
                    return Err(Fault::error("redirection with no command"));
                }
                let readcmd = if matches!(cmd.redirections.as_slice(), [r] if r.operator == "<") {
                    self.get("READNULLCMD")
                        .map(Data::scalar)
                        .filter(|v| !v.is_empty())
                } else {
                    None
                };
                if let Some(command) = readcmd.or(nullcmd) {
                    prepared.words.push(command);
                }
            }
            if let Some(prepared) = &words
                && self.options.contains_id(opt!("xtrace"))
            {
                self.trace_simple(prepared, &io.fds)?;
            }
            let source_trace = words.as_ref().is_some_and(|cmd| {
                cmd.words
                    .first()
                    .is_some_and(|name| matches!(name.as_slice(), b"." | b"source"))
            }) && self.options.contains_id(opt!("xtrace"));
            let parent_trace = self
                .source_trace_fd
                .clone()
                .or_else(|| io.fds.get(&2).cloned().flatten());
            if !defining {
                io.apply(self, &cmd.redirections)?;
            }
            if pipe_err {
                io.pipe_stderr()?;
            }
            if let Some(prepared) = &words
                && prepared.exec.is_some()
                && prepared.words.is_empty()
            {
                for &fd in &io.changed {
                    self.persist_descriptor(fd, io.fds.get(&fd).cloned().flatten());
                }
                io.persist(&self.persistent_relays);
                return Ok(Stage::Finished(0));
            }
            self.owns_process &= !io.has_relays();
            if !self.math_functions.is_empty() {
                self.math_fds = io.fds.clone();
            }
            match words {
                Some(prepared) => {
                    let replacing = prepared.exec.is_some();
                    let previous = self.source_trace_fd.clone();
                    if source_trace {
                        self.source_trace_fd = parent_trace;
                    }
                    let result = self.execute_simple(prepared, &io.fds, &mut external);
                    self.source_trace_fd = previous;
                    if replacing
                        && (result.is_ok() || !self.options.contains_id(opt!("interactive")))
                    {
                        self.jump = Some(Jump::Exit);
                        self.replaced = result.is_ok();
                    }
                    result
                }
                None => {
                    let is_loop = usize::from(matches!(
                        cmd.form,
                        Form::For { .. }
                            | Form::Select { .. }
                            | Form::While { .. }
                            | Form::Repeat { .. }
                    ));
                    self.loops += is_loop;
                    let result = self.form(cmd, &io.fds);
                    self.loops -= is_loop;
                    result.map(Stage::Finished)
                }
            }
        })();
        self.owns_process = owner;
        self.math_fds = math_fds;
        let temporary_path = temporary_hash.is_some() && temporary.contains_key("PATH");
        self.restore(temporary);
        if let Some(table) = temporary_hash {
            self.command_cache = if external || !temporary_path {
                table
            } else {
                Default::default()
            };
        }
        // A completed compound body has already applied errexit/errreturn to
        // its lists. A setup fault or a failure in a larger pipeline is new.
        let checked_in_body = result.is_ok()
            && matches!(
                cmd.form,
                Form::Group(_)
                    | Form::If { .. }
                    | Form::Case { .. }
                    | Form::For { .. }
                    | Form::Select { .. }
                    | Form::While { .. }
                    | Form::Repeat { .. }
            );
        let stage = result.unwrap_or_else(|e| Stage::Finished(self.report(e, &io.fds, token)));
        // Once the child owns the descriptors, the launcher must release its
        // copies. A neighbour may be waiting for EOF while the child is alive.
        let trap_fds = if matches!(stage, Stage::Running(_)) && self.host.is_some() {
            Some(trap_fds.unwrap_or_else(|| std::mem::take(&mut io.fds)))
        } else {
            None
        };
        io.fds.clear();
        let status = match stage {
            Stage::Running(child) => {
                if self.monitor_foreground() && io.has_relays() {
                    // A stopped foreground process can retain a pipe until a later fg.
                    thread::spawn(move || io.finish());
                    return (
                        self.foreground_child(child, cmd.source, trap_fds.as_ref())
                            .unwrap_or(1),
                        false,
                    );
                }
                self.foreground_child(child, cmd.source, trap_fds.as_ref())
                    .unwrap_or(1)
            }
            Stage::Finished(code) => code,
        };
        if io.finish().is_ok() {
            (status, checked_in_body)
        } else {
            (1, false)
        }
    }

    fn form(&mut self, cmd: &'a Command<'a>, fds: &Descriptors) -> Result<i32> {
        match &cmd.form {
            Form::Group(body) => Ok(self.list(body, fds)),
            Form::Subshell(body) => {
                let mut child = self.subshell(false);
                child.list(body, fds);
                child.dispatch_trap("EXIT", fds);
                child.close_redirections()?;
                let code = child.last;
                if child.jump == Some(Jump::Unsupported) {
                    self.jump = child.jump;
                }
                Ok(platform::process_status(code))
            }
            Form::If {
                branches,
                otherwise,
            } => {
                for (test, body) in branches {
                    self.prompt_context.push("if");
                    let code = self.condition_list(test, fds);
                    self.prompt_context.pop();
                    if self.jump.is_some() {
                        return Ok(code);
                    }
                    if code == 0 {
                        self.prompt_context.push("then");
                        let status = self.list(body, fds);
                        self.prompt_context.pop();
                        return Ok(status);
                    }
                }
                self.prompt_context.push("else");
                let status = otherwise.as_ref().map_or(0, |body| self.list(body, fds));
                self.prompt_context.pop();
                Ok(status)
            }
            Form::While {
                until,
                condition,
                body,
            } => {
                let mut result = 0;
                loop {
                    let code = self.condition_list(condition, fds);
                    if self.jump.is_some() {
                        if self.leave_loop() {
                            return Ok(code);
                        }
                        continue;
                    }
                    if (code == 0) == *until {
                        break;
                    }
                    result = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(result)
            }
            Form::For {
                header: Iteration::Words { names, words },
                body,
            } => {
                let words = if let Some(words) = words {
                    self.substitution_status = None;
                    let values = self.expand_words(words, fds)?;
                    if let Some(status) = self.substitution_status.take() {
                        self.last = status;
                    }
                    values
                } else {
                    self.positional.clone()
                };
                let mut code = 0;
                for values in words.chunks(names.len()) {
                    for (i, name) in names.iter().enumerate() {
                        let value = values.get(i).cloned().unwrap_or_default();
                        self.assign(name, Data::Scalar(value), false, fds)?;
                    }
                    code = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(code)
            }
            Form::For {
                header: Iteration::Arithmetic([init, test, step]),
                body,
            } => {
                self.math_word(init, fds)?;
                let mut status = 0;
                while test.trim().is_empty() || self.math_word(test, fds)?.truth() {
                    status = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                    self.math_word(step, fds)?;
                }
                Ok(status)
            }
            Form::Case { subject, arms } => {
                let subject = self.scalar(subject, fds)?;
                let mut fall_through = false;
                let mut result = 0;
                for arm in arms {
                    let mut matches = fall_through;
                    for pattern in &arm.patterns {
                        if matches {
                            break;
                        }
                        matches = self.match_word_pattern(pattern, &subject, fds)?;
                    }
                    if matches {
                        result = self.list(&arm.body, fds);
                        if self.jump.is_some() || arm.action == CaseAction::Stop {
                            break;
                        }
                        fall_through = arm.action == CaseAction::FallThrough;
                    }
                }
                Ok(result)
            }
            Form::Function {
                names,
                arguments,
                body,
                traced,
                definition,
                documents,
            } => {
                let trace = functions::Trace {
                    local: *traced,
                    nested: false,
                };
                let location = self.file_location(self.source_line(definition).unwrap_or(1));
                if names.is_empty() {
                    let args = self.expand_words(arguments, fds)?;
                    let status = self.function_scope(None, location, &args, fds, trace, |sh| {
                        let source = std::mem::replace(&mut sh.source, definition);
                        let name = std::mem::replace(&mut sh.name, "(anon)");
                        let first_line = std::mem::replace(&mut sh.first_line, 0);
                        let result = sh.list(body, fds);
                        sh.source = source;
                        sh.name = name;
                        sh.first_line = first_line;
                        Ok(result)
                    });
                    self.previous_arg = args.last().cloned().unwrap_or_default();
                    return status;
                }
                let keys = self.expand_words(names, fds)?;
                let saved = Definition {
                    location,
                    no_alias: self.no_alias,
                    parse_options: self.parse_options,
                    definition: word::bytes(definition, self.encoding).into(),
                    tree: functions::FunctionCode::Parsed(
                        functions::FunctionTree::from_command(
                            cmd,
                            definition,
                            self.encoding,
                            self.parse_options,
                            &self.script.documents[documents.clone()],
                        )
                        .map_err(|e| Fault::error(e.message))?,
                    ),
                };
                let mut shared: Option<Arc<functions::Function>> = None;
                let mut saved = Some(saved);
                for key in keys {
                    let mut attrs = self.functions.get(&key).map_or(trace, |f| f.trace);
                    attrs.local |= trace.local;
                    let func = if attrs.local == trace.local && attrs.nested == trace.nested {
                        if let Some(existing) = &shared {
                            existing.clone()
                        } else {
                            let f = Arc::new(functions::Function {
                                kind: functions::FunctionKind::Defined(
                                    saved.take().unwrap_or_else(|| unreachable!()),
                                ),
                                sticky: self.sticky.clone(),
                                trace: attrs,
                            });
                            shared = Some(f.clone());
                            f
                        }
                    } else {
                        let def = match &shared {
                            Some(f) => match &f.kind {
                                functions::FunctionKind::Defined(d) => d.clone(),
                                _ => unreachable!(),
                            },
                            None => saved.as_ref().unwrap().clone(),
                        };
                        Arc::new(functions::Function {
                            kind: functions::FunctionKind::Defined(def),
                            sticky: self.sticky.clone(),
                            trace: attrs,
                        })
                    };
                    self.define_function(key, func)?;
                }
                Ok(0)
            }
            Form::Arithmetic(expr) => self
                .math_word(expr, fds)
                .map(|v| i32::from(!v.truth()))
                .map_err(|e| Fault { code: 2, ..e }),
            Form::Repeat { count, body } => {
                let n = self.math_word(count, fds)?.integer();
                let mut status = 0;
                for _ in 0..n {
                    status = self.list(body, fds);
                    if self.leave_loop() {
                        break;
                    }
                }
                Ok(status)
            }
            Form::Test(cond) => Ok(i32::from(!self.condition(cond, fds)?)),
            Form::Always { body, cleanup } => {
                let code = self.list(body, fds);
                if self.jump == Some(Jump::Exit) {
                    return Ok(code);
                }
                let mut jump = self.jump.take();
                let error = jump.is_some_and(Jump::is_expansion_error);
                let saved_error = self.snapshot("TRY_BLOCK_ERROR");
                self.variables.insert(
                    "TRY_BLOCK_ERROR".into(),
                    Parameter {
                        data: Data::Scalar(if error { b"1" } else { b"0" }.to_vec()),
                        number: params::Numeric::Integer(10),
                        ..Default::default()
                    },
                );
                let outer_pending = self.cleanup_status;
                if let Some(Jump::DeferredExit(status)) = jump {
                    self.cleanup_status = Some(CleanupStatus::Exit(status));
                } else if jump == Some(Jump::Return) {
                    self.cleanup_status = Some(CleanupStatus::Return(code));
                }
                let cleanup_status = self.list(cleanup, fds);
                self.cleanup_status = outer_pending;
                if error
                    && self
                        .get("TRY_BLOCK_ERROR")
                        .is_none_or(|value| value.scalar() == b"0")
                {
                    jump = None;
                }
                self.restore_one("TRY_BLOCK_ERROR", saved_error);
                if matches!(self.jump, Some(Jump::Exit | Jump::DeferredExit(_))) {
                    return Ok(cleanup_status);
                }
                if self.jump.is_none() || matches!(jump, Some(Jump::DeferredExit(_))) {
                    self.jump = jump;
                }
                Ok(code)
            }
            Form::Time(pipe) => self.timed(pipe.as_deref(), fds),
            Form::Select { name, words, body } => {
                let choices = match words {
                    Some(words) => self.expand_words(words, fds)?,
                    None => self.positional.clone(),
                };
                if choices.is_empty() {
                    return Ok(0);
                }
                let mut page = Some(0usize);
                let mut next_page = 0;
                let mut result = 0;
                loop {
                    let mut output = platform::file(fds, 2)?;
                    if let Some(start) = page.take() {
                        let dimension = |s: &mut Self, key, default| {
                            s.get(key)
                                .and_then(|d| {
                                    String::from_utf8(d.scalar()).ok()?.parse::<usize>().ok()
                                })
                                .unwrap_or(default)
                        };
                        let columns = dimension(self, "COLUMNS", 80).saturating_sub(1);
                        let lines = dimension(self, "LINES", 24).saturating_sub(2).max(1);
                        let width = |v: &[u8]| {
                            unicode_width::UnicodeWidthStr::width(
                                String::from_utf8_lossy(v).as_ref(),
                            )
                        };
                        let longest = choices.iter().map(|v| width(v)).max().unwrap_or(1).max(1);
                        let cells = columns / (longest + choices.len().to_string().len() + 4);
                        let cell = columns.checked_div(cells).unwrap_or(0);
                        let rows = choices.len().div_ceil(cells.max(1));
                        let end = rows.min(start.saturating_add(lines));
                        for row in start..end {
                            for i in (row..choices.len()).step_by(rows) {
                                let label = format!("{}) ", i + 1);
                                output.write_all(label.as_bytes())?;
                                output.write_all(&choices[i])?;
                                write!(
                                    output,
                                    "{:width$}",
                                    "",
                                    width = cell.saturating_sub(label.len() + width(&choices[i]))
                                )?;
                            }
                            writeln!(output)?;
                        }
                        next_page = if end == rows { 0 } else { end };
                    }
                    let reply = if let Some((line, _)) = self.line_stack().pop() {
                        line
                    } else {
                        let prompt = self.current("PS3").data.scalar();
                        output.write_all(
                            self.expand_prompt(String::from_utf8_lossy(&prompt).into_owned(), fds)
                                .as_bytes(),
                        )?;
                        output.flush()?;
                        let mut input = platform::file(fds, 0)?;
                        let mut line = vec![];
                        let mut ch = [0u8];
                        loop {
                            if std::io::Read::read(&mut input, &mut ch)? == 0 {
                                if line.is_empty() {
                                    self.assign("REPLY", Data::default(), false, fds)?;
                                    writeln!(output)?;
                                    return Ok(result);
                                }
                                break;
                            }
                            if ch[0] == b'\n' {
                                break;
                            }
                            line.push(ch[0]);
                        }
                        line
                    };
                    if reply.is_empty() {
                        page = Some(next_page);
                        continue;
                    }
                    let text = String::from_utf8_lossy(&reply);
                    let digits = text
                        .trim_start()
                        .trim_start_matches('+')
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .unwrap_or("");
                    let choice = digits
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| choices.get(i))
                        .cloned()
                        .unwrap_or_default();
                    self.assign("REPLY", Data::Scalar(reply), false, fds)?;
                    self.assign(name, Data::Scalar(choice), false, fds)?;
                    result = self.list(body, fds);
                    if self.leave_loop() {
                        return Ok(result);
                    }
                }
            }
            Form::Simple(_) => unreachable!("simple command already prepared"),
        }
    }

    fn condition_list(&mut self, list: &'a List<'a>, fds: &Descriptors) -> i32 {
        let saved = std::mem::replace(&mut self.suppress_error, ErrorSuppression::ExitAndReturn);
        let code = self.list(list, fds);
        self.suppress_error = saved;
        code
    }
    fn file_location(&self, line: usize) -> SourceLocation {
        if let Some(frame) = self.callstack.last()
            && frame.name == self.name.as_bytes()
        {
            return (frame.source.0.clone(), frame.source.1 + line);
        }
        (self.name.into(), line)
    }
    fn push_frame(&mut self, name: &[u8], source: SourceLocation) {
        let caller = self.file_location(self.line);
        let caller_function = (self.name.into(), self.line);
        self.callstack.push(CallFrame {
            caller_function,
            name: name.into(),
            source,
            caller,
        });
    }
    fn function_scope(
        &mut self,
        name: Option<&[u8]>,
        location: SourceLocation,
        args: &[Vec<u8>],
        fds: &Descriptors,
        trace: functions::Trace,
        work: impl FnOnce(&mut Self) -> Result<i32>,
    ) -> Result<i32> {
        let limit = if let Some(p) = self.variables.get("FUNCNEST") {
            if p.unset {
                None
            } else if p.reference_depth.is_none()
                && p.case.is_none()
                && p.justification.is_none()
                && matches!(p.number, params::Numeric::None)
                && let Data::Scalar(bytes) = &p.data
            {
                std::str::from_utf8(bytes).ok().and_then(|s| s.parse().ok())
            } else {
                self.get("FUNCNEST")
                    .and_then(|v| std::str::from_utf8(&v.scalar()).ok()?.parse().ok())
            }
        } else {
            self.environment
                .get("FUNCNEST")
                .and_then(|v| v.to_str()?.parse().ok())
        };
        if self.calls >= limit.unwrap_or(500).min(500) {
            if self.math_calls != 0 {
                self.last_math = arithmetic::Number::Int(0);
            } else if self
                .eval_context
                .iter()
                .rev()
                .find(|context| matches!(context.as_ref(), "file" | "trap" | "eval"))
                .is_some_and(|context| context.as_ref() != "eval")
            {
                // A sourced file or trap consumes its own execution error.
                self.jump = Some(Jump::Funcnest);
            } else {
                self.abort_expansion();
            }
            return Err(Fault::error("maximum nested function level reached"));
        }
        self.calls += 1;
        let argv = std::mem::replace(&mut self.positional, args.to_vec());
        let zero = if self.options.contains_id(opt!("functionargzero")) {
            std::mem::replace(&mut self.argzero, name.unwrap_or(b"(anon)").into())
        } else {
            self.argzero.clone()
        };
        self.scopes.push(empty_scope());
        let opts = self.options;
        let parent_trace = self.local_trace;
        self.local_trace = trace.local || (name.is_none() && parent_trace);
        if trace.nested || self.local_trace {
            self.options.insert_id(opt!("xtrace"));
        } else if parent_trace {
            self.options.remove_id(opt!("xtrace"));
        }
        let emulation = self.emulation;
        self.push_frame(name.unwrap_or(b"(anon)"), location);
        let optind = (self.variables.contains_key("OPTIND")
            || self.environment.get("OPTIND").is_some())
        .then(|| self.snapshot("OPTIND"));
        let optchar = self.optchar;
        if !self.options.contains_id(opt!("posixbuiltins")) {
            self.optchar = 0;
            if optind.is_some() {
                self.variables.remove("OPTIND");
            }
        }
        let saved_traps = self.traps.clone();
        let saved_funcs: Vec<_> = if self.functions.has_traps() {
            self.trap_functions()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let exit = self.traps.remove("EXIT");
        let exit_func = self.functions.remove(b"TRAPEXIT".as_slice());
        self.eval_context.push("shfunc".into());
        let suppression = self.suppress_error;
        if suppression == ErrorSuppression::ExitAndReturn {
            self.suppress_error = ErrorSuppression::Exit;
        }
        let outer_defer_exit = std::mem::replace(&mut self.defer_exit, true);
        let mut status = work(self);
        self.suppress_error = suppression;
        self.eval_context.pop();
        let local_exit = self.traps.remove("EXIT");
        let local_exit_func = self.functions.remove(b"TRAPEXIT".as_slice());
        if self.options.contains_id(opt!("localtraps")) {
            let traps_changed = !self.traps.same(&saved_traps);
            self.traps = saved_traps;
            let function_traps = self.functions.has_traps() || !saved_funcs.is_empty();
            if function_traps {
                let local: Vec<_> = self
                    .trap_functions()
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in local {
                    self.functions.remove(&name);
                }
                if !saved_funcs.is_empty() {
                    self.functions.extend(saved_funcs);
                }
            }
            if self.host.is_some()
                && (traps_changed
                    || function_traps
                    || [opt!("monitor"), opt!("interactive")]
                        .into_iter()
                        .any(|id| opts.contains_id(id) != self.options.contains_id(id)))
            {
                for &sig in signals::NAMES {
                    if let Err(e) = self.sync_trap(sig) {
                        status = Err(e);
                        break;
                    }
                }
            }
        } else {
            if let Some(body) = exit {
                self.traps.insert("EXIT".into(), body);
            }
            if let Some(func) = exit_func {
                self.functions.insert(b"TRAPEXIT".to_vec(), func);
            }
        }
        if !self.options.contains_id(opt!("posixbuiltins")) {
            if let Some(optind) = optind {
                self.restore_one("OPTIND", optind);
            } else {
                if self.variables.contains_key("OPTIND") {
                    self.variables.remove("OPTIND");
                }
                if self.environment.get("OPTIND").is_some() {
                    self.environment.remove("OPTIND");
                }
            }
            self.optchar = optchar;
        }
        self.callstack.pop();
        if self.options.contains_id(opt!("localloops"))
            && matches!(self.jump, Some(Jump::Continue(_) | Jump::Break(_)))
        {
            self.jump = None;
        }
        self.local_trace = parent_trace;
        if self.options.contains_id(opt!("localoptions")) {
            self.options = opts;
            self.emulation = emulation;
        } else if opts.contains_id(opt!("xtrace")) {
            self.options.insert_id(opt!("xtrace"));
        } else {
            self.options.remove_id(opt!("xtrace"));
        }
        let scope = self.scopes.pop().unwrap();
        if !scope.is_empty() {
            self.restore(Arc::unwrap_or_clone(scope.0));
        }
        self.positional = argv;
        self.argzero = zero;
        self.calls -= 1;
        // A return from the body ends this frame. A return executed by
        // its string EXIT trap is evaluated in the caller's frame.
        if self.jump == Some(Jump::Return) {
            self.jump = None;
        }
        if (local_exit.is_some() || local_exit_func.is_some())
            && let Ok(code) = status
        {
            let outer = self.traps.remove("EXIT");
            let outer_func = self.functions.remove(b"TRAPEXIT".as_slice());
            if let Some(v) = local_exit {
                self.traps.insert("EXIT".into(), v);
            }
            if let Some(v) = local_exit_func {
                self.functions.insert(b"TRAPEXIT".to_vec(), v);
            }
            self.last = code;
            self.dispatch_trap("EXIT", fds);
            status = Ok(self.last);
            self.traps.remove("EXIT");
            self.functions.remove(b"TRAPEXIT".as_slice());
            if let Some(v) = outer {
                self.traps.insert("EXIT".into(), v);
            }
            if let Some(v) = outer_func {
                self.functions.insert(b"TRAPEXIT".to_vec(), v);
            }
        }
        self.defer_exit = outer_defer_exit;
        match self.jump {
            Some(Jump::DeferredExit(code)) if !outer_defer_exit => {
                self.jump = Some(Jump::Exit);
                status = Ok(code);
            }
            Some(Jump::ErrReturn { trapped }) => {
                // A dispatched ZERR handles this failure for the callers too.
                self.error_handled = trapped;
                self.jump = None;
            }
            _ => {}
        }
        status
    }

    fn simple(
        &mut self,
        words: &[Vec<u8>],
        fds: &Descriptors,
        precommand: Option<&str>,
        exec: Option<&builtins::ExecOptions>,
        external: &mut bool,
    ) -> Result<Stage> {
        let mut words = words;
        let mut default_path = false;
        if precommand == Some("command") {
            let mut describe = None;
            while let Some((flag, rest)) = words.split_first() {
                if flag == b"--" {
                    words = rest;
                    break;
                }
                let Some(options) = flag.strip_prefix(b"-") else {
                    break;
                };
                if options.is_empty() || !options.iter().all(|c| b"pvV".contains(c)) {
                    break;
                }
                for c in options {
                    match c {
                        b'p' => default_path = true,
                        b'V' => describe = Some("type"),
                        _ => {
                            describe.get_or_insert("whence");
                        }
                    }
                }
                words = rest;
            }
            if let Some(query) = describe {
                return self
                    .describe_commands(query, words, fds, default_path)
                    .map(Stage::Finished);
            }
            if words.is_empty() {
                return Ok(Stage::Finished(0));
            }
        }
        let Some((name, args)) = words.split_first() else {
            // The default non-interactive NULLCMD copies the redirected stream.
            io::copy(&mut platform::file(fds, 0)?, &mut platform::file(fds, 1)?)?;
            return Ok(Stage::Finished(0));
        };
        if let Some(options) = exec
            && self.options.contains_id(opt!("posixbuiltins"))
        {
            *external = true;
            return self.external(name, args, fds, options).map(Stage::Running);
        }
        if matches!(precommand, None | Some("-" | "exec")) && self.functions.contains_key(name) {
            let result = self.call_function(name, args, fds)?;
            return Ok(Stage::Finished(result));
        }
        if precommand.is_none() && name == b"command" && !args.is_empty() {
            return self.simple(args, fds, Some("command"), None, external);
        }
        if precommand.is_none() && name.starts_with(b"%") {
            return self.job_builtin("fg", words, fds).map(Stage::Finished);
        }
        if let Some(result) = self.builtin(name, args, fds) {
            return result.map(Stage::Finished);
        }
        let status = match name.as_slice() {
            b":" | b"true" => Ok(0),
            b"false" => Ok(1),
            b"echo" => {
                let bytes = if self.options.contains_id(opt!("bsdecho")) {
                    let mut a = vec![b"-E".to_vec()];
                    a.extend_from_slice(args);
                    output::output(true, &a)?
                } else {
                    output::output(true, args)?
                };
                if let Ok(mut out) = platform::file(fds, 1) {
                    out.write_all(&bytes)?;
                }
                Ok(0)
            }
            b"exit" | b"return" => {
                if name == b"exit" && self.warn_jobs(fds)? {
                    return Ok(Stage::Finished(1));
                }
                let name = String::from_utf8_lossy(name);
                let code = match args {
                    [] => self.last,
                    [n] => self.math(&String::from_utf8_lossy(n))?.integer() as i32,
                    _ => return Err(Fault::error(format!("{name}: too many arguments"))),
                };
                self.jump = Some(if name == "exit" {
                    self.explicit_exit_status = Some(code);
                    if self.defer_exit {
                        Jump::DeferredExit(code)
                    } else {
                        Jump::Exit
                    }
                } else {
                    Jump::Return
                });
                Ok(code)
            }
            b"cd" => self.cd(args, fds).map_err(|e| Fault {
                builtin: Some("cd"),
                ..e
            }),
            _ if precommand == Some("builtin") => Err(Fault::error(format!(
                "no such builtin: {}",
                String::from_utf8_lossy(name)
            ))),
            _ => {
                *external = true;
                let result = self.external(
                    name,
                    args,
                    fds,
                    exec.unwrap_or(&builtins::ExecOptions {
                        login: precommand == Some("-"),
                        default_path,
                        ..Default::default()
                    }),
                );
                if matches!(&result, Err(e) if e.code == 127)
                    && !name.contains(&b'/')
                    && self
                        .functions
                        .contains_key(b"command_not_found_handler".as_slice())
                {
                    let mut child = self.subshell(false);
                    return child
                        .call_function(b"command_not_found_handler", words, fds)
                        .map(Stage::Finished);
                }
                return result.map(Stage::Running);
            }
        }?;
        Ok(Stage::Finished(status))
    }

    fn cd(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let stack = if self.options.contains_id(opt!("autopushd")) {
            let mut stack = self.get("dirstack").map(Data::fields).unwrap_or_default();
            stack.insert(0, word::directory_bytes(&self.cwd));
            Some(stack)
        } else {
            None
        };
        self.change_directory(args, fds, stack)
    }

    fn abbreviate_home(&mut self, entries: &mut [Vec<u8>]) {
        let Some(home) = self.get("HOME").map(Data::scalar).filter(|h| !h.is_empty()) else {
            return;
        };
        for entry in entries {
            if entry == &home
                || entry
                    .strip_prefix(home.as_slice())
                    .is_some_and(|s| s.starts_with(b"/"))
            {
                entry.splice(..home.len(), *b"~");
            }
        }
    }

    fn dirs(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut flags = Vec::new();
        while let Some((arg, tail)) = args.split_first() {
            let Some(letters) = arg.strip_prefix(b"-") else {
                break;
            };
            args = tail;
            if letters == b"-" {
                break;
            }
            if !letters.iter().all(|b| b"cplv".contains(b)) {
                return Err(Fault::error("dirs: bad option"));
            }
            flags.extend_from_slice(letters);
        }
        let numbered = flags.contains(&b'v');
        let per_line = numbered || flags.contains(&b'p');
        if !per_line && (!args.is_empty() || flags.contains(&b'c')) {
            self.assign("dirstack", Data::Array(args.to_vec()), false, fds)?;
            return Ok(0);
        }
        let mut entries = vec![word::directory_bytes(&self.cwd)];
        entries.extend(self.get("dirstack").map(Data::fields).unwrap_or_default());
        if !flags.contains(&b'l') {
            self.abbreviate_home(&mut entries);
        }
        if numbered {
            for (i, entry) in entries.iter_mut().enumerate() {
                entry.splice(..0, format!("{i}\t").bytes());
            }
        }
        let mut out = platform::file(fds, 1)?;
        out.write_all(&entries.join(if per_line { &b'\n' } else { &b' ' }))?;
        out.write_all(b"\n")?;
        Ok(0)
    }

    fn change_directory(
        &mut self,
        args: &[Vec<u8>],
        fds: &Descriptors,
        stack: Option<Vec<Vec<u8>>>,
    ) -> Result<i32> {
        let mut args = args;
        let mut physical = false;
        let mut quiet = false;
        while let Some((first, tail)) = args.split_first() {
            match first.as_slice() {
                b"--" => {
                    args = tail;
                    break;
                }
                b"-P" => physical = true,
                b"-L" => physical = false,
                b"-q" => quiet = true,
                _ => break,
            }
            args = tail;
        }
        let dest = match args {
            [] => PathBuf::from(word::native(
                &self
                    .get("HOME")
                    .ok_or_else(|| Fault::error("HOME not set"))?
                    .scalar(),
            )?),
            [s] if s == b"-" => self
                .old_cwd
                .clone()
                .ok_or_else(|| Fault::error("OLDPWD not set"))?,
            [s] => PathBuf::from(word::native(s)?),
            _ => return Err(Fault::error("too many arguments")),
        };
        let mut search = vec![];
        if dest.is_relative() && !dest.starts_with(".") && !dest.starts_with("..") {
            if let Some(Parameter {
                data: Data::Array(dirs),
                ..
            }) = self.variables.get("cdpath")
            {
                for d in dirs {
                    search.push(PathBuf::from(word::native(d)?));
                }
            } else if let Some(value) = self.get("CDPATH") {
                search.extend(env::split_paths(word::native(&value.scalar())?));
            }
        }
        if !search
            .iter()
            .any(|p| p.as_os_str().is_empty() || p == std::path::Path::new("."))
        {
            search.insert(0, PathBuf::new());
        }
        let mut failure = None;
        let mut selected = None;
        let resolve = if physical {
            platform::physical_directory
        } else {
            platform::directory
        };
        for dir in search {
            let candidate = self.cwd.join(&dir).join(&dest);
            match resolve(&candidate) {
                Ok(path) => {
                    selected = Some((
                        path,
                        !dir.as_os_str().is_empty() && dir != std::path::Path::new("."),
                    ));
                    break;
                }
                Err(e) => {
                    if failure.is_none() || e.kind() != io::ErrorKind::NotFound {
                        failure = Some(e);
                    }
                }
            }
        }
        let mut parts = dest.components();
        if selected.is_none()
            && self.options.contains_id(opt!("cdablevars"))
            && let Some(std::path::Component::Normal(name)) = parts.next()
            && let Some(bytes) = self.named_directory(name.as_encoded_bytes())
        {
            let path = self.cwd.join(word::native(&bytes)?).join(parts.as_path());
            if let Ok(path) = resolve(&path) {
                selected = Some((path, self.options.contains_id(opt!("interactive"))));
            }
        }
        let (path, searched) = selected.ok_or_else(|| {
            Fault::path(
                &dest.to_string_lossy(),
                failure.unwrap_or_else(|| io::ErrorKind::NotFound.into()),
            )
        })?;
        if let Some(stack) = stack {
            self.assign("dirstack", Data::Array(stack), false, fds)?;
        }
        self.old_cwd = Some(std::mem::replace(&mut self.cwd, path));
        let old = self.old_cwd.clone().unwrap();
        let cwd = self.cwd.clone();
        self.environment.set("OLDPWD", old.as_os_str());
        self.environment.set("PWD", cwd.as_os_str());
        if !quiet
            && !self.options.contains_id(opt!("cdsilent"))
            && (searched || args.first().is_some_and(|s| s == b"-"))
        {
            writeln!(platform::file(fds, 1)?, "{}", self.cwd.display())?;
        }
        Ok(0)
    }
    fn external(
        &self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
        options: &builtins::ExecOptions,
    ) -> Result<platform::Child> {
        self.launch_external(
            name,
            args,
            fds,
            options,
            if self.monitor_foreground() {
                platform::Launch::Group
            } else {
                platform::Launch::Inherited
            },
        )
    }
    fn launch_external(
        &self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
        options: &builtins::ExecOptions,
        launch: platform::Launch<'_>,
    ) -> Result<platform::Child> {
        let native = word::native(name)?;
        let argv = args
            .iter()
            .map(|arg| word::native(arg))
            .collect::<Result<Vec<_>>>()?;
        let mut environment = self.child_environment();
        environment.clear_for_exec = options.clear_env;
        environment.use_default_path = options.default_path;
        if !options.default_path && std::path::Path::new(native).file_name() == Some(native) {
            environment.preferred_command = self.find_command(native, false);
        }
        #[cfg(unix)]
        {
            environment.replace_process = options.replace
                && self.owns_process
                && !self.in_pipeline
                && self.substitution_files.is_empty()
                && !self.jobs.has_substitution_files()
                && !self.persistent_relays.active();
        }
        if let Some(zero) = &options.argv0 {
            environment.set("ARGV0", word::native(zero)?);
        } else if options.login && environment.get("ARGV0").is_none() {
            let mut zero = std::ffi::OsString::from("-");
            zero.push(native);
            environment.set("ARGV0", &zero);
        }
        #[cfg(unix)]
        let mut inherited;
        #[cfg(unix)]
        let fds = if self.substitution_pipes.is_empty() {
            fds
        } else {
            inherited = fds.clone();
            self.inherit_substitution_pipes(&mut inherited)?;
            &inherited
        };
        let child =
            platform::spawn(native, &argv, &self.cwd, fds, &environment, launch).map_err(|e| {
                let name = native.to_string_lossy();
                let (code, message) = if e.kind() == io::ErrorKind::NotFound {
                    let message = if name.contains('/') || cfg!(windows) && name.contains('\\') {
                        Fault::path(&name, e).message
                    } else {
                        format!("command not found: {name}")
                    };
                    (127, message)
                } else {
                    (126, Fault::path(&name, e).message)
                };
                Fault {
                    code,
                    ..Fault::error(message)
                }
            })?;
        Ok(child)
    }
}
