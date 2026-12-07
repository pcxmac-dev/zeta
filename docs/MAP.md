# zrsh source map

| zsh source | zrsh location | Responsibility |
| --- | --- | --- |
| `Src/zsh.h`, `Src/lex.c` | `zrsh-lex/src/{lib,word}.rs` | Token kinds and spans, option defaults, quoting, arithmetic, substitutions and redirections |
| `Src/exec.c` (`gethere`) | `zrsh-lex/src/heredoc.rs` | Delimiter quote removal and deferred body collection |
| `Src/parse.c` | `zrsh-parse/src/{lib,ast}.rs` | Lists, pipelines, simple commands, function definitions, groups and the typed tree |
| `Src/parse.c` (`par_for`, `par_if`, `par_case`, `par_cond` and related functions) | `zrsh-parse/src/{compound,condition}.rs` | Compound commands and conditional precedence |
| `Src/init.c`, `Src/utils.c` | `zrsh/src/main.rs` | Parse-only invocation and diagnostics |
| `Test/ztst.zsh`, `Test/*.ztst` | `xtask/src`, `xtask/tests` | Extract upstream inputs, check acceptance and compare native diagnostics |

## Proposed sequence after the front end

1. Translate pipeline execution and job state from `Src/{exec,jobs}.c`. Define process, pipe, terminal and signal interfaces alongside the first foreground pipeline. Implement the Linux and native Windows backends together under D17, then add background jobs.
2. Port builtins from `Src/builtin.c` and parameters from `Src/params.c`. Implement substitution and arithmetic from `Src/{subst,math}.c` against the source words stored in the AST.
3. Port pattern matching and filename generation from `Src/{pattern,glob}.c`. Connect redirection and argument expansion to the executor.
4. Translate history from `Src/hist.c`, then the line editor and widgets from `Src/Zle/`.
5. Map zsh's module loader (`Src/module.c`, `zmodload`) to loading Liminal plugins. Every API module is supplied by a plugin. Expose the loaded modules as folders in one `/sys`-like file tree shared by zrsh and Xiu. Reading a value file returns its value, writing it changes the value, and invoking an action entry runs its command. Generate each plugin's API tabs and its subtree from the same declaration. Connect shell parameter lookup, path resolution and pipeline I/O to the tree. Implement the widgets, styles and completion behaviour that compsys requires, auditing each source file's licence before following it.
