// Non-executing checks at the simple-command boundary follow Src/exec.c and
// Src/subst.c. Copyright (c) 1992-1997 Paul Falstad. See LICENSE.md.
use super::*;

/// Check statically known expansion errors without invoking a command,
/// applying a declaration or opening a redirection. Compound bodies have
/// different evaluation rules and are left to the grammar pass.
pub fn check_noexec(script: &Script<'_>) -> std::result::Result<(), String> {
    validate(script, |name| env::var_os(name).is_none())
}

fn validate(
    script: &Script<'_>,
    unset: impl FnMut(&str) -> bool,
) -> std::result::Result<(), String> {
    validate_items(&script.list, unset)
}

pub(super) fn check_item(
    item: &ListItem<'_>,
    unset: impl FnMut(&str) -> bool,
) -> std::result::Result<(), String> {
    validate_items(std::slice::from_ref(item), unset)
}

fn validate_items(
    items: &[ListItem<'_>],
    mut unset: impl FnMut(&str) -> bool,
) -> std::result::Result<(), String> {
    let mut allocated = HashSet::new();
    for item in items {
        if item.end != Terminator::Sync || item.first.prefix.is_some() {
            continue;
        }
        let [cmd] = item.first.commands.as_slice() else {
            continue;
        };
        let Form::Simple(parts) = &cmd.form else {
            continue;
        };
        for r in &cmd.redirections {
            if let Some(fd) = r.fd.and_then(|s| s.strip_prefix('{')?.strip_suffix('}')) {
                allocated.insert(fd);
            }
            if r.operator == "<&"
                && let Some(var) = r.target.strip_prefix('$')
                && allocated.contains(var)
                && params::identifier(var)
                && unset(var)
            {
                return Err("file number expected".into());
            }
        }
        let assignment_only = parts.iter().all(|p| matches!(p, Part::Assignment { .. }));
        for part in parts {
            match part {
                Part::Assignment {
                    value: Value::Array(items),
                    ..
                } if assignment_only => {
                    for key in items
                        .iter()
                        .filter_map(|s| s.strip_prefix('[')?.split_once("]=").map(|(key, _)| key))
                    {
                        // With NO_EXEC, an earlier typeset -A did not install the hash.
                        // A bare unset arithmetic identifier evaluates to subscript zero.
                        if let Some(key) = key.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
                        {
                            let after_number = key.trim_start_matches(|c: char| c.is_ascii_digit());
                            if after_number.len() < key.len()
                                && after_number.starts_with(|c: char| c.is_ascii_alphabetic())
                                && !after_number.starts_with(['e', 'E', 'x', 'X', 'b', 'B'])
                            {
                                let near: String = after_number.chars().take(10).collect();
                                let dots = if near.len() < after_number.len() {
                                    "..."
                                } else {
                                    ""
                                };
                                return Err(format!(
                                    "bad math expression: operator expected at `{near}{dots}'"
                                ));
                            }
                        }
                        if key.starts_with("$(")
                            && !key.starts_with("$((")
                            && expansion::balanced(&key[1..], '(', ')').ok() == Some(key.len() - 1)
                        {
                            // Ordinary command substitution has no stdout in NO_EXEC.
                            return Err("bad subscript for direct array assignment: ".into());
                        }
                        if params::identifier(key) && unset(key) {
                            return Err(format!(
                                "bad subscript for direct array assignment: {key}"
                            ));
                        }
                    }
                }
                Part::Word(word) => {
                    let word = word
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .unwrap_or(word);
                    // A process substitution inside a parameter default still
                    // needs an unquoted closing parenthesis under NO_EXEC.
                    let rhs = word
                        .split_once('=')
                        .filter(|(n, _)| params::identifier(n))
                        .map_or(word, |(_, rhs)| rhs);
                    if let Some(body) = rhs.strip_prefix("${:-=").and_then(|s| s.strip_suffix('}'))
                        && body.starts_with('(')
                        && expansion::balanced(body, '(', ')').is_err()
                    {
                        return Err("unterminated `=(...)'".into());
                    }
                    if let Some(expr) = word.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
                        // A dynamic arithmetic offset can itself fail. Do not report
                        // diagnostics from later commands ahead of that expansion.
                        if expr.split_once(':').is_some_and(|(n, offset)| {
                            params::identifier(n) && offset.starts_with("$(")
                        }) {
                            return Ok(());
                        }
                        check_parameter(expr, &mut unset)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn check_parameter(
    expr: &str,
    unset: &mut impl FnMut(&str) -> bool,
) -> std::result::Result<(), String> {
    if let Some((flags, value)) = expr.strip_prefix('(').and_then(|s| s.split_once(')')) {
        if value.strip_prefix('$').is_some_and(params::identifier) {
            return Err("bad substitution".into());
        }
        if flags == "e"
            && let Some(literal) = value.strip_prefix(":-'").and_then(|s| s.strip_suffix('\''))
            && literal.starts_with("${|")
            && expansion::balanced(&literal[1..], '{', '}').is_err()
        {
            return Err("bad substitution".into());
        }
        if flags.contains('#')
            && flags.contains('X')
            && let Some(literal) = value.strip_prefix(":-")
            && matches!(literal.as_bytes(), [b'@' | b';' | b'\''])
        {
            return Err(format!("bad math expression: invalid character: {literal}"));
        }
        // Z takes a delimiter and a sequence of c, C and n lexer options.
        if let Some(z) = flags.strip_prefix("zZ").or_else(|| flags.strip_prefix('Z'))
            && let Some(delim) = z.chars().next()
            && delim.is_ascii_punctuation()
            && let Some(options) = z[1..].strip_suffix(delim)
            && let Some(bad) = options.find(|c| !matches!(c, 'c' | 'C' | 'n'))
        {
            let position = flags.len() - z.len() + bad + 5;
            return Err(format!(
                "error in flags near position {position} in '${{{expr}}}'"
            ));
        }
    }
    if let Some(dotted) = expr.strip_prefix('.')
        && dotted
            .bytes()
            .all(|c| c == b'.' || c == b'_' || c.is_ascii_alphanumeric())
    {
        let mut names = dotted.split('.');
        if !(names.next().is_some_and(params::identifier)
            && names.next().is_none_or(params::identifier)
            && names.next().is_none())
        {
            return Err("bad substitution".into());
        }
    }
    if let Some((name, slice)) = expr.split_once(':')
        && params::identifier(name)
    {
        if let Some(zip) = slice.strip_prefix("^^")
            && zip.starts_with('^')
        {
            return Err(format!("not an identifier: {zip}"));
        }
        if let Some((start, len)) = slice.split_once(':')
            && let Ok(start) = start.trim().parse::<i64>()
        {
            if len.is_empty() {
                return Err("unrecognized modifier".into());
            }
            if let Ok(len) = len.trim().parse::<i64>()
                && len < 0
                && start >= 0
                && unset(name)
            {
                return Err(format!("substring expression: {len} < {start}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn noexec_diagnostics_agree_with_the_recorded_oracle() {
    let recorded = include_str!("../../xtask/tests/noexec.tsv")
        .lines()
        .filter(|s| !s.starts_with('#'))
        .map(|s| {
            let (case, error) = s.split_once('\t').unwrap();
            (case, error.replace(r"\s", " "))
        })
        .collect::<HashMap<_, _>>();
    let mut errors = vec![];
    let mut matched = 0;
    for chunk in xtask::corpus().unwrap() {
        let source = zeta_parse::decode_source(&chunk.code);
        if let Ok(script) = zeta_parse::parse(&source)
            && let Err(error) = validate(&script, |_| true)
        {
            if recorded.get(chunk.id.as_str()) != Some(&error) {
                errors.push((chunk.id, error));
            } else {
                matched += 1;
            }
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(matched, 21);
    println!(
        "{matched}/{} historical noexec diagnostics reproduced",
        recorded.len()
    );
}

#[cfg(test)]
#[test]
fn validation_does_not_execute_declarations_or_commands() {
    for (code, expected) in [
        (
            "typeset -A h; h=([zeta_missing_key]=v)",
            Some("bad subscript for direct array assignment: zeta_missing_key"),
        ),
        ("print '${.a.}'", None),
        ("print ${.a.}", Some("bad substitution")),
        ("f() { print ${.a.} }; echo ok", None),
        (
            "x='some text'; print ${x:5:-6}",
            Some("substring expression: -6 < 5"),
        ),
        ("typeset -A h=([k]=v)", None),
    ] {
        assert_eq!(
            validate(&zeta_parse::parse(code).unwrap(), |_| true)
                .err()
                .as_deref(),
            expected,
            "{code}"
        );
    }
}
