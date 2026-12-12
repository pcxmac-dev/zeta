// Expression types and the default precedence follow zsh Src/math.c.
// Paul Falstad's zsh notice applies. See LICENSE.md.
use super::*;

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum Number {
    Int(i64),
    Float(f64),
}
use Number::{Float, Int};
impl Number {
    pub fn integer(self) -> i64 {
        match self {
            Int(i) => i,
            Float(f) => f as i64,
        }
    }
    pub fn float(self) -> f64 {
        match self {
            Int(i) => i as f64,
            Float(f) => f,
        }
    }
    pub fn truth(self) -> bool {
        match self {
            Int(i) => i != 0,
            Float(f) => f != 0.0,
        }
    }
    pub fn text(self) -> String {
        match self {
            Int(i) => i.to_string(),
            Float(f) if f == f64::INFINITY => "Inf".into(),
            Float(f) if f == f64::NEG_INFINITY => "-Inf".into(),
            Float(f) if f.is_finite() && f.fract() == 0.0 => format!("{f}."),
            Float(f) => f.to_string(),
        }
    }
    pub fn binary(self, op: &str, rhs: Self) -> Result<Self> {
        let (a, b) = (self.integer(), rhs.integer());
        let (x, y) = (self.float(), rhs.float());
        let ints = matches!((self, rhs), (Int(_), Int(_)));
        let order = if ints {
            a.partial_cmp(&b)
        } else {
            x.partial_cmp(&y)
        };
        use std::cmp::Ordering::*;
        Ok(match op {
            "+" if ints => Int(a.wrapping_add(b)),
            "-" if ints => Int(a.wrapping_sub(b)),
            "*" if ints => Int(a.wrapping_mul(b)),
            "/" | "%" if ints && !rhs.truth() => return Err(Fault::error("division by zero")),
            "/" if ints => Int(a.wrapping_div(b)),
            "%" if ints => Int(a.wrapping_rem(b)),
            "**" if ints && b >= 0 => {
                let (mut n, mut base, mut power) = (1i64, a, b);
                while power > 0 {
                    if power & 1 != 0 {
                        n = n.wrapping_mul(base);
                    }
                    base = base.wrapping_mul(base);
                    power >>= 1;
                }
                Int(n)
            }
            "+" => Float(x + y),
            "-" => Float(x - y),
            "*" => Float(x * y),
            "/" => Float(x / y),
            "%" => Float(x % y),
            "**" => Float(x.powf(y)),
            "<<" => Int(a.wrapping_shl(b as u32)),
            ">>" => Int(a.wrapping_shr(b as u32)),
            "&" => Int(a & b),
            "|" => Int(a | b),
            "^" => Int(a ^ b),
            "==" => Int((order == Some(Equal)) as i64),
            "!=" => Int((order != Some(Equal)) as i64),
            "<" => Int((order == Some(Less)) as i64),
            ">" => Int((order == Some(Greater)) as i64),
            "<=" => Int(matches!(order, Some(Equal | Less)) as i64),
            ">=" => Int(matches!(order, Some(Equal | Greater)) as i64),
            "&&" => Int((self.truth() && rhs.truth()) as i64),
            "||" => Int((self.truth() || rhs.truth()) as i64),
            "^^" => Int((self.truth() ^ rhs.truth()) as i64),
            "," | "=" => rhs,
            _ => return Err(bad("unknown operator")),
        })
    }
}
fn bad(detail: &str) -> Fault {
    Fault::error(format!("bad math expression: {detail}"))
}
fn constant(text: &str, rest: &str, octal: bool) -> Result<Number> {
    let text = text.replace('_', "");
    let (base, digits) = if let Some((radix, digits)) = text.split_once('#') {
        (
            radix.parse::<u32>().map_err(|_| bad("invalid base"))?,
            digits,
        )
    } else if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        (16, digits)
    } else if let Some(digits) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
        (2, digits)
    } else if text.contains(['.', 'e', 'E']) {
        return text
            .parse()
            .map(Float)
            .map_err(|_| bad("invalid floating point constant"));
    } else if octal && text.starts_with('0') {
        (8, text.as_str())
    } else {
        (10, text.as_str())
    };
    if !(2..=36).contains(&base) {
        return Err(Fault::error(format!(
            "invalid base (must be 2 to 36 inclusive): {base}"
        )));
    }
    if let Some((i, _)) = digits.char_indices().find(|(_, c)| !c.is_digit(base)) {
        return Err(bad(&format!(
            "operator expected at `{}{rest}'",
            &digits[i..]
        )));
    }
    u64::from_str_radix(digits, base)
        .map(|n| Int(n as i64))
        .map_err(|_| bad("invalid integer constant"))
}
fn operator(s: &str) -> Option<&'static str> {
    [
        "**=", "<<=", ">>=", "&&=", "||=", "^^=", "++", "--", "**", "<<", ">>", "==", "!=", "<=",
        ">=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "+", "-", "*", "/",
        "%", "&", "|", "^", "<", ">", "!", "~", "=", ",", "?",
    ]
    .into_iter()
    .find(|op| s.starts_with(op))
}
fn precedence(op: &str, c: bool) -> u8 {
    match op {
        "," => 1,
        "?" => 3,
        "||" => 4,
        "^^" => {
            if c {
                5
            } else {
                4
            }
        }
        "&&" => 6,
        "==" | "!=" => 7,
        "<" | ">" | "<=" | ">=" => 8,
        "+" | "-" => {
            if c {
                13
            } else {
                9
            }
        }
        "*" | "/" | "%" => {
            if c {
                14
            } else {
                10
            }
        }
        "**" => {
            if c {
                15
            } else {
                11
            }
        }
        "|" => {
            if c {
                9
            } else {
                12
            }
        }
        "^" => {
            if c {
                10
            } else {
                13
            }
        }
        "&" => {
            if c {
                11
            } else {
                14
            }
        }
        "<<" | ">>" => {
            if c {
                12
            } else {
                15
            }
        }
        "++" | "--" => 17,
        _ if op.ends_with('=') => 2,
        _ => 0,
    }
}
enum Operand<'a> {
    Variable(std::borrow::Cow<'a, str>),
    Number(Number),
}
#[derive(Clone, Copy)]
struct OutputFormat {
    base: Option<u32>,
    prefix: bool,
    group: usize,
}
impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            base: None,
            prefix: true,
            group: 0,
        }
    }
}
impl OutputFormat {
    fn update(&mut self, spec: &str) -> Result<()> {
        let digits = spec.strip_prefix('#').unwrap_or(spec);
        let (base, spacing) = digits
            .split_once('_')
            .map_or((digits, None), |(a, b)| (a, Some(b)));
        let invalid = || bad("bad output format specification");
        if !base.is_empty() {
            let radix = base.parse().map_err(|_| invalid())?;
            self.base = Some(radix);
            self.prefix = !spec.starts_with('#');
            if !(2..=36).contains(&radix) {
                return Err(Fault::error(format!(
                    "invalid base (must be 2 to 36 inclusive): {}",
                    radix
                )));
            }
        } else if spacing.is_none() {
            return Err(invalid());
        }
        if let Some(spacing) = spacing {
            self.group = if spacing.is_empty() {
                3
            } else {
                spacing.parse().map_err(|_| invalid())?
            };
        }
        Ok(())
    }

    fn text(&self, shell: &Shell<'_>, n: Number) -> String {
        let base = self.base.unwrap_or(10);
        let n = if self.base.is_some() {
            Int(n.integer())
        } else {
            n
        };
        let (text, start, point, end) = match n {
            Int(i) => {
                let text = shell.integer_text(i, base, self.prefix);
                if self.group == 0 {
                    return text;
                }
                let plain = shell.integer_text(i, base, false);
                let end = text.len();
                let start = end - plain.trim_start_matches('-').len();
                (text, start, end, end)
            }
            Float(_) => {
                let text = n.text();
                if self.group == 0 || !n.float().is_finite() {
                    return text;
                }
                let start = usize::from(text.starts_with('-'));
                let end = text.find(['e', 'E']).unwrap_or(text.len());
                let point = text.find('.').unwrap_or(end);
                (text, start, point, end)
            }
        };
        let mut output = String::new();
        for (i, c) in text.char_indices() {
            if (start < i && i < point && (point - i).is_multiple_of(self.group))
                || (point + 1 < i && i < end && (i - point - 1).is_multiple_of(self.group))
            {
                output.push('_');
            }
            output.push(c);
        }
        output
    }
}
struct Parser<'a, 'b, 's> {
    rest: &'a str,
    shell: &'b mut Shell<'s>,
    c: bool,
    format: OutputFormat,
}
impl<'a> Parser<'a, '_, '_> {
    fn value(&mut self, v: &Operand<'a>, active: bool) -> Result<Number> {
        if !active {
            return Ok(Int(0));
        }
        match v {
            Operand::Number(n) => Ok(*n),
            Operand::Variable(name) => {
                let (name, index) = name
                    .split_once('[')
                    .map_or((name.as_ref(), None), |(n, i)| (n, i.strip_suffix(']')));
                if index.is_none()
                    && let Some(n) = self.shell.current(name).numeric_value
                {
                    return Ok(n);
                }
                let parameter = self.shell.get(name);
                if parameter.is_none() && self.shell.options.contains_id(opt!("nounset")) {
                    return Err(Fault::error(format!("{name}: parameter not set")));
                }
                let mut value = parameter.unwrap_or_default();
                if let Some(sub) = index {
                    value = self
                        .shell
                        .subscript(value, sub, &Descriptors::new())?
                        .unwrap_or_default();
                }
                let bytes = value.scalar();
                self.shell.math(&String::from_utf8_lossy(&bytes))
            }
        }
    }
    fn set(&mut self, v: &Operand<'a>, n: Number, active: bool) -> Result<Number> {
        let Operand::Variable(name) = v else {
            return Err(bad("lvalue required"));
        };
        if active {
            if !name.contains('[')
                && match self.shell.get(name) {
                    None => !self.shell.options.contains_id(opt!("posixidentifiers")),
                    Some(Data::Array(_)) => {
                        !self.shell.options.contains_id(opt!("ksharrays"))
                            && self.shell.current(name).tied_to.is_none()
                    }
                    _ => false,
                }
            {
                let mut p = self.shell.current(name);
                p.data = Data::default();
                p.number = match n {
                    Int(_) => params::Numeric::Integer(self.format.base.unwrap_or(10)),
                    Float(_) => params::Numeric::Scientific(10),
                };
                self.shell.store_param(name, p, &Descriptors::new())?;
            }
            let text = match n {
                Int(i) if matches!(self.shell.current(name).number, params::Numeric::None) => {
                    self.format.text(self.shell, Int(i))
                }
                _ => n.text(),
            };
            self.shell.assign(
                name,
                Data::Scalar(text.into_bytes()),
                false,
                &Descriptors::new(),
            )?;
            if matches!(self.shell.current(name).number, params::Numeric::Integer(_)) {
                return Ok(Int(n.integer()));
            }
        }
        Ok(n)
    }
    fn expr(&mut self, min: u8, active: bool, depth: usize) -> Result<Operand<'a>> {
        if depth > 100 {
            return Err(bad("expression nested too deeply"));
        }
        self.rest = self.rest.trim_start();
        while let Some(tail) = self.rest.strip_prefix("[#") {
            let (spec, rest) = tail
                .split_once(']')
                .ok_or_else(|| bad("bad output format specification"))?;
            self.format.update(spec)?;
            self.rest = rest.trim_start();
        }
        let mut lhs = if let Some(tail) = self.rest.strip_prefix("##") {
            let (code, used) = if let Some(key) = tail.strip_prefix('\\') {
                let (code, used) = zeta_lex::heredoc::escaped_character(key, self.shell.encoding)
                    .ok_or_else(|| bad("bad character after ##"))?;
                (code, used + 1)
            } else {
                let c = tail
                    .chars()
                    .next()
                    .ok_or_else(|| bad("character missing after ##"))?;
                (u32::from(c), c.len_utf8())
            };
            self.rest = &tail[used..];
            Operand::Number(Int(i64::from(code)))
        } else if let Some(tail) = self.rest.strip_prefix('#') {
            let n = tail
                .find(|c: char| !(c == '_' || c.is_alphanumeric()))
                .unwrap_or(tail.len());
            if n == 0 {
                return Err(bad("parameter name expected"));
            }
            self.rest = &tail[n..];
            let bytes = if active {
                self.shell.get(&tail[..n]).unwrap_or_default().scalar()
            } else {
                vec![]
            };
            let code = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| s.chars().next())
                .map(|c| c as u32)
                .unwrap_or_else(|| u32::from(bytes.first().copied().unwrap_or(0)));
            Operand::Number(Int(i64::from(code)))
        } else if let Some(tail) = self.rest.strip_prefix('(') {
            self.rest = tail;
            let n = self.expr(1, active, depth + 1)?;
            self.rest = self
                .rest
                .trim_start()
                .strip_prefix(')')
                .ok_or_else(|| bad("')' expected"))?;
            n
        } else if let Some(op @ ("++" | "--" | "!" | "~" | "+" | "-")) = operator(self.rest) {
            self.rest = &self.rest[op.len()..];
            let v = self.expr(16, active, depth + 1)?;
            let n = self.value(&v, active)?;
            Operand::Number(match op {
                "+" => n,
                "-" => match n {
                    Float(f) => Float(-f),
                    Int(i) => Int(i.wrapping_neg()),
                },
                "!" => Int(!n.truth() as i64),
                "~" => Int(!n.integer()),
                _ => self.set(
                    &v,
                    n.binary(if op == "++" { "+" } else { "-" }, Int(1))?,
                    active,
                )?,
            })
        } else {
            self.rest = self.rest.strip_prefix('$').unwrap_or(self.rest);
            let text = self.rest;
            let variable = text.starts_with(|c: char| c == '_' || c.is_alphabetic());
            let mut end = 0;
            for (i, c) in text.char_indices() {
                if !(c.is_alphanumeric()
                    || c == '_'
                    || !variable
                        && (matches!(c, '.' | '#')
                            || matches!(c, '+' | '-') && text[..i].ends_with(['e', 'E'])))
                {
                    break;
                }
                end = i + c.len_utf8();
            }
            if end == 0 {
                return Err(if text.is_empty() {
                    bad("operand expected at end of string")
                } else {
                    bad(&format!("operand expected at `{text}'"))
                });
            }
            let infinity = text[..end].eq_ignore_ascii_case("inf");
            if infinity && text[end..].starts_with('[') {
                return Err(Fault::error("bad base syntax"));
            }
            if variable && text[end..].starts_with('[') {
                end += crate::expansion::balanced(&text[end..], '[', ']')?;
            }
            self.rest = &text[end..];
            if infinity {
                Operand::Number(Float(f64::INFINITY))
            } else if text[..end].eq_ignore_ascii_case("nan") {
                Operand::Number(Float(f64::NAN))
            } else if variable
                && self.rest.starts_with('(')
                && self
                    .shell
                    .math_functions
                    .get(&text[..end])
                    .is_some_and(|f| f.string)
            {
                let len = crate::expansion::balanced(self.rest, '(', ')')?;
                let arg = crate::word::bytes(&self.rest[1..len - 1], self.shell.encoding);
                self.rest = &self.rest[len..];
                Operand::Number(if active {
                    self.shell
                        .call_math(&text[..end], &[arg], &text[..end + len])?
                } else {
                    Int(0)
                })
            } else if variable && self.rest.starts_with('(') {
                self.rest = &self.rest[1..];
                let mut args = vec![];
                if !self.rest.trim_start().starts_with(')') {
                    loop {
                        let arg = self.expr(2, active, depth + 1)?;
                        args.push(self.value(&arg, active)?);
                        let Some(tail) = self.rest.trim_start().strip_prefix(',') else {
                            break;
                        };
                        self.rest = tail;
                    }
                }
                self.rest = self
                    .rest
                    .trim_start()
                    .strip_prefix(')')
                    .ok_or_else(|| bad("')' expected"))?;
                Operand::Number(if active {
                    if self.shell.math_functions.contains_key(&text[..end]) {
                        let values = args
                            .into_iter()
                            .map(|n| n.text().into_bytes())
                            .collect::<Vec<_>>();
                        self.shell.call_math(
                            &text[..end],
                            &values,
                            &text[..text.len() - self.rest.len()],
                        )?
                    } else {
                        self.shell.math_function(&text[..end], &args)?
                    }
                } else {
                    Int(0)
                })
            } else if variable {
                let name = &text[..end];
                if active
                    && let Some((base, index)) = name.split_once('[')
                    && !index
                        .strip_prefix('(')
                        .and_then(|s| s.split_once(')'))
                        .is_some_and(|(flag, _)| params::subscript_flag(flag))
                    && !matches!(self.shell.get(base), Some(Data::Association(_)))
                {
                    let index = self.shell.math(&index[..index.len() - 1])?.integer();
                    Operand::Variable(format!("{base}[{index}]").into())
                } else {
                    Operand::Variable(name.into())
                }
            } else {
                Operand::Number(constant(
                    &text[..end],
                    self.rest,
                    self.shell.options.contains_id(opt!("octalzeroes")),
                )?)
            }
        };
        loop {
            self.rest = self.rest.trim_start();
            let Some(op) = operator(self.rest) else {
                break;
            };
            let p = precedence(op, self.c);
            if p < min {
                break;
            }
            self.rest = &self.rest[op.len()..];
            let left = if op == "=" {
                Int(0)
            } else {
                self.value(&lhs, active)?
            };
            if matches!(op, "++" | "--") {
                self.set(
                    &lhs,
                    left.binary(if op == "++" { "+" } else { "-" }, Int(1))?,
                    active,
                )?;
                lhs = Operand::Number(left);
                continue;
            }
            if op == "?" {
                let yes = self.expr(1, active && left.truth(), depth + 1)?;
                self.rest = self
                    .rest
                    .trim_start()
                    .strip_prefix(':')
                    .ok_or_else(|| bad("':' expected"))?;
                let no = self.expr(p, active && !left.truth(), depth + 1)?;
                lhs = Operand::Number(self.value(if left.truth() { &yes } else { &no }, active)?);
                continue;
            }
            let evaluate = active
                && !(op.starts_with("&&") && !left.truth() || op.starts_with("||") && left.truth());
            let right = self.expr(if p == 2 { p } else { p + 1 }, evaluate, depth + 1)?;
            let rhs = self.value(&right, evaluate)?;
            let (left, rhs) = if self.shell.options.contains_id(opt!("forcefloat"))
                && matches!(op, "+" | "-" | "*" | "/" | "%" | "**")
            {
                (Float(left.float()), Float(rhs.float()))
            } else {
                (left, rhs)
            };
            let result = if !active {
                Int(0)
            } else if p == 2 {
                let n = if op == "=" {
                    rhs
                } else {
                    left.binary(&op[..op.len() - 1], rhs)?
                };
                self.set(&lhs, n, true)?
            } else {
                left.binary(op, rhs)?
            };
            lhs = Operand::Number(result);
        }
        Ok(lhs)
    }
}
impl Shell<'_> {
    pub fn math_word(&mut self, expr: &str, fds: &Descriptors) -> Result<Number> {
        self.math_word_output(expr, fds).map(|(value, _)| value)
    }

    pub(super) fn math_text(&mut self, expr: &str, fds: &Descriptors) -> Result<String> {
        let (value, format) = self.math_word_output(expr, fds)?;
        Ok(format.text(self, value))
    }

    fn math_word_output(
        &mut self,
        expr: &str,
        fds: &Descriptors,
    ) -> Result<(Number, OutputFormat)> {
        if !expr.contains(['$', '\x60', '"', '\'', '\\']) {
            return self.math_output(expr);
        }
        // Leading space keeps unary '~' in arithmetic context during substitution.
        let bytes = self
            .fields(&format!(" {expr}"), fds, crate::expansion::Mode::Arithmetic)?
            .into_iter()
            .map(|field| field.bytes)
            .collect::<Vec<_>>()
            .join(&b' ');
        self.math_output(&String::from_utf8_lossy(&bytes))
    }
    fn call_math(&mut self, name: &str, args: &[Vec<u8>], call: &str) -> Result<Number> {
        let func = &self.math_functions[name];
        if args.len() < func.min || func.max.is_some_and(|max| args.len() > max) {
            return Err(Fault::error(format!("wrong number of arguments: {call}")));
        }
        let handler = func.handler.clone();
        let fds = self.math_fds.clone();
        self.math_calls += 1;
        let result = self.call_function_as(&handler, name.as_bytes(), args, &fds);
        self.math_calls -= 1;
        result?;
        Ok(self.last_math)
    }
    pub fn math(&mut self, text: &str) -> Result<Number> {
        self.math_output(text).map(|(value, _)| value)
    }

    fn math_output(&mut self, text: &str) -> Result<(Number, OutputFormat)> {
        if text.trim().is_empty() {
            return Ok((Int(0), OutputFormat::default()));
        }
        // Each active user function suspends one parser. Its recursion is
        // bounded by FUNCNEST independently of recursive parameter values.
        if self.math_depth - self.math_calls >= 48 {
            return Err(bad("recursive parameter value"));
        }
        self.math_depth += 1;
        let result = (|| {
            let c = self.options.contains_id(opt!("cprecedences"));
            let mut p = Parser {
                rest: text,
                shell: self,
                c,
                format: OutputFormat::default(),
            };
            let v = p.expr(1, true, 0)?;
            if !p.rest.trim().is_empty() {
                return Err(bad(if p.rest.starts_with(':') {
                    "':' without '?'"
                } else if p.rest.starts_with(')') {
                    "unexpected ')'"
                } else {
                    "unexpected token"
                }));
            }
            Ok((p.value(&v, true)?, p.format))
        })();
        self.math_depth -= 1;
        if let Ok((number, _)) = result {
            self.last_math = number;
        }
        result
    }
}
