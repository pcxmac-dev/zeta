use std::time::{Duration, Instant};
use zeta_parse::{binary, parse};

fn check_linear(source: String) {
    let start = Instant::now();
    let script = parse(&source).unwrap();
    let elapsed = start.elapsed();
    let bytes = binary::encode(&source, &script).unwrap();
    assert!(binary::decode(&source, &bytes).is_some());
    assert_eq!(script.list.len(), 1);
    if !cfg!(debug_assertions) {
        assert!(
            elapsed < Duration::from_millis(650),
            "{elapsed:?} for {} bytes",
            source.len()
        );
    }
    println!("{} bytes in {elapsed:?}", source.len());
}

#[test]
fn unmatched_descriptor_names() {
    check_linear(format!("echo {}", "{x ".repeat(200_000)));
}

#[test]
fn redirects_without_a_range_end() {
    check_linear(format!("cat {}", "<a ".repeat(200_000)));
}

#[test]
fn repeated_closing_braces_in_a_command_word() {
    check_linear(format!("x{}y", "}".repeat(200_000)));
}
