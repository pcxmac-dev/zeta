// Function lookup and invocation follow zsh Src/builtin.c and Src/exec.c.
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;

pub(super) struct FunctionSource {
    text: Box<str>,
    newlines: Vec<usize>,
    encoding: SourceEncoding,
}
impl ParseSource for FunctionSource {
    fn newline_offsets(&self) -> Option<&[usize]> {
        Some(&self.newlines)
    }

    fn source(&self) -> (&str, SourceEncoding) {
        (&self.text, self.encoding)
    }
}
self_cell::self_cell! {
    pub(super) struct FunctionTree {
        owner: FunctionSource,
        #[covariant]
        dependent: Script,
    }
}
impl FunctionTree {
    fn unpack(raw: &[u8], payload: &[u8]) -> Option<Arc<Self>> {
        let (size, rest) = payload.split_first_chunk::<4>()?;
        let size = u32::from_le_bytes(*size);
        // Only substituted aliases need a separate source buffer on disk.
        let (input, code) = if size == u32::MAX {
            (raw, rest)
        } else {
            rest.split_at_checked(size as usize)?
        };
        let source = zeta_parse::decode_source(input);
        Self::try_new(Self::source(&source, source.encoding()), |owner| {
            zeta_parse::binary::decode(&owner.text, code).ok_or(())
        })
        .ok()
        .map(Arc::new)
    }

    fn source(text: &str, encoding: SourceEncoding) -> FunctionSource {
        FunctionSource {
            text: text.into(),
            newlines: text.match_indices('\n').map(|(i, _)| i).collect(),
            encoding,
        }
    }

    pub(super) fn from_command(
        cmd: &Command<'_>,
        text: &str,
        encoding: SourceEncoding,
        options: zeta_parse::Options,
        docs: &[zeta_lex::heredoc::HereDoc],
    ) -> zeta_parse::Result<Arc<Self>> {
        Self::try_new(Self::source(text, encoding), |source| {
            if let Some(script) = zeta_parse::binary::detach_function(cmd, &source.text, docs) {
                return Ok(script);
            }
            let mut script = zeta_parse::parse_with(source, options)?;
            script.documents = docs.to_vec();
            Ok(script)
        })
        .map(Arc::new)
    }

    pub(super) fn compile(
        text: &str,
        encoding: SourceEncoding,
        options: zeta_parse::Options,
    ) -> zeta_parse::Result<Arc<Self>> {
        key_span!("compile", b"function");
        Self::try_new(Self::source(text, encoding), |source| {
            zeta_parse::parse_with(source, options)
        })
        .map(Arc::new)
    }
}

pub(super) struct FileSyntax {
    pub line: usize,
    pub preceding_lines: usize,
    pub message: String,
}
pub(super) struct CompiledFile {
    bytes: Vec<u8>,
    pub tree: std::result::Result<Arc<FunctionTree>, FileSyntax>,
}

impl Shell<'_> {
    pub(super) fn compile_file(
        &mut self,
        raw: Vec<u8>,
        name: &str,
        no_alias: bool,
    ) -> Result<CompiledFile> {
        let entry = cache::Entry::for_file(self, &raw, no_alias);
        let bytes = zeta_lex::normalize_script(raw);
        let cached = {
            key_span!("cache-load", name.as_bytes());
            entry.as_ref().and_then(|entry| {
                let hit = entry.load()?;
                let tree = FunctionTree::unpack(&bytes, hit.payload())?;
                hit.touch();
                Some(tree)
            })
        };
        if let Some(tree) = cached {
            return Ok(CompiledFile {
                bytes,
                tree: Ok(tree),
            });
        }
        let input = if no_alias {
            bytes.as_slice().into()
        } else {
            self.alias_input(&bytes)?
        };
        let source = zeta_parse::decode_source(&input);
        let tree = {
            let _ = name;
            key_span!("parse", name.as_bytes());
            FunctionTree::compile(&source, source.encoding(), self.parser_options())
        };
        if let (Some(entry), Ok(tree)) = (entry, &tree)
            && let Some(code) =
                zeta_parse::binary::encode(&tree.borrow_owner().text, tree.borrow_dependent())
        {
            let mut payload = vec![];
            match &input {
                std::borrow::Cow::Borrowed(_) => payload.extend(u32::MAX.to_le_bytes()),
                std::borrow::Cow::Owned(expanded) => {
                    payload.extend((expanded.len() as u32).to_le_bytes());
                    payload.extend(expanded);
                }
            }
            payload.extend(code);
            let _ = entry.store(&payload);
        }
        let tree = tree.map_err(|e| FileSyntax {
            line: 1 + source[..e.offset].bytes().filter(|&b| b == b'\n').count(),
            preceding_lines: source[..e.offset].lines().count(),
            message: e.message,
        });
        Ok(CompiledFile { bytes, tree })
    }
}

// A worker receives validated definition text in its private launch packet.
// Materialize only the functions that process actually inspects or executes.
#[derive(Clone)]
pub(super) enum FunctionCode {
    Parsed(Arc<FunctionTree>),
    Inherited(Arc<std::sync::OnceLock<zeta_parse::Result<Arc<FunctionTree>>>>),
}
impl Definition {
    pub(super) fn tree(&self) -> Result<&Arc<FunctionTree>> {
        match &self.tree {
            FunctionCode::Parsed(tree) => Ok(tree),
            FunctionCode::Inherited(slot) => slot
                .get_or_init(|| {
                    let decoded = zeta_parse::decode_source(&self.definition);
                    let tree =
                        FunctionTree::compile(&decoded, decoded.encoding(), self.parse_options)?;
                    if !tree
                        .borrow_dependent()
                        .list
                        .first()
                        .and_then(|item| item.first.commands.first())
                        .is_some_and(|cmd| matches!(cmd.form, Form::Function { .. }))
                    {
                        return Err(zeta_parse::Error::new(
                            0,
                            "invalid worker function definition",
                        ));
                    }
                    Ok(tree)
                })
                .as_ref()
                .map_err(|e| Fault::error(e.message.clone())),
        }
    }
    pub(super) fn plain_worker_definition(&self) -> bool {
        match &self.tree {
            FunctionCode::Inherited(_) => true,
            FunctionCode::Parsed(tree) => {
                tree.borrow_dependent().documents.is_empty()
                    && tree.borrow_owner().encoding == SourceEncoding::Utf8
            }
        }
    }
}
#[derive(PartialEq, Eq)]
pub(super) struct Emulation {
    pub mode: &'static str,
    pub reset: bool,
    pub overrides: BTreeMap<String, bool>,
}

#[derive(Clone)]
pub(super) struct MathFunction {
    pub handler: Vec<u8>,
    pub min: usize,
    pub max: Option<usize>,
    pub string: bool,
}

#[derive(Clone, Default)]
pub(super) struct Functions {
    entries: Arc<BTreeMap<Vec<u8>, Arc<Function>>>,
    trap_count: usize,
}

impl std::ops::Deref for Functions {
    type Target = BTreeMap<Vec<u8>, Arc<Function>>;
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl Functions {
    pub(super) fn has_traps(&self) -> bool {
        self.trap_count != 0
    }
    #[cfg(test)]
    pub(super) fn trap_count(&self) -> usize {
        self.trap_count
    }
    pub(super) fn insert(
        &mut self,
        name: Vec<u8>,
        function: impl Into<Arc<Function>>,
    ) -> Option<Arc<Function>> {
        let is_trap = name.starts_with(b"TRAP");
        let previous = Arc::make_mut(&mut self.entries).insert(name, function.into());
        if is_trap && previous.is_none() {
            self.trap_count += 1;
        }
        previous
    }
    pub(super) fn remove(&mut self, key: &[u8]) -> Option<Arc<Function>> {
        if key.starts_with(b"TRAP") && self.trap_count == 0 {
            return None;
        }
        if self.entries.contains_key(key) {
            let removed = Arc::make_mut(&mut self.entries).remove(key);
            if removed.is_some() && key.starts_with(b"TRAP") {
                self.trap_count -= 1;
            }
            removed
        } else {
            None
        }
    }
    pub(super) fn extend(&mut self, items: impl IntoIterator<Item = (Vec<u8>, Arc<Function>)>) {
        let mut iter = items.into_iter().peekable();
        if iter.peek().is_none() {
            return;
        }
        let entries = Arc::make_mut(&mut self.entries);
        for (name, function) in iter {
            let is_trap = name.starts_with(b"TRAP");
            if entries.insert(name, function).is_none() && is_trap {
                self.trap_count += 1;
            }
        }
    }
    pub(super) fn get_mut(&mut self, key: &[u8]) -> Option<&mut Function> {
        if !self.entries.contains_key(key) {
            return None;
        }
        Arc::make_mut(&mut self.entries)
            .get_mut(key)
            .map(Arc::make_mut)
    }
    #[cfg(windows)]
    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.entries, &other.entries)
    }
}

#[derive(Clone)]
pub(super) struct Function {
    pub kind: FunctionKind,
    pub sticky: Option<Arc<Emulation>>,
    pub trace: Trace,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Trace {
    pub nested: bool,
    pub local: bool,
}

impl Trace {
    pub fn set(&mut self, flags: &str, on: bool) {
        if flags.contains('t') {
            self.nested = on;
        }
        if flags.contains('T') {
            self.local = on;
        }
    }
}

#[derive(Clone)]
pub(super) enum FunctionKind {
    Defined(Definition),
    Pending {
        path: Option<PathBuf>,
        ksh: bool,
        no_alias: bool,
    },
    Body {
        location: SourceLocation,
        source: Arc<[u8]>,
        tree: Arc<FunctionTree>,
        options: zeta_parse::Options,
        ksh: bool,
        no_alias: bool,
    },
}

impl Function {
    pub(super) fn print_definition(
        &self,
        name: &[u8],
        indent: &str,
        out: &mut impl Write,
    ) -> Result<()> {
        if let FunctionKind::Defined(def) = &self.kind {
            let tree = def.tree()?;
            let script = tree.borrow_dependent();
            let command = &script.list[0].first.commands[0];
            if let Form::Function { body, .. } = &command.form
                && command.redirections.is_empty()
            {
                out.write_all(&expansion::quote_bytes(name))?;
                out.write_all(b" () {")?;
                let mut text = String::new();
                if self.trace.local || self.trace.nested {
                    text.push('\n');
                    text.push_str(indent);
                    text.push_str("# traced");
                }
                let mut documents: Vec<_> = script.documents.iter().map(Some).collect();
                list_text(body, indent, 1, &mut documents, &mut text);
                out.write_all(&word::bytes(&text, tree.borrow_owner().encoding))?;
                out.write_all(b"\n}")?;
            } else {
                out.write_all(&def.definition)?;
            }
        } else {
            out.write_all(&expansion::quote_bytes(name))?;
            out.write_all(b" () {\n")?;
            out.write_all(indent.as_bytes())?;
            out.write_all(&self.listing())?;
            out.write_all(b"\n}")?;
        }
        Ok(())
    }

    pub fn listing(&self) -> Vec<u8> {
        match &self.kind {
            FunctionKind::Defined(d) => d.definition.to_vec(),
            FunctionKind::Body { source, .. } => source.to_vec(),
            FunctionKind::Pending { .. } => b"builtin autoload -X".into(),
        }
    }
}

// zsh Src/text.c indents syntax, leaving whitespace inside words untouched.
fn list_text(
    list: &[ListItem<'_>],
    indent: &str,
    depth: usize,
    documents: &mut [Option<&zeta_lex::heredoc::HereDoc>],
    out: &mut String,
) {
    for item in list {
        out.push('\n');
        out.push_str(&indent.repeat(depth));
        pipeline_text(&item.first, indent, depth, documents, out);
        for (logic, pipe) in &item.rest {
            out.push_str(if *logic == Logic::And { " && " } else { " || " });
            pipeline_text(pipe, indent, depth, documents, out);
        }
        match item.end {
            Terminator::Async => out.push_str(" &"),
            Terminator::Disown => out.push_str(" &|"),
            Terminator::Sync => {}
        }
        for &i in &item.pending_documents {
            // An outer list can still have the same document pending when
            // nested commands end on the same physical line.
            let Some(doc) = documents[i].take() else {
                continue;
            };
            out.push('\n');
            out.push_str(&doc.text);
            if !doc.text.is_empty() && !doc.text.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&doc.delimiter);
        }
    }
}

pub(super) fn debug_command(
    item: &ListItem<'_>,
    script: &Script<'_>,
    encoding: SourceEncoding,
) -> Vec<u8> {
    let mut docs = script.documents.iter().map(Some).collect::<Vec<_>>();
    let mut source = String::new();
    list_text(std::slice::from_ref(item), "\t", 0, &mut docs, &mut source);
    if item.rest.is_empty()
        && matches!(item.first.commands.as_slice(), [cmd]
        if matches!(&cmd.form, Form::Simple(parts) if !parts.is_empty() && parts.iter().all(|p| matches!(p, Part::Assignment { .. }))))
    {
        source.push(' ');
    }
    word::bytes(source.strip_prefix('\n').unwrap_or(&source), encoding)
}

fn pipeline_text(
    pipe: &Pipeline<'_>,
    indent: &str,
    depth: usize,
    documents: &mut [Option<&zeta_lex::heredoc::HereDoc>],
    out: &mut String,
) {
    if let Some(prefix) = &pipe.prefix {
        out.push_str(match prefix {
            Prefix::Not => "!",
            Prefix::Coproc => "coproc",
        });
        if !pipe.commands.is_empty() {
            out.push(' ');
        }
    }
    for (i, cmd) in pipe.commands.iter().enumerate() {
        if i > 0 {
            out.push_str(if pipe.pipes[i - 1] == Pipe::Stdout {
                " | "
            } else {
                " |& "
            });
        }
        if !cmd.redirections.is_empty() || depth >= 32 {
            let mut start = 0;
            for redir in &cmd.redirections {
                let token = redir.fd.unwrap_or(redir.operator);
                let offset = token.as_ptr() as usize - cmd.source.as_ptr() as usize;
                out.push_str(&cmd.source[start..offset]);
                if offset > 0 && !cmd.source.as_bytes()[offset - 1].is_ascii_whitespace() {
                    out.push(' ');
                }
                start = offset;
            }
            out.push_str(&cmd.source[start..]);
            continue;
        }
        let (body, close) = match &cmd.form {
            Form::Group(body) => {
                out.push('{');
                (body, '}')
            }
            Form::Always { body, cleanup } => {
                out.push('{');
                list_text(body, indent, depth + 1, documents, out);
                out.push('\n');
                out.push_str(&indent.repeat(depth));
                out.push_str("} always {");
                (cleanup, '}')
            }
            Form::Subshell(body) => {
                out.push('(');
                (body, ')')
            }
            Form::Function {
                names,
                body,
                traced: false,
                ..
            } => {
                if names.len() > 1 {
                    out.push_str("function ");
                }
                out.push_str(&names.join(" "));
                out.push_str(match names.len() {
                    0 => "() {",
                    1 => " () {",
                    _ => " {",
                });
                (body, '}')
            }
            _ => {
                out.push_str(cmd.source);
                continue;
            }
        };
        list_text(body, indent, depth + 1, documents, out);
        out.push('\n');
        out.push_str(&indent.repeat(depth));
        out.push(close);
        if let Form::Function { arguments, .. } = &cmd.form {
            for arg in arguments {
                out.push(' ');
                out.push_str(arg);
            }
        }
    }
}

pub(super) fn function_indent(width: &[u8]) -> Result<String> {
    let width = std::str::from_utf8(width)
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .ok_or_else(|| Fault::error("invalid tab width"))?;
    Ok(" ".repeat(usize::from(width)))
}

impl Shell<'_> {
    pub(super) fn define_function(
        &mut self,
        name: Vec<u8>,
        function: impl Into<Arc<Function>>,
    ) -> Result<()> {
        if let Some(sig) = name
            .strip_prefix(b"TRAP")
            .and_then(|s| std::str::from_utf8(s).ok())
        {
            self.install_trap(sig, false)?;
            self.traps.remove(sig);
        }
        self.functions.insert(name, function);
        Ok(())
    }
    fn function_file(&mut self, name: &[u8]) -> Result<(PathBuf, std::fs::File)> {
        let native = word::native(name)?;
        let path = std::path::Path::new(native);
        if path.components().count() > 1 || path.is_absolute() {
            let path = self.cwd.join(path);
            let file = fpath::open(&path, &self.automatic_fpath)?;
            return Ok((path, file));
        }
        let dirs = self.get("fpath").unwrap_or_default().fields();
        for dir in dirs {
            let candidate = self.cwd.join(word::native(&dir)?).join(path);
            if candidate.is_file()
                && let Ok(file) = fpath::open(&candidate, &self.automatic_fpath)
            {
                return Ok((candidate, file));
            }
        }
        Err(Fault::error(format!(
            "{}: function definition file not found",
            path.display()
        )))
    }

    fn load_function(&mut self, name: &[u8]) -> Result<Arc<Function>> {
        let Some(entry) = self.functions.get(name).cloned() else {
            return Err(Fault::error(format!(
                "no such function: {}",
                String::from_utf8_lossy(name)
            )));
        };
        self.resolve_function(name, entry)
    }

    fn resolve_function(&mut self, name: &[u8], entry: Arc<Function>) -> Result<Arc<Function>> {
        let FunctionKind::Pending {
            path,
            ksh,
            no_alias,
        } = &entry.kind
        else {
            return Ok(entry);
        };
        let (ksh, no_alias) = (*ksh, *no_alias);
        let (path, file) = match path {
            Some(path) => {
                let file = fpath::open(path, &self.automatic_fpath)
                    .map_err(|e| Fault::path(&path.to_string_lossy(), e))?;
                (path.clone(), file)
            }
            None => self.function_file(name)?,
        };
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut &file, &mut raw)
            .map_err(|e| Fault::path(&path.to_string_lossy(), e))?;
        let compiled = self.compile_file(raw, &path.to_string_lossy(), no_alias)?;
        let bytes = compiled.bytes;
        let options = self.parser_options();
        let tree = compiled.tree.map_err(|e| {
            Fault::error(format!(
                "{}:{}: {}",
                path.display(),
                e.preceding_lines,
                e.message
            ))
        })?;
        // A file containing just its own definition is accepted in both styles.
        let file: Arc<str> =
            Arc::from(String::from_utf8_lossy(&word::directory_bytes(&path)).as_ref());
        let script = tree.borrow_dependent();
        let mut loaded = FunctionKind::Body {
            location: (file.clone(), 0),
            source: bytes.into(),
            tree: tree.clone(),
            options,
            no_alias,
            ksh,
        };
        if script.list.len() == 1
            && script.list[0].rest.is_empty()
            && let [cmd] = script.list[0].first.commands.as_slice()
            && let Form::Function {
                names, definition, ..
            } = &cmd.form
            && names.len() == 1
            && names[0].as_bytes() == name
        {
            loaded = FunctionKind::Defined(Definition {
                location: (
                    file,
                    1 + tree.borrow_owner().text[..definition.as_ptr() as usize
                        - tree.borrow_owner().text.as_ptr() as usize]
                        .bytes()
                        .filter(|&b| b == b'\n')
                        .count(),
                ),
                no_alias,
                parse_options: options,
                definition: word::bytes(definition, tree.borrow_owner().encoding).into(),
                tree: FunctionCode::Parsed(tree.clone()),
            });
        }
        let loaded = Arc::new(Function {
            kind: loaded,
            sticky: entry.sticky.clone(),
            trace: entry.trace,
        });
        self.functions.insert(name.into(), loaded.clone());
        Ok(loaded)
    }

    pub(super) fn call_function(
        &mut self,
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        self.call_function_as(name, name, args, fds)
    }

    pub(super) fn call_function_as(
        &mut self,
        handler: &[u8],
        name: &[u8],
        args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        key_span!("function", handler);
        let Some(entry) = self.functions.get(handler).cloned() else {
            return Err(Fault::error(format!(
                "no such function: {}",
                String::from_utf8_lossy(handler)
            )));
        };
        let mut saved_mode = None;
        if let Some(sticky) = entry.sticky.clone()
            && self.sticky.as_ref() != Some(&sticky)
        {
            saved_mode = Some((self.options, self.emulation, self.sticky.clone()));
            self.install_emulation(&sticky);
            self.sticky = Some(sticky);
        }
        let result = self.resolve_function(handler, entry).and_then(|loaded| {
            let (no_alias, location) = match &loaded.kind {
                FunctionKind::Defined(d) => (d.no_alias, d.location.clone()),
                FunctionKind::Body {
                    no_alias, location, ..
                } => (*no_alias, location.clone()),
                FunctionKind::Pending { .. } => unreachable!(),
            };
            let previous = std::mem::replace(&mut self.no_alias, no_alias);
            let result = self.with_completion_parameters(|sh| {
                sh.function_scope(Some(name), location, args, fds, loaded.trace, |sh| {
                    sh.run_function(name, &loaded, fds)
                })
            });
            self.no_alias = previous;
            result
        });
        if let Some((options, mode, sticky)) = saved_mode {
            self.options = options;
            self.emulation = mode;
            self.sticky = sticky;
        }
        result
    }
    fn run_function(&mut self, name: &[u8], function: &Function, fds: &Descriptors) -> Result<i32> {
        let label = String::from_utf8_lossy(name);
        match &function.kind {
            FunctionKind::Defined(def) => {
                self.run_tree(def.tree()?, def.parse_options, &label, fds, None)
            }
            FunctionKind::Body {
                tree, options, ksh, ..
            } => {
                let status = self.run_tree(tree, *options, &label, fds, Some(1))?;
                if *ksh {
                    let Some(loaded) = self.functions.get(name).cloned() else {
                        return Err(Fault::error(format!(
                            "{label}: function not defined by file"
                        )));
                    };
                    let FunctionKind::Defined(def) = &loaded.kind else {
                        return Err(Fault::error(format!(
                            "{label}: function not defined by file"
                        )));
                    };
                    return self.run_tree(def.tree()?, def.parse_options, &label, fds, None);
                }
                Ok(status)
            }
            FunctionKind::Pending { .. } => unreachable!(),
        }
    }

    pub(super) fn run_tree(
        &mut self,
        tree: &FunctionTree,
        options: zeta_parse::Options,
        label: &str,
        fds: &Descriptors,
        start: Option<usize>,
    ) -> Result<i32> {
        let line = self.line;
        let result = self.evaluate_script(
            tree.borrow_dependent(),
            tree.borrow_owner(),
            label,
            fds,
            start,
            options,
        );
        self.line = line;
        result
    }

    pub(super) fn function_builtin(
        &mut self,
        command: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        let mut flags = String::new();
        let mut plus = false;
        let mut indent = "\t".to_string();
        while let Some((arg, tail)) = args.split_first() {
            if !arg.starts_with(b"-") && !arg.starts_with(b"+") {
                break;
            }
            args = tail;
            if arg == b"--" {
                break;
            }
            if command == "functions"
                && let Some(mut width) = arg.strip_prefix(b"-x")
            {
                if width.is_empty() {
                    let Some((value, tail)) = args.split_first() else {
                        return Err(Fault::error("missing tab width"));
                    };
                    width = value;
                    args = tail;
                }
                indent = function_indent(width)?;
                continue;
            }
            plus |= arg.starts_with(b"+");
            flags.push_str(&String::from_utf8_lossy(&arg[1..]));
        }
        if command == "functions" && matches!(flags.as_str(), "M" | "Ms" | "sM") {
            if plus {
                let mut status = 0;
                for arg in args {
                    status |= i32::from(
                        self.math_functions
                            .remove(String::from_utf8_lossy(arg).as_ref())
                            .is_none(),
                    );
                }
                return Ok(status);
            }
            let Some((name, bounds)) = args.split_first() else {
                let mut out = platform::file(fds, 1)?;
                for (name, f) in self.math_functions.iter() {
                    writeln!(
                        out,
                        "functions -M{} {name} {} {} {}",
                        if f.string { "s" } else { "" },
                        f.min,
                        f.max.map_or(-1, |v| v as i64),
                        String::from_utf8_lossy(&expansion::quote_bytes(&f.handler))
                    )?;
                }
                return Ok(0);
            };
            let count = |v: &[u8]| {
                std::str::from_utf8(v)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| Fault::error("invalid argument count"))
            };
            let min = bounds.first().map(|v| count(v)).transpose()?.unwrap_or(0);
            let max = match bounds.get(1) {
                Some(v) if v == b"-1" => None,
                Some(v) => Some(count(v)?),
                None => (min != 0).then_some(min),
            };
            let math_name = String::from_utf8_lossy(name);
            if bounds.len() > 3 || max.is_some_and(|n| n < min) || !params::identifier(&math_name) {
                return Err(Fault::error("invalid math function declaration"));
            }
            self.math_functions.insert(
                math_name.into_owned(),
                MathFunction {
                    handler: bounds.get(2).unwrap_or(name).clone(),
                    min,
                    max,
                    string: flags.contains('s'),
                },
            );
            return Ok(0);
        }
        if command == "functions" && flags == "c" && !plus {
            let [source, destination] = args else {
                return Err(Fault::error("-c: requires two arguments"));
            };
            let function = self.load_function(source)?;
            self.define_function(destination.clone(), function)?;
            return Ok(0);
        }
        if command == "functions"
            && !args.is_empty()
            && !flags.is_empty()
            && flags.chars().all(|c| matches!(c, 't' | 'T'))
        {
            let mut missing = false;
            for name in args {
                if let Some(f) = self.functions.get_mut(name) {
                    f.trace.set(&flags, !plus);
                } else {
                    missing = true;
                }
            }
            return Ok(i32::from(missing));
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
                if registering && !matches!(f.kind, FunctionKind::Pending { .. }) {
                    continue;
                }
                let mut out = platform::file(fds, 1)?;
                if plus {
                    out.write_all(&name)?;
                } else {
                    f.print_definition(&name, &indent, &mut out)?;
                }
                out.write_all(b"\n")?;
            }
            return Ok(status);
        }
        let sticky = self.sticky.clone();
        let ksh = flags.contains('k')
            || !flags.contains('z') && self.options.contains_id(opt!("kshautoload"));
        if flags.contains('X') && !plus {
            let name = self
                .callstack
                .last()
                .map(|frame| frame.name.clone())
                .ok_or_else(|| Fault::error("autoload -X outside function"))?;
            self.functions.insert(
                name.clone(),
                Function {
                    kind: FunctionKind::Pending {
                        path: None,
                        ksh,
                        no_alias: flags.contains('U'),
                    },
                    sticky: sticky.clone(),
                    trace: Default::default(),
                },
            );
            let f = self.load_function(&name)?;
            return self.run_function(&name, &f, fds);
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
                    Some(self.function_file(arg)?.0)
                } else if flags.contains('r') {
                    self.function_file(arg).ok().map(|(path, _)| path)
                } else {
                    None
                };
                self.functions.insert(
                    name.clone(),
                    Function {
                        kind: FunctionKind::Pending {
                            path,
                            ksh,
                            no_alias: flags.contains('U'),
                        },
                        sticky: sticky.clone(),
                        trace: Default::default(),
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
        let mode = match std::str::from_utf8(name).unwrap_or("") {
            "zsh" => "zsh",
            "sh" => "sh",
            "ksh" => "ksh",
            "csh" => "csh",
            _ => return Err(Fault::error("invalid emulation")),
        };
        let mut overrides = BTreeMap::new();
        let mut rest = rest;
        while let [flag, opt, tail @ ..] = rest {
            if !matches!(flag.as_slice(), b"-o" | b"+o") {
                break;
            }
            let name = String::from_utf8_lossy(opt)
                .to_ascii_lowercase()
                .replace('_', "");
            let (key, invert) = builtins::option_key(&name);
            if !builtins::OPTION_NAMES.contains(&key) {
                return Err(Fault {
                    builtin: Some("emulate"),
                    ..Fault::error(format!("no such option: {name}"))
                });
            }
            overrides.insert(key.to_owned(), (flag == b"-o") ^ invert);
            rest = tail;
        }
        let command = match rest {
            [] => None,
            [flag, cmd] if flag == b"-c" => Some(cmd),
            _ => return Err(Fault::error("invalid emulate arguments")),
        };
        let saved = command.map(|_| (self.options, self.emulation, self.sticky.clone()));
        let spec = Arc::new(Emulation {
            mode,
            reset,
            overrides,
        });
        self.install_emulation(&spec);
        if local {
            for option in [
                opt!("localoptions"),
                opt!("localpatterns"),
                opt!("localtraps"),
            ] {
                self.options.insert_id(option);
            }
        }
        if let (Some(code), Some((options, mode, sticky))) = (command, saved) {
            self.sticky = Some(spec);
            let result = self.evaluate(code, "(eval)", fds);
            self.options = options;
            self.emulation = mode;
            self.sticky = sticky;
            return result;
        }
        Ok(0)
    }

    fn install_emulation(&mut self, spec: &Emulation) {
        let mode = spec.mode;
        // emulate -L is common in widgets. The base mask and values depend
        // only on the emulation and -R. Overrides remain per invocation.
        type Masks = (builtins::ShellOptions, builtins::ShellOptions);
        static MODES: [std::sync::OnceLock<Masks>; 8] = [const { std::sync::OnceLock::new() }; 8];
        let index = match mode {
            "zsh" => 0,
            "sh" => 1,
            "ksh" => 2,
            "csh" => 3,
            _ => unreachable!(),
        };
        let &(mask, values) = MODES[index + 4 * usize::from(spec.reset)].get_or_init(|| {
            let (mut mask, mut values) = Masks::default();
            for (i, &key) in builtins::OPTION_NAMES.iter().enumerate() {
                let reset = if spec.reset {
                    !matches!(
                        key,
                        "interactive"
                            | "login"
                            | "monitor"
                            | "privileged"
                            | "shinstdin"
                            | "singlecommand"
                            | "zle"
                    )
                } else {
                    matches!(
                        key,
                        "aliases"
                            | "aliasfuncdef"
                            | "allexport"
                            | "appendcreate"
                            | "autocd"
                            | "badpattern"
                            | "bareglobqual"
                            | "bgnice"
                            | "braceccl"
                            | "bsdecho"
                            | "cprecedences"
                            | "cdablevars"
                            | "chasedots"
                            | "chaselinks"
                            | "checkjobs"
                            | "checkrunningjobs"
                            | "clobber"
                            | "cshjunkiehistory"
                            | "cshjunkieloops"
                            | "cshjunkiequotes"
                            | "cshnullcmd"
                            | "cshnullglob"
                            | "equals"
                            | "errexit"
                            | "errreturn"
                            | "extendedglob"
                            | "evallineno"
                            | "functionargzero"
                            | "glob"
                            | "globalexport"
                            | "globassign"
                            | "globdots"
                            | "globstarshort"
                            | "globsubst"
                            | "histsubstpattern"
                            | "hup"
                            | "ignorebraces"
                            | "ignoreclosebraces"
                            | "ksharrays"
                            | "kshautoload"
                            | "kshglob"
                            | "kshoptionprint"
                            | "localoptions"
                            | "localloops"
                            | "localpatterns"
                            | "localtraps"
                            | "magicequalsubst"
                            | "multifuncdef"
                            | "multios"
                            | "nomatch"
                            | "nullglob"
                            | "numericglobsort"
                            | "octalzeroes"
                            | "pathdirs"
                            | "pathscript"
                            | "pipefail"
                            | "posixaliases"
                            | "posixargzero"
                            | "posixbuiltins"
                            | "posixcd"
                            | "posixidentifiers"
                            | "posixjobs"
                            | "posixstrings"
                            | "posixtraps"
                            | "pushdignoredups"
                            | "pushdminus"
                            | "pushdtohome"
                            | "rcexpandparam"
                            | "rcquotes"
                            | "shfileexpansion"
                            | "shglob"
                            | "shnullcmd"
                            | "shoptionletters"
                            | "shortloops"
                            | "shortrepeat"
                            | "shwordsplit"
                            | "typesetsilent"
                            | "typesettounset"
                            | "nounset"
                            | "warncreateglobal"
                            | "warnnestedvar"
                    )
                };
                if reset {
                    let enabled = match key {
                        "norcs" => !builtins::option_default("rcs", mode),
                        "nounset" => !builtins::option_default("unset", mode),
                        _ => builtins::option_default(key, mode),
                    };
                    let id = builtins::OptionId::from_index(i);
                    mask.insert_id(id);
                    if enabled {
                        values.insert_id(id);
                    }
                }
            }
            (mask, values)
        });
        self.options.apply(mask, values);
        for (name, on) in &spec.overrides {
            if *on {
                self.options.insert(name);
            } else {
                self.options.remove(name);
            }
        }
        self.emulation = mode;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_bodies_are_shared_via_arc_and_support_self_redefinition() {
        let dir = tempfile::tempdir().unwrap();
        let fds = Descriptors::new();
        let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
        let sh = &mut session.shell;

        sh.evaluate(
            b"out=''; f() { f() { out+=new:; }; out+=old:; }; g() { out+=g:; }; functions -c g h; function m1 m2 { :; }",
            "test",
            &fds,
        )
        .unwrap();

        // Multi-name definitions and `functions -c` share the same Arc<Function>.
        assert!(Arc::ptr_eq(
            &sh.functions[b"m1".as_slice()],
            &sh.functions[b"m2".as_slice()]
        ));
        assert!(Arc::ptr_eq(
            &sh.functions[b"g".as_slice()],
            &sh.functions[b"h".as_slice()]
        ));

        // Mutating trace attributes copies on write without altering the original.
        sh.evaluate(b"functions -t h", "test", &fds).unwrap();
        assert!(!Arc::ptr_eq(
            &sh.functions[b"g".as_slice()],
            &sh.functions[b"h".as_slice()]
        ));
        assert!(sh.functions[b"h".as_slice()].trace.nested);
        assert!(!sh.functions[b"g".as_slice()].trace.nested);

        // Redefining a function inside its own body finishes executing the
        // original body via its held Arc<Function> and uses the new body next.
        let original = Arc::clone(&sh.functions[b"f".as_slice()]);
        sh.evaluate(b"f; f", "test", &fds).unwrap();
        assert!(!Arc::ptr_eq(&original, &sh.functions[b"f".as_slice()]));
        assert_eq!(sh.get("out").unwrap().scalar(), b"old:new:");
    }
}
