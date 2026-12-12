// Core builtins follow zsh Src/builtin.c. Paul Falstad's notice applies.
// See LICENSE.md.
use super::*;
use params::Numeric;
use std::io::Read;

pub(super) const DECLARATIONS: &[&str] = &[
    "typeset", "declare", "local", "integer", "float", "export", "readonly",
];
pub(super) const BUILTINS: &[&str] = &[
    ":",
    "true",
    "false",
    "echo",
    "print",
    "printf",
    "read",
    "set",
    "setopt",
    "unsetopt",
    "shift",
    "test",
    "[",
    "let",
    "eval",
    "source",
    ".",
    "type",
    "which",
    "whence",
    "pwd",
    "dirs",
    "popd",
    "pushd",
    "fc",
    "zmodload",
    "history",
    "r",
    "cd",
    "exit",
    "return",
    "unset",
    "break",
    "continue",
    "getopts",
    "trap",
    "times",
    "jobs",
    "wait",
    "fg",
    "bg",
    "disown",
    "kill",
    "suspend",
    "enable",
    "unfunction",
    "autoload",
    "functions",
    "emulate",
    "alias",
    "unalias",
    #[cfg(target_os = "linux")]
    "umask",
    "hash",
    "rehash",
    "unhash",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum BuiltinId {
    Colon,
    True,
    False,
    Echo,
    Exit,
    Return,
    Cd,
    Dot,
    Bracket,
    Alias,
    Autoload,
    Bg,
    Break,
    Continue,
    Dirs,
    Disown,
    Emulate,
    Enable,
    Eval,
    Fc,
    Fg,
    Functions,
    Getopts,
    Hash,
    History,
    Jobs,
    Kill,
    Let,
    Popd,
    Print,
    Printf,
    Pushd,
    Pwd,
    R,
    Read,
    Rehash,
    Set,
    Setopt,
    Shift,
    Source,
    Suspend,
    Test,
    Times,
    Trap,
    Type,
    #[cfg(target_os = "linux")]
    Umask,
    Unalias,
    Unfunction,
    Unhash,
    Unset,
    Unsetopt,
    Wait,
    Whence,
    Which,
    Zmodload,
    Bindkey,
    Compadd,
    Comparguments,
    Compdescribe,
    Compfiles,
    Compgroups,
    Compquote,
    Compset,
    Comptags,
    Comptry,
    Compvalues,
    Echoti,
    #[cfg(target_os = "linux")]
    Limit,
    Strftime,
    Syserror,
    Sysopen,
    Sysread,
    Sysseek,
    Syswrite,
    #[cfg(target_os = "linux")]
    Ulimit,
    #[cfg(target_os = "linux")]
    Unlimit,
    Zformat,
    Zle,
    Zparseopts,
    Zpty,
    Zregexparse,
    Zstyle,
}

pub(crate) const BUILTIN_MAP: &[(&str, BuiltinId)] = &[
    (".", BuiltinId::Dot),
    (":", BuiltinId::Colon),
    ("[", BuiltinId::Bracket),
    ("alias", BuiltinId::Alias),
    ("autoload", BuiltinId::Autoload),
    ("bg", BuiltinId::Bg),
    ("bindkey", BuiltinId::Bindkey),
    ("break", BuiltinId::Break),
    ("cd", BuiltinId::Cd),
    ("compadd", BuiltinId::Compadd),
    ("comparguments", BuiltinId::Comparguments),
    ("compdescribe", BuiltinId::Compdescribe),
    ("compfiles", BuiltinId::Compfiles),
    ("compgroups", BuiltinId::Compgroups),
    ("compquote", BuiltinId::Compquote),
    ("compset", BuiltinId::Compset),
    ("comptags", BuiltinId::Comptags),
    ("comptry", BuiltinId::Comptry),
    ("compvalues", BuiltinId::Compvalues),
    ("continue", BuiltinId::Continue),
    ("dirs", BuiltinId::Dirs),
    ("disown", BuiltinId::Disown),
    ("echo", BuiltinId::Echo),
    ("echoti", BuiltinId::Echoti),
    ("emulate", BuiltinId::Emulate),
    ("enable", BuiltinId::Enable),
    ("eval", BuiltinId::Eval),
    ("exit", BuiltinId::Exit),
    ("false", BuiltinId::False),
    ("fc", BuiltinId::Fc),
    ("fg", BuiltinId::Fg),
    ("functions", BuiltinId::Functions),
    ("getopts", BuiltinId::Getopts),
    ("hash", BuiltinId::Hash),
    ("history", BuiltinId::History),
    ("jobs", BuiltinId::Jobs),
    ("kill", BuiltinId::Kill),
    ("let", BuiltinId::Let),
    #[cfg(target_os = "linux")]
    ("limit", BuiltinId::Limit),
    ("popd", BuiltinId::Popd),
    ("print", BuiltinId::Print),
    ("printf", BuiltinId::Printf),
    ("pushd", BuiltinId::Pushd),
    ("pwd", BuiltinId::Pwd),
    ("r", BuiltinId::R),
    ("read", BuiltinId::Read),
    ("rehash", BuiltinId::Rehash),
    ("return", BuiltinId::Return),
    ("set", BuiltinId::Set),
    ("setopt", BuiltinId::Setopt),
    ("shift", BuiltinId::Shift),
    ("source", BuiltinId::Source),
    ("strftime", BuiltinId::Strftime),
    ("suspend", BuiltinId::Suspend),
    ("syserror", BuiltinId::Syserror),
    ("sysopen", BuiltinId::Sysopen),
    ("sysread", BuiltinId::Sysread),
    ("sysseek", BuiltinId::Sysseek),
    ("syswrite", BuiltinId::Syswrite),
    ("test", BuiltinId::Test),
    ("times", BuiltinId::Times),
    ("trap", BuiltinId::Trap),
    ("true", BuiltinId::True),
    ("type", BuiltinId::Type),
    #[cfg(target_os = "linux")]
    ("ulimit", BuiltinId::Ulimit),
    #[cfg(target_os = "linux")]
    ("umask", BuiltinId::Umask),
    ("unalias", BuiltinId::Unalias),
    ("unfunction", BuiltinId::Unfunction),
    ("unhash", BuiltinId::Unhash),
    #[cfg(target_os = "linux")]
    ("unlimit", BuiltinId::Unlimit),
    ("unset", BuiltinId::Unset),
    ("unsetopt", BuiltinId::Unsetopt),
    ("wait", BuiltinId::Wait),
    ("whence", BuiltinId::Whence),
    ("which", BuiltinId::Which),
    ("zformat", BuiltinId::Zformat),
    ("zle", BuiltinId::Zle),
    ("zmodload", BuiltinId::Zmodload),
    ("zparseopts", BuiltinId::Zparseopts),
    ("zpty", BuiltinId::Zpty),
    ("zregexparse", BuiltinId::Zregexparse),
    ("zstyle", BuiltinId::Zstyle),
];

impl BuiltinId {
    #[inline]
    pub(crate) const fn lookup(name: &str) -> Option<Self> {
        match name.as_bytes() {
            b"." => Some(Self::Dot),
            b":" => Some(Self::Colon),
            b"[" => Some(Self::Bracket),
            b"alias" => Some(Self::Alias),
            b"autoload" => Some(Self::Autoload),
            b"bg" => Some(Self::Bg),
            b"bindkey" => Some(Self::Bindkey),
            b"break" => Some(Self::Break),
            b"cd" => Some(Self::Cd),
            b"compadd" => Some(Self::Compadd),
            b"comparguments" => Some(Self::Comparguments),
            b"compdescribe" => Some(Self::Compdescribe),
            b"compfiles" => Some(Self::Compfiles),
            b"compgroups" => Some(Self::Compgroups),
            b"compquote" => Some(Self::Compquote),
            b"compset" => Some(Self::Compset),
            b"comptags" => Some(Self::Comptags),
            b"comptry" => Some(Self::Comptry),
            b"compvalues" => Some(Self::Compvalues),
            b"continue" => Some(Self::Continue),
            b"dirs" => Some(Self::Dirs),
            b"disown" => Some(Self::Disown),
            b"echo" => Some(Self::Echo),
            b"echoti" => Some(Self::Echoti),
            b"emulate" => Some(Self::Emulate),
            b"enable" => Some(Self::Enable),
            b"eval" => Some(Self::Eval),
            b"exit" => Some(Self::Exit),
            b"false" => Some(Self::False),
            b"fc" => Some(Self::Fc),
            b"fg" => Some(Self::Fg),
            b"functions" => Some(Self::Functions),
            b"getopts" => Some(Self::Getopts),
            b"hash" => Some(Self::Hash),
            b"history" => Some(Self::History),
            b"jobs" => Some(Self::Jobs),
            b"kill" => Some(Self::Kill),
            b"let" => Some(Self::Let),
            #[cfg(target_os = "linux")]
            b"limit" => Some(Self::Limit),
            b"popd" => Some(Self::Popd),
            b"print" => Some(Self::Print),
            b"printf" => Some(Self::Printf),
            b"pushd" => Some(Self::Pushd),
            b"pwd" => Some(Self::Pwd),
            b"r" => Some(Self::R),
            b"read" => Some(Self::Read),
            b"rehash" => Some(Self::Rehash),
            b"return" => Some(Self::Return),
            b"set" => Some(Self::Set),
            b"setopt" => Some(Self::Setopt),
            b"shift" => Some(Self::Shift),
            b"source" => Some(Self::Source),
            b"strftime" => Some(Self::Strftime),
            b"suspend" => Some(Self::Suspend),
            b"syserror" => Some(Self::Syserror),
            b"sysopen" => Some(Self::Sysopen),
            b"sysread" => Some(Self::Sysread),
            b"sysseek" => Some(Self::Sysseek),
            b"syswrite" => Some(Self::Syswrite),
            b"test" => Some(Self::Test),
            b"times" => Some(Self::Times),
            b"trap" => Some(Self::Trap),
            b"true" => Some(Self::True),
            b"type" => Some(Self::Type),
            #[cfg(target_os = "linux")]
            b"ulimit" => Some(Self::Ulimit),
            #[cfg(target_os = "linux")]
            b"umask" => Some(Self::Umask),
            b"unalias" => Some(Self::Unalias),
            b"unfunction" => Some(Self::Unfunction),
            b"unhash" => Some(Self::Unhash),
            #[cfg(target_os = "linux")]
            b"unlimit" => Some(Self::Unlimit),
            b"unset" => Some(Self::Unset),
            b"unsetopt" => Some(Self::Unsetopt),
            b"wait" => Some(Self::Wait),
            b"whence" => Some(Self::Whence),
            b"which" => Some(Self::Which),
            b"zformat" => Some(Self::Zformat),
            b"zle" => Some(Self::Zle),
            b"zmodload" => Some(Self::Zmodload),
            b"zparseopts" => Some(Self::Zparseopts),
            b"zpty" => Some(Self::Zpty),
            b"zregexparse" => Some(Self::Zregexparse),
            b"zstyle" => Some(Self::Zstyle),
            _ => None,
        }
    }

    #[inline]
    pub(crate) const fn is_simple(self) -> bool {
        matches!(
            self,
            Self::Colon
                | Self::True
                | Self::False
                | Self::Echo
                | Self::Exit
                | Self::Return
                | Self::Cd
        )
    }

    #[inline]
    pub(crate) const fn module_feature(self) -> Option<usize> {
        match self {
            Self::Bindkey => Some(const { modules::feature_id('b', "bindkey") }),
            Self::Compadd => Some(const { modules::feature_id('b', "compadd") }),
            Self::Comparguments => Some(const { modules::feature_id('b', "comparguments") }),
            Self::Compdescribe => Some(const { modules::feature_id('b', "compdescribe") }),
            Self::Compfiles => Some(const { modules::feature_id('b', "compfiles") }),
            Self::Compgroups => Some(const { modules::feature_id('b', "compgroups") }),
            Self::Compquote => Some(const { modules::feature_id('b', "compquote") }),
            Self::Compset => Some(const { modules::feature_id('b', "compset") }),
            Self::Comptags => Some(const { modules::feature_id('b', "comptags") }),
            Self::Comptry => Some(const { modules::feature_id('b', "comptry") }),
            Self::Compvalues => Some(const { modules::feature_id('b', "compvalues") }),
            Self::Echoti => Some(const { modules::feature_id('b', "echoti") }),
            #[cfg(target_os = "linux")]
            Self::Limit => Some(const { modules::feature_id('b', "limit") }),
            Self::Strftime => Some(const { modules::feature_id('b', "strftime") }),
            Self::Syserror => Some(const { modules::feature_id('b', "syserror") }),
            Self::Sysopen => Some(const { modules::feature_id('b', "sysopen") }),
            Self::Sysread => Some(const { modules::feature_id('b', "sysread") }),
            Self::Sysseek => Some(const { modules::feature_id('b', "sysseek") }),
            Self::Syswrite => Some(const { modules::feature_id('b', "syswrite") }),
            #[cfg(target_os = "linux")]
            Self::Ulimit => Some(const { modules::feature_id('b', "ulimit") }),
            #[cfg(target_os = "linux")]
            Self::Unlimit => Some(const { modules::feature_id('b', "unlimit") }),
            Self::Zformat => Some(const { modules::feature_id('b', "zformat") }),
            Self::Zle => Some(const { modules::feature_id('b', "zle") }),
            Self::Zparseopts => Some(const { modules::feature_id('b', "zparseopts") }),
            Self::Zpty => Some(const { modules::feature_id('b', "zpty") }),
            Self::Zregexparse => Some(const { modules::feature_id('b', "zregexparse") }),
            Self::Zstyle => Some(const { modules::feature_id('b', "zstyle") }),
            _ => None,
        }
    }

    #[inline]
    pub(crate) const fn is_core(self) -> bool {
        self.module_feature().is_none()
    }
}

#[inline]
pub(crate) const fn is_core_builtin(name: &str) -> bool {
    matches!(BuiltinId::lookup(name), Some(id) if id.is_core())
}

const fn builtin_str_lt(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut i = 0;
    let len = if a.len() < b.len() { a.len() } else { b.len() };
    while i < len {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
        i += 1;
    }
    a.len() < b.len()
}

const _: () = {
    let mut i = 0;
    let mut core_count = 0;
    let mut module_count = 0;
    while i < BUILTIN_MAP.len() {
        let (name, id) = BUILTIN_MAP[i];
        if i > 0 {
            assert!(
                builtin_str_lt(BUILTIN_MAP[i - 1].0, name),
                "BUILTIN_MAP must be sorted"
            );
        }
        assert!(
            matches!(BuiltinId::lookup(name), Some(found) if found as u8 == id as u8),
            "BuiltinId::lookup must match BUILTIN_MAP"
        );
        if id.is_core() {
            core_count += 1;
        } else {
            module_count += 1;
        }
        i += 1;
    }
    assert!(
        core_count == BUILTINS.len(),
        "core BuiltinId count must match BUILTINS"
    );
    let mut b = 0;
    while b < BUILTINS.len() {
        assert!(
            is_core_builtin(BUILTINS[b]),
            "every BUILTINS entry must be a core BuiltinId"
        );
        b += 1;
    }
    let mut f = 0;
    let mut module_builtins = 0;
    while f < modules::FEATURES.len() {
        let feat = modules::FEATURES[f];
        if feat.kind == 'b' {
            module_builtins += 1;
            assert!(
                matches!(
                    BuiltinId::lookup(feat.name),
                    Some(id) if matches!(id.module_feature(), Some(fid) if fid == f)
                ),
                "every module builtin feature must map to a BuiltinId"
            );
        }
        f += 1;
    }
    assert!(
        module_count == module_builtins,
        "module BuiltinId count must match catalog b: features"
    );
};
enum Initializer {
    Globbed(Data),
    Value(Data),
    Indexed(Vec<ArrayItem>),
}
struct ArrayItem<T = Vec<u8>> {
    key: Option<(Vec<u8>, bool)>,
    value: T,
}
struct Assignment {
    name: String,
    data: Initializer,
    append: bool,
}
enum Operand<T = Vec<u8>> {
    Word(T),
    Assign(Assignment),
}
#[derive(Default)]
pub(super) struct ExecOptions {
    pub argv0: Option<Vec<u8>>,
    pub clear_env: bool,
    pub default_path: bool,
    #[cfg(unix)]
    pub replace: bool,
    pub login: bool,
}

impl ExecOptions {
    fn parse(
        words: &mut std::iter::Peekable<impl Iterator<Item = expansion::Field>>,
    ) -> Result<Self> {
        let mut options = Self {
            #[cfg(unix)]
            replace: true,
            ..Default::default()
        };
        while words
            .peek()
            .is_some_and(|w| w.bytes.starts_with(b"-") && w.bytes.len() > 1)
        {
            let option = words.next().unwrap().bytes;
            if words.peek().is_none() {
                return Err(Fault::error("exec requires a command to execute"));
            }
            if option == b"--" {
                break;
            }
            for (i, flag) in option[1..].iter().enumerate() {
                match flag {
                    b'l' => options.login = true,
                    b'c' => options.clear_env = true,
                    b'a' => {
                        options.argv0 = Some(if option.len() > i + 2 {
                            option[i + 2..].to_vec()
                        } else {
                            let zero = words.next().unwrap().bytes;
                            if words.peek().is_none() {
                                return Err(Fault::error("exec flag -a requires a parameter"));
                            }
                            zero
                        });
                        break;
                    }
                    _ => {
                        return Err(Fault::error(format!(
                            "unknown exec flag -{}",
                            *flag as char
                        )));
                    }
                }
            }
        }
        if words.next_if(|w| w.bytes == b"-").is_some() {
            options.login = true;
        }
        Ok(options)
    }
}

pub(super) struct Prepared {
    pub(super) exec: Option<ExecOptions>,
    pub(super) words: Vec<Vec<u8>>,
    declaration: Vec<Operand>,
    pub(super) nullcmd: bool,
    alias: Option<Vec<u8>>,
    pub(super) precommand: Option<&'static str>,
}

const _: () = assert!(OPTION_NAMES.len() <= u16::MAX as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OptionId(u16);

impl OptionId {
    pub(crate) const fn from_name(name: &str) -> Self {
        let want = name.as_bytes();
        let mut i = 0;
        while i < OPTION_NAMES.len() {
            let candidate = OPTION_NAMES[i].as_bytes();
            if candidate.len() == want.len() {
                let mut j = 0;
                let mut eq = true;
                while j < want.len() {
                    if candidate[j] != want[j] {
                        eq = false;
                        break;
                    }
                    j += 1;
                }
                if eq {
                    return Self(i as u16);
                }
            }
            i += 1;
        }
        panic!("unknown shell option")
    }

    pub(crate) const fn from_index(index: usize) -> Self {
        assert!(index < OPTION_NAMES.len());
        Self(index as u16)
    }

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

// Each invocation saves the option set for LOCAL_OPTIONS. The option names
// are fixed, so copying three words suffices even for deeply nested widgets.
#[derive(Clone, Copy, Default)]
pub(super) struct ShellOptions([u64; OPTION_NAMES.len().div_ceil(64)]);
impl ShellOptions {
    fn index(name: &str) -> Option<OptionId> {
        static INDEX: std::sync::LazyLock<HashMap<&str, OptionId>> =
            std::sync::LazyLock::new(|| {
                OPTION_NAMES
                    .iter()
                    .enumerate()
                    .map(|(i, &s)| (s, OptionId::from_index(i)))
                    .collect()
            });
        INDEX.get(name).copied()
    }
    #[inline]
    pub(crate) fn contains_id(&self, id: OptionId) -> bool {
        let i = id.index();
        self.0[i / 64] & (1 << (i % 64)) != 0
    }
    #[inline]
    pub(crate) fn insert_id(&mut self, id: OptionId) -> bool {
        let i = id.index();
        let bit = 1 << (i % 64);
        let old = self.0[i / 64];
        self.0[i / 64] |= bit;
        old & bit == 0
    }
    #[inline]
    pub(crate) fn remove_id(&mut self, id: OptionId) -> bool {
        let i = id.index();
        let bit = 1 << (i % 64);
        let old = self.0[i / 64];
        self.0[i / 64] &= !bit;
        old & bit != 0
    }
    pub fn contains(&self, name: &str) -> bool {
        Self::index(name).is_some_and(|id| self.contains_id(id))
    }
    pub fn insert(&mut self, name: &str) -> bool {
        let Some(id) = Self::index(name) else {
            return false;
        };
        self.insert_id(id)
    }
    pub fn remove(&mut self, name: &str) -> bool {
        let Some(id) = Self::index(name) else {
            return false;
        };
        self.remove_id(id)
    }
    pub(super) fn apply(&mut self, mask: Self, values: Self) {
        for ((word, mask), value) in self.0.iter_mut().zip(mask.0).zip(values.0) {
            *word = (*word & !mask) | value;
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &'static str> + '_ {
        OPTION_NAMES
            .iter()
            .enumerate()
            .filter(|(i, _)| self.0[i / 64] & (1 << (i % 64)) != 0)
            .map(|(_, &s)| s)
    }
}
impl<T: AsRef<str>> FromIterator<T> for ShellOptions {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut opts = Self::default();
        for name in iter {
            opts.insert(name.as_ref());
        }
        opts
    }
}

pub(super) const OPTION_NAMES: &[&str] = &[
    "aliases",
    "aliasfuncdef",
    "allexport",
    "alwayslastprompt",
    "alwaystoend",
    "appendcreate",
    "appendhistory",
    "autocd",
    "autocontinue",
    "autolist",
    "automenu",
    "autonamedirs",
    "autoparamkeys",
    "autoparamslash",
    "autopushd",
    "autoremoveslash",
    "autoresume",
    "badpattern",
    "banghist",
    "bareglobqual",
    "bashautolist",
    "bashrematch",
    "beep",
    "bgnice",
    "braceccl",
    "bsdecho",
    "caseglob",
    "casematch",
    "casepaths",
    "cbases",
    "cdablevars",
    "cdsilent",
    "chasedots",
    "chaselinks",
    "checkjobs",
    "checkrunningjobs",
    "clobber",
    "clobberempty",
    "combiningchars",
    "completealiases",
    "completeinword",
    "continueonerror",
    "correct",
    "correctall",
    "cprecedences",
    "cshjunkiehistory",
    "cshjunkieloops",
    "cshjunkiequotes",
    "cshnullcmd",
    "cshnullglob",
    "debugbeforecmd",
    "dvorak",
    "emacs",
    "equals",
    "errexit",
    "errreturn",
    "evallineno",
    "exec",
    "extendedglob",
    "extendedhistory",
    "flowcontrol",
    "forcefloat",
    "functionargzero",
    "glob",
    "globalexport",
    "globalrcs",
    "globassign",
    "globcomplete",
    "globdots",
    "globstarshort",
    "globsubst",
    "hashcmds",
    "hashdirs",
    "hashexecutablesonly",
    "hashlistall",
    "histallowclobber",
    "histbeep",
    "histexpiredupsfirst",
    "histfcntllock",
    "histfindnodups",
    "histignorealldups",
    "histignoredups",
    "histignorespace",
    "histlexwords",
    "histnofunctions",
    "histnostore",
    "histreduceblanks",
    "histsavebycopy",
    "histsavenodups",
    "histsubstpattern",
    "histverify",
    "hup",
    "ignorebraces",
    "ignoreclosebraces",
    "ignoreeof",
    "incappendhistory",
    "incappendhistorytime",
    "interactive",
    "interactivecomments",
    "ksharrays",
    "kshautoload",
    "kshglob",
    "kshoptionprint",
    "kshtypeset",
    "kshzerosubscript",
    "listambiguous",
    "listbeep",
    "listpacked",
    "listrowsfirst",
    "listtypes",
    "localloops",
    "localoptions",
    "localpatterns",
    "localtraps",
    "login",
    "longlistjobs",
    "magicequalsubst",
    "mailwarning",
    "markdirs",
    "menucomplete",
    "monitor",
    "multibyte",
    "multifuncdef",
    "multios",
    "nomatch",
    "notify",
    "nullglob",
    "numericglobsort",
    "octalzeroes",
    "overstrike",
    "pathdirs",
    "pathscript",
    "pipefail",
    "posixaliases",
    "posixargzero",
    "posixbuiltins",
    "posixcd",
    "posixidentifiers",
    "posixjobs",
    "posixstrings",
    "posixtraps",
    "printeightbit",
    "printexitvalue",
    "privileged",
    "promptbang",
    "promptcr",
    "promptpercent",
    "promptsp",
    "promptsubst",
    "pushdignoredups",
    "pushdminus",
    "pushdsilent",
    "pushdtohome",
    "rcexpandparam",
    "rcquotes",
    "norcs",
    "recexact",
    "rematchpcre",
    "rmstarsilent",
    "rmstarwait",
    "sharehistory",
    "shfileexpansion",
    "shglob",
    "shinstdin",
    "shnullcmd",
    "shoptionletters",
    "shortloops",
    "shortrepeat",
    "shwordsplit",
    "singlecommand",
    "singlelinezle",
    "sourcetrace",
    "sunkeyboardhack",
    "transientrprompt",
    "trapsasync",
    "typesetsilent",
    "typesettounset",
    "nounset",
    "verbose",
    "vi",
    "warncreateglobal",
    "warnnestedvar",
    "xtrace",
    "zetacompilecache",
    "zle",
];

pub(super) fn option_default(name: &str, mode: &str) -> bool {
    match name {
        "aliases" | "alwayslastprompt" | "appendhistory" | "autolist" | "automenu"
        | "autoparamkeys" | "autoparamslash" | "autoremoveslash" | "beep" | "caseglob"
        | "casematch" | "clobber" | "debugbeforecmd" | "exec" | "flowcontrol" | "glob"
        | "globalrcs" | "hashcmds" | "hashdirs" | "hashlistall" | "histbeep" | "histsavebycopy"
        | "listambiguous" | "listbeep" | "listtypes" | "multibyte" | "promptcr" | "promptsp"
        | "rcs" | "zetacompilecache" => true,
        "aliasfuncdef"
        | "appendcreate"
        | "interactivecomments"
        | "ksharrays"
        | "kshautoload"
        | "pathscript"
        | "posixaliases"
        | "posixbuiltins"
        | "posixcd"
        | "posixidentifiers"
        | "posixjobs"
        | "posixstrings"
        | "posixtraps"
        | "promptsubst"
        | "rmstarsilent"
        | "shfileexpansion"
        | "shglob"
        | "shnullcmd"
        | "shoptionletters"
        | "shwordsplit"
        | "typesetsilent"
        | "typesettounset" => matches!(mode, "sh" | "ksh"),
        "badpattern" | "banghist" | "bgnice" | "functionargzero" | "nomatch" | "promptpercent"
        | "shortloops" => matches!(mode, "zsh" | "csh"),
        "bareglobqual" | "checkjobs" | "checkrunningjobs" | "equals" | "evallineno"
        | "globalexport" | "hup" | "multifuncdef" | "multios" | "notify" => mode == "zsh",
        "bsdecho" | "ignorebraces" | "octalzeroes" => mode == "sh",
        "cprecedences" | "globsubst" => mode != "zsh",
        "cshjunkiehistory" | "cshjunkieloops" | "cshjunkiequotes" | "cshnullcmd"
        | "cshnullglob" | "extendedhistory" | "globassign" => mode == "csh",
        "kshglob" | "kshoptionprint" | "localoptions" | "localtraps" | "promptbang"
        | "sharehistory" | "singlelinezle" => mode == "ksh",
        "unset" => mode != "csh",
        _ => false,
    }
}

pub(super) fn option_key(name: &str) -> (&str, bool) {
    let (name, negative) = match name {
        "nomatch" | "notify" => (name, false),
        name => name.strip_prefix("no").map_or((name, false), |s| (s, true)),
    };
    let (key, inverse) = match name {
        "rcs" => ("norcs", true),
        "unset" => ("nounset", true),
        "braceexpand" => ("ignorebraces", true),
        "dotglob" => ("globdots", false),
        "hashall" | "trackall" => ("hashcmds", false),
        "histappend" => ("appendhistory", false),
        "histexpand" => ("banghist", false),
        "log" => ("histnofunctions", true),
        "mailwarn" => ("mailwarning", false),
        "onecmd" => ("singlecommand", false),
        "physical" => ("chaselinks", false),
        "promptvars" => ("promptsubst", false),
        "stdin" => ("shinstdin", false),
        other => (other, false),
    };
    (key, inverse ^ negative)
}

impl Shell<'_> {
    fn assignment_value(
        &mut self,
        name: &str,
        value: &Value<'_>,
        append: bool,
        fds: &Descriptors,
    ) -> Result<Assignment> {
        let data = match value {
            Value::Scalar(s) => Initializer::Value(Data::Scalar(self.scalar(s, fds)?)),
            Value::Array(a) => {
                let mut fields = vec![];
                let mut indexed = false;
                let mut group = glob::Group::default();
                for &raw in a {
                    if raw.starts_with('[')
                        && let Ok(end) = expansion::balanced(raw, '[', ']')
                        && let Some((append, rhs)) = raw[end..]
                            .strip_prefix("+=")
                            .map(|s| (true, s))
                            .or_else(|| raw[end..].strip_prefix('=').map(|s| (false, s)))
                    {
                        indexed = true;
                        fields.push(ArrayItem {
                            key: Some((self.scalar(&raw[1..end - 1], fds)?, append)),
                            value: expansion::Field::literal(self.scalar(rhs, fds)?),
                        });
                    } else {
                        fields.extend(
                            self.fields(raw, fds, expansion::Mode::Argument)?
                                .into_iter()
                                .map(|value| ArrayItem { key: None, value }),
                        );
                    }
                }
                let mut items = vec![];
                for item in fields {
                    if item.key.is_some() {
                        items.push(ArrayItem {
                            key: item.key,
                            value: item.value.bytes,
                        });
                    } else {
                        let mut values = vec![];
                        item.value.filenames(
                            self,
                            fds,
                            self.options.contains_id(opt!("glob")),
                            &mut group,
                            &mut values,
                        )?;
                        items.extend(
                            values
                                .into_iter()
                                .map(|value| ArrayItem { key: None, value }),
                        );
                    }
                }
                group.finish()?;
                if indexed {
                    Initializer::Indexed(items)
                } else {
                    Initializer::Value(Data::Array(items.into_iter().map(|i| i.value).collect()))
                }
            }
        };
        Ok(Assignment {
            name: name.into(),
            data,
            append,
        })
    }
    fn glob_assignment(&mut self, raw: &str, fds: &Descriptors) -> Result<Initializer> {
        let fields = self.fields(raw, fds, expansion::Mode::GlobAssignment)?;
        if !fields
            .first()
            .is_some_and(|f| f.assignment_pattern(self.options.contains_id(opt!("extendedglob"))))
        {
            let value = fields
                .into_iter()
                .map(|f| f.bytes)
                .collect::<Vec<_>>()
                .join(&b' ');
            return Ok(Initializer::Value(Data::Scalar(value)));
        }
        let mut matches = vec![];
        let mut group = glob::Group::default();
        for field in fields {
            field.filenames(self, fds, true, &mut group, &mut matches)?;
        }
        group.finish()?;
        Ok(Initializer::Globbed(if matches.len() <= 1 {
            Data::Scalar(matches.pop().unwrap_or_default())
        } else {
            Data::Array(matches)
        }))
    }

    fn unset_parameter(
        &mut self,
        name: &str,
        index: Option<&str>,
        fds: &Descriptors,
    ) -> Result<()> {
        if name == "options"
            && !self.variables.contains_key(name)
            && self.modules.resolve('p', name)
            && let Some(index) = index
        {
            let key = self.scalar(index, fds)?;
            let name = String::from_utf8_lossy(&key)
                .to_ascii_lowercase()
                .replace('_', "");
            if OPTION_NAMES.contains(&option_key(&name).0) {
                self.set_option_entry(&key, b"off", fds);
            }
            return Ok(());
        }
        let mut p = self.current(name);
        if p.readonly {
            return Err(Fault::error(format!("read-only variable: {name}")));
        }
        if let Some(index) = index {
            match &mut p.data {
                Data::Association(map) => {
                    Arc::make_mut(map).remove(&self.scalar(index, fds)?);
                }
                data => {
                    if self.get(name).is_none() {
                        return Ok(());
                    }
                    let scalar = matches!(data, Data::Scalar(_));
                    let mut values = match data {
                        Data::Scalar(bytes) => params::characters(bytes),
                        Data::Array(values) => std::mem::take(values),
                        Data::Association(_) => unreachable!(),
                    };
                    let (start, end) = self.indices(index, values.len())?;
                    let start = start.max(0) as usize;
                    if start < values.len() {
                        let stop = end
                            .saturating_add(1)
                            .clamp(start as i64, values.len() as i64);
                        values.splice(start..stop as usize, (!scalar).then(Vec::new));
                    }
                    *data = if scalar {
                        Data::Scalar(values.concat())
                    } else {
                        Data::Array(values)
                    };
                }
            }
            self.store_param(name, p, fds)?;
        } else {
            if !params::prompt_names(name).is_empty() && !p.hide_special {
                if !p.unset {
                    p.unset = true;
                    p.data = Data::default();
                    self.store_single(name, p)?;
                }
                return Ok(());
            }
            if name == "OLDPWD" {
                self.old_cwd = None;
            }
            if name == "argv" {
                self.positional.clear();
            }
            let storage = params::path_scalar(name).unwrap_or(name);
            if (name == "options" || p.hide_special)
                && self.scopes.iter().any(|scope| scope.contains_key(name))
            {
                self.variables.insert(
                    name.into(),
                    Parameter {
                        unset: true,
                        hide_special: p.hide_special,
                        ..Default::default()
                    },
                );
            } else {
                self.variables.remove(storage);
            }
            self.environment.remove(storage);
        }
        Ok(())
    }

    fn initialize(
        &mut self,
        name: &str,
        data: Initializer,
        append: bool,
        fds: &Descriptors,
    ) -> Result<()> {
        let items = match data {
            Initializer::Value(data) if !append => return self.pipeline_assign(name, data, fds),
            Initializer::Value(data) => return self.assign(name, data, append, fds),
            Initializer::Globbed(data) => {
                return self.with_reference(name, |shell, target| {
                    if !target.contains('[') {
                        shell.unset_parameter(target, None, fds)?;
                    }
                    shell.assign(target, data, append, fds)
                });
            }
            Initializer::Indexed(items) => items,
        };
        self.with_reference(name, |s, n| s.initialize_indexed(n, items, append, fds))
    }

    fn initialize_indexed(
        &mut self,
        name: &str,
        items: Vec<ArrayItem>,
        append: bool,
        fds: &Descriptors,
    ) -> Result<()> {
        let mut p = self.current(name);
        if p.readonly {
            return Err(Fault::error(format!("read-only variable: {name}")));
        }
        if let Data::Association(map) = &mut p.data {
            let map = Arc::make_mut(map);
            if !append {
                map.clear();
            } else if p.live_options {
                // An alias in the update can refer to an option under another
                // key. Reapplying untouched entries would undo that change.
                let keys: HashSet<_> = items
                    .iter()
                    .filter_map(|item| item.key.as_ref().map(|(key, _)| key))
                    .collect();
                map.retain(|key, _| keys.contains(key));
            }
            for item in items {
                let (key, add) = item.key.ok_or_else(|| {
                    Fault::error("bad set of key/value pairs for associative array")
                })?;
                let entry = map.entry(key).or_default();
                if !add {
                    entry.clear();
                }
                entry.extend(item.value);
            }
        } else {
            let mut values = if append && matches!(p.data, Data::Array(_)) {
                p.data.fields()
            } else {
                vec![]
            };
            let mut next = values.len();
            for item in items {
                let mut add = false;
                if let Some((key, cat)) = item.key {
                    let key = String::from_utf8_lossy(&key);
                    let n = self.math(&key)?.integer();
                    next = if self.options.contains_id(opt!("ksharrays")) && n >= 0 {
                        n as usize
                    } else if n > 0 {
                        (n - 1) as usize
                    } else if n < 0 {
                        (values.len() as i64 + n) as usize
                    } else {
                        usize::MAX
                    };
                    add = cat;
                    if next >= 1_000_000 {
                        return Err(Fault::error(format!(
                            "bad subscript for direct array assignment: {key}"
                        )));
                    }
                }
                if next >= values.len() {
                    values.resize_with(next + 1, Vec::new);
                }
                if !add {
                    values[next].clear();
                }
                values[next].extend(item.value);
                next += 1;
            }
            p.data = Data::Array(values);
        }
        self.store_param(name, p, fds)
    }

    pub(super) fn prepare(
        &mut self,
        parts: &[Part<'_>],
        fds: &Descriptors,
        saved: &mut HashMap<String, Saved>,
        saved_hash: &mut Option<commands::CommandTable>,
    ) -> Result<Prepared> {
        self.substitution_status = None;
        let mut prefix = vec![];
        let mut words = vec![];
        let mut operands = vec![];
        let mut declaring = false;
        let mut alias = None;
        let mut precommand = None;
        let mut pending = Vec::new();
        let mut group = glob::Group::default();
        let mut generate = self.options.contains_id(opt!("glob"));
        for part in parts {
            match part {
                Part::Precommand("noglob") => generate = false,
                Part::Precommand("exec") => precommand = Some("exec"),
                Part::Precommand("builtin") => precommand = Some("builtin"),
                Part::Precommand("command") => precommand = Some("command"),
                Part::Precommand("-") => precommand = Some("-"),
                Part::Precommand("nocorrect") => {}
                Part::Precommand(p) => return Err(Fault::unsupported(format!("precommand {p}"))),
                Part::Word(w) => {
                    if pending.is_empty()
                        && precommand.is_none()
                        && !self.no_alias
                        && self.options.contains_id(opt!("aliases"))
                        && self.aliases.contains_key(w.as_bytes())
                        && !self.active_aliases.contains(w.as_bytes())
                    {
                        alias = Some(w.as_bytes().to_vec());
                    }
                    let fields = self.fields(w, fds, expansion::Mode::Argument)?;
                    if declaring {
                        operands.extend(fields.into_iter().map(Operand::Word));
                    } else {
                        if pending.is_empty() {
                            declaring = fields
                                .first()
                                .and_then(|f| std::str::from_utf8(&f.bytes).ok())
                                .is_some_and(|n| DECLARATIONS.contains(&n));
                        }
                        pending.extend(fields);
                    }
                }
                Part::Assignment {
                    name,
                    value,
                    append,
                } if declaring => {
                    operands.push(Operand::Assign(
                        self.assignment_value(name, value, *append, fds)?,
                    ));
                }
                Part::Assignment {
                    name,
                    value,
                    append,
                } => prefix.push((*name, value, *append)),
            }
        }
        let mut pending = pending.into_iter().peekable();
        if matches!(precommand, None | Some("builtin"))
            && alias.is_none()
            && (precommand.is_some() || !self.functions.contains_key(b"exec".as_slice()))
            && pending.next_if(|f| f.bytes == b"exec").is_some()
        {
            precommand = Some("exec");
        }
        let exec = (precommand == Some("exec"))
            .then(|| ExecOptions::parse(&mut pending))
            .transpose()?;
        for field in pending {
            let jobspec = field.bytes.starts_with(b"%")
                && words.first().is_none_or(|first: &Vec<u8>| {
                    first.starts_with(b"%")
                        || matches!(
                            first.as_slice(),
                            b"jobs" | b"wait" | b"fg" | b"bg" | b"disown" | b"kill"
                        )
                });
            field.filenames(self, fds, generate && !jobspec, &mut group, &mut words)?;
        }
        let mut declaration = vec![];
        for operand in operands {
            match operand {
                Operand::Word(field) => {
                    let mut values = vec![];
                    field.filenames(self, fds, generate, &mut group, &mut values)?;
                    declaration.extend(values.into_iter().map(Operand::Word));
                }
                Operand::Assign(a) => declaration.push(Operand::Assign(a)),
            }
        }
        group.finish()?;
        // Prefix assignment RHSs expand in order after command arguments.
        for (name, value, append) in prefix {
            let data = match value {
                Value::Scalar(raw) if generate && self.options.contains_id(opt!("globassign")) => {
                    self.glob_assignment(raw, fds)?
                }
                _ => self.assignment_value(name, value, append, fds)?.data,
            };
            let base = name.split('[').next().unwrap();
            if !words.is_empty() {
                let storage = params::path_scalar(base).unwrap_or(base);
                if matches!(storage, "PATH" | "PATHEXT") && saved_hash.is_none() {
                    *saved_hash = Some(std::mem::take(&mut self.command_cache));
                }
                saved
                    .entry(storage.to_owned())
                    .or_insert_with(|| self.snapshot(storage));
                // exec.c's ADDVAR_EXPORT unsets the old parameter under KSH_ARRAYS
                // after expanding the RHS, so a whole array can be shadowed by a scalar.
                if !declaring
                    && base == name
                    && self.options.contains_id(opt!("ksharrays"))
                    && matches!(data, Initializer::Value(Data::Scalar(_)))
                    && let Some(old) = self.variables.get(base)
                    && matches!(old.data, Data::Array(_) | Data::Association(_))
                    && old.tied_to.is_none()
                    && !old.live_options
                    && !old.readonly
                {
                    self.variables.remove(base);
                }
            }
            self.initialize(name, data, append, fds)?;
            if !declaring && !words.is_empty() || self.options.contains_id(opt!("allexport")) {
                let mut p = self.current(base);
                p.exported = true;
                self.store_param(base, p, fds)?;
            }
        }
        Ok(Prepared {
            exec,
            words,
            declaration,
            nullcmd: parts.is_empty(),
            precommand,
            alias,
        })
    }
    pub(super) fn trace_simple(&mut self, cmd: &Prepared, fds: &Descriptors) -> Result<()> {
        let prompt = self.current("PS4").data.scalar();
        // Expanding PS4 can itself evaluate commands.
        self.options.remove_id(opt!("xtrace"));
        let prefix = self.expand_prompt(String::from_utf8_lossy(&prompt).into_owned(), fds);
        self.options.insert_id(opt!("xtrace"));
        let Some(mut out) = self
            .source_trace_fd
            .as_deref()
            .or_else(|| platform::file(fds, 2).ok())
        else {
            return Ok(());
        };
        out.write_all(prefix.as_bytes())?;
        let mut words = cmd
            .words
            .iter()
            .map(|w| params::declaration_word(w))
            .collect::<Vec<_>>();
        for operand in &cmd.declaration {
            match operand {
                Operand::Word(w) => words.push(params::declaration_word(w)),
                Operand::Assign(a) => {
                    let mut text = a.name.as_bytes().to_vec();
                    text.extend_from_slice(if a.append { b"+=" } else { b"=" });
                    if let Initializer::Value(v) = &a.data {
                        text.extend(params::declaration_word(&v.clone().scalar()));
                    }
                    words.push(text);
                }
            }
        }
        out.write_all(&words.join(&b' '))?;
        writeln!(out)?;
        Ok(())
    }
    pub(super) fn execute_simple(
        &mut self,
        cmd: Prepared,
        fds: &Descriptors,
        external: &mut bool,
    ) -> Result<Stage> {
        if cmd.words.is_empty() && !cmd.nullcmd {
            return Ok(Stage::Finished(self.substitution_status.unwrap_or(0)));
        }
        // A command with a name supplies its own status. Only a bare
        // assignment inherits the status of a substitution in its operands.
        self.substitution_status = None;
        if let Some(name) = cmd.words.first().and_then(|n| std::str::from_utf8(n).ok())
            && DECLARATIONS.contains(&name)
        {
            return self
                .declarations(name, cmd.declaration, fds)
                .map(Stage::Finished);
        }
        let result = if let Some(alias) = cmd.alias {
            let mut source = self.aliases[&alias].clone();
            for arg in cmd.words.iter().skip(1) {
                source.push(b' ');
                source.extend(expansion::dollar_quote(arg, false));
            }
            self.active_aliases.insert(alias.clone());
            let result = self.evaluate(&source, self.name, fds).map(Stage::Finished);
            self.active_aliases.remove(&alias);
            result
        } else {
            self.simple(&cmd.words, fds, cmd.precommand, cmd.exec.as_ref(), external)
        };
        if let Some(last) = cmd.words.last() {
            self.previous_arg = last.clone();
        }
        result
    }
    fn declarations(&mut self, kind: &str, args: Vec<Operand>, fds: &Descriptors) -> Result<i32> {
        let mut flags = String::new();
        let mut remove = String::new();
        let mut precision = None;
        let mut width = 0;
        let mut keys = vec![];
        let mut names_only = false;
        let mut tie_separator = None;
        for arg in args {
            match arg {
                Operand::Word(v)
                    if keys.is_empty() && (v.starts_with(b"-") || v.starts_with(b"+")) =>
                {
                    let s = String::from_utf8_lossy(&v);
                    names_only |= s == "+";
                    let end = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
                    if end < s.len() {
                        let amount = s[end..]
                            .parse::<usize>()
                            .map_err(|_| Fault::error("invalid precision"))?
                            .min(1000);
                        if s[..end].ends_with(['L', 'R', 'Z']) {
                            width = amount;
                        } else {
                            precision = Some(amount);
                        }
                    }
                    for f in s[1..end].chars() {
                        if !"aAixrFgEulpfmhHUTtnLRZ-".contains(f) {
                            return Err(Fault::error(format!("{kind}: bad option: {f}")));
                        }
                    }
                    if s.starts_with('-') {
                        flags.push_str(&s[1..end]);
                    } else {
                        remove.push_str(&s[1..end]);
                    }
                }
                Operand::Word(v) => {
                    if flags.contains('T') && keys.len() == 2 && tie_separator.is_none() {
                        tie_separator = Some(v.first().copied().unwrap_or(0));
                        continue;
                    }
                    let s = String::from_utf8_lossy(&v);
                    if keys.is_empty()
                        && flags.ends_with(['i', 'F', 'E', 'L', 'R', 'Z'])
                        && !v.is_empty()
                        && v.iter().all(u8::is_ascii_digit)
                    {
                        let amount = s
                            .parse::<usize>()
                            .map_err(|_| Fault::error("invalid numeric argument"))?
                            .min(1000);
                        if flags.ends_with(['L', 'R', 'Z']) {
                            width = amount;
                        } else {
                            precision = Some(amount);
                        }
                        continue;
                    }
                    if let Some((n, v)) = s.split_once('=') {
                        keys.push((
                            n.to_owned(),
                            Some((Initializer::Value(Data::Scalar(v.as_bytes().into())), false)),
                        ));
                    } else {
                        keys.push((s.into_owned(), None));
                    }
                }
                Operand::Assign(a) => keys.push((a.name, Some((a.data, a.append)))),
            }
        }
        if remove.contains('f') || flags.contains('f') {
            let mut selected = std::collections::BTreeSet::new();
            let changing_trace =
                !keys.is_empty() && (flags.contains(['T', 't']) || remove.contains(['T', 't']));
            if keys.is_empty() {
                selected.extend(self.functions.keys().cloned());
            }
            for (spec, _) in keys {
                let pattern = self.compile_pattern(spec.as_bytes())?;
                selected.extend(
                    self.functions
                        .keys()
                        .filter(|k| {
                            if flags.contains('m') || remove.contains('m') {
                                pattern.matches(k)
                            } else {
                                k.as_slice() == spec.as_bytes()
                            }
                        })
                        .cloned(),
                );
            }
            let mut out = platform::file(fds, 1)?;
            for name in selected {
                if changing_trace {
                    let f = self.functions.get_mut(&name).unwrap();
                    f.trace.set(&flags, true);
                    f.trace.set(&remove, false);
                    continue;
                }
                if remove.contains('f') {
                    out.write_all(&name)?;
                } else {
                    self.functions[&name].print_definition(&name, "\t", &mut out)?;
                }
                out.write_all(b"\n")?;
            }
            return Ok(0);
        }
        if keys.is_empty() {
            for (name, p) in self.variables.iter() {
                if p.unset && p.hide_special {
                    continue;
                }
                if (!flags.contains('x') && kind != "export" || p.exported)
                    && (!flags.contains('r') && kind != "readonly" || p.readonly)
                    && (!flags.contains('n') || p.reference_depth.is_some())
                {
                    if flags.contains('n') {
                        let mut out = platform::file(fds, 1)?;
                        out.write_all(&p.assignment_text(name, false, false))?;
                        writeln!(out)?;
                        continue;
                    }
                    if flags.contains('p') {
                        let mut out = platform::file(fds, 1)?;
                        out.write_all(&p.declaration(name, precision == Some(1), kind, None))?;
                        writeln!(out)?;
                        continue;
                    }
                    if self.options.contains_id(opt!("posixbuiltins")) && kind == "typeset" {
                        let local = self.scopes.iter().any(|s| s.contains_key(name));
                        let description = p.type_description(name, local);
                        let mut out = platform::file(fds, 1)?;
                        if names_only || p.unset || p.hide_value {
                            writeln!(out, "{description}")?;
                        } else {
                            out.write_all(description.strip_suffix(name).unwrap_or("").as_bytes())?;
                            out.write_all(&p.assignment_text(name, false, true))?;
                            writeln!(out)?;
                        }
                        continue;
                    }
                    writeln!(
                        platform::file(fds, 1)?,
                        "{name}={}",
                        String::from_utf8_lossy(&p.data.clone().scalar())
                    )?;
                }
            }
        }
        if (flags == "m" && remove.is_empty() || remove == "m" && flags.is_empty())
            && !keys.is_empty()
            && keys.iter().all(|(_, value)| value.is_none())
        {
            let mut out = platform::file(fds, 1)?;
            for (spec, _) in keys {
                let pattern = self.compile_pattern(spec.as_bytes())?;
                for name in self
                    .parameter_names()
                    .into_iter()
                    .filter(|n| pattern.matches(n.as_bytes()))
                {
                    let p = self.current(name);
                    if remove == "m" {
                        let local = self.scopes.iter().any(|s| s.contains_key(name));
                        writeln!(out, "{}", p.type_description(name, local))?;
                    } else if !p.hide_value {
                        out.write_all(&p.assignment_text(name, false, true))?;
                        out.write_all(b"\n")?;
                    }
                }
            }
            return Ok(0);
        }
        if flags.contains('m') {
            let mut matched = std::collections::BTreeSet::new();
            for (spec, value) in keys {
                if value.is_some() {
                    return Err(Fault::error("assignment with pattern declaration"));
                }
                let pattern = self.compile_pattern(spec.as_bytes())?;
                matched.extend(
                    self.parameter_names()
                        .into_iter()
                        .filter(|n| params::identifier(n) && pattern.matches(n.as_bytes()))
                        .map(str::to_owned),
                );
            }
            keys = matched
                .into_iter()
                .filter(|n| {
                    params::path_scalar(n)
                        .is_none_or(|upper| !self.environment.names().any(|v| v == upper))
                })
                .map(|n| (n, None))
                .collect();
            flags.retain(|c| c != 'm');
        }
        let tie = if flags.contains('T') {
            if keys.len() != 2 {
                return Err(Fault {
                    builtin: DECLARATIONS.iter().copied().find(|&cmd| cmd == kind),
                    ..Fault::error(if keys.len() < 2 {
                        "-T requires names of scalar and array"
                    } else {
                        "too many arguments for -T"
                    })
                });
            }
            let sep = tie_separator.unwrap_or(b':');
            Some((keys[0].0.clone(), keys[1].0.clone(), sep))
        } else {
            None
        };
        let mut status = 0;
        for (target, value) in keys {
            let name = target.split('[').next().unwrap();
            if !params::identifier(name) {
                return Err(Fault::error(format!("not an identifier: {name}")));
            }
            let mut p = self.current(name);
            if flags.contains('p') {
                if !self.variables.contains_key(name) && self.get(name).is_none() {
                    if self.scopes.iter().any(|scope| scope.contains_key(name)) {
                        continue;
                    }
                    status = self.report_at(
                        Fault {
                            builtin: Some("typeset"),
                            ..Fault::error(format!("no such variable: {name}"))
                        },
                        fds,
                        self.line,
                    );
                    continue;
                }
                let mut out = platform::file(fds, 1)?;
                let local = self.scopes.last().is_some_and(|s| s.contains_key(name));
                let command = if p.exported && local {
                    "local"
                } else if p.exported && matches!(p.data, Data::Scalar(_)) {
                    "export"
                } else if !local && !self.scopes.is_empty() {
                    "typeset -g"
                } else {
                    "typeset"
                };
                let peer = p
                    .tied_to
                    .as_ref()
                    .and_then(|(other, _)| self.variables.get(other));
                out.write_all(&p.declaration(name, precision == Some(1), command, peer))?;
                writeln!(out)?;
                continue;
            }
            if value.is_none()
                && flags.is_empty()
                && remove.is_empty()
                && matches!(kind, "typeset" | "local")
                && self
                    .scopes
                    .last()
                    .is_none_or(|scope| scope.contains_key(name))
                && self.get(name).is_some()
            {
                if !self.options.contains_id(opt!("typesetsilent")) && !p.hide_value {
                    let mut out = platform::file(fds, 1)?;
                    out.write_all(&p.assignment_text(name, false, true))?;
                    writeln!(out)?;
                }
                continue;
            }
            let mut declare_unset = value.is_none()
                && self.options.contains_id(opt!("typesettounset"))
                && self.get(name).is_none();
            if flags.contains('n') && target != name {
                return Err(Fault::error(format!(
                    "{target}: reference variable cannot be an array"
                )));
            }
            let global = flags.contains('g')
                || kind == "export"
                || kind != "local"
                    && flags.contains('x')
                    && !remove.contains('g')
                    && self.options.contains_id(opt!("globalexport"));
            if !self.scopes.is_empty() && !global {
                if target != name && !self.scopes.last().unwrap().contains_key(name) {
                    return Err(Fault {
                        builtin: DECLARATIONS.iter().copied().find(|&cmd| cmd == kind),
                        ..Fault::error(format!("{target}: can't create local array elements"))
                    });
                }
                let saved = self.snapshot(name);
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.scopes.last_mut().unwrap().entry(name.to_owned())
                {
                    entry.insert(saved);
                    p = Parameter::default();
                    declare_unset =
                        value.is_none() && self.options.contains_id(opt!("typesettounset"));
                }
            }
            if p.readonly && (value.is_some() || remove.contains('r')) {
                return Err(Fault::error(format!("read-only variable: {name}")));
            }
            if remove.contains('T') && p.tied_to.is_some() {
                return Err(Fault {
                    builtin: Some("typeset"),
                    ..Fault::error("use unset to remove tied variables")
                });
            }
            if p.reference_depth.is_some() && (flags == "t" || remove == "t") && value.is_none() {
                if p.data.clone().scalar().is_empty() {
                    status = self.report_at(
                        Fault::error(format!("{name}: can't change type of a named reference")),
                        fds,
                        self.line,
                    );
                } else {
                    self.with_reference(name, |sh, dest| {
                        if !sh.variables.contains_key(dest) && sh.environment.get(dest).is_none() {
                            let saved = sh.snapshot(dest);
                            if let Some(scope) = sh.scopes.last_mut() {
                                scope.entry(dest.to_owned()).or_insert(saved);
                            }
                        }
                        let mut target = sh.current(dest);
                        target.unset |= sh.options.contains_id(opt!("typesettounset"))
                            && sh.get(dest).is_none();
                        target.tagged = flags == "t";
                        sh.store_single(dest, target)
                    })?;
                }
                continue;
            }
            if flags.contains('n') {
                if flags.chars().any(|c| !"nghHru".contains(c)) {
                    return Err(Fault::error("invalid named reference"));
                }
                let depth = self.scopes.len();
                p.reference_depth = Some(depth.saturating_sub(usize::from(flags.contains('u'))));
                p.readonly |= flags.contains('r');
                let uninitialized = value.is_none();
                let data = match value {
                    None => p.data.clone(),
                    Some((Initializer::Value(v), false)) => v,
                    _ => return Err(Fault::error("invalid named reference")),
                };
                if uninitialized
                    && matches!(&data, Data::Scalar(v) if v.is_empty())
                    && (declare_unset || p.unset || self.get(name).is_none())
                {
                    p.unset = true;
                    self.store_single(name, p)?;
                } else {
                    self.set_reference(name, data, p, fds)?;
                }
                continue;
            }
            if p.reference_depth.is_some()
                && !global
                && value.is_some()
                && flags.is_empty()
                && remove.is_empty()
            {
                let (dest, hidden) = self.reference_binding(name)?;
                if dest != name && hidden.is_none() && self.get(&dest).is_none() {
                    let saved = self.snapshot(&dest);
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.entry(dest).or_insert(saved);
                    }
                    // The declaration creates the referent in this frame.
                    p.reference_depth = Some(self.scopes.len());
                }
            }
            if remove.contains('n') && p.reference_depth.take().is_some() {
                // The reference stores its target's name even when the target is unset.
                declare_unset = false;
            }
            if let Some((scalar, array, sep)) = &tie {
                if name == array {
                    let val = self.current(scalar).data.scalar();
                    p.data = Data::Array(val.split(|c| c == sep).map(<[u8]>::to_vec).collect());
                    p.tied_to = Some((scalar.clone(), *sep));
                } else {
                    p.tied_to = Some((array.clone(), *sep));
                }
            }
            p.hide_special = (p.hide_special || flags.contains('h')) && !remove.contains('h');
            p.hide_value = (p.hide_value || flags.contains('H')) && !remove.contains('H');
            p.tagged = (p.tagged || flags.contains('t')) && !remove.contains('t');
            p.unique = (p.unique || flags.contains('U')) && !remove.contains('U');
            if flags.contains('A') {
                if !matches!(p.data, Data::Association(_)) {
                    p.data = Data::association(BTreeMap::new());
                }
            } else if flags.contains('a') && !matches!(p.data, Data::Array(_)) {
                p.data = Data::Array(vec![]);
            }
            if flags.contains('i') || kind == "integer" {
                let base = precision.unwrap_or(match p.number {
                    Numeric::Integer(base) => base as usize,
                    _ => 10,
                });
                if !(2..=36).contains(&base) {
                    return Err(Fault::error("integer base must be between 2 and 36"));
                }
                p.number = Numeric::Integer(base as u32);
            }
            let precision = precision.unwrap_or(match p.number {
                Numeric::Scientific(p) | Numeric::Fixed(p) => p,
                _ => 10,
            });
            if flags.contains('F') {
                p.number = Numeric::Fixed(precision);
            }
            if flags.contains('E') || kind == "float" && !flags.contains('F') {
                p.number = Numeric::Scientific(precision);
            }
            if flags.contains('u') {
                p.case = Some(true);
            }
            if flags.contains(['L', 'R', 'Z']) {
                p.justification = Some(params::Justification {
                    left: flags.contains('L'),
                    zero: flags.contains('Z'),
                    width,
                });
            } else if remove.contains(['L', 'R', 'Z']) {
                p.justification = None;
            }
            if flags.contains('l') {
                p.case = Some(false);
            }
            if flags.contains('x') || kind == "export" {
                p.exported = !matches!((&p.data, &p.tied_to), (Data::Array(_), Some(_)));
            }
            if remove.contains('x') {
                p.exported = false;
            }
            let readonly = kind == "readonly" || flags.contains('r');
            if declare_unset || p.unset && value.is_none() {
                p.readonly |= readonly;
                p.unset = true;
                self.store_single(name, p)?;
                continue;
            }
            let default_numeric = !matches!(p.number, Numeric::None);
            let default = p
                .numeric_value
                .map_or_else(|| p.data.clone(), |n| Data::Scalar(n.text().into_bytes()));
            self.store_param(name, p, fds)?;
            if let Some((v, append)) = value {
                self.initialize(&target, v, append, fds)?;
            } else if default_numeric {
                self.assign(name, default, false, fds)?;
            }
            if readonly {
                self.variables.get_mut(name).unwrap().readonly = true;
            }
        }
        Ok(status)
    }

    pub fn builtin(
        &mut self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Option<Result<i32>> {
        let name = std::str::from_utf8(name).ok()?;
        let Some(id) = BuiltinId::lookup(name) else {
            if self.modules.has_extra_autoloads() && self.modules.resolve('b', name) {
                return Some(Err(Fault::error(format!("{name}: unsupported operation"))));
            }
            return None;
        };
        if let Some(fid) = id.module_feature() {
            if !self.modules.resolve_feature(fid) {
                return None;
            }
        } else {
            if self.modules.has_extra_autoloads() {
                self.modules.resolve('b', name);
            }
            if id.is_simple() {
                return None;
            }
        }
        let (id, name, args) = if id == BuiltinId::Unset && args.first().is_some_and(|a| a == b"-f")
        {
            (BuiltinId::Unfunction, "unfunction", &args[1..])
        } else {
            (id, name, args)
        };
        Some((|| match id {
            BuiltinId::Dirs => self.dirs(args, fds),
            BuiltinId::Pushd => {
                let mut stack = self.get("dirstack").map(Data::fields).unwrap_or_default();
                let default;
                let args = if args.is_empty() {
                    if stack.is_empty() {
                        return Err(Fault::error("directory stack empty"));
                    }
                    default = [stack.remove(0)];
                    &default
                } else {
                    args
                };
                stack.insert(0, word::directory_bytes(&self.cwd));
                self.change_directory(args, fds, Some(stack))
            }
            BuiltinId::Popd => {
                if !args.is_empty() {
                    return Err(Fault::unsupported("popd with arguments"));
                }
                let stack = self.get("dirstack").map(Data::fields).unwrap_or_default();
                let (first, rest) = stack
                    .split_first()
                    .ok_or_else(|| Fault::error("directory stack empty"))?;
                self.change_directory(&[b"--".to_vec(), first.clone()], fds, Some(rest.to_vec()))
            }
            #[cfg(target_os = "linux")]
            BuiltinId::Umask => {
                match args {
                    [] => {
                        let mask = match self.environment.creation_mask {
                            Some(mask) => mask,
                            None => platform::inherited_mask()?,
                        };
                        writeln!(
                            platform::file(fds, 1)?,
                            "{mask:0width$o}",
                            width = if mask & 0o700 != 0 { 4 } else { 3 }
                        )?;
                    }
                    [arg] => {
                        let mask = std::str::from_utf8(arg)
                            .ok()
                            .filter(|s| {
                                !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'7'))
                            })
                            .and_then(|s| u32::from_str_radix(s, 8).ok())
                            .filter(|&n| n <= 0o777)
                            .ok_or_else(|| Fault::error("umask: expected an octal mask"))?;
                        self.environment.creation_mask = Some(mask);
                    }
                    _ => return Err(Fault::error("umask: too many arguments")),
                }
                Ok(0)
            }
            BuiltinId::Zmodload => self.zmodload(args, fds).map_err(|e| Fault {
                builtin: Some("zmodload"),
                ..e
            }),
            BuiltinId::Bindkey => {
                self.keymaps
                    .command(args, platform::file(fds, 1)?)
                    .map_err(|e| Fault {
                        builtin: Some("bindkey"),
                        ..e
                    })
            }
            BuiltinId::Zle => self.zle_command(args, fds).map_err(|e| Fault {
                builtin: Some("zle"),
                ..e
            }),
            BuiltinId::Fc | BuiltinId::History | BuiltinId::R => {
                self.fc(name, args, fds).map_err(|e| Fault {
                    builtin: Some("fc"),
                    ..e
                })
            }
            BuiltinId::Functions | BuiltinId::Autoload => self.function_builtin(name, args, fds),
            BuiltinId::Emulate => self.emulate(args, fds),
            BuiltinId::Jobs
            | BuiltinId::Wait
            | BuiltinId::Fg
            | BuiltinId::Bg
            | BuiltinId::Disown
            | BuiltinId::Kill
            | BuiltinId::Suspend => self.job_builtin(name, args, fds),
            #[cfg(target_os = "linux")]
            BuiltinId::Ulimit | BuiltinId::Limit | BuiltinId::Unlimit => {
                self.resource_builtin(name, args, fds).map_err(|e| Fault {
                    builtin: Some(match id {
                        BuiltinId::Ulimit => "ulimit",
                        BuiltinId::Limit => "limit",
                        _ => "unlimit",
                    }),
                    ..e
                })
            }
            BuiltinId::Times if args.is_empty() => {
                let times = platform::cpu_times()?;
                let clock = |seconds: f64| {
                    let cs = (seconds * 100.0) as u64;
                    format!("{}m{}.{:02}s", cs / 6000, cs / 100 % 60, cs % 100)
                };
                let mut out = platform::file(fds, 1)?;
                for pair in times.as_chunks::<2>().0 {
                    writeln!(out, "{} {}", clock(pair[0]), clock(pair[1]))?;
                }
                Ok(0)
            }
            BuiltinId::Times => Err(Fault::error("too many arguments")),
            BuiltinId::Trap => self.trap_builtin(args, fds),
            BuiltinId::Enable if args.first().is_some_and(|v| v == b"-p") => Ok(0),
            BuiltinId::Enable => Err(Fault::error("unsupported arguments")),
            BuiltinId::Alias | BuiltinId::Unalias => self.alias_command(name, args, fds),
            BuiltinId::Hash | BuiltinId::Unhash | BuiltinId::Rehash => {
                self.directory_hash(name, args, fds)
            }
            BuiltinId::Getopts => self.getopts(args, fds),
            BuiltinId::Continue | BuiltinId::Break => {
                let n = match args {
                    [] => 1,
                    [n] => self.math(&String::from_utf8_lossy(n))?.integer(),
                    _ => return Err(Fault::error("too many arguments")),
                };
                if n <= 0 || self.loops == 0 {
                    let message = if n <= 0 {
                        format!("argument is not positive: {n}")
                    } else if self.ancestor_loops {
                        "not in same subshell as first enclosing loop".into()
                    } else {
                        "not in for, while, until, select, or repeat loop".into()
                    };
                    self.jump = Some(if self.in_eval {
                        Jump::EndEval
                    } else if self.editor.is_some() {
                        Jump::Unsupported
                    } else {
                        Jump::Exit
                    });
                    return Err(Fault {
                        builtin: Some(if id == BuiltinId::Break {
                            "break"
                        } else {
                            "continue"
                        }),
                        ..Fault::error(message)
                    });
                }
                let n = usize::try_from(n).unwrap_or(usize::MAX).min(self.loops);
                self.jump = Some(if id == BuiltinId::Continue {
                    Jump::Continue(n)
                } else {
                    Jump::Break(n)
                });
                Ok(0)
            }
            BuiltinId::Unfunction => {
                let mut status = 0;
                for name in args
                    .iter()
                    .skip_while(|name| *name == b"--" || *name == b"-f")
                {
                    if self.functions.remove(name).is_none() {
                        status = 1;
                    }
                    if let Some(sig) = name
                        .strip_prefix(b"TRAP")
                        .and_then(|s| std::str::from_utf8(s).ok())
                    {
                        self.sync_trap(sig)?;
                    }
                }
                Ok(status)
            }
            BuiltinId::Pwd => {
                let path = if args.first().is_some_and(|s| s == b"-P") {
                    platform::physical_directory(&self.cwd)?
                } else {
                    self.cwd.clone()
                };
                let mut out = platform::file(fds, 1)?;
                out.write_all(&word::directory_bytes(&path))?;
                writeln!(out)?;
                Ok(0)
            }
            BuiltinId::Print | BuiltinId::Printf => self.print_formatted(name, args, fds),
            BuiltinId::Read => self.read(args, fds),
            BuiltinId::Set | BuiltinId::Setopt | BuiltinId::Unsetopt => {
                self.set_options(name, args, fds)
            }
            BuiltinId::Unset => {
                let mut indirect = true;
                let mut patterns = false;
                let mut args = args;
                while let Some((flag, rest)) = args.split_first() {
                    match flag.as_slice() {
                        b"-n" => indirect = false,
                        b"-m" => patterns = true,
                        b"-v" => {}
                        b"--" => {
                            args = rest;
                            break;
                        }
                        _ => break,
                    }
                    args = rest;
                }
                let targets;
                if patterns {
                    let patterns = args
                        .iter()
                        .map(|s| self.compile_pattern(s))
                        .collect::<Result<Vec<_>>>()?;
                    targets = self
                        .parameter_names()
                        .into_iter()
                        .filter(|name| patterns.iter().any(|p| p.matches(name.as_bytes())))
                        .map(|name| name.as_bytes().to_vec())
                        .collect::<Vec<_>>();
                    if targets.is_empty() {
                        return Ok(1);
                    }
                    args = &targets;
                }
                for arg in args {
                    let n = String::from_utf8_lossy(arg);
                    let (name, index) = n
                        .split_once('[')
                        .map_or((&*n, None), |(n, i)| (n, i.strip_suffix(']')));
                    if indirect {
                        self.with_reference(name, |s, n| s.unset_parameter(n, index, fds))?;
                    } else {
                        self.unset_parameter(name, index, fds)?;
                    }
                }
                Ok(0)
            }
            BuiltinId::Shift => self.shift(args, fds),
            BuiltinId::Let => {
                let mut truth = false;
                for arg in args {
                    truth = self
                        .math(&String::from_utf8_lossy(arg))
                        .map_err(|e| Fault { code: 2, ..e })?
                        .truth();
                }
                Ok(i32::from(!truth))
            }
            BuiltinId::Test | BuiltinId::Bracket => {
                let builtin = Some(if id == BuiltinId::Bracket {
                    "["
                } else {
                    "test"
                });
                let args = if id == BuiltinId::Bracket {
                    args.strip_suffix(&[b"]".to_vec()]).ok_or_else(|| Fault {
                        code: 2,
                        builtin,
                        ..Fault::error("']' expected")
                    })?
                } else {
                    args
                };
                Ok(i32::from(!self.test(args, builtin)?))
            }
            BuiltinId::Eval => {
                let outer = std::mem::replace(&mut self.in_eval, true);
                self.eval_context.push("eval".into());
                let saved_line = self.eval_line;
                self.eval_line =
                    (!self.options.contains_id(opt!("evallineno"))).then_some(self.line);
                let name = if self.eval_line.is_some() {
                    self.name
                } else {
                    "(eval)"
                };
                let result = self.evaluate(&args.join(&b' '), name, fds);
                self.eval_line = saved_line;
                self.eval_context.pop();
                self.in_eval = outer;
                if self.jump == Some(Jump::EndEval) {
                    self.jump = None;
                }
                result
            }
            BuiltinId::Dot | BuiltinId::Source => {
                let Some((file, argv)) = args.split_first() else {
                    return Err(Fault::error("not enough arguments"));
                };
                let native = word::native(file)?;
                let direct = word::file_path(&self.cwd, native);
                let path = if std::path::Path::new(native).file_name() != Some(native)
                    || id == BuiltinId::Source && direct.is_file()
                {
                    direct
                } else {
                    self.environment
                        .search_path()
                        .map(|p| self.cwd.join(p).join(native))
                        .find(|p| p.is_file())
                        .ok_or_else(|| {
                            Fault::path(&native.to_string_lossy(), io::ErrorKind::NotFound.into())
                        })?
                };
                let code =
                    std::fs::read(&path).map_err(|e| Fault::path(&path.to_string_lossy(), e))?;
                let old = if argv.is_empty() {
                    None
                } else {
                    Some(std::mem::replace(&mut self.positional, argv.to_vec()))
                };
                let label = if std::path::Path::new(native).components().count() > 1 {
                    native.to_string_lossy()
                } else {
                    path.to_string_lossy()
                };
                let result = self.evaluate_file(code, &label, file, fds);
                if let Some(old) = old {
                    self.positional = old;
                }
                if matches!(self.jump, Some(Jump::Return | Jump::ErrReturn { .. })) {
                    self.jump = None;
                }
                result
            }
            BuiltinId::Type | BuiltinId::Which | BuiltinId::Whence => {
                self.describe_commands(name, args, fds, false)
            }
            BuiltinId::Colon
            | BuiltinId::True
            | BuiltinId::False
            | BuiltinId::Echo
            | BuiltinId::Exit
            | BuiltinId::Return
            | BuiltinId::Cd => unreachable!(),
            other => self.module_builtin_id(other, name, args, fds),
        })())
    }
    pub(super) fn describe_commands(
        &self,
        name: &str,
        args: &[Vec<u8>],
        fds: &Descriptors,
        default_path: bool,
    ) -> Result<i32> {
        let mut verbose = name == "type";
        let mut kind = false;
        let mut external = false;
        let mut symlinks = None;
        let mut status = 0;
        let mut indent = "\t".to_string();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let n = String::from_utf8_lossy(arg);
            if let Some(mut width) = arg.strip_prefix(b"-x") {
                if width.is_empty() {
                    width = args
                        .next()
                        .ok_or_else(|| Fault::error("missing tab width"))?;
                }
                indent = functions::function_indent(width)?;
                continue;
            }
            if n.starts_with('-') {
                verbose |= n.contains('v');
                kind |= n.contains('w');
                external |= n.contains('p');
                if n.contains('S') {
                    symlinks = Some(true);
                } else if n.contains('s') {
                    symlinks = Some(false);
                }
                continue;
            }
            let (category, path) = if !external && self.functions.contains_key(arg) {
                ("function", None)
            } else if !external
                && (is_core_builtin(&n)
                    || DECLARATIONS.contains(&&*n)
                    || self.modules.available('b', &n))
            {
                ("builtin", None)
            } else if !external
                && !default_path
                && let Some(value) = self.explicit_hash(arg)
            {
                let mut out = platform::file(fds, 1)?;
                if kind {
                    writeln!(out, "{n}: hashed")?;
                } else {
                    if verbose {
                        write!(out, "{n} is hashed to ")?;
                    }
                    out.write_all(&value)?;
                    writeln!(out)?;
                }
                continue;
            } else if let Some(p) = self.find_command(word::native(arg)?, default_path) {
                ("command", Some(p))
            } else {
                status = 1;
                ("none", None)
            };
            let mut out = platform::file(fds, 1)?;
            if kind {
                writeln!(out, "{n}: {category}")?;
            } else if category == "none" {
                if verbose || name == "which" {
                    writeln!(out, "{n} not found")?;
                }
            } else if let Some(p) = path {
                if verbose {
                    write!(out, "{n} is ")?;
                }
                out.write_all(&word::directory_bytes(&p))?;
                if let Some(all) = symlinks {
                    let mut current = p;
                    let mut seen = HashSet::new();
                    while let Ok(next) = std::fs::read_link(&current) {
                        if !seen.insert(current.clone()) {
                            status = 1;
                            break;
                        }
                        current.pop();
                        current.push(next);
                        if !all {
                            current = platform::physical_path(&current)?;
                        }
                        out.write_all(b" -> ")?;
                        out.write_all(&word::directory_bytes(&current))?;
                        if !all {
                            break;
                        }
                    }
                }
                writeln!(out)?;
            } else if verbose || name == "which" && category == "builtin" {
                writeln!(out, "{n} is a shell {category}")?;
            } else if name == "which" && category == "function" {
                self.functions[arg].print_definition(arg, &indent, &mut out)?;
                writeln!(out)?;
            } else {
                writeln!(out, "{n}")?;
            }
        }
        Ok(status)
    }
    pub(super) fn alias_input<'s>(&self, source: &'s [u8]) -> Result<std::borrow::Cow<'s, [u8]>> {
        if self.no_alias
            || !self.options.contains_id(opt!("aliases"))
            || self.global_aliases.is_empty()
        {
            return Ok(source.into());
        }
        self.expand_global_aliases(source, &mut vec![])
    }
    fn expand_global_aliases<'s>(
        &self,
        source: &'s [u8],
        active: &mut Vec<Vec<u8>>,
    ) -> Result<std::borrow::Cow<'s, [u8]>> {
        let decoded = zeta_parse::decode_source(source);
        let mut output = Vec::new();
        let mut last = 0;
        for token in zeta_parse::history_tokens(&decoded, true).words {
            let key = &source[token.clone()];
            if let Some(value) = self.global_aliases.get(key)
                && !active.iter().any(|k| k == key)
            {
                if active.len() >= 64 || output.len() > 16 * 1024 * 1024 {
                    return Err(Fault::error("alias expansion too large"));
                }
                output.extend_from_slice(&source[last..token.start]);
                active.push(key.to_vec());
                output.extend_from_slice(&self.expand_global_aliases(value, active)?);
                active.pop();
                last = token.end;
            }
        }
        if last == 0 {
            return Ok(source.into());
        }
        output.extend_from_slice(&source[last..]);
        Ok(output.into())
    }
    fn alias_command(&mut self, cmd: &str, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut flags = String::new();
        while let Some((flag, tail)) = args.split_first() {
            if !flag.starts_with(b"-") {
                break;
            }
            args = tail;
            if flag == b"--" {
                break;
            }
            if flag[1..].iter().any(|b| !b"Lmga".contains(b)) {
                return Err(Fault::error("invalid alias option"));
            }
            flags.push_str(&String::from_utf8_lossy(&flag[1..]));
        }
        let mut status = 0;
        let mut names = vec![];
        if args.is_empty() && (cmd == "alias" || flags.contains('a')) {
            if !flags.contains('g') {
                names.extend(self.aliases.keys().cloned());
            }
            names.extend(self.global_aliases.keys().cloned());
            names.sort();
        }
        for a in args {
            if cmd == "alias"
                && !flags.contains('m')
                && let Some(i) = a.iter().position(|&b| b == b'=')
            {
                let key = &a[..i];
                if flags.contains('g') {
                    self.aliases.remove(key);
                    self.global_aliases.insert(key.into(), a[i + 1..].into());
                } else {
                    self.global_aliases.remove(key);
                    self.aliases.insert(key.into(), a[i + 1..].into());
                }
                continue;
            }
            if flags.contains('m') {
                let p = self.compile_pattern(a)?;
                if !flags.contains('g') {
                    names.extend(self.aliases.keys().filter(|k| p.matches(k)).cloned());
                }
                names.extend(self.global_aliases.keys().filter(|k| p.matches(k)).cloned());
            } else {
                names.push(a.clone());
            }
        }
        for n in names {
            if cmd == "unalias" {
                status |= i32::from(
                    self.global_aliases.remove(&n).is_none()
                        && (flags.contains('g') || self.aliases.remove(&n).is_none()),
                );
            } else if let Some(v) = self
                .global_aliases
                .get(&n)
                .or_else(|| self.aliases.get(&n).filter(|_| !flags.contains('g')))
            {
                let mut out = platform::file(fds, 1)?;
                if flags.contains('L') {
                    out.write_all(if self.global_aliases.contains_key(&n) {
                        b"alias -g "
                    } else {
                        b"alias "
                    })?;
                }
                out.write_all(&expansion::quote_bytes(&n))?;
                out.write_all(b"=")?;
                out.write_all(&expansion::display_quoted(
                    v,
                    self.options.contains_id(opt!("extendedglob")),
                    self.options.contains_id(opt!("rcquotes")),
                ))?;
                writeln!(out)?;
            } else {
                status = 1;
            }
        }
        Ok(status)
    }
    fn directory_hash(
        &mut self,
        cmd: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let remove = cmd == "unhash";
        let mut flags = Vec::new();
        while let Some((flag, rest)) = args.split_first() {
            let Some(option) = flag.strip_prefix(b"-") else {
                break;
            };
            args = rest;
            if option == b"-" {
                break;
            }
            let allowed: &[u8] = if remove { b"dm" } else { b"dfLrmv" };
            if !option.iter().all(|b| allowed.contains(b)) {
                return Err(Fault::error("bad hash option"));
            }
            flags.extend_from_slice(option);
        }
        if !flags.contains(&b'd') {
            if flags.contains(&b'r') || cmd == "rehash" {
                if !args.is_empty() {
                    return Err(Fault::error("too many arguments"));
                }
                self.command_cache = Default::default();
                return Ok(0);
            }
            return self.hash_commands(cmd, &flags, args, fds);
        }
        if flags.contains(&b'r') {
            if !args.is_empty() {
                return Err(Fault::error("too many arguments"));
            }
            self.named_dirs.clear();
            return Ok(0);
        }
        let listing = flags.contains(&b'L');
        let show = |name: &[u8], value: &[u8]| -> Result<()> {
            let mut out = platform::file(fds, 1)?;
            if listing {
                out.write_all(b"hash -d ")?;
            }
            out.write_all(&expansion::quote_bytes(name))?;
            out.write_all(b"=")?;
            out.write_all(&expansion::quote_bytes(value))?;
            writeln!(out)?;
            Ok(())
        };
        if args.is_empty() {
            if remove {
                return Err(Fault::error("not enough arguments"));
            }
            for (name, value) in self.named_dirs.iter() {
                show(name, value)?;
            }
        }
        let mut status = 0;
        for arg in args {
            if flags.contains(&b'm') {
                let pat = self.compile_pattern(arg)?;
                if remove {
                    let before = self.named_dirs.len();
                    self.named_dirs.retain(|k, _| !pat.matches(k));
                    status |= i32::from(self.named_dirs.len() == before);
                } else {
                    for (name, value) in self.named_dirs.iter() {
                        if pat.matches(name) {
                            show(name, value)?;
                        }
                    }
                }
            } else if remove {
                status |= i32::from(self.named_dirs.remove(arg).is_none());
            } else {
                let name = if let Some(at) = arg.iter().position(|&b| b == b'=') {
                    let name = &arg[..at];
                    if name.is_empty()
                        || !name
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(b) || *b >= 128)
                    {
                        return Err(Fault::error("invalid character in directory name"));
                    }
                    self.named_dirs.insert(name.into(), arg[at + 1..].into());
                    name
                } else {
                    arg.as_slice()
                };
                let value = self.named_directory(name).ok_or_else(|| {
                    Fault::error(format!(
                        "no such directory name: {}",
                        String::from_utf8_lossy(name)
                    ))
                })?;
                if flags.contains(&b'v') {
                    show(name, &value)?;
                }
                self.named_dirs.entry(name.into()).or_insert(value);
            }
        }
        Ok(status)
    }
    pub(super) fn named_directory(&mut self, name: &[u8]) -> Option<Vec<u8>> {
        self.named_dirs.get(name).cloned().or_else(|| {
            let key = String::from_utf8_lossy(name);
            if self
                .scopes
                .iter()
                .any(|scope| scope.contains_key(key.as_ref()))
            {
                return platform::user_home(name);
            }
            match self.get(&key) {
                Some(Data::Scalar(path))
                    if path.starts_with(b"/")
                        || word::native(&path)
                            .is_ok_and(|p| std::path::Path::new(p).is_absolute()) =>
                {
                    Some(path)
                }
                _ => platform::user_home(name),
            }
        })
    }
    fn getopts(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut posix = self.options.contains_id(opt!("posixbuiltins"));
        while let Some((option, rest)) = args.split_first() {
            let Some(flags) = option.strip_prefix(b"-") else {
                break;
            };
            args = rest;
            if flags.is_empty() || flags == b"-" {
                break;
            }
            for &flag in flags {
                if flag != b'p' {
                    return Err(Fault {
                        builtin: Some("getopts"),
                        ..Fault::error(format!("bad option: -{}", char::from(flag)))
                    });
                }
                posix = true;
            }
        }
        let [spec, target, explicit @ ..] = args else {
            return Err(Fault {
                builtin: Some("getopts"),
                ..Fault::error("not enough arguments")
            });
        };
        let current = self.current("OPTIND").data.scalar();
        let mut index = String::from_utf8_lossy(&current)
            .parse::<usize>()
            .unwrap_or(0);
        if index == 0 {
            index = 1;
            self.assign("OPTIND", Data::Scalar(b"1".into()), false, fds)?;
            self.optchar = 0;
        }
        let argv = if explicit.is_empty() {
            self.positional.as_slice()
        } else {
            explicit
        };
        let mut cursor = self.optchar;
        let mut word = argv.get(index - 1).map(Vec::as_slice).unwrap_or_default();
        if !word.is_empty() && cursor >= word.len() {
            index += 1;
            cursor = 0;
            word = argv.get(index - 1).map(Vec::as_slice).unwrap_or_default();
        }
        let mut parsed = None;
        let mut warning = None;
        if word == b"--" && cursor == 0 {
            index += 1;
        } else if word.len() >= 2 && (word[0] == b'-' || !posix && word[0] == b'+') {
            let at = cursor.max(1);
            let flag = word[at];
            cursor = at + 1;
            let mut option = if word[0] == b'+' {
                vec![b'+', flag]
            } else {
                vec![flag]
            };
            let mut argument = vec![];
            let quiet = spec.starts_with(b":");
            let requires = spec
                .iter()
                .position(|&c| c == flag && c != b':')
                .map(|n| spec.get(n + 1) == Some(&b':'));
            let error = match requires {
                None => Some(b'?'),
                Some(true) if cursor == word.len() && index == argv.len() => Some(b':'),
                Some(true) => {
                    if cursor == word.len() {
                        argument = argv[index].clone();
                        index += 1;
                    } else {
                        argument.extend_from_slice(&word[cursor..]);
                    }
                    index += 1;
                    cursor = 0;
                    None
                }
                Some(false) => None,
            };
            if let Some(error) = error {
                if quiet {
                    argument = std::mem::replace(&mut option, vec![error]);
                } else {
                    let signed = format!("{}{}", char::from(word[0]), char::from(flag));
                    warning = Some(if error == b':' {
                        format!("argument expected after {signed} option")
                    } else {
                        format!("bad option: {signed}")
                    });
                    option = vec![b'?'];
                }
                if posix {
                    index += 1;
                    cursor = 0;
                }
            }
            parsed = Some((option, argument));
        }
        self.assign(
            "OPTIND",
            Data::Scalar(index.to_string().into_bytes()),
            false,
            fds,
        )?;
        self.optchar = cursor;
        let Some((option, argument)) = parsed else {
            return Ok(1);
        };
        if let Some(warning) = warning {
            self.report_at(Fault::error(warning), fds, self.line);
        }
        self.assign("OPTARG", Data::Scalar(argument), false, fds)?;
        self.assign(
            &String::from_utf8_lossy(target),
            Data::Scalar(option),
            false,
            fds,
        )?;
        Ok(0)
    }
    fn shift(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let from_end = args.first().is_some_and(|s| s == b"-p");
        let mut args = &args[usize::from(from_end)..];
        if args.first().is_some_and(|s| s == b"--") {
            args = &args[1..];
        }
        let mut count = 1;
        if let Some((first, tail)) = args.split_first() {
            let first = String::from_utf8_lossy(first);
            if !matches!(self.get(&first), Some(Data::Array(_))) {
                count = self.math(&first)?.integer();
                args = tail;
            }
        }
        let count = usize::try_from(count)
            .map_err(|_| Fault::error("argument to shift must be non-negative"))?;
        let mut status = 0;
        let positional = [b"argv".to_vec()];
        for arg in if args.is_empty() { &positional } else { args } {
            let name = String::from_utf8_lossy(arg);
            let Some(Data::Array(mut values)) = self.get(&name) else {
                continue;
            };
            let Some(left) = values.len().checked_sub(count) else {
                let size = if args.is_empty() {
                    "$#".to_owned()
                } else {
                    format!("${{#{name}}}")
                };
                self.report_at(
                    Fault {
                        builtin: Some("shift"),
                        ..Fault::error(format!("shift count must be <= {size}"))
                    },
                    fds,
                    self.line,
                );
                status = 1;
                continue;
            };
            if from_end {
                values.truncate(left);
            } else {
                values.drain(..count);
            }
            self.assign(&name, Data::Array(values), false, fds)?;
        }
        Ok(status)
    }
    fn set_options(&mut self, cmd: &str, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut args = args;
        let mut status = 0;
        if args.is_empty() {
            if cmd == "set" {
                return self.declarations("typeset", vec![], fds);
            }
            let mut names: Vec<_> = OPTION_NAMES
                .iter()
                .map(|&name| match name {
                    "norcs" => "rcs",
                    "nounset" => "unset",
                    name => name,
                })
                .collect();
            names.sort_unstable();
            let set = cmd == "setopt";
            let ksh = self.options.contains_id(opt!("kshoptionprint"));
            let mut out = platform::file(fds, 1)?;
            for name in names {
                let (key, invert) = option_key(name);
                let enabled = self.options.contains(key) != invert;
                let default = option_default(name, &self.emulation);
                if ksh {
                    let label = if default {
                        format!("no{name}")
                    } else {
                        name.to_owned()
                    };
                    let value = if enabled != default { "on" } else { "off" };
                    writeln!(out, "{label:<21} {value}")?;
                } else if set == (enabled != default) {
                    let prefix = if set != enabled { "no" } else { "" };
                    writeln!(out, "{prefix}{name}")?;
                }
            }
            return Ok(0);
        }
        while let Some((arg, tail)) = args.split_first() {
            args = tail;
            let s = String::from_utf8_lossy(arg);
            if cmd == "set" {
                if s == "--" {
                    self.positional = args.to_vec();
                    break;
                }
                if s == "-A" {
                    let (n, values) = args
                        .split_first()
                        .ok_or_else(|| Fault::error("parameter name required"))?;
                    self.assign(
                        &String::from_utf8_lossy(n),
                        Data::Array(values.to_vec()),
                        false,
                        fds,
                    )?;
                    break;
                }
                if !(s.starts_with('-') || s.starts_with('+')) {
                    self.positional = [&[arg.clone()][..], args].concat();
                    break;
                }
            }
            let (name, enable) = if cmd == "set" {
                let yes = s.starts_with('-');
                if matches!(&*s, "-o" | "+o") {
                    let (n, t) = args
                        .split_first()
                        .ok_or_else(|| Fault::error("option name required"))?;
                    args = t;
                    (String::from_utf8_lossy(n).into_owned(), yes)
                } else {
                    for f in s[1..].chars() {
                        self.option(
                            match f {
                                'x' => "xtrace",
                                'u' => "nounset",
                                'e' => "errexit",
                                'm' => "monitor",
                                'F' => "noglob",
                                'I' => "ignorebraces",
                                'y' => "shwordsplit",
                                'f' => "norcs",
                                'a' => "allexport",
                                _ => return Err(Fault::error(format!("bad option: {f}"))),
                            },
                            yes,
                        )?;
                    }
                    continue;
                }
            } else {
                (s.into_owned(), cmd == "setopt")
            };
            if let Err(mut error) = self.option(&name, enable) {
                error.builtin = Some(match cmd {
                    "setopt" => "setopt",
                    "unsetopt" => "unsetopt",
                    _ => {
                        self.abort_expansion();
                        error.builtin = Some("set");
                        return Err(error);
                    }
                });
                status = self.report_at(error, fds, self.line);
            }
        }
        Ok(status)
    }
    pub(super) fn option(&mut self, name: &str, mut enable: bool) -> Result<()> {
        let normalized = name.to_ascii_lowercase().replace('_', "");
        let (key, invert) = option_key(&normalized);
        enable ^= invert;
        if key == "interactive" {
            return if enable == self.options.contains_id(opt!("interactive")) {
                Ok(())
            } else {
                Err(Fault::error(format!("can't change option: {name}")))
            };
        }
        if !OPTION_NAMES.contains(&key) {
            return Err(Fault::error(format!("no such option: {name}")));
        }
        if enable {
            self.options.insert(key);
        } else {
            self.options.remove(key);
        }
        Ok(())
    }
    pub(super) fn condition(&mut self, cond: &Condition<'_>, fds: &Descriptors) -> Result<bool> {
        match cond {
            Condition::Not(v) => Ok(!self.condition(v, fds)?),
            Condition::And(list) => {
                for v in list {
                    if !self.condition(v, fds)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Condition::Or(list) => {
                for v in list {
                    if self.condition(v, fds)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Condition::Word(w) => Ok(!self.scalar(w, fds)?.is_empty()),
            Condition::Prefix {
                operator,
                arguments,
            } => {
                if let Some(name) = operator.strip_prefix('-')
                    && self.modules.resolve('c', name)
                {
                    return self.completion_condition(name, arguments, fds);
                }
                let mut args = vec![operator.as_bytes().into()];
                for w in arguments {
                    args.push(self.scalar(w, fds)?);
                }
                self.test(&args, None)
            }
            Condition::Binary {
                left,
                operator,
                right,
            } => {
                let left = self.scalar(left, fds)?;
                if matches!(*operator, "=~" | "-regex-match")
                    && self.modules.resolve('C', "regex-match")
                {
                    let pattern = self.scalar(right, fds)?;
                    return self.regex_condition(&left, &pattern, fds);
                }
                if matches!(*operator, "=" | "==" | "!=") {
                    if pattern::plain(right.as_bytes()) {
                        return Ok((left == right.as_bytes()) != (*operator == "!="));
                    }
                    let source = self.pattern_argument(right, fds)?;
                    if pattern::plain(&source) {
                        return Ok((left == source) != (*operator == "!="));
                    }
                    let pattern = self.compile_pattern(&source).map_err(|mut error| {
                        self.abort_expansion();
                        error.code = 2;
                        error
                    })?;
                    let hit = self.match_pattern(&pattern, &left, fds)?;
                    Ok(hit != (*operator == "!="))
                } else {
                    let value = self.scalar(right, fds)?;
                    self.test(&[left, operator.as_bytes().into(), value], None)
                }
            }
        }
    }
    fn regex_condition(&mut self, text: &[u8], pattern: &[u8], fds: &Descriptors) -> Result<bool> {
        use onig::{
            EncodedBytes, EncodedChars, MatchParam, Regex, RegexOptions, Region, SearchOptions,
            Syntax,
        };
        let mut options =
            RegexOptions::REGEX_OPTION_MULTILINE | RegexOptions::REGEX_OPTION_SINGLELINE;
        if !self.options.contains_id(opt!("casematch")) {
            options |= RegexOptions::REGEX_OPTION_IGNORECASE;
        }
        let encoding = if self.options.contains_id(opt!("multibyte"))
            && std::str::from_utf8(pattern).is_ok()
            && std::str::from_utf8(text).is_ok()
        {
            "".encoding()
        } else {
            EncodedBytes::ascii(b"").encoding()
        };
        let re = match Regex::with_options_and_encoding(
            EncodedBytes::from_parts(pattern, encoding),
            options,
            Syntax::posix_extended(),
        ) {
            Ok(re) => re,
            Err(err) => {
                self.report_at(
                    Fault::error(format!("failed to compile regex: {err}")),
                    fds,
                    self.line,
                );
                return Ok(false);
            }
        };
        let haystack = || EncodedBytes::from_parts(text, encoding);
        let Some(start) = re
            .search_with_param(
                haystack(),
                0,
                text.len(),
                SearchOptions::empty(),
                None,
                MatchParam::default(),
            )
            .map_err(|e| Fault::error(e.to_string()))?
        else {
            return Ok(false);
        };
        // POSIX ERE chooses the longest match at the earliest starting point.
        let mut captures = Region::new();
        let longest =
            SearchOptions::from_bits_retain(RegexOptions::REGEX_OPTION_FIND_LONGEST.bits());
        re.match_with_param(
            haystack(),
            start,
            longest,
            Some(&mut captures),
            MatchParam::default(),
        )
        .map_err(|e| Fault::error(e.to_string()))?;

        let mut groups = vec![];
        let mut starts = vec![];
        let mut ends = vec![];
        let origin = i64::from(!self.options.contains_id(opt!("ksharrays")));
        let bash = self.options.contains_id(opt!("bashrematch"));
        let multibyte = self.options.contains_id(opt!("multibyte"));
        let offset = |i| {
            (if multibyte {
                String::from_utf8_lossy(&text[..i]).chars().count()
            } else {
                i
            }) as i64
                + origin
        };
        for i in 0..captures.len() {
            let (value, begin, end) = captures.pos(i).map_or((vec![], -1, -1), |(start, end)| {
                (text[start..end].to_vec(), offset(start), offset(end) - 1)
            });
            if bash {
                groups.push(value);
            } else if i == 0 {
                self.assign("MATCH", Data::Scalar(value), false, fds)?;
                self.assign("MBEGIN", Data::Scalar(begin.to_string().into()), false, fds)?;
                self.assign("MEND", Data::Scalar(end.to_string().into()), false, fds)?;
            } else {
                groups.push(value);
                starts.push(begin.to_string().into());
                ends.push(end.to_string().into());
            }
        }
        if bash {
            self.assign("BASH_REMATCH", Data::Array(groups), false, fds)?;
        } else if !groups.is_empty() {
            self.assign("match", Data::Array(groups), false, fds)?;
            self.assign("mbegin", Data::Array(starts), false, fds)?;
            self.assign("mend", Data::Array(ends), false, fds)?;
        }
        Ok(true)
    }
    fn test(&mut self, args: &[Vec<u8>], builtin: Option<&'static str>) -> Result<bool> {
        let text = |v: &[u8]| String::from_utf8_lossy(v).into_owned();
        match args {
            [] => Ok(false),
            [v] => Ok(!v.is_empty()),
            [op, v] if matches!(op.as_slice(), b"!" | b"-z") => Ok(v.is_empty()),
            [op, v] if op == b"-n" => Ok(!v.is_empty()),
            [op, v] => {
                let path = self.cwd.join(word::native(v)?);
                Ok(match op.as_slice() {
                    b"-e" | b"-a" => path.exists(),
                    b"-f" => path.is_file(),
                    #[cfg(unix)]
                    b"-b" | b"-c" | b"-p" | b"-S" => {
                        use std::os::unix::fs::FileTypeExt;
                        path.metadata().is_ok_and(|m| match op.as_slice() {
                            b"-b" => m.file_type().is_block_device(),
                            b"-c" => m.file_type().is_char_device(),
                            b"-p" => m.file_type().is_fifo(),
                            _ => m.file_type().is_socket(),
                        })
                    }
                    b"-g" | b"-k" | b"-u" | b"-G" | b"-O" => path
                        .metadata()
                        .and_then(|m| platform::file_access(&path, &m, true))
                        .is_ok_and(|(uid, gid, mode)| match op.as_slice() {
                            b"-g" => mode & 0o2000 != 0,
                            b"-k" => mode & 0o1000 != 0,
                            b"-u" => mode & 0o4000 != 0,
                            b"-O" => uid == platform::identity("EUID"),
                            _ => gid == platform::identity("EGID"),
                        }),
                    b"-N" => path.metadata().is_ok_and(
                        |m| matches!((m.modified(), m.accessed()), (Ok(w), Ok(r)) if w > r),
                    ),
                    b"-d" => path.is_dir(),
                    b"-s" => path.metadata().is_ok_and(|m| m.len() > 0),
                    b"-L" | b"-h" => path.is_symlink(),
                    b"-r" if path.is_dir() => path.read_dir().is_ok(),
                    b"-r" => std::fs::File::open(path).is_ok(),
                    b"-x" => platform::executable(&path, &self.environment),
                    b"-w" => path.metadata().is_ok_and(|m| !m.permissions().readonly()),
                    b"-o" => {
                        let key = text(v).to_ascii_lowercase().replace('_', "");
                        let (name, invert) = option_key(&key);
                        self.options.contains(name) != invert
                    }
                    b"-v" => self.get(&text(v)).is_some(),
                    _ => return Err(Fault::error(format!("unknown condition: {}", text(op)))),
                })
            }
            [a, op, b] if matches!(op.as_slice(), b"-nt" | b"-ot") => {
                let modified = |value| -> Result<_> {
                    Ok(self
                        .cwd
                        .join(word::native(value)?)
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok())
                };
                Ok(
                    matches!((modified(a)?, modified(b)?), (Some(l), Some(r)) if if op == b"-nt" { l > r } else { l < r }),
                )
            }
            #[cfg(unix)]
            [a, op, b] if op == b"-ef" => {
                use std::os::unix::fs::MetadataExt;
                let identity = |value| -> Result<_> {
                    Ok(self
                        .cwd
                        .join(word::native(value)?)
                        .metadata()
                        .ok()
                        .map(|m| (m.dev(), m.ino())))
                };
                Ok(matches!((identity(a)?, identity(b)?), (Some(l), Some(r)) if l == r))
            }
            [a, op, b] if matches!(op.as_slice(), b"=" | b"==" | b"!=" | b"<" | b">") => {
                Ok(match op.as_slice() {
                    b"!=" => a != b,
                    b"<" => a < b,
                    b">" => a > b,
                    _ => a == b,
                })
            }
            [a, op, b]
                if matches!(
                    op.as_slice(),
                    b"-eq" | b"-ne" | b"-lt" | b"-le" | b"-gt" | b"-ge"
                ) =>
            {
                let l = self.math(&text(a))?;
                let r = self.math(&text(b))?;
                Ok(l.binary(
                    match op.as_slice() {
                        b"-eq" => "==",
                        b"-ne" => "!=",
                        b"-lt" => "<",
                        b"-le" => "<=",
                        b"-gt" => ">",
                        _ => ">=",
                    },
                    r,
                )?
                .truth())
            }
            [open, inner @ .., close] if open == b"(" && close == b")" => self.test(inner, builtin),
            _ => {
                for op in [b"-o", b"-a"] {
                    if let Some(i) = args
                        .iter()
                        .enumerate()
                        .skip(1)
                        .find_map(|(i, arg)| (arg == op).then_some(i))
                    {
                        let l = self.test(&args[..i], builtin)?;
                        let r = self.test(&args[i + 1..], builtin)?;
                        return Ok(if op == b"-o" { l || r } else { l && r });
                    }
                }
                if args[0] == b"!" {
                    return Ok(!self.test(&args[1..], builtin)?);
                }
                if builtin.is_some()
                    && args.len() > 2
                    && matches!(args[0].as_slice(), [b'-', op] if b"abcdefghknoprstuvwxzLONGS".contains(op))
                {
                    return Err(Fault {
                        code: 2,
                        builtin,
                        ..Fault::error("too many arguments")
                    });
                }
                Err(Fault::error("invalid test expression"))
            }
        }
    }

    // When monitored, a read stage shares the pipeline's process group. The
    // foreground shell adopts assignments only if the job never stopped.
    fn pipeline_assign(&mut self, name: &str, value: Data, fds: &Descriptors) -> Result<()> {
        let Some(file) = self.pipeline_result.clone() else {
            return self.assign(name, value, false, fds);
        };
        #[cfg(unix)]
        {
            let mut active = [0];
            std::os::unix::fs::FileExt::read_exact_at(file.as_ref(), &mut active, 0)?;
            if active == [0] {
                self.pipeline_result = None;
                return self.assign(name, value, false, fds);
            }
        }
        self.assign(name, value.clone(), false, fds)?;
        let mut file = file.as_ref();
        let mut record = Vec::new();
        let field = |record: &mut Vec<u8>, bytes: &[u8]| -> io::Result<()> {
            let n = u32::try_from(bytes.len()).map_err(io::Error::other)?;
            record.extend(n.to_le_bytes());
            record.extend(bytes);
            Ok(())
        };
        field(&mut record, name.as_bytes())?;
        let count = match &value {
            Data::Array(v) => u32::try_from(v.len()).map_err(io::Error::other)?,
            Data::Scalar(_) => u32::MAX,
            Data::Association(_) => {
                return Err(Fault::error("unexpected associative pipeline assignment"));
            }
        };
        record.extend(count.to_le_bytes());
        for bytes in value.fields() {
            field(&mut record, &bytes)?;
        }
        let length = u32::try_from(record.len()).map_err(io::Error::other)?;
        file.write_all(&length.to_le_bytes())?;
        file.write_all(&record)?;
        Ok(())
    }

    fn read(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        key_span!(
            "builtin read",
            args.last().map_or(b"".as_slice(), Vec::as_slice)
        );
        let mut timeout = None;
        let mut from_stack = false;
        let (mut fd, mut delim, mut count) = (0, &b"\n"[..], None);
        let multibyte = self.options.contains_id(opt!("multibyte"));
        let (mut raw, mut array, mut echo, mut assign, mut query) =
            (false, false, false, true, false);
        while let Some((arg, tail)) = args.split_first() {
            let Some(mut flags) = arg.strip_prefix(b"-") else {
                break;
            };
            args = tail;
            if flags == b"-" {
                break;
            }
            while let Some((&f, rest)) = flags.split_first() {
                flags = rest;
                match f {
                    b'r' => raw = true,
                    b'z' => from_stack = true,
                    b'A' => array = true,
                    b'p' => fd = -1,
                    b'E' => echo = true,
                    b'e' => {
                        echo = true;
                        assign = false;
                    }
                    b't' => {
                        let value = if !rest.is_empty() {
                            Some(rest)
                        } else if let Some((v, t)) = args.split_first()
                            && v.first().is_some_and(|b| b.is_ascii_digit() || *b == b'.')
                        {
                            args = t;
                            Some(v.as_slice())
                        } else {
                            None
                        };
                        let seconds = if let Some(v) = value {
                            String::from_utf8_lossy(v)
                                .parse::<f64>()
                                .map_err(|_| Fault::error("invalid timeout"))?
                        } else {
                            0.0
                        };
                        timeout = Some(
                            std::time::Duration::try_from_secs_f64(seconds)
                                .map_err(|_| Fault::error("invalid timeout"))?,
                        );
                        break;
                    }
                    b'q' => {
                        query = true;
                        count = Some(1);
                    }
                    b'd' | b'u' | b'k' => {
                        let val: &[u8] = if !rest.is_empty() {
                            rest
                        } else if f == b'k'
                            && !args
                                .first()
                                .is_some_and(|a| a.iter().all(u8::is_ascii_digit))
                        {
                            b"1"
                        } else {
                            let (v, t) = args
                                .split_first()
                                .ok_or_else(|| Fault::error("option argument required"))?;
                            args = t;
                            v
                        };
                        match f {
                            b'd' => {
                                let first = val
                                    .utf8_chunks()
                                    .next()
                                    .and_then(|chunk| chunk.valid().chars().next());
                                let size = if multibyte {
                                    first.map_or(1, char::len_utf8)
                                } else {
                                    1
                                };
                                delim = val.get(..size).unwrap_or(b"\0");
                            }
                            b'u' => {
                                fd = String::from_utf8_lossy(val)
                                    .parse()
                                    .ok()
                                    .filter(|&n| n >= 0)
                                    .ok_or_else(|| Fault::error("invalid descriptor"))?
                            }
                            _ => {
                                count = Some(
                                    String::from_utf8_lossy(val)
                                        .parse::<usize>()
                                        .map_err(|_| Fault::error("invalid count"))?,
                                )
                            }
                        }
                        break;
                    }
                    _ => return Err(Fault::error(format!("read: bad option: {}", f as char))),
                }
            }
        }
        if let Some(prompt) = args
            .first()
            .and_then(|a| a.iter().position(|&b| b == b'?').map(|i| &a[i + 1..]))
            && self.options.contains_id(opt!("interactive"))
        {
            platform::file(fds, 2)?.write_all(prompt)?;
        }
        let coprocess;
        let stack = from_stack.then(|| self.line_stack().pop().map(|(s, _)| s).unwrap_or_default());
        let mut stack_input = stack.as_deref().unwrap_or_default();
        let input = if from_stack {
            None
        } else if fd == -1 {
            coprocess = self.coprocess_fd(false)?;
            Some(coprocess.as_ref())
        } else {
            fds.get(&fd).and_then(Option::as_deref)
        };
        let started = std::time::Instant::now();
        let mut protected = vec![];
        let mut bytes = vec![];
        let mut ended = if from_stack {
            stack_input.is_empty()
        } else {
            input.is_none()
        };
        let mut escaped = false;
        let mut chars = 0;
        let mut char_start = 0;
        while count.is_none_or(|n| chars < n) {
            let mut b = [0];
            if let Some(input) = input
                && (self.host.is_some() || timeout.is_some())
            {
                if signals::pending() {
                    self.pending_signals(fds);
                    if self.jump.is_some() {
                        return Ok(self.last);
                    }
                }
                // zsh's -t checks availability before consuming the first byte.
                let remaining = timeout.map(|d| d.saturating_sub(started.elapsed()));
                let quantum = std::time::Duration::from_millis(25);
                match platform::ready(input, remaining.map_or(quantum, |d| d.min(quantum))) {
                    Ok(true) => {}
                    Ok(false) if timeout.is_some_and(|d| started.elapsed() >= d) => return Ok(1),
                    Ok(false) => continue,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            let result = if let Some(mut file) = input {
                file.read(&mut b)
            } else {
                stack_input.read(&mut b)
            };
            match result {
                Ok(0) => {
                    ended |= !from_stack;
                    break;
                }
                Ok(_) => timeout = None,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
            let c = b[0];
            let prefix = &delim[..delim.len() - 1];
            if !from_stack
                && count.is_none()
                && !escaped
                && delim.last() == Some(&c)
                && bytes.ends_with(prefix)
                && !protected[protected.len() - prefix.len()..].contains(&true)
            {
                bytes.truncate(bytes.len() - prefix.len());
                protected.truncate(bytes.len());
                #[cfg(windows)]
                if delim == b"\n" && bytes.last() == Some(&b'\r') {
                    bytes.pop();
                    protected.pop();
                }
                break;
            }
            if !raw && count.is_none() && !escaped && c == b'\\' {
                escaped = true;
                continue;
            }
            if !escaped || c != b'\n' {
                bytes.push(c);
                protected.push(escaped);
                if count.is_some() {
                    if !multibyte {
                        chars += 1;
                    } else {
                        match std::str::from_utf8(&bytes[char_start..]) {
                            Err(e) if e.error_len().is_none() => {}
                            _ => {
                                chars += 1;
                                char_start = bytes.len();
                            }
                        }
                    }
                }
            }
            escaped = false;
        }
        if query {
            let yes = matches!(&*bytes, b"y" | b"Y");
            bytes = if yes { b"y".into() } else { b"n".into() };
            ended = !yes;
        }
        let default = if array { "reply" } else { "REPLY" };
        let names = if args.is_empty() {
            vec![default.into()]
        } else {
            args.iter()
                .map(|a| {
                    let text = String::from_utf8_lossy(a);
                    match text.split_once('?') {
                        Some(("", _)) => default.into(),
                        Some((name, _)) => name.into(),
                        None => text.into_owned(),
                    }
                })
                .collect()
        };
        let ifs = self.ifs();
        let parts = expansion::field_ranges(&bytes, &ifs, &protected);
        if array {
            if echo {
                for v in &parts {
                    let mut out = platform::file(fds, 1)?;
                    out.write_all(&bytes[v.clone()])?;
                    writeln!(out)?;
                }
            }
            if assign {
                self.pipeline_assign(
                    &names[0],
                    Data::Array(parts.into_iter().map(|r| bytes[r].to_vec()).collect()),
                    fds,
                )?;
            }
        } else {
            for (i, name) in names.iter().enumerate() {
                let v = if count.is_some() {
                    bytes.clone()
                } else if i + 1 == names.len() {
                    let start = parts.get(i).map_or(bytes.len(), |r| r.start);
                    let mut end = bytes.len();
                    while end > start
                        && !protected[end - 1]
                        && matches!(bytes[end - 1], b' ' | b'\t' | b'\n')
                        && ifs.contains(&bytes[end - 1])
                    {
                        end -= 1;
                    }
                    bytes[start..end].to_vec()
                } else {
                    parts
                        .get(i)
                        .map_or_else(Vec::new, |r| bytes[r.clone()].to_vec())
                };
                if echo {
                    let mut out = platform::file(fds, 1)?;
                    out.write_all(&v)?;
                    writeln!(out)?;
                }
                if assign {
                    self.pipeline_assign(name, Data::Scalar(v), fds)?;
                }
            }
        }
        Ok(i32::from(ended))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_builtin_id_map_covers_core_and_module_builtins() {
        assert!(BUILTIN_MAP.windows(2).all(|w| w[0].0 < w[1].0));
        for &(name, id) in BUILTIN_MAP {
            assert_eq!(BuiltinId::lookup(name), Some(id), "{name}");
            assert_eq!(is_core_builtin(name), id.is_core(), "{name}");
        }
        for &name in BUILTINS {
            let id = BuiltinId::lookup(name).expect("core builtin must have an id");
            assert!(id.is_core(), "{name}");
            assert_eq!(id.module_feature(), None, "{name}");
        }
        for (fid, feat) in modules::FEATURES.iter().enumerate() {
            if feat.kind == 'b' {
                let id = BuiltinId::lookup(feat.name).expect("module builtin must have an id");
                assert!(!id.is_core(), "{}", feat.name);
                assert_eq!(id.module_feature(), Some(fid), "{}", feat.name);
            }
        }
        for &decl in DECLARATIONS {
            assert_eq!(BuiltinId::lookup(decl), None, "{decl}");
            assert!(!is_core_builtin(decl), "{decl}");
        }
        assert_eq!(BuiltinId::lookup("not_a_builtin"), None);
        assert!(!is_core_builtin("not_a_builtin"));
    }
}
