# zrsh

Liminal's zsh, in Rust, for Windows and Linux (O15, D15, D26). It is Xiu's shell plug-in.

- **Core example:** zsh's own sources and docs (`source\zsh-forks\zsh`). zrsh translates zsh's
  behaviour, structure by structure, into idiomatic Rust.
- **Oracle:** native zsh, through its test suite (`Test/*.ztst`) and differential runs.
- **Reference only:** zshrs and the other shells. Nothing is copied from them.
- **Licences:** see LICENSE.md.

## Parse-only front end

Build with stable Rust using `cargo build`. Run `zrsh -n FILE` or `zrsh -n -c STRING` to check syntax. Pass `--dump-ast` with either input to print the tree. With no input argument, both modes read standard input.

`cargo test` includes an in-process syntax check over the fork's indented prep, test and clean chunks. Set `ZRSH_ZSH_TEST_DIR` to its `Test` directory outside the dispatch layout. Runtime failures still count as parseable inputs. The exceptions and reasons are in `xtask/tests/expectations.tsv`. Run `cargo test -p xtask --test corpus -- --nocapture` for counts.

Run `cargo run -p xtask -- oracle` to compare exit status and diagnostics per chunk. The harness reads the same bytes through standard input in both shells and disables native startup files with `-f`. On Windows it uses Ubuntu in WSL. After probing native zsh, the harness builds the current candidate in the workspace target directory. Exit statuses are 0 for agreement, 1 for differences and 2 for an unavailable oracle or other harness error.

Run `cargo run -p xtask -- oracle --cases xtask/tests/cases/cases.txt` to compare exit status for each reviewer input. Repeat for `cases2.txt` and `cases3.txt`. Each file uses a line of five equals signs between scripts. Differences identify the file and first line of the script. Set `ZRSH_ORACLE_ZSH` to select the native executable (a path inside WSL on Windows).

See [the source map](docs/MAP.md) for the upstream correspondences and proposed runtime work.

The parser accepts up to 1,024 nested recursive shell constructs across compound commands, substitutions and conditional groups or negations. A quoted command substitution consumes one level. Flat lists and pipelines do not consume nesting levels. Deeper input returns `nesting too deep`. Deep parses and AST dumps use a larger stack on demand.
