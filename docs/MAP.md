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
| `Src/init.c`, `Src/utils.c` | `zrsh/src/main.rs` | Parse-only and execution entry points and diagnostics |
| `Test/ztst.zsh`, `Test/*.ztst` | `xtask/src`, `xtask/tests` | Extract upstream inputs, check acceptance and compare native diagnostics |

## Foreground execution and the job-control boundary

Each pipeline stage receives a descriptor table. Duplicates share a kernel file offset or pipe endpoint. Redirections update the table from left to right. A named function saves its redirections until invocation. External children inherit the effective table at spawn. Earlier stages run concurrently with their own shell state, and the final stage can update the calling shell. The executor waits for all stages and stores their statuses in source order. A leading `!` changes the final shell status.

The native process boundary returns an owned `Child` from `spawn`. Today its only operation is a consuming foreground `wait`. For job control, a shell-owned job table should retain these handles and stage positions across list items. The backend will report running, stopped, continued and exited events and accept signals for a whole job. On Unix it will establish the pipeline process group during spawn, transfer the controlling terminal to it for a foreground wait, and restore the shell's group and terminal modes on stop or exit. On Windows the backend will manage native process groups, console control events and process handles. Shell-level `jobs`, `fg` and `bg` will operate on job IDs and reduce events to the same ordered stage statuses.

## Proposed sequence after the front end

1. T61 implements foreground execution on Linux and native Windows. Background jobs, signal delivery and terminal ownership remain open.
2. Port builtins from `Src/builtin.c` and parameters from `Src/params.c`. Implement substitution and arithmetic from `Src/{subst,math}.c` against the source words stored in the AST.
3. Port pattern matching and filename generation from `Src/{pattern,glob}.c`. Connect redirection and argument expansion to the executor.
4. Translate history from `Src/hist.c`, then the line editor and widgets from `Src/Zle/`.
5. Map zsh's module loader (`Src/module.c`, `zmodload`) to loading Liminal plugins. Every API module is supplied by a plugin. Expose the loaded modules as folders in one `/sys`-like file tree shared by zrsh and Xiu. Reading a value file returns its value, writing it changes the value, and invoking an action entry runs its command. Generate each plugin's API tabs and its subtree from the same declaration. Connect shell parameter lookup, path resolution and pipeline I/O to the tree. Implement the widgets, styles and completion behaviour that compsys requires, auditing each source file's licence before following it.
