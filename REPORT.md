BASE=e08e49218a04f2c4256d20e2bead93ab32fd9142
# T127 · Zeta audit follow-up

## Reading

I read planning/AGENTS.md, the T123 codex-zeta audit including the T79 table,
Claude's triage for zeta, and the T72 and T73 suite results. The clean checkout
matches the audited revision and local origin/main.

The shared completion renderer feeds ordinary insertion, prefixes and menus.
Its bare and double-quoted output must survive expansion as literal text.
The worker definition record omits pinned pending functions, causing the
prelude to reconstruct them by name. Key tracing accepts arbitrary byte
labels, so filtering only the key reader would still disclose user input.
I will address those three paths in order, then tackle the reproducible
Medium findings with focused regression checks. Windows TERM and HUP need
a separate lifecycle design. I will use scratch homes, keep the existing
dependency set, and treat zsh as a reference only.

## Outcome

The three priority changes are in b815d4c, 081c4e2 and 2d22725, in that order.
The changes below cover all 20 new Medium findings and the eight Medium
carryovers. Limits and remaining gaps are called out below. No dependency,
licence or upstream source was added.

### Completion, prompts and tracing

- **cx2-zeta-01**. Escape backticks and backslashes in bare words and
  backticks in double quotes. Preserve the escapes on re-completion and in
  Windows drive-path expansion. The shared renderer covers common prefixes
  and menu cycling. Explicit prequoted widget output retains its contract.
- **cx2-zeta-03**. The span API accepts an enum only. A record contains PID,
  category, elapsed microseconds and an I/O loss counter. Open only a private
  destination. A sink that cannot be opened disables tracing. Existing traces
  are untouched, so older logs may still contain text.
- **cx2-zeta-17**. Decline a default completion request above 100,000 directory
  entries scanned, 16,384 retained candidates or 4 MiB of candidate text.
  Reuse candidates for menus. Limit matcher paths to 65,536 retained states.
  There is no paging. Custom completion code can still build its own large
  arrays and groups.
- **cx2-zeta-18, cx-zeta-09**. Escape control characters in filesystem text
  before composing prompts, lists and selection highlights. Match named
  directories in original bytes, then measure the displayed prefix for slicing.
  Insertion still uses the original candidate string.
- **cx-zeta-14**. Cap bracketed paste at 1 MiB. Drain oversize input through
  the terminator, ring the bell and leave the edit intact. Avoid replaying
  oversized input on an I/O error.

### Execution and persistence

- **cx2-zeta-02, cx-zeta-06**. Carry pending functions in the shared binary
  record with native paths, ksh and alias flags, sticky emulation and tracing.
  The existing checked opener fails on a missing pinned file. Cold workers now
  receive state through anonymous pipes. Cold and standby snapshots have
  length framing so a short write cannot execute a source prefix. The worker
  must still receive in-memory variables and history for shell semantics.
- **cx2-zeta-05**. Ignore empty startup settings, try HOME after an empty
  ZDOTDIR, and skip startup if both are unavailable. Explicit nonempty
  relative locations still work, including changes made by .zshenv.
- **cx2-zeta-06, cx-zeta-12**. Roll back an append on its original handle.
  Resolve aliases before locking, lock existing files as well as sidecars,
  and verify file identity before publication and marker release. One 12 s
  deadline covers contention. Old native markers require manual recovery if
  abandoned. A non-cooperating renamer can still race the final check and
  pathname operation, especially where Windows must close the destination.
- **cx2-zeta-07**. Skip cache publication after alias substitution or for
  a parsed tree with here-documents. Reject old embedded alias buffers.
  Plain source still gets warm hits. No existing cache files were purged.
- **cx2-zeta-08, cx-zeta-10**. Use drained pipes for both stdout capture
  forms and for here-documents and here-strings. Prime here input before a
  zero-timeout read. Captures, here input, scripts and history have 64 MiB
  limits. History also stops at one million records. Worker input is capped
  at 128 MiB. These are per-input limits. Expanded here input and outgoing
  worker snapshots are assembled in memory before dispatch. The explicit
  `=(...)` filename form still needs a file.
- **cx2-zeta-09**. Give PTY readers and writers separate locks, release
  lifecycle state before data I/O and observe close during polling. Windows
  close includes lock acquisition in its deadline and retains a slow worker.
  A system write already in progress can still block its writer.
- **cx2-zeta-10, cx-zeta-08**. Keep draining to healthy multio outputs and
  report failures. Treat input cancellation separately. Monitored commands
  and pipelines retain relay handles across stops and wait for the drain
  before reporting completion. An output failure turns stage success into
  status 1. Pipeline status still follows pipefail.
- **cx2-zeta-11**. Reject quotes, NUL and invalid UTF-16 in Windows non-batch
  argv zero. The resolved executable remains independent.
- **cx2-zeta-12, -13**. Limit combined file and eval nesting to 64 before
  opening or parsing the next input. Parse test and bracket boolean expressions
  iteratively with precedence, matching parentheses, a 256-group limit and
  a 16,384-argument limit.
- **cx2-zeta-14, -15, cx-zeta-11**. Charge repeated bytes and syntax offsets
  before brace and array products (16 MiB). Generate overlapping approximate
  tails once. Bound match work by one million transitions and a 64 MiB state
  estimate. Error-returning paths report exhaustion. Boolean-only callers
  treat it as no match. Glob generation charges visits (one million), queued
  and retained storage (64 MiB each), and results (100,000) before selection.
- **cx2-zeta-16**. Scan snapshots outside the command mutex, refresh known
  watchers lazily, probe PATH in order and use live resolution after overflow.
  Allow 4,096 directories, 262,144 charged records and 64 MiB of payload in
  the automatic index, with separate record and byte budgets for live hits.
  Full listings can still visit slow directories and can omit the unindexed
  suffix. Explicit user hashes are separate.
- **cx2-zeta-19**. Retire completed interactive jobs after notification.
  Retain up to 256 numeric results for wait, without command, stage or cwd
  text. Reused identifiers prefer the new job. Preserve Windows child events.
- **cx2-zeta-24**. Use effective-credential faccessat on Unix and a
  metadata handle plus AccessCheck on Windows for read/write predicates.

### Tests and tooling

- **cx2-zeta-20, -21, cx-zeta-07**. Build CLI and harness commands from
  allow-listed runtime variables and scratch profile paths. Clear the WSL-side
  environment too. Exercise plugin behavior with local fixtures by default.
  The sibling checkout test is explicitly ignored. The installed compinit
  and upstream reference suites still use the configured zsh reference tree.
- **cx2-zeta-22, -23**. Drain both harness streams concurrently, cap each at
  8 MiB and report counts and status without transcripts. Bound the benchmark
  queue to 128 packets. The cache CLI fixture uses one output-and-wait call.
  PTY cleanup closes input and reports a late PID while waiting for graceful
  exit. A permanently stuck child may still require operator intervention.

### Left for separate work

**cx2-zeta-04** remains a Windows compatibility note. Explicit TERM still maps
to forced termination and HUP on exit is unsupported. A cooperative worker
protocol needs acknowledgement, draining and a policy for unmanaged jobs.
Changing a signal mapping alone cannot provide those guarantees.

The remaining new Low items **cx2-zeta-25 through -27** (worker parser
options, numeric scanning and build pins) and earlier **cx-zeta-16, -17**
(Windows helper settings and completion dump permissions) are outside this
priority and Medium pass. The seven previously closed T79 items were read
as context. No real startup file, history or cache was used as a fixture.

## Undo table

Each row names a regression that failed with the prior behavior or a targeted
reversal in a scratch copy, then passed with the fix. The shell tests use
scripted input, synthetic backends or temporary fixtures. The trace tests
require the feature. Unix-only companions are listed below.

| Finding | Undo or defect exercised | Regression |
| --- | --- | --- |
| cx2-zeta-01 | Omit literal escapes. The probe ran twice. | `filename_completion_keeps_substitutions_and_backslashes_literal` |
| cx2-zeta-02 | Drop pinned entries from the packet | `worker_keeps_pinned_autoload_selection_and_flags` |
| cx2-zeta-03 | Add a label field or drop loss accounting | `trace_records_only_categories_timings_and_counts`, `trace_reports_write_and_flush_losses` |
| cx2-zeta-05 | Join an empty directory to cwd | `empty_startup_settings_do_not_select_the_working_directory` |
| cx2-zeta-06 | Skip rollback, target lock or revalidation | `history_append_rollback_uses_original_handle_after_replacement`, `history_file_locks_aliases`, `history_refuses_changed_destination` |
| cx2-zeta-07 | Store substituted source or a here-document | `expanded_aliases_and_heredocs_never_publish_cache_entries` |
| cx2-zeta-08 | Disable pipe byte checks or defer all here input | `substitution_capture_drains_a_pipe_with_a_live_duplicate_and_rejects_excess`, `here_inputs_are_bounded_and_drained_without_a_file`, B04read |
| cx2-zeta-09 | Block the writer behind the reader | `waiting_reader_allows_a_writer_to_supply_its_reply`, `close_deadline_includes_reader_contention_and_allows_retry` |
| cx2-zeta-10 | Stop on the first broken sink or suppress output failure | `broken_multio_output_preserves_sibling_and_reports_failure`, `multio_input_allows_an_early_reader_close` |
| cx2-zeta-11 | Interpolate argv zero unchecked | `argv_zero_is_a_single_valid_windows_field` |
| cx2-zeta-12 | Remove the shared frame check | `source_and_eval_share_a_nesting_limit_and_recover` |
| cx2-zeta-13 | Recurse and strip unrelated parentheses | `test_builtin_respects_groups_precedence_and_input_limits` |
| cx2-zeta-14 | Count only individual ranges or array lengths | `brace_products_count_repeated_bytes_and_syntax`, `array_products_count_repeated_bytes_and_syntax` |
| cx2-zeta-15 | Generate all overlapping edit tails | `approximate_transitions_emit_each_state_once` |
| cx2-zeta-16 | Remove accounting or prefetch later directories | `oversized_path_index_discards_partial_data_and_uses_live_precedence`, `early_local_hits_do_not_scan_or_probe_the_path_suffix` |
| cx2-zeta-17 | Skip candidate ceiling | `completion_limits_names_bytes_and_reachable_boundaries` |
| cx2-zeta-18 | Pass directory controls through | `path_controls_are_printable_inside_styled_prompts` |
| cx2-zeta-19 | Retain notified jobs | `notified_jobs_release_text_and_keep_only_recent_wait_statuses` |
| cx2-zeta-20 | Inherit parent history settings | `cli_fixture_discards_parent_history_trace_and_startup_settings` |
| cx2-zeta-21 | Reuse the parent session or omit WSL environment reset | `plugin_entry_points_use_local_fixtures`, `native_oracle_uses_the_scratch_profile_on_both_sides_of_wsl` |
| cx2-zeta-22 | Raise capture limit, exit early on input failure or emit transcript | `oversized_streams_are_drained_before_failure`, `failed_input_still_closes_and_waits`, `full_benchmark_queue_drains_without_printing_the_transcript` |
| cx2-zeta-23 | Force the delayed child instead of waiting | `pty_driver_closes_input_and_waits_for_a_delayed_exit_without_force`, `cache_fixture_uses_one_capture_for_both_pipes_and_status` |
| cx2-zeta-24 | Infer writable access from attributes | `access_predicates_check_denials_without_opening_file_data` |
| cx-zeta-06 | Accept a short snapshot or substitute a regular file | `worker_state_uses_a_pipe_and_rejects_incomplete_commands` |
| cx-zeta-07 | Restore raw diagnostics or inherited settings | `plugin_failure_reports_no_child_output`, `plugin_and_oracle_commands_discard_inherited_settings_and_output` |
| cx-zeta-08 | Report exit before drain or ignore the relay failure | `monitored_child_waits_for_the_last_relay_byte`, `stopped_pipeline_keeps_relays_and_reports_failure_after_resume` |
| cx-zeta-09 | Restore raw controls to listings | `listings_and_menus_show_controls_without_changing_candidates` |
| cx-zeta-10 | Accept excess bytes or records | `bounded_reads_stop_at_first_excess_byte`, `history_decode_limits_input_and_record_count` |
| cx-zeta-11 | Ignore traversal or storage limits before selection | `recursive_globs_limit_work_before_result_selection` |
| cx-zeta-12 | Expire a live marker by age or unlink a replacement | `history_lock_deadline_preserves_old_native_markers_and_busy_sidecars`, `releasing_history_lock_preserves_another_marker` |
| cx-zeta-14 | Accept an oversized paste | `oversized_paste_drains_through_the_delimiter_and_never_replays` |

## Checks and handoff

Windows x86_64, stable Rust 1.99.1. I pointed HOME, USERPROFILE, ZDOTDIR,
APPDATA, LOCALAPPDATA, XDG_CACHE_HOME, TEMP and TMP at scratch directories.
I cleared HISTFILE, SAVEHIST and ZETA_TRACE_KEYS and kept the installed
toolchain and offline Cargo cache. ZETA_ZSH_TEST_DIR selected the reference
Test tree. ZETA_FPATH selected the reference Misc, VCS_Info, Backends, Core,
Utility and Completion directories. I used four test threads.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop` | Passed |
| `cargo test --workspace --locked --offline` at BASE | 496 passed, 0 failed, 0 ignored |
| Same workspace command after changes | 540 passed, 0 failed, 1 ignored |
| `cargo test -p zeta-exec --lib --locked --offline --features trace-keys` | 445 passed, 0 failed, 1 ignored |
| Clippy for zeta-exec with trace-keys, all targets and the same lint flags | Passed |
| T72/T73 previously passing Windows suites, command below | 15 of 17 passed at BASE and after, 0 skipped. Exit 1 both times. |

The ignored test is the explicit sibling plugin comparison. I did not run the
external plugin or timing benchmark harness. The initial baseline without
the reference paths and dedicated TEMP failed two function lookups and a
temporary-file open. The counts above are from clean reruns with the same
fixture setup. An overlapping build hit Windows executable locks and was
rerun separately.

```text
cargo run -p xtask --locked --offline -- exec-corpus --suites A03quoting,A07control,B04read,B05eval,B06fc,B08shift,B10getopts,D05array,V02zregexparse,W01history,X01zleemacs,Y02compmatch,Y03arguments,Y04regexargs,Y05describe,Y06values,Y07call_program
```

I also set CARGO_NET_OFFLINE=true for the nested build. This is the union of
the suites marked passing in T72 and T73. Other upstream suites were outside this comparison.
**Y02compmatch and Y05describe** failed on both trees and on a focused
post-fix repeat. The original driver showed an extra terminal erase sequence
and a missing line respectively. The new driver suppresses the transcript,
so I can verify suite outcomes only.
The first pipe implementation also failed B04read. Priming here input fixed
that regression, and B04read passed on the rerun.

### WSL follow-up

I did not run Linux tests. From the checkout on the Linux filesystem, set
ZETA_ZSH_TEST_DIR to the reference fork's absolute Test directory. Use the
local offline Linux toolchain and registry. The following subshell keeps the
profile and build artifacts separate.

```bash
(
  set -eu
  : "${ZETA_ZSH_TEST_DIR:?set the reference Test directory}"
  ref="${ZETA_ZSH_TEST_DIR%/Test}"
  export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
  export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  export PATH="$CARGO_HOME/bin:$PATH"
  scratch="$(mktemp -d)"
  export HOME="$scratch" USERPROFILE="$scratch" ZDOTDIR="$scratch"
  export XDG_CACHE_HOME="$scratch" LOCALAPPDATA="$scratch" TMPDIR="$scratch"
  export CARGO_TARGET_DIR="$scratch/target" CARGO_NET_OFFLINE=true
  unset HISTFILE SAVEHIST ZETA_TRACE_KEYS ZETA_NO_CACHE FPATH
  export ZETA_FPATH="$ref/Functions/Misc:$ref/Functions/VCS_Info:$ref/Functions/VCS_Info/Backends:$ref/Completion:$ref/Completion/Base/Core:$ref/Completion/Base/Utility"
  cargo test -p zeta-exec --lib --locked --offline -- history_symlink_uses_target_lock_and_marker prompt_abbreviates_a_non_utf8_directory_on_byte_boundaries access_predicates_check_special_files_without_opening_them
  cargo test --workspace --locked --offline
  cargo test -p zeta-exec --lib --features trace-keys --locked --offline
  cargo clippy --workspace --all-targets --locked --offline -- -D warnings -W clippy::needless_range_loop
)
```

The linked worktree refused index.lock. I used the authorized private Git
directory `target/T127-git` with this worktree on `codex/T127-zeta-audit`.
The linked branch remains at BASE and the files are present in the worktree.
The private commits are available as a series in `target/T127-handoff/`.
Nothing was pushed. No other branch was changed.
