use super::*;
use std::{
    fs,
    io::{Read, Seek},
};
use tempfile::{tempdir, tempfile};

fn eval(source: &str) -> (Status, String, String) {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    let fds: Descriptors = (0..3)
        .map(|fd| (fd, Some(Arc::new(tempfile().unwrap()))))
        .collect();
    let script = zrsh_parse::parse(source).unwrap();
    let status = run(&script, source, "zsh", dir.path().to_owned(), &fds, &[]);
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
        "print -rl -- * a[bc] {a,b} $((2))",
        0,
        "*\na[bc]\na\nb\n2\n",
    );
    for raw in ["=(echo x)", "<(echo x)"] {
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
        "sub/foo 1 2 3 *\na\\ b\nA B\n",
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
