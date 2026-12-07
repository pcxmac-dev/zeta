// Function lookup and invocation follow zsh Src/builtin.c and Src/exec.c.
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;

#[derive(Clone)]
pub(super) enum Function {
    Defined(Definition),
    Pending {
        path: Option<PathBuf>,
        ksh: bool,
        no_alias: bool,
    },
    Body {
        source: Arc<[u8]>,
        ksh: bool,
        no_alias: bool,
    },
}

impl Function {
    pub fn listing(&self) -> Vec<u8> {
        match self {
            Self::Defined(d) => d.definition.to_vec(),
            Self::Body { source, .. } => source.to_vec(),
            Self::Pending { .. } => b"builtin autoload -X".into(),
        }
    }
}

impl Shell<'_> {
    fn function_file(&mut self, name: &[u8]) -> Result<PathBuf> {
        let native = word::native(name)?;
        let path = std::path::Path::new(native);
        if path.components().count() > 1 || path.is_absolute() {
            return Ok(self.cwd.join(path));
        }
        let dirs = self.get("fpath").unwrap_or_default().fields();
        for dir in dirs {
            let candidate = self.cwd.join(word::native(&dir)?).join(path);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(Fault::error(format!(
            "{}: function definition file not found",
            path.display()
        )))
    }

    fn load_function(&mut self, name: &[u8]) -> Result<Function> {
        let Some(entry) = self.functions.get(name).cloned() else {
            return Err(Fault::error(format!(
                "no such function: {}",
                String::from_utf8_lossy(name)
            )));
        };
        let Function::Pending {
            path,
            ksh,
            no_alias,
        } = entry
        else {
            return Ok(entry);
        };
        let path = match path {
            Some(path) => path,
            None => self.function_file(name)?,
        };
        let bytes =
            zeta_lex::read_script(&path).map_err(|e| Fault::path(&path.to_string_lossy(), e))?;
        let source = zeta_parse::decode_source(&bytes);
        let script = zeta_parse::parse(&source).map_err(|e| {
            Fault::error(format!(
                "{}:{}: {}",
                path.display(),
                source[..e.offset].lines().count(),
                e.message
            ))
        })?;
        // A file containing just its own definition is accepted in both styles.
        let mut loaded = Function::Body {
            source: bytes.as_slice().into(),
            no_alias,
            ksh,
        };
        if script.list.len() == 1
            && script.list[0].rest.is_empty()
            && let [cmd] = script.list[0].first.commands.as_slice()
            && let Form::Function {
                names,
                definition,
                documents,
                ..
            } = &cmd.form
            && names.len() == 1
            && names[0].as_bytes() == name
        {
            loaded = Function::Defined(Definition {
                no_alias,
                definition: word::bytes(definition, source.encoding()).into(),
                documents: script.documents[documents.clone()].to_vec(),
            });
        }
        self.functions.insert(name.into(), loaded.clone());
        Ok(loaded)
    }

    pub(super) fn call_function(
        &mut self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let loaded = self.load_function(name)?;
        let no_alias = match &loaded {
            Function::Defined(d) => d.no_alias,
            Function::Body { no_alias, .. } => *no_alias,
            _ => false,
        };
        let previous = std::mem::replace(&mut self.no_alias, no_alias);
        let result = self.with_completion_parameters(|sh| {
            sh.function_scope(Some(name), args, fds, |sh| {
                sh.run_function(name, loaded, fds)
            })
        });
        self.no_alias = previous;
        result
    }
    fn run_function(&mut self, name: &[u8], function: Function, fds: &Descriptors) -> Result<i32> {
        let label = String::from_utf8_lossy(name);
        match function {
            Function::Defined(def) => self.evaluate(&def.definition, &label, fds, Some(&def)),
            Function::Body { source, ksh, .. } => {
                let status = self.evaluate(&source, &label, fds, None)?;
                if ksh {
                    let Some(Function::Defined(def)) = self.functions.get(name).cloned() else {
                        return Err(Fault::error(format!(
                            "{label}: function not defined by file"
                        )));
                    };
                    return self.evaluate(&def.definition, &label, fds, Some(&def));
                }
                Ok(status)
            }
            Function::Pending { .. } => unreachable!(),
        }
    }

    pub(super) fn function_builtin(
        &mut self,
        command: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let mut flags = String::new();
        let mut plus = false;
        while let Some((arg, tail)) = args.split_first() {
            if !arg.starts_with(b"-") && !arg.starts_with(b"+") {
                break;
            }
            args = tail;
            if arg == b"--" {
                break;
            }
            plus |= arg.starts_with(b"+");
            flags.push_str(&String::from_utf8_lossy(&arg[1..]));
        }
        if flags.chars().any(|c| !"UzkXwrRu".contains(c)) {
            return Err(Fault::error("invalid function option"));
        }
        let registering = command == "autoload" || flags.contains('u');
        if !registering || args.is_empty() && !flags.contains('X') {
            let mut names: Vec<_> = if args.is_empty() {
                self.functions.keys().cloned().collect()
            } else {
                args.to_vec()
            };
            names.sort();
            let mut status = 0;
            for name in names {
                let Some(f) = self.functions.get(&name) else {
                    status = 1;
                    continue;
                };
                if registering && !matches!(f, Function::Pending { .. }) {
                    continue;
                }
                let mut out = platform::file(fds, 1)?;
                if plus {
                    out.write_all(&name)?;
                } else {
                    match f {
                        Function::Defined(d) => out.write_all(&d.definition)?,
                        _ => {
                            out.write_all(&name)?;
                            out.write_all(b" () {\n\t")?;
                            out.write_all(&f.listing())?;
                            out.write_all(b"\n}")?;
                        }
                    }
                }
                out.write_all(b"\n")?;
            }
            return Ok(status);
        }
        let ksh =
            flags.contains('k') || !flags.contains('z') && self.options.contains("kshautoload");
        if flags.contains('X') && !plus {
            let name = self
                .callstack
                .last()
                .cloned()
                .ok_or_else(|| Fault::error("autoload -X outside function"))?;
            self.functions.insert(
                name.clone(),
                Function::Pending {
                    path: None,
                    ksh,
                    no_alias: flags.contains('U'),
                },
            );
            let f = self.load_function(&name)?;
            return self.run_function(&name, f, fds);
        }
        if flags.contains('w') {
            return Err(Fault::error(
                "autoload -w requires a compiled function digest",
            ));
        }
        for arg in args {
            let file = std::path::Path::new(word::native(arg)?);
            let name = file
                .file_name()
                .ok_or_else(|| Fault::error("function name required"))?
                .as_encoded_bytes()
                .to_vec();
            if !self.functions.contains_key(&name) {
                let path = if file.components().count() > 1 {
                    Some(self.cwd.join(file))
                } else if flags.contains('R') {
                    Some(self.function_file(arg)?)
                } else if flags.contains('r') {
                    self.function_file(arg).ok()
                } else {
                    None
                };
                self.functions.insert(
                    name.clone(),
                    Function::Pending {
                        path,
                        ksh,
                        no_alias: flags.contains('U'),
                    },
                );
            }
            if flags.contains('X') && plus {
                self.load_function(&name)?;
            }
        }
        Ok(0)
    }

    pub(super) fn emulate(&mut self, mut args: &[Vec<u8>], fds: &Descriptors) -> Result<i32> {
        let mut local = false;
        let mut reset = false;
        while let Some((a, tail)) = args.split_first() {
            if !a.starts_with(b"-") {
                break;
            }
            for &flag in &a[1..] {
                match flag {
                    b'L' => local = true,
                    b'R' => reset = true,
                    _ => return Err(Fault::error("invalid emulate option")),
                }
            }
            args = tail;
        }
        let Some((name, rest)) = args.split_first() else {
            writeln!(platform::file(fds, 1)?, "{}", self.emulation)?;
            return Ok(0);
        };
        let mode = std::str::from_utf8(name).unwrap_or("");
        if !matches!(mode, "zsh" | "sh" | "ksh" | "csh") || !rest.is_empty() {
            return Err(Fault::error("invalid emulation"));
        }
        if reset {
            self.options
                .retain(|v| matches!(v.as_str(), "interactive" | "norcs" | "zle"));
            self.options.extend(
                [
                    "aliases",
                    "appendhistory",
                    "banghist",
                    "clobber",
                    "alwayslastprompt",
                    "automenu",
                    "autolist",
                ]
                .into_iter()
                .map(str::to_owned),
            );
        }
        for opt in [
            "functionargzero",
            "multios",
            "glob",
            "nomatch",
            "bareglobqual",
            "shwordsplit",
            "ksharrays",
            "kshautoload",
            "ignorebraces",
            "bsdecho",
            "extendedglob",
        ] {
            let enable = match opt {
                "glob" => true,
                "functionargzero" | "multios" | "bareglobqual" => mode == "zsh",
                "nomatch" => matches!(mode, "zsh" | "csh"),
                "shwordsplit" | "ksharrays" | "ignorebraces" => matches!(mode, "sh" | "ksh"),
                "kshautoload" => mode == "ksh",
                "bsdecho" => mode == "sh",
                _ => false,
            };
            if enable {
                self.options.insert(opt.into());
            } else {
                self.options.remove(opt);
            }
        }
        if local {
            self.options.insert("localoptions".into());
        }
        self.emulation = mode.into();
        Ok(0)
    }
}
