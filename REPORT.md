BASE=51aee57dbaffe1b13afab989f1882a580c65a4b8
# T129 · Relative PATH entries in the command hash

## Decision

For an executable found only through `path=(.)`, zsh gives the following
results. The Linux behavior in the reported pair was correct. The tests
assumed that every successful search populated the hash.

| Operation | Default `HASH_LIST_ALL` | After `unsetopt hashlistall` |
| --- | --- | --- |
| `command -v x` exit status | 0 | 0 |
| `${+commands[x]}` | 0 | 1 |
| `${commands[x]}` | Unset, expands empty | Live match |
| Automatically stored in the hash | No | No |

## Reading

I read `planning/AGENTS.md` first, then the brief, T128's report, the CI
workflow, the command table, PATH probes, parameter expansion and tests.
The clean `codex/T129-relative-commands` checkout matched `claude/T128-land`.
The local `origin/main` still pointed to `dd3c278` without T128.

I read the reference fork `pcxmac-dev/zsh` at
`a37653f18db2cc0cc05378b3d6d21d95bcd6f7de`.

- `Src/options.c:150–153` enables `HASHCMDS`, `HASHDIRS` and `HASHLISTALL`
  by default. `Src/Modules/parameter.c:215–252` checks the existing node
  first. On a miss, `getpmcommand` fills and retries with `HASHLISTALL`,
  or calls `findcmd` with it off. A missing result is unset.
  Lines 257–274 enumerate the same table.
- `Src/hashtable.c:601–610,712–720` dispatches the fill through `hashdir`.
  Lines 634–647 skip relative directories before opening them, including
  before the Windows/Cygwin suffix handling at lines 685–701.
  `Src/exec.c:1092–1102` classifies non-rooted names such as `.` and `bin`
  as relative. It also checks for dot components in slash-rooted paths.
- `Src/builtin.c:4146–4149` uses `findcmd` for external command discovery.
  `Src/exec.c:993–995,1013–1046` allows earlier relative directories to
  shadow a hashed location and searches the full path on a miss.
  `hashcmd` at lines 1106–1139 only inserts from slash-rooted directories.
  `Src/params.c:5319–5320` clears the command table on a path change.

## What changed since December 10

The tests date to `803dfe9` and `293b440`. In T108 on December 9,
`fbe18fc` stopped probing the filesystem after a miss in the filled
index with `HASH_LIST_ALL` on. Unix already omitted relative directories
from that index. `3c2f554` retained them for live probes while skipping them
during fill. Windows still scanned them, which hid the incorrect assertions.

The December 10 push `e08e492` and pre-T109 `db212eb` have identical
`zeta-exec/src/commands.rs` and `tests.rs` blobs. At `e08e492`,
`commands.rs:210–234,362–372` skips Unix relative entries and returns the
indexed result. `tests.rs:2037–2045` parses the input directly and
`lib.rs:586–594` disables the compile cache in unit tests.

T127 `27bcd66` did change the index on December 12, adding budgets and
a live fallback on exhaustion. A lone `.` costs one directory record and
the joined path length. Unix skips its contents entirely, so the runner's
directory size cannot trigger that fallback. Exhaustion on a mixed PATH
could expose a relative hit, which T129 covers separately.

The December 10 Linux script `planning/logs/2026-12-09/T109/linux-t109-fix2.sh`
ran timing and oracle comparisons. It did not run the Rust workspace tests.
`planning/logs/2026-12-11/T113/linux-t113-stack2.out:24–29` shows both
failures. The Linux rerun of `e08e492` itself in
`planning/logs/2026-12-12/T127/linux-ws-main.log:1,19–23` shows the same
pair with 400 passing in that test binary. This rules out a new regression
in T127 or T128. GitHub Actions history was inaccessible from the sandbox
and the permission request failed. The reported green run's exact job
and revision remain unverified. I found no evidence of a runner change
that would alter this lookup.

## Changes

- `zeta-exec/src/commands.rs` skips cwd-dependent directories during fill on
  every platform. A relative hit cannot publish directories through
  `HASH_DIRS` or undo an `unhash`. When the index runs out of budget, the
  fallback checks bare names in absolute directories. With `HASH_LIST_ALL`
  off, an existing indexed entry wins before a live search.
- `zeta-exec/src/tests.rs` checks discovery and parameter presence separately,
  including local PATH restoration and both option states. Two Windows
  PATHEXT tests now use the absolute `$PWD` to exercise indexed suffix order.
  The fixtures set PATHEXT explicitly. No dependencies changed.
- `REPORT.md` records this handoff. The T128 report remains at BASE.

## Undo table

I ran the original pair on Windows at BASE, where both passed. I then
unpacked BASE under `target/T129-scratch/undo` and applied only the updated
tests from both files. The seven focused tests exited 101 there and 0
with the fix. The two PATHEXT controls passed in both runs.

| Test | BASE with updated tests | Fixed |
| --- | --- | --- |
| `bare_command_lookup_and_commands_parameter_follow_the_shell_path` | Dot printed `0 1` | Dot prints `0 0`, live and absolute controls print `0 1` |
| `local_command_path_controls_discovery_and_restores_the_outer_path` | Exit 1 | Exit 0, local discovery works and outer lookup misses |
| `relative_path_hits_stay_out_of_the_hash_across_cd` | Live hit published entries | Hash stays empty until fill, relative command disappears after cd |
| `relative_path_shadows_an_absolute_command_only_in_live_search` | Hash returned local file | Hash returns fixed file, live search finds local file |
| `exhausted_hash_still_skips_relative_path_entries` | Fallback exposed local file | Only absolute candidate visible on fill |

I also reversed three changes separately in scratch. Bypassing an existing
indexed hit and clearing a removal on a relative hit each failed the
shadowing test. Allowing pathname keys in the exhaustion fallback failed
the budget test. All three runs exited 101. Restoring the fix passed all
three new tests.

## Checks

Windows x86_64, Rust 1.99.1, four test threads, pinned zsh Test tree and
the six function directories below. HOME, USERPROFILE, ZDOTDIR, app data,
XDG and temp directories pointed into scratch. Cargo used a scratch copy
of the locked registry archives and index entries. I cleared HISTFILE,
SAVEHIST, ZETA_TRACE_KEYS, ZETA_NO_CACHE and FPATH for these runs.

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop` | Passed |
| `cargo test -p zeta-exec --lib --locked --offline -- bare_command_lookup_and_commands_parameter_follow_the_shell_path local_command_path_controls_discovery_and_restores_the_outer_path relative_path command_hash_respects_suffix_precedence_and_path_assignments command_table_includes_extensionless_names_in_pathext_order` | 7 passed |
| `cargo test --workspace --locked --offline` | 558 passed, 0 failed, 1 ignored sibling plugin comparison |
| `git diff --check` | Passed |
| Git Bash `bash -n` on the WSL block | Passed syntax check. The exact pair filter also selected and passed both tests on Windows. |

## WSL commands for Claude

Linux execution is pending. Start in the patched Linux checkout with
`ZETA_ZSH_TEST_DIR` pointing to the absolute Test directory at the pinned
revision. Use an offline toolchain and an executable temporary filesystem.

```bash
(
  set -eu
  : "${ZETA_ZSH_TEST_DIR:?set the reference Test directory}"
  export ZETA_ZSH_TEST_DIR="${ZETA_ZSH_TEST_DIR%/}"
  ref="${ZETA_ZSH_TEST_DIR%/Test}"
  cargo_src="${CARGO_HOME:-$HOME/.cargo}"
  export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  export PATH="$cargo_src/bin:$PATH"
  scratch="$(mktemp -d)"
  trap 'rm -rf -- "$scratch"' EXIT
  export CARGO_HOME="$scratch/cargo" CARGO_NET_OFFLINE=true
  mkdir -p "$CARGO_HOME/registry"
  cp -a --reflink=auto "$cargo_src/registry/"{index,cache} "$CARGO_HOME/registry/"
  export HOME="$scratch" USERPROFILE="$scratch" ZDOTDIR="$scratch"
  export APPDATA="$scratch" LOCALAPPDATA="$scratch" XDG_CACHE_HOME="$scratch"
  export XDG_CONFIG_HOME="$scratch" XDG_DATA_HOME="$scratch" XDG_STATE_HOME="$scratch"
  export TMPDIR="$scratch" TEMP="$scratch" TMP="$scratch"
  export CARGO_TARGET_DIR="$PWD/target" RUST_TEST_THREADS=4
  unset HISTFILE SAVEHIST ZETA_TRACE_KEYS ZETA_NO_CACHE FPATH fpath
  export ZETA_FPATH="$ref/Functions/Misc:$ref/Functions/VCS_Info:$ref/Functions/VCS_Info/Backends:$ref/Completion:$ref/Completion/Base/Core:$ref/Completion/Base/Utility"
  cargo fmt --all --check
  cargo test -p zeta-exec --lib --locked --offline -- --exact \
    tests::bare_command_lookup_and_commands_parameter_follow_the_shell_path \
    tests::local_command_path_controls_discovery_and_restores_the_outer_path
  cargo test -p zeta-exec --lib --locked --offline -- relative_path
  cargo test --workspace --locked --offline
  cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop
)
```

## Handoff

The linked worktree refused `index.lock` and the approval request failed.
The authorized private copy under `target/T129-git` holds the commits on
`codex/T129-relative-commands`, starting with `fdeaab3` for the code and
tests, followed by this report. The linked branch remains at BASE with
the same edits in its working tree. The ordered patches are under
`target/T129-handoff/`. Nothing was pushed. No other branch was changed.
