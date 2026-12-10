use std::collections::BTreeMap;
use xtask::corpus;
use zeta_parse::{Options, decode_source, parse, parse_with};

#[test]
fn upstream_chunks() {
    let mut expected = BTreeMap::new();
    for line in include_str!("expectations.tsv")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let mut fields = line.splitn(3, '\t');
        let id = fields.next().unwrap();
        let kind = fields.next().unwrap();
        assert!(matches!(kind, "reject" | "xfail" | "ignore-braces"));
        assert!(!fields.next().unwrap().is_empty(), "{id} needs a reason");
        assert!(expected.insert(id, kind).is_none(), "duplicate {id}");
    }
    let chunks = corpus().unwrap();
    let mut errors = vec![];
    let (mut positives, mut defaults, mut suite, mut negatives) = (0, 0, 0, 0);
    for chunk in &chunks {
        let source = decode_source(&chunk.code);
        let result = parse(&source);
        let kind = expected.remove(chunk.id.as_str());
        if kind == Some("reject") {
            negatives += 1;
            if result.is_ok() {
                errors.push(format!("{} accepted invalid syntax", chunk.id))
            }
            continue;
        }
        positives += 1;
        defaults += usize::from(result.is_ok());
        // Some tests deliberately set an option in a preceding *executed*
        // chunk. Test its effect without running setup code in this process.
        let result = if kind == Some("ignore-braces") {
            parse_with(
                &source,
                Options {
                    ignore_braces: true,
                    ..Options::default()
                },
            )
        } else {
            result
        };
        match (result, kind) {
            (Ok(_), Some("xfail")) => errors.push(format!("{} unexpectedly passed", chunk.id)),
            (Ok(script), _) => {
                let payload = zeta_parse::binary::encode(&source, &script)
                    .unwrap_or_else(|| panic!("{}: could not encode tree", chunk.id));
                assert_eq!(
                    zeta_parse::binary::decode(&source, &payload).as_ref(),
                    Some(&script),
                    "{}",
                    chunk.id
                );
                suite += 1;
            }
            (Err(_), Some("xfail")) => {}
            (Err(e), _) => errors.push(format!("{} at {} {}", chunk.id, e.offset, e.message)),
        }
    }
    println!(
        "{defaults}/{positives} accepted with default options ({:.2}%), {suite}/{positives} with suite options ({:.2}%), {negatives} expected syntax errors",
        100. * defaults as f64 / positives as f64,
        100. * suite as f64 / positives as f64
    );
    assert!(expected.is_empty(), "stale expectations: {expected:?}");
    assert!(errors.is_empty(), "\n{}", errors.join("\n"));
}
