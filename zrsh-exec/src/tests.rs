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
    let status = run(&script, source, "zsh", dir.path().to_owned(), &fds);
    let read = |fd| {
        let mut text = String::new();
        let mut file = platform::file(&fds, fd).unwrap();
        file.rewind().unwrap();
        file.read_to_string(&mut text).unwrap();
        text
    };
    (status, read(1), read(2))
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
    for raw in [
        "$x",
        "$(true)",
        "\u{60}true\u{60}",
        "*",
        "~user",
        "{a,b}",
        "=(echo x)",
        "$((2))",
        "a[bc]",
    ] {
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
    let (s, _, err) = eval("<<E\n$x\nE\n");
    assert_eq!(s.last, 1);
    assert!(err.contains("not yet supported"));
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
