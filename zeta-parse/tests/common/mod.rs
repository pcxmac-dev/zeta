use zeta_parse::{Options, Result, ast::Script, binary};

pub fn parse(source: &str) -> Result<Script<'_>> {
    parse_with(source, Options::default())
}

pub fn parse_with(source: &str, options: Options) -> Result<Script<'_>> {
    let tree = zeta_parse::parse_with(source, options)?;
    let bytes = binary::encode(source, &tree).expect("encode parser output");
    let decoded = binary::decode(source, &bytes)
        .unwrap_or_else(|| panic!("validator rejected parser output for {source:?}"));
    assert_eq!(binary::encode(source, &decoded).as_ref(), Some(&bytes));
    Ok(decoded)
}
