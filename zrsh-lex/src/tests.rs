use super::*;
fn scan(s: &str, c: Context, o: Options) -> Result<Vec<(Kind, &str)>> {
    let mut l = Lexer {
        source: s,
        encoding: SourceEncoding::Utf8,
        pos: 0,
        options: o,
        depth: 0,
        depth_limit: 1024,
        substitution: |_| unreachable!(),
    };
    let mut tokens = Vec::new();
    loop {
        let t = l.next(c)?;
        if t.kind == Kind::End {
            return Ok(tokens);
        }
        tokens.push((t.kind, t.raw));
    }
}
#[test]
fn protected_words_and_ranges() {
    let s = r#"a\ b "a b" 'a b' $'a\' b' x(a|b) <2-9> `a b`"#;
    let t = scan(s, Context::Argument, Options::default()).unwrap();
    assert_eq!(t.len(), 7);
    assert!(t.iter().all(|(k, _)| *k == Kind::Word));
    for bad in ["'open", "\"open", "`open", "${oops"] {
        assert!(
            scan(bad, Context::Argument, Options::default()).is_err(),
            "{bad}"
        );
    }
}
#[test]
fn redirects_and_comment_context() {
    for op in REDIRS {
        assert_eq!(
            scan(op, Context::Command, Options::default()).unwrap(),
            [(Kind::Redirection, *op)]
        );
    }
    let mut o = Options {
        interactive: true,
        ..Options::default()
    };
    assert_eq!(scan("# hi", Context::Argument, o).unwrap().len(), 2);
    o.interactive_comments = true;
    assert!(scan("# hi", Context::Argument, o).unwrap().is_empty());
    o.csh_junkie_quotes = true;
    assert!(scan("'a\nb'", Context::Argument, o).is_err());
}
