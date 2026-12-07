use zrsh_parse::{Options, ast::*, parse, parse_with};

#[test]
fn lexical_options_change_grammar_positions() {
    let defaults = Options::default();
    let sh = Options {
        sh_glob: true,
        ..defaults
    };
    assert!(parse("echo a(foo|bar)").is_ok());
    assert!(parse_with("echo a(foo|bar)", sh).is_err());
    assert!(parse_with("f(  ) { :; }", sh).is_ok());
    let ignore_close = Options {
        ignore_close_braces: true,
        ..defaults
    };
    assert!(parse_with("{ echo }", ignore_close).is_err());
    assert!(parse_with("{ echo }; }", ignore_close).is_ok());
    assert!(
        parse_with(
            "echo text}",
            Options {
                ignore_braces: true,
                ..defaults
            }
        )
        .is_ok()
    );
    assert!(parse("echo text}").is_err());
    let csh = Options {
        csh_junkie_loops: true,
        ..defaults
    };
    assert!(parse_with("while (test) echo body; end", csh).is_ok());
    assert!(parse_with("for i (x) x", csh).is_err());
    let rc = Options {
        rc_quotes: true,
        ..defaults
    };
    let s = parse_with("cat <<'it''s'\nbody\nit's\nprint ok", rc).unwrap();
    assert_eq!(s.list.len(), 2);
    assert_eq!(s.documents[0].delimiter, "it's");
}
#[test]
fn compact_groups_and_contextual_words() {
    let script = parse("{echo if then}").unwrap();
    let Form::Group(body) = &script.list[0].first.commands[0].form else {
        panic!()
    };
    assert_eq!(
        body[0].first.commands[0].form,
        Form::Simple(vec![
            Part::Word("echo"),
            Part::Word("if"),
            Part::Word("then")
        ])
    );
    parse("i\\\nf :; th\\\nen :; f\\\ni").unwrap();
    for input in [
        "'if' then",
        "\\if fi",
        "case in in in) true ;; esac",
        "time",
        "time time",
        "function f",
    ] {
        parse(input).unwrap_or_else(|e| panic!("{input}: {e:?}"));
    }
    for input in [
        "fi",
        "else then",
        "for 2abc in x; do :; done",
        "[[ a b c d ]]",
    ] {
        assert!(parse(input).is_err(), "{input}");
    }
}
#[test]
fn subscript_and_descriptor_boundaries() {
    let script = parse("arr[1]=a[2]=x .space.var+=z 2&>out").unwrap();
    let cmd = &script.list[0].first.commands[0];
    let Form::Simple(parts) = &cmd.form else {
        panic!()
    };
    assert_eq!(
        parts[0],
        Part::Assignment {
            name: "arr[1]",
            append: false,
            value: Value::Scalar("a[2]=x")
        }
    );
    assert_eq!(
        parts[1],
        Part::Assignment {
            name: ".space.var",
            append: true,
            value: Value::Scalar("z")
        }
    );
    assert_eq!(cmd.redirections[0].fd, Some("2"));
}
