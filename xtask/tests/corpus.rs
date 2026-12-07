use std::collections::BTreeMap;
use xtask::corpus;
use zrsh_parse::{decode_source, parse};

#[test]
fn upstream_chunks() {
    let mut expected: BTreeMap<_, _> = include_str!("expectations.tsv")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut fields = l.splitn(3, '\t');
            let id = fields.next().unwrap();
            let kind = fields.next().unwrap();
            assert!(matches!(kind, "reject" | "xfail"));
            assert!(!fields.next().unwrap().is_empty(), "{id} needs a reason");
            (id, kind)
        })
        .collect();
    let chunks = corpus().unwrap();
    let mut errors = vec![];
    let mut negatives = 0;
    let mut xfails = 0;
    for chunk in &chunks {
        let source = decode_source(&chunk.code);
        let result = parse(&source);
        match (expected.remove(chunk.id.as_str()), result) {
            (Some("reject"), Err(_)) => negatives += 1,
            (Some("xfail"), Err(_)) => xfails += 1,
            (None, Ok(_)) => {}
            (Some(kind), Ok(_)) => errors.push(format!("{} expected {kind}, accepted", chunk.id)),
            (_, Err(e)) => errors.push(format!("{} at {} {}", chunk.id, e.offset, e.message)),
        }
    }
    let positives = chunks.len() - negatives;
    let passed = positives - xfails - errors.len().min(positives - xfails);
    println!(
        "{passed}/{positives} expected-to-parse chunks accepted ({:.2}%), {negatives} expected syntax errors, {xfails} known failures",
        100. * passed as f64 / positives as f64
    );
    assert!(expected.is_empty(), "stale expectations: {expected:?}");
    assert!(errors.is_empty(), "\n{}", errors.join("\n"));
}
