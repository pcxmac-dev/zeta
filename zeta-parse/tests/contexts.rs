mod common;
use common::{parse, parse_with};
use zeta_parse::{Options, ast::*};

#[test]
fn lexical_options_change_grammar_positions() {
    let defaults = Options::default();
    let sh = Options {
        sh_glob: true,
        ..defaults
    };
    assert!(parse("echo a(foo|bar)").is_ok());
    assert!(parse_with("echo a(foo|bar)", sh).is_err());
    for bad in [
        "f ( ) { :; }",
        "f(  ) { :; }",
        "f\t(\t) { :; }",
        "f ( )\n{ :; }",
    ] {
        assert!(parse_with(bad, sh).is_err(), "{bad}");
    }
    for ok in ["f () { :; }", "f() { :; }"] {
        assert!(parse_with(ok, sh).is_ok(), "{ok}");
    }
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

#[test]
fn nested_word_boundaries() {
    let s = parse(
        r#"echo "${x:-it's here}" a(x y|z) $(echo "a )" # )
)tail"#,
    )
    .unwrap();
    let Form::Simple(parts) = &s.list[0].first.commands[0].form else {
        panic!()
    };
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[1], Part::Word(r#""${x:-it's here}""#));
    assert_eq!(parts[2], Part::Word("a(x y|z)"));
    let s = parse("for ((a=$(echo ';'); arr[x+1]; i++)); do :; done").unwrap();
    assert!(matches!(
        &s.list[0].first.commands[0].form,
        Form::For {
            header: Iteration::Arithmetic(["a=$(echo ';')", " arr[x+1]", " i++"]),
            ..
        }
    ));
    for bad in [
        "echo $(case x in a) echo x)",
        "echo >(",
        "echo =(a |)",
        "echo $[arr[1]",
        "echo \"${x:-unterminated\"",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn assignment_and_case_boundaries() {
    for ok in [
        "a=(one; two; three)",
        "for i (a;b) print $i",
        "a=1 cmd &",
        "case x in |) :;; esac",
    ] {
        parse(ok).unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    for bad in [
        "a=1 &",
        "2>out &!",
        "a=(one } two)",
        "! coproc x",
        "a=1 if x",
        "case x in ) :;; esac",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn indexed_loop_variables_and_shell_options() {
    for input in [
        "for a[1] (one two) print ok",
        "for x a[1] in x; do :; done",
        "select a[1] in x; do :; done",
        "foreach a[1] (x); :; end",
    ] {
        assert!(parse(input).is_err(), "{input}");
    }
    assert!(parse("for a[1]tail in x; do :; done").is_err());
    let opts = Options {
        multi_func_def: false,
        ..Options::default()
    };
    assert!(parse_with("a b () { : }", opts).is_err());
    assert!(parse_with("function a b { : }", opts).is_ok());
    let csh = Options {
        csh_junkie_quotes: true,
        ..opts
    };
    assert!(parse_with("echo 'a\\\nb'", csh).is_ok());
    assert!(parse_with("echo \"a\nb\"", csh).is_err());
}

#[test]
fn csh_while_and_until_stop_at_end() {
    let opts = Options {
        csh_junkie_loops: true,
        ..Options::default()
    };
    for keyword in ["while", "until"] {
        for sep in [";", "\n"] {
            let source = format!("{keyword} x{sep} y{sep} end");
            assert!(parse(&source).is_err());
            assert_eq!(
                parse_with(&source, opts).unwrap().dump(),
                format!(
                    r#"(script (list (sync (pipeline ({keyword} (list (sync (pipeline (simple "x"))) (sync (pipeline (simple "y")))) (list))))))"#
                )
            );
        }
    }
}

#[test]
fn newlines_in_double_quoted_parameters_obey_csh_junkie_quotes() {
    let opts = Options {
        csh_junkie_quotes: true,
        ..Options::default()
    };
    for source in [
        "echo \"${a:-\n}\"",
        "echo \"${a:-'\n'}\"",
        "echo \"${a:-${b:-\n}}\"",
    ] {
        assert!(parse(source).is_ok());
        assert!(parse_with(source, opts).is_err());
    }
    parse_with("cat <<E\n${a:-\n}\nE", opts).unwrap();
}

#[test]
fn ignore_braces_does_not_nest_a_literal_parameter_brace() {
    let opts = Options {
        ignore_braces: true,
        ..Options::default()
    };
    assert!(parse("echo ${a:-{}").is_err());
    assert_eq!(
        parse_with("echo ${a:-{}", opts).unwrap().dump(),
        r#"(script (list (sync (pipeline (simple "echo" "${a:-{}")))))"#
    );
    parse_with("echo ${a:-${b:-{}}", opts).unwrap();
}
