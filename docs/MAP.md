# zrsh source map

| zsh source | zrsh location | Responsibility |
| --- | --- | --- |
| `Src/zsh.h`, `Src/lex.c` | `zrsh-lex/src/{lib,word}.rs` | Token kinds and spans, option defaults, quoting, arithmetic, substitutions and redirections |
| `Src/exec.c` (`gethere`) | `zrsh-lex/src/heredoc.rs` | Delimiter quote removal and deferred body collection |
| `Src/parse.c` | `zrsh-parse/src/{lib,ast}.rs` | Lists, pipelines, simple commands, function definitions, groups and the typed tree |
| `Src/parse.c` (`par_for`, `par_if`, `par_case`, `par_cond` and related functions) | `zrsh-parse/src/{compound,condition}.rs` | Compound commands and conditional precedence |
| `Src/exec.c`, `Src/jobs.c` | `zrsh-exec/src/{lib,redirect}.rs` | Foreground stages, per-stage status, shell state, ordered descriptors and multios |
| `Src/exec.c` (process creation and wait) | `zrsh-exec/src/platform/` | Linux posix_spawn, file actions and waitpid. Windows CreateProcessW, CRT startup descriptors, handle lists and process handles |
| `Src/loop.c`, `Src/builtin.c`, `Src/utils.c` | `zrsh-exec/src/{lib,output}.rs` | Compound command evaluation, function calls, builtin output and flow control |
| `Src/params.c` | `zrsh-exec/src/params.rs` | Parameter types and attributes, dynamic scopes, exported values, subscripts and special parameters |
| `Src/subst.c` | `zrsh-exec/src/expansion.rs` | Parameter and command substitution, quote removal, fields, braces, tildes and parameter patterns |
| `Src/pattern.c` | `zrsh-exec/src/pattern.rs` | Compile shell patterns, match characters and record parenthesized captures |
| `Src/glob.c` | `zrsh-exec/src/glob.rs` | Traverse directories, qualify and order filename matches, apply filename modifiers |
| `Src/math.c` | `zrsh-exec/src/arithmetic.rs` | Numeric types, expression parsing, arithmetic evaluation and assignments |
| `Src/builtin.c` | `zrsh-exec/src/{builtins,output}.rs` | Parameter declarations, options, stream I/O, directory and command lookup builtins |
| `Src/hist.c`, history in `Src/lex.c` and `Src/builtin.c` | `zrsh-exec/src/{history,session,fc}`, `zrsh-parse/src/lib.rs` | Numbered events, file I/O, history expansion, interactive input and history builtins |
| `Src/Zle/`, `Src/prompt.c` | `zrsh-exec/src/zle/` | Terminal input, keymaps, shell and built-in widgets, prompts and line refresh |
| `Src/init.c`, `Src/utils.c` | `zrsh/src/main.rs` | Parse-only and execution entry points and diagnostics |
| `Test/ztst.zsh`, `Test/*.ztst` | `xtask/src`, `xtask/tests` | Extract upstream inputs, check acceptance and compare native diagnostics |

## Foreground execution and the job-control boundary

Each pipeline stage receives a descriptor table. Duplicates share a kernel file offset or pipe endpoint. Redirections update the table from left to right. A named function saves its redirections until invocation. External children inherit the effective table at spawn. Earlier stages run concurrently with their own shell state, and the final stage can update the calling shell. The executor waits for all stages and stores their statuses in source order. A leading `!` changes the final shell status.

The native process boundary returns an owned `Child` from `spawn`. Today its only operation is a consuming foreground `wait`. For job control, a shell-owned job table should retain these handles and stage positions across list items. The backend will report running, stopped, continued and exited events and accept signals for a whole job. On Unix it will establish the pipeline process group during spawn, transfer the controlling terminal to it for a foreground wait, and restore the shell's group and terminal modes on stop or exit. On Windows the backend will manage native process groups, console control events and process handles. Shell-level `jobs`, `fg` and `bg` will operate on job IDs and reduce events to the same ordered stage statuses.

## Proposed sequence after the front end

1. T61 implements foreground execution on Linux and native Windows. Background jobs, signal delivery and terminal ownership remain open.
2. T62 implements core builtins, parameters, substitution and arithmetic against the source words stored in the AST. [Execution coverage and known differences](T62.md).
3. T63 connects pattern matching and filename generation to commands, parameters, conditions and redirections. [Globbing coverage and checks](T63.md).
4. T64 provides event history. T65 connects the line editor, widgets and terminal backends to the interactive shell. [History API](T64.md) and [ZLE coverage and remaining work](T65.md).
5. Translate zsh's module loader (`Src/module.c`, `zmodload`) as zsh has it: zsh's modules (zsh/zle, zsh/complist, zsh/parameter and the rest) and zsh plugins (the zsh-users plugins and the like) stay zsh's, loaded and run unchanged. Implement the widgets, styles and completion behaviour that compsys requires, auditing each source file's licence before following it. [T66 implementation, plugin checks and remaining work](T66.md).
6. The Xiu - zsh plugin carries zrsh into Xiu: it starts zrsh as the terminal's initial shell, manages `.zshrc` and the other startup files and the zsh plugins they load, and prepares the environment (PATH, HOME/ZDOTDIR, locale, TERM, Windows and Linux differences). Liminal's own API modules are Liminal plugins, reached through one `/sys`-like file tree shared by zrsh and Xiu (read a value file for its value, write it to change it, invoke an action entry to run its command), with each plugin's API tabs and its subtree generated from one declaration. zrsh talks to Xiu and other processes over Liminal Net; on Windows, subshells, signals and job control that need Unix process semantics use Liminal Net between zrsh processes.
