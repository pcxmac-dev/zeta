// zmodload follows the feature and dependency model of Src/module.c.
// Copyright (c) 1996-1997 Zoltan Hidvegi. See LICENSE.md.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum ModuleId {
    Complete,
    Complist,
    Computil,
    Datetime,
    Langinfo,
    Main,
    Mathfunc,
    Parameter,
    Regex,
    #[cfg(target_os = "linux")]
    Rlimits,
    System,
    Terminfo,
    Zle,
    Zleparameter,
    Zpty,
    Zutil,
}

#[derive(Clone, Copy)]
pub(crate) struct FeatureSpec {
    pub(crate) kind: char,
    pub(crate) name: &'static str,
    pub(crate) spec: &'static str,
    pub(crate) module: ModuleId,
}

#[derive(Clone, Copy)]
struct ModuleSpec {
    name: &'static str,
    dep: Option<ModuleId>,
    start: usize,
    len: usize,
    all_mask: u128,
}

impl ModuleSpec {
    fn features(&self) -> std::ops::Range<usize> {
        self.start..self.start + self.len
    }
}

const MODULE_DEFS: &[(ModuleId, &str, Option<ModuleId>)] = &[
    (ModuleId::Complete, "zsh/complete", Some(ModuleId::Zle)),
    (ModuleId::Complist, "zsh/complist", Some(ModuleId::Complete)),
    (ModuleId::Computil, "zsh/computil", Some(ModuleId::Complete)),
    (ModuleId::Datetime, "zsh/datetime", None),
    (ModuleId::Langinfo, "zsh/langinfo", None),
    (ModuleId::Main, "zsh/main", None),
    (ModuleId::Mathfunc, "zsh/mathfunc", None),
    (ModuleId::Parameter, "zsh/parameter", None),
    (ModuleId::Regex, "zsh/regex", None),
    #[cfg(target_os = "linux")]
    (ModuleId::Rlimits, "zsh/rlimits", None),
    (ModuleId::System, "zsh/system", None),
    (ModuleId::Terminfo, "zsh/terminfo", None),
    (ModuleId::Zle, "zsh/zle", None),
    (
        ModuleId::Zleparameter,
        "zsh/zleparameter",
        Some(ModuleId::Zle),
    ),
    (ModuleId::Zpty, "zsh/zpty", None),
    (ModuleId::Zutil, "zsh/zutil", None),
];

const fn feat(kind: char, name: &'static str, spec: &'static str, module: ModuleId) -> FeatureSpec {
    FeatureSpec {
        kind,
        name,
        spec,
        module,
    }
}

// Grouped by module in exact catalog listing order so `zmodload -lF`/`-LF`
// preserves zsh's feature order without sorting or allocating.
pub(crate) const FEATURES: &[FeatureSpec] = &[
    // zsh/complete
    feat('b', "compadd", "b:compadd", ModuleId::Complete),
    feat('b', "compset", "b:compset", ModuleId::Complete),
    feat('c', "prefix", "c:prefix", ModuleId::Complete),
    feat('c', "suffix", "c:suffix", ModuleId::Complete),
    feat('c', "between", "c:between", ModuleId::Complete),
    feat('c', "after", "c:after", ModuleId::Complete),
    // zsh/computil
    feat('b', "compdescribe", "b:compdescribe", ModuleId::Computil),
    feat('b', "comparguments", "b:comparguments", ModuleId::Computil),
    feat('b', "compvalues", "b:compvalues", ModuleId::Computil),
    feat('b', "compquote", "b:compquote", ModuleId::Computil),
    feat('b', "comptags", "b:comptags", ModuleId::Computil),
    feat('b', "comptry", "b:comptry", ModuleId::Computil),
    feat('b', "compfiles", "b:compfiles", ModuleId::Computil),
    feat('b', "compgroups", "b:compgroups", ModuleId::Computil),
    // zsh/datetime
    feat('b', "strftime", "b:strftime", ModuleId::Datetime),
    feat('p', "EPOCHSECONDS", "p:EPOCHSECONDS", ModuleId::Datetime),
    feat('p', "EPOCHREALTIME", "p:EPOCHREALTIME", ModuleId::Datetime),
    feat('p', "epochtime", "p:epochtime", ModuleId::Datetime),
    // zsh/langinfo
    feat('p', "langinfo", "p:langinfo", ModuleId::Langinfo),
    // zsh/mathfunc
    feat('f', "abs", "f:abs", ModuleId::Mathfunc),
    feat('f', "acos", "f:acos", ModuleId::Mathfunc),
    feat('f', "acosh", "f:acosh", ModuleId::Mathfunc),
    feat('f', "asin", "f:asin", ModuleId::Mathfunc),
    feat('f', "asinh", "f:asinh", ModuleId::Mathfunc),
    feat('f', "atan", "f:atan", ModuleId::Mathfunc),
    feat('f', "atanh", "f:atanh", ModuleId::Mathfunc),
    feat('f', "cbrt", "f:cbrt", ModuleId::Mathfunc),
    feat('f', "ceil", "f:ceil", ModuleId::Mathfunc),
    feat('f', "copysign", "f:copysign", ModuleId::Mathfunc),
    feat('f', "cos", "f:cos", ModuleId::Mathfunc),
    feat('f', "cosh", "f:cosh", ModuleId::Mathfunc),
    feat('f', "exp", "f:exp", ModuleId::Mathfunc),
    feat('f', "expm1", "f:expm1", ModuleId::Mathfunc),
    feat('f', "fabs", "f:fabs", ModuleId::Mathfunc),
    feat('f', "float", "f:float", ModuleId::Mathfunc),
    feat('f', "floor", "f:floor", ModuleId::Mathfunc),
    feat('f', "fmod", "f:fmod", ModuleId::Mathfunc),
    feat('f', "hypot", "f:hypot", ModuleId::Mathfunc),
    feat('f', "int", "f:int", ModuleId::Mathfunc),
    feat('f', "isinf", "f:isinf", ModuleId::Mathfunc),
    feat('f', "isnan", "f:isnan", ModuleId::Mathfunc),
    feat('f', "ldexp", "f:ldexp", ModuleId::Mathfunc),
    feat('f', "log", "f:log", ModuleId::Mathfunc),
    feat('f', "log10", "f:log10", ModuleId::Mathfunc),
    feat('f', "log1p", "f:log1p", ModuleId::Mathfunc),
    feat('f', "log2", "f:log2", ModuleId::Mathfunc),
    feat('f', "rint", "f:rint", ModuleId::Mathfunc),
    feat('f', "sin", "f:sin", ModuleId::Mathfunc),
    feat('f', "sinh", "f:sinh", ModuleId::Mathfunc),
    feat('f', "sqrt", "f:sqrt", ModuleId::Mathfunc),
    feat('f', "tan", "f:tan", ModuleId::Mathfunc),
    feat('f', "tanh", "f:tanh", ModuleId::Mathfunc),
    // zsh/parameter
    feat('p', "parameters", "p:parameters", ModuleId::Parameter),
    feat('p', "commands", "p:commands", ModuleId::Parameter),
    feat('p', "functions", "p:functions", ModuleId::Parameter),
    feat('p', "funcstack", "p:funcstack", ModuleId::Parameter),
    feat('p', "functrace", "p:functrace", ModuleId::Parameter),
    feat(
        'p',
        "funcsourcetrace",
        "p:funcsourcetrace",
        ModuleId::Parameter,
    ),
    feat('p', "funcfiletrace", "p:funcfiletrace", ModuleId::Parameter),
    feat('p', "builtins", "p:builtins", ModuleId::Parameter),
    feat('p', "options", "p:options", ModuleId::Parameter),
    feat('p', "modules", "p:modules", ModuleId::Parameter),
    feat('p', "history", "p:history", ModuleId::Parameter),
    feat('p', "aliases", "p:aliases", ModuleId::Parameter),
    feat('p', "jobstates", "p:jobstates", ModuleId::Parameter),
    feat('p', "jobtexts", "p:jobtexts", ModuleId::Parameter),
    // zsh/regex
    feat('C', "regex-match", "C:regex-match", ModuleId::Regex),
    // zsh/rlimits
    #[cfg(target_os = "linux")]
    feat('b', "ulimit", "b:ulimit", ModuleId::Rlimits),
    #[cfg(target_os = "linux")]
    feat('b', "limit", "b:limit", ModuleId::Rlimits),
    #[cfg(target_os = "linux")]
    feat('b', "unlimit", "b:unlimit", ModuleId::Rlimits),
    // zsh/system
    feat('b', "sysread", "b:sysread", ModuleId::System),
    feat('b', "syswrite", "b:syswrite", ModuleId::System),
    feat('b', "sysopen", "b:sysopen", ModuleId::System),
    feat('b', "sysseek", "b:sysseek", ModuleId::System),
    feat('b', "syserror", "b:syserror", ModuleId::System),
    feat('p', "sysparams", "p:sysparams", ModuleId::System),
    // zsh/terminfo
    feat('p', "terminfo", "p:terminfo", ModuleId::Terminfo),
    feat('b', "echoti", "b:echoti", ModuleId::Terminfo),
    // zsh/zle
    feat('b', "bindkey", "b:bindkey", ModuleId::Zle),
    feat('b', "zle", "b:zle", ModuleId::Zle),
    // zsh/zleparameter
    feat('p', "widgets", "p:widgets", ModuleId::Zleparameter),
    feat('p', "keymaps", "p:keymaps", ModuleId::Zleparameter),
    // zsh/zpty
    feat('b', "zpty", "b:zpty", ModuleId::Zpty),
    // zsh/zutil
    feat('b', "zformat", "b:zformat", ModuleId::Zutil),
    feat('b', "zstyle", "b:zstyle", ModuleId::Zutil),
    feat('b', "zregexparse", "b:zregexparse", ModuleId::Zutil),
    feat('b', "zparseopts", "b:zparseopts", ModuleId::Zutil),
];

const MODULE_COUNT: usize = MODULE_DEFS.len();
const FEATURE_COUNT: usize = FEATURES.len();

const fn str_lt(a: &str, b: &str) -> bool {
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

const fn str_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn feature_lt(a: usize, b: usize) -> bool {
    let fa = FEATURES[a];
    let fb = FEATURES[b];
    if fa.kind != fb.kind {
        (fa.kind as u32) < (fb.kind as u32)
    } else {
        str_lt(fa.name, fb.name)
    }
}

const MODULES: [ModuleSpec; MODULE_COUNT] = {
    assert!(MODULE_COUNT <= 32, "module bitset fits in u32");
    assert!(FEATURE_COUNT <= 128, "feature bitset fits in u128");
    let mut out = [ModuleSpec {
        name: "",
        dep: None,
        start: 0,
        len: 0,
        all_mask: 0,
    }; MODULE_COUNT];
    let mut i = 0;
    while i < MODULE_COUNT {
        let (id, name, dep) = MODULE_DEFS[i];
        assert!(id as usize == i, "MODULE_DEFS index must match ModuleId");
        if i > 0 {
            assert!(
                str_lt(MODULE_DEFS[i - 1].1, name),
                "MODULE_DEFS must be sorted"
            );
        }
        let mut start = FEATURE_COUNT;
        let mut len = 0;
        let mut mask = 0u128;
        let mut f = 0;
        while f < FEATURE_COUNT {
            if FEATURES[f].module as usize == i {
                if len == 0 {
                    start = f;
                } else {
                    assert!(start + len == f, "module features must be contiguous");
                }
                len += 1;
                mask |= 1u128 << f;
            }
            f += 1;
        }
        if len == 0 {
            start = 0;
        }
        out[i] = ModuleSpec {
            name,
            dep,
            start,
            len,
            all_mask: mask,
        };
        i += 1;
    }
    out
};

const DEFAULT_AUTOLOAD_MASK: u128 = {
    let mut mask = 0u128;
    let mut i = 0;
    while i < FEATURE_COUNT {
        if FEATURES[i].module as usize != ModuleId::Mathfunc as usize {
            mask |= 1u128 << i;
        }
        i += 1;
    }
    mask
};

const SORTED_FEATURES: [usize; FEATURE_COUNT] = {
    let mut order = [0usize; FEATURE_COUNT];
    let mut i = 0;
    while i < FEATURE_COUNT {
        order[i] = i;
        i += 1;
    }
    let mut i = 1;
    while i < FEATURE_COUNT {
        let key = order[i];
        let mut j = i;
        while j > 0 && feature_lt(key, order[j - 1]) {
            order[j] = order[j - 1];
            j -= 1;
        }
        order[j] = key;
        i += 1;
    }
    let mut i = 1;
    while i < FEATURE_COUNT {
        assert!(
            feature_lt(order[i - 1], order[i]),
            "duplicate feature in FEATURES"
        );
        i += 1;
    }
    order
};

pub(crate) const fn feature_id(kind: char, name: &str) -> usize {
    let mut i = 0;
    while i < FEATURE_COUNT {
        if FEATURES[i].kind == kind && str_eq(FEATURES[i].name, name) {
            return i;
        }
        i += 1;
    }
    panic!("unknown catalog feature")
}

const fn module_id(name: &str) -> Option<ModuleId> {
    match name.as_bytes() {
        b"zsh/complete" => Some(ModuleId::Complete),
        b"zsh/complist" => Some(ModuleId::Complist),
        b"zsh/computil" => Some(ModuleId::Computil),
        b"zsh/datetime" => Some(ModuleId::Datetime),
        b"zsh/langinfo" => Some(ModuleId::Langinfo),
        b"zsh/main" => Some(ModuleId::Main),
        b"zsh/mathfunc" => Some(ModuleId::Mathfunc),
        b"zsh/parameter" => Some(ModuleId::Parameter),
        b"zsh/regex" => Some(ModuleId::Regex),
        #[cfg(target_os = "linux")]
        b"zsh/rlimits" => Some(ModuleId::Rlimits),
        b"zsh/system" => Some(ModuleId::System),
        b"zsh/terminfo" => Some(ModuleId::Terminfo),
        b"zsh/zle" => Some(ModuleId::Zle),
        b"zsh/zleparameter" => Some(ModuleId::Zleparameter),
        b"zsh/zpty" => Some(ModuleId::Zpty),
        b"zsh/zutil" => Some(ModuleId::Zutil),
        _ => None,
    }
}

pub(crate) const fn lookup_feature(kind: char, name: &str) -> Option<usize> {
    match kind {
        'p' => match name.as_bytes() {
            b"parameters" => Some(const { feature_id('p', "parameters") }),
            b"commands" => Some(const { feature_id('p', "commands") }),
            b"functions" => Some(const { feature_id('p', "functions") }),
            b"funcstack" => Some(const { feature_id('p', "funcstack") }),
            b"functrace" => Some(const { feature_id('p', "functrace") }),
            b"funcsourcetrace" => Some(const { feature_id('p', "funcsourcetrace") }),
            b"funcfiletrace" => Some(const { feature_id('p', "funcfiletrace") }),
            b"builtins" => Some(const { feature_id('p', "builtins") }),
            b"options" => Some(const { feature_id('p', "options") }),
            b"modules" => Some(const { feature_id('p', "modules") }),
            b"history" => Some(const { feature_id('p', "history") }),
            b"aliases" => Some(const { feature_id('p', "aliases") }),
            b"jobstates" => Some(const { feature_id('p', "jobstates") }),
            b"jobtexts" => Some(const { feature_id('p', "jobtexts") }),
            b"widgets" => Some(const { feature_id('p', "widgets") }),
            b"keymaps" => Some(const { feature_id('p', "keymaps") }),
            b"EPOCHSECONDS" => Some(const { feature_id('p', "EPOCHSECONDS") }),
            b"EPOCHREALTIME" => Some(const { feature_id('p', "EPOCHREALTIME") }),
            b"epochtime" => Some(const { feature_id('p', "epochtime") }),
            b"sysparams" => Some(const { feature_id('p', "sysparams") }),
            b"terminfo" => Some(const { feature_id('p', "terminfo") }),
            b"langinfo" => Some(const { feature_id('p', "langinfo") }),
            _ => None,
        },
        'b' => match name.as_bytes() {
            b"bindkey" => Some(const { feature_id('b', "bindkey") }),
            b"zle" => Some(const { feature_id('b', "zle") }),
            b"compadd" => Some(const { feature_id('b', "compadd") }),
            b"compset" => Some(const { feature_id('b', "compset") }),
            b"zpty" => Some(const { feature_id('b', "zpty") }),
            b"compdescribe" => Some(const { feature_id('b', "compdescribe") }),
            b"comparguments" => Some(const { feature_id('b', "comparguments") }),
            b"compvalues" => Some(const { feature_id('b', "compvalues") }),
            b"compquote" => Some(const { feature_id('b', "compquote") }),
            b"comptags" => Some(const { feature_id('b', "comptags") }),
            b"comptry" => Some(const { feature_id('b', "comptry") }),
            b"compfiles" => Some(const { feature_id('b', "compfiles") }),
            b"compgroups" => Some(const { feature_id('b', "compgroups") }),
            b"zformat" => Some(const { feature_id('b', "zformat") }),
            b"zstyle" => Some(const { feature_id('b', "zstyle") }),
            b"zregexparse" => Some(const { feature_id('b', "zregexparse") }),
            b"zparseopts" => Some(const { feature_id('b', "zparseopts") }),
            b"strftime" => Some(const { feature_id('b', "strftime") }),
            b"sysread" => Some(const { feature_id('b', "sysread") }),
            b"syswrite" => Some(const { feature_id('b', "syswrite") }),
            b"sysopen" => Some(const { feature_id('b', "sysopen") }),
            b"sysseek" => Some(const { feature_id('b', "sysseek") }),
            b"syserror" => Some(const { feature_id('b', "syserror") }),
            b"echoti" => Some(const { feature_id('b', "echoti") }),
            #[cfg(target_os = "linux")]
            b"ulimit" => Some(const { feature_id('b', "ulimit") }),
            #[cfg(target_os = "linux")]
            b"limit" => Some(const { feature_id('b', "limit") }),
            #[cfg(target_os = "linux")]
            b"unlimit" => Some(const { feature_id('b', "unlimit") }),
            _ => None,
        },
        'c' => match name.as_bytes() {
            b"prefix" => Some(const { feature_id('c', "prefix") }),
            b"suffix" => Some(const { feature_id('c', "suffix") }),
            b"between" => Some(const { feature_id('c', "between") }),
            b"after" => Some(const { feature_id('c', "after") }),
            _ => None,
        },
        'C' => match name.as_bytes() {
            b"regex-match" => Some(const { feature_id('C', "regex-match") }),
            _ => None,
        },
        'f' => match name.as_bytes() {
            b"abs" => Some(const { feature_id('f', "abs") }),
            b"acos" => Some(const { feature_id('f', "acos") }),
            b"acosh" => Some(const { feature_id('f', "acosh") }),
            b"asin" => Some(const { feature_id('f', "asin") }),
            b"asinh" => Some(const { feature_id('f', "asinh") }),
            b"atan" => Some(const { feature_id('f', "atan") }),
            b"atanh" => Some(const { feature_id('f', "atanh") }),
            b"cbrt" => Some(const { feature_id('f', "cbrt") }),
            b"ceil" => Some(const { feature_id('f', "ceil") }),
            b"copysign" => Some(const { feature_id('f', "copysign") }),
            b"cos" => Some(const { feature_id('f', "cos") }),
            b"cosh" => Some(const { feature_id('f', "cosh") }),
            b"exp" => Some(const { feature_id('f', "exp") }),
            b"expm1" => Some(const { feature_id('f', "expm1") }),
            b"fabs" => Some(const { feature_id('f', "fabs") }),
            b"float" => Some(const { feature_id('f', "float") }),
            b"floor" => Some(const { feature_id('f', "floor") }),
            b"fmod" => Some(const { feature_id('f', "fmod") }),
            b"hypot" => Some(const { feature_id('f', "hypot") }),
            b"int" => Some(const { feature_id('f', "int") }),
            b"isinf" => Some(const { feature_id('f', "isinf") }),
            b"isnan" => Some(const { feature_id('f', "isnan") }),
            b"ldexp" => Some(const { feature_id('f', "ldexp") }),
            b"log" => Some(const { feature_id('f', "log") }),
            b"log10" => Some(const { feature_id('f', "log10") }),
            b"log1p" => Some(const { feature_id('f', "log1p") }),
            b"log2" => Some(const { feature_id('f', "log2") }),
            b"rint" => Some(const { feature_id('f', "rint") }),
            b"sin" => Some(const { feature_id('f', "sin") }),
            b"sinh" => Some(const { feature_id('f', "sinh") }),
            b"sqrt" => Some(const { feature_id('f', "sqrt") }),
            b"tan" => Some(const { feature_id('f', "tan") }),
            b"tanh" => Some(const { feature_id('f', "tanh") }),
            _ => None,
        },
        _ => None,
    }
}

const _: () = {
    let mut i = 0;
    while i < MODULE_COUNT {
        assert!(
            matches!(module_id(MODULES[i].name), Some(id) if id as usize == i),
            "module_id must match MODULES"
        );
        i += 1;
    }
    let mut f = 0;
    while f < FEATURE_COUNT {
        let feat = FEATURES[f];
        assert!(
            matches!(lookup_feature(feat.kind, feat.name), Some(id) if id == f),
            "lookup_feature must match FEATURES"
        );
        let spec = feat.spec.as_bytes();
        assert!(
            spec.len() == feat.name.len() + 2 && spec[0] == feat.kind as u8 && spec[1] == b':',
            "feature spec must be <kind>:<name>"
        );
        f += 1;
    }
};

fn find_module_feature(mod_id: ModuleId, spec: &str) -> Option<usize> {
    let mut chars = spec.chars();
    let kind = chars.next()?;
    if chars.next() != Some(':') {
        return None;
    }
    let fid = lookup_feature(kind, chars.as_str())?;
    (FEATURES[fid].module == mod_id).then_some(fid)
}

#[derive(Clone, Default)]
struct ExtraAutoloads {
    autoload: BTreeMap<String, String>,
    shadowed: BTreeSet<String>,
    enabled: BTreeMap<usize, BTreeSet<String>>,
}

impl ExtraAutoloads {
    fn is_empty(&self) -> bool {
        self.autoload.is_empty() && self.shadowed.is_empty() && self.enabled.is_empty()
    }
}

#[derive(Clone)]
pub(super) struct Modules {
    loaded: u32,
    enabled: u128,
    autoload: u128,
    shadowed: u128,
    extra: Option<Arc<ExtraAutoloads>>,
}
impl Default for Modules {
    fn default() -> Self {
        Self {
            loaded: 1u32 << (ModuleId::Main as usize),
            enabled: 0,
            autoload: DEFAULT_AUTOLOAD_MASK,
            shadowed: 0,
            extra: None,
        }
    }
}
impl Modules {
    #[inline]
    fn is_loaded(&self, id: ModuleId) -> bool {
        self.loaded & (1u32 << (id as usize)) != 0
    }
    #[inline]
    fn is_loaded_name(&self, name: &str) -> bool {
        module_id(name).is_some_and(|id| self.is_loaded(id))
    }
    #[inline]
    fn is_enabled(&self, fid: usize) -> bool {
        self.enabled & (1u128 << fid) != 0
    }
    #[inline]
    pub(crate) fn has_extra_autoloads(&self) -> bool {
        self.extra.is_some()
    }
    fn prune_extra(&mut self) {
        if self.extra.as_deref().is_some_and(ExtraAutoloads::is_empty) {
            self.extra = None;
        }
    }
    pub(super) fn loaded_names(&self) -> impl Iterator<Item = &'static str> {
        let loaded = self.loaded;
        MODULES
            .iter()
            .enumerate()
            .filter(move |&(i, _)| loaded & (1u32 << i) != 0)
            .map(|(_, m)| m.name)
    }
    fn load_id(&mut self, id: ModuleId, all: bool) {
        let spec = &MODULES[id as usize];
        if let Some(dep) = spec.dep
            && !self.is_loaded(dep)
        {
            self.load_id(dep, true);
        }
        self.loaded |= 1u32 << (id as usize);
        if all {
            self.enabled |= spec.all_mask;
        }
    }
    fn unload_id(&mut self, id: ModuleId) {
        let idx = id as usize;
        self.loaded &= !(1u32 << idx);
        self.enabled &= !MODULES[idx].all_mask;
        if let Some(extra) = self.extra.as_mut()
            && extra.enabled.contains_key(&idx)
        {
            Arc::make_mut(extra).enabled.remove(&idx);
        }
        self.prune_extra();
    }
    fn load(&mut self, name: &str, all: bool) -> bool {
        let Some(id) = module_id(name) else {
            return false;
        };
        self.load_id(id, all);
        true
    }
    #[inline]
    pub(crate) fn available_feature(&self, fid: usize) -> bool {
        let bit = 1u128 << fid;
        if self.enabled & bit != 0 {
            return true;
        }
        if (self.autoload & !self.shadowed) & bit != 0 {
            let m = FEATURES[fid].module;
            return !self.is_loaded(m) || m == ModuleId::Parameter;
        }
        if self.extra.is_some() {
            let f = FEATURES[fid];
            return self.available_extra(f.kind, f.name);
        }
        false
    }
    #[inline]
    pub fn available(&self, kind: char, name: &str) -> bool {
        if let Some(fid) = lookup_feature(kind, name) {
            return self.available_feature(fid);
        }
        if self.extra.is_some() {
            return self.available_extra(kind, name);
        }
        false
    }
    #[cold]
    fn available_extra(&self, kind: char, name: &str) -> bool {
        let Some(extra) = self.extra.as_deref() else {
            return false;
        };
        let f = format!("{kind}:{name}");
        extra.enabled.values().any(|s| s.contains(&f))
            || extra.autoload.get(&f).is_some_and(|m| {
                (!self.is_loaded_name(m) || m == "zsh/parameter") && !extra.shadowed.contains(&f)
            })
    }
    #[inline]
    pub(crate) fn resolve_feature(&mut self, fid: usize) -> bool {
        let bit = 1u128 << fid;
        if self.extra.is_none() {
            if self.enabled & bit != 0 {
                return true;
            }
            if (self.autoload & !self.shadowed) & bit != 0 {
                return self.autoload_static(fid, bit);
            }
            return false;
        }
        let f = FEATURES[fid];
        self.resolve_with_extra(f.kind, f.name, Some(fid))
    }
    #[inline]
    pub fn resolve(&mut self, kind: char, name: &str) -> bool {
        if self.extra.is_none() {
            let Some(fid) = lookup_feature(kind, name) else {
                return false;
            };
            let bit = 1u128 << fid;
            if self.enabled & bit != 0 {
                return true;
            }
            if (self.autoload & !self.shadowed) & bit != 0 {
                return self.autoload_static(fid, bit);
            }
            return false;
        }
        let fid = lookup_feature(kind, name);
        self.resolve_with_extra(kind, name, fid)
    }
    #[cold]
    fn autoload_static(&mut self, fid: usize, bit: u128) -> bool {
        let m = FEATURES[fid].module;
        if !self.is_loaded(m) {
            self.load_id(m, true);
            true
        } else if m == ModuleId::Parameter {
            // parameter.mdd registers autoload stubs at startup. Loading
            // the module without features leaves those stubs available.
            self.enabled |= bit;
            true
        } else {
            false
        }
    }
    #[cold]
    fn resolve_with_extra(&mut self, kind: char, name: &str, fid: Option<usize>) -> bool {
        let f = format!("{kind}:{name}");
        let extra_owner = self.extra.as_deref().and_then(|e| {
            (!e.shadowed.contains(&f))
                .then(|| e.autoload.get(&f).cloned())
                .flatten()
        });
        if let Some(m) = extra_owner {
            if !self.is_loaded_name(&m) {
                self.load(&m, true);
            } else if m == "zsh/parameter" {
                let param_idx = ModuleId::Parameter as usize;
                if let Some(fid) = fid
                    && FEATURES[fid].module == ModuleId::Parameter
                {
                    self.enabled |= 1u128 << fid;
                } else {
                    Arc::make_mut(self.extra.as_mut().unwrap())
                        .enabled
                        .entry(param_idx)
                        .or_default()
                        .insert(f.clone());
                    self.prune_extra();
                }
            }
        } else if let Some(fid) = fid {
            let bit = 1u128 << fid;
            if (self.autoload & !self.shadowed) & bit != 0 {
                let m = FEATURES[fid].module;
                if !self.is_loaded(m) {
                    self.load_id(m, true);
                } else if m == ModuleId::Parameter && self.enabled & bit == 0 {
                    self.enabled |= bit;
                }
            }
        }
        fid.is_some_and(|id| self.is_enabled(id))
            || self
                .extra
                .as_deref()
                .is_some_and(|e| e.enabled.values().any(|s| s.contains(&f)))
    }
    fn active_static_builtin(&self, fid: usize) -> Option<&str> {
        let f = FEATURES[fid];
        if f.kind != 'b' {
            return None;
        }
        let bit = 1u128 << fid;
        let active = self.enabled & bit != 0
            || ((self.autoload & !self.shadowed) & bit != 0 && !self.is_loaded(f.module));
        active.then_some(f.name)
    }
    pub fn builtin_names(&self) -> impl Iterator<Item = &str> {
        let modules = self;
        (0..FEATURE_COUNT)
            .filter_map(move |fid| modules.active_static_builtin(fid))
            .chain(self.extra.as_deref().into_iter().flat_map(move |extra| {
                extra
                    .enabled
                    .values()
                    .flatten()
                    .map(String::as_str)
                    .chain(extra.autoload.iter().filter_map(move |(f, m)| {
                        (!modules.is_loaded_name(m) && !extra.shadowed.contains(f))
                            .then_some(f.as_str())
                    }))
                    .filter_map(|f| f.strip_prefix("b:"))
            }))
    }
}

mod services;
pub(super) use services::format_time;
impl Shell<'_> {
    pub(super) fn zmodload(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let loaded = self.modules.is_loaded(ModuleId::Complist);
        let result = self.zmodload_features(args, fds);
        let now = self.modules.is_loaded(ModuleId::Complist);
        if loaded != now {
            self.keymaps.complist(now);
        }
        result
    }
    fn zmodload_features(&mut self, args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let words = args
            .iter()
            .map(|s| {
                std::str::from_utf8(s).map_err(|_| Fault::error("invalid module or feature name"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut rest = words.as_slice();
        let mut opts = String::new();
        let mut dest = None;
        while let Some((&word, tail)) = rest.split_first() {
            let Some(flags) = word.strip_prefix('-') else {
                break;
            };
            rest = tail;
            if flags == "-" {
                break;
            }
            for f in flags.chars() {
                if !"lLuisabcpfFeP".contains(f) {
                    return Err(Fault::error(format!("bad option: {f}")));
                }
                if f == 'P' {
                    let Some((&p, next)) = rest.split_first() else {
                        return Err(Fault::error("missing parameter name"));
                    };
                    dest = Some(p);
                    rest = next;
                }
                opts.push(f);
            }
        }
        let opt = |c| opts.contains(c);
        let mut out = platform::file(fds, 1)?;
        if opt('a') || opts.contains(['b', 'c', 'p', 'f']) {
            let kind = opts.chars().find(|c| "bcpf".contains(*c)).unwrap_or('b');
            let label = match kind {
                'b' => "builtin",
                'c' => "condition",
                'f' => "math function",
                _ => "parameter",
            };
            if rest.is_empty() {
                if let Some(extra) = self.modules.extra.as_deref() {
                    let prefix = format!("{kind}:");
                    let mut entries: Vec<(&str, &str)> = Vec::new();
                    for &fid in &SORTED_FEATURES {
                        let f = FEATURES[fid];
                        let bit = 1u128 << fid;
                        if f.kind == kind
                            && (self.modules.autoload & !self.modules.shadowed) & bit != 0
                            && !self.modules.is_loaded(f.module)
                        {
                            entries.push((f.name, MODULES[f.module as usize].name));
                        }
                    }
                    for (feature, module) in &extra.autoload {
                        if !self.modules.is_loaded_name(module)
                            && !extra.shadowed.contains(feature)
                            && let Some(name) = feature.strip_prefix(&prefix)
                        {
                            entries.push((name, module.as_str()));
                        }
                    }
                    entries.sort_by_key(|&(name, _)| name);
                    for (name, module) in entries {
                        if opt('L') {
                            writeln!(out, "zmodload -a{kind} {module} {name}")?;
                        } else {
                            writeln!(out, "{name} ({module})")?;
                        }
                    }
                } else {
                    for &fid in &SORTED_FEATURES {
                        let f = FEATURES[fid];
                        let bit = 1u128 << fid;
                        if f.kind == kind
                            && (self.modules.autoload & !self.modules.shadowed) & bit != 0
                            && !self.modules.is_loaded(f.module)
                        {
                            let module = MODULES[f.module as usize].name;
                            if opt('L') {
                                writeln!(out, "zmodload -a{kind} {module} {}", f.name)?;
                            } else {
                                writeln!(out, "{} ({module})", f.name)?;
                            }
                        }
                    }
                }
                return Ok(0);
            }
            let modules = &mut self.modules;
            if opt('u') {
                for name in rest {
                    let mut removed = false;
                    if let Some(fid) = lookup_feature(kind, name) {
                        let bit = 1u128 << fid;
                        if modules.autoload & bit != 0 {
                            modules.autoload &= !bit;
                            removed = true;
                        }
                    }
                    if !removed && let Some(extra) = modules.extra.as_mut() {
                        let feature = format!("{kind}:{name}");
                        if extra.autoload.contains_key(&feature) {
                            Arc::make_mut(extra).autoload.remove(&feature);
                            removed = true;
                        }
                    }
                    modules.prune_extra();
                    if !removed && !opt('i') {
                        return Err(Fault::error(format!("{name}: no such {label}")));
                    }
                }
            } else {
                let module = rest[0];
                let names = if rest.len() == 1 { rest } else { &rest[1..] };
                for name in names {
                    if let Some(fid) = lookup_feature(kind, name)
                        && MODULES[FEATURES[fid].module as usize].name == module
                    {
                        let bit = 1u128 << fid;
                        modules.shadowed &= !bit;
                        modules.autoload |= bit;
                        if let Some(extra) = modules.extra.as_mut() {
                            let feature = FEATURES[fid].spec;
                            if extra.autoload.contains_key(feature)
                                || extra.shadowed.contains(feature)
                            {
                                let extra = Arc::make_mut(extra);
                                extra.autoload.remove(feature);
                                extra.shadowed.remove(feature);
                            }
                        }
                    } else {
                        if let Some(fid) = lookup_feature(kind, name) {
                            let bit = 1u128 << fid;
                            modules.autoload &= !bit;
                            modules.shadowed &= !bit;
                        }
                        let extra = Arc::make_mut(modules.extra.get_or_insert_default());
                        let feature = format!("{kind}:{name}");
                        extra.shadowed.remove(&feature);
                        extra.autoload.insert(feature, module.into());
                    }
                    modules.prune_extra();
                }
            }
            return Ok(0);
        }
        if opt('F') {
            let Some((&module, wanted)) = rest.split_first() else {
                return Err(Fault::error("module name required"));
            };
            let Some(mod_id) = module_id(module) else {
                return Ok(1);
            };
            let range = MODULES[mod_id as usize].features();
            if opt('e') || opt('l') || opt('L') {
                if !self.modules.is_loaded(mod_id) {
                    return Ok(1);
                }
                if opt('e') {
                    return Ok(i32::from(!wanted.iter().all(|w| {
                        let feature = w.trim_start_matches(['+', '-']);
                        let Some(fid) = find_module_feature(mod_id, feature) else {
                            return false;
                        };
                        let on = self.modules.is_enabled(fid);
                        match w.as_bytes().first() {
                            Some(b'+') => on,
                            Some(b'-') => !on,
                            _ => true,
                        }
                    })));
                }
                let mut listed = vec![];
                for fid in range {
                    let f = FEATURES[fid].spec;
                    if !wanted.is_empty() && !wanted.contains(&f) {
                        continue;
                    }
                    let on = self.modules.is_enabled(fid);
                    if opt('l') {
                        listed.push(format!("{}{f}", if on { '+' } else { '-' }));
                    } else if on {
                        listed.push(f.into());
                    }
                }
                if let Some(p) = dest {
                    self.assign(
                        p,
                        Data::Array(listed.into_iter().map(String::into_bytes).collect()),
                        false,
                        fds,
                    )?;
                } else if opt('L') {
                    writeln!(
                        out,
                        "zmodload -F {module}{}",
                        listed.iter().map(|f| format!(" {f}")).collect::<String>()
                    )?;
                } else {
                    for f in listed {
                        writeln!(out, "{f}")?;
                    }
                }
            } else {
                self.modules.load_id(mod_id, false);
                let mut status = 0;
                for w in wanted {
                    let f = w.trim_start_matches(['+', '-']);
                    let Some(fid) = find_module_feature(mod_id, f) else {
                        status = 2;
                        continue;
                    };
                    let bit = 1u128 << fid;
                    if w.starts_with('-') {
                        self.state.modules.enabled &= !bit;
                        if mod_id == ModuleId::Parameter {
                            self.state.modules.shadowed |= bit;
                            if let Some(extra) = self.state.modules.extra.as_mut()
                                && extra.autoload.contains_key(f)
                            {
                                Arc::make_mut(extra).shadowed.insert(f.into());
                            }
                            self.state.modules.prune_extra();
                        }
                    } else {
                        self.state.modules.enabled |= bit;
                        if mod_id == ModuleId::Parameter {
                            self.state.modules.shadowed &= !bit;
                            if let Some(extra) = self.state.modules.extra.as_mut()
                                && extra.shadowed.contains(f)
                            {
                                Arc::make_mut(extra).shadowed.remove(f);
                            }
                            self.state.modules.prune_extra();
                        }
                    }
                }
                return Ok(status);
            }
            return Ok(0);
        }
        if rest.is_empty() {
            for name in self.modules.loaded_names() {
                writeln!(out, "{}{name}", if opt('L') { "zmodload " } else { "" })?;
            }
            return Ok(0);
        }
        let mut status = 0;
        for &module in rest {
            if opt('e') {
                status |= i32::from(!self.modules.is_loaded_name(module));
            } else if opt('u') {
                let id = module_id(module);
                if module == "zsh/main"
                    || id.is_some_and(|target| {
                        MODULES.iter().enumerate().any(|(i, m)| {
                            self.modules.loaded & (1u32 << i) != 0 && m.dep == Some(target)
                        })
                    })
                {
                    return Err(Fault::error(format!("module in use: {module}")));
                }
                if let Some(id) = id.filter(|&id| self.modules.is_loaded(id)) {
                    self.state.modules.unload_id(id);
                } else if !opt('i') {
                    return Err(Fault::error(format!("no such module: {module}")));
                }
                // An occupied parameter name prevents installation of its autoload stub.
                // Keep the registration so a later unload can try again.
                let state = &mut *self.state;
                if let Some(id) = id {
                    for fid in MODULES[id as usize].features() {
                        let bit = 1u128 << fid;
                        if state.modules.autoload & bit != 0 && FEATURES[fid].kind == 'p' {
                            let name = FEATURES[fid].name;
                            if state.variables.contains_key(name)
                                || state.environment.get(name).is_some()
                            {
                                state.modules.shadowed |= bit;
                            } else {
                                state.modules.shadowed &= !bit;
                            }
                        }
                    }
                }
                if let Some(extra) = state.modules.extra.as_mut() {
                    let extra = Arc::make_mut(extra);
                    for (feature, owner) in &extra.autoload {
                        if owner == module
                            && let Some(name) = feature.strip_prefix("p:")
                        {
                            if state.variables.contains_key(name)
                                || state.environment.get(name).is_some()
                            {
                                extra.shadowed.insert(feature.clone());
                            } else {
                                extra.shadowed.remove(feature);
                            }
                        }
                    }
                }
                state.modules.prune_extra();
                if module == "zsh/zutil" {
                    self.styles.clear();
                }
            } else if !self.modules.load(module, true) {
                if !opt('s') {
                    return Err(Fault::error(format!("failed to load module: {module}")));
                }
                status = 1;
            }
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_feature_table_and_bitsets_resolve_without_extra_state() {
        assert!(MODULES.windows(2).all(|w| w[0].name < w[1].name));
        assert_eq!(lookup_feature('p', "not_a_module_param"), None);
        assert_eq!(lookup_feature('b', "not_a_module_builtin"), None);

        let mut mods = Modules::default();
        assert!(!mods.has_extra_autoloads());
        assert_eq!(mods.loaded_names().collect::<Vec<_>>(), ["zsh/main"]);

        // Unknown names miss immediately without mutating state or allocating extra tables.
        assert!(!mods.resolve('p', "FUNCNEST"));
        assert!(!mods.resolve('b', "echo"));
        assert!(!mods.available('p', "FUNCNEST"));
        assert!(!mods.has_extra_autoloads());
        assert_eq!(mods.loaded_names().collect::<Vec<_>>(), ["zsh/main"]);

        // Math functions are not autoloaded by default.
        let sin_id = lookup_feature('f', "sin").unwrap();
        assert!(!mods.available_feature(sin_id));
        assert!(!mods.resolve_feature(sin_id));
        assert!(!mods.is_loaded(ModuleId::Mathfunc));

        // Autoloading a feature loads its module and dependency chain in bitsets only.
        let compdescribe = lookup_feature('b', "compdescribe").unwrap();
        assert!(mods.available_feature(compdescribe));
        assert!(mods.resolve_feature(compdescribe));
        assert!(!mods.has_extra_autoloads());
        assert_eq!(
            mods.loaded_names().collect::<Vec<_>>(),
            ["zsh/complete", "zsh/computil", "zsh/main", "zsh/zle"]
        );

        // Parameter autoloads stay individually resolvable when loaded with no features.
        mods.load_id(ModuleId::Parameter, false);
        let options_id = lookup_feature('p', "options").unwrap();
        assert!(!mods.is_enabled(options_id));
        assert!(mods.available_feature(options_id));
        assert!(mods.resolve_feature(options_id));
        assert!(mods.is_enabled(options_id));
        assert!(!mods.has_extra_autoloads());
    }

    #[test]
    fn empty_extra_autoloads_are_dropped_after_edits() {
        use std::io::{Read, Seek};

        let dir = tempfile::tempdir().unwrap();
        let mut session =
            Interactive::with_io(dir.path().into(), Descriptors::new(), false).unwrap();
        let sh = &mut session.shell;

        let run = |sh: &mut Shell<'_>, cmd: &str| -> String {
            let stdout = Arc::new(tempfile::tempfile().unwrap());
            let mut fds = Descriptors::new();
            fds.insert(1, Some(Arc::clone(&stdout)));
            fds.insert(2, Some(Arc::new(tempfile::tempfile().unwrap())));
            let status = sh.evaluate(cmd.as_bytes(), "test", &fds).unwrap();
            assert_eq!(status, 0, "{cmd}");
            let mut reader = stdout.try_clone().unwrap();
            reader.rewind().unwrap();
            let mut out = String::new();
            reader.read_to_string(&mut out).unwrap();
            out
        };

        assert!(!sh.modules.has_extra_autoloads());
        let before = run(sh, "zmodload -L");
        let before_ab = run(sh, "zmodload -abL");

        // Adding then removing an extra autoload drops `extra` back to `None`.
        run(sh, "zmodload -ab custom/mod name");
        assert!(sh.modules.has_extra_autoloads());
        run(sh, "zmodload -aub name");
        assert!(!sh.modules.has_extra_autoloads());
        assert_eq!(run(sh, "zmodload -L"), before);
        assert_eq!(run(sh, "zmodload -abL"), before_ab);

        // Re-binding a catalog feature back to its home module drops `extra`.
        run(sh, "zmodload -ab custom/mod strftime");
        assert!(sh.modules.has_extra_autoloads());
        run(sh, "zmodload -ab zsh/datetime strftime");
        assert!(!sh.modules.has_extra_autoloads());

        // Non-empty `shadowed` keeps `extra` until the shadow is cleared.
        run(sh, "zmodload -ap custom/mod options");
        assert!(sh.modules.has_extra_autoloads());
        run(sh, "zmodload -F zsh/parameter -p:options");
        run(sh, "zmodload -aup options");
        assert!(sh.modules.has_extra_autoloads());
        run(sh, "zmodload -F zsh/parameter +p:options");
        assert!(!sh.modules.has_extra_autoloads());

        // Non-empty `enabled` keeps `extra` until the module is unloaded.
        run(sh, "zmodload -ap zsh/parameter custom_param");
        assert!(sh.modules.has_extra_autoloads());
        assert!(sh.modules.resolve('p', "custom_param"));
        run(sh, "zmodload -aup custom_param");
        assert!(sh.modules.has_extra_autoloads());
        run(sh, "zmodload -u zsh/parameter");
        assert!(!sh.modules.has_extra_autoloads());
    }
}
