mod common;
use common::parse;
use zeta_parse::ast::*;
#[test]
fn lists_and_precedence() {
    let s = parse("! a |& b && coproc c || d &! e").unwrap();
    assert_eq!(s.list.len(), 2);
    let a = &s.list[0];
    assert_eq!(a.first.prefix, Some(Prefix::Not));
    assert_eq!(a.first.pipes, [Pipe::StdoutStderr]);
    assert_eq!(a.rest[0].1.prefix, Some(Prefix::Coproc));
    assert_eq!(a.end, Terminator::Disown);
    for bad in ["| a", "a | | b", "a |&", "() {"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
#[test]
fn simple_and_compound() {
    for ok in [
        "a+=(one 'two three'\n$four) a=1 command echo if",
        ">out { print a } always { clean }",
        "(a;b) 2>&1",
        "function -T f g () { time a | b }",
        "f g () { : }",
        "() { print $1 } arg",
        "nocorrect noglob echo *",
        "echo <(a) >(b) =(c) \"$(one $(two))\" $((2 + (3)))",
        "(( a++ ))",
    ] {
        parse(ok).unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    for bad in [
        "a=(one && two)",
        "a=1 f () { : }",
        "if x",
        "(a",
        "{ a",
        "echo >",
        "echo $(one |)",
        "{ a } always echo",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
#[test]
fn documents_wait_for_command_newline() {
    let s = parse("cat <<'A' <<-B | read x\n'open\nA\n\t)\n\tB\necho ok").unwrap();
    assert_eq!(s.list.len(), 2);
    assert_eq!(s.documents[0].text, "'open\n");
    assert_eq!(s.documents[1].text, ")\n");
}

#[test]
fn always_consumes_separators_before_cleanup() {
    let expected = r#"(script (list (sync (pipeline (always (list (sync (pipeline (simple "a")))) (list (sync (pipeline (simple "b")))))))))"#;
    for gap in [";", ";\n", "\n\n\n"] {
        assert_eq!(
            parse(&format!("{{ a }} always{gap}{{ b }}"))
                .unwrap()
                .dump(),
            expected
        );
    }
    assert_eq!(parse("{ a }; always; { b }").unwrap().list.len(), 3);
    assert!(parse("{ a } always && { b }").is_err());
}

#[test]
fn nocorrect_alone_has_no_command() {
    for bad in [
        "nocorrect",
        "nocorrect;",
        "nocorrect nocorrect",
        "a | nocorrect",
        "nocorrect | cat",
        "nocorrect && true",
        "nocorrect || false",
        "echo $(nocorrect)",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    for ok in ["nocorrect x=1", "nocorrect >f", "if nocorrect; then :; fi"] {
        parse(ok).unwrap();
    }
    for (source, form) in [
        ("time nocorrect", "(time)"),
        ("coproc nocorrect", "coproc"),
        ("! nocorrect", "!"),
        ("cop\\\nroc\t\\\n nocorrect nocorrect", "coproc"),
        ("repeat 3 nocorrect", "(repeat \"3\" (list))"),
        ("{ nocorrect }", "(group (list))"),
    ] {
        assert_eq!(
            parse(source).unwrap().dump(),
            format!("(script (list (sync (pipeline {form}))))")
        );
    }
}
