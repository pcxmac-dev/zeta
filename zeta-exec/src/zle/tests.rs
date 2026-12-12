use super::*;
use crate::Data;
use std::{
    collections::VecDeque,
    fs,
    io::{Read, Seek},
    sync::Arc,
};
use tempfile::{tempdir, tempfile};

#[derive(Default)]
struct Scripted {
    size: Option<(usize, usize)>,
    events: VecDeque<Input>,
    on_paint: Option<Box<dyn Fn() + Send>>,
    output: Vec<u8>,
    transcript: Option<fs::File>,
    direct: bool,
    raw: bool,
    entries: usize,
    fail: bool,
    waits: Vec<Option<Duration>>,
}
impl Scripted {
    fn keys(&mut self, bytes: &[u8]) {
        self.events.extend(bytes.iter().copied().map(Input::Byte));
    }
}
impl Terminal for Scripted {
    fn pending_input(&self) -> (usize, fn() -> usize) {
        (
            self.events
                .iter()
                .take_while(|e| matches!(e, Input::Byte(_)))
                .count(),
            || 0,
        )
    }
    fn widget_writer(&mut self) -> Option<&mut (dyn Terminal + Send)> {
        if self.direct { Some(self) } else { None }
    }
    fn enter(&mut self) -> io::Result<()> {
        assert!(!self.raw);
        self.raw = true;
        self.entries += 1;
        Ok(())
    }
    fn restore(&mut self) -> io::Result<()> {
        assert!(self.raw);
        self.raw = false;
        Ok(())
    }
    fn size(&self) -> io::Result<(usize, usize)> {
        Ok(self.size.unwrap_or((40, 8)))
    }
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        if let Some(check) = &self.on_paint {
            check();
        }
        if let Some(transcript) = &mut self.transcript {
            transcript.write_all(b)?;
        }
        self.output.extend(b);
        Ok(())
    }
    fn read(&mut self, wait: Option<Duration>) -> io::Result<Input> {
        self.waits.push(wait);
        if self.fail {
            return Err(io::Error::other("lost terminal"));
        }
        Ok(self.events.pop_front().unwrap_or(Input::Eof))
    }
}
fn session() -> Interactive {
    let fds = (0..3)
        .map(|i| (i, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    Interactive::with_io(std::env::current_dir().unwrap(), fds, false).unwrap()
}
fn eval(s: &mut Interactive, source: &str) {
    let result = s
        .shell
        .evaluate(source.as_bytes(), "test", &s.fds)
        .unwrap_or_else(|err| panic!("{source}: {err:?}"));
    assert_eq!(result, 0, "{source}: {}", output(s, 2));
}
fn output(s: &Interactive, fd: i32) -> String {
    let mut f = platform::file(&s.fds, fd).unwrap();
    f.rewind().unwrap();
    let mut text = String::new();
    f.read_to_string(&mut text).unwrap();
    text
}
fn play(s: &mut Interactive, t: &mut Scripted, vi: bool) -> (String, usize) {
    s.shell.history_settings().unwrap();
    let initial = s
        .shell
        .buffer_stack
        .pop()
        .map_or(String::new(), |(line, _)| {
            String::from_utf8_lossy(&line).into_owned()
        });
    let e = Editor::new(
        &initial,
        "",
        s.history().number + 1,
        Memory::default(),
        vi,
        s.shell.options.contains_id(opt!("overstrike")),
    );
    s.shell.editor = Some(crate::Shared::new(e));
    let mut decoder = Decoder::default();
    loop {
        perform(
            &mut s.shell,
            &s.fds,
            t,
            &mut decoder,
            Some(Duration::from_millis(20)),
            |_, _| Ok(()),
        )
        .unwrap();
        if s.shell.editor.as_ref().unwrap().result != Outcome::Editing {
            break;
        }
        assert!(t.waits.len() < 10_000);
    }
    let e = s.shell.editor.take().unwrap();
    (e.line.text.iter().collect(), e.line.cursor)
}
#[test]
fn menu_style_accepts_the_selection_before_accepting_the_line() {
    let mut s = session();
    eval(
        &mut s,
        "zmodload zsh/complist; zstyle ':completion:*' menu select; rc_choice_a() { : }; rc_choice_b() { : }",
    );
    let mut t = Scripted::default();
    t.keys(b"rc_choice_\t\t\r!\r");
    assert_eq!(play(&mut s, &mut t, false).0, "rc_choice_a!");
}
#[test]
fn widget_pushed_bytes_precede_pending_terminal_input() {
    let mut s = session();
    eval(
        &mut s,
        "push() { zle -U -- xy; zle -U ab; }; zle -N push; bindkey '^T' push",
    );
    let mut t = Scripted::default();
    t.keys(b"\x14!\r");
    assert_eq!(play(&mut s, &mut t, false).0, "abxy!");
}
#[test]
fn readable_fd_dispatches_without_typing_and_can_unregister_itself() {
    let mut s = session();
    let (read, mut write) = platform::pipe().unwrap();
    write.write_all(b"hello\n").unwrap();
    s.fds.insert(11, Some(Arc::new(read)));
    eval(
        &mut s,
        "got_data() { read -u $1 result; zle -F $1; }; zle -F 11 got_data",
    );
    let mut term = Scripted::default();
    term.events.push_back(Input::Timeout);
    play(&mut s, &mut term, false);
    assert_eq!(s.shell.get("result").unwrap().scalar(), b"hello");
    assert!(s.shell.fd_handlers.is_empty());
    assert_eq!(term.waits.first(), Some(&Some(Duration::ZERO)));
    assert_eq!(output(&s, 2), "");
}
#[test]
fn fd_registration_listing_preserves_a_handler_until_hangup() {
    let mut s = session();
    let (read, write) = platform::pipe().unwrap();
    s.fds.insert(12, Some(Arc::new(read)));
    drop(write);
    eval(
        &mut s,
        "ended() { reason=$2; zle -F $1; }; zle -F 12 ended; zle -FL 12",
    );
    assert!(output(&s, 1).contains("12"));
    play(&mut s, &mut Scripted::default(), false);
    assert_eq!(s.shell.get("reason").unwrap().scalar(), b"hup");
    assert!(s.shell.fd_handlers.is_empty());
}
#[test]
fn completion_edits_commands_files_parameters_and_cycles_menu() {
    let mut s = session();
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("two words.txt"), b"").unwrap();
    s.shell.cwd = dir.path().into();
    eval(
        &mut s,
        "bindkey -e; zmodload zsh/complist; bindkey '^G' menu-select; bindkey '^T' menu-complete; zeta_test_cmd() { : }; zeta_test_param=hello; zeta_aa() { : }; zeta_ab() { : }",
    );
    for (keys, expected) in [
        (&b"zeta_test_c\t"[..], "zeta_test_cmd "),
        (b"print two\t", "print two\\ words.txt "),
        (b"print $zeta_test_p\t", "print $zeta_test_param "),
        (b"zeta_a\x14\x14", "zeta_ab"),
        (b"zeta_a\x07\x1b[C\r!", "zeta_ab!"),
    ] {
        let mut t = Scripted::default();
        t.keys(keys);
        assert_eq!(play(&mut s, &mut t, false).0, expected);
    }
}
#[test]
fn file_list_and_menu_survive_a_reporting_widget_redraw() {
    let mut s = session();
    let dir = tempdir().unwrap();
    s.shell.cwd = dir.path().into();
    fs::create_dir(dir.path().join("folder")).unwrap();
    fs::write(dir.path().join("note"), b"").unwrap();
    eval(
        &mut s,
        r#"
        PS1='>'
        setopt noalwayslastprompt
        ZLS_COLORS='lc=[:rc=]:ec=;:fi=file:di=dir'
        _fileset() { compadd -f -J files -X 'File choices' -- note folder }
        zle -C pick complete-word _fileset
        report() { zle pick; print -r -- "<$LBUFFER>|<$RBUFFER>"; zle clear-screen; zle -R }
        zle -N report
        bindkey '^I' report
        save_line() { saved=$BUFFER; zle accept-line }
        zle -N save_line
        bindkey '^T' save_line
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b": \t\t\t\t \x14\x04");
    s.edit(&mut t).unwrap();
    assert_eq!(
        output(&s, 1),
        "<: >|<>\n<: folder/>|<>\n<: note>|<>\n<: folder/>|<>\n"
    );
    let screen = String::from_utf8(t.output).unwrap();
    assert_eq!(
        screen
            .matches("File choices\r\n[dir]folder;  [file]note;")
            .count(),
        1,
        "{screen:?}"
    );
    assert_eq!(s.shell.get("saved").unwrap().scalar(), b": folder ");
    assert_eq!(s.shell.get("COLUMNS").unwrap().scalar(), b"40");
    assert_eq!(s.shell.get("LINES").unwrap().scalar(), b"8");
}

#[test]
fn ignored_suffix_stays_right_of_the_cursor_when_menu_completion_starts() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        _prefixes() { ISUFFIX=$SUFFIX SUFFIX=''; compadd -- file1 file2 }
        zle -C prefixes complete-word _prefixes
        bindkey '^I' prefixes
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b"x suf\x1bbf\t\t\t");
    assert_eq!(play(&mut s, &mut t, false), ("x file1suf".into(), 7));
}

#[test]
fn compvalues_tracks_separated_values_and_argument_actions() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        _values_test() {
            local -a plain required optional
            local -A used
            compvalues -i -w -s , desc '(b)a' b 'c:key:(x y)' '*d'
            compvalues -V plain required optional
            compvalues -D descr action
            compvalues -v used
            print -r -- "$IPREFIX|$PREFIX|${(j:,:)plain}|${(j:,:)required}|$descr|$action|${+used[a]}"
        }
        zle -C value complete-word _values_test
        bindkey '^I' value
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b"x a d,c=x\t");
    play(&mut s, &mut t, false);
    assert_eq!(output(&s, 1), "d,c=|x|d|c|key|(x y)|1\n");
}

#[test]
fn compadd_filter_keeps_parallel_descriptions_aligned() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        _items() {
          local -a names=(a bee boat) descriptions=(skip striped blue)
          compadd -D descriptions -O names -a names
          print -l -- "$descriptions[@]" "$names[@]"
          compadd -d descriptions -a names
        }
        zle -C items complete-word _items
        bindkey '^I' items
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b"x b\t\r");
    play(&mut s, &mut t, false);
    assert_eq!(output(&s, 1), "striped\nblue\nbee\nboat\n");
}

#[test]
fn completion_lists_equal_labels_and_sorts_their_insertions_numerically() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        labels=(kit kit addon)
        _kits() { compadd -l -X '100%% ready' -omatch,num -d labels -- pkg11 pkg2 pkg10 }
        zle -C kits list-choices _kits
        bindkey '^I' kits
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b": \t\r\x04");
    s.edit(&mut t).unwrap();
    let screen = String::from_utf8(t.output).unwrap().replace('\r', "");
    assert!(screen.contains("100% ready\nkit\naddon\nkit"), "{screen:?}");
}

#[test]
fn moving_left_after_completion_removes_only_the_generated_space() {
    let mut s = session();
    eval(
        &mut s,
        "_one() { compadd -- violet }; zle -C one complete-word _one; bindkey '^I' one",
    );
    let mut t = Scripted::default();
    t.keys(b": vi  tail\x01\x1b[C\x1b[C\x1b[C\x1b[C\t\x02");
    assert_eq!(play(&mut s, &mut t, false), (": violet  tail".into(), 7));
}

#[test]
fn combined_matchers_keep_typed_case_and_complete_at_anchors() {
    let mut s = session();
    eval(
        &mut s,
        r#"_item() { compadd -M 'M:{a-z}={A-Z}' -M 'r:|[-]=*' -- FOO-Bar; }; zle -C item .complete-word _item; bindkey '^I' item"#,
    );
    let mut t = Scripted::default();
    t.keys(b"pick f-b\t");
    assert_eq!(play(&mut s, &mut t, false).0, "pick fOO-bar ");
    eval(
        &mut s,
        r#"_item() { compadd -M 'L:|[nN][oO]= M:_= M:{A-Z}={a-z}' -- listbeep; }"#,
    );
    let mut t = Scripted::default();
    t.keys(b"pick NOList_Bee\t");
    assert_eq!(play(&mut s, &mut t, false).0, "pick NOList_Beep ");
    eval(
        &mut s,
        r#"_item() { compadd -M 'B:[nN][oO]= M:_=' -- list; }"#,
    );
    let mut t = Scripted::default();
    t.keys(b"pick no_no_li\t");
    assert_eq!(play(&mut s, &mut t, false).0, "pick no_no_list ");
}

#[test]
fn interrupt_character_dispatches_trap_in_raw_mode() {
    let mut s = session();
    eval(&mut s, "trap 'answer=handled' INT");
    let mut t = Scripted::default();
    t.keys(b"x\x03");
    play(&mut s, &mut t, false);
    assert_eq!(s.shell.get("answer").unwrap().scalar(), b"handled");
}

#[test]
fn completion_function_receives_context_and_filters_its_own_matches() {
    let mut s = session();
    eval(
        &mut s,
        r#"PREFIX=outer
    _fruit() { print "$words[1]|$CURRENT|$PREFIX|$SUFFIX"; [[ -after pick && -prefix '=' ]] || return 1; compset -P '='; compadd -M 'm:{a-z}={A-Z}' -- Apple Berry; }
    zle -C fruit .complete-word _fruit
    bindkey '^I' fruit"#,
    );
    let mut t = Scripted::default();
    t.keys(b"pick =ap\t");
    assert_eq!(play(&mut s, &mut t, false).0, "pick =Apple ");
    assert_eq!(output(&s, 1), "pick|2|=ap|\n");
    assert_eq!(s.shell.get("PREFIX").unwrap().scalar(), b"outer");
}

#[test]
fn completion_preserves_redirection_array_and_raw_argument_contexts() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        observe() {
            print -r -- "$compstate[context]|$compstate[redirect]|$compstate[parameter]|$PREFIX|$words[2]"
        }
        zle -C observe-word complete-word observe
        bindkey '^I' observe-word
    "#,
    );
    for keys in [
        b"for f in xs; do < file\x02\x02\x02\x02\x02\t".as_slice(),
        b"x=() files=(abc def\t",
        b"cmd \\2 \t",
    ] {
        let mut t = Scripted::default();
        t.keys(keys);
        play(&mut s, &mut t, false);
    }
    assert_eq!(
        output(&s, 1),
        "redirect|<|||\narray_value||files|def|def\ncommand||||\\2\n"
    );
}

#[test]
fn file_listing_sorts_literal_names_before_display_quoting() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        names=(bfoo '|foo' '\foo' '!foo' Afoo '~foo' '#foo')
        ZLS_COLORS='lc=[:rc=]:ec=;:fi=file'
        offer() {
            local -a quoted=("$names[@]" hidden) omit=(hid\*)
            compquote quoted
            compadd -Qlf -F omit -a quoted
            rows=$compstate[list_lines]
        }
        zle -C show-files list-choices offer
        bindkey '^I' show-files
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b": \t\r\x04");
    s.edit(&mut t).unwrap();
    let screen = String::from_utf8(t.output).unwrap().replace('\r', "");
    assert_eq!(s.shell.get("rows").unwrap().scalar(), b"7");
    let rows = [
        r"\!foo", r"\#foo", "Afoo", r"\\foo", "bfoo", r"\|foo", r"\~foo",
    ]
    .map(|s| format!("[file]{s};"))
    .join("\n");
    assert!(screen.contains(&rows), "{screen:?}");
}
#[test]
fn plugin_entry_points_from_the_sibling_checkouts() {
    let testdir = xtask::test_dir().canonicalize().unwrap();
    let forks = testdir.parent().unwrap().parent().unwrap();
    for (plugin, checks) in [
        (
            "zsh-autosuggestions",
            r#"
            _zsh_autosuggest_start &&
            (( $+functions[_zsh_autosuggest_bound_1_self-insert] )) &&
            print -s 'echo hello' && print -s 'echo help' &&
            _zsh_autosuggest_strategy_history 'echo he' &&
            [[ $suggestion == 'echo help' ]]"#,
        ),
        (
            "zsh-syntax-highlighting",
            r#"
            (( $+functions[_zsh_highlight_highlighter_main_paint] && $+widgets[zle-line-pre-redraw] )) &&
            [[ $preexec_functions == *_zsh_highlight_preexec_hook* ]]"#,
        ),
        (
            "zsh-completions",
            "[[ ${fpath[-1]:t} == src && -d ${fpath[-1]} ]]",
        ),
    ] {
        let entry = forks.join(plugin).join(format!("{plugin}.plugin.zsh"));
        if !entry.exists() {
            continue;
        }
        let mut s = session();
        s.shell.cwd = forks.into();
        eval(
            &mut s,
            &format!("setopt zle; zmodload zsh/zle; source {plugin}/{plugin}.plugin.zsh"),
        );
        eval(&mut s, checks);
        if plugin == "zsh-autosuggestions" {
            let (read, mut write) = platform::pipe().unwrap();
            write.write_all(b"echo hello").unwrap();
            drop(write);
            s.fds.insert(12, Some(Arc::new(read)));
            eval(
                &mut s,
                r#"receive_offer() { BUFFER='echo he'; _zsh_autosuggest_async_response "$@"; shown=$POSTDISPLAY; }; zle -F 12 receive_offer"#,
            );
            play(&mut s, &mut Scripted::default(), false);
            assert_eq!(s.shell.get("shown").unwrap().scalar(), b"llo");
            assert!(s.shell.fd_handlers.is_empty());
            eval(
                &mut s,
                r#"unset ZSH_AUTOSUGGEST_USE_ASYNC; save_suggestion() { shown=$POSTDISPLAY }; zle -N save_suggestion; bindkey '^Xq' save_suggestion"#,
            );
            let mut t = Scripted::default();
            t.keys(b"echo he");
            t.events.push_back(Input::Timeout);
            t.keys(b"\x18q");
            let _ = play(&mut s, &mut t, false);
            assert_eq!(
                s.shell.get("shown").unwrap_or_default().scalar(),
                b"lp",
                "{}",
                output(&s, 2)
            );
        }
        if plugin == "zsh-syntax-highlighting" {
            let mut t = Scripted::default();
            eval(&mut s, "PS1='> '");
            t.keys(b"print");
            t.events.push_back(Input::Timeout);
            t.keys(b"\x03\x04");
            s.edit(&mut t).unwrap();
            assert!(
                t.output.windows(5).any(|s| s == b"\x1b[32m"),
                "term={:?}, stderr={}",
                String::from_utf8_lossy(&t.output),
                output(&s, 2)
            );
        }
        assert_eq!(output(&s, 2), "", "{plugin}");
    }
}
#[test]
fn nobeep_silences_an_editor_error() {
    let mut s = session();
    for (option, expected) in [("setopt beep", true), ("setopt nobeep", false)] {
        eval(&mut s, option);
        let mut term = Scripted::default();
        eval(
            &mut s,
            "failed_widget() { return 1 }; zle -N failed_widget; bindkey x failed_widget",
        );
        term.keys(b"x\r");
        play(&mut s, &mut term, false);
        assert_eq!(term.output.contains(&7), expected);
    }
}

#[test]
fn editor_draws_shared_prompt_values_even_when_the_short_names_are_unset() {
    let mut s = session();
    eval(
        &mut s,
        "unset RPROMPT; print ${+RPS1}; unset PS1 PS2; PROMPT=L; PROMPT2=C; RPROMPT=R; RPROMPT2=S; print ${+RPS1} ${+RPS2}",
    );
    assert_eq!(output(&s, 1), "0\n0 0\n");
    assert_eq!(s.shell.prompts(false, 80, &s.fds), ("L".into(), "R".into()));
    assert_eq!(s.shell.prompts(true, 80, &s.fds), ("C".into(), "S".into()));
}

#[test]
fn prompt_substitution_and_percent_escapes_can_be_controlled_independently() {
    let mut s = session();
    eval(
        &mut s,
        r#"label=hello; PS1='$label "$(print ok)" %%'; setopt promptsubst"#,
    );
    assert_eq!(s.shell.prompts(false, 80, &s.fds).0, "hello \"ok\" %");
    eval(&mut s, "unsetopt promptpercent promptsubst");
    assert_eq!(
        s.shell.prompts(false, 80, &s.fds).0,
        "$label \"$(print ok)\" %%"
    );
}

#[test]
fn installed_compinit_registers_widgets_and_dispatches_a_completion_function() {
    let mut s = session();
    let root = xtask::test_dir().canonicalize().unwrap();
    let dir = root.parent().unwrap().join("Completion");
    let dir = dir
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .replace('\'', "'\\''");
    let tmp = tempdir().unwrap();
    s.shell.cwd = tmp.path().into();
    eval(
        &mut s,
        &format!(
            "ZDOTDIR=.; fpath=('{dir}' '{dir}/Base/Core' '{dir}/Base/Completer' '{dir}/Base/Utility' '{dir}/Zsh/Command' '{dir}/Zsh/Context' '{dir}/Zsh/Type' '{dir}/Unix/Type' '{dir}/Base/Type'); autoload -Uz compinit; compinit -D -C"
        ),
    );
    eval(
        &mut s,
        "_sample() { compadd amber azure }; compdef _sample sample",
    );
    let mut t = Scripted::default();
    t.keys(b"sample am\t");
    let line = play(&mut s, &mut t, false).0;
    let err = output(&s, 2);
    assert_eq!(line, "sample amber ", "{err}");
    assert_eq!(err, "");
    eval(
        &mut s,
        "_switches() { _arguments '--verbose[show details]' '--version[show version]' }; compdef _switches switches",
    );
    let mut t = Scripted::default();
    t.keys(b"switches --verb\t");
    assert_eq!(
        play(&mut s, &mut t, false).0,
        "switches --verbose ",
        "{}",
        output(&s, 2)
    );
    let mut t = Scripted::default();
    t.keys(b"command -p\t");
    assert_eq!(
        play(&mut s, &mut t, false).0,
        "command -p ",
        "{}",
        output(&s, 2)
    );
    assert_eq!(output(&s, 2), "");
    fs::write(tmp.path().join("fixture-note.txt"), b"").unwrap();
    eval(&mut s, "zeta_cmdprobe() { : }; zeta_varprobe=1");
    fs::write(tmp.path().join("two words.txt"), b"").unwrap();
    fs::create_dir_all(tmp.path().join("draft(v2)/chapter")).unwrap();
    eval(
        &mut s,
        r#"_pair() { _arguments '-p:first: :second' ':value:{compadd -Q - $opt_args[-p]}' }; compdef _pair pair"#,
    );

    for (keys, expected) in [
        (b"zeta_cmdp\t".as_slice(), "zeta_cmdprobe "),
        (b"print $zeta_varp\t", "print $zeta_varprobe "),
        (b"cat fixture-no\t", "cat fixture-note.txt "),
        (b"cat two\t", "cat two\\ words.txt "),
        (b"pair -p a:b \\1 \t", r"pair -p a:b \1 a\:b:\\1 "),
        (b"cd \"draft(v2)\t\t", "cd \"draft(v2)/chapter/"),
    ] {
        let mut t = Scripted::default();
        t.keys(keys);
        let got = play(&mut s, &mut t, false).0;
        assert_eq!(got, expected, "{}", output(&s, 2));
    }
    #[cfg(windows)]
    {
        fs::create_dir(tmp.path().join("subdir")).unwrap();
        fs::write(tmp.path().join("subdir/file.txt"), b"").unwrap();
        let mut t = Scripted::default();
        t.keys(b"cat subdir\\fil\t");
        assert_eq!(
            play(&mut s, &mut t, false).0,
            "cat subdir/file.txt ",
            "{}",
            output(&s, 2)
        );
    }
    assert_eq!(output(&s, 2), "");
    let plugins = root
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("zsh-completions");
    if plugins.is_dir() {
        s.shell.cwd = plugins;
        eval(
            &mut s,
            "source ./zsh-completions.plugin.zsh; autoload -Uz _hello; compdef _hello hello",
        );
        let mut t = Scripted::default();
        t.keys(b"hello --trad\t");
        assert_eq!(play(&mut s, &mut t, false).0, "hello --traditional ");
        assert_eq!(output(&s, 2), "");
    }
}
#[test]
fn user_widget_parameters_are_live_and_scoped() {
    let mut s = session();
    eval(
        &mut s,
        r#"BUFFER=outer
fix() {
 print -r -- "$BUFFER|$LBUFFER|$RBUFFER|$CURSOR|$MARK|$KEYS|$WIDGET|$LASTWIDGET|$NUMERIC|$PREBUFFER|$HISTNO"
 CURSOR=0
 LBUFFER='pre'
 zle forward-char
 RBUFFER='!'
 MARK=2
 print -r -- "$BUFFER|$CURSOR|$MARK"
}
zle -N edit fix
bindkey '^Xk' edit"#,
    );
    let mut t = Scripted::default();
    t.keys("a界b".as_bytes());
    t.keys(b"\x02\x18k");
    assert_eq!(play(&mut s, &mut t, false), ("prea!".into(), 4));
    assert_eq!(
        output(&s, 1),
        "a界b|a界|b|2|0|\x18k|edit|backward-char|||1\nprea!|4|2\n"
    );
    assert_eq!(s.shell.get("BUFFER").unwrap().scalar(), b"outer");
}
#[test]
fn bindkey_listing_can_be_sourced_again() {
    let mut s = session();
    eval(
        &mut s,
        r#"bindkey -N custom; bindkey -s -M custom '^X' '\x27^A\\\^\$'; bindkey -L -M custom"#,
    );
    let bindings = output(&s, 1);
    let original = s.shell.keymaps.get("custom").unwrap().clone();
    eval(&mut s, "bindkey -D custom; bindkey -N custom");
    eval(&mut s, &bindings);
    assert!(s.shell.keymaps.get("custom") == Some(&original));
}
#[test]
fn negative_numeric_argument_reverses_character_motion() {
    let mut s = session();
    eval(&mut s, "bindkey -e; bindkey '^X-' neg-argument");
    let mut t = Scripted::default();
    t.keys(b"abcd\x18-\x1b2\x06X");
    assert_eq!(play(&mut s, &mut t, false), ("abXcd".into(), 3));
}
#[test]
fn multibyte_key_rebind_and_remove() {
    let mut s = session();
    for (setup, expected) in [
        ("bindkey -s ホ bar", "bar"),
        ("bindkey -r ホ", "ホ"),
        ("bindkey ホ self-insert", "ホ"),
        ("bindkey -r ホ", "ホ"),
    ] {
        eval(&mut s, setup);
        let mut t = Scripted::default();
        t.keys("ホ".as_bytes());
        assert_eq!(
            play(&mut s, &mut t, false),
            (expected.to_owned(), expected.chars().count())
        );
    }
}
#[test]
fn right_prompt_stays_in_place_until_resize() {
    let mut t = Scripted::default();
    let mut display = Display::default();
    display
        .draw(&mut t, ("> ", "right"), &['a'], 1, "", &[])
        .unwrap();
    t.output.clear();
    display
        .draw(&mut t, ("> ", "right"), &['b'], 1, "", &[])
        .unwrap();
    assert!(!String::from_utf8_lossy(&t.output).contains("right"));
    t.size = Some((4, 2));
    display
        .draw(&mut t, ("> ", "right"), &['b', '界'], 2, "", &[])
        .unwrap();
    assert_eq!(display.at, (1, 2));
    assert!(!String::from_utf8_lossy(&t.output).contains("right"));
}
#[test]
fn ambiguous_binding_times_out_and_replays_unmatched_input() {
    let mut s = session();
    eval(
        &mut s,
        r#"bindkey -s aa GOOD
bindkey -s a Z"#,
    );
    let mut t = Scripted::default();
    t.keys(b"a");
    t.events.push_back(Input::Timeout);
    t.keys(b"aaab");
    assert_eq!(play(&mut s, &mut t, false).0, "ZGOODZb");
    assert!(t.waits.contains(&Some(Duration::from_millis(20))));
}
#[test]
fn paste_is_literal_and_one_undo_record() {
    let mut s = session();
    eval(&mut s, "bindkey '^Xy' redo");
    let mut t = Scripted::default();
    t.keys("a\x1b[200~界\r\n\x03\x1b[D\x1b[201~\x1f\x18y".as_bytes());
    assert_eq!(play(&mut s, &mut t, false), ("a界\n\x03\x1b[D".into(), 7));
}
#[test]
fn history_search_abort_and_draft_round_trip() {
    let mut s = session();
    eval(&mut s, "print -s print old; print -s print new");
    let mut t = Scripted::default();
    t.keys(b"draft\x12old\x07\x10\x0e");
    assert_eq!(play(&mut s, &mut t, false).0, "draft");
    let mut t = Scripted::default();
    t.keys(b"\x12old");
    assert_eq!(play(&mut s, &mut t, false), ("print old".into(), 6));
}
#[test]
fn wordchars_kill_ring_and_yank_pop() {
    let mut s = session();
    eval(&mut s, "WORDCHARS=''");
    let mut t = Scripted::default();
    t.keys(b"a-b\x17X\x17\x19\x1by");
    assert_eq!(play(&mut s, &mut t, false).0, "a-b");
}
#[test]
fn session_continues_recalls_and_restores_terminal_on_errors() {
    let mut s = session();
    eval(&mut s, "setopt histverify; PS2=more");
    let mut t = Scripted::default();
    t.keys(b"print 'one\rtwo'\r!!\r\r\x04");
    s.edit(&mut t).unwrap();
    assert!(!t.raw);
    assert!(t.entries >= 5);
    assert_eq!(output(&s, 1), "one\ntwo\none\ntwo\n");
    assert_eq!(output(&s, 2), "");
    assert!(String::from_utf8_lossy(&t.output).contains("more"));
    t.fail = true;
    assert!(s.edit(&mut t).is_err());
    assert!(!t.raw);
    assert!(s.shell.editor.is_none());
}
#[test]
fn startup_rereads_zdotdir_and_skips_rc_for_scripts() {
    let d = tempdir().unwrap();
    fs::create_dir(d.path().join("next")).unwrap();
    fs::write(d.path().join(".zshenv"), "ZDOTDIR=next; marker=env").unwrap();
    fs::write(
        d.path().join("next/.zshrc"),
        "marker+=rc; bindkey -v; HISTFILE=history",
    )
    .unwrap();
    let mut s = session();
    s.shell.cwd = d.path().to_owned();
    eval(&mut s, "ZDOTDIR=.");
    s.shell.startup(&mut s.fds).unwrap();
    assert_eq!(s.shell.get("marker").unwrap().scalar(), b"envrc");
    assert!(std::ptr::eq(
        s.shell.keymaps.get("main").unwrap(),
        s.shell.keymaps.get("viins").unwrap()
    ));
    s.shell.options.remove_id(opt!("interactive"));
    eval(&mut s, "ZDOTDIR=.");
    s.shell.startup(&mut s.fds).unwrap();
    assert_eq!(s.shell.get("marker").unwrap().scalar(), b"env");
    eval(&mut s, "marker=skip; setopt norcs");
    s.shell.startup(&mut s.fds).unwrap();
    assert_eq!(s.shell.get("marker").unwrap().scalar(), b"skip");
}
#[test]
fn prompts_expand_nested_conditions_and_styles() {
    let p = Prompt {
        cwd: "/work/a",
        home: "/work",
        user: "user",
        host: "host.domain",
        status: 7,
        psvar: vec![b"x".to_vec()],
        level: 2,
        ..Default::default()
    };
    assert_eq!(
        p.expand("%B%n@%m%b %~ %# %(7?.%F{red}%?%f.%(?.ok.fail)) %%"),
        "\x1b[1muser@host\x1b[22m ~/a % \x1b[31m7\x1b[39m %"
    );
    assert_eq!(p.expand("%(?.ok.%(1~.+.-))"), "+");
    assert_eq!(
        p.expand("%(2L.%(1V.y.n).n) %F{#01ab03}x%f"),
        "y \x1b[38;2;1;171;3mx\x1b[39m"
    );
}
#[test]
fn widget_refresh_paints_before_the_widget_replaces_the_buffer() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        report() {
            BUFFER=intermediate
            zle clear-screen
            zle -R
            print -rn -- '<painted>'
            zle -R
            print -rn -- '<unchanged>'
            BUFFER=finished
        }
        zle -N report
        bindkey '^T' report
        "#,
    );
    let mut t = Scripted {
        direct: true,
        transcript: Some(platform::file(&s.fds, 1).unwrap().try_clone().unwrap()),
        ..Default::default()
    };
    t.keys(b"\x14\x03\x04");
    s.edit(&mut t).unwrap();
    let transcript = output(&s, 1);
    let (before, after) = transcript.split_once("<painted><unchanged>").unwrap();
    let (_, cleared) = before.split_once("\x1b[2J").unwrap();
    assert!(cleared.contains("intermediate"));
    assert!(after.contains("finished"));
    assert_eq!(transcript.matches("\x1b[2J").count(), 1);
}
#[test]
fn widget_refresh_paints_a_temporary_region_before_read() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        flash() {
            BUFFER=abc
            region_highlight=('0 3 bg=magenta,fg=white,bold,memo=temporary')
            zle -R
            read -k -t 1 'key?<reading>'
            region_highlight=()
        }
        zle -N flash
        bindkey '^T' flash
        "#,
    );
    let mut t = Scripted {
        transcript: Some(platform::file(&s.fds, 2).unwrap().try_clone().unwrap()),
        ..Default::default()
    };
    t.keys(b"\x14\x03\x04");
    s.edit(&mut t).unwrap();
    let transcript = output(&s, 2);
    let (before, after) = transcript.split_once("<reading>").unwrap();
    assert!(before.contains("\x1b[45;37;1ma"));
    assert!(!after.contains("\x1b[45;37;1m"));
}

// Drive the bound widgets and read region_highlight while ZLE is active.
// ^G also snapshots intermediate edits (e.g. undo before redo).
fn check_highlight(setup: &str, keys: &[u8], expected: &str) {
    let mut s = session();
    eval(
        &mut s,
        &format!(
            r#"prepare() {{ {setup} }}
            snapshot() {{ print -r -- "$BUFFER|${{(j:|:)region_highlight}}" }}
            zle -N prepare
            zle -N snapshot
            bindkey '^T' prepare
            bindkey '^G' snapshot
            bindkey '^D' delete-char
            bindkey '^U' backward-kill-line
            bindkey '^R' redo"#
        ),
    );
    let mut term = Scripted::default();
    term.keys(b"\x14");
    term.keys(keys);
    term.keys(b"\x07\r");
    play(&mut s, &mut term, false);
    assert_eq!(output(&s, 1), expected);
}

#[test]
fn highlight_self_insert_moves_the_end_and_preserves_memo() {
    // spaceinline, zle_utils.c:833-840. The end at the cursor is inclusive for shifting.
    check_highlight(
        "BUFFER=e; CURSOR=1; region_highlight=('0 1 fg=red' 'P1 3 bold  memo=token')",
        b"c",
        "ec|0 2 fg=red|P2 4 bold  memo=token\n",
    );
}

#[test]
fn highlight_insert_at_a_repeated_character_uses_the_cursor() {
    // spaceinline, zle_utils.c:833-840, opens space at 2 even though the suffix also starts with l.
    check_highlight(
        "BUFFER=hel; CURSOR=2; region_highlight=('2 3 underline')",
        b"l",
        "hell|3 4 underline\n",
    );
}

#[test]
fn highlight_delete_char_and_backward_delete_char_clamp_at_the_cut() {
    // shiftchars, zle_utils.c:897-912. Delete [2,3) in both directions. Cover regions
    // before, ending at, straddling, starting at, inside and after that cut.
    for (cursor, key) in [(2, 0x04), (3, 0x08)] {
        check_highlight(
            &format!(
                "BUFFER=abcde; CURSOR={cursor}; region_highlight=(\
                 '0 1 bold' '1 2 bold' '1 4 bold' '2 4 bold' 'P2 3 bold' '3 5 bold')"
            ),
            &[key],
            "abde|0 1 bold|1 2 bold|1 3 bold|2 3 bold|P2 2 bold|2 4 bold\n",
        );
    }
}

#[test]
fn highlight_backward_kill_line_collapses_only_the_deleted_prefix() {
    // shiftchars, zle_utils.c:897-912. ^U deletes [0,3) and leaves the tail in the buffer.
    check_highlight(
        "BUFFER=abcde; CURSOR=3; region_highlight=('0 2 bold' 'P2 5 fg=red')",
        b"\x15",
        "de|0 0 bold|P0 2 fg=red\n",
    );
}

#[test]
fn highlight_yank_opens_space_for_the_whole_cut_buffer() {
    // spaceinline, zle_utils.c:833-840. Insert a saved two-character prefix at column one.
    check_highlight(
        "BUFFER=xy; CURSOR=2; zle backward-kill-line
         BUFFER=ab; CURSOR=1; region_highlight=('0 1 bold' '1 2 underline')",
        b"\x19",
        "axyb|0 3 bold|3 4 underline\n",
    );
}

#[test]
fn highlight_replacement_deletes_then_inserts_at_the_same_point() {
    // quoteregion uses foredel then spaceinline (zle_utils.c:897-912, 833-840).
    // Both endpoints in [1,3) collapse to 1 before the four quoted characters are inserted.
    check_highlight(
        "BUFFER=abcd; CURSOR=1; MARK=3; region_highlight=('1 2 bold'); zle quote-region",
        b"",
        "a'bc'd|5 5 bold\n",
    );
}

#[test]
fn highlight_committed_completion_moves_the_end_of_the_replaced_word() {
    // do_single uses foredel and instmatch (shiftchars and spaceinline, zle_utils.c:897-912, 833-840).
    check_highlight(
        "item() { compadd -- home }; zle -C item complete-word item
         BUFFER=': ho'; CURSOR=4; region_highlight=('0 4 bold'); zle item",
        b"",
        ": home |0 7 bold\n",
    );
}

#[test]
fn highlight_overwrite_moves_offsets_only_when_it_opens_space() {
    // doinsert calls spaceinline (zle_utils.c:833-840) only for additional positions.
    check_highlight(
        "BUFFER=abc; CURSOR=1; region_highlight=('2 3 bold'); zle overwrite-mode",
        b"xy\x07z",
        "axy|2 3 bold\naxyz|2 4 bold\n",
    );
}

#[test]
fn highlight_moves_on_undo_and_redo() {
    // unapplychange/applychange use shiftchars and spaceinline (zle_utils.c:897-912, 833-840).
    check_highlight(
        "BUFFER=ab; CURSOR=1; region_highlight=('1 2 fg=red')",
        b"x\x07\x1f\x07\x12",
        "axb|2 3 fg=red\nab|1 2 fg=red\naxb|2 3 fg=red\n",
    );
}

#[test]
fn highlight_buffer_assignments_preserve_offsets_before_the_next_edit() {
    // set_lbuffer/set_rbuffer/setline skip shiftchars (zle_utils.c:897-912).
    // Only the final insertion at zero applies spaceinline (zle_utils.c:833-840).
    check_highlight(
        "BUFFER=abcd; CURSOR=2; region_highlight=('P1 3 underline')
         LBUFFER=''; snapshot; RBUFFER=xyz; snapshot; BUFFER=ab; snapshot",
        b"z",
        "cd|P1 3 underline\nxyz|P1 3 underline\nab|P1 3 underline\nzab|P2 4 underline\n",
    );
}

#[test]
fn highlight_counts_unicode_characters_on_paste_and_insert() {
    // spaceinline, zle_utils.c:833-840, counts wide-line elements, including a combining mark.
    check_highlight(
        "BUFFER=é; CURSOR=1; region_highlight=('P0 1 fg=red memo=token')",
        "\x1b[200~界\x1b[201~\x07\u{301}".as_bytes(),
        "é界|P0 2 fg=red memo=token\né界\u{301}|P0 3 fg=red memo=token\n",
    );
}

#[test]
fn highlight_first_widget_paint_colours_the_key_and_the_second_writes_nothing() {
    // spaceinline, zle_utils.c:833-840. Autosuggest refreshes before the highlighter
    // reinstalls its region. Both paints should already agree on the colour of 'c'.
    let mut s = session();
    eval(
        &mut s,
        r#"
        prepare() { BUFFER=e; CURSOR=1; region_highlight=('P0 1 fg=red,bold memo=token') }
        modify() {
            zle .self-insert
            print -rn -- '<first>'
            zle -R
            print -rn -- '<second>'
            region_highlight=('P0 2 fg=red,bold memo=token')
            zle -R
            print -rn -- '<end>'
        }
        zle -N prepare
        zle -N modify
        bindkey '^T' prepare
        bindkey c modify
        "#,
    );
    let mut term = Scripted {
        direct: true,
        transcript: Some(platform::file(&s.fds, 1).unwrap().try_clone().unwrap()),
        ..Default::default()
    };
    term.keys(b"\x14c\x03\x04");
    s.edit(&mut term).unwrap();
    let transcript = output(&s, 1);
    let (_, paints) = transcript.split_once("<first>").unwrap();
    let (first, rest) = paints.split_once("<second>").unwrap();
    assert!(first.contains("\x1b[31;1mc"), "{first:?}");
    assert_eq!(rest.split_once("<end>").unwrap().0, "");
}

#[test]
fn colored_prompt_is_not_repainted_when_highlighted_input_grows() {
    let mut term = Scripted::default();
    let mut d = Display::default();
    let regions = [Region::parse(b"0 3 bg=magenta,fg=white,bold")];
    let prompt = "\x1b[32mgreen\x1b[39m ";
    d.draw(&mut term, (prompt, ""), &['x'], 1, "", &regions)
        .unwrap();
    assert!(String::from_utf8_lossy(&term.output).contains("\x1b[45;37;1mx"));
    term.output.clear();
    d.draw(&mut term, (prompt, ""), &['x', 'y'], 2, "", &regions)
        .unwrap();
    let out = String::from_utf8_lossy(&term.output);
    assert!(out.contains('y') && !out.contains("green") && !out.contains('x'));
    let right = "\x1b[34mright\x1b[39m";
    d.draw(&mut term, (prompt, right), &['x', 'y'], 2, "", &regions)
        .unwrap();
    term.output.clear();
    d.draw(&mut term, (prompt, right), &['x', 'z'], 2, "", &regions)
        .unwrap();
    let out = String::from_utf8_lossy(&term.output);
    assert!(out.contains('z') && !out.contains("right") && !out.contains("green"));
}

#[test]
fn refresh_only_writes_changed_cells_and_places_wide_cursor() {
    let mut t = Scripted::default();
    let mut d = Display::default();
    let buf: Vec<_> = "界ab\nx".chars().collect();
    d.draw(&mut t, ("> ", ""), &buf, 1, "", &[]).unwrap();
    assert_eq!(d.at, (0, 4));
    t.output.clear();
    d.draw(&mut t, ("> ", ""), &buf, 1, "", &[]).unwrap();
    assert!(t.output.is_empty());
    let mut buf = buf;
    buf.push('y');
    d.draw(&mut t, ("> ", ""), &buf, buf.len(), "", &[])
        .unwrap();
    assert!(!String::from_utf8_lossy(&t.output).contains("界"));
    assert_eq!(d.at, (1, 2));
    let mut right = Display::default();
    t.output.clear();
    right.draw(&mut t, ("L", "R"), &[], 0, "", &[]).unwrap();
    assert!(String::from_utf8_lossy(&t.output).contains('R'));
    assert_eq!(right.at, (0, 1));
}

// Run the fork's actual keystrokes and expected BUFFER/CURSOR/BEEP records.
// zpty_run evaluates setup in the session. Each zletest argument is a burst,
// with a key timeout between bursts, as in the upstream comptest driver.
fn upstream(suite: &str, titles: &[&str], vi: bool, setup: &str) {
    let contents = fs::read_to_string(xtask::test_dir().join(suite)).unwrap();
    let lines: Vec<_> = contents.lines().collect();
    let all: Vec<_> = lines.iter().filter_map(|s| s.strip_prefix("0:")).collect();
    let titles = if titles.is_empty() {
        all.as_slice()
    } else {
        titles
    };
    let mut differences = vec![];
    for title in titles {
        let end = lines
            .iter()
            .position(|s| s.strip_prefix("0:") == Some(title))
            .unwrap();
        let start = lines[..end]
            .iter()
            .rposition(|s| s.is_empty())
            .map_or(0, |i| i + 1);
        let mut expected = Vec::new();
        for line in &lines[end + 1..] {
            if let Some(v) = line.strip_prefix('>') {
                expected.push(v);
            } else if !line.starts_with('#') {
                break;
            }
        }
        let mut s = session();
        eval(&mut s, if vi { "bindkey -v" } else { "bindkey -e" });
        if !setup.is_empty() {
            eval(&mut s, setup);
        }
        let mut seen = Vec::new();
        let mut driver = session();
        eval(
            &mut driver,
            r#"actions=(); ZSH_TEST_LANG=C.UTF-8; ZTST_fd=2
zpty_run() { actions+=(run 1 "$1"); }
zletest() { actions+=(edit "$#" "$@"); }"#,
        );
        let source = lines[start..end]
            .iter()
            .filter(|s| !s.starts_with('#'))
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        eval(&mut driver, &source);
        let Data::Array(actions) = driver.shell.get("actions").unwrap() else {
            panic!()
        };
        let mut actions = actions.iter();
        while let Some(action) = actions.next() {
            let n = std::str::from_utf8(actions.next().unwrap())
                .unwrap()
                .parse::<usize>()
                .unwrap();
            if action == b"run" {
                eval(
                    &mut s,
                    std::str::from_utf8(actions.next().unwrap()).unwrap(),
                );
            } else {
                let mut t = Scripted::default();
                for key in actions.by_ref().take(n) {
                    t.keys(key);
                    t.events.push_back(Input::Timeout);
                }
                t.keys(b"\r");
                let (text, cursor) = play(&mut s, &mut t, vi);
                let beeps = t.output.iter().filter(|b| **b == 7).count();
                if beeps != 0 {
                    seen.push(format!("BEEP: {beeps}"));
                }
                seen.extend(format!("BUFFER: {text}").split('\n').map(str::to_owned));
                seen.push(format!("CURSOR: {cursor}"));
            }
        }
        if seen != expected {
            differences.push(format!("{title}: got {seen:?}, expected {expected:?}"));
        }
    }
    assert!(
        differences.is_empty(),
        "{suite}\n{}",
        differences.join("\n")
    );
}
#[test]
fn upstream_x01_undo() {
    upstream(
        "X01zleemacs.ztst",
        &["Undo history line changes"],
        false,
        "",
    );
}
#[test]
fn upstream_x02_vi() {
    upstream(
        "X02zlevi.ztst",
        &[],
        true,
        "bindkey -a '^P' yank-pop; bindkey -a '^K' redo; bindkey '^Y' redo; bindkey '^_' undo",
    );
}
#[test]
fn upstream_x03_sequences() {
    upstream(
        "X03zlebindkey.ztst",
        &[
            "bindkey -s",
            "bindkey with multiple definitions associated with prefix",
            "binding to CSI introduction is not used if a full sequence arrives",
            "binding to longer prefix of a CSI sequence is used",
            "use prefix binding where we don't have a CSI sequence",
            "history expansion of failed command substitution using magic-space binding",
        ],
        false,
        "",
    );
}
#[test]
fn upstream_x08_search() {
    upstream(
        "X08isearch.ztst",
        &[],
        false,
        r#"setopt extendedglob
d4() { zle history-incremental-search-backward d4; }
zle -N d4
bindkey '\ed' d4
bindkey -a / history-incremental-search-backward
bindkey '^Xr' history-incremental-pattern-search-backward
bindkey '^Xs' history-incremental-pattern-search-forward
bindkey -M isearch '^^' accept-search
bindkey -M isearch '^\\' vi-repeat-search
bindkey -M isearch '^?' vi-rev-repeat-search
print -s r__R
print -s $'cont\C-rol'
for s in twin intw E5F6 twin c3d4 a1b2 a1 b2; do print -s $s; done"#,
    );
}

#[test]
fn anchored_completion_keeps_common_suffix_and_reports_character_positions() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        _packages() {
            compadd -M 'r:|[.-]=**' -- libé-2.pkg libé-extra-2.pkg
            positions=$compstate[insert_positions]
        }
        zle -C packages complete-word _packages
        bindkey '^I' packages
    "#,
    );
    let mut t = Scripted::default();
    t.keys(": libé-2\t".as_bytes());
    assert_eq!(play(&mut s, &mut t, false), (": libé-2.pkg".into(), 6));
    assert_eq!(s.shell.get("positions").unwrap().scalar(), b"6:12");
    eval(
        &mut s,
        "_packages() { compadd -M 'r:|[.-]=**' -- notes-paper.pdf }",
    );
    let mut t = Scripted::default();
    t.keys(b": ndf\x02\x02\t");
    assert_eq!(play(&mut s, &mut t, false).0, ": notes-paper.pdf ");
}

#[test]
fn a_second_tab_lists_the_original_case_variants_at_the_split_cursor() {
    let mut s = session();
    eval(
        &mut s,
        r#"
        _codes() {
            compadd -M 'm:{a-zA-Z}={A-Za-z}' -- XYZ Xyz xyz
            print -r -- $compstate[insert_positions]
        }
        zle -C codes complete-word _codes
        bindkey '^I' codes
    "#,
    );
    let mut t = Scripted::default();
    t.keys(b": xY\t\t");
    assert_eq!(play(&mut s, &mut t, false), (": xYZ".into(), 3));
    assert_eq!(output(&s, 1), "3:5\n3:5\n");
}

#[test]
fn transferable_widget_writer_evaluates_on_the_editor_thread() {
    let mut session = session();
    let owner = std::thread::current().id();
    let mut term = Scripted {
        direct: true,
        ..Default::default()
    };
    session
        .shell
        .with_refresh(
            |shell| {
                assert!(matches!(shell.widget_refresh, Some(Refresh::Direct(_))));
                assert_eq!(std::thread::current().id(), owner);
                Ok(0)
            },
            &mut term,
            |_, _| Ok(()),
        )
        .unwrap();
}

#[cfg(windows)]
#[test]
fn queued_input_refills_standby_while_an_fd_handler_is_pending() {
    let mut session = session();
    session.fds.clear();
    let (reader, _writer) = platform::pipe().unwrap();
    session.fds.insert(17, Some(Arc::new(reader)));
    session
        .shell
        .fd_handlers
        .insert(17, (b"callback".to_vec(), false));
    session.shell.owns_process = true;
    session.shell.worker = Some("unused".into());
    // Fail encoding before the launch syscall.
    session.shell.automatic_fpath =
        Arc::new(std::collections::HashSet::from([std::path::PathBuf::from(
            "invalid\"component",
        )]));
    let mut term = Scripted::default();
    term.keys(b"x\r");
    assert_eq!(play(&mut session, &mut term, false).0, "x");
    assert!(!session.shell.standby.is_empty());
}

#[cfg(windows)]
#[test]
fn cold_request_completes_while_standby_launch_is_blocked() {
    use std::sync::{Mutex, mpsc};
    let mut session = session();
    session.fds.clear();
    let sh = &mut session.shell;
    sh.editor = Some(crate::Shared::new(Editor::new(
        "",
        "",
        1,
        Memory::default(),
        false,
        false,
    )));
    sh.owns_process = true;
    sh.worker = Some("unused".into());
    let editor = std::thread::current().id();
    let (started, entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let (finished, order) = mpsc::channel();
    sh.environment.worker_probe = Some(Arc::new(move |args, _, fds, _, _| {
        assert_ne!(std::thread::current().id(), editor);
        if args[1] == "11" {
            started.send(()).unwrap();
            let _ = released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
            let _ = finished.send("standby");
        } else {
            finished.send("cold").unwrap();
            platform::file(fds, 1)
                .unwrap()
                .write_all(b"fallback")
                .unwrap();
        }
        Err(io::Error::other("simulated launch failure"))
    }));
    sh.prepare_substitution(&session.fds);
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let mut pipe = sh.substitution_reader(b":", &session.fds).unwrap();
    let mut output = Vec::new();
    pipe.read_to_end(&mut output).unwrap();
    assert_eq!(output, b"fallback");
    assert_eq!(order.recv().unwrap(), "cold");
    release.send(()).unwrap();
}

#[test]
fn widgets_observe_terminal_and_pushed_input_separately() {
    let mut s = session();
    eval(
        &mut s,
        r#"sample() { counts+=("$PENDING,$KEYS_QUEUED_COUNT"); zle .self-insert; }; zle -N sample; bindkey x sample; bindkey -s q xx"#,
    );
    let mut t = Scripted::default();
    t.keys(b"qx\r");
    assert_eq!(play(&mut s, &mut t, false).0, "xxx");
    assert_eq!(
        s.shell.get("counts").unwrap().fields(),
        [b"2,1".to_vec(), b"2,0".to_vec(), b"1,0".to_vec()]
    );
}

#[cfg(windows)]
#[test]
fn first_paint_precedes_standby_preparation() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut s = session();
    s.fds.clear();
    s.shell.worker = Some("simulated".into());
    s.shell.owns_process = true;
    let painted = Arc::new(AtomicBool::new(false));
    let seen = painted.clone();
    let (tx, observed) = std::sync::mpsc::channel();
    s.shell.environment.worker_probe = Some(Arc::new(move |_, _, _, _, _| {
        tx.send(seen.load(Ordering::Acquire)).unwrap();
        Err(io::Error::other("simulated"))
    }));
    let mut t = Scripted {
        on_paint: Some(Box::new(move || painted.store(true, Ordering::Release))),
        ..Default::default()
    };
    t.keys(b":\r:\r\x04");
    s.edit(&mut t).unwrap();
    assert!(t.entries >= 3);
    assert!(observed.recv_timeout(Duration::from_secs(5)).unwrap());
}

#[test]
fn user_bindings_can_continue_past_an_interrupted_csi() {
    let mut s = session();
    eval(
        &mut s,
        r#"bindkey -e; bindkey -s '^[[^X^Y' first; bindkey -s '^[[^Xab' second"#,
    );
    let mut t = Scripted::default();
    t.keys(b"\x1b[\x18\x19\x1b[\x18ab\r");
    assert_eq!(play(&mut s, &mut t, false).0, "firstsecond");
}

#[test]
fn csi_followed_immediately_by_the_finish_widget() {
    let mut s = session();
    eval(
        &mut s,
        r#"bindkey -e; bindkey -s '\e[' altbracket; bindkey '^Zz' accept-line; ZBEEP='<BEEP>'; unsetopt beep"#,
    );
    for (keys, expected, rings) in [
        (b"$\x01\x1b[17~\x1az".as_slice(), "$", 1),
        (b"$\x01\x1b[177\x1az".as_slice(), "altbracket177$", 0),
    ] {
        let mut t = Scripted::default();
        t.keys(keys);
        assert_eq!(play(&mut s, &mut t, false).0, expected);
        assert_eq!(
            t.output.windows(6).filter(|s| *s == b"<BEEP>").count(),
            rings
        );
    }
}

#[test]
fn csi_binding_longer_than_the_sequence_runs() {
    let mut s = session();
    eval(&mut s, r#"bindkey -e; bindkey -s '^[[Qx' hello"#);
    let mut t = Scripted::default();
    t.keys(b"\x1b[Qx\r");
    assert_eq!(play(&mut s, &mut t, false).0, "hello");
    let mut t = Scripted::default();
    t.keys(b"\x1b[Qy!\r");
    assert_eq!(play(&mut s, &mut t, false).0, "y!");
}

#[test]
fn csi_binding_arrow_resolves_at_once() {
    let maps = Keymaps::default();
    let map = maps.get("main").unwrap();
    let mut decoder = Decoder::default();
    let mut t = Scripted::default();
    t.keys(b"\x1b[A");
    t.events.push_back(Input::Timeout);
    let key = decoder
        .key(&mut t, map, None, Some(Duration::from_millis(20)), None)
        .unwrap();
    let Key::Bound(seq, Binding::Widget(widget)) = key else {
        panic!("arrow");
    };
    assert_eq!(seq, b"\x1b[A");
    assert_eq!(widget, "up-line-or-history");
    assert_eq!(decoder.queued(), 0);
    assert!(matches!(t.events.front(), Some(Input::Timeout)));
    assert_eq!(t.waits.len(), 3);
    let mut s = session();
    eval(&mut s, "print -s kept");
    let mut t = Scripted::default();
    t.keys(b"\x1b[Ax\r");
    assert_eq!(play(&mut s, &mut t, false).0, "keptx");
}

#[test]
fn csi_binding_prefix_times_out_to_the_shorter() {
    let mut s = session();
    eval(
        &mut s,
        r#"bindkey -e; bindkey -s '\e[' short; bindkey -s '^[[Qx' hello"#,
    );
    let mut t = Scripted::default();
    t.keys(b"\x1b[Q");
    t.events.push_back(Input::Timeout);
    t.keys(b"!\r");
    assert_eq!(play(&mut s, &mut t, false).0, "shortQ!");
    assert!(t.waits.contains(&Some(Duration::from_millis(20))));
    let mut t = Scripted::default();
    t.keys(b"\x1b[Qx\r");
    assert_eq!(play(&mut s, &mut t, false).0, "hello");
}
