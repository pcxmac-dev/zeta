mod common;
use common::{parse, parse_with};
use zeta_parse::{Options, ast::*};
#[test]
fn branches_and_loops() {
    for ok in [
        "if first; then one; elif second; then two; else three; fi",
        "if (a) { b } elif (c) { d } else { e }",
        "if { a } b",
        "for i j in a b c; do :; done",
        "for i\nin a b; do :; done",
        "for (( ; ; )); do break; done",
        "for (( $(a;b); i<2; ++i )) print $i",
        "for i (a b\nc) echo $i",
        "foreach i (a b)\n echo $i\nend",
        "select i in a b; do :; done",
        "while ((i)) { ((i--)) }",
        "until x; do y; done",
        "repeat 2 do x; done",
        "repeat 3 print ok",
        "case $x { a|b) a ;& c) c ;| *) d ;; }",
        "case x in (a | (b|c)) x ;; |y||z) y ;; esac",
        "echo $(case x in a) echo ')' ;; esac)",
    ] {
        parse(ok).unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    for bad in [
        "if x; then y",
        "elif x",
        "for ((a;b)); do :; done",
        "for a in x",
        "foreach i (a)\nx",
        "for * (a) x",
        "select a b in c; do x; done",
        "while x; do y",
        "until x; do y; fi",
        "repeat ;",
        "case x in a) : ;&",
        "case x in a b) : ;; esac",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
#[test]
fn short_forms_follow_options() {
    let opts = Options {
        short_loops: false,
        ..Options::default()
    };
    for bad in [
        "for i (a) x",
        "repeat 3 x",
        "while (x) y",
        "if (x) y",
        "function f () x",
    ] {
        assert!(parse_with(bad, opts).is_err(), "{bad}");
    }
    assert!(
        parse_with(
            "repeat 3 x",
            Options {
                short_repeat: true,
                ..opts
            }
        )
        .is_ok()
    );
    assert!(parse_with("while (x) { y }", opts).is_ok());
}
#[test]
fn conditional_precedence() {
    let input = "[[ ! ( a = b || c -gt d ) && -f path || x =~ (foo|bar) ]]";
    let s = parse(input).unwrap();
    let Form::Test(Condition::Or(terms)) = &s.list[0].first.commands[0].form else {
        panic!()
    };
    assert!(matches!(terms[0], Condition::And(_)));
    assert!(matches!(terms[1], Condition::Binary { operator: "=~", .. }));
    for bad in [
        "[[ a = ]]",
        "[[ a b c ]]",
        "[[ ! ]]",
        "[[ x && ]]",
        "[[ ( a ]]",
        "[[ a || b",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn two_byte_dash_word_selects_a_unary_condition() {
    for op in ["-o", "-a", "-z", "-e", "-X", "-x", "--"] {
        assert!(parse(&format!("[[ a {op} b ]]")).is_err());
    }
    assert!(parse("[[ -x -o -y ]]").is_err());
    assert_eq!(
        parse("[[ -x -o && a -nt b ]]").unwrap().dump(),
        r#"(script (list (sync (pipeline (test (and (prefix "-x" "-o") (binary "a" "-nt" "b")))))))"#
    );
}
