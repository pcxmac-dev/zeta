mod common;
use common::parse;
use zeta_parse::MAX_NESTING;

#[test]
fn quoted_command_substitutions_count_once_per_shell() {
    for n in [16, 100, MAX_NESTING, MAX_NESTING + 1] {
        let source = format!("{}:{}", "echo \"$(".repeat(n), ")\"".repeat(n));
        let result = parse(&source);
        if n > MAX_NESTING {
            assert_eq!(result.unwrap_err().message, "nesting too deep");
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn compound_and_word_recursion_share_the_limit() {
    for (open, close) in [
        ("{ ", "; }"),
        ("echo ${x:-", "}"),
        ("f() ", ""),
        ("repeat 1 ", ""),
    ] {
        let source = format!("{}:{}", open.repeat(MAX_NESTING), close.repeat(MAX_NESTING));
        let ast = parse(&source).unwrap();
        assert!(!ast.dump().is_empty());
        let too_deep = format!("{open}{source}{close}");
        assert_eq!(parse(&too_deep).unwrap_err().message, "nesting too deep");
    }
    let mixed = format!(
        "{}[[ {}x ]]{}",
        "{ ".repeat(512),
        "! ".repeat(512),
        "; }".repeat(512)
    );
    assert_eq!(parse(&mixed).unwrap_err().message, "nesting too deep");
}

#[test]
fn deep_branches_dump_and_drop_on_a_windows_sized_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            for (open, close) in [("if x; then ", "; fi"), ("case x in x) ", ";; esac")] {
                let source = format!("{}:{}", open.repeat(MAX_NESTING), close.repeat(MAX_NESTING));
                let script = parse(&source).unwrap();
                assert!(!script.dump().is_empty());
                drop(script);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
