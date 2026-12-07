# zrsh

Liminal's zsh, in Rust, for Windows and Linux (O15, D15, D26). It is Xiu's shell plug-in.

- **Core example:** zsh's own sources and docs (`source\zsh-forks\zsh`). zrsh translates zsh's
  behaviour, structure by structure, into idiomatic Rust.
- **Oracle:** native zsh, through its test suite (`Test/*.ztst`) and differential runs.
- **Reference only:** zshrs and the other shells. Nothing is copied from them.
- **Licences:** see LICENSE.md.

## Running scripts

Build with `cargo build`. Run `zrsh -c 'false || echo $?'` to print `1`, or pass a script filename. With `-c`, the first argument after the source becomes `$0` and the rest become positional parameters.

Foreground execution supports external programs, pipelines, logical lists, groups, subshells, conditionals, loops, functions and file descriptor redirections. Scripts can declare typed parameters, export values to child processes, use arrays and associative arrays, evaluate integer and floating-point arithmetic, and expand parameters, command substitutions, braces and tildes. Unquoted scalar expansions retain embedded spaces by default. `setopt SH_WORD_SPLIT` enables splitting. Filename generation runs after word substitution and brace expansion. Use `setopt NO_GLOB` to keep filename patterns literal.

The core builtins include `typeset`, `local`, `export`, `readonly`, `unset`, `echo`, `print`, `printf`, `read`, `set`, `setopt`, `unsetopt`, `shift`, `test`, `[`, `let`, `eval`, `source`, `.`, `type`, `whence`, `which`, `pwd`, `cd`, `return` and `exit`. On Windows, zrsh starts native executables through CreateProcessW and batch files through the system cmd.exe.

Run `cargo run -p xtask -- exec-corpus` to check the selected complete upstream tests. The harness reads expected exit status, stdout, stderr and input bytes from the fork and gives each test a fresh directory. Small native executables provide the external fixtures on Windows. See the [selected test titles](xtask/tests/exec-scope.txt) and [T63 globbing coverage](docs/T63.md).

Run `cargo run -p xtask -- oracle --exec` in Linux or WSL to compare the same cases with `zsh -f -c`. Add `--cases FILE` to compare your own scripts separated by a line of five equals signs. Execution mode compares stdout, stderr and exit status for every case. Both harnesses accept `ZRSH_ZSH_TEST_DIR` for the fork's Test directory, and the oracle accepts `ZRSH_ORACLE_ZSH` for its executable.

Run `cargo run -p xtask -- oracle --exec --suites all` on Linux to run every upstream suite under its own driver with both native zsh and zrsh. On Windows use `cargo run -p xtask -- exec-corpus --suites all` for the zrsh run. Replace `all` with comma-separated file stems such as `A01grammar,A06assign` to rerun specific suites. See the [Windows suite results](docs/T72.md).

## Parse-only front end

Run `zrsh -n FILE` or `zrsh -n -c STRING` to check syntax. Pass `--dump-ast` with either input to print the tree. With no input argument, both modes read standard input.

`cargo test` includes an in-process syntax check over the fork's indented prep, test and clean chunks. Set `ZRSH_ZSH_TEST_DIR` to its `Test` directory outside the dispatch layout. Runtime failures still count as parseable inputs. The exceptions and reasons are in `xtask/tests/expectations.tsv`. Run `cargo test -p xtask --test corpus -- --nocapture` for counts.

Run `cargo run -p xtask -- oracle` to compare exit status and diagnostics per chunk. The harness reads the same bytes through standard input in both shells and disables native startup files with `-f`. On Windows it uses Ubuntu in WSL. After probing native zsh, the harness builds the current candidate in the workspace target directory. Exit statuses are 0 for agreement, 1 for differences and 2 for an unavailable oracle or other harness error.

Run `cargo run -p xtask -- oracle --cases xtask/tests/cases/cases.txt` to compare exit status for each reviewer input. Repeat for `cases2.txt` and `cases3.txt`. Each file uses a line of five equals signs between scripts. Differences identify the file and first line of the script. Set `ZRSH_ORACLE_ZSH` to select the native executable (a path inside WSL on Windows).

See [the source map](docs/MAP.md) for the upstream correspondences and proposed runtime work.

The parser accepts up to 1,024 nested recursive shell constructs across compound commands, substitutions and conditional groups or negations. A quoted command substitution consumes one level. Flat lists and pipelines do not consume nesting levels. Deeper input returns `nesting too deep`. Deep parses and AST dumps use a larger stack on demand.
