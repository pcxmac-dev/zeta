use zrsh_parse::{ast::*, parse};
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
