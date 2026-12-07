use zeta_parse::parse;

#[test]
fn escaped_delimiter_and_continued_tabs() {
    let input = "cat <<-$'\\x45\\116D'\n\t$(not shell here\n\tEND\nprint ok";
    let script = parse(input).unwrap();
    assert_eq!(script.list.len(), 2);
    assert_eq!(script.documents[0].delimiter, "END");
    assert_eq!(script.documents[0].text, "$(not shell here\n");
    let script = parse("cat <<-EOF\n\tfirst\\\n\tsecond\n\tEOF").unwrap();
    assert_eq!(script.documents[0].text, "first\tsecond\n");
}

#[test]
fn the_outer_shell_resumes_after_the_document() {
    for source in [
        "echo $(cat <<EOF\n) '\nEOF\n)tail",
        "cat <<END\n$(print 'single quoted )')\nEND",
        "cat <<'EOF'\n$( |\nEOF",
    ] {
        parse(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
    }
    for source in [
        "cat <<EOF\n$( | )\nEOF",
        "cat <<'a\nb'",
        "cat > <(echo wrong)",
        "cat < >(echo wrong)",
        "cat <<$'\\x45ND'\na\nEND\n)",
    ] {
        assert!(parse(source).is_err(), "{source}")
    }
}

#[test]
fn anonymous_arguments_and_redirections() {
    let script = parse("{ () { : } <file one >out two }").unwrap();
    use zeta_parse::ast::Form;
    let Form::Group(group) = &script.list[0].first.commands[0].form else {
        panic!()
    };
    let cmd = &group[0].first.commands[0];
    let Form::Function { arguments, .. } = &cmd.form else {
        panic!()
    };
    assert_eq!(arguments, &["one", "two"]);
    assert_eq!(cmd.redirections.len(), 2);
}

#[test]
fn byte_escapes_form_one_utf8_delimiter() {
    let script = parse("cat <<$'\\xc3\\xa9'\ntext\n\u{e9}\nprint ok").unwrap();
    assert_eq!(script.documents[0].text, "text\n");
    assert_eq!(script.list.len(), 2);
    let script = parse("cat <<$'\\C-A'\ntext\n\x01\nprint ok").unwrap();
    assert_eq!(script.documents[0].delimiter, "\x01");
}

#[test]
fn trailing_brace_ends_a_group_before_redirection() {
    for op in ["<", ">"] {
        let expected = format!(
            r#"(script (list (sync (pipeline (redirected (group (list (sync (pipeline (simple "echo" "a"))))) (redirect default {op} "f"))))))"#
        );
        assert_eq!(
            parse(&format!("{{ echo a}}{op}f")).unwrap().dump(),
            expected
        );
        assert!(parse(&format!("echo a}}{op}f")).is_err());
    }
    assert!(parse("echo {a b}>file").is_err());
    for ok in [r"echo a\}>f", "echo a'}'>f", "a=x}>f", "echo a}<(cat)"] {
        parse(ok).unwrap();
    }
}

#[test]
fn variable_descriptor_belongs_to_the_next_redirect_after_the_command_word() {
    assert_eq!(
        parse("{a}>f").unwrap().dump(),
        r#"(script (list (sync (pipeline (redirected (group (list (sync (pipeline (simple "a"))))) (redirect default > "f"))))))"#
    );
    assert!(parse("{a}>f echo").is_err());
    for gap in ["", " ", "\t", "\\\n"] {
        assert_eq!(
            parse(&format!("echo {{a}}{gap}>f")).unwrap().dump(),
            r#"(script (list (sync (pipeline (redirected (simple "echo") (redirect "{a}" > "f"))))))"#
        );
    }
    for word in ["{a}", "'{a}'", "{a.b}"] {
        let s = parse(&format!("echo {word} 2>f")).unwrap().dump();
        assert!(s.contains(&format!(r#"(simple "echo" "{word}") (redirect "2" > "f")"#)));
    }
}

#[test]
fn open_parameter_at_end_of_here_document() {
    let s = parse("cat <<E\n${\nE\n").unwrap();
    assert_eq!(
        s.dump(),
        r#"(script (list (sync (pipeline (redirected (simple "cat") (redirect default << "E" 0))))) (heredoc << unquoted "E" "${\n"))"#
    );
    for bad in [
        "${x:-$(x",
        "${x:-$[x",
        "${x:-$((1",
        "${x:-\u{60}x",
        "${x:-\"open",
    ] {
        assert!(parse(&format!("cat <<E\n{bad}\nE\n")).is_err(), "{bad}");
    }
}

#[test]
fn function_definition_retains_its_source_and_document_range() {
    let script = zeta_parse::parse("<<A\nfirst\nA\nf() { <<B\nsecond\nB\n} >file; f").unwrap();
    let zeta_parse::ast::Form::Function {
        definition,
        documents,
        ..
    } = &script.list[1].first.commands[0].form
    else {
        panic!()
    };
    assert_eq!(*definition, "f() { <<B\nsecond\nB\n} >file");
    assert_eq!(documents, &(1..2));
    assert_eq!(
        zeta_parse::command_sub_end(
            "case a in a) :;; esac)tail",
            zeta_parse::SourceEncoding::Utf8
        )
        .unwrap(),
        22
    );
}
