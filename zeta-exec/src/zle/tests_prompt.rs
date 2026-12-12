use super::*;
use std::sync::Arc;
use tempfile::{TempDir, tempdir, tempfile};

fn session() -> (TempDir, Interactive) {
    let dir = tempdir().unwrap();
    let fds = (0..3)
        .map(|n| (n, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut s = Interactive::with_io(dir.path().into(), fds, false).unwrap();
    eval(
        &mut s,
        "HOME=$PWD ZDOTDIR=$PWD XDG_CACHE_HOME=$PWD/cache LOCALAPPDATA=$PWD/local; unset HISTFILE; bindkey -e",
    );
    (dir, s)
}

fn eval(s: &mut Interactive, source: &str) {
    assert_eq!(
        s.shell.evaluate(source.as_bytes(), "test", &s.fds).unwrap(),
        0,
        "{source}"
    );
}

struct PromptTerminal<'a> {
    keys: &'a [u8],
    width: usize,
    output: Vec<u8>,
}

impl<'a> PromptTerminal<'a> {
    fn new(keys: &'a [u8], width: usize) -> Self {
        Self {
            keys,
            width,
            output: Vec::new(),
        }
    }
}

impl Terminal for PromptTerminal<'_> {
    fn enter(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn size(&self) -> io::Result<(usize, usize)> {
        Ok((self.width, 8))
    }
    fn read(&mut self, _: Option<Duration>) -> io::Result<Input> {
        Ok(self
            .keys
            .split_off_first()
            .copied()
            .map_or(Input::Eof, Input::Byte))
    }
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.output.extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn reset_prompt_reexpands_both_sides_during_the_current_edit() {
    for (keys, old, new) in [
        (
            b"\x07x\x14".as_slice(),
            ["old_L", "old_R"],
            ["LEFT1", "RIGHT1"],
        ),
        (
            b"print '\r\x07x\x14",
            ["old_C", "old_S"],
            ["LEFT2", "RIGHT2"],
        ),
    ] {
        let (_dir, mut s) = session();
        eval(
            &mut s,
            r#"
            setopt promptsubst
            PS1=old_L RPS1=old_R PS2=old_C RPS2=old_S
            pending() { PS1=PENDING RPS1=PENDING PS2=PENDING RPS2=PENDING }
            refresh() {
                local tag=LEFT
                PS1='${tag}1' RPS1=RIGHT1 PS2='${tag}2' RPS2=RIGHT2
                zle reset-prompt
                zle -R
                zle reset-prompt
                tag=NEXT
                RPS1=next_R RPS2=next_S
                zle reset-prompt
            }
            zle -N pending; zle -N refresh
            bindkey '^G' pending; bindkey '^T' refresh
        "#,
        );
        let mut term = PromptTerminal::new(keys, 40);
        s.edit(&mut term).unwrap();
        let screen = String::from_utf8_lossy(&term.output);
        for marker in new {
            assert_eq!(
                screen.matches(marker).count(),
                2,
                "reset did not redraw {marker}: {screen:?}"
            );
        }
        for marker in old {
            assert!(screen.contains(marker), "missing {marker} in {screen:?}");
        }
        assert!(
            !screen.contains("PENDING"),
            "expanded without reset: {screen:?}"
        );
    }
}

#[test]
fn keymap_change_runs_the_hook_before_the_caller_continues() {
    let (_dir, mut s) = session();
    eval(
        &mut s,
        r#"
        trace=''
        zle-keymap-select() {
            trace+="[$1->$KEYMAP]"
            if [[ $KEYMAP = emacs ]]; then zle -K viins; fi
        }
        zle -N zle-keymap-select
        go() { zle -K vicmd; zle -K emacs; saved=$trace }
        zle -N go
        bindkey '^T' go
    "#,
    );
    let mut term = PromptTerminal::new(b"\x14\x04", 40);
    s.edit(&mut term).unwrap();
    assert_eq!(
        s.shell.get("saved").unwrap().scalar(),
        b"[main->vicmd][vicmd->emacs][emacs->viins]"
    );
}

#[test]
fn keymap_select_reports_each_vi_switch_including_insert_as_main() {
    let (_dir, mut s) = session();
    eval(
        &mut s,
        r#"
        bindkey -v
        changes=''
        zle-keymap-select() {
            changes+="[$#,$1,$KEYMAP]"
            if [[ $KEYMAP = emacs ]]; then zle -K viins; fi
        }
        zle -N zle-keymap-select
        switch() { zle -K emacs }
        zle -N switch
        bindkey -M viins '^T' switch
    "#,
    );
    // Enter insert mode via i, then via a vi-change motion that needs a target byte.
    let mut term = PromptTerminal::new(b"ab\x1bi\x14\x1b0cfb", 40);
    s.edit(&mut term).unwrap();
    assert_eq!(
        s.shell.get("changes").unwrap().scalar(),
        b"[1,main,vicmd][1,vicmd,main][1,main,emacs][1,emacs,viins][1,viins,vicmd][1,vicmd,main]"
    );
}

#[test]
fn right_prompt_keeps_pipeline_status_after_left_command_substitution() {
    let (_dir, mut s) = session();
    eval(
        &mut s,
        "setopt promptsubst; PS1='$?/$pipestatus/$(print marker)'; RPS1='$?/$pipestatus'",
    );
    s.shell.last = 7;
    s.shell.pipeline = vec![3, 0, 7];
    s.shell.substitution_status = Some(23);
    assert_eq!(
        s.shell.prompts(false, 40, &s.fds),
        ("7/3 0 7/marker".into(), "7/3 0 7".into())
    );
    assert_eq!(s.shell.substitution_status, Some(23));
}

#[test]
fn ascii_prompt_preserves_padding_within_and_between_fields() {
    let (_dir, mut s) = session();
    eval(
        &mut s,
        "LANG=C; setopt promptsubst; parts=('  git  ' ' main '); PS1='>  ${parts}   <'",
    );
    assert_eq!(
        s.shell.prompts(false, 40, &s.fds).0,
        ">    git    main    <"
    );
}

#[test]
fn right_prompt_respects_the_indent_parameter() {
    for (value, spaces) in [("0", 10), ("3", 7), ("-2", 10), ("bad", 9), ("''", 9)] {
        let (_scratch, mut s) = session();
        eval(&mut s, &format!("PS1=L RPS1=R ZLE_RPROMPT_INDENT={value}"));
        let mut term = PromptTerminal::new(b"\x04", 12);
        s.edit(&mut term).unwrap();
        let output = String::from_utf8_lossy(&term.output);
        let expected = format!("L{}R", " ".repeat(spaces));
        assert!(output.contains(&expected), "indent {value}: {output:?}");
        if matches!(value, "0" | "-2") {
            let parked = format!("L{}R\r\r\x1b[1C", " ".repeat(10));
            assert!(
                output.contains(&parked),
                "indent {value} leaves the cursor on the last column: {output:?}"
            );
        }
    }
}

#[test]
fn right_prompt_indent_is_read_on_every_refresh() {
    let (_scratch, mut s) = session();
    eval(
        &mut s,
        r#"
        PS1=L RPS1=R ZLE_RPROMPT_INDENT=4
        refresh() {
            ZLE_RPROMPT_INDENT=0
            zle -R
            unset ZLE_RPROMPT_INDENT
            zle -R
        }
        zle -N refresh
        bindkey '^T' refresh
    "#,
    );
    let mut term = PromptTerminal::new(b"\x14\x04", 12);
    s.edit(&mut term).unwrap();
    let output = String::from_utf8_lossy(&term.output);
    // Width 12. Indent 4 places R at column 7, so the following cells are
    // rewritten in place: four spaces reach indent 0, then column 10 is indent 1.
    assert!(
        output.contains("\x1b[7C    R"),
        "zle -R kept the old indent: {output:?}"
    );
    assert!(
        output.contains("\x1b[10CR\x1b[K"),
        "unset indent did not return to one column: {output:?}"
    );
}

#[test]
fn reset_prompt_expands_for_the_terminal_width() {
    let (_scratch, mut s) = session();
    eval(
        &mut s,
        r#"
        setopt promptsubst
        PS1=OLD
        refresh() {
            unset COLUMNS
            PS1='C${COLUMNS}C'
            zle reset-prompt
            PS1='%-90(l.WIDE.NARROW)'
            zle reset-prompt
        }
        zle -N refresh
        bindkey '^T' refresh
    "#,
    );
    let mut term = PromptTerminal::new(b"\x14\x04", 100);
    s.edit(&mut term).unwrap();
    let output = String::from_utf8_lossy(&term.output);
    assert!(
        output.contains("C100C"),
        "prompt expanded without the terminal width: {output:?}"
    );
    assert!(
        output.contains("WIDE"),
        "percent width did not follow the terminal: {output:?}"
    );
    assert_eq!(s.shell.get("COLUMNS").unwrap().scalar(), b"100");
}

#[test]
fn right_prompt_uses_the_last_physical_row_of_the_left_prompt() {
    for (left, expected) in [
        ("$'top\\nl2'", "l2        R"),
        ("abcdefghijkll2", "l2        R"),
        ("abcdefghijkl", "\r\n          R"),
    ] {
        let (_scratch, mut s) = session();
        eval(&mut s, &format!("PS1={left} RPS1=R ZLE_RPROMPT_INDENT=1"));
        let mut term = PromptTerminal::new(b"\x04", 12);
        s.edit(&mut term).unwrap();
        let output = String::from_utf8_lossy(&term.output);
        assert!(output.contains(expected), "PS1={left}: {output:?}");
    }
}

#[test]
fn powerline_binding_reaches_the_first_prompt() {
    use std::{env, fs, path::PathBuf, process::Command, thread, time::Instant};

    // Run the unmodified binding in a child. A regression in zle -l -L
    // leaves its widget-save loop running, even with no external renderer.
    const CHILD: &str = "ZETA_TEST_POWERLINE_BINDING";
    if env::var_os(CHILD).is_some() {
        let (home, mut shell) = session();
        // Autoload shell scripts just as the reference rc invokes shell functions.
        // No platform-specific script launcher or Python is needed.
        fs::write(home.path().join("stub-config"), "[[ $4 = prompt ]]\n").unwrap();
        fs::write(home.path().join("stub-render"), "print -r -- PL-$2\n").unwrap();
        eval(
            &mut shell,
            r#"
            fpath=("$HOME")
            autoload -Uz stub-config stub-render
            POWERLINE_CONFIG_COMMAND=stub-config
            POWERLINE_COMMAND=stub-render
            POWERLINE_NO_ZSH_ZPYTHON=1
            bindkey -e
            setopt zle
            zmodload -F zsh/parameter
            zmodload zsh/zle
            old_hook() { : }
            zle -N zle-keymap-select old_hook
            source "$ZETA_TEST_POWERLINE_BINDING"
            [[ $(bindkey -lL main) = 'bindkey -A emacs main' &&
               $_POWERLINE_DEFAULT_MODE = emacs &&
               $(zle -l -L zle-keymap-select) = 'zle -N zle-keymap-select _powerline_zle_keymap_select' ]]
            "#,
        );
        let mut term = PromptTerminal::new(b"\x04", 80);
        shell.edit(&mut term).unwrap();
        let screen = String::from_utf8_lossy(&term.output);
        assert!(
            screen.contains("PL-aboveleft") && screen.contains("PL-right"),
            "{screen:?}"
        );
        return;
    }

    let configured = env::var_os("ZSH_FORKS").or_else(|| env::var_os("ZETA_PLUGIN_DIR"));
    let forks = configured.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        xtask::test_dir()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_owned()
    });
    let entry = forks.join("powerline/powerline/bindings/zsh/powerline.zsh");
    if configured.is_none() && !entry.exists() {
        // Like the other sibling-plugin tests, upstream-only CI has no checkout.
        eprintln!("skipping Powerline binding check (set ZSH_FORKS to the fork checkouts)");
        return;
    }
    assert!(
        entry.is_file(),
        "missing Powerline binding: {}",
        entry.display()
    );
    let scratch = tempfile::tempdir().unwrap();
    let test = "zle::tests_prompt::powerline_binding_reaches_the_first_prompt";
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, std::path::absolute(entry).unwrap())
        .env("HOME", scratch.path())
        .env("ZDOTDIR", scratch.path())
        .env("XDG_CACHE_HOME", scratch.path().join("cache"))
        .env("LOCALAPPDATA", scratch.path().join("local"))
        .env("TMPDIR", scratch.path())
        .env("TEMP", scratch.path())
        .env("TMP", scratch.path())
        .env_remove("HISTFILE")
        .env_remove("TMUX")
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "binding child exited with {status}");
            break;
        }
        if start.elapsed() >= Duration::from_secs(10) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("Powerline binding did not reach its first prompt within 10 seconds");
        }
        thread::sleep(Duration::from_millis(10));
    }
}
