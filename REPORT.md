BASE=dd3c27890439cab060426967d4648d4315584542
# T128 · Keep exec descriptors across loop passes

The original `repeat 3` probe now prints `10 11 12`. On Windows, all 12
regression checks failed against BASE and passed with the fix. The full
workspace passed 555 tests with one ignored. The same two parity suites
failed before and after the change.

## Reading

I read `planning/AGENTS.md` first, then the T128 brief, the T127 report,
`docs/T72.md`, `docs/T73.md` and the Windows CI fixture setup. I checked
the list and compound evaluators, function calls, arithmetic functions,
redirection and relay handling, Unix pipe reservation and the test fixtures.
The initial checkout was clean on `codex/T128-loop-descriptors` and matched
`origin/main` at BASE.

## Cause

Each invocation of `list_items` cloned its input and recorded the current
descriptor revision. A pipeline could open or close a persistent descriptor
and later items in that list would see the update. The next iteration cloned
the loop's original input again. Its new revision already included the change,
so it skipped the update. This also affected transfers between a condition
and a body, successive case arms and `always` cleanup.

A separate snapshot supplies descriptors to user-defined math functions.
An arithmetic loop step could reuse a descriptor opened in the body, and
a body could miss a descriptor opened while evaluating the header.

## Changes by file

- `zeta-exec/src/lib.rs` runs the lists of a compound command in place on
  that command's own descriptor table. Each pipeline still gets its own
  redirections. The existing revision filter propagates only new persistent
  changes, so an older binding cannot replace a temporary redirect. Functions
  keep the existing call boundary. Loop headers refresh the math function
  snapshot and apply any new persistent changes before evaluation continues.
  Descriptor allocation and pipe reservation are unchanged.
- `zeta-exec/src/tests.rs` adds eleven in-process cases. The test harness
  starts with descriptors 0 through 2, independent of host descriptor numbers.
- `zeta/tests/execution.rs` reserves a named descriptor before creating the
  substitution pipe and frees it while the pipe is live. This guarantees a
  free slot below the pipe. Allocation is bounded by the pipe number and
  stops early on stalled progress. It must advance strictly past the pipe
  and preserve the payload. Unix still passes the live `/dev/fd` path to
  `cat`. Windows supports `< <(...)`, so it reads the redirected pipe by
  number with `read`.
- `REPORT.md` records the T128 handoff. The T127 report remains at BASE.

No dependencies, worker packet handling, PATH normalization, default-owner
logic, CI steps or unrelated tests changed.

## Undo table

I unpacked `git archive` of BASE under `target/T128-scratch/undo`, copied
only the two updated test files into it and ran the focused commands below
in both trees. Both undo commands exited 101. The fixed commands exited 0.

| Regression | BASE with updated tests | Fixed |
| --- | --- | --- |
| `repeat_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `while_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `until_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `word_for_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `arithmetic_for_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `select_keeps_exec_descriptors` | 10 10 10 | 10 11 12 |
| `later_pass_reads_and_closes_an_exec_descriptor` | Read and close of 10 failed | Read payload, closed 10, reused 10 |
| `loop_condition_and_body_share_exec_descriptors` | Two writes to 10 failed | Wrote through 10 and 12 |
| `loop_math_functions_share_exec_descriptors_with_the_body` | Step reused 10, header descriptors missing | Body and step used 10 through 13, later headers supplied 14 through 16 |
| `function_exec_descriptors_outlive_temporary_loop_redirections` | Saved file contained 10 twice | Saved file contained 10, 11 and the post-loop write, outer output restored |
| `compound_lists_share_exec_descriptors` | Bad descriptors 10, 11 and 12 | Branch, fallthrough and cleanup all wrote successfully |
| `named_descriptors_skip_live_substitution_pipes` | Exited 1 with “named descriptor 10 failed to advance past pipe 11” | Exited 0 with `collide` |

## Checks

Windows x86_64, Rust 1.99.1, four test threads, offline Cargo and the zsh
reference fixture at `a37653f18db2`. I redirected HOME, USERPROFILE, ZDOTDIR,
APPDATA, LOCALAPPDATA, XDG directories and temporary directories to scratch.
I cleared HISTFILE, SAVEHIST, ZETA_TRACE_KEYS, ZETA_NO_CACHE and FPATH.
ZETA_ZSH_TEST_DIR selected the reference Test tree. ZETA_FPATH used the six
directories in the WSL block below with Windows separators. No real shell
profile or shell cache was used.

| Check | Windows result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop` | Passed |
| `cargo test -p zeta-exec --lib --locked --offline -- exec_descriptor` | 11 passed |
| `cargo test -p zeta --test execution --locked --offline -- named_descriptors_skip_live_substitution_pipes` | 1 passed |
| `cargo test --workspace --locked --offline` | BASE 543 passed, fixed 555 passed. Both had 0 failures and 1 ignored sibling plugin comparison. |
| T72/T73 passing-suite union, final command below | BASE and fixed each passed 15 of 17, skipped 0, exited 1. `Y02compmatch` and `Y05describe` failed in both, as in T127. |

Manual scratch CLI checks also returned `41 42 43` with 31 named descriptors
already open. After reassignment, writes via the saved earlier number reached
the first file and the new number wrote to the second. Nested loops with
`continue` allocated 10 through 13. A subshell and its parent could each
allocate 14 independently.

## WSL commands for Claude

Linux execution is pending. In Bash, start in a Linux checkout containing
the patch series. Set `ZETA_ZSH_TEST_DIR` to the absolute Test directory
of the reference fork and use the offline Linux toolchain. The second pipe
run passes extra open descriptors to the test process. The final command
is the same 17-suite comparison used on Windows.

```bash
(
  set -eu
  : "${ZETA_ZSH_TEST_DIR:?set the reference Test directory}"
  export ZETA_ZSH_TEST_DIR="${ZETA_ZSH_TEST_DIR%/}"
  ref="${ZETA_ZSH_TEST_DIR%/Test}"
  export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
  export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  export PATH="$CARGO_HOME/bin:$PATH"
  scratch="$(mktemp -d)"
  export HOME="$scratch" USERPROFILE="$scratch" ZDOTDIR="$scratch"
  export APPDATA="$scratch" LOCALAPPDATA="$scratch" XDG_CACHE_HOME="$scratch"
  export XDG_CONFIG_HOME="$scratch" XDG_DATA_HOME="$scratch" XDG_STATE_HOME="$scratch"
  export TMPDIR="$scratch" TEMP="$scratch" TMP="$scratch"
  export CARGO_TARGET_DIR="$PWD/target" CARGO_NET_OFFLINE=true RUST_TEST_THREADS=4
  unset HISTFILE SAVEHIST ZETA_TRACE_KEYS ZETA_NO_CACHE FPATH fpath
  export ZETA_FPATH="$ref/Functions/Misc:$ref/Functions/VCS_Info:$ref/Functions/VCS_Info/Backends:$ref/Completion:$ref/Completion/Base/Core:$ref/Completion/Base/Utility"
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop
  cargo test -p zeta-exec --lib --locked --offline -- exec_descriptor
  cargo test -p zeta --test execution --locked --offline -- named_descriptors_skip_live_substitution_pipes
  target/debug/zeta -f -c 'repeat 3 { exec {x}>/dev/null; print -n "$x " }; print'
  (
    for fd in {3..40}; do eval "exec $fd<>/dev/null"; done
    target/debug/zeta -f -c 'repeat 3 { exec {x}>/dev/null; print -n "$x " }; print'
    cargo test -p zeta --test execution --locked --offline -- named_descriptors_skip_live_substitution_pipes
  )
  cargo test --workspace --locked --offline
  cargo run -p xtask --locked --offline -- exec-corpus --suites A03quoting,A07control,B04read,B05eval,B06fc,B08shift,B10getopts,D05array,V02zregexparse,W01history,X01zleemacs,Y02compmatch,Y03arguments,Y04regexargs,Y05describe,Y06values,Y07call_program
)
```

## Handoff

The linked worktree denied `index.lock` and the approval request failed.
I committed the fix and tests as `a07b361` and this report separately on
`codex/T128-loop-descriptors` in the authorized private Git copy under
`target/T128-git`. The linked branch remains at BASE with the changed
files in the worktree. The ordered `git format-patch` series is in
`target/T128-handoff/`. Nothing was pushed and no other branch was changed.
