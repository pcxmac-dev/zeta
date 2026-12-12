use super::*;
use std::{
    fs,
    io::{Read, Seek},
};
use tempfile::{tempdir, tempfile};

#[test]
fn function_copies_keep_their_tree_until_the_last_name_is_removed() {
    let dir = tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    let tree = |sh: &Shell<'_>, name: &[u8]| match &sh.functions[name].kind {
        functions::FunctionKind::Defined(d) => Arc::downgrade(d.tree().unwrap()),
        _ => panic!("expected a definition"),
    };
    sh.evaluate(b"f() { return 3; }; functions -c f g", "test", &fds)
        .unwrap();
    let original = tree(sh, b"f");
    assert!(original.ptr_eq(&tree(sh, b"g")));
    assert_eq!(sh.evaluate(b"f; f", "test", &fds).unwrap(), 3);
    assert!(original.ptr_eq(&tree(sh, b"f")));
    sh.evaluate(b"f() { return 4; }; unfunction g", "test", &fds)
        .unwrap();
    assert!(original.upgrade().is_none());
    assert_eq!(sh.evaluate(b"f", "test", &fds).unwrap(), 4);
}

#[test]
fn autoload_compiles_once_until_the_name_is_removed() {
    let dir = tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    let file = dir.path().join("sample");
    fs::write(&file, "return 3").unwrap();
    assert_eq!(
        sh.evaluate(b"fpath=(.); autoload -Uz sample; sample", "test", &fds)
            .unwrap(),
        3
    );
    fs::write(&file, "return 7").unwrap();
    assert_eq!(sh.evaluate(b"sample", "test", &fds).unwrap(), 3);
    assert_eq!(
        sh.evaluate(
            b"unfunction sample; autoload -Uz sample; sample",
            "test",
            &fds
        )
        .unwrap(),
        7
    );
}

#[test]
fn nested_scripts_reuse_the_callers_unmodified_bindings() {
    let dir = tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let shell = &mut session.shell;
    shell
        .evaluate(b"untouched=payload; f() { changed=yes; }", "setup", &fds)
        .unwrap();
    let storage = |sh: &Shell<'_>| match &sh.variables["untouched"].data {
        Data::Scalar(v) => v.as_ptr(),
        _ => unreachable!(),
    };
    let before = storage(shell);
    shell.evaluate(b"f", "test", &fds).unwrap();
    assert_eq!(before, storage(shell));
    assert_eq!(shell.get("changed").unwrap().scalar(), b"yes");
}

#[test]
fn history_pattern_selects_the_newest_matching_entry() {
    expect(
        r#"zmodload zsh/parameter; print -rs -- 'echo one'; print -rs -- 'echo two'
        print -r -- "${history[(r)echo *]}" "${history[(r)missing]:-absent}""#,
        0,
        "echo two absent\n",
    );
}

#[test]
fn rc_path_uniqueness_and_alias_printing() {
    expect(
        "typeset -U path fpath; path=(a a b); fpath=(c c d); print $path / $fpath; alias ll='ls -lh'; alias ll",
        0,
        "a b / c d\nll='ls -lh'\n",
    );
    assert!(
        eval("print -r -- a=[]")
            .2
            .contains("no matches found: a=[]")
    );
}
#[test]
fn prompt_flag_formats_truncation_colors_dates_and_depth() {
    expect(
        "TZ=UTC; strftime '%B %-d %Z' 0; psvar=(one two); print -P '%-1v/%0v'",
        0,
        "January 1 UTC\ntwo/one\n",
    );
    expect(
        r#"a='%10<...<truncated at 10%<< %4>..>abcdef'; print -r -- ${(%)a}
        f() { a='%e %j %Uu%u %K{green}g%k'; print -r -- ${(%)a}; }; f
        a='%D{%Y-%m-%d}'; [[ ${(%)a} == [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] ]]"#,
        0,
        "...d at 10 ab..\n1 0 \x1b[4mu\x1b[24m \x1b[42mg\x1b[49m\n",
    );
}

#[cfg(windows)]
#[test]
fn windows_profile_and_login_names_supply_shell_defaults() {
    let mut env = platform::Environment::inherited();
    for key in ["HOME", "USER", "LOGNAME"] {
        env.remove(key);
    }
    env.set("USERPROFILE", r"D:\profiles\test".as_ref());
    env.set("USERNAME", "test".as_ref());
    let shell = runtime_from_environment("zsh", std::env::current_dir().unwrap(), &[], env);
    let (_, out, err) = eval_in("print -r -- $HOME $USER $LOGNAME", shell);
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("D:/profiles/test test test\n", "")
    );
}

#[test]
fn inherited_function_path_uses_the_native_separator() {
    let mut env = platform::Environment::inherited();
    env.remove("FPATH");
    let dirs = std::env::join_paths(["site", "functions"]).unwrap();
    env.set("fpath", &dirs);
    let shell = runtime_from_environment("zsh", std::env::current_dir().unwrap(), &[], env);
    let (_, out, err) = eval_in("print -l -- \"${fpath[@]}\"", shell);
    assert_eq!((out.as_str(), err.as_str()), ("site\nfunctions\n", ""));
}

#[test]
fn emulate_local_keeps_debug_traps_inside_the_call() {
    expect(
        "f() { emulate -L zsh; [[ -o localtraps && -o localpatterns ]] && print local; trap 'print leak' ZERR; }; f; false; :",
        0,
        "local\n",
    );
}

#[test]
fn regex_uses_the_longest_match_at_the_leftmost_start() {
    let (s, out, err) = eval(
        "bad='['; [[ x =~ $bad ]] || print missed; zmodload zsh/regex && [[ a -regex-match a ]] && print match",
    );
    assert_eq!((s.last, out.as_str()), (0, "missed\nmatch\n"));
    assert!(err.contains("failed to compile regex"));
    expect(
        "x='aa zzz'; [[ $x =~ (a|aa|zzz) ]] && print $MATCH $match[1]; setopt bashrematch; [[ z =~ (x)?(z) ]] && print -l \"${BASH_REMATCH[@]}\"",
        0,
        "aa aa\nz\n\nz\n",
    );
}

#[test]
fn quoted_forced_splitting_preserves_the_empty_argument() {
    expect(
        r#"args() { print -r -- "$#/$1/$2"; }
        unset U; args "$=U" x; args "${=U}" x; args $=U x
        E=''; args "$=E" x; args $=E x
        E=(); args "$=E" x; args $=E x
        E='p q'; args "$=E" x"#,
        0,
        "2//x\n2//x\n1/x/\n2//x\n1/x/\n2//x\n1/x/\n3/p/q\n",
    );
}

#[test]
fn plugin_expansions_preserve_fields_positions_and_empty_arguments() {
    expect(
        r#"f() { print "$#/$*"; }; E=; f $=E x; unset E; f $=E x; E='p q'; f $=E x
        x=$'a\0b\0c'; print ${${(@0)x}[2]} ${(%):-%j}
        a='ab$c$'; b=(x y z); print ${a[(ib.4.)\$]} ${b[(ie)y]}
        [[ 123! =~ ^([A-Za-z_][A-Za-z0-9_]*|[0-9]+) ]] && print "$MATCH/$match[1]/$MBEGIN/$MEND"
        [[ '!' =~ ^([a-z]|[0-9]) ]] || print miss"#,
        0,
        "1/x\n1/x\n3/p q x\nb 0\n5 2\n123/123/1/3\nmiss\n",
    );
}

#[test]
fn command_table_refills_on_rehash_and_resets_explicit_hashes() {
    let dir = tempdir().unwrap();
    for name in ["first", "second"] {
        fs::create_dir(dir.path().join(name)).unwrap();
    }
    // A rename preserves executable permissions on both systems.
    let old = dir.path().join("second/tool.EXE");
    fs::write(&old, []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut session =
        crate::Interactive::with_io(dir.path().to_owned(), Descriptors::new(), false).unwrap();
    let shell = &mut session.shell;
    let fds = Descriptors::new();
    let evaluate =
        |s: &mut Shell<'_>, code: &str| s.evaluate(code.as_bytes(), "test", &fds).unwrap();
    assert_eq!(
        evaluate(shell, "path=($PWD/first); [[ -z ${commands[tool.EXE]} ]]"),
        0
    );
    fs::rename(old, dir.path().join("first/tool.EXE")).unwrap();
    assert_eq!(evaluate(shell, "[[ -z ${commands[tool.EXE]} ]]"), 0);
    assert_eq!(
        evaluate(
            shell,
            "hash standalone=elsewhere && [[ ${commands[standalone]} = elsewhere ]] && hash -r && [[ -z ${commands[standalone]} ]]"
        ),
        0
    );
    assert_eq!(
        evaluate(
            shell,
            "hash standalone=elsewhere && rehash && [[ -z ${commands[standalone]} ]]"
        ),
        0
    );
    assert_eq!(
        evaluate(
            shell,
            "hash -r && [[ -n ${commands[tool.EXE]} ]] && rehash && :"
        ),
        0
    );
    assert_eq!(
        evaluate(shell, "path=($PWD/second); [[ -z ${commands[tool.EXE]} ]]"),
        0
    );
}

#[test]
fn command_hash_obeys_visibility_and_executable_filter() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("extra.txt"), []).unwrap();
    let exe = dir.path().join("sample.exe");
    fs::write(&exe, []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut fds = Descriptors::new();
    fds.insert(1, Some(Arc::new(tempfile().unwrap())));
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    for script in [
        "path=($PWD); unsetopt hashlistall hashdirs hashexecutablesonly; hash sample.exe",
        "[[ $(hash) != *extra.txt* ]]",
        "rehash; setopt hashdirs; hash sample.exe; [[ $(hash) = *extra.txt* ]]",
        "setopt hashlistall hashexecutablesonly; rehash; [[ -z $commands[extra.txt] ]]",
        "unsetopt hashexecutablesonly; rehash; [[ -n $commands[extra.txt] ]]",
        "unsetopt hashcmds hashlistall; rehash; whence sample.exe && [[ -z $(hash) ]]",
    ] {
        assert_eq!(
            sh.evaluate(script.as_bytes(), "test", &fds).unwrap(),
            0,
            "{script}"
        );
    }
}

#[test]
#[cfg(windows)]
fn command_hash_respects_suffix_precedence_and_path_assignments() {
    let dir = tempdir().unwrap();
    for name in ["probe.exe", "probe.cmd"] {
        fs::write(dir.path().join(name), []).unwrap();
    }
    let fds = Descriptors::new();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    for script in [
        "path=(.); PATHEXT='.EXE;.CMD'; [[ $commands[PROBE] = *.exe ]]",
        "PATHEXT='.CMD;.EXE'; [[ $commands[probe] = *.cmd ]]",
        "PATH=missing; [[ -z $commands[probe] ]]",
    ] {
        assert_eq!(
            session
                .shell
                .evaluate(script.as_bytes(), "test", &fds)
                .unwrap(),
            0,
            "{script}"
        );
    }
}

#[test]
fn rc_prompt_names_share_storage_in_both_directions() {
    expect(
        "PROMPT=P; RPROMPT=R; PROMPT2=B; PROMPT3=C; PROMPT4=D; RPROMPT2=E; print $PS1 $RPS1 $PS2 $PS3 $PS4 $RPS2; f() { local PROMPT=inner; print $PS1; }; f; print $PS1; PS1=next; print $PROMPT; unset RPROMPT; print ${+RPS1}",
        0,
        "P B C D\ninner\nP\nnext\n0\n",
    );
}

#[test]
fn right_prompt_names_keep_their_own_unset_flags() {
    expect(
        r#"print ${+RPS1} ${+RPROMPT} ${+RPS2} ${+RPROMPT2}
        RPROMPT=R; RPS2=S; print -r -- "[$RPS1][$RPROMPT2]"
        unset RPS1 RPROMPT2; print "$RPROMPT/$RPS2"
        RPS1=A; RPROMPT2=B; print "$RPROMPT/$RPS2"
        unset RPROMPT RPS2; print "${+RPS1}[$RPS1] ${+RPROMPT2}[$RPROMPT2]"
        RPS1=C; RPROMPT2=D; print -r -- "[$RPROMPT][$RPS2]""#,
        0,
        "0 0 0 0\n[][]\nR/S\nA/B\n1[] 1[]\n[][]\n",
    );
}

#[test]
fn left_prompt_names_start_set_and_unset_independently() {
    expect(
        r#"print ${+PS1} ${+PROMPT} ${+prompt} ${+PS2} ${+PROMPT2} ${+PS3} ${+PROMPT3} ${+PS4} ${+PROMPT4}
        unset PROMPT PS2 PROMPT3 PS4
        print "${+PS1}[$PS1] ${+prompt}[$prompt] ${+PROMPT2}[$PROMPT2] ${+PS3}[$PS3] ${+PROMPT4}[$PROMPT4]"
        prompt=a; PROMPT2=b; PS3=c; PROMPT4=d; print -r -- "[$PROMPT][$PS2][$PROMPT3][$PS4]"
        PROMPT=e; PS2=f; PROMPT3=g; PS4=h; print "$PS1/$prompt/$PROMPT2/$PS3/$PROMPT4""#,
        0,
        "1 1 1 1 1 1 1 1 1\n1[] 1[] 1[] 1[] 1[]\n[][][][]\ne/e/f/g/h\n",
    );
}

#[test]
fn complist_installs_keymaps_once_and_removes_them_on_unload() {
    expect(
        "zmodload zsh/complist; bindkey -M menuselect x pick; zmodload -F zsh/complist; bindkey -M menuselect x; bindkey -M listscroll ' '; zmodload -u zsh/complist; bindkey -M menuselect x 2>/dev/null",
        1,
        "\"x\" pick\n\" \" complete-word\n",
    );
}

#[test]
fn rc_options_and_aliases_follow_zsh_defaults() {
    expect(
        "print $options[flowcontrol] $options[autocd] $options[pushdignoredups]; setopt auto_cd pushd_ignore_dups; unsetopt flow_control; setopt no_hashall; print $options[flowcontrol] $options[autocd] $options[pushdignoredups] $options[hashcmds]",
        0,
        "on off off\noff on on off\n",
    );
}

#[test]
fn named_widget_queries_stop_at_the_first_missing_widget() {
    expect(
        "zle -N a; zle -N b fun; zle -l a; zle -l -L b a missing b; print $?; zle -l -L absent",
        1,
        "zle -N b fun\nzle -N a\n1\n",
    );
}

#[test]
fn parameter_module_with_no_feature_operands_exposes_live_tables() {
    expect(
        "zmodload -F zsh/datetime; zmodload -Fe zsh/datetime -p:EPOCHSECONDS; print $?; zmodload -F zsh/parameter +p:commands; print ${+commands}",
        0,
        "0\n1\n",
    );
    expect(
        "alias ll=list; f() { :; }; zmodload -F zsh/parameter; print ${+commands} ${+functions[f]} ${+aliases[ll]} ${+options[beep]} ${+parameters[PATH]}",
        0,
        "1 1 1 1 1\n",
    );
}

#[test]
fn function_listing_formats_always_and_anonymous_calls_with_arguments() {
    expect(
        r#"f() { { :; } always { function { print "$1"; } 'two words' ""; }; }; functions f"#,
        0,
        "f () {\n\t{\n\t\t:\n\t} always {\n\t\t() {\n\t\t\tprint \"$1\"\n\t\t} 'two words' \"\"\n\t}\n}\n",
    );
}

#[test]
fn nested_quoted_arrays_join_before_subscripting_and_pattern_removal() {
    expect(
        r#"a=(first second); IFS=:
        print "${${a}[5,7]}" "${${(@)a}[2]}"
        print "${${(@)a}[1,2]#?}" "${(@)${(@)a}[1,2]#?}"
        print -l ${(s.s.)a}"#,
        0,
        "t:s second\nirst:second irst econd\nfir\nt:\necond\n",
    );
}

#[test]
fn association_key_patterns_skip_invalid_keys_and_match_literal_subscript() {
    expect(
        r#"typeset -A a; a=('[' invalid ']' plain '\]' escaped '*' any)
        print -l ${(o)a[(K)\]]}
        print -l ${(o)a[(K)\\\]]}"#,
        0,
        "any\nescaped\nplain\nany\n",
    );
}

#[test]
fn justified_declarations_preserve_raw_values_and_measure_characters() {
    expect(
        r#"f() { typeset -L 3 a='  éxyz'; print "[$a]"
        typeset -L4 -Z b=002; print "[$b]"
        typeset -L 6 -F 2 c=3.456; print "[$c]"; typeset -p c; typeset +m c
        typeset -R3 d=abcde; typeset +m d; typeset +L a; print "[$a]"; }; f"#,
        0,
        "[éxy]\n[2   ]\n[3.46  ]\ntypeset -FL6 c=3.46\nfloat local left justified 6 c\nlocal right justified 3 d\n[  éxyz]\n",
    );
}

#[test]
fn unset_replaces_array_ranges_with_one_empty_element_and_erases_scalar_ranges() {
    expect(
        r#"a=(one two three four); typeset -n r=a; unset 'r[2,3]' 'r[20]'; typeset -p a
        v=mañana; typeset -n p=v; unset 'p[-4,-3]'; print $v
        unset 'missing[1]'; print ${+missing}"#,
        0,
        "typeset -a a=( one '' four )\nmana\n0\n",
    );
}

#[test]
fn filename_and_parameter_substitutions_share_anchors_captures_and_repetition() {
    expect(
        r#": >a.txt; : >b.txt
        print *.txt(:gs/t/T/)
        setopt extendedglob histsubstpattern
        print *.txt(#q:s/#(#b)(?).txt/'x${match[1]}'/)
        a=(a.txt b.txt); print ${a:s/#%(#b)(?).txt/${match[1]}!/}
        s=abab; print ${s:fs/ab//}done"#,
        0,
        "a.TxT b.TxT\nxa xb\na! b!\ndone\n",
    );
}

#[test]
fn substitution_ampersands_are_resolved_before_parameter_expansion() {
    expect(
        r#"x=abc; print ${x:s/b/\&/}; print "${x:s/b/\&\&/}"
        print -r -- ${x:s/b/\\&\&/}
        : >abc; print -r -- a*(:s/b/'\&&'/)"#,
        0,
        "a&c\na&&c\na\\b&c\na&bc\n",
    );
}

#[test]
fn empty_substitution_lhs_reuses_the_last_parameter_or_filename_lhs() {
    expect(
        r#"x=abc; : >abc
        print ${x:s/b/X/}; print a*(:s//Y/)
        print a*(:s/c/Z/); print "${x:s//Q/}"
        a=(); : ${a:s/a/z/}; print ${x:s//R/}
        x=a/b; print ${x:s/\//-/}; : >sub/abc; print sub/a*(:s//_/)"#,
        0,
        "aXc\naYc\nabZ\nabQ\nRbc\na-b\nsub_abc\n",
    );
}

#[test]
fn empty_substitution_lhs_requires_a_previous_modifier() {
    for script in [
        "x=abc; print ${x:s//Y/}; print after",
        ": >abc; print a*(:s//Y/); print after",
    ] {
        let (status, out, err) = eval(script);
        assert_eq!(status.last, 1);
        assert!(out.is_empty());
        assert_eq!(err, "zsh:1: no previous substitution\n");
    }
}

#[test]
fn negated_full_directory_and_byte_size_qualifiers() {
    expect(
        r#": >empty; print -rn x >one
        print *(^F); print *(/^F); print *(L0.); print *(L-2.)
        print *(^.); print *(N^.); print *(^L1.); print *(^/^.)
        print *(^/F); print *(^.,.L0)
        : >sub/item; print *(F); print *(^F)"#,
        0,
        "empty one sub\nsub\nempty\nempty one\nsub\nsub\nsub\nempty one\nempty one\nempty sub\nsub\nempty one\n",
    );

    // Directory byte lengths come from stat and can be zero on Windows.
    let dir = tempdir().unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    let (status, out, err) = eval_at(
        "setopt nullglob; : >empty; print -rn x >one; print *(^L0.)",
        dir.path(),
    );
    let expected = if sub.metadata().unwrap().len() == 0 {
        "\n"
    } else {
        "sub\n"
    };
    assert_eq!((status.last, out.as_str(), err.as_str()), (0, expected, ""));
}

#[test]
fn negation_toggles_qualifier_flags_until_a_comma_or_second_caret() {
    expect(
        r#": >a; : >b; : >.hidden; setopt globdots nullglob
        print *(^D.); print *(^D^.); print *(^Don)
        print *(^D^M/); print *(^M.,.L0)
        print start *(^D^L+0L-2N.) end"#,
        0,
        "sub\na b\nsub b a\nsub/\n.hidden a b sub\nstart end\n",
    );
    let (status, _, err) = eval("setopt nullglob; print missing*(^N)");
    assert_eq!(status.last, 1);
    assert!(err.contains("no matches found"), "{err}");
}

#[test]
fn sticky_emulations_share_only_identical_function_settings() {
    expect(
        r#"emulate -R sh -c 'shfn() { print ${options[shwordsplit]} ${options[banghist]}; }'
        emulate zsh -o extendedglob -c 'inner() { unsetopt extendedglob; }'
        emulate zsh -o cbases -o extendedglob -c 'different() { inner; print $options[extendedglob]; }'
        emulate zsh -o extendedglob -c 'outer() { different; inner; print $options[extendedglob]; shfn; }'
        outer; print $options[shwordsplit] $options[extendedglob]"#,
        0,
        "on\noff\non off\noff off\n",
    );
}

#[test]
fn character_number_flag_evaluates_each_expression_before_taking_length() {
    expect(
        r#"a=('60+5' 233 128578); print -l ${(#)a}; v=233; print ${(#)#v}
        unsetopt multibyte; v=321; print ${(#)v}"#,
        0,
        "A\né\n🙂\n1\nA\n",
    );
}

#[test]
fn numeric_glob_sort_and_added_words_apply_after_match_selection() {
    expect(
        r#": >x22; : >x3; : >x100000000000000000000
        setopt numericglobsort
        print x*
        print -l x*([1,2]P:pre:P:more:^P:post:)"#,
        0,
        "x3 x22 x100000000000000000000\npre\nmore\nx3\npost\npre\nmore\nx22\npost\n",
    );
}

#[test]
fn alternative_parameter_operands_preserve_word_boundaries_quoting_and_empty_arguments() {
    expect(
        r#"set -- 'two words' '' '*'; setopt globsubst; : >match.txt
        print -l -- pre${1+"$@"}post
        unset v; print -l -- ${v:-*.txt} ${v:-'*.txt'}"#,
        0,
        "pretwo words\n\n*post\nmatch.txt\n*.txt\n",
    );
}

#[test]
fn temporary_scalar_shadows_a_ksh_array_after_expanding_its_rhs() {
    expect(
        r#"setopt ksharrays; a=('one two' three)
        f() { print "${(t)a}" "$a"; print -l "${a[@]}"; }; a="${a[*]}" f
        print -l "${a[@]}"; a=changed; print -l "${a[@]}""#,
        0,
        "scalar-export one two three\none two three\none two\nthree\nchanged\nthree\n",
    );
}

#[test]
fn same_named_local_references_follow_the_saved_outer_binding() {
    expect(
        r#"v=before; typeset -n r=v
        () { typeset -n r=r; () { typeset -n r=r; r=after; print $r; }; typeset -p r; }
        print $v"#,
        0,
        "after\ntypeset -n r=r\nafter\n",
    );
    let (status, _, err) = eval("typeset -n ref='v[1]junk'");
    assert_eq!(status.last, 1);
    assert_eq!(err, "zsh:1: invalid variable name: v[1]junk\n");
}

#[test]
fn forced_splitting_in_parameter_operands_respects_inner_quotes() {
    expect(
        r#"a='one two'; set -- 'left right' '' tail
        print -l ${=1+"$@"}
        print -l ${(A)=v=prefix $a "$a" suffix}; typeset -p v
        IFS=.-; unset missing; print -l ${=missing:-a.b-"c.d"}"#,
        0,
        "left right\n\ntail\nprefix\none\ntwo\none two\nsuffix\ntypeset -a v=( prefix one two 'one two' suffix )\na\nb\nc.d\n",
    );
}

#[test]
fn explicit_arithmetic_radix_coerces_floats_but_digit_grouping_alone_keeps_them() {
    expect(
        "print $(( [#10_3] -1234.5 )) $(( [##16] 31.75 )) $(( [#_3] 1234.5 ))",
        0,
        "-1_234 1F 1_234.5\n",
    );
}

#[test]
fn parameter_display_quoting_handles_apostrophes_controls_and_invalid_bytes() {
    expect(
        r#"v="a b'c"; print -r -- ${(q+)v}; setopt rcquotes; print -r -- ${(q+)v}
        v=$'a\xff\a\x7f'; print -r -- ${(q)v}
        v=$'a\0b'; print -r -- ${(q+)v}"#,
        0,
        "'a b'\\''c'\n'a b''c'\na$'\\377'$'\\a'$'\\177'\n$'a\\C-@b'\n",
    );
}

#[test]
fn function_trace_attributes_scope_output_and_follow_copies() {
    let (status, out, err) = eval(
        r#"PS4='+%N> '; g(){ print inside; }; f(){ g; }
        typeset -ft f; f; functions +t f; f
        functions -T f; functions -c f h; h; g; functions h"#,
    );
    assert_eq!(status.last, 0);
    assert_eq!(
        out,
        "inside\ninside\ninside\ninside\nh () {\n\t# traced\n\tg\n}\n"
    );
    assert_eq!(err, "+f> g\n+g> print inside\n+h> g\n");
    let (status, out, err) =
        eval("PS4='+%N> '; function -T f { print named }; f; function -T { print anon }");
    assert_eq!(status.last, 0);
    assert_eq!(out, "named\nanon\n");
    assert_eq!(err, "+f> print named\n+(anon)> print anon\n");
}

#[test]
fn sticky_autoload_parses_and_runs_under_registration_options() {
    expect(
        r#"fpath=(.); print -r -- '{ print loaded; }; [[ -o extendedglob ]]' >f
        emulate zsh -o extendedglob -c 'autoload -Uz f'
        setopt ignorebraces; f; print $? ${options[ignorebraces]} ${options[extendedglob]}"#,
        0,
        "loaded\n0 on off\n",
    );
}

#[test]
fn worker_inherits_callable_copies_and_pending_functions() {
    let dir = tempdir().unwrap();
    let fds = Descriptors::new();
    let mut parent = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    parent
        .shell
        .evaluate(
            b"f() { return 7 }; functions -c f g; autoload -Uz future",
            "setup",
            &fds,
        )
        .unwrap();
    let mut packet = Vec::new();
    parent.shell.worker_source(&mut packet).unwrap();
    let mut child = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    jobs::restore_worker_functions(&mut child.shell, &packet).unwrap();
    assert_eq!(child.shell.evaluate(b"g; f", "worker", &fds).unwrap(), 7);
    assert!(matches!(
        child.shell.functions[b"future".as_slice()].kind,
        functions::FunctionKind::Pending { no_alias: true, .. }
    ));
}
#[test]
fn worker_preamble_preserves_sticky_and_trace_attributes() {
    let dir = tempdir().unwrap();
    let fds: Descriptors = (0..3)
        .map(|n| (n, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    session.shell.evaluate(b"emulate zsh -o extendedglob -c 'f() { [[ -o extendedglob ]] && print sticky; }'; functions -t f", "parent", &fds).unwrap();
    let mut preamble = session.shell.worker_source(&mut Vec::new()).unwrap();
    preamble.extend(b"PS4='+%N> '; f");
    let (status, out, err) = eval_at(std::str::from_utf8(&preamble).unwrap(), dir.path());
    assert_eq!(status.last, 0);
    assert_eq!(out, "sticky\n");
    assert!(err.contains("+f> print sticky"), "{err}");
}

#[test]
fn test_builtin_reports_unconsumed_arguments_and_missing_bracket() {
    for (cmd, name, message) in [
        ("[ -n foo extra ]", "[", "too many arguments"),
        ("test -n foo -a -z '' extra", "test", "too many arguments"),
        ("test -o braceccl extra", "test", "too many arguments"),
        ("[ -n yes", "[", "']' expected"),
    ] {
        let (status, out, err) = eval(&format!("eval \"{cmd}\"; print status=$?"));
        assert_eq!(status.last, 0);
        assert_eq!(out, "status=2\n");
        assert_eq!(err, format!("(eval):{name}:1: {message}\n"));
    }
}

#[test]
fn double_equal_suppresses_inner_word_splitting_in_selected_operands() {
    expect(
        r#"setopt shwordsplit; a='one two'; b='three four'
        print -l ${==missing:-$a $b}
        print -l ${missing:-"$a" $b}
        print -l ${(A)==arr=$a $b}; typeset -p arr"#,
        0,
        "one two three four\none two\nthree\nfour\none two three four\ntypeset -a arr=( 'one two three four' )\n",
    );
}

#[test]
fn option_listings_print_changes_or_the_ksh_emulation_table() {
    let (status, out, err) = eval("setopt globassign; unsetopt multibyte; setopt");
    assert_eq!(status.last, 0);
    assert!(err.is_empty());
    assert!(out.lines().any(|l| l == "globassign"));
    assert!(out.lines().any(|l| l == "nomultibyte"));
    assert!(!out.lines().any(|l| l == "aliases"));
    for (setup, option) in [
        ("setopt kshoptionprint", "kshoptionprint        on"),
        ("emulate ksh", "nokshoptionprint      off"),
    ] {
        let (status, out, err) = eval(&format!(
            "{setup}; setopt globassign; unsetopt multibyte; unsetopt"
        ));
        assert_eq!(status.last, 0);
        assert!(err.is_empty());
        assert!(out.lines().any(|l| l == option));
        assert!(out.lines().any(|l| l == "globassign            on"));
        assert!(out.lines().any(|l| l == "nomultibyte           on"));
    }
}

#[test]
fn measured_length_and_padding_use_character_display_widths() {
    expect(
        r#"v=$'界e\u0301'; a=("$v" z); print ${#v} ${(m)#v} ${(mm)#v} ${(m)#a} ${(mc)#a}
        v=界; print "[${(ml.4..x.)v}][${(mmr.3..x.)v}]"
        v=界abc; print "[${(ml.4.)v}][${(mr.1.)v}]"
        v=x; print "[${(mr.6..a界.)v}]"
        v=$'界\xff\xe2\x82'; print ${(m)#v}; unsetopt multibyte; print ${(m)#v}"#,
        0,
        "3 3 2 2 5\n[xx界][界xx]\n[abc][界]\n[xa界a界]\n4\n6\n",
    );
}

#[test]
fn shell_pattern_classes_use_scoped_wordchars_and_ifs() {
    expect(
        r#"f() { [[ $1 == [[:IFS:]] ]] && print separator
            [[ $1 == [[:IFSSPACE:]] ]] && print space
            [[ $1 == [[:WORD:]] ]] && print word; }
        IFS=$'  \t:' WORDCHARS='' f ' '; IFS=$'  \t:' WORDCHARS='' f $'\t'
        WORDCHARS='|' f '|'; WORDCHARS='' f _; WORDCHARS='' f é
        : >'x+'; : >xq; IFS=+; print x[[:IFS:]]"#,
        0,
        "separator\nseparator\nspace\nword\nword\nx+\n",
    );
}

#[test]
fn numeric_filename_ranges_end_before_a_qualifier_and_keep_quoted_angles_literal() {
    expect(
        r#": >N1; : >N21; : >Nx
        print N<->(N.); print N<2->; print 'N<->'; print 'N<->'*(N) end
        setopt globsubst; range='N<1-2>'; print $range; print "$range"
        [[ N21 == N<1-22> && N21 != N'<1-22>' ]]"#,
        0,
        "N1 N21\nN21\nN<->\nend\nN1\nN<1-2>\n",
    );
}

#[test]
fn seconds_prompt_condition_uses_the_assigned_shell_timer() {
    expect(
        r#"SECONDS=400; print -P '%(400S.yes.no) %(500S.yes.no)'
        SECONDS=-300; print -P '%(0S.yes.no)'
        () { local SECONDS=50; print -P '%(50S.yes.no)'; }; print -P '%(0S.yes.no)'"#,
        0,
        "yes no\nno\nyes\nno\n",
    );
}

#[test]
fn unloading_a_module_respects_shadowed_autoload_parameters() {
    expect(
        "zmodload zsh/datetime; f() { local EPOCHSECONDS=local; zmodload -u zsh/datetime; print $EPOCHSECONDS; }; f; print ${+EPOCHSECONDS}; zmodload zsh/datetime; zmodload -u zsh/datetime; print ${+EPOCHSECONDS}",
        0,
        "local\n0\n1\n",
    );
}

#[test]
fn file_substitution_preserves_bytes_scope_and_command_lifetime() {
    expect(
        r#"value=outer
        () { saved=$1; <$1; <$1; } =(value=inner; print $value; print; exit 9)
        [[ ! -e $saved ]] && print "$value""#,
        0,
        "inner\n\ninner\n\nouter\n",
    );
}

#[test]
fn recursive_qualifiers_and_file_substitutions_reach_their_depth_checks() {
    for (call, expected) in [
        (": *(Ne:f:)", "glob qualifier nested too deeply"),
        (": =(f)", "substitution nested too deeply"),
    ] {
        let (_, _, err) = eval(&format!(
            "integer level=0; f() {{ (( ++level < 75 )) && {call}; }}; f"
        ));
        assert!(err.contains(expected), "{call}: {err}");
    }
}

#[cfg(unix)]
#[test]
fn substitution_pipe_paths_and_child_descriptors_refer_to_the_same_pipe() {
    use std::os::fd::AsRawFd;
    let mut state = new_runtime("zsh", tempdir().unwrap().path().to_owned(), &[]);
    let mut fds = Descriptors::from([(17, None)]);
    let (read, mut write) = platform::pipe().unwrap();
    write.write_all(b"upstream").unwrap();
    drop(write);
    let path = state.substitution_pipe_path(&read, &fds).unwrap();
    let path = std::str::from_utf8(&path).unwrap();
    let number = path
        .strip_prefix("/dev/fd/")
        .unwrap()
        .parse::<i32>()
        .unwrap();
    assert!(number > 17);
    state.inherit_substitution_pipes(&mut fds).unwrap();
    let reader = fds.get(&number).unwrap().as_ref().unwrap();
    assert_eq!(reader.as_raw_fd(), number);
    assert_eq!(fs::read(path).unwrap(), b"upstream");
    for collision in [None, Some(Arc::new(tempfile().unwrap()))] {
        fds.insert(number, collision);
        assert!(state.inherit_substitution_pipes(&mut fds).is_err());
    }
}

#[test]
fn always_can_clear_an_expansion_error_without_changing_its_status() {
    for (cleanup, result, output) in [
        (":", 1, "1\n"),
        ("(( TRY_BLOCK_ERROR = 0 ))", 0, "1\ncontinued:1\n"),
    ] {
        let (status, out, err) = eval(&format!(
            "{{ print ${{*bad substitution*}}; print lost; }} always {{ print $TRY_BLOCK_ERROR; {cleanup}; }}; print continued:$?"
        ));
        assert_eq!(
            (status.last, out.as_str(), err.as_str()),
            (result, output, "zsh:1: bad substitution\n")
        );
    }
    expect(
        "TRY_BLOCK_ERROR=7; { false; } always { print $TRY_BLOCK_ERROR; }; print $TRY_BLOCK_ERROR",
        0,
        "0\n7\n",
    );
}

#[test]
fn an_expansion_error_in_zerr_preserves_the_original_control_flow() {
    for trap in [
        "trap 'print handled; : $missing; print lost' ZERR",
        "TRAPZERR() { print handled; : $missing; print lost; }",
    ] {
        for (command, code, output, errors) in [
            ("false", 0, "handled\nsurvived\n", 1),
            (": $missing", 1, "handled\n", 2),
        ] {
            let (status, out, err) = eval(&format!("set -u; {trap}; {command}; print survived"));
            assert_eq!((status.last, out.as_str()), (code, output), "{err}");
            assert_eq!(err.matches("missing: parameter not set").count(), errors);
        }
    }
}

#[test]
fn explicit_parameter_error_exits_even_from_eval() {
    let (status, out, err) = eval("eval ': ${missing:?required}'; print lost");
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (1, "", "(eval):1: missing: required\n")
    );
}

#[test]
fn funcnest_ends_noninteractive_input_after_the_diagnostic() {
    let (status, out, err) =
        eval("FUNCNEST=3; again() { print call; again; print lost; }; again; print lost");
    assert_eq!((status.last, out.as_str()), (1, "call\ncall\ncall\n"));
    assert_eq!(
        err.matches("maximum nested function level reached").count(),
        1
    );
}

#[test]
fn funcnest_abandons_the_sourced_file_and_returns_126() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("plugin"),
        "f() { f; print lost; }; f; print lost",
    )
    .unwrap();
    for (caller, expected) in [
        ("FUNCNEST=3; source plugin; print after:$?", "after:126\n"),
        ("source plugin; print deep:$?", "deep:126\n"),
        (
            "FUNCNEST=3; source plugin || print failed:$?; print after",
            "failed:126\nafter\n",
        ),
        (
            "FUNCNEST=3; load() { source plugin; print caller:$?; }; load; print after",
            "caller:126\nafter\n",
        ),
    ] {
        let (status, out, err) = eval_at(caller, dir.path());
        assert_eq!(
            (status.last, out.as_str()),
            (0, expected),
            "{caller}: {err}"
        );
        assert_eq!(
            err.matches("maximum nested function level reached").count(),
            1
        );
    }
}

#[test]
fn funcnest_abandons_the_trap_and_resumes_the_interrupted_command() {
    for handler in ["trap 'f; print lost' USR1", "TRAPUSR1() { f; print lost; }"] {
        let (status, out, err) = eval(&format!(
            "FUNCNEST=3; f() {{ f; print lost; }}; {handler}; kill -USR1 $$; print after:$?"
        ));
        assert_eq!(
            (status.last, out.as_str()),
            (0, "after:0\n"),
            "{handler}: {err}"
        );
        assert_eq!(
            err.matches("maximum nested function level reached").count(),
            1
        );
    }
}

#[test]
fn funcnest_in_source_honors_errexit_and_errreturn() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("s.zsh"),
        "FUNCNEST=3; f() { f }; f; echo in-file",
    )
    .unwrap();
    for (script, expected, output) in [
        ("setopt errexit; source s.zsh; echo after", 1, ""),
        ("set -e; source s.zsh; echo after", 1, ""),
        (
            "g() { setopt localoptions errexit; source s.zsh; echo in-g }; g; echo after",
            1,
            "",
        ),
        (
            "setopt errreturn; g() { source s.zsh; echo in-g }; g; echo after",
            126,
            "",
        ),
        (
            "set -e; source s.zsh || echo handled:$?; echo after",
            0,
            "handled:126\nafter\n",
        ),
    ] {
        let (status, out, err) = eval_at(script, dir.path());
        assert_eq!(
            (status.last, out.as_str()),
            (expected, output),
            "{script}: {err}"
        );
        assert_eq!(
            err.matches("maximum nested function level reached").count(),
            1,
            "{script}: {err}"
        );
    }
}

#[test]
fn funcnest_in_a_signal_trap_honors_errexit() {
    let (status, out, err) =
        eval("FUNCNEST=3; f() { f }; setopt errexit; trap 'f' USR1; kill -USR1 $$; echo after");
    assert_eq!((status.last, out.as_str()), (1, ""), "{err}");
    assert_eq!(
        err.matches("maximum nested function level reached").count(),
        1
    );
}

#[test]
fn funcnest_in_an_exit_trap_sets_the_status() {
    for (script, expected, output) in [
        ("trap 'f' EXIT; echo body", 1, "body\n"),
        ("trap 'f; echo lost' EXIT; true", 1, ""),
        ("TRAPEXIT() { f }; echo body", 1, "body\n"),
        (
            "g() { trap 'f' EXIT; echo in-g }; g; echo after st=$?",
            0,
            "in-g\nafter st=1\n",
        ),
        ("trap 'f' EXIT; exit 5", 5, ""),
        ("trap 'f' EXIT; { true } always { exit 5 }", 5, ""),
        ("set -e; trap 'f' EXIT; exit 5", 5, ""),
        ("set -e; trap 'f' EXIT; (exit 5)", 1, ""),
        ("emulate sh; trap 'f' EXIT; true", 0, ""),
    ] {
        let (status, out, err) = eval(&format!("FUNCNEST=3; f() {{ f }}; {script}"));
        assert_eq!(
            (status.last, out.as_str()),
            (expected, output),
            "{script}: {err}"
        );
        assert_eq!(
            err.matches("maximum nested function level reached").count(),
            1,
            "{script}: {err}"
        );
    }
}

#[test]
fn glob_assign_recreates_only_parameters_assigned_a_pattern() {
    let dir = tempdir().unwrap();
    for name in ["item1", "item2"] {
        fs::write(dir.path().join(name), "").unwrap();
    }
    let (status, out, err) = eval_at(
        "setopt globassign; integer n one both; n=2+5; one=*1; both=item*; typeset -p n one both; typeset literal=item*; quoted='item*'; unsetopt globassign; plain=item*; print -r -- $literal $quoted $plain",
        dir.path(),
    );
    assert_eq!((status.last, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "typeset -i n=7\ntypeset one=item1\ntypeset -a both=( item1 item2 )\nitem* item* item*\n"
    );
}

#[test]
fn posix_identifiers_affect_eval_assignments_expansions_and_pattern_classes() {
    expect(
        "command_not_found_handler() { print -r -- \"$1\"; }; café=before; caf=prefix; setopt posix_identifiers; eval 'café=after'; print $café; [[ é = [[:IDENT:]] ]] || print ascii; eval 'a[1]=é'; print $a; unsetopt posix_identifiers; eval 'café=after'; [[ é = [[:IDENT:]] ]] && print $café",
        0,
        "café=after\nprefixé\nascii\né\nafter\n",
    );
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("é"), "").unwrap();
    let (_, out, err) = eval_at(
        "print [[:IDENT:]]; setopt posix_identifiers nullglob; print [[:IDENT:]]",
        dir.path(),
    );
    assert_eq!((out.as_str(), err.as_str()), ("é\n\n", ""));
}

#[test]
fn arithmetic_reports_trailing_parentheses_after_expanding_a_parameter() {
    let (_, out, err) = eval("n='3)'; (print $(( n ))); (print $(( $n ))); print done");
    assert_eq!(out, "done\n");
    assert_eq!(
        err.matches("bad math expression: unexpected ')'").count(),
        2
    );
}

#[test]
fn indexed_pattern_flags_select_overlapping_or_global_matches() {
    expect(
        "s=aaaa; print ${(SI:1+1:BEN)s#aa}; print ${(I:2:)s/aa/X}; print ${(I:2:)s//aa/X}; print ${(SI:8:N)s#aa}",
        0,
        "2 4 2\naXa\naaX\n0\n",
    );
}

#[test]
fn let_returns_two_for_math_errors_and_continues_the_script() {
    let (status, out, err) =
        eval("setopt nounset; let noexist==0; print status:$?; let 0; print zero:$?; let 1");
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (
            0,
            "status:2\nzero:1\n",
            "zsh:1: noexist: parameter not set\n"
        )
    );
}

#[test]
fn posix_identifiers_creates_scalars_for_untyped_arithmetic_assignments() {
    expect(
        "((a=2)); setopt posix_identifiers; ((b=3)); integer c; ((c=4)); print ${(t)a} ${(t)b} ${(t)c}",
        0,
        "integer scalar integer\n",
    );
}

#[test]
fn printf_counts_characters_after_decoding_percent_b() {
    expect(
        r#"printf '<%4.2s><%-4.2b>\n' é界x '\u754céx'; unsetopt multibyte; printf '<%3.2s>' é界x"#,
        0,
        "<  é界><界é  >\n< é>",
    );
}

#[test]
fn parameter_padding_truncates_repeats_and_pads_each_array_member() {
    expect(
        r#"vals=(χθές ab abcdefgh); print -r -- ${(l.4..¥..«.r.3..£..».)vals}; print -r -- ${(l<3><1->):-}; n=4; print -r -- ${(pr.$n..\x2d.)${:-xy}}"#,
        0,
        "¥«χθές» ¥¥«ab»£ abcdefg\n-1-\nxy--\n",
    );
}

#[test]
fn pattern_results_use_character_offsets_and_report_in_zsh_order() {
    expect(
        "x='1ë34ë6'; print ${(NEB)x##*ë}; print ${(SMRBEN)x%ë3}; print ${(BEN)x#no}",
        0,
        "1 6 5\në3 14ë6 2 4 2\n1 1 0\n",
    );
}

#[test]
fn arithmetic_digit_groups_exclude_sign_radix_and_decimal_point() {
    expect(
        "setopt cbases; print $(( [#_] -1000000 )) $(( [#16_4] 65536*32768 )) $(( [#_2] -123.45678 )) $(( [##16_2] 65535 )) $(( [#_0] 1234 )) $(( 1000 ))",
        0,
        "-1_000_000 0x8000_0000 -1_23.45_67_8 FF_FF 1234 1000\n",
    );
}

#[test]
fn parameter_word_splitting_tracks_redirections_arrays_and_loop_headers() {
    expect(
        "s='<a> {b} (c)'; print -l -- ${(z)s}; s='x=(1) y=()'; print -l -- ${(z)s}; s='for (( a=1; a<4; a++ )); repeat 2 (x)'; print -l -- ${(z)s}",
        0,
        "<\na\n>\n{b}\n(\nc\n)\nx=(\n1\n)\ny=(\n)\nfor\n((\na=1;\na<4;\na++ \n))\n;\nrepeat\n2\n(\nx\n)\n",
    );
}

#[test]
fn parameter_word_splitting_can_keep_or_strip_comments_and_newlines() {
    expect(
        "s=$'one # literal\\ntwo'; print -l -- ${(Z:c:)s}; print -l -- ${(Z:Cn:)s}; s=':;(( 2 + '; print -r -l -- ${(z)s}",
        0,
        "one\n# literal\n;\ntwo\none\ntwo\n:\n;\n(( 2 + \n",
    );
}

#[test]
fn reference_keeps_an_existing_binding_across_a_later_local_declaration() {
    expect(
        "outer=global; f() { local -n ptr=outer; local outer=shadow; ptr=changed; print $ptr $outer; }; f; print $outer",
        0,
        "changed shadow\nchanged\n",
    );
}

#[test]
fn hidden_parameters_table_autoloads_through_an_existing_reference() {
    expect(
        "setopt typesettounset; zmodload zsh/parameter; f() { zmodload -u zsh/parameter; local -n ptr=parameters; local -h parameters; print $ptr[ptr]; typeset -p parameters; }; f",
        0,
        "nameref-local-association-readonly-hide-hideval-special\ntypeset -h parameters\n",
    );
}

#[test]
fn glob_qualifier_executes_with_each_filename_and_expands_reply() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("aa"), "").unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::create_dir(dir.path().join("empty")).unwrap();
    fs::write(dir.path().join("sub/aa"), "").unwrap();
    let (status, out, err) = eval_at(
        "print *(.e^'reply=( sub/${REPLY:t} sub/*(.))'^:t); print *(F); print *(/^F); print *(e:'[[ $REPLY == sub ]]':); print *(e:'print -u2 seen; false':N)",
        dir.path(),
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "aa aa\nsub\nempty\nsub\n\n", "seen\nseen\nseen\n")
    );
}

#[test]
fn rooted_glob_exclusion_matches_an_absolute_path() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("item"), "").unwrap();
    let (_, out, err) = eval_at(
        "setopt extendedglob nullglob; print $PWD/*~/*; print *~/*",
        dir.path(),
    );
    assert_eq!((out.as_str(), err.as_str()), ("\nitem\n", ""));
}

#[test]
fn global_export_respects_local_and_explicit_scope() {
    expect(
        "x=outer; y=outer; f() { typeset -x x=inside; typeset +g -x y=local; }; unsetopt globalexport; f; print $x $y; emulate zsh; f; print $x $y",
        0,
        "outer outer\ninside outer\n",
    );
    let (status, _, err) = eval("f() { local -n ptr[2]=var; }; f");
    assert_eq!(
        (status.last, err.as_str()),
        (1, "f: ptr[2]: reference variable cannot be an array\n")
    );
}

#[test]
fn declaring_a_missing_referent_creates_it_in_the_current_frame() {
    let (status, out, err) = eval(
        "f() { local -n p=dest; p=first; typeset -p dest; unset p; typeset p=(second third); typeset -p dest; unset p; typeset -p dest; print $?; }; f; typeset -p dest",
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (
            1,
            "typeset -g dest=first\ntypeset -a dest=( second third )\n0\n",
            "zsh:typeset:1: no such variable: dest\n"
        )
    );
}

#[test]
fn multibyte_read_consumes_exact_delimiters_and_character_counts() {
    expect(
        "unsetopt multibyte; emulate -R zsh; { read -d £ one; read -d £ two; read -k2 three; read rest; } <<< \"¤alpha£β£«»tail\"; print -l -- $one $two $three $rest; IFS=« read -A words <<< \"a«é«c\"; print -l -- $words",
        0,
        "¤alpha\nβ\n«»\ntail\na\né\nc\n",
    );
}

#[test]
fn both_output_streams_follow_forced_and_append_redirections() {
    let dir = tempdir().unwrap();
    for op in [
        ">&|", ">&!", "&>|", "&>!", ">>&", "&>>", ">>&|", ">>&!", "&>>|", "&>>!",
    ] {
        fs::write(dir.path().join("log"), "old\n").unwrap();
        let (status, out, err) =
            eval_at(&format!("(print one; print -u2 two) {op}log"), dir.path());
        assert_eq!(
            (status.last, out.as_str(), err.as_str()),
            (0, "", ""),
            "{op}"
        );
        let expected = if op.contains(">>") {
            "old\none\ntwo\n"
        } else {
            "one\ntwo\n"
        };
        assert_eq!(
            fs::read_to_string(dir.path().join("log")).unwrap(),
            expected,
            "{op}"
        );
    }
}

#[test]
fn shlvl_import_increments_a_numeric_prefix_without_evaluating_it() {
    let mut env = platform::Environment::inherited();
    for (input, expected) in [
        ("1+RANDOM", 2),
        ("0x10", 17),
        (" -0b1_0", -1),
        ("010", 9),
        ("RANDOM", 1),
    ] {
        env.set("SHLVL", input.as_ref());
        let state =
            runtime_from_environment("zsh", std::env::current_dir().unwrap(), &[], env.clone());
        assert_eq!(
            state.environment.get("SHLVL").unwrap(),
            std::ffi::OsStr::new(&expected.to_string())
        );
        let (_, out, err) = eval_in("typeset -p SHLVL", state);
        assert_eq!(
            (out, err),
            (format!("export -i SHLVL={expected}\n"), String::new())
        );
    }
}

#[test]
fn arithmetic_reserves_inf_but_allows_a_variable_named_infinity() {
    expect("Infinity=5; print $(( Infinity )) $(( iNF ))", 0, "5 Inf\n");
    let (status, _, err) = eval("print $(( Inf[0] ))");
    assert_eq!((status.last, err.as_str()), (1, "zsh:1: bad base syntax\n"));
}

#[test]
fn parameter_prompt_flags_select_substitution_and_percent_expansion() {
    expect(
        "psvar=(pet); who=cat; s='%1v $who'; setopt promptsubst; print -r -- ${(%)s} ${(%%)s}; unsetopt promptpercent; print -r -- ${(%)s} ${(%%)s}; f() { local v='%N %x'; print ${(%)v}; }; f",
        0,
        "pet $who pet cat\npet $who %1v cat\nf zsh\n",
    );
}

#[test]
fn strict_unquoting_reports_missing_quotes_and_c_counts_joined_characters() {
    expect("a=(é 'two words'); print ${(c)#a}", 0, "11\n");
    for (value, quote) in [(r#"word\""#, '"'), (r"word\'", '\''), (r"word\$\'", '\'')] {
        let (status, out, err) = eval(&format!("a={value}; print ${{(QX)a}}; print lost"));
        assert_eq!(
            (status.last, out, err),
            (1, String::new(), format!("zsh:1: unmatched {quote}\n"))
        );
    }
}

#[test]
fn eval_lineno_uses_call_site_for_every_line_when_unset() {
    expect(
        "eval 'print $LINENO'\nunsetopt eval_lineno\neval 'print $LINENO\nprint $LINENO'\nemulate zsh\neval 'print $LINENO'",
        0,
        "1\n3\n3\n1\n",
    );
    expect("emulate sh\neval 'print $LINENO'", 0, "2\n");
}

#[test]
fn closed_standard_output_warns_and_preserves_print_status() {
    expect("print silence >&-; print $?", 0, "0\n");
    let (status, out, err) = eval("(exec >&-\nprint message); print $?");
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "0\n", "zsh:2: write error: bad file descriptor\n")
    );
}

#[test]
fn anonymous_function_supplies_argzero_to_nested_calls() {
    expect(
        "f() { print $0 }; () { unsetopt functionargzero; f; setopt functionargzero; f; }; print $0",
        0,
        "(anon)\nf\nzsh\n",
    );
}

#[test]
fn tied_declaration_arity_and_local_subscript_errors_name_the_builtin() {
    let (_, out, err) = eval(
        "typeset -T x y : extra\ntypeset -T only\nf() { local items[2]=a; print $?; local -a items; typeset items[2]=b; print $items[2]; }; f",
    );
    assert_eq!(out, "1\nb\n");
    assert_eq!(
        err,
        "zsh:typeset:1: too many arguments for -T\nzsh:typeset:2: -T requires names of scalar and array\nf:local: items[2]: can't create local array elements\n"
    );
}

#[test]
fn subscript_ranges_leave_commas_inside_math_calls_and_expansions() {
    expect(
        "delta() { (( $1 - $2 )); }; functions -M delta 2 2; a=(nee bee sea); keys=(a bee); print ${a[1,delta(5,3)]} ${a[(i)${keys[2,2]}]}",
        0,
        "nee bee 2\n",
    );
}

#[test]
fn debug_trap_can_inspect_a_logical_list_and_return_from_its_function() {
    let (status, out, err) = eval(
        "f() {\nsetopt localtraps debugbeforecmd\ntrap '[[ $ZSH_DEBUG_CMD == *halt* ]] && return 9' DEBUG\nprint first && true\nprint halt\n}; f",
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (9, "first\n", "")
    );
}

#[test]
fn literal_association_keys_keep_escaped_wildcards() {
    expect(
        r#"typeset -A map; map[(e)*]=wild; map[\*]=escaped; map[\]]=bracket; print -r -- $map[(e)*] $map[\*] $map[\]]"#,
        0,
        "wild escaped bracket\n",
    );
}

#[test]
fn math_functions_receive_numeric_arguments_or_one_raw_string() {
    expect(
        "add() { (( $1 + $2 )); }; width() { (( $#1 )); }; functions -M total 2 2 add; functions -Ms chars 1 1 width; print $(( total(3,2*4) )) $(( chars(a, b) )); functions +M total",
        0,
        "11 4\n",
    );
}

#[test]
fn recursive_math_functions_return_values_and_stop_at_funcnest() {
    // Exercise the embedding API with the Windows executable's 1 MiB stack.
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(check_math_recursion)
        .unwrap()
        .join()
        .unwrap();
}

fn check_math_recursion() {
    expect(
        "fact() { (( $1 <= 1 ? 1 : $1 * fact($1 - 1) )); }; functions -M fact 1 1; print $(( fact(15) ))",
        0,
        "1307674368000\n",
    );
    let (status, out, err) = eval(
        "FUNCNEST=50; again() { print -r -- $1; (( again($1 + 1) )); }; functions -M again 1 1; (( 7 )); print $(( again(1) )); print after $?",
    );
    assert_eq!(status.last, 0, "{err}");
    let calls: String = (1..=50).map(|n| format!("{n}\n")).collect();
    assert_eq!(out, format!("{calls}0\nafter 0\n"));
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.contains("maximum nested function level reached"),
        "{err}"
    );
}

#[test]
fn posix_local_tagging_preserves_the_parent_and_the_nameref_placeholder() {
    let (status, out, err) = eval(
        r#"setopt posixbuiltins typesettounset; outer=value; f() { typeset -h +g -m '*'; unset -m '*'; typeset -t tag; typeset +; }; f; print $outer; typeset -n ptr; typeset -t ptr; typeset -p ptr"#,
    );
    assert_eq!(
        (status.last, out.as_str()),
        (0, "local tagged tag\nvalue\ntypeset -n ptr\n")
    );
    assert_eq!(err, "zsh:1: ptr: can't change type of a named reference\n");
}

#[test]
fn missing_command_handler_gets_arguments_in_a_subshell() {
    expect(
        "path=(); state=outer; command_not_found_handler() { state=inner; print -l -- \"$@\"; return 42; }; missing 'two words'; print $? $state",
        0,
        "missing\ntwo words\n42 outer\n",
    );
}

#[cfg(unix)]
fn executable_fixture(dir: &std::path::Path, name: &str, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn executable_text_falls_back_to_sh_plainly_and_via_exec() {
    let dir = tempdir().unwrap();
    executable_fixture(dir.path(), "plain", b"echo text-script \"$#\" \"$1\"\n");
    for prefix in ["", "exec "] {
        let (status, out, err) = eval_at(&format!("{prefix}./plain 'two words' c"), dir.path());
        assert_eq!(
            (status.last, out.as_str(), err.as_str()),
            (0, "text-script 2 two words\n", "")
        );
    }
}

#[cfg(unix)]
#[test]
fn binary_headers_are_refused_at_launch() {
    let dir = tempdir().unwrap();
    for bytes in [b"ABC\x01\0echo BAD\n".as_slice(), b"\x7fELF\n\x01\0"] {
        executable_fixture(dir.path(), "binary", bytes);
        for invocation in ["./binary", "exec ./binary"] {
            let (status, out, err) = eval_at(invocation, dir.path());
            assert_eq!(status.last, 126, "{out} {err}");
            assert!(out.is_empty(), "{out}");
            assert!(!err.contains("BAD"), "{err}");
        }
    }
}

#[cfg(unix)]
#[test]
fn slashless_shebang_retries_with_the_interpreter_from_path() {
    let dir = tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    executable_fixture(
        &bin,
        "t77-runner",
        b"#!/bin/sh\necho \"$#\" \"$1\" \"${2##*/}\" \"$3\"\n",
    );
    executable_fixture(dir.path(), "script", b"#!t77-runner -a b\n");
    let (status, out, err) = eval_at("path=($PWD/bin); ./script arg", dir.path());
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "3 -a b script arg\n", "")
    );
}

#[cfg(unix)]
#[test]
fn launch_enoent_for_an_existing_executable_is_command_not_found() {
    // A missing child cwd makes launch fail with ENOENT after /bin/sh has
    // passed lookup, just as a missing ELF loader would.
    let dir = tempdir().unwrap();
    let missing_cwd = dir.path().join("missing");
    assert!(std::path::Path::new("/bin/sh").is_file());
    for (source, message) in [
        ("/bin/sh", "no such file or directory: /bin/sh"),
        ("PATH=/bin; sh", "command not found: sh"),
    ] {
        let (status, out, err) = eval_at(source, &missing_cwd);
        assert_eq!(status.last, 127, "{source}: {err}");
        assert!(out.is_empty(), "{out}");
        assert!(err.contains(message), "{err}");
    }
    let (status, out, err) = eval_at(
        "PATH=/bin; command_not_found_handler() { print HANDLER $1; return 9; }; sh",
        &missing_cwd,
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (9, "HANDLER sh\n", "")
    );
}

#[cfg(unix)]
#[test]
fn missing_shebang_interpreter_reports_126_without_running_the_handler() {
    let dir = tempdir().unwrap();
    for (header, name) in [
        ("#!/bin/sh\r", "/bin/sh\r"),
        ("#!nosuchinterp", "nosuchinterp"),
    ] {
        executable_fixture(
            dir.path(),
            "badinterp",
            format!("{header}\necho ran\n").as_bytes(),
        );
        for invocation in ["badinterp", "exec badinterp"] {
            let (status, out, err) = eval_at(
                &format!(
                    "path=($PWD); command_not_found_handler() {{ print HANDLER; return 9; }}; {invocation}"
                ),
                dir.path(),
            );
            assert_eq!(status.last, 126, "{invocation}: {out} {err}");
            assert!(out.is_empty(), "{out}");
            assert!(err.contains(&format!("bad interpreter: {name}")), "{err}");
        }
    }
}

#[test]
fn debug_before_command_can_skip_assignment_and_restore_errexit() {
    expect(
        "f() {\nsetopt localtraps debugbeforecmd\ntrap '(( LINENO == 4 )) && setopt errexit' DEBUG\nx=keep\nx=discard\nprint $x $options[errexit]\n}; f",
        0,
        "keep off\n",
    );
}

#[test]
fn runtime_noexec_skips_expansion_redirections_and_background_jobs() {
    expect(
        "(setopt noexec; print ${absent?bad} >output; false &); print $?; [[ ! -e output ]]",
        0,
        "0\n",
    );
}

#[cfg(unix)]
#[test]
fn whence_lists_requested_symlink_hops_and_ignores_cycles() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("end"), b"").unwrap();
    fs::set_permissions(root.join("end"), fs::Permissions::from_mode(0o700)).unwrap();
    for (target, link) in [("end", "middle"), ("middle", "start"), ("cycle", "cycle")] {
        symlink(target, root.join(link)).unwrap();
    }
    let (status, out, err) = eval_at(
        "path=($PWD); whence -S start; whence -s start; whence -s cycle",
        &root,
    );
    assert_eq!(status.last, 1);
    assert!(err.is_empty(), "{err}");
    let base = root.display();
    assert_eq!(
        out,
        format!("{base}/start -> {base}/middle -> {base}/end\n{base}/start -> {base}/end\n")
    );
}

#[test]
fn ksh_filename_group_is_distinct_from_a_trailing_qualifier() {
    expect(
        "setopt kshglob; : >word; print @(word) @(word)(.)",
        0,
        "word word\n",
    );
}

#[test]
fn pattern_subscripts_search_for_each_endpoint_and_occurrence() {
    expect(
        "word=ténébreux; a=(aye nay aye aye); print ${word[(r)én,(R)éb]} ${word[(rb:3:)é,-1]} ${word[(rn:2:)é,-1]}; print $a[(n:2:I)aye] $a[(ib:2:)aye]",
        0,
        "énéb ébreux ébreux\n3 3\n",
    );
}

#[test]
fn approximate_patterns_count_edits_and_ksh_groups_are_scoped() {
    expect(
        "setopt extendedglob kshglob; [[ abcd == (#a2)abXX && dcba != (#a2)abcd && dcba == (#a3)abcd ]] || exit 3; [[ ababa == *(ab)?(a) && xy != +(x) && p == !(x) ]]",
        0,
        "",
    );
}

#[test]
fn parameter_quoting_escapes_double_quotes_and_minimizes_single_quotes() {
    expect(
        r#"v="isn't \$5"; print -r -- ${(qqq)v} ${(q-)v}"#,
        0,
        "\"isn't \\$5\" isn\\''t $5'\n",
    );
}

#[test]
fn exporting_a_tie_exports_only_the_scalar() {
    expect(
        "f() { local -xT LIST items; items=(a b); typeset -p LIST items; }; f",
        0,
        "local -xT LIST items=( a b )\ntypeset -aT LIST items=( a b )\n",
    );
}

#[test]
fn prompt_print_uses_command_location_status_and_named_directory() {
    expect(
        "SHLVL=1; hash -d here=$PWD\nfalse\nprint -P '%~ %1L %? %N:%i %% %)'",
        0,
        "~here 1 1 zsh:3 % )\n",
    );
}

#[test]
fn print_rejects_closed_numbered_descriptor() {
    let (status, out, err) = eval("print -u3 nowhere");
    assert_eq!(status.last, 1);
    assert!(out.is_empty());
    assert_eq!(err, "zsh:print:1: bad file number: 3\n");
}

#[test]
fn select_sets_reply_and_handles_eof_after_reading_a_choice() {
    let (status, out, err) =
        eval("COLUMNS=20; PS3='pick '; select v in aa bb; do print -- $v/$REPLY; done <<<'2'");
    assert_eq!((status.last, out.as_str()), (0, "bb/2\n"));
    assert_eq!(err, "1) aa    2) bb    \npick pick \n");
}

#[test]
fn xtrace_uses_outer_stderr_for_simple_commands_and_local_stderr_for_groups() {
    let (status, out, err) =
        eval("PS4='%N:%i '; set -x\nprint 'a b' 2>trace\n{ print c; } 2>>trace\nset +x\n<trace");
    assert_eq!((status.last, out.as_str()), (0, "a b\nc\nzsh:3 print c\n"));
    assert_eq!(err, "zsh:2 print 'a b'\nzsh:4 set +x\n");
}

#[test]
fn emulation_command_restores_options_and_keeps_assignments() {
    expect(
        "setopt banghist; emulate -R sh -c 'v=${options[banghist]}; [[ -o shwordsplit ]]' || exit 4; print $v $options[banghist] $options[shwordsplit]",
        0,
        "off on off\n",
    );
}

#[test]
fn read_file_substitution_bypasses_readnullcmd() {
    expect(
        "print file >data; READNULLCMD=custom; custom() { print sentinel; }; print -- \"$(<data)\"; <data",
        0,
        "file\nsentinel\n",
    );
}

#[test]
fn global_alias_reparses_pipeline_but_preserves_quoted_operands() {
    expect(
        r#"alias -g 'send=| read result'; eval 'print marker send'; print $result; eval "print 'send'"; unalias send; eval 'print send'"#,
        0,
        "marker\nsend\nsend\n",
    );
}

#[test]
fn debug_handler_reports_the_calling_function_and_relative_line() {
    expect(
        "f() {\nsetopt localtraps; unsetopt debugbeforecmd\nh() { print $functrace[1] }\ntrap h DEBUG\n:\n}; f",
        0,
        "f:3\nf:4\n",
    );
}

#[test]
fn return_with_errexit_dispatches_local_error_trap() {
    expect(
        "(f() { setopt localtraps errexit; trap 'print failed' ZERR; return 5; }; f; print unreachable); print $?",
        0,
        "failed\n5\n",
    );
}

#[test]
fn equals_uses_the_shell_path_only_for_unquoted_words() {
    let dir = tempdir().unwrap();
    let name = if cfg!(windows) { "probe.exe" } else { "probe" };
    let exe = dir.path().join(name);
    fs::write(&exe, b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let (status, out, err) = eval_at(
        "path=($PWD); print -r -- =probe '=probe'; unsetopt equals; print =probe",
        dir.path(),
    );
    assert_eq!(status.last, 0);
    assert!(err.is_empty(), "{err}");
    assert_eq!(
        out.to_lowercase(),
        format!(
            "{} =probe\n=probe\n",
            String::from_utf8_lossy(&word::directory_bytes(&exe))
        )
        .to_lowercase()
    );
}

#[test]
fn pushd_swaps_the_top_entry_and_preserves_stack_on_failure() {
    expect(
        "start=$PWD; pushd sub; pushd missing 2>/dev/null; pushd; [[ $PWD == $start ]] || exit 3; popd; [[ $PWD == $start/sub ]]",
        0,
        "",
    );
}

#[test]
fn string_predicates_accept_non_unicode_bytes() {
    expect(r#"[[ -n $'\xff' && ! -z $'\xff' ]]"#, 0, "");
}

fn eval(source: &str) -> (Status, String, String) {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    eval_at(source, dir.path())
}

#[test]
fn tied_scalar_updates_the_array_hidden_by_a_local() {
    expect(
        "typeset -T LIST items=(one two one); f() { local -i items=7; typeset -gU LIST; print $items; }; f; print $LIST; print -l $items; items+=(three two); print $LIST",
        0,
        "7\none:two\none\ntwo\none:two:three\n",
    );
}

#[test]
fn exec_redirection_only_drains_multios_on_close_or_exit() {
    expect(
        "exec 3>{one,two}; print message >&3; exec 3>&-; <{one,two}",
        0,
        "message\nmessage\n",
    );
    expect(
        "(exec >{one,two}; print final); <{one,two}",
        0,
        "final\nfinal\n",
    );
}

#[test]
fn exec_flags_are_consumed_before_filename_generation() {
    expect(
        r#"opts=(-la "missing*" ); (exec $opts print -r -- one; print unreachable); ('exec' -c false; print unreachable); print $?; builtin exec 3>file; print two >&3; exec 3>&-; <file"#,
        0,
        "one\n1\ntwo\n",
    );
    let (status, out, err) = eval("exec missing-command-for-exec; print unreachable");
    assert_eq!((status.last, out.as_str()), (127, ""));
    assert!(err.contains("command not found"));
    let (status, _, err) = eval("exec -a zero");
    assert_eq!(status.last, 1);
    assert!(err.contains("exec flag -a requires a parameter"));
}

#[test]
fn numeric_grouping_flag_in_c_locale_and_case_insensitive_sort() {
    expect(
        "printf \"%'d\\n\" 12; a=(Z a); print ${(oi)a}",
        0,
        "12\na Z\n",
    );
}

#[test]
fn bare_redirections_use_nullcmd_and_readnullcmd() {
    expect(
        "f() { print custom }; NULLCMD=f; >out; READNULLCMD=f; <out; setopt cshnullcmd; (>never) 2>/dev/null; [[ ! -e never ]]",
        0,
        "custom\n",
    );
}

#[test]
fn print_dash_terminator_and_column_formatting() {
    expect(
        r#"print ---; print --- -n; print -f '<%s>\n' -C2 a b; print -C 2 a bb c d"#,
        0,
        "\n-n\n<a>\n<b>\na   c\nbb  d\n",
    );
}

#[test]
fn csh_junkie_quotes_require_escaped_newlines() {
    let (status, out, err) = eval(
        r#"setopt cshjunkiequotes; eval "print 'a
b'"; eval "print 'c\\
d'""#,
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "c\nd\n", "(eval):1: unmatched '\n")
    );
}

#[test]
fn saved_functions_keep_csh_loop_syntax() {
    expect(
        "setopt cshjunkieloops; eval 'f() { for i in a b; print $i; end }'; unsetopt cshjunkieloops; f",
        0,
        "a\nb\n",
    );
}

#[test]
fn emulation_reset_restores_rcs_after_fast_start() {
    expect(
        "setopt norcs; emulate -R zsh; [[ -o rcs && ! -o norcs && -o noerrexit && ! -o errexit ]]",
        0,
        "",
    );
}

#[test]
fn parameter_g_flags_decode_selected_key_escapes() {
    expect(
        r#"v='\u65\123'; print -r ${(g:o:)v}; v='\u65\0123^X\C-x'; print -r ${(g::)v}; x='^X'; y='\C-\130'; [[ ${(g:c:)x} == ${(g:oe:)y} ]]"#,
        0,
        "eS\neS^X\\C-x\n",
    );
}

#[test]
fn selected_parameter_default_keeps_quotes() {
    expect(
        r#": >sample; setopt globsubst; p='sam*'; print ${p+"$p"} ${p+$p} ${~p+"$p"}; print ${absent:-"sam"*}"#,
        0,
        "sam* sample sample\nsample\n",
    );
}

#[test]
fn printf_continues_after_a_bad_numeric_argument() {
    let (status, out, err) = eval("printf '%d\\n' 3a 4");
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (
            1,
            "0\n4\n",
            "zsh:1: bad math expression: operator expected at `a'\n"
        )
    );
}

#[test]
fn arithmetic_assignment_converts_an_empty_array() {
    expect("a=(); (( a=3 )); print ${(t)a} $a", 0, "integer 3\n");
}

#[test]
fn arithmetic_key_escapes_consume_one_character() {
    expect(
        r#"x=000; print $((##A + ##\C-a + #x + $#x)); print $((##\x41+2)); let 'v=##\M-a'; print $v"#,
        0,
        "117\n67\n225\n",
    );
}

#[test]
fn array_slice_append_splices_at_the_end_of_the_range() {
    expect(
        "a=(a b c d); a[2,-1]+=oom; a[-1,-3]+=(x); print $a",
        0,
        "a b x c doom\n",
    );
}

#[test]
fn typeset_print_reports_missing_variables_and_continues() {
    let (status, out, err) = eval("v=ok; typeset -p missing v");
    assert_eq!((status.last, out.as_str()), (1, "typeset v=ok\n"));
    assert!(err.contains("no such variable: missing"));
}

#[test]
fn array_append_converts_an_integer() {
    expect(
        "integer i=1; i+=(2 3); print ${(t)i} $i",
        0,
        "array 1 2 3\n",
    );
}

#[test]
fn scalar_append_discards_an_association() {
    expect(
        "typeset -A h; h=(one 1); h+=two; print ${(t)h} $h; h+=more; print $h",
        0,
        "scalar two\ntwomore\n",
    );
}

#[test]
fn listing_an_explicit_empty_reference_preserves_its_assignment() {
    expect(
        "typeset -n ptr=; typeset -n; typeset -p ptr",
        0,
        "ptr=''\ntypeset -n ptr=''\n",
    );
}

#[test]
fn array_append_distinguishes_unset_from_empty() {
    expect(
        "unset a; a+=(x); print ${#a}; a=''; a+=(x); print ${#a}",
        0,
        "1\n2\n",
    );
}

#[test]
fn tied_parameters_reject_untying() {
    let (status, _, err) = eval("typeset -T V v; typeset +T V");
    assert_eq!(status.last, 1);
    assert!(err.contains("use unset to remove tied variables"));
}

#[test]
fn listing_an_unbound_reference_omits_the_assignment() {
    expect(
        "typeset -n ptr; typeset -n; ptr=target; typeset -n",
        0,
        "ptr\nptr=target\n",
    );
}
#[test]
fn print_expands_tabs_at_character_columns_and_line_boundaries() {
    expect(
        r#"v=$'\tα\tb\n\t'; print -rx4 -- $v; print -rX 4 -- $v"#,
        0,
        "    α\tb\n    \n    α   b\n    \n",
    );
}

#[test]
fn capitalize_each_alphanumeric_word() {
    expect(
        "s='one-TWO 3AB école'; print ${(C)s}",
        0,
        "One-Two 3ab École\n",
    );
}

#[test]
fn command_default_path_and_lookup_options_compose_after_expansion() {
    expect(
        r#"setopt shwordsplit; opts='command -pV'; echo() { print shadowed }; 'command' -p echo ok; unfunction echo; $opts -- echo; command -pv true"#,
        0,
        "ok\necho is a shell builtin\ntrue\n",
    );
    #[cfg(unix)]
    expect(
        "PATH=; command -pv sh | read name; [[ -x $name && -z $PATH ]]",
        0,
        "",
    );
}

pub(super) fn eval_at(source: &str, cwd: &std::path::Path) -> (Status, String, String) {
    eval_in(source, new_runtime("zsh", cwd.to_owned(), &[]))
}
pub(super) fn eval_in(source: &str, mut state: Runtime) -> (Status, String, String) {
    let fds: Descriptors = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let script = zeta_parse::parse(source).unwrap();
    let status = run(&script, source, "zsh", &mut state, fds.clone());
    let read = |fd| {
        let mut text = String::new();
        let mut file = platform::file(&fds, fd).unwrap();
        file.rewind().unwrap();
        file.read_to_string(&mut text).unwrap();
        text
    };
    (status, read(1), read(2))
}
#[test]
fn option_builtins_apply_later_names_after_a_diagnostic() {
    let (status, out, err) = eval(
        "setopt bad_name globsubst; print $? $options[globsubst]; unsetopt bad_name globsubst; print $? $options[globsubst]",
    );
    assert_eq!((status.last, out.as_str()), (0, "1 on\n1 off\n"));
    assert_eq!(
        err,
        "zsh:setopt:1: no such option: bad_name\nzsh:unsetopt:1: no such option: bad_name\n"
    );
}

#[test]
fn option_parameter_round_trips_enabled_and_disabled_settings() {
    expect(
        "zmodload zsh/parameter; saved=(${(kv)options}); options[nomatch]=off; options[globsubst]=on; [[ ! -o nomatch && -o globsubst ]] || exit 9; print $options[nomatch] $options[globsubst]; options=($saved); [[ -o nomatch && ! -o globsubst ]]",
        0,
        "off on\n",
    );
}

#[test]
fn invalid_option_entries_warn_and_leave_valid_updates_in_effect() {
    let (status, out, err) = eval(
        "options[bogus]=on; print $?
         options[nomatch]=maybe; print $?
         options[interactive]=on; print $?
         options=(bad on globsubst on nomatch off); print $?
         [[ -o globsubst && ! -o nomatch ]] || exit 8
         unset 'options[missing]' 'options[globsubst]' 'options[interactive]'; print $?
         [[ ! -o globsubst && ! -o interactive ]]",
    );
    assert_eq!((status.last, out.as_str()), (0, "0\n0\n0\n0\n0\n"));
    let warnings: Vec<_> = err
        .lines()
        .map(|line| line.split_once(": ").unwrap().1)
        .collect();
    assert_eq!(
        warnings,
        [
            "no such option: bogus",
            "invalid value: maybe",
            "can't change option: interactive",
            "no such option: bad"
        ]
    );
}

#[test]
fn option_updates_apply_aliases_and_warn_on_interactive_unset() {
    let dir = tempdir().unwrap();
    let mut shell = new_runtime("zsh", dir.path().into(), &[]);
    shell.options.insert_id(opt!("interactive"));
    let (status, out, err) = eval_in(
        "options+=(GLOB_SUBST on); [[ -o globsubst ]] || exit 8
         options+=([GLOB_SUBST]=off); [[ ! -o globsubst ]] || exit 9
         setopt globsubst; options[GLOB_SUBST]=off; [[ ! -o globsubst ]] || exit 10
         unset 'options[interactive]' 'options[nomatch]'; print $?
         [[ -o interactive && ! -o nomatch ]]",
        shell,
    );
    assert_eq!((status.last, out.as_str()), (0, "0\n"));
    assert_eq!(err, "zsh: can't change option: interactive\n");
}

#[test]
fn local_options_associations_shadow_the_live_table_until_return() {
    for declare in ["local -A options", "typeset -A options"] {
        expect(
            &format!(
                "f() {{ {declare}; print ${{#options}}; options[globsubst]=on; options[private]=saved; print $options[private]; [[ ! -o globsubst ]]; }}; f || exit 7; print ${{+options[private]}} $options[globsubst]; [[ ! -o globsubst ]]"
            ),
            0,
            "0\nsaved\n0 off\n",
        );
    }
    expect(
        "f() { zparseopts -A options - a:; options[globsubst]=on; }; f; [[ -o globsubst ]]",
        0,
        "",
    );
    let (status, _, err) = eval("f() { zparseopts -A options - a:; }; f -a yes");
    assert_eq!(status.last, 0);
    assert!(err.contains("invalid value: yes"));
    expect(
        "f() { local -A options; zparseopts -A options - a:; print $options[-a]; }; f -a yes; print ${+options[-a]}",
        0,
        "yes\n0\n",
    );
    expect(
        "f() { local -A options; unset options; print ${+options}; typeset -A options; options[globsubst]=on; }; f; [[ ! -o globsubst ]]",
        0,
        "0\n",
    );
}

#[test]
fn typed_assignment_expands_the_stored_value_and_selected_range() {
    expect(
        r#"typeset -Z4 padded; print ${padded::=34}
           padded=; print ${padded[2,3]::=8} $padded
           typeset -u word=hello; print ${word[2,3]::=ab} $word
           typeset -E3 sci; n=7; print ${sci::=n}
           typeset -aU a; d=(a a b c); print ${(A)a::=$d}
           print ${(A)a[1,2]::=x}"#,
        0,
        "0034\n00 0008\nAB HABLO\n7.00e+00\na b c\nx c\n",
    );
}

#[test]
fn removing_nameref_keeps_the_target_name_even_if_the_target_is_unset() {
    for options in ["unsetopt typesettounset", "setopt typesettounset"] {
        expect(
            &format!(
                "{options}; typeset -n ptr=missing; typeset +n ptr; typeset -p ptr; print ${{+missing}}"
            ),
            0,
            "typeset ptr=missing\n0\n",
        );
    }
}

#[test]
fn cumulative_declarations_preserve_raw_and_unset_values() {
    expect(
        r#"f() { setopt localoptions typesettounset; typeset -R4 x; typeset -ux x; typeset -p x; print ${+x}
                 x=ab; typeset -p x; print -r -- "[$x]"; x=; print -r -- "[$x]" ${+x}; }; f"#,
        0,
        "local -R4 -ux x\n0\nlocal -R4 -ux x=ab\n[  AB]\n[    ] 1\n",
    );
}

#[test]
#[cfg(target_os = "linux")]
fn umask_controls_new_files_and_stays_in_its_subshell() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempdir().unwrap();
    let (status, out, err) = eval_at(
        "umask 077; (umask 027; print inner > inner); print outer > outer; umask; umask 088 || umask",
        dir.path(),
    );
    assert_eq!((status.last, out.as_str()), (0, "077\n077\n"));
    assert!(err.contains("expected an octal mask"));
    for (file, mode) in [("inner", 0o640), ("outer", 0o600)] {
        assert_eq!(
            dir.path().join(file).metadata().unwrap().mode() & 0o777,
            mode
        );
    }
}

#[test]
fn file_time_predicates_require_both_files_and_compare_timestamps() {
    let dir = tempdir().unwrap();
    for (name, sec) in [("earlier", 10), ("later", 20)] {
        let timestamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(sec);
        fs::File::create(dir.path().join(name))
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_accessed(timestamp)
                    .set_modified(timestamp),
            )
            .unwrap();
    }
    let (status, _, err) = eval_at(
        "[[ earlier -ot later && later -nt earlier && ! (missing -ot later) && ! -N later ]]",
        dir.path(),
    );
    assert_eq!((status.last, err.as_str()), (0, ""));
}

#[cfg(unix)]
#[test]
fn file_conditions_follow_links_and_inspect_the_inode() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let file = dir.path().join("ordinary");
    fs::write(&file, []).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o5700)).unwrap();
    symlink(&file, dir.path().join("link")).unwrap();
    let (status, _, err) = eval_at(
        "[[ link -ef ordinary && ! (link -ef missing) && -O link && -u link && -k link && ! -g link && ! -b link && ! -S link && ! -p link && -c /dev/null ]]",
        dir.path(),
    );
    assert_eq!((status.last, err.as_str()), (0, ""));
}

#[test]
fn substring_patterns_select_start_direction_and_match_length() {
    expect(
        "x=aXbXc; print ${(S)x#X*} ${(S)x##X*} ${(S)x%X*} ${(S)x%%X*}; print ${(S)x//X*/+} ${x//X*/+}",
        0,
        "abXc a aXbc aXb\na+b+c a+\n",
    );
}

#[test]
fn numeric_redeclarations_keep_precision_and_list_the_integer_in_decimal() {
    expect(
        "float -E3 f=1.2349; print $f; float -F f; print $f; integer -i2 i=f; typeset -p i; typeset -m i; print $i",
        0,
        "1.23e+00\n1.235\ntypeset -i2 i=1\ni=1\n2#1\n",
    );
}

#[test]
fn quoted_array_intersection_joins_unless_at_requests_elements() {
    expect(
        r#"a=(a b); b=('a b'); print "[${a:*b}]" "[${a:|b}]" "[${(@)a:*b}]"; print ${a:|b}"#,
        0,
        "[a b] [] []\na b\n",
    );
    expect("a=(one two); b=(one two); (( ${#a:|b} == 0 ))", 0, "");
}

#[test]
fn automatic_directory_stack_changes_only_on_successful_cd() {
    let (status, out, err) = eval(
        r#"count() { print ${#${"${ dirs -p}"//[^$'\n']}}; }
        count; setopt autopushd; start=$PWD; cd sub; cd missing 2>/dev/null; count
        popd; [[ $PWD == $start ]] || exit 9; count"#,
    );
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "1\n2\n1\n", "")
    );
    expect(
        "HOME=$PWD; dirs a b; dirs -v; dirs -c; dirs",
        0,
        "0\t~\n1\ta\n2\tb\n~\n",
    );
}

#[test]
fn argument_count_can_be_measured_or_trimmed() {
    expect(
        "set a b c; print ${##} ${##2}; print \"[${##3}]\"",
        0,
        "1 3\n[]\n",
    );
}

#[test]
fn badpattern_controls_malformed_filename_patterns() {
    let (status, out, err) = eval("unsetopt badpattern; print dir/[a; setopt badpattern; print [b");
    assert_eq!((status.last, out.as_str()), (1, "dir/[a\n"));
    assert_eq!(err, "zsh:1: bad pattern: [b\n");
    expect(
        "emulate sh; [[ ! -o badpattern ]] || exit 3; emulate zsh; [[ -o badpattern ]]",
        0,
        "",
    );
}

#[test]
fn cdablevars_uses_an_absolute_named_prefix_after_directory_lookup() {
    expect(
        "setopt cdablevars; named=$PWD; f() { local named=$PWD/sub; cd named 2>/dev/null || print local; }; f; cd named && print global",
        0,
        "local\nglobal\n",
    );
    expect(
        r#"top=$PWD; here=$PWD; rel=sub; setopt cdablevars; cd rel 2>/dev/null && exit 8
              cd here/sub; [[ $PWD == $top/sub ]] || exit 9; cd ..; unsetopt cdablevars
              cd here/sub 2>/dev/null || print disabled"#,
        0,
        "disabled\n",
    );
}

#[test]
fn line_subscripts_select_complete_lines_in_scalar_conditions() {
    expect(
        r#"devices=$'a path\n\nb path'; [[ $devices[(f)1] = 'a path' ]] || exit 3
           print -r -- "$devices[(f)-1]"; print -r -- "$devices[(f)1,(f)2]""#,
        0,
        "b path\na path\n\nb path\n",
    );
}

#[test]
fn quoted_evaluation_preserves_multiline_command_substitution() {
    expect(
        r#"f() { print hi; }; spec='$(functions)'; definitions=$(typeset -f)
           [[ "${(e)spec}" = "$definitions" ]] && print same"#,
        0,
        "same\n",
    );
}

#[test]
fn typeset_prints_the_unique_attribute_on_a_global_array() {
    expect(
        "items=(x x y); f() { typeset -gU items; typeset -p items; }; f",
        0,
        "typeset -g -aU items=( x y )\n",
    );
}

#[test]
fn single_word_expansion_preserves_explicit_split_delimiters() {
    expect(
        r#"a='x::y:z'
              x=${(s/:/)a}; print -r -- "$x"
              b=$'one\n\ntwo'; x=${(f)b}; print -r -- "$x"
              [[ ${(s/:/)a} == 'x y z' ]] && exit 7
              case ${(s/:/)a} in ('x y z') exit 8;; (x::y:z) print case;; esac
              print -l -- ${(s/:/)a}"#,
        0,
        "x::y:z\none\n\ntwo\ncase\nx\ny\nz\n",
    );
}

#[test]
fn copying_a_function_keeps_its_definition_and_uses_the_new_call_name() {
    expect(
        r#"original() { print "$0 $1"; }
              copy() { print old; }
              functions -c original copy
              original() { print changed; }
              copy test; original
              functions -c copy TRAPUSR1
              kill -USR1 $$"#,
        0,
        "copy test\nchanged\nTRAPUSR1 10\n",
    );
    let (status, _, err) = eval("functions -c missing target");
    assert_eq!(status.last, 1);
    assert!(err.contains("no such function: missing"));
}

#[test]
fn parameter_word_length_uses_ifs_or_the_explicit_separator() {
    expect(
        r#"a=x:y:z; print ${(w)#a}
              a=('a b' ' c  d '); print ${(w)#a}
              b=x::y::z; print ${(ws/:/)#b} ${(Ws/:/)#b}
              IFS=:; print ${(w)#b}"#,
        0,
        "1\n4\n3 5\n5\n",
    );
}

#[test]
fn kill_preserves_trap_exit_and_counts_each_invalid_operand() {
    expect(
        "(trap 'exit 37' TERM; kill $$); print $?; kill -l HUP 137 9009",
        0,
        "37\n1\nKILL\n9009\n",
    );
    let (status, out, err) = eval("kill '' bogus");
    assert_eq!(status.last, 2);
    assert!(out.is_empty());
    assert_eq!(
        err,
        "zsh:kill:1: invalid pid: \nzsh:kill:1: invalid pid: bogus\n"
    );
}

#[test]
fn kill_clamps_error_counts_before_the_signal_status_range() {
    for (count, expected) in [(125, 125), (126, 1), (256, 1)] {
        let (status, _, err) = eval(&format!("kill{}", " invalid".repeat(count)));
        assert_eq!((status.last, err.lines().count()), (expected, count));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn kill_table_includes_the_host_realtime_signal_range() {
    let (status, out, err) = eval("COLUMNS=15; kill -L");
    assert_eq!((status.last, err.as_str()), (0, ""));
    let rows: Vec<_> = out.lines().map(str::trim).collect();
    let min = libc::SIGRTMIN();
    let max = libc::SIGRTMAX();
    assert_eq!(rows[31], format!("{min} RTMIN"));
    assert_eq!(rows[32], format!("{} RTMIN+1", min + 1));
    assert_eq!(rows[rows.len() - 2], format!("{} RTMAX-1", max - 1));
    assert_eq!(rows.last().unwrap(), &format!("{max} RTMAX"));
    assert_eq!(rows.len(), (32 + max - min) as usize);
}

#[test]
fn named_current_shell_substitutions_accept_namespaced_parameters() {
    expect(
        r#"print -r -- ${{.ns.val} .ns.val=outside }
              setopt ignorebraces
              print -r -- "${{.ns.val} .ns.val='two words' }"
              eval 'print -r -- ${{.ns.val} .ns.val=last }'"#,
        0,
        "outside\ntwo words\nlast\n",
    );
}

#[test]
fn declarations_identify_bindings_outside_the_current_scope() {
    expect(
        "v=world; f() { local -a a=(two words); typeset -p v a; typeset +m v a; }; f",
        0,
        "typeset -g v=world\ntypeset -a a=( two words )\nv\narray local a\n",
    );
    expect(
        "f() { local -ax e=(1 2); typeset -p e; }; f",
        0,
        "local -ax e=( 1 2 )\n",
    );
}

#[test]
fn counted_patterns_match_atoms_and_groups_in_conditions() {
    expect(
        r#"setopt extendedglob
           p='[0-9]##.[0-9](#c2)s'; [[ 12.03s = ${~p} && 12.3s != ${~p} ]] || exit 2
           [[ ababab = (ab)(#c2,3) && ab != (ab)(#c2,3) && abababab != (ab)(#c2,3) ]] || exit 3
           [[ '' = x(#c,2) && xxx = x(#c2,) && '' = (|a)(#c999999) ]]"#,
        0,
        "",
    );
}

#[test]
fn invalid_test_patterns_and_set_options_end_the_current_script() {
    for (command, code, diagnostic) in [
        (
            "unsetopt badpattern; [[ a = [a ]] || print unreachable",
            2,
            "bad pattern: [a",
        ),
        ("set -o bogus", 1, "set:1: no such option: bogus"),
    ] {
        let (status, out, err) = eval(&format!("{command}; print after"));
        assert_eq!((status.last, out.as_str()), (code, ""));
        assert!(err.contains(diagnostic), "{err}");
    }
}

#[test]
fn subshells_reset_string_traps() {
    expect(
        "trap '' INT; trap 'print caught' TERM; (trap); print x$(trap); trap",
        0,
        "x\ntrap -- '' INT\ntrap -- 'print caught' TERM\n",
    );
    expect(
        "trap 'print zerr' ZERR; (false); print after",
        0,
        "zerr\nzerr\nafter\n",
    );
    expect(
        "trap 'print zerr' ZERR; print x$(false; print in)",
        0,
        "xzerr in\n",
    );
    expect(
        "trap 'print zerr' ZERR; (false) | read -r line; print stage=$line",
        0,
        "stage=zerr\n",
    );
    expect("trap 'print dbg' DEBUG; (print in)", 0, "dbg\ndbg\nin\n");
    expect(
        "trap 'print dbg' DEBUG; print x$(print in)",
        0,
        "dbg\nxdbg in\n",
    );
}

#[test]
fn top_level_errreturn_exits_before_always_cleanup() {
    expect(
        "f() { { exit 3 } always { exit 7 }; }; f; print after",
        7,
        "",
    );
    expect(
        "setopt errexit; f() { { exit 3 } always { exit 7 }; }; f; print after",
        7,
        "",
    );
    expect(
        "f() { { exit 3 } always { return 7 }; }; f; print after",
        3,
        "",
    );
    expect(
        "setopt errexit; f() { { exit 3 } always { false }; }; f",
        3,
        "",
    );
    expect(
        "setopt errexit; f() { { exit 0 } always { false }; }; f; print after",
        0,
        "",
    );
    expect(
        "setopt errexit; f() { { false } always { print unreachable }; }; f",
        1,
        "",
    );
    let (status, out, err) =
        eval("f() { { print ${absent?missing} } always { print unreachable }; }; f");
    assert_eq!((status.last, out.as_str()), (1, ""));
    assert!(err.contains("missing"), "{err}");
    expect(
        "f() { { exit 3 } always { print cleanup; }; }; f; print after",
        3,
        "cleanup\n",
    );
    expect(
        "g() { f() { exit 4 }; { f } always { print cleanup; }; }; g; print after",
        4,
        "cleanup\n",
    );
    expect(
        "f() { exit 5 }; { f } always { print unreachable }; print after",
        5,
        "",
    );
    expect(
        "f() { ( { exit 6 } always { print unreachable } ); print subshell $? }; f",
        0,
        "subshell 6\n",
    );
    expect(
        "setopt errreturn; f() { false; }; { f } always { print unreachable; }; print after",
        1,
        "",
    );
    expect(
        "f() { { return 3 } always { print cleanup; }; }; f; print $?",
        0,
        "cleanup\n3\n",
    );
}

#[test]
fn compound_commands_do_not_recheck_a_short_circuited_list() {
    expect("setopt errexit; (false && true); print unreachable", 1, "");
    let (status, out, err) =
        eval("setopt errexit; { false && true } < /nonexistent; print unreachable");
    assert_eq!((status.last, out.as_str()), (1, ""));
    assert!(err.contains("/nonexistent"), "{err}");
    for option in ["errexit", "errreturn"] {
        expect(
            &format!("setopt {option}; case x in x) false && true;; esac; print after"),
            0,
            "after\n",
        );
        for body in [
            "{ false && true }",
            "if true; then false && true; fi",
            "case x in x) false && true;; esac",
            "for v in x; do false && true; done",
            "i=0; while (( i++ == 0 )); do false && true; done",
            "repeat 1 do false && true; done",
        ] {
            expect(
                &format!(
                    "setopt {option}; trap 'print zerr' ZERR; f() {{ {body}; print after $? }}; f"
                ),
                0,
                "after 1\n",
            );
        }
        expect(
            &format!("setopt {option}; {{ false || false }}; print unreachable"),
            1,
            "",
        );
        expect(
            &format!("setopt {option}; f() {{ {{ false && true }} }}; f; print unreachable"),
            1,
            "",
        );
        expect(
            &format!("setopt {option} pipefail; false | {{ true }}; print unreachable"),
            1,
            "",
        );
    }
}

#[test]
fn errreturn_stops_a_function_called_from_a_test() {
    for (caller, output) in [
        ("if f; then print yes; else print no; fi", "no\nafter\n"),
        ("while f; do print loop; break; done", "after\n"),
        ("f && print and", "after\n"),
        ("f || print or", "or\nafter\n"),
        ("! f; print $?", "0\nafter\n"),
        (
            "g() { if f; then print yes; fi; print in-g; }; g",
            "in-g\nafter\n",
        ),
    ] {
        expect(
            &format!(
                "setopt errreturn errexit; trap 'print zerr' ZERR; f() {{ false; print in-f; }}; {caller}; print after"
            ),
            0,
            output,
        );
    }
    expect(
        "setopt errexit; f() { false; print in-f; }; if f; then print yes; fi",
        0,
        "in-f\nyes\n",
    );
}

#[test]
fn uniqueness_on_a_tied_scalar_updates_both_values_and_keeps_distinct_attributes() {
    expect(
        r"typeset -T bytes=$'x\0y\0x' parts ''; typeset -U bytes; typeset -p parts; typeset -m bytes",
        0,
        "typeset -aT bytes parts=( x y ) ''\nbytes=$'x\\C-@y'\n",
    );
    expect(
        r"typeset -T bytes=$'a\x83b\x83a' parts $'\x83'; typeset -U bytes; print -l $parts; [[ $bytes = $'a\x83b' ]]",
        0,
        "a\nb\n",
    );
    expect(
        "f() { typeset -T LABELS=a,b,a labels ','; typeset -U LABELS; print \"$LABELS\" \"$labels\"; typeset -p LABELS labels; print ${(t)LABELS} ${(t)labels}; LABELS=b,a,b; print \"$LABELS\"; typeset +U LABELS; LABELS=a,a; print \"$labels\" }; f",
        0,
        "a,b a b\ntypeset -UT LABELS labels=( a b ) ,\ntypeset -aT LABELS labels=( a b ) ,\nscalar-local-tied-unique array-local-tied\nb,a\na a\n",
    );
}

#[test]
fn errreturn_rechecks_failed_functions_in_each_caller() {
    expect(
        "setopt errreturn; trap 'print zerr' ZERR; g() { y=${ false; print r }; print in-g $y; }; g; print after",
        0,
        "in-g zerr\nafter\n",
    );
    for (caller, output) in [("f", "zerr\nafter\n"), ("g", "zerr\nin-g\nafter\n")] {
        expect(
            &format!(
                "setopt errreturn; trap 'print zerr' ZERR; f() {{ false; print in-f; }}; g() {{ f; print in-g; }}; {caller}; print after"
            ),
            0,
            output,
        );
    }
    for caller in [
        "f",
        "g() { f; print in-g; }; g",
        "y=${ f; print reached }",
        "y=${| f; REPLY=reached }",
        "y=${ f }",
        "y=$(f; print reached)",
        "h() { y=${ f; print reached }; print in-h; }; h",
    ] {
        expect(
            &format!("setopt errreturn; f() {{ false; print in-f; }}; {caller}; print after"),
            1,
            "",
        );
    }
    expect(
        "f() { setopt localoptions errreturn; false; print in-f; }; f; print after $?",
        0,
        "after 1\n",
    );
    expect(
        "setopt errreturn; f() { false; }; f || print caught",
        0,
        "caught\n",
    );
}

#[test]
fn errreturn_leaves_current_shell_substitutions_and_their_callers() {
    for subst in ["${ false; print inner }", "${| false; REPLY=inner }"] {
        expect(&format!("setopt errreturn; y={subst}; print after"), 1, "");
        expect(
            &format!("f() {{ setopt errreturn; y={subst}; print inner; }}; f; print after"),
            1,
            "",
        );
    }
    expect(
        "setopt errreturn; print ${| REPLY=before; false; REPLY=after } $?; print after",
        0,
        "before 1\nafter\n",
    );
}

#[test]
fn current_shell_substitutions_restore_local_bindings_and_share_the_callers_argv() {
    expect(
        r#"set -- first second
           REPLY=outside
           print -r -- ${| local private=hidden; REPLY=$1; shift; return 17 } $REPLY $? $1 "${+private}"
           print -rl -- ${{words} words=('a b' c) } "${#words}"
           saved=${| return 23 }
           print $?"#,
        0,
        "first outside 17 second 0\na b\nc\n2\n23\n",
    );
    expect("print never ${ exit 31 }; print unreachable", 31, "");
}

#[test]
fn current_shell_stdout_preserves_newlines_according_to_quote_and_emulation() {
    expect(
        r#"print -r -- "A${ printf 'x\n\n' }B"
           captured=${ printf 'x\n\n' }
           print -r -- "C${captured}D"
           (emulate ksh; print -r -- "E${ printf 'x\n\n' }F")"#,
        0,
        "Ax\n\nB\nCx\nD\nExF\n",
    );
}

#[test]
fn here_document_keeps_literal_quotes_and_nested_command_quoting() {
    expect(
        r#"read -rd '' value <<END
literal \" and "${| REPLY=$'a\nb' }"
END
print -rn -- "$value""#,
        0,
        "literal \\\" and \"a\nb\"",
    );
}

#[test]
fn named_directory_table_lists_matches_and_expands_tildes() {
    expect(
        "hash -d second=/two-words first=/one; hash -dm 's*'; print ~first/sub; unhash -d first; hash -dL; hash -rd; hash -d",
        0,
        "second=/two-words\n/one/sub\nhash -d second=/two-words\n",
    );
}

#[test]
fn cartesian_arrays_stop_at_an_ordinary_split_and_ranges_align_to_the_start() {
    expect(
        "a=(a b); b=(x y); print ${^a}{1,2}$b; setopt rcexpandparam; print ${a}-${^^b}; print {08..1..-3}; setopt braceccl; print {db-da}",
        0,
        "a1x a2x b1x b2x y\na-x b-x y\n02 05 08\na b c d\n",
    );
}

#[test]
fn dot_searches_path_and_source_prefers_the_working_directory() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("lib")).unwrap();
    fs::write(dir.path().join("marker"), "project=yes").unwrap();
    fs::write(dir.path().join("lib/marker"), "library=yes").unwrap();
    for (command, expected) in [
        (". marker", "/yes"),
        ("source marker", "yes/"),
        (". ./marker", "yes/"),
    ] {
        let (_, out, err) = eval_at(
            &format!("path=(lib); {command}; print $project/$library"),
            dir.path(),
        );
        assert_eq!(err, "");
        assert_eq!(out.trim_end(), expected);
    }
    for setup in ["path=(missing)", "unset PATH", "PATH=''", "path=()"] {
        let (_, out, err) = eval_at(&format!("{setup}; . marker; print x$project"), dir.path());
        assert!(err.contains("no such file or directory"), "{setup}: {err}");
        assert_eq!(out, "x\n", "{setup}");
    }
    let (_, out, err) = eval_at("path=(.); . marker; print $project", dir.path());
    assert_eq!((out.as_str(), err.as_str()), ("yes\n", ""));
}

#[test]
fn bare_command_lookup_and_commands_parameter_follow_the_shell_path() {
    let dir = tempdir().unwrap();
    let tool = dir.path().join("lookup-marker.EXE");
    fs::write(&tool, []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (setup, found) in [
        ("unset PATH", 0),
        ("PATH=''", 0),
        ("path=()", 0),
        ("path=(.)", 1),
    ] {
        let (_, out, err) = eval_at(
            &format!(
                "{setup}; zmodload zsh/parameter; command -v lookup-marker.EXE >/dev/null; print $? ${{+commands[lookup-marker.EXE]}}"
            ),
            dir.path(),
        );
        assert_eq!(err, "", "{setup}");
        assert_eq!(out, format!("{} {found}\n", 1 - found), "{setup}");
    }
}

#[test]
fn plugin_identity_and_evaluation_frames_follow_the_execution_scope() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("plugin.zsh"),
        r#"f() {
        print -r -- "$0 $ZSH_ARGZERO $ZSH_EVAL_CONTEXT $ZSH_SUBSHELL"
        eval 'print -r -- $zsh_eval_context[-1]'
        (print -r -- "$(print -r -- $ZSH_EVAL_CONTEXT $ZSH_SUBSHELL)")
    }
    f
    print -r -- "$0 $ZSH_EVAL_CONTEXT""#,
    )
    .unwrap();
    let (status, out, err) = eval_at(
        r#"
        [[ $ZSH_NAME == zsh && -n $ZSH_PATCHLEVEL && -n $ZETA_VERSION && $ZSH_VERSION == 5.* ]] || exit 1
        source plugin.zsh
        print -r -- "$0 $ZSH_ARGZERO $ZSH_EVAL_CONTEXT $ZSH_SUBSHELL"
        unset ZSH_VERSION
        [[ -z ${ZSH_VERSION+x} ]]
    "#,
        dir.path(),
    );
    assert_eq!(err, "");
    assert_eq!(status.last, 0);
    assert_eq!(
        out,
        "f zsh toplevel:file:shfunc 0\neval\ntoplevel:file:shfunc:cmdsubst 2\nplugin.zsh toplevel:file\nzsh zsh toplevel 0\n"
    );
    for name in ["ZSH_EVAL_CONTEXT", "zsh_eval_context", "ZSH_SUBSHELL"] {
        assert!(eval(&format!("unset {name}")).2.contains("read-only"));
    }
}

#[test]
fn autoload_rechecks_an_automatic_fpath_entry() {
    let dir = tempdir().unwrap();
    let lib = dir.path().join("functions");
    #[cfg(windows)]
    platform::fixture_directory(&lib, "FW");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir(&lib).unwrap();
        fs::set_permissions(&lib, fs::Permissions::from_mode(0o777)).unwrap();
    }
    fs::write(lib.join("hello"), "print loaded").unwrap();
    let script = "fpath=(functions); autoload -Uz hello; hello";
    let mut state = new_runtime("zsh", dir.path().to_owned(), &[]);
    assert_eq!(eval_in(script, state.clone()).1, "loaded\n");
    state.automatic_fpath = Arc::new(HashSet::from([lib]));
    let (status, out, err) = eval_in(script, state);
    assert_ne!(status.last, 0);
    assert!(out.is_empty());
    assert!(err.contains("function definition file not found"), "{err}");
}

#[test]
fn default_library_loads_standard_functions_and_obeys_replacement() {
    expect(
        "autoload -Uz is-at-least compinit add-zsh-hook vcs_info; autoload +X is-at-least compinit add-zsh-hook vcs_info && is-at-least 5.9 && ! is-at-least 6 && zstyle ':vcs_info:*' enable none && vcs_info && (( $+functions[VCS_INFO_detect_git] )) && add-zsh-hook precmd example && print $precmd_functions",
        0,
        "example\n",
    );
    expect(
        "fpath=(); autoload -Uz is-at-least; autoload +X is-at-least 2>/dev/null",
        1,
        "",
    );
}

#[test]
fn command_lookup_reports_functions_and_silently_misses_optional_programs() {
    expect(
        "f() { : }; command -v f; command -v definitely_absent_t76",
        1,
        "f\n",
    );
}

#[test]
fn typeset_silent_controls_repeated_local_declarations() {
    expect(
        "f() { local answer=42; local answer; setopt typeset_silent; local answer; typeset -p answer }; f",
        0,
        "answer=42\ntypeset answer=42\n",
    );
}

#[test]
fn posix_argzero_reads_original_invocation_even_after_parameter_assignment() {
    expect(
        "ZSH_ARGZERO=custom; f() { emulate -L zsh; print $0; setopt posixargzero; print $0 $ZSH_ARGZERO; unsetopt posixargzero; print $0 }; f",
        0,
        "f\nzsh custom\nf\n",
    );
    assert!(
        eval("setopt posixargzero; 0=custom")
            .2
            .contains("read-only variable: 0")
    );
}

#[test]
fn nested_functions_remember_their_definition_file_after_source_returns() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("library"),
        "\nouter() {\n  inner() { print -r -- $funcsourcetrace[1] $funcfiletrace[1] }; inner\n}\n",
    )
    .unwrap();
    let (status, out, err) = eval_at("source library; outer; inner", dir.path());
    assert_eq!(status.last, 0);
    assert_eq!(err, "");
    let file = dir.path().join("library");
    let file = file.display();
    assert_eq!(out, format!("{file}:3 {file}:3\n{file}:3 zsh:1\n"));
}

#[cfg(windows)]
#[test]
fn command_table_includes_extensionless_names_in_pathext_order() {
    let dir = tempdir().unwrap();
    for name in ["sample.exe", "sample.cmd"] {
        fs::write(dir.path().join(name), []).unwrap();
    }
    let (status, out, err) = eval_at(
        "path=(.); PATHEXT='.CMD;.EXE'; print ${commands[sample]:t} ${commands[sample.exe]:t}",
        dir.path(),
    );
    assert_eq!(status.last, 0);
    assert_eq!(err, "");
    assert_eq!(out, "sample.cmd sample.exe\n");
}

#[test]
fn exact_reverse_subscript_index_matches_literal_metacharacters() {
    expect(
        "a=('a?' ab 'a?'); print ${a[(Ie)a?]} ${a[(ie)a?]} ${a[(Ie)a*]}",
        0,
        "3 1 0\n",
    );
}

#[test]
fn function_listings_indent_syntax_and_keep_quoted_whitespace() {
    expect(
        "foo() { : && !; ( print 'x  y' ) | { :; } }; functions -x 2 foo",
        0,
        "foo () {\n  : && !\n  (\n    print 'x  y'\n  ) | {\n    :\n  }\n}\n",
    );
    expect(
        "parent() { f g() { :; } }; which -x0 parent",
        0,
        "parent () {\nfunction f g {\n:\n}\n}\n",
    );
}

#[test]
fn eval_parse_error_uses_the_evaluated_source_location() {
    let (status, _, err) = eval("f() { eval ':\n! | :'; }; f");
    assert_eq!(status.last, 1);
    assert_eq!(err, "(eval):2: parse error near `|'\n");
}

#[test]
fn arithmetic_output_base_is_local_to_the_expression() {
    expect(
        "typeset -i10 dec; print $(( [#16] x=31, dec=17, x )) $x $dec $((31)); setopt cbases; print $(( [#16] -31 )) $(( [##16] -31 ))",
        0,
        "16#1F 16#1F 17 31\n-0x1F -1F\n",
    );
}

#[test]
fn quote_options_apply_within_each_quoted_segment() {
    expect(
        r#"setopt rcquotes posixstrings
           show() { print -r -- 'that''s it' left$'x\0y'right }
           show
           unsetopt rcquotes posixstrings
           print -r -- 'a''b' $'x\0y'
           show"#,
        0,
        "that's it leftxright\nab x\0y\nthat's it leftx\0yright\n",
    );
}

#[test]
fn whole_array_and_implicit_ksh_element_assignments() {
    expect(
        "a=(left right); setopt ksharrays; a+=x; a[@]+=more; print -l -- \"${a[@]}\"; a=one; print -l -- \"${a[*]}\"",
        0,
        "leftx\nright\nmore\none right more\n",
    );
}

#[test]
fn function_listing_completes_pending_here_documents() {
    expect(
        "sample() { print 'a  b'<<END }; functions -x2 sample\nEND",
        0,
        "sample () {\n  print 'a  b' <<END\nEND\n}\n",
    );
    expect(
        "sample() { { read answer <<END; }; print -r -- \"$answer\"; }\nvalue\nEND\neval \"$(functions sample)\"; sample",
        0,
        "value\n",
    );
}

#[test]
fn read_pops_one_editor_buffer_preserving_bytes_and_field_splitting() {
    expect(
        r#"print -z -- old; print -rz -- $'a b\nc'; read -rz first rest; print -r -- "$first|$rest"; read -z; print "$REPLY"; read -z; print "$?:$REPLY""#,
        0,
        "a|b\nc\nold\n1:\n",
    );
    expect(
        r#"print -rz -- $'\xff'; read -rz; print $(( [#16] #REPLY ))"#,
        0,
        "16#FF\n",
    );
}

#[test]
fn printf_formats_nonfinite_constants_and_signed_zero() {
    expect(
        "Infinity=4; printf '%.1f %F %g %E %.1f' Infinity nan NaN -inf -0.0",
        0,
        "inf NAN nan -INF -0.0",
    );
}

#[test]
fn loop_control_obeys_the_enclosing_shell_and_argument_count() {
    let (status, out, err) = eval("f() {\n break\n}; f");
    assert_eq!(status.last, 1);
    assert!(out.is_empty());
    assert_eq!(
        err,
        "f:break:1: not in for, while, until, select, or repeat loop\n"
    );
    expect(
        "f() { break 9 }; for x in a b; do print $x; f; done; print done",
        0,
        "a\ndone\n",
    );
    let (status, out, err) = eval("for x in a b; do (continue; print no); done");
    assert_eq!(status.last, 1);
    assert!(out.is_empty());
    assert_eq!(
        err.matches("not in same subshell as first enclosing loop")
            .count(),
        2
    );
    expect(
        "false; for x in $(print value; false); do print $?:$x; done",
        0,
        "1:value\n",
    );
}

#[test]
fn namespaced_array_shift_keeps_explicit_targets_in_diagnostics() {
    let (status, out, err) = eval(
        "() { local -a .ns.items=(one two); shift .ns.items; print \"${.ns.items}\"; shift 3 .ns.items argv } a",
    );
    assert_eq!(status.last, 1);
    assert_eq!(out, "two\n");
    assert_eq!(
        err,
        "(anon):shift: shift count must be <= ${#.ns.items}\n(anon):shift: shift count must be <= ${#argv}\n"
    );
}

#[test]
fn glob_subscripts_slice_the_sorted_matches() {
    expect(
        ": >c; : >a; : >b; i=2; print -r -- ?([i,-1]); print start ?([-99,2]) ?([3,1]) end; print ?(.,/[2])",
        0,
        "b c\nstart a b end\nb\n",
    );
}

#[test]
fn getopts_tracks_clusters_and_preserves_plus_for_option_arguments() {
    expect(
        "set -- +ax -bval; while getopts :ab: opt; do print \"$opt/$OPTARG/$OPTIND\"; done; print $OPTIND",
        0,
        "+a//1\n?/+x/1\nb/val/3\n3\n",
    );
    expect(
        "set -- -x +a; getopts -p :a opt; print \"$opt/$OPTARG/$OPTIND\"; getopts -p :a opt; print $?",
        0,
        "?/x/2\n1\n",
    );
}

#[test]
fn sourcing_null_resets_status_like_an_empty_script() {
    expect("false; . /dev/null", 0, "");
}

#[test]
fn pwd_and_logical_directory_use_the_same_path_spelling() {
    expect("cd sub; [[ $(pwd) = $PWD ]]", 0, "");
}

#[test]
fn closed_input_is_eof_and_reclosing_a_named_descriptor_fails() {
    expect("value=old; read value <&-; print \"$?:$value\"", 0, "1:\n");
    let (status, _, err) = eval("exec {hold}<&0; exec {hold}<&-; read {hold}<&-");
    assert_eq!(status.last, 1);
    assert!(err.contains("failed to close file descriptor 10"), "{err}");
}

#[test]
fn reversed_slice_assignment_inserts_and_preserves_the_tail() {
    expect(
        "a=(a b c); a[3,1]=(x y); print -r -- \"$a\"; a[7,3]=z; print -l -- \"${a[@]}\"",
        0,
        "a b x y c\na\nb\nx\ny\nc\n\nz\n",
    );
}

#[test]
fn positional_append_keeps_existing_values_and_extends_argv() {
    expect(
        "0=base; 0+=0; set -- one two; 2+=suffix; 4+=end; print -r -- \"$0/$#/$1/$2/$3/$4\"",
        0,
        "base0/4/one/twosuffix//end\n",
    );
}
#[test]
fn unset_patterns_remove_matching_parameters_and_exports() {
    expect(
        r#"export TEST_LC_A=1; TEST_LC_B=2; TEST_LANG=keep; unset -m 'TEST_LC_*'; print ":${TEST_LC_A}:${TEST_LC_B}:$TEST_LANG"; unset -m 'TEST_LC_*'"#,
        1,
        ":::keep\n",
    );
}

#[test]
fn eval_round_trips_multiline_and_nul_quoted_arguments() {
    expect(
        r#"a=$'a\nb\0c'; eval "set -- ${(q+)a} ${(qqqq)a}"; [[ $1 == "$a" && $2 == "$a" ]] && print ok"#,
        0,
        "ok\n",
    );
}

#[test]
fn argv_edits_preserve_the_function_arguments() {
    expect(
        "f() { shift; argv+=(tail); argv[2]=updated; print -l -- \"$@\" }; f skip first second",
        0,
        "first\nupdated\ntail\n",
    );
}

#[test]
fn print_reports_the_invalid_descriptor_operand_in_eval() {
    let (status, out, err) = eval("eval 'print -u $missing Another word'");
    assert_eq!(status.last, 1);
    assert!(out.is_empty());
    assert_eq!(err, "(eval):print:1: number expected after -u: Another\n");
}

#[test]
fn completion_expansions_keep_ranges_pattern_quotes_and_variable_separators() {
    expect(
        r#"
        setopt extendedglob
        xs=({c..a} {α..γ})
        print -r -- "$xs" "${(M)xs[1]##z*}"
        sep=, items='left,right,'
        a=( "${(@ps.$sep.)items}" )
        print -r -- "$#a|${a[1]}|${a[2]}|${a[3]}"
        text='A(B)'; [[ $text = ${(b)~text} ]] && print literal
        set -- x - yes -
        print $(( argv[(ib:2:)-] ))
    "#,
        0,
        "c b a α β γ \n3|left|right|\nliteral\n2\n",
    );
}

#[test]
fn matched_parameter_listing_preserves_types_and_honors_hidden_values() {
    expect(
        r#"
        zmodload zsh/parameter
        vals=(red blue)
        typeset -H hidden_label=blue
        list() {
            local tmp
            print -r -- "$parameters[vals] $parameters[hidden_label] $parameters[tmp] $parameters[path]"
            typeset -m vals hidden_label
        }
        list
    "#,
        0,
        "array scalar-hideval scalar-local array-special\nvals=( red blue )\n",
    );
}

#[test]
fn named_references_follow_the_declaring_scope() {
    expect(
        "v=outer; f() { local v=inner; local -nu ref=v; ref+=x; print $ref $v }; f; typeset -n a=v; typeset -n b=a; b+=y; print $v",
        0,
        "outerx inner\nouterxy\n",
    );
    expect(
        "typeset -n item=words; item=(one two); item[2]=end; print $words",
        0,
        "one end\n",
    );
    let (_, _, err) = eval("typeset -n a=b; typeset -n b=a");
    assert!(err.contains("self reference"));
}

#[test]
fn match_lengths_and_clobber_overrides() {
    expect(
        "s=abcde; print ${(N)s#ab*} ${(N)s##ab*} ${(N)s%*de} ${(N)s%zz}",
        0,
        "2 5 2 0\n",
    );
    let (s, out, err) = eval(
        "setopt NO_CLOBBER; print one >f; print bad >f; read v <f; print $v; print two >|f; read v <f; print $v; print three >!f; read v <f; print $v",
    );
    assert_eq!(s.last, 0);
    assert_eq!(out, "one\ntwo\nthree\n");
    assert!(err.contains("file exists: f"), "{err}");
}

#[test]
fn unset_and_keyed_assignment_through_named_references() {
    expect(
        "typeset -A h; typeset -n r=h; r=([tag]=blue); print $h[tag]; unset 'r[tag]'; print ${#h}; r=([tag]=green); unset -n r; print $h[tag]",
        0,
        "blue\n0\ngreen\n",
    );
    expect(
        "v=outer; f() { local v=inner; local -nu r=v; unset r; print $v }; f; print ${v:-gone}",
        0,
        "inner\ngone\n",
    );
}

#[test]
fn read_timeout_trap_and_coprocess_channels() {
    let dir = tempdir().unwrap();
    let (input, mut sender) = platform::pipe().unwrap();
    let (mut receiver, output) = platform::pipe().unwrap();
    let fds: Descriptors = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut s = Interactive::with_io(dir.path().into(), fds, false).unwrap();
    let fds = s.fds.clone();
    s.shell.coprocess = Some([Arc::new(input), Arc::new(output)]);
    assert_eq!(
        s.shell
            .builtin(b"read", &[b"-pt0".to_vec()], &fds)
            .unwrap()
            .unwrap(),
        1
    );
    s.shell.host = Some(Default::default());
    s.shell.traps.insert("TERM".into(), b"handled=yes".to_vec());
    sender.write_all(b"answer\n").unwrap();
    signals::queue(15);
    let code = s
        .shell
        .builtin(b"read", &[b"-p".to_vec(), b"reply".to_vec()], &fds)
        .unwrap()
        .unwrap();
    assert_eq!(code, 0);
    assert_eq!(s.shell.get("handled").unwrap().scalar(), b"yes");
    assert_eq!(s.shell.get("reply").unwrap().scalar(), b"answer");
    s.shell
        .builtin(b"print", &[b"-p".to_vec(), b"done".to_vec()], &fds)
        .unwrap()
        .unwrap();
    let mut check = [0; 5];
    receiver.read_exact(&mut check).unwrap();
    assert_eq!(&check, b"done\n");
}

#[test]
fn compound_foreground_tails_only_copy_back_supported_state() {
    let dir = tempdir().unwrap();
    let mut s = Interactive::with_io(dir.path().into(), Descriptors::new(), false).unwrap();
    s.shell.worker = Some("zeta".into());
    s.shell
        .evaluate(
            b"consume() { read value; echo \"$value\"; }; recurse() { recurse; };",
            "test",
            &s.fds,
        )
        .unwrap();
    for (code, supported) in [
        ("cat | { read v; print -- \"$v\"; }", true),
        ("cat | while read -r line; do echo \"$line\"; done", true),
        ("cat | { read v; answer=$v; grep x; }", true),
        ("cat | { read v; cd elsewhere; }", false),
        ("cat | { print -v changed word; }", false),
        ("cat | ( cd elsewhere )", true),
        ("cat | consume", true),
        ("cat | recurse", false),
    ] {
        let script = zeta_parse::parse(code).unwrap();
        assert_eq!(
            s.shell
                .group_tail(script.list[0].first.commands.last().unwrap()),
            supported,
            "{code}"
        );
    }
}

#[test]
fn pipeline_assignments_survive_the_worker_boundary() {
    let dir = tempdir().unwrap();
    let fds = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut parent = Interactive::with_io(dir.path().into(), fds, false).unwrap();
    let mut worker = parent.shell.clone();
    let mut packet = tempfile().unwrap();
    packet.write_all(&[1]).unwrap();
    let packet = Arc::new(packet);
    worker.pipeline_result = Some(packet.clone());
    worker
        .evaluate(
            b"value=one; read -A list <<< 'x y'; ( value=private ); final=$value",
            "test",
            &parent.fds,
        )
        .unwrap();
    packet.as_ref().write_all(&80u32.to_le_bytes()).unwrap();
    packet.as_ref().write_all(b"partial").unwrap();
    parent
        .shell
        .restore_pipeline_result(&packet, &parent.fds)
        .unwrap();
    assert_eq!(parent.shell.get("value").unwrap().scalar(), b"one");
    assert_eq!(parent.shell.get("list").unwrap().fields(), [b"x", b"y"]);
    assert_eq!(parent.shell.get("final").unwrap().scalar(), b"one");
}

#[test]
fn times_reports_both_pairs_of_cpu_times() {
    let (status, out, err) = eval("times");
    assert_eq!((status.last, err.as_str()), (0, ""));
    let rows = out
        .lines()
        .map(|s| s.split_whitespace().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.len(), 2);
        for time in row {
            let (mins, seconds) = time.strip_suffix('s').unwrap().split_once('m').unwrap();
            assert!(mins.parse::<u64>().is_ok() && seconds.parse::<f64>().is_ok());
        }
    }
}

#[test]
fn timefmt_reports_peak_resident_memory_for_the_shell() {
    let (status, _, err) = eval("TIMEFMT='%J %M'; time");
    assert_eq!(status.last, 0);
    let peak = err.lines().next().unwrap().strip_prefix("shell ").unwrap();
    assert!(peak.parse::<u64>().unwrap() > 0);
}

#[cfg(target_os = "linux")]
#[test]
fn descriptor_limits_remain_local_to_the_shell_scope() {
    let hard = platform::get_limit(libc::RLIMIT_NOFILE).unwrap()[1];
    let (status, out, err) = eval(
        "ulimit -n 8; (ulimit -Sn 4; ulimit -Sn); ulimit -Sn; ulimit -Hn; limit descriptors; limit -s; unlimit descriptors; ulimit -Sn",
    );
    assert_eq!((status.last, err.as_str()), (0, ""));
    let hard = if hard == libc::RLIM_INFINITY {
        "unlimited".into()
    } else {
        hard.to_string()
    };
    assert_eq!(out, format!("4\n8\n{hard}\ndescriptors     8\n{hard}\n"));
}

#[test]
fn named_fds_and_dump_substitutions() {
    expect(
        r#"a=(suggest accept); b=(.\* _\* ${a/#/autosuggest-}); w=(autosuggest-suggest self-insert _helper .builtin); print -l -- ${w:#${(j:|:)~b}}; print ${a/%/!}"#,
        0,
        "self-insert\nsuggest! accept!\n",
    );
    expect(
        "exec {fd}>dump; print hello >&$fd; exec {fd}>&-; read value < dump; print $value; f=(/t/_a /t/_b /t/skip); a=(_a _b); print ${${(M)f:#*/(${(~j.|.)a})}:t}; print ${(Oa)a}",
        0,
        "hello\n_a _b\n_b _a\n",
    );
}
#[test]
fn glob_owner_and_permission_tests_use_file_metadata() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, b"").unwrap();
    let (uid, _, mode) = platform::file_access(&path, &path.metadata().unwrap(), true).unwrap();
    let (status, out, err) = eval_at(
        &format!(
            "setopt extendedglob; a=(file(N-u{uid})); b=(file(N-^u{uid})); c=(file(N-f:o+w:)); print ${{#a}} ${{#b}} ${{#c}}"
        ),
        dir.path(),
    );
    assert_eq!(status.last, 0);
    assert_eq!(err, "");
    assert_eq!(out, format!("1 0 {}\n", usize::from(mode & 0o002 != 0)));
}
#[test]
fn trap_scopes_preserve_status_and_suppress_test_failures() {
    expect(
        "setopt errexit; f() { { exit 3 } always { (false); print continued }; }; f",
        3,
        "continued\n",
    );
    expect(
        "inner() { trap 'return 3' EXIT; return 2 }; outer() { inner; return 1 }; outer; print $?",
        0,
        "3\n",
    );
    expect(
        "setopt errexit; f() { { return 3 } always { false }; }; f",
        3,
        "",
    );
    expect(
        "trap 'print end:$?' EXIT; f() { trap 'print local:$?' EXIT; return 7 }; f; print status:$?; false",
        1,
        "local:7\nstatus:7\nend:1\n",
    );
    expect(
        "trap 'print err:$?' ZERR; if false; then print bad; fi; false && print bad; ! true; false; print done",
        0,
        "err:1\ndone\n",
    );
    expect(
        "TRAPINT() { print sig:$1 }; kill -s INT $$; kill -l 143; trap - INT",
        0,
        "sig:2\nTERM\n",
    );
    expect(
        "f() { setopt errreturn; false; print bad }; f; print status:$?",
        1,
        "",
    );
}

#[test]
fn autoloaded_functions_share_normal_scopes_and_cache_their_source() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("greet"),
        b"local greeting=hello; print $greeting $1",
    )
    .unwrap();
    fs::write(
        dir.path().join("wrapped"),
        b"wrapped() { print wrapper $1 }",
    )
    .unwrap();
    let (s, out, err) = eval_at(
        "FPATH=.; autoload -Uz greet; autoload -k wrapped; autoload +X greet; print bad > greet; greet world; wrapped yes; print ${+greeting}; unfunction greet; whence -w greet",
        dir.path(),
    );
    assert_eq!(err, "");
    assert_eq!(s.last, 1);
    assert!(out.starts_with("hello world\nwrapper yes\n0\n"), "{out}");
}
#[test]
fn modules_load_dependencies_and_respect_selective_features() {
    expect(
        "zmodload -F zsh/datetime p:EPOCHSECONDS; zmodload -lF zsh/datetime; zmodload -Fe zsh/datetime -b:strftime; print $?; zmodload zsh/computil; zmodload -e zsh/zle zsh/complete; print $?; zmodload -u zsh/complete 2>/dev/null; print $?; zmodload -u zsh/computil zsh/complete; zmodload -e zsh/complete",
        1,
        "-b:strftime\n+p:EPOCHSECONDS\n-p:EPOCHREALTIME\n-p:epochtime\n0\n0\n1\n",
    );
}
#[test]
fn utilities_and_math_are_callable_through_feature_dispatch() {
    expect(
        "zstyle ':test:*' tag base; zstyle :test:exact tag specific; zstyle -s :test:exact tag value; print $value; zmodload zsh/mathfunc; print $((int(sqrt(81)))) ; TZ=UTC strftime '%F %T' 0; f() { local -A opts; zparseopts -D -A opts - a b:; print $opts[-b] $argv; }; f -ab2 remaining",
        0,
        "specific\n9\n1970-01-01 00:00:00\n2 remaining\n",
    );
}
#[test]
fn emulation_restores_function_options() {
    expect(
        "f() { emulate -L ksh; emulate; }; f; emulate",
        0,
        "ksh\nzsh\n",
    );
}
#[test]
fn scripts_keep_bangs_literal_with_bang_hist_enabled() {
    expect(
        "setopt BANG_HIST\nprint !!\nprint -s 'echo first'\nfc -ln\nprint $HISTSIZE $SAVEHIST",
        0,
        "!!\necho first\n30 0\n",
    );
}

#[test]
fn extended_patterns_share_captures_and_character_boundaries() {
    expect(
        r#"setopt extendedglob
        [[ AbBA7 = (#ib)([a-bA-B]##)([[:digit:]]) ]] && print $match $mbegin $mend
        [[ ABab = (#l)abAB ]] || print upper-is-literal
        [[ readme = (#a1)raedme && readme = (#a1)reedme && readme = (#a1)readmee && readme = (#a1)readm ]]
        print $?
        case café in (^x*~*z)) print ok;; esac
        x=café; print "${x%?}" "${x#(ca|xx)}" "${x/(#i)AF/_}"
        [[ 'a*b' = 'a*'? && a = (a|b)# && q != [!q] ]] && print mixed"#,
        0,
        "AbBA 7 1 5 4 5\nupper-is-literal\n0\nok\ncaf fé c_é\nmixed\n",
    );
}
#[test]
fn filenames_expand_after_substitutions_and_before_redirects() {
    expect(
        r#"print *.log $(print old >sub.log); print new >s*.log; <sub.log
        x='*.log'; print -r -- $x "$x" $~x '*.log' \*.log
        a=(sub/*.txt(N) *.log); print $a; a=(*.new $( : > file.new )); print $a
        noglob print *.log; print {s*,missing*}(N)
        print literal <<< *.log"#,
        0,
        "sub.log\nnew\n*.log *.log sub.log *.log *.log\nsub.log\nfile.new\n*.log\nsub sub.log\nliteral\n",
    );
    let dir = tempdir().unwrap();
    for f in ["a", "b"] {
        fs::write(dir.path().join(f), b"keep").unwrap();
    }
    let (status, _, err) = eval_at("unsetopt multios; print literal > [ab]", dir.path());
    assert_eq!((status.last, err.as_str()), (0, ""));
    assert_eq!(fs::read(dir.path().join("[ab]")).unwrap(), b"literal\n");
    for f in ["a", "b"] {
        assert_eq!(fs::read(dir.path().join(f)).unwrap(), b"keep");
    }
    let (status, out, err) = eval_at("print both >[ab]; print more >>{a,b}; <{a,b}", dir.path());
    assert_eq!(
        (status.last, out.as_str(), err.as_str()),
        (0, "both\nmore\nboth\nmore\n", "")
    );
    let (_, _, err) = eval_at("print lost > missing*(N)", dir.path());
    assert!(err.contains("redirection failed (no match)"));
}

#[test]
fn glob_options_apply_per_command_and_per_pattern() {
    expect(
        r#"setopt csh_null_glob
        print missing* sub* missing2*
        (print missing* literal) 2>/dev/null || print all-missing
        print sub* missing*(N)
        setopt null_glob; print a missing* b
        unsetopt null_glob csh_null_glob nomatch; print missing*
        setopt no_glob; [[ -o NO_GLOB ]] && print s*; unsetopt no_glob; print s*"#,
        0,
        "sub\nall-missing\nsub\na b\nmissing*\ns*\nsub\n",
    );
    let (s, out, err) = eval("print missing*; print lost");
    assert_eq!((s.last, out.as_str()), (1, ""));
    assert!(err.contains("no matches found: missing*"));
}

#[test]
fn glob_qualifiers_filter_sort_select_and_modify_names() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    for (f, size, time) in [
        ("b.txt", 5, 3),
        ("a.log", 3, 1),
        ("c.txt", 1, 2),
        (".dot", 0, 0),
    ] {
        let file = fs::File::create(root.join(f)).unwrap();
        file.set_len(size).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + time))
            .unwrap();
    }
    fs::write(root.join("sub/name.txt"), b"").unwrap();
    let (status, out, err) = eval_at(
        r#"print *(.on); print *(/); print *(.om); print *(.L+3)
        print *(.[2]) *(.[-1]); print sub/*(:t) sub/*(:h) sub/*(:r) sub/*(:e)
        print *(.D); setopt glob_dots; print *(.); unsetopt glob_dots; print *(.)
        setopt extendedglob; print **/*.txt~sub/*
        print **/*.txt; print ***/*.txt; print (#i)SuB/NAME.TXT; print (.dot|absent)"#,
        root,
    );
    assert_eq!((status.last, err.as_str()), (0, ""));
    assert_eq!(
        out,
        concat!(
            "a.log b.txt c.txt\nsub\nb.txt c.txt a.log\nb.txt\n",
            "b.txt c.txt\nname.txt sub sub/name txt\n.dot a.log b.txt c.txt\n.dot a.log b.txt c.txt\n",
            "a.log b.txt c.txt\nb.txt c.txt\nb.txt c.txt sub/name.txt\nb.txt c.txt sub/name.txt\nsub/name.txt\n.dot\n"
        )
    );
}

#[cfg(unix)]
#[test]
fn recursive_globs_follow_links_only_for_three_stars() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("real")).unwrap();
    fs::write(root.join("real/bin"), b"").unwrap();
    fs::set_permissions(root.join("real/bin"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("real", root.join("link")).unwrap();
    symlink("absent", root.join("dangling")).unwrap();
    symlink("..", root.join("real/back")).unwrap();
    let (s, out, err) = eval_at("print *(@); print **/bin(*); print ***/bin(*)", root);
    assert_eq!((s.last, err.as_str()), (0, ""));
    assert_eq!(out, "dangling link\nreal/bin\nlink/bin real/bin\n");
}

#[cfg(windows)]
#[test]
fn drive_globs_preserve_spelling_and_respect_hidden_attributes() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Sub")).unwrap();
    fs::write(root.join("Sub/Tool.EXE"), b"").unwrap();
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .attributes(2)
        .open(root.join("Sub/secret.txt"))
        .unwrap();
    let source = format!(
        r#"print sub\*.exe(*) ; print 'Sub\'*(D:t); print '{}'/*.exe(:t); print Sub/*(:t); print {}\*.EXE(:t)"#,
        root.join("Sub").display(),
        root.join("Sub").display().to_string().replace(' ', "' '")
    );
    let (s, out, err) = eval_at(&source, root);
    assert_eq!((s.last, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "sub/Tool.EXE\nTool.EXE secret.txt\nTool.EXE\nTool.EXE\nTool.EXE\n"
    );
}

#[test]
fn capture_offsets_and_empty_matches_survive_parameter_replacement() {
    expect(
        r#"setopt extendedglob
        x=abcb; print ${x//(#b)(b)/$mbegin[1]} $match $mend
        x=ab; print ${x//z#/Q} ${x/z#/Q}
        [[ xxx = (#a1)?? ]] && [[ x != (#a1)?? ]] && [[ A != (#i)[a-z] ]]
        print $?
        case abc in (#b)(a)(b)c) print $match $mbegin $mend;; esac"#,
        0,
        "a2c4 b 4\nQaQb Qab\n0\na b 1 2 1 2\n",
    );
}

#[test]
fn posix_classes_can_be_combined_and_negated() {
    for (class, yes, no) in [
        ("alpha", "Z", "1"),
        ("alnum", "1", "*"),
        ("blank", " ", "x"),
        ("cntrl", "\t", "z"),
        ("digit", "3", "z"),
        ("graph", "!", " "),
        ("lower", "q", "Q"),
        ("print", " ", "\t"),
        ("punct", "?", "3"),
        ("space", "\t", "."),
        ("upper", "A", "a"),
        ("xdigit", "F", "g"),
    ] {
        let p = pattern::Pattern::compile(
            format!("[[:{class}:]_]").as_bytes(),
            false,
            Default::default(),
        )
        .unwrap();
        assert!(
            p.matches(yes.as_bytes()) && p.matches(b"_") && !p.matches(no.as_bytes()),
            "{class}"
        );
    }
}

fn expect(code: &str, want: i32, text: &str) {
    let (status, stdout, stderr) = eval(code);
    assert_eq!(
        (status.last, stdout.as_str(), stderr.as_str()),
        (want, text, ""),
        "{code}"
    );
}

#[test]
fn list_status_and_short_circuit() {
    expect(
        "false && echo $x || echo $?; ! false && true || false; exit 42; echo skipped",
        42,
        "1\n",
    );
    let (status, _, _) = eval("! false | (exit 31) | true");
    assert_eq!(
        status,
        Status {
            last: 1,
            pipeline: vec![1, 31, 0]
        }
    );
}
#[test]
fn groups_subshells_and_last_pipeline_stage_own_the_right_state() {
    expect(
        "(cd sub; print inside >f); { cd sub; <f; }; ( exit 7 ); echo $?; : | cd ..; <sub/f",
        0,
        "inside\n7\ninside\n",
    );
    expect("false | { f() { echo final; }; }; f", 0, "final\n");
}
#[test]
fn functions_and_nonlocal_control() {
    expect(
        "f() { return 17; echo lost; }; g() { if f; then false; else echo $?; fi; }; g; f; ! return; : ",
        17,
        "17\n",
    );
    expect("f() { (exit 8); exit; }; f; echo lost", 8, "");
    expect("() { while return 13; do :; done }; echo $?", 0, "13\n");
}
#[test]
fn loops_lists_and_cases() {
    expect(
        "for HOME in sub; do cd; print yes >f; done; cd ..; <sub/f",
        0,
        "yes\n",
    );
    expect(
        "for v in 'two words' a b; do echo x; done; for v in; do false; done; echo $?",
        0,
        "x\nx\nx\n0\n",
    );
    expect(
        "while false; do echo wrong; done; until true; do echo wrong; done; echo $?",
        0,
        "0\n",
    );
    expect(
        "f() { while true; do return 23; done }; f; echo $?; g() { until false; do return 24; done }; g; echo $?",
        0,
        "23\n24\n",
    );
    expect(
        "case b in a|b) print yes ;& c) print also ;| d) false ;; esac; case no in match) false ;; esac",
        0,
        "yes\nalso\n",
    );
}
#[test]
fn literal_words_and_unsupported_expansions() {
    expect(
        r#"false; print -rl -- a" b"'c' '' '$x' "\$x" \* "s:$?" \~"#,
        0,
        "a bc\n\n$x\n$x\n*\ns:1\n~\n",
    );
    expect(
        "setopt no_glob; print -rl -- * a[bc] {a,b} $((2))",
        0,
        "*\na[bc]\na\nb\n2\n",
    );
    for raw in [">(echo x)"]
        .into_iter()
        .chain(cfg!(windows).then_some("<(echo x)"))
    {
        let (status, out, err) = eval(&format!("! print {raw}; echo lost"));
        assert_eq!((status.last, out.as_str()), (1, ""), "{raw}");
        assert!(err.contains("not yet supported"), "{raw}: {err}");
    }
}
#[test]
fn echo_and_print_modes() {
    expect(
        r#"print -rl -- $'a\'b' $'\x21' {a','b}; echo -eE 'a\tb'; echo '\0101\123'; print '\101\q'"#,
        0,
        "a'b\n!\n{a,b}\na\tb\nA\\123\nAq\n",
    );
    expect(
        r#"echo -n A; echo -e 'B\tC\cignored' no; print -rl 'a\b' '' c; echo -E '\n'; echo -- -x; echo - -n"#,
        0,
        "AB\tCa\\b\n\nc\n\\n\n-- -x\n-n\n",
    );
}
#[test]
fn descriptors_are_ordered_scoped_and_shared() {
    expect(
        "{ echo one; echo two >&2; } 2>err |& { <&0; }; <err",
        0,
        "one\ntwo\ntwo\n",
    );
    expect(
        "f() { print first; print second >&2; } >&3; f 3>f 2>&1; print third >>f; <f; print again >|f; <f",
        0,
        "second\nfirst\nthird\nagain\n",
    );
    expect(
        "{ print X >&5; print Y >&4; } 4<>f 5>&4; <f; : 4<&-; print out",
        0,
        "X\nY\nout\n",
    );
    expect("print one >a >b; <a <b", 0, "one\none\n");
    let (s, out, err) = eval("print no 4>&- >&4; print $?");
    assert_eq!((s.last, out.as_str()), (0, "1\n"));
    assert!(err.contains("bad file descriptor"));
}
#[test]
fn heredocs_bind_by_index_and_definition_time() {
    expect(
        "f() { <<-'E'\n\t$x 'raw'\n\tE\n}; f; <<E\n\\$v\nE\n",
        0,
        "$x 'raw'\n$v\n",
    );
    expect("x=value; <<E\n$x\nE\n", 0, "value\n");
}
#[test]
fn large_pipeline_finishes_on_eof_or_early_close() {
    let line = "x".repeat(128 * 1024);
    let (s, out, err) = eval(&format!("echo '{line}' | {{ <&0; }} | {{ <&0; }}"));
    // The explicit dup also participates in zsh input multios; both copies
    // reference the same pipe and the second sees EOF.
    assert_eq!((s.last, out.len(), err.len()), (0, line.len() + 1, 0));
    let (s, _, _) = eval(&format!("{{ echo '{line}'; exit 19; }} | true"));
    assert_eq!(s.pipeline, vec![141, 0]);
}

#[test]
fn declarations_follow_dynamic_scope_and_preserve_types() {
    expect(
        "export outer=before; f(){ local -i outer=3+2; g; print $outer; }; g(){ (( outer *= 2 )); global=$outer; }; f; print $outer $global",
        0,
        "10\nbefore 10\n",
    );
    expect(
        "typeset -A h=(two blue one red); h[two]+=berry; print ${(ok)h} ${h[two]}; unset 'h[one]'; print ${#h}",
        0,
        "one two blueberry\n1\n",
    );
    expect(
        "a=(a '' c); a[-1]=d; a[1,2]=(x y); print ${a[(i)y]} ${a[(R)d]} ${a[-2,-1]}",
        0,
        "2 d y d\n",
    );
    let (s, out, e) = eval("readonly x=one; x=two; print lost");
    assert_eq!(s.last, 1);
    assert!(out.is_empty());
    assert!(e.contains("read-only variable: x"));
}
#[test]
fn parameters_keep_fields_through_quotes_slices_and_operators() {
    expect(
        r#"a=("two words" '' three); printf '<%s>\n' "${(@)a}"; print ${(j:,:)a}; print ${(s:,:)a[1]}; x=abcabc; print ${x#a*} ${x%*c} ${x/ab/Q} ${x:2:3}"#,
        0,
        "<two words>\n<>\n<three>\ntwo words,,three\ntwo words\nbcabc abcab Qcabc cab\n",
    );
    expect(
        "unset t62; print ${t62:=hi} ${t62:+yes} ${t62:-no}; f(){ print $#; }; x='hi there'; f $x; setopt SH_WORD_SPLIT; f $x; unsetopt shwordsplit; f $x",
        0,
        "hi yes hi\n1\n2\n1\n",
    );
    expect(
        "HOME=sub; print ~/foo {1..3} *; x='a b'; print -r -- ${(q)x}; indirect=x; print ${(UP)indirect}",
        0,
        "sub/foo 1 2 3 sub\na\\ b\nA B\n",
    );
}
#[test]
fn special_parameters_and_function_positions() {
    expect(
        r#"f(){ printf '[%s]' "$0" "$#" "$@"; print; shift; print "$*" "$1"; }; set -- one two; f 'x y' '' z; print "$@" "$#"; false | true; print "$?" "$pipestatus""#,
        0,
        "[f][3][x y][][z]\n z \none two 2\n0 1 0\n",
    );
    expect(
        "true foo; print $_; print $LINENO\nprint $LINENO; test $$ -gt 0 && test $RANDOM -lt 32768 && test $SECONDS -ge 0",
        0,
        "foo\n1\n2\n",
    );
}
#[test]
fn arithmetic_promotes_floats_and_short_circuits() {
    expect(
        "integer n=7; float f=3.5; print $((n/2)) $((n/f)); ((0 && ++n)); ((1 || 1/0)); let 'n=n**2'; print $n $((0 ? 1/0 : n-7))",
        0,
        "3 2.\n49 42\n",
    );
    expect(
        "a=(9); n=0; (( a[++n]++ )); print $n $a; x=1; print $((x++ + 4)); print $x",
        0,
        "1 10\n5\n2\n",
    );
    for bad in ["1/0", "2+", "3=4", "2#9"] {
        let (s, _, err) = eval(&format!("print $(({bad}))"));
        assert_eq!(s.last, 1);
        assert!(!err.is_empty());
    }
}
#[test]
fn eval_and_source_share_the_callers_parameters_and_functions() {
    expect(
        r#"print -r 'f(){ print "$x:$1"; }; x=new; return 9' >defs; x=old; source ./defs hello; print $?; eval 'x+=er'; f value; . ./defs; print $?"#,
        0,
        "9\nnewer:value\n9\n",
    );
    expect(
        "x=outer; print \"$(x=inner; print $x; print)\" $x; f(){ print $1; }; print \"$(f 'two words')\"",
        0,
        "inner outer\ntwo words\n",
    );
}
#[test]
fn test_shift_and_command_lookup() {
    expect(
        "set -- 'one two' ''; [ $# -eq 2 ] && test -z \"$2\"; print $?; shift; print $#; f(){ :; }; whence -w f print missing; print $?; type print",
        0,
        "0\n1\nf: function\nprint: builtin\nmissing: none\n1\nprint is a shell builtin\n",
    );
}

#[test]
fn zregexparse_plus_keeps_unvisited_sibling_completion_actions() {
    expect(
        r#"zmodload zsh/zutil
        zregexparse -c p1 p2 -- '(' /--/+ /on=/ '|' '/[]/' ':print option' ')' /end/
        print "$?:$p1:$p2""#,
        0,
        "option\n1:0:2\n",
    );
}

#[test]
fn reexpanding_an_array_keeps_its_elements_for_completion() {
    expect(
        r#"items=('one two' three); ref='$items'; expanded=(${(e)ref}); print -lr -- "$#expanded" "$expanded[@]""#,
        0,
        "2\none two\nthree\n",
    );
    expect(
        "setopt nonomatch; print -r -- ~zeta_test_unassigned_name",
        0,
        "~zeta_test_unassigned_name\n",
    );
}

#[test]
fn completion_expansions_preserve_literal_tildes_keys_and_quoted_array_fields() {
    expect(
        r#"setopt nonomatch extendedglob nullglob
        print -r -- ~zeta_test_unassigned_name
        typeset -A paths=(project 'two directories')
        print -r -- ${(k)paths[project]} ${(kv)paths[project]}
        names=('east wing' west)
        print -l -- "dir/${(@)^names}/end""#,
        0,
        "~zeta_test_unassigned_name\nproject project two directories\ndir/east wing/end\ndir/west/end\n",
    );
}

#[test]
fn eval_expansion_failure_returns_to_caller_but_exit_propagates() {
    let (status, out, err) = eval(
        "f() { local marker=before; eval 'items=( (( bad )) ); marker=after'; print $?:$marker }; f",
    );
    assert_eq!(status.last, 0);
    assert_eq!(out, "1:before\n");
    assert!(!err.is_empty());
    expect("eval 'exit 7'; print unreachable", 7, "");
}

#[test]
fn shift_arrays_and_unset_a_function_in_the_calling_shell() {
    expect(
        "set -- one two three; a=(a b c); b=(A B C); shift a b; shift -p 1 a; shift -p; print $a $b; print $@; f(){ :; }; unset -f f; whence -w f",
        1,
        "b B C\none two\nf: none\n",
    );
}

#[test]
fn cdpath_updates_oldpwd_and_reports_the_selected_directory() {
    expect(
        "cd sub; origin=$PWD; CDPATH=..; cd sub >message; test -s message && test $PWD = $origin && test -x .; cd ..; cd - >message; test $PWD = $origin",
        0,
        "",
    );
}

#[test]
fn local_command_path_controls_discovery_and_restores_the_outer_path() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("fixture.exe");
    fs::write(&file, b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (status, out, err) = eval_at(
        r#"
        export PATH=elsewhere PATHEXT=.EXE
        zmodload zsh/parameter
        scan() { local -a path=(.); [[ $PATH = . && -n ${commands[fixture.exe]} ]] }
        scan && [[ $PATH = elsewhere && $path[1] = elsewhere && -z ${commands[fixture.exe]} ]]
    "#,
        dir.path(),
    );
    assert_eq!(status.last, 0, "{out}{err}");
}

#[test]
fn module_file_descriptors_share_offsets_and_persist_until_closed() {
    expect(
        "sysopen -w -o create -u fd data; syswrite -o $fd abc; sysopen -r -u 7 data; sysread -s 2 -i 7 first; sysread -i 7 last; exec 7<&-; print $first:$last",
        0,
        "ab:c\n",
    );
}
#[test]
fn pattern_delimiters_and_quoted_values_survive_nested_expansions() {
    expect(
        r#"x='a/b*c'; print -r -- ${x/\//-} ${x/'*'/!} ${x/$(print -r -- '/')/Q}; case '*' in '*') print matched;; esac; print {a,{b,c}}"#,
        0,
        "a-b*c a/b!c aQb*c\nmatched\na b c\n",
    );
    expect(r#"x="\$'a\\tb'"; print -r -- ${(Q)x}"#, 0, "a\tb\n");
}

#[test]
fn numeric_declarations_preserve_base_precision_and_scoped_special_state() {
    expect(
        "typeset -i 16 hex=42; typeset -F 2 fixed=2.5; print $hex $fixed; (( hex = -hex )); print $hex $((hex+2)); SECONDS=9000; RANDOM=5; first=$RANDOM; RANDOM=5; f(){ local SECONDS=0 RANDOM=31; : $RANDOM; }; f; test $SECONDS -ge 9000 && test $RANDOM -eq $first",
        0,
        "16#2A 2.50\n-16#2A -40\n",
    );
}

#[test]
fn worker_definitions_retain_nondefault_parser_options_without_eager_compilation() {
    let dir = tempdir().unwrap();
    let fds = Descriptors::new();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    let sh = &mut session.shell;
    sh.evaluate(b"setopt rcquotes", "test", &fds).unwrap();
    sh.evaluate(b"f() { [[ 'a''b' = \"a'b\" ]]; }", "test", &fds)
        .unwrap();
    let mut defs = Vec::new();
    sh.worker_source(&mut defs).unwrap();
    let mut child = sh.subshell(false);
    child.functions.remove(b"f");
    jobs::restore_worker_functions(&mut child, &defs).unwrap();
    let functions::FunctionKind::Defined(d) = &child.functions[b"f".as_slice()].kind else {
        unreachable!()
    };
    assert!(d.parse_options.rc_quotes);
    assert!(matches!(&d.tree, functions::FunctionCode::Inherited(slot) if slot.get().is_none()));
    assert_eq!(child.evaluate(b"f", "test", &fds).unwrap(), 0);
}

#[test]
fn multiline_eval_keeps_command_and_nested_function_line_numbers() {
    let mut source = "# padding\n".repeat(120);
    source.push_str("print $LINENO\nf() {\n  print $LINENO\n}\nf\nprint $LINENO");
    expect(&source, 0, "121\n1\n126\n");
}

#[test]
fn subshell_shares_widget_bindings_and_detaches_on_redefinition() {
    let mut session =
        Interactive::with_io(std::env::current_dir().unwrap(), Descriptors::new(), false).unwrap();
    let parent = &mut session.shell;
    parent
        .widgets
        .insert("example".into(), b"original".to_vec());
    let mut child = parent.subshell(false);
    assert!(std::ptr::eq(
        &parent.widgets["example"],
        &child.widgets["example"]
    ));
    child.widgets.insert("example".into(), b"child".to_vec());
    assert_eq!(parent.widgets["example"], b"original");
}

#[test]
fn option_ids_resolve_at_compile_time_and_match_string_lookups() {
    const FIRST: builtins::OptionId = opt!("aliases");
    const EXTENDED: builtins::OptionId = opt!("extendedglob");
    const INTERACTIVE: builtins::OptionId = opt!("interactive");
    const LAST: builtins::OptionId = opt!("zle");

    assert_eq!(builtins::OPTION_NAMES[FIRST.index()], "aliases");
    assert_eq!(builtins::OPTION_NAMES[EXTENDED.index()], "extendedglob");
    assert_eq!(builtins::OPTION_NAMES[INTERACTIVE.index()], "interactive");
    assert_eq!(LAST.index(), builtins::OPTION_NAMES.len() - 1);
    assert_eq!(builtins::OPTION_NAMES[LAST.index()], "zle");

    let mut opts = builtins::ShellOptions::default();
    for (i, &name) in builtins::OPTION_NAMES.iter().enumerate() {
        let id = builtins::OptionId::from_name(name);
        assert_eq!(id.index(), i, "{name}");
        assert_eq!(id, builtins::OptionId::from_index(i), "{name}");
        assert!(!opts.contains_id(id), "{name}");
        assert!(!opts.contains(name), "{name}");

        assert!(opts.insert_id(id), "{name}");
        assert!(!opts.insert_id(id), "{name}");
        assert!(opts.contains_id(id), "{name}");
        assert!(opts.contains(name), "{name}");

        assert!(opts.remove_id(id), "{name}");
        assert!(!opts.remove_id(id), "{name}");
        assert!(!opts.contains_id(id), "{name}");
        assert!(!opts.contains(name), "{name}");

        assert!(opts.insert(name), "{name}");
        assert!(opts.contains_id(id), "{name}");
        assert!(opts.remove(name), "{name}");
        assert!(!opts.contains_id(id), "{name}");
    }

    assert!(!opts.contains("notanoption"));
    assert!(!opts.insert("notanoption"));
    assert!(!opts.remove("notanoption"));
    expect(
        "setopt EXTENDED_GLOB; [[ -o extended_glob && ! -o NO_EXTENDED_GLOB ]] && print $options[extendedglob]; unsetopt extendedglob; [[ -o noextendedglob ]] && print $options[extendedglob]",
        0,
        "on\noff\n",
    );
}

#[test]
#[should_panic(expected = "unknown shell option")]
fn unknown_option_id_panics_for_compile_time_rejection() {
    let _ = builtins::OptionId::from_name(std::hint::black_box("not_a_real_option"));
}

#[test]
fn release_profile_enables_fat_lto_and_keeps_unwinding() {
    let manifest = include_str!("../../Cargo.toml");
    let (_, tail) = manifest
        .split_once("[profile.release]")
        .expect("workspace Cargo.toml must define [profile.release]");
    let section = tail
        .lines()
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .collect::<Vec<_>>();
    assert!(section.iter().any(|line| line.trim() == r#"lto = "fat""#));
    assert!(
        section
            .iter()
            .any(|line| line.trim() == "codegen-units = 1")
    );
    assert!(
        !section
            .iter()
            .any(|line| line.trim() == r#"panic = "abort""#)
    );
fn zmodload_listings_autoloads_selective_features_and_errors_stay_exact() {
    expect(
        "zmodload zsh/zutil zsh/datetime; zmodload; zmodload -L",
        0,
        concat!(
            "zsh/datetime\n",
            "zsh/main\n",
            "zsh/zutil\n",
            "zmodload zsh/datetime\n",
            "zmodload zsh/main\n",
            "zmodload zsh/zutil\n",
        ),
    );
    expect(
        r#"zmodload -F zsh/datetime +p:EPOCHSECONDS +b:strftime
        zmodload -lF zsh/datetime
        zmodload -LF zsh/datetime
        zmodload -lF -P feats zsh/datetime
        print -l -- $feats
        zmodload zsh/terminfo
        zmodload -lF zsh/terminfo
        zmodload -LF zsh/terminfo"#,
        0,
        concat!(
            "+b:strftime\n",
            "+p:EPOCHSECONDS\n",
            "-p:EPOCHREALTIME\n",
            "-p:epochtime\n",
            "zmodload -F zsh/datetime b:strftime p:EPOCHSECONDS\n",
            "+b:strftime\n",
            "+p:EPOCHSECONDS\n",
            "-p:EPOCHREALTIME\n",
            "-p:epochtime\n",
            "+p:terminfo\n",
            "+b:echoti\n",
            "zmodload -F zsh/terminfo p:terminfo b:echoti\n",
        ),
    );
    expect(
        r#"zmodload -ac
        zmodload -acL
        zmodload -af
        zmodload -af zsh/mathfunc sin
        zmodload -af
        zmodload -afL
        print $(( int(sin(0)) ))
        zmodload -af"#,
        0,
        concat!(
            "after (zsh/complete)\n",
            "between (zsh/complete)\n",
            "prefix (zsh/complete)\n",
            "suffix (zsh/complete)\n",
            "zmodload -ac zsh/complete after\n",
            "zmodload -ac zsh/complete between\n",
            "zmodload -ac zsh/complete prefix\n",
            "zmodload -ac zsh/complete suffix\n",
            "sin (zsh/mathfunc)\n",
            "zmodload -af zsh/mathfunc sin\n",
            "0\n",
        ),
    );
    expect(
        r#"zmodload -F zsh/parameter -p:options
        print ${+options}
        zmodload -F zsh/parameter +p:options
        print ${+options}
        zmodload zsh/datetime
        EPOCHSECONDS=kept
        zmodload -u zsh/datetime
        print $EPOCHSECONDS
        unset EPOCHSECONDS
        print ${+EPOCHSECONDS}
        zmodload -ui zsh/datetime
        print ${+EPOCHSECONDS}"#,
        0,
        "0\n1\nkept\n0\n1\n",
    );
    expect(
        r#"zmodload -ab custom/mod fake_cmd
        whence -w fake_cmd
        print ${builtins[fake_cmd]} ${builtins[print]} ${modules[zsh/main]}
        zmodload -au fake_cmd
        whence -w fake_cmd
        zmodload -aui fake_cmd
        print $?"#,
        0,
        "fake_cmd: builtin\ndefined defined loaded\nfake_cmd: none\n0\n",
    );
    expect("builtin echo ok; enable -p", 0, "ok\n");
    for (script, want_code, want_err) in [
        ("builtin missing_cmd", 1, "no such builtin: missing_cmd"),
        (
            "zmodload -F zsh/datetime -b:strftime; builtin strftime",
            1,
            "no such builtin: strftime",
        ),
        ("enable bad", 1, "unsupported arguments"),
        (
            "zmodload no/such/mod",
            1,
            "failed to load module: no/such/mod",
        ),
        ("zmodload -u no/such/mod", 1, "no such module: no/such/mod"),
        ("zmodload -u zsh/main", 1, "module in use: zsh/main"),
        (
            "zmodload -au missing_autoload",
            1,
            "missing_autoload: no such builtin",
        ),
        ("zmodload -Z", 1, "bad option: Z"),
        ("zmodload -F", 1, "module name required"),
    ] {
        let (status, out, err) = eval(script);
        assert_eq!((status.last, out.as_str()), (want_code, ""), "{script}");
        assert!(err.contains(want_err), "{script}: {err}");
    }
    expect("zmodload -s no/such/mod", 1, "");
    expect("zmodload -F zsh/datetime b:unknown", 2, "");
}

#[test]
fn descriptors_stay_shared_across_unredirected_commands_and_detach_on_redirect() {
    let dir = tempdir().unwrap();
    let fds: Descriptors = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    session.shell.host = Some(Default::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
    let expected = fds.clone();
    let record = seen.clone();
    session.shell.environment.worker_probe = Some(Arc::new(move |_, _, call_fds, _, _| {
        record.lock().unwrap().push(call_fds.ptr_eq(&expected));
        Err(io::Error::other("probed"))
    }));

    // Unredirected function call, subshell, and simple command keep sharing one table;
    // a redirection detaches only that command's table and leaves the caller's intact.
    session
        .shell
        .evaluate(
            b"f() { (probe_cmd); }; f; probe_cmd >out; probe_cmd",
            "test",
            &fds,
        )
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![true, false, true]);
    assert!(session.fds.ptr_eq(&fds));

    // Permanent redirections materialize on change, keep no-op updates shared, and
    // subshell teardown clears inherited permanent_fds and math_fds without mutating parent.
    session
        .shell
        .evaluate(b"exec 3>exec_out", "test", &fds)
        .unwrap();
    session.shell.update_descriptors(0, &mut session.fds);
    assert!(!session.fds.ptr_eq(&fds));
    assert!(session.fds.get(&3).is_some_and(Option::is_some));
    let after_exec = session.fds.clone();
    session.shell.update_descriptors(0, &mut session.fds);
    assert!(session.fds.ptr_eq(&after_exec));

    session.shell.math_fds = session.fds.clone();
    let mut child = session.shell.subshell(false);
    assert!(child.math_fds.is_empty());
    assert!(child.math_fds.ptr_eq(&Descriptors::new()));
    child.close_redirections().unwrap();
    assert!(child.permanent_fds.is_empty());
    assert!(session.shell.permanent_fds.contains_key(&3));
}

#[test]
fn cow_descriptors_deliver_pipe_eof_with_math_functions_multios_and_host_traps() {
    // Pipeline EOF with an active math function (which populates math_fds) and nested subshells.
    expect(
        r#"m() { (( 7 )); }; functions -M m 0 0
        { print one; (print two); } | { read a; read b; read c; eof=$?; print "$a:$b:$eof:$((m()))"; }"#,
        0,
        "one:two:1:7\n",
    );

    // Persistent multio relays opened inside a function flush and deliver EOF once closed.
    expect(
        r#"f() { exec 3>a 3>b; print from-fn >&3; exec 3>&-; }
        f
        <a; <b"#,
        0,
        "from-fn\nfrom-fn\n",
    );

    // Host trap_fds lazy path never blocks broken-pipe EOF on redirected or plain pipelines.
    let dir = tempdir().unwrap();
    let fds: Descriptors = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let mut session = Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    session.shell.host = Some(Default::default());
    let payload = "x".repeat(128 * 1024);
    for cmd in [
        format!("{{ echo '{payload}'; exit 19; }} | true"),
        format!("{{ echo '{payload}'; exit 19; }} | true >out"),
    ] {
        session
            .shell
            .evaluate(cmd.as_bytes(), "test", &fds)
            .unwrap();
        assert_eq!(session.shell.pipeline, vec![141, 0], "{cmd}");
    }
}
