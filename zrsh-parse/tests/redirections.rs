use zrsh_parse::parse;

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
    use zrsh_parse::ast::Form;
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
