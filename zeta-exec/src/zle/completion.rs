// Completion parameters, compadd and insertion follow Src/Zle/complete.c,
// compcore.c and compresult.c. Copyright (c) 1999 Sven Wischnowsky.
// See LICENSE.md.
use super::display::visible;
use super::editor::Line;
use super::listing::{Alignment, Candidate, Group, Matches, file_kind};
use crate::*;
use std::ops::Range;

// Decline the whole request at the limit. A truncated list can look like a
// unique match and insert a different filename.
const SCAN_LIMIT: usize = 100_000;
const CANDIDATE_LIMIT: usize = 16_384;
const CANDIDATE_BYTES: usize = 4 << 20;
const MATCH_STATES: usize = 65_536;

fn retain_candidate(count: usize, remaining: &mut usize, size: usize) -> Option<()> {
    if count >= CANDIDATE_LIMIT {
        return None;
    }
    *remaining = remaining.checked_sub(size)?;
    Some(())
}

#[test]
fn completion_limits_names_bytes_and_reachable_boundaries() {
    let mut remaining = 8;
    assert!(retain_candidate(CANDIDATE_LIMIT, &mut remaining, 1).is_none());
    assert!(retain_candidate(0, &mut remaining, 8).is_some());
    assert!(retain_candidate(1, &mut remaining, 1).is_none());
    let matcher = Matchers {
        skip_left: true,
        ..Default::default()
    };
    assert!(matcher.match_path_with_limit("a", "aaaa", 3).is_none());
    assert!(matcher.match_path_with_limit("a", "aaaa", 4).is_some());
}

#[test]
fn listings_and_menus_show_controls_without_changing_candidates() {
    let name = "a\x1b[2J\x07\n";
    let candidate = Candidate {
        alignment: None,
        word: name.into(),
        display: name.into(),
        quoted: false,
        ignored_suffix: String::new(),
        explicit_display: false,
        kind: "fi",
        add_space: true,
        auto_slash: false,
    };
    let mut matches = Matches::default();
    matches.add(Group {
        entries: vec![candidate],
        ..Default::default()
    });
    let (values, listing) = matches.finish("fi=32", &Default::default());
    assert!(listing.starts_with("\x1b[32ma\\u{1b}\\[2J"));
    let menu = Menu {
        values,
        index: 0,
        original: None,
        pending: false,
        replay: None,
        deferred_list: false,
        range: 0..0,
        line: vec![],
        cursor: 0,
    };
    assert_eq!(menu.values[0].word, name);
    for text in [menu.listing(), listing] {
        assert!(!text.contains("\x1b[2J"));
        assert!(!text.contains(['\n', '\x07']));
    }
}

pub(super) fn widget(w: &str) -> bool {
    matches!(
        w,
        "complete-word"
            | "expand-or-complete"
            | "expand-or-complete-prefix"
            | "menu-complete"
            | "menu-expand-or-complete"
            | "reverse-menu-complete"
            | "list-choices"
            | "delete-char-or-list"
            | "menu-select"
    )
}
#[derive(Clone)]
pub(super) struct Menu {
    deferred_list: bool,
    replay: Option<Context>,
    original: Option<Line>,
    pending: bool,
    values: Vec<Candidate>,
    index: usize,
    range: Range<usize>,
    line: Vec<char>,
    cursor: usize,
}

impl Menu {
    pub(super) fn selecting(&self) -> bool {
        self.original.is_some()
    }
    fn advance(&mut self, line: &mut Line, forward: bool) {
        let count = self.values.len();
        self.index = (self.index + if forward { 1 } else { count - 1 }) % count;
        let replacement = self.values[self.index].word.chars().collect::<Vec<_>>();
        line.splice(self.range.clone(), &replacement);
        self.range.end = self.range.start + replacement.len();
        self.line = line.text.clone();
        self.cursor = line.cursor;
    }
    fn listing(&self) -> String {
        self.values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                if self.index == i {
                    format!("\x1b[7m{}\x1b[27m", visible(&v.display))
                } else {
                    visible(&v.display).into_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    }
}
impl super::Editor {
    pub(super) fn menu_key(&mut self, widget: &str) -> bool {
        if !self.menu.as_ref().is_some_and(|m| m.original.is_some()) {
            return false;
        }
        let mut menu = self.menu.take().unwrap();
        match widget.trim_start_matches('.') {
            "accept-line" => true,
            "send-break" | "undo" => {
                self.line = menu.original.take().unwrap();
                true
            }
            "forward-char"
            | "down-line-or-history"
            | "down-line"
            | "menu-complete"
            | "complete-word"
            | "expand-or-complete"
            | "menu-select"
            | "backward-char"
            | "up-line-or-history"
            | "up-line"
            | "reverse-menu-complete" => {
                let forward = !matches!(
                    widget.trim_start_matches('.'),
                    "backward-char" | "up-line-or-history" | "up-line" | "reverse-menu-complete"
                );
                menu.advance(&mut self.line, forward);
                self.auto_suffix = menu.values[menu.index]
                    .auto_slash
                    .then_some((self.line.cursor, '/'));
                self.message = menu.listing();
                self.menu = Some(menu);
                true
            }
            _ => false,
        }
    }
}
#[derive(Default)]
struct Matchers {
    // The first matching rule determines which spelling is inserted.
    pairs: Vec<(char, char, bool)>,
    anchors: Vec<Anchor>,
    skip_left: bool,
    empty_matches: Vec<(char, bool)>,
    leading: Vec<(pattern::Pattern, bool)>,
    initial_runs: Vec<(pattern::Pattern, bool)>,
}
struct Anchor {
    boundary: pattern::Pattern,
    left: Option<pattern::Pattern>,
    multiple: bool,
}
fn accepts(p: &pattern::Pattern, c: char) -> bool {
    p.matches(c.encode_utf8(&mut [0; 4]).as_bytes())
}

fn letters(raw: &str) -> Option<Vec<char>> {
    let mut chars = raw.chars().peekable();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        if chars.peek() == Some(&'-') {
            chars.next();
            let last = chars.next()?;
            if last < c || last as u32 - c as u32 > 1024 {
                return None;
            }
            out.extend(c..=last);
        } else {
            out.push(c);
        }
    }
    Some(out)
}

impl Matchers {
    // Keep matcher boundaries so common text after an ambiguous stretch can
    // still be inserted. Each boundary carries the character typed there.
    fn alignment(&self, prefix: &str, word: &str) -> Option<Alignment> {
        if self.anchors.is_empty() && !self.pairs.iter().any(|p| !p.2) {
            return None;
        }
        let path = self.match_path(prefix, word)?;
        let mut parts = vec![(None, String::new())];
        let mut gaps = vec![];
        let mut start = 0;
        let mut conditional_gap = false;
        let mut matched_section = String::new();
        for (c, i) in prefix.chars().zip(path) {
            let anchor = self
                .anchors
                .iter()
                .any(|a| a.left.is_none() && accepts(&a.boundary, c));
            conditional_gap |= i > start
                && self
                    .anchors
                    .iter()
                    .any(|a| a.left.is_some() && accepts(&a.boundary, c));
            parts.last_mut()?.1.push_str(&word[start..i]);
            if anchor || self.pairs.iter().any(|&(l, _, keep)| l == c && !keep) {
                if conditional_gap {
                    // Inside a word segment the coanchor permits a gap, but
                    // the user has supplied both ends of it. Keep that spelling
                    // when merging the segment at the next explicit anchor.
                    parts.last_mut()?.1 = matched_section.clone();
                    gaps.push(parts.len() - 1);
                    conditional_gap = false;
                }
                matched_section.clear();
                parts.push((Some(c), String::new()));
            }
            matched_section.push(c);
            let next = word[i..].chars().next()?;
            parts.last_mut()?.1.push(next);
            start = i + next.len_utf8();
        }
        if conditional_gap {
            return None;
        }
        parts.last_mut()?.1.push_str(&word[start..]);
        let leading_anchors = parts[0]
            .1
            .chars()
            .filter(|&c| {
                self.anchors
                    .iter()
                    .any(|a| a.multiple && accepts(&a.boundary, c))
            })
            .collect();
        Some(Alignment {
            parts,
            leading_anchors,
            gaps,
        })
    }
    fn match_path(&self, prefix: &str, word: &str) -> Option<Vec<usize>> {
        self.match_path_with_limit(prefix, word, MATCH_STATES)
    }
    fn match_path_with_limit(
        &self,
        prefix: &str,
        word: &str,
        mut remaining: usize,
    ) -> Option<Vec<usize>> {
        // Keep one predecessor per reachable boundary. A later occurrence
        // of an anchor can succeed when the following literal did not fit.
        let mut layers = vec![BTreeMap::from([(0, 0)])];
        let mut previous = None;
        for c in prefix.chars() {
            let anchors: Vec<_> = self
                .anchors
                .iter()
                .filter(|a| {
                    accepts(&a.boundary, c)
                        && a.left
                            .as_ref()
                            .is_none_or(|p| previous.is_some_and(|l| accepts(p, l)))
                })
                .collect();
            let mut next = BTreeMap::new();
            // Starts are ordered. Within one layer every scan stops at the
            // same kind of boundary, so overlapping ranges need one visit.
            let mut scanned_until = 0;
            for &start in layers.last()?.keys() {
                if start < scanned_until {
                    continue;
                }
                for (n, w) in word[start..].char_indices() {
                    let i = start + n;
                    scanned_until = i + w.len_utf8();
                    if self.spelling(c, w).is_some() {
                        remaining = remaining.checked_sub(1)?;
                        next.insert(scanned_until, start);
                    }
                    if !(previous.is_none() && self.skip_left
                        || anchors
                            .iter()
                            .any(|a| a.multiple || !accepts(&a.boundary, w)))
                    {
                        break;
                    }
                }
            }
            if next.is_empty() {
                return None;
            }
            layers.push(next);
            previous = Some(c);
        }
        let mut end = *layers.last()?.keys().next()?;
        let mut path = vec![];
        for layer in layers[1..].iter().rev() {
            path.push(end - word[..end].chars().next_back()?.len_utf8());
            end = layer[&end];
        }
        path.reverse();
        Some(path)
    }
    fn add(&mut self, shell: &Shell<'_>, spec: &str) -> Result<()> {
        let invalid = || Fault::error(format!("unsupported match specification: {spec}"));
        let Some((kind, patterns)) = spec.split_once(':') else {
            return Err(invalid());
        };
        if !matches!(
            kind,
            "m" | "M" | "r" | "R" | "l" | "L" | "b" | "B" | "e" | "E"
        ) {
            let c = kind.chars().next().unwrap_or(':');
            return Err(Fault::error(format!(
                "unknown match specification character `{c}'"
            )));
        }
        if patterns.is_empty() {
            return Err(Fault::error("missing patterns"));
        }
        if patterns
            .split('=')
            .any(|p| p.starts_with('{') && !p.ends_with('}'))
        {
            return Err(Fault::error("unterminated character class"));
        }
        if !patterns.contains('=') {
            return Err(Fault::error("missing word pattern"));
        }
        if let Some(rule) = spec.strip_prefix("m:").or_else(|| spec.strip_prefix("M:")) {
            let (left, right) = rule.split_once('=').ok_or_else(invalid)?;
            if right.is_empty() && left.chars().count() == 1 {
                self.empty_matches
                    .push((left.chars().next().unwrap(), kind == "M"));
                return Ok(());
            }
            let chars = |s: &str| {
                let inner = s.strip_prefix('{')?.strip_suffix('}')?;
                letters(inner)
            };
            let (a, b) = if left.starts_with('{') || right.starts_with('{') {
                (
                    chars(left).ok_or_else(invalid)?,
                    chars(right).ok_or_else(invalid)?,
                )
            } else {
                if left.chars().count() != 1 || right.chars().count() != 1 {
                    return Err(invalid());
                }
                (left.chars().collect(), right.chars().collect())
            };
            if a.len() != b.len() || a.is_empty() {
                return Err(invalid());
            }
            self.pairs.extend(
                a.into_iter()
                    .zip(b)
                    .map(|(l, r)| (l, r, spec.starts_with('M'))),
            );
        } else if matches!(kind, "b" | "B") && patterns.ends_with('=') && patterns.len() > 1 {
            self.initial_runs.push((
                shell.compile_pattern(&patterns.as_bytes()[..patterns.len() - 1])?,
                kind == "B",
            ));
        } else if matches!(kind, "l" | "L") && patterns.starts_with('|') && patterns.ends_with('=')
        {
            self.leading.push((
                shell.compile_pattern(&patterns.as_bytes()[1..patterns.len() - 1])?,
                kind == "L",
            ));
        } else if spec == "l:|=*" {
            self.skip_left = true;
        } else if let Some((sides, stars)) =
            spec.strip_prefix("r:").and_then(|s| s.rsplit_once('='))
        {
            let (left, pat) = if let Some((l, r)) = sides.split_once("||") {
                (Some(shell.compile_pattern(l.as_bytes())?), r)
            } else {
                (None, sides.strip_prefix('|').ok_or_else(invalid)?)
            };
            if !matches!(stars, "*" | "**") {
                return Err(invalid());
            }
            if !pat.is_empty() {
                self.anchors.push(Anchor {
                    boundary: shell.compile_pattern(pat.as_bytes())?,
                    left,
                    multiple: stars == "**",
                });
            }
        } else {
            return Err(invalid());
        }
        Ok(())
    }

    fn spelling(&self, line: char, word: char) -> Option<char> {
        if line == word {
            return Some(word);
        }
        self.pairs
            .iter()
            .find(|&&(l, r, _)| l == line && r == word)
            .map(|&(_, _, keep)| if keep { line } else { word })
    }

    fn complete(&self, prefix: &str, suffix: &str, word: &str) -> Option<String> {
        if !self.anchors.is_empty()
            && self.empty_matches.is_empty()
            && self.leading.is_empty()
            && self.initial_runs.is_empty()
        {
            // When the text to the right already matches the word ending, the
            // insertion can fill the entire gap between prefix and suffix.
            if !suffix.is_empty()
                && let Some(value) = self.complete_body(prefix, suffix, word)
            {
                return Some(value);
            }
            let line = format!("{prefix}{suffix}");
            let path = self.match_path(&line, word)?;
            let mut result = String::new();
            let mut start = 0;
            for (c, i) in line.chars().zip(path) {
                let w = word[i..].chars().next()?;
                result.push_str(&word[start..i]);
                result.push(self.spelling(c, w)?);
                start = i + w.len_utf8();
            }
            result.push_str(&word[start..]);
            return Some(result);
        }
        if let Some(result) = self.complete_body(prefix, suffix, word) {
            return Some(result);
        }
        if !self.initial_runs.is_empty() {
            let mut rest = prefix;
            let mut kept = String::new();
            while let Some(c) = rest.chars().next() {
                if let Some((_, keep)) = self.empty_matches.iter().find(|(ch, _)| *ch == c) {
                    if *keep {
                        kept.push(c);
                    }
                    rest = &rest[c.len_utf8()..];
                } else if let Some((end, keep)) =
                    self.initial_runs.iter().find_map(|(pattern, keep)| {
                        rest.char_indices()
                            .map(|(n, c)| n + c.len_utf8())
                            .find(|&end| pattern.matches(&rest.as_bytes()[..end]))
                            .map(|end| (end, *keep))
                    })
                {
                    if keep {
                        kept.push_str(&rest[..end]);
                    }
                    rest = &rest[end..];
                } else {
                    break;
                }
                if let Some(value) = self.complete_body(rest, suffix, word) {
                    return Some(kept + &value);
                }
            }
        }
        for (pattern, keep) in &self.leading {
            for (i, c) in prefix.char_indices().rev() {
                let (start, rest) = prefix.split_at(i + c.len_utf8());
                if pattern.matches(start.as_bytes())
                    && let Some(value) = self.complete_body(rest, suffix, word)
                {
                    return Some(if *keep {
                        format!("{start}{value}")
                    } else {
                        value
                    });
                }
            }
        }
        None
    }

    fn complete_body(&self, prefix: &str, suffix: &str, word: &str) -> Option<String> {
        let mut rest = word;
        let mut result = String::new();
        let mut previous = None;
        for (index, line) in prefix.chars().enumerate() {
            let mut found = None;
            for (i, c) in rest.char_indices() {
                if let Some(spelling) = self.spelling(line, c) {
                    found = Some((i, c, spelling));
                    break;
                }
                if !(index == 0 && self.skip_left
                    || self.anchors.iter().any(|a| {
                        accepts(&a.boundary, line)
                            && a.left
                                .as_ref()
                                .is_none_or(|p| previous.is_some_and(|ch| accepts(p, ch)))
                            && (a.multiple || !accepts(&a.boundary, c))
                    }))
                {
                    break;
                }
            }
            previous = Some(line);
            if found.is_none()
                && let Some((_, keep)) = self.empty_matches.iter().find(|(c, _)| *c == line)
            {
                if *keep {
                    result.push(line);
                }
                continue;
            }
            let (i, c, spelling) = found?;
            result.push_str(&rest[..i]);
            result.push(spelling);
            rest = &rest[i + c.len_utf8()..];
        }
        let mut ending = Vec::new();
        for line in suffix.chars().rev() {
            let c = rest.chars().next_back()?;
            ending.push(self.spelling(line, c)?);
            rest = &rest[..rest.len() - c.len_utf8()];
        }
        result.push_str(rest);
        result.extend(ending.into_iter().rev());
        Some(result)
    }
}

fn common_prefix<'a>(mut words: impl Iterator<Item = &'a str>) -> &'a str {
    let Some(mut common) = words.next() else {
        return "";
    };
    for word in words {
        let len = common
            .chars()
            .zip(word.chars())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum();
        common = &common[..len];
    }
    common
}

fn merged_match<'a>(
    candidates: impl Iterator<Item = &'a Candidate> + Clone,
) -> (String, Vec<usize>, usize) {
    let common = common_prefix(candidates.clone().map(|c| c.word.as_str()));
    let fallback = || {
        (
            common.to_string(),
            vec![common.chars().count()],
            common.chars().count(),
        )
    };
    let Some(alignments) = candidates
        .clone()
        .map(|c| c.alignment.as_ref())
        .collect::<Option<Vec<_>>>()
    else {
        return fallback();
    };
    let Some(first) = alignments.first().map(|a| &a.parts) else {
        return fallback();
    };
    if !alignments.iter().all(|a| a.parts.len() == first.len()) {
        return fallback();
    }
    let mut result = String::new();
    let mut positions = vec![];
    let mut widest = None;
    let mut cursor = 0;
    for (i, (typed, first_text)) in first.iter().enumerate() {
        let pieces = alignments.iter().map(|a| a.parts[i].1.as_str());
        if pieces.clone().all(|s| s == first_text) {
            result.push_str(first_text);
            if alignments.iter().any(|a| a.gaps.contains(&i)) {
                positions.push(result.chars().count());
            }
        } else {
            let preferred = pieces
                .clone()
                .filter(|s| typed.is_some_and(|c| s.starts_with(c)));
            let extension = if preferred.clone().next().is_some() {
                common_prefix(preferred)
            } else {
                common_prefix(pieces.clone())
            };
            result.push_str(extension);
            positions.push(result.chars().count());
            let mut spread = pieces.clone().map(|s| s.chars().count()).max().unwrap()
                - extension.chars().count();
            if i == 0
                && extension.is_empty()
                && alignments.iter().any(|a| !a.leading_anchors.is_empty())
            {
                let shared = common_prefix(alignments.iter().map(|a| a.leading_anchors.as_str()));
                if shared.is_empty() {
                    break;
                }
                // A shared intervening anchor separates two insertion gaps.
                spread = pieces
                    .flat_map(|s| s.split(|c| shared.contains(c)))
                    .map(|gap| gap.chars().count())
                    .max()
                    .unwrap_or(0);
                for c in shared.chars() {
                    result.push(c);
                    positions.push(result.chars().count());
                }
            }
            if widest.is_none_or(|n| {
                spread > n
                    || spread == n
                        && typed.is_some_and(|c| {
                            !c.is_alphanumeric()
                                || alignments.iter().all(|a| a.parts[i].1.starts_with(c))
                        })
            }) {
                widest = Some(spread);
                cursor = result.chars().count();
            }
        }
    }
    positions.push(result.chars().count());
    positions.dedup();
    if widest.is_none() {
        cursor = result.chars().count();
    }
    (result, positions, cursor)
}

#[derive(Clone)]
struct Context {
    words: Vec<String>,
    current: usize,
    range: Range<usize>,
    prefix: String,
    suffix: String,
    quote: Option<char>,
    redirect: Option<String>,
    array: Option<String>,
}

fn unquote(chars: &[char], native_paths: bool) -> String {
    let mut result = String::new();
    let mut quote = None;
    let mut chars = chars.iter().copied().peekable();
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if c == '\\'
            && quote != Some('\'')
            && chars.peek().is_some_and(|c| {
                !native_paths || c.is_whitespace() || "'\"\\`$*?[]()|;&<>!#~".contains(*c)
            })
        {
            result.push(chars.next().unwrap());
        } else {
            result.push(c);
        }
    }
    result
}
impl Context {
    fn new(line: &Line) -> Self {
        let buf = &line.text;
        let cursor = line.cursor;
        let mut ranges = vec![];
        let mut start = None;
        let mut quote = None;
        let mut escape = false;
        let mut cmd_start = 0;
        let mut redirect_target = None;
        let mut array = None;
        let mut stop = buf.len();
        let source: String = buf.iter().collect();
        let mut chars = source.char_indices().enumerate();
        while let Some((i, (byte, c))) = chars.next() {
            if i == stop {
                break;
            }
            if escape {
                escape = false;
                continue;
            }
            if c == '\\' && quote != Some('\'') {
                start.get_or_insert(i);
                escape = true;
                continue;
            }
            if quote == Some(c) {
                quote = None;
                continue;
            }
            if quote.is_none() {
                if matches!(c, '<' | '>' | '&')
                    && let Some(op) = zeta_lex::redirection_operator(&source[byte..])
                {
                    if let Some(s) = start.take()
                        && !(i == s + 1 && buf[s].is_ascii_digit())
                    {
                        ranges.push(s..i);
                    }
                    if i + op.len() <= cursor {
                        redirect_target = Some((ranges.len(), op.to_owned()));
                    }
                    for _ in 1..op.len() {
                        chars.next();
                    }
                    continue;
                }
                if c == '('
                    && i < cursor
                    && let Some(s) = start
                    && let Some(name) = buf[s..i].iter().collect::<String>().strip_suffix('=')
                    && params::identifier(name)
                {
                    let end = expansion::balanced(&source[byte..], '(', ')')
                        .map_or(buf.len(), |len| {
                            i + source[byte..byte + len].chars().count() - 1
                        });
                    if cursor <= end {
                        array = Some(name.to_owned());
                        cmd_start = ranges.len();
                        start = None;
                        stop = end;
                        continue;
                    }
                }
                if c.is_whitespace() || "|;&".contains(c) {
                    if let Some(s) = start.take() {
                        ranges.push(s..i);
                    }
                    if "|;&\n".contains(c) {
                        if i < cursor {
                            cmd_start = ranges.len();
                            redirect_target = None;
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                if matches!(c, '\'' | '"') {
                    quote = Some(c);
                }
            }
            start.get_or_insert(i);
        }
        if let Some(s) = start {
            ranges.push(s..stop);
        }
        let mut ranges = ranges.split_off(cmd_start);
        let current = if let Some(idx) = ranges
            .iter()
            .position(|r| r.start <= cursor && cursor <= r.end)
        {
            idx
        } else {
            let idx = ranges.partition_point(|r| r.end < cursor);
            ranges.insert(idx, cursor..cursor);
            idx
        };
        let range = ranges[current].clone();
        let words = ranges
            .iter()
            .map(|r| buf[r.clone()].iter().collect::<String>())
            .collect::<Vec<_>>();
        let quote = buf
            .get(range.start)
            .copied()
            .filter(|c| matches!(c, '\'' | '"'));
        let prefix = unquote(&buf[range.start..cursor], cfg!(windows));
        let suffix = unquote(&buf[cursor..range.end], cfg!(windows));
        // zsh's function files split paths on '/'. Windows accepts the same
        // separator when the completed argument is submitted to a child.
        #[cfg(windows)]
        let (words, prefix, suffix) = if prefix.contains('\\') && !prefix.starts_with('$') {
            let mut words = words;
            words[current] = words[current].replace('\\', "/");
            (words, prefix.replace('\\', "/"), suffix.replace('\\', "/"))
        } else {
            (words, prefix, suffix)
        };
        Self {
            words,
            current,
            range,
            prefix,
            suffix,
            quote,
            redirect: redirect_target
                .filter(|(i, _)| *i == cmd_start + current)
                .map(|(_, op)| op),
            array,
        }
    }
    fn render(&self, s: &str, prequoted: bool, finished: bool) -> String {
        if let Some(q) = self.quote {
            let value = if prequoted {
                s.to_owned()
            } else if q == '\'' {
                s.replace('\'', "'\\''")
            } else {
                s.replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$")
                    .replace('`', "\\`")
            };
            let mut word = format!("{q}{value}");
            if finished {
                word.push(q);
            }
            return word;
        }
        if prequoted {
            return s.to_owned();
        }
        let parameter = self.prefix.starts_with('$');
        let mut result = String::new();
        let dynamic = self.prefix.starts_with("~[") && s.starts_with("~[");
        let body = if dynamic {
            result.push_str("~[");
            &s[2..]
        } else {
            s
        };
        let close = dynamic && body.ends_with(']');
        for c in body[..body.len() - usize::from(close)].chars() {
            if c.is_whitespace() || "'\"\\`*?[]()|;&<>!#".contains(c) || c == '$' && !parameter {
                result.push('\\');
            }
            result.push(c);
        }
        if close {
            result.push(']');
        }
        result
    }
}

impl Shell<'_> {
    pub(crate) fn with_completion_parameters(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<i32>,
    ) -> Result<i32> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return run(self);
        }
        let saved = [
            "words",
            "CURRENT",
            "PREFIX",
            "SUFFIX",
            "IPREFIX",
            "ISUFFIX",
            "QIPREFIX",
            "QISUFFIX",
            "compquote",
            "redirections",
        ]
        .into_iter()
        .map(|name| (name.to_owned(), self.snapshot(name)))
        .collect();
        let key = b"restore".to_vec();
        let prior = self.variables.get_mut("compstate").and_then(|p| {
            if let Data::Association(map) = &mut p.data {
                Arc::make_mut(map).insert(key.clone(), b"auto".to_vec())
            } else {
                None
            }
        });
        let status = run(self);
        if let Some(p) = self.variables.get_mut("compstate")
            && let Data::Association(map) = &mut p.data
        {
            let map = Arc::make_mut(map);
            let restore = map.remove(&key);
            if let Some(prior) = prior {
                map.insert(key, prior);
            }
            if restore.as_deref() == Some(b"auto") {
                self.restore(saved);
            }
        }
        status
    }
    fn default_matches(&self, ctx: &Context) -> Option<Vec<String>> {
        let mut remaining = CANDIDATE_BYTES;
        let mut files = vec![];
        let mut keep = |s: String| {
            retain_candidate(files.len(), &mut remaining, s.len())?;
            files.push(s);
            Some(())
        };
        let p = &ctx.prefix;
        if let Some(rest) = p.strip_prefix('$') {
            let braced = rest.starts_with('{');
            let prefix = rest.trim_start_matches('{');
            for n in self
                .parameter_names()
                .into_iter()
                .filter(|n| n.starts_with(prefix))
            {
                keep(if braced {
                    format!("${{{n}}}")
                } else {
                    format!("${n}")
                })?;
            }
            return Some(files);
        }
        if ctx.current == 0
            && ctx.redirect.is_none()
            && ctx.array.is_none()
            && !p.contains(['/', '\\'])
        {
            // The caller sorts and deduplicates the retained names.
            for cmd in builtins::BUILTINS
                .iter()
                .copied()
                .chain(self.modules.builtin_names())
                .filter(|s| s.starts_with(p) && s.ends_with(&ctx.suffix))
            {
                keep(cmd.to_owned())?;
            }
            for key in self.functions.keys().chain(self.command_paths().keys()) {
                let cmd = String::from_utf8_lossy(key);
                if cmd.starts_with(p) && cmd.ends_with(&ctx.suffix) {
                    keep(cmd.into_owned())?;
                }
            }
            return Some(files);
        }
        let split = p
            .rfind(|c| c == '/' || cfg!(windows) && c == '\\')
            .map_or(0, |i| i + 1);
        let (prefix, name) = p.split_at(split);
        let path = if let Some(tail) = prefix.strip_prefix("~/") {
            self.cwd
                .join(word::native(&self.current("HOME").data.scalar()).unwrap_or_default())
                .join(tail)
        } else {
            self.cwd.join(prefix)
        };
        if let Ok(entries) = path.read_dir() {
            for (index, entry) in entries.enumerate() {
                if index >= SCAN_LIMIT {
                    return None;
                }
                let Ok(e) = entry else {
                    continue;
                };
                let file = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') && file.starts_with('.') {
                    continue;
                }
                let starts = if cfg!(windows) {
                    file.to_lowercase().starts_with(&name.to_lowercase())
                } else {
                    file.starts_with(name)
                };
                if starts && file.ends_with(&ctx.suffix) {
                    let slash = if e.path().is_dir() {
                        if prefix.ends_with('\\') { "\\" } else { "/" }
                    } else {
                        ""
                    };
                    keep(format!("{prefix}{file}{slash}"))?;
                }
            }
        }
        Some(files)
    }

    pub(super) fn complete(
        &mut self,
        base: &str,
        function: Option<&[u8]>,
        fds: &Descriptors,
    ) -> Result<i32> {
        let automenu = self.options.contains("automenu");
        let autolist = self.options.contains("autolist");
        let bashlist = self.options.contains("bashautolist");
        let context = Context::new(&self.editor.as_ref().unwrap().line);
        let command = context.words.first().map_or("", String::as_str);
        let style = format!(":completion::complete:{command}::");
        let select = self.keymaps.get("menuselect").is_some()
            && self
                .style_values(&style, "menu", fds)?
                .is_some_and(|values| values.iter().any(|v| v == b"select"));
        let editor = self.editor.as_mut().unwrap();
        if base == "delete-char-or-list" && editor.line.cursor < editor.line.text.len() {
            let i = editor.line.cursor;
            editor.line.splice(i..i + 1, &[]);
            return Ok(0);
        }
        let mut cycling = base.contains("menu");
        let mut automenu_started = false;
        let mut show_deferred = false;
        let mut replay = None;
        if let Some(mut menu) = editor.menu.take()
            && (cycling
                || (automenu || menu.deferred_list)
                    && matches!(base, "complete-word" | "expand-or-complete"))
            && menu.line == editor.line.text
            && menu.cursor == editor.line.cursor
        {
            if menu.deferred_list && !cycling {
                show_deferred = true;
            } else if menu.replay.is_some() && !cycling {
                replay = menu.replay.take();
            } else if menu.pending && function.is_some() {
                // zsh calls the completion function again when entering automenu.
                cycling = true;
                automenu_started = true;
            } else {
                if select && menu.original.is_none() {
                    menu.original = Some(editor.line.clone());
                }
                menu.advance(&mut editor.line, base != "reverse-menu-complete");
                if menu.selecting() {
                    editor.message = menu.listing();
                }
                editor.auto_suffix = menu.values[menu.index]
                    .auto_slash
                    .then_some((editor.line.cursor, '/'));
                editor.menu = Some(menu);
                return Ok(0);
            }
        }
        let repeated = replay.is_some();
        let mut ctx = replay.unwrap_or_else(|| Context::new(&editor.line));
        let mut insert = String::from("unambiguous");
        let mut list = autolist;
        let (mut matches, listing) = if let Some(f) = function {
            let mut saved = HashMap::new();
            let var = if ctx.quote != Some('\'') {
                ctx.prefix
                    .strip_prefix("${")
                    .map(|n| ("${", n))
                    .or_else(|| ctx.prefix.strip_prefix('$').map(|n| ("$", n)))
            } else {
                None
            };
            let var = var.filter(|(_, n)| n.chars().all(|c| c == '_' || c.is_alphanumeric()));
            let (iprefix, prefix) = var.unwrap_or(("", &ctx.prefix));
            let state = BTreeMap::from([
                (
                    b"context".to_vec(),
                    if var.is_some() {
                        b"parameter".to_vec()
                    } else if ctx.redirect.is_some() {
                        b"redirect".to_vec()
                    } else if ctx.array.is_some() {
                        b"array_value".to_vec()
                    } else {
                        b"command".to_vec()
                    },
                ),
                (
                    b"insert".to_vec(),
                    if matches!(base, "list-choices" | "delete-char-or-list") {
                        vec![]
                    } else if cycling {
                        b"menu".to_vec()
                    } else {
                        b"unambiguous".to_vec()
                    },
                ),
                (
                    b"list".to_vec(),
                    if autolist || base == "list-choices" {
                        b"list".to_vec()
                    } else {
                        vec![]
                    },
                ),
                (b"nmatches".to_vec(), b"0".to_vec()),
                (
                    b"redirect".to_vec(),
                    ctx.redirect.as_deref().unwrap_or("").as_bytes().into(),
                ),
                (
                    b"parameter".to_vec(),
                    ctx.array.as_deref().unwrap_or("").as_bytes().into(),
                ),
                (
                    b"quote".to_vec(),
                    ctx.quote.into_iter().collect::<String>().into_bytes(),
                ),
            ]);
            for (n, data) in [
                (
                    "words",
                    Data::Array(ctx.words.iter().map(|w| w.as_bytes().into()).collect()),
                ),
                (
                    "CURRENT",
                    Data::Scalar((ctx.current + 1).to_string().into_bytes()),
                ),
                ("PREFIX", Data::Scalar(prefix.as_bytes().into())),
                ("SUFFIX", Data::Scalar(ctx.suffix.as_bytes().into())),
                ("IPREFIX", Data::Scalar(iprefix.as_bytes().into())),
                ("ISUFFIX", Data::default()),
                ("QIPREFIX", Data::default()),
                ("QISUFFIX", Data::default()),
                ("compstate", Data::association(state)),
                ("compquote", Data::default()),
            ] {
                saved.insert(n.into(), self.snapshot(n));
                self.store_param(
                    n,
                    Parameter {
                        data,
                        ..Default::default()
                    },
                    fds,
                )?;
            }
            let outer = self
                .editor
                .as_mut()
                .unwrap()
                .matches
                .replace(Matches::default());
            let utils = std::mem::take(&mut self.editor.as_mut().unwrap().computil);
            let persistent = self.permanent_fds.clone();
            let revision = self.fd_revision;
            let result = self.call_function(f, &[], fds);
            if let Some(Data::Association(state)) = self.get("compstate") {
                if let Some(mode) = state.get(b"insert".as_slice()) {
                    insert = String::from_utf8_lossy(mode).into_owned();
                }
                if let Some(mode) = state.get(b"list".as_slice()) {
                    list = !mode.is_empty();
                }
            }
            let mut matches = std::mem::replace(&mut self.editor.as_mut().unwrap().matches, outer)
                .unwrap_or_default();
            self.editor.as_mut().unwrap().computil = utils;
            self.permanent_fds = persistent;
            self.fd_revision = revision;
            self.restore(saved);
            result?;
            let columns = self.setting("COLUMNS", "80").parse().unwrap_or(80);
            let colors = self.setting("ZLS_COLORS", "");
            self.with_prompt(false, columns, |prompt| matches.finish(&colors, prompt))
        } else {
            let Some(mut matches) = self.default_matches(&ctx) else {
                self.editor.as_mut().unwrap().message = "Too many matches to complete".into();
                return Ok(1);
            };
            matches.sort();
            matches.dedup();
            let listing = matches
                .iter()
                .map(|word| visible(word))
                .collect::<Vec<_>>()
                .join("  ");
            (
                matches
                    .into_iter()
                    .map(|word| Candidate {
                        alignment: None,
                        ignored_suffix: String::new(),
                        quoted: false,
                        auto_slash: word.ends_with('/'),
                        add_space: !word.ends_with(['/', '\\']),
                        display: word.clone(),
                        explicit_display: false,
                        kind: "no",
                        word,
                    })
                    .collect(),
                listing,
            )
        };
        let editor = self.editor.as_mut().unwrap();
        // _prefix moves the right buffer to ISUFFIX. Keep those original
        // characters in the editor, including during common-prefix insertion.
        if !ctx.suffix.is_empty() && matches.iter().all(|m| m.ignored_suffix == ctx.suffix) {
            ctx.range.end = editor.line.cursor;
            for m in &mut matches {
                m.word.truncate(m.word.len() - m.ignored_suffix.len());
            }
        }
        if matches.is_empty() {
            if list {
                editor.listing = listing;
            }
            return Ok(1);
        }
        if matches!(base, "list-choices" | "delete-char-or-list") {
            if list || base == "list-choices" {
                editor.listing = listing;
            }
            return Ok(0);
        }
        cycling |= insert == "menu";
        let unique = matches.len() == 1;
        let selected = insert
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < matches.len());
        let index = if base == "reverse-menu-complete" {
            matches.len() - 1
        } else {
            selected.unwrap_or(0)
        };
        let menu_values = |matches: &mut Vec<Candidate>| {
            for m in matches.iter_mut() {
                m.word = ctx.render(&m.word, m.quoted, m.add_space);
            }
            std::mem::take(matches)
        };
        let (common, positions, cursor) = merged_match(matches.iter());
        let split = positions.len() > 1 && !unique && !cycling && selected.is_none();
        if insert.is_empty() && unique {
            if list {
                editor.listing = listing;
            }
            return Ok(0);
        }
        let word = if unique || cycling || selected.is_some() {
            matches[index].word.clone()
        } else {
            if insert.is_empty()
                || common.len() < ctx.prefix.len()
                || common.len() == ctx.prefix.len() && (!split || common == ctx.prefix)
                || repeated
            {
                let defer = bashlist && !show_deferred && !repeated;
                if list && !defer {
                    editor.listing = listing;
                }
                if automenu || defer {
                    editor.menu = Some(Menu {
                        deferred_list: defer,
                        replay: None,
                        original: None,
                        pending: true,
                        index: matches.len() - 1,
                        range: ctx.range.clone(),
                        values: menu_values(&mut matches),
                        line: editor.line.text.clone(),
                        cursor: editor.line.cursor,
                    });
                }
                return Ok(0);
            }
            common
        };
        let add_space = unique && matches[index].add_space;
        let mut value = ctx.render(&word, matches[index].quoted, add_space);
        if add_space {
            value.push(' ');
        }
        let chars: Vec<_> = value.chars().collect();
        let original =
            ((base == "menu-select" || select && cycling) && !unique).then(|| editor.line.clone());
        let auto_slash = matches[index].auto_slash;
        editor.line.splice(ctx.range.clone(), &chars);
        let end = ctx.range.start + chars.len();
        editor.line.cursor = if split { ctx.range.start + cursor } else { end };
        if split {
            if list && ctx.words[ctx.current] == value {
                editor.listing = listing.clone();
            }
            let mut next_ctx = ctx.clone();
            next_ctx.range.end = end;
            editor.menu = Some(Menu {
                original: None,
                pending: true,
                replay: Some(next_ctx),
                deferred_list: false,
                index: matches.len() - 1,
                range: ctx.range.start..end,
                values: menu_values(&mut matches),
                line: editor.line.text.clone(),
                cursor: editor.line.cursor,
            });
        }
        editor.auto_suffix = if add_space {
            Some((end, ' '))
        } else {
            ((unique || cycling || selected.is_some()) && auto_slash).then_some((end, '/'))
        };
        editor.message.clear();
        if cycling && !unique {
            if list && base != "menu-select" && insert == "menu" && !automenu_started {
                editor.listing = listing;
            }
            let menu = Menu {
                deferred_list: false,
                replay: None,
                original,
                pending: false,
                range: ctx.range.start..end,
                values: menu_values(&mut matches),
                index,
                line: editor.line.text.clone(),
                cursor: end,
            };
            if menu.original.is_some() {
                editor.message = menu.listing();
            }
            editor.menu = Some(menu);
        }
        Ok(0)
    }
    pub(crate) fn completion_condition(
        &mut self,
        name: &str,
        args: &[&str],
        fds: &Descriptors,
    ) -> Result<bool> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return Ok(false);
        }
        if matches!(name, "after" | "between") {
            let (start, end) = match (name, args) {
                ("after", [a]) => (*a, None),
                ("between", [a, b]) => (*a, Some(*b)),
                _ => return Err(Fault::error("incorrect number of condition arguments")),
            };
            let words = self.get("words").unwrap_or_default().fields();
            let current = self
                .setting("CURRENT", "1")
                .parse::<usize>()
                .unwrap_or(1)
                .saturating_sub(1);
            if current >= words.len() {
                return Ok(false);
            }
            let before = &words[..current];
            let pat = self.pattern_argument(start, fds)?;
            let pattern = self.compile_pattern(&pat)?;
            let Some(marker) = before.iter().rposition(|w| pattern.matches(w)) else {
                return Ok(false);
            };
            if let Some(end) = end {
                let pat = self.pattern_argument(end, fds)?;
                let pattern = self.compile_pattern(&pat)?;
                if words[marker + 1..=current]
                    .iter()
                    .any(|w| pattern.matches(w))
                {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        let (nth, raw) = match args {
            [raw] => (1, *raw),
            [n, raw] => (
                self.math_word(n, fds)?.integer().unsigned_abs() as usize,
                *raw,
            ),
            _ => return Err(Fault::error("incorrect number of condition arguments")),
        };
        let pat = self.pattern_argument(raw, fds)?;
        let pattern = self.compile_pattern(&pat)?;
        let value = self.setting(if name == "prefix" { "PREFIX" } else { "SUFFIX" }, "");
        let matches = if value.is_empty() {
            usize::from(pattern.matches(b""))
        } else {
            value
                .char_indices()
                .filter(|(i, c)| {
                    let bytes = if name == "prefix" {
                        &value.as_bytes()[..i + c.len_utf8()]
                    } else {
                        &value.as_bytes()[*i..]
                    };
                    pattern.matches(bytes)
                })
                .count()
        };
        Ok(nth > 0 && matches >= nth)
    }
    pub(crate) fn completion_builtin(
        &mut self,
        name: &str,
        mut args: &[Vec<u8>],
        fds: &Descriptors,
    ) -> Result<i32> {
        if self.editor.as_ref().is_none_or(|e| e.matches.is_none()) {
            return Err(Fault::error(format!(
                "{name}: can only be called from completion function"
            )));
        }
        let mut prefix = self.setting("PREFIX", "");
        let mut suffix = self.setting("SUFFIX", "");
        if name == "compset" {
            let (flag, pat, occurrence) = match args {
                [flag, pat] => (flag, pat, 1),
                [flag, count, pat] if matches!(flag.as_slice(), b"-P" | b"-S") => {
                    let n = std::str::from_utf8(count)
                        .ok()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| *n != 0)
                        .ok_or_else(|| Fault::error("invalid count"))?;
                    (flag, pat, n)
                }
                _ => return Err(Fault::error("compset: option and argument required")),
            };
            let pattern = self.compile_pattern(pat)?;
            let (value, pname, iname, from_end) = match flag.as_slice() {
                b"-P" | b"-p" => (&mut prefix, "PREFIX", "IPREFIX", false),
                b"-S" | b"-s" => (&mut suffix, "SUFFIX", "ISUFFIX", true),
                _ => return Err(Fault::error("unsupported compset option")),
            };
            let chars: Vec<_> = value
                .char_indices()
                .map(|(i, _)| i)
                .chain([value.len()])
                .collect();
            let cut = if flag[1].is_ascii_lowercase() {
                let n = String::from_utf8_lossy(pat)
                    .parse::<usize>()
                    .map_err(|_| Fault::error("invalid count"))?;
                if n >= chars.len() {
                    return Ok(1);
                }
                chars[if from_end { chars.len() - 1 - n } else { n }]
            } else if from_end {
                let Some(i) = chars
                    .iter()
                    .copied()
                    .filter(|&i| pattern.matches(&value.as_bytes()[i..]))
                    .nth(occurrence - 1)
                else {
                    return Ok(1);
                };
                i
            } else {
                let Some(i) = chars
                    .iter()
                    .copied()
                    .rev()
                    .filter(|&i| pattern.matches(&value.as_bytes()[..i]))
                    .nth(occurrence - 1)
                else {
                    return Ok(1);
                };
                i
            };
            let (a, b) = value.split_at(cut);
            let old = self.setting(iname, "");
            let (rest, ignored) = if from_end {
                (a, format!("{b}{old}"))
            } else {
                (b, format!("{old}{a}"))
            };
            self.assign(pname, Data::Scalar(rest.as_bytes().into()), false, fds)?;
            self.assign(iname, Data::Scalar(ignored.into_bytes()), false, fds)?;
            return Ok(0);
        }
        let mut arrays = false;
        let mut keys = false;
        let mut prequoted = false;
        let mut explanation = None;
        let mut group = Group::default();
        let mut filenames = false;
        let mut file_prefix = None;
        let mut displays = vec![];
        let mut filters = vec![];
        let mut ignored_patterns = vec![];
        let mut explicit_suffix = false;
        let mut matching = true;
        let mut matchers = Matchers::default();
        let mut match_prefix = String::new();
        let mut match_suffix = String::new();
        let mut before = self.setting("IPREFIX", "");
        let mut ignored_suffix = self.setting("ISUFFIX", "");
        let mut after = String::new();
        let mut output = None;
        while let Some((arg, tail)) = args.split_first() {
            if !arg.starts_with(b"-") {
                break;
            }
            args = tail;
            if arg == b"--" || arg == b"-" {
                break;
            }
            let mut flags = arg[1..].iter().copied();
            while let Some(f) = flags.next() {
                match f {
                    b'a' => arrays = true,
                    b'k' => keys = true,
                    b'U' => matching = false,
                    b'Q' => prequoted = true,
                    b'f' => filenames = true,
                    b'n' => group.hidden = true,
                    b'l' => group.lines = true,
                    b'e' | b'q' | b'1' | b'2' => {}
                    b'o' | b'M' | b'P' | b'S' | b'p' | b's' | b'i' | b'I' | b'J' | b'V' | b'X'
                    | b'x' | b'd' | b'D' | b'O' | b'A' | b'F' | b'W' | b'r' | b'R' => {
                        let value: Vec<u8> = if flags.len() > 0 {
                            flags.by_ref().collect()
                        } else if f == b'o' && args.first().is_none_or(|a| a.starts_with(b"-")) {
                            b"match".to_vec()
                        } else {
                            let (v, rest) = args
                                .split_first()
                                .ok_or_else(|| Fault::error("compadd: missing option argument"))?;
                            args = rest;
                            v.clone()
                        };
                        let s = String::from_utf8_lossy(&value);
                        match f {
                            b'M' => {
                                for spec in s.split_ascii_whitespace() {
                                    matchers.add(self, spec).map_err(|e| Fault {
                                        builtin: Some("compadd"),
                                        ..e
                                    })?;
                                }
                            }
                            b'p' => {
                                match_prefix.push_str(&s);
                                before.push_str(&s);
                            }
                            b's' => {
                                match_suffix.insert_str(0, &s);
                            }
                            b'P' | b'i' => before.push_str(&s),
                            b'I' => ignored_suffix.insert_str(0, &s),
                            b'S' => {
                                explicit_suffix = true;
                                after.insert_str(0, &s);
                            }
                            b'J' | b'V' => {
                                group.name = s.into_owned();
                                group.unsorted |= f == b'V';
                            }
                            b'o' => {
                                group.unsorted |= s == "nosort";
                                group.reverse |= s
                                    .split(',')
                                    .any(|v| !v.is_empty() && "reverse".starts_with(v));
                                group.numeric |= s
                                    .split(',')
                                    .any(|v| !v.is_empty() && "numeric".starts_with(v));
                                group.sort_match |= s
                                    .split(',')
                                    .any(|v| !v.is_empty() && "match".starts_with(v));
                            }
                            b'd' => displays = self.get(&s).unwrap_or_default().fields(),
                            b'W' => file_prefix = Some(self.cwd.join(word::native(&value)?)),
                            b'D' => filters.push(s.into_owned()),
                            b'F' => {
                                let patterns = if let Some(list) =
                                    s.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
                                {
                                    list.split_whitespace()
                                        .map(|p| p.as_bytes().to_vec())
                                        .collect()
                                } else {
                                    self.get(&s).unwrap_or_default().fields()
                                };
                                for pattern in patterns {
                                    ignored_patterns.push(self.compile_pattern(&pattern)?);
                                }
                            }
                            b'A' | b'O' => output = Some((f, s.into_owned())),
                            b'x' | b'X' => explanation = Some((s.into_owned(), f == b'x')),
                            _ => {}
                        }
                    }
                    _ => return Err(Fault::error(format!("compadd: bad option: {}", f as char))),
                }
            }
        }
        let mut values = vec![];
        for v in args {
            if keys {
                if let Some(Data::Association(m)) = self.get(&String::from_utf8_lossy(v)) {
                    values.extend(m.keys().cloned());
                }
            } else if arrays {
                if let Some(a) = self.get(&String::from_utf8_lossy(v)) {
                    values.extend(a.fields());
                }
            } else {
                values.push(v.clone());
            }
        }
        let mut indices = vec![];
        for (i, v) in values.iter().enumerate() {
            if matching && ignored_patterns.iter().any(|p| p.matches(v)) {
                continue;
            }
            let word = String::from_utf8_lossy(v);
            let word = if prequoted {
                std::borrow::Cow::Owned(unquote(&word.chars().collect::<Vec<_>>(), false))
            } else {
                word
            };
            let core = if !matching {
                word.into_owned()
            } else if let Some(rendered) = matchers.complete(
                &prefix,
                &suffix,
                &format!("{match_prefix}{word}{match_suffix}"),
            ) {
                let start = match_prefix.chars().count();
                rendered
                    .chars()
                    .skip(start)
                    .take(
                        rendered
                            .chars()
                            .count()
                            .saturating_sub(start + match_suffix.chars().count()),
                    )
                    .collect()
            } else {
                continue;
            };
            indices.push(i);
            let source = String::from_utf8_lossy(v);
            let insertion = if prequoted
                && (!matching || unquote(&source.chars().collect::<Vec<_>>(), false) == core)
            {
                source.as_ref()
            } else {
                &core
            };
            let mut word = format!("{before}{insertion}{match_suffix}{after}");
            let mut kind = "no";
            let mut auto_slash = false;
            if filenames {
                let path = match &file_prefix {
                    Some(dir) => dir.join(&core),
                    None => self.cwd.join(format!("{match_prefix}{core}")),
                };
                kind = file_kind(&path);
                if !explicit_suffix && path.is_dir() && !word.ends_with('/') {
                    word.push('/');
                    auto_slash = true;
                }
            }
            word.push_str(&ignored_suffix);
            let display = displays
                .get(i)
                .map_or(core, |s| String::from_utf8_lossy(s).into_owned());
            let alignment = (before.is_empty()
                && after.is_empty()
                && ignored_suffix.is_empty()
                && matching
                && !prequoted)
                .then(|| matchers.alignment(&prefix, &word))
                .flatten();
            group.entries.push(Candidate {
                alignment,
                quoted: prequoted,
                ignored_suffix: ignored_suffix.clone(),
                add_space: !explicit_suffix && !auto_slash,
                auto_slash,
                word,
                display,
                explicit_display: displays.get(i).is_some(),
                kind,
            });
        }
        let status = i32::from(indices.is_empty());
        if !filters.is_empty() || output.is_some() {
            for p in filters {
                let Some(Data::Array(original)) = self.get(&p) else {
                    continue;
                };
                let kept = indices
                    .iter()
                    .filter_map(|&i| original.get(i).cloned())
                    .collect();
                self.assign(&p, Data::Array(kept), false, fds)?;
            }
            if let Some((flag, p)) = output {
                let kept = if flag == b'O' {
                    indices.iter().map(|&i| values[i].clone()).collect()
                } else {
                    group
                        .entries
                        .into_iter()
                        .map(|m| m.word.into_bytes())
                        .collect()
                };
                self.assign(&p, Data::Array(kept), false, fds)?;
            }
        } else {
            group.explanation =
                explanation.and_then(|(s, always)| (always || status == 0).then_some(s));
            let columns = self.setting("COLUMNS", "80").parse().unwrap_or(80);
            let editor = self.editor.as_deref_mut().unwrap();
            let m = editor.matches.as_mut().unwrap();
            m.add(group);
            let n = m.words().count();
            let lines = m.list_lines(columns);
            if n > 0 {
                let start = Context::new(&editor.line).range.start;
                let (_, positions, _) =
                    merged_match(m.groups.iter().flat_map(|g| g.entries.iter()));
                let pos = positions
                    .iter()
                    .map(|i| (start + i).to_string())
                    .collect::<Vec<_>>()
                    .join(":");
                self.assign(
                    "compstate[insert_positions]",
                    Data::Scalar(pos.into_bytes()),
                    false,
                    fds,
                )?;
            }
            self.assign(
                "compstate[list_lines]",
                Data::Scalar(lines.to_string().into_bytes()),
                false,
                fds,
            )?;
            self.assign(
                "compstate[nmatches]",
                Data::Scalar(n.to_string().into_bytes()),
                false,
                fds,
            )?;
        }
        Ok(status)
    }
}
