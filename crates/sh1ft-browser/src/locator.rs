//! Playwright's JavaScript locators, the subset an agent writes, turned into the selector the
//! injected script reads: a port of the matching part of `locatorParser.ts`, `locatorUtils.ts`
//! and the escaping of `stringUtils.ts` (`repos/playwright/packages/isomorphic/`), so
//! `getByRole('button', { name: 'Save' })` gives `internal:role=button[name="Save"i]` as
//! Playwright's own parser does.

use std::collections::HashMap;

/// What the refusal of anything else lists.
const ACCEPTED: &str = "a locator is getByRole('<role>', { name, exact, checked, disabled, \
     expanded, includeHidden, level, pressed, selected }), getByText, getByLabel, \
     getByPlaceholder, getByAltText or getByTitle('<text>' or /regex/flags, { exact }), or \
     getByTestId('<id>'), followed by any of .first(), .last(), .nth(n) and .locator('<css>'); \
     a target can also be a reference from snapshot (e5) or a CSS selector";

/// The attribute `getByTestId` reads, Playwright's default.
const TEST_ID: &str = "data-testid";

/// The options `getByRole` takes; `description` is left out on purpose.
const ROLE_OPTIONS: [&str; 9] = [
    "checked",
    "disabled",
    "selected",
    "expanded",
    "includeHidden",
    "level",
    "name",
    "pressed",
    "exact",
];

/// The selector `input` names: a locator turned into Playwright's selector, anything else
/// (a CSS selector, or one of Playwright's own selectors) as it is. A locator outside the
/// accepted forms is refused with the list of them.
pub fn to_selector(input: &str) -> Result<String, String> {
    let input = input.trim();
    if !is_locator(input) {
        return Ok(input.to_owned());
    }
    parse(input).map_err(|reason| format!("{reason}: {ACCEPTED}"))
}

/// A locator starts with `getBy`, or with a method call (`frameLocator(`): no CSS selector
/// starts with a name followed by a parenthesis.
fn is_locator(input: &str) -> bool {
    if input.starts_with("getBy") {
        return true;
    }
    let name = input
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$')
        .count();
    name > 0 && input[name..].trim_start().starts_with('(')
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String),
    Str(String),
    Regex(Regex),
    Number(f64),
    Punctuation(char),
    End,
}

/// A regular expression literal, its source as `new RegExp` keeps it.
#[derive(Debug, Clone, PartialEq)]
struct Regex {
    source: String,
    flags: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Regex(Regex),
    Number(f64),
    Bool(bool),
}

/// One call of the chain: its positional arguments and its options.
struct Call {
    method: String,
    args: Vec<Value>,
    options: HashMap<String, Value>,
    has_options: bool,
}

fn parse(source: &str) -> Result<String, String> {
    let mut parser = Parser {
        tokens: tokenize(source)?,
        pos: 0,
    };
    let mut parts: Vec<String> = Vec::new();
    loop {
        let name = parser.expect_identifier()?;
        let call = parser.parse_arguments(name)?;
        let first = parts.is_empty();
        let part = match (call.method.as_str(), first) {
            ("getByRole", true) => role_selector(&call)?,
            ("getByText", true) => format!("internal:text={}", text_selector(&call)?),
            ("getByLabel", true) => format!("internal:label={}", text_selector(&call)?),
            ("getByAltText", true) => attribute_selector("alt", &call)?,
            ("getByTitle", true) => attribute_selector("title", &call)?,
            ("getByPlaceholder", true) => attribute_selector("placeholder", &call)?,
            ("getByTestId", true) => {
                check(&call, 1, &[])?;
                let id = text_argument(&call)?;
                format!(
                    "internal:testid=[{TEST_ID}={}]",
                    escape_attribute(&id, true)
                )
            }
            ("first", false) => {
                check(&call, 0, &[])?;
                "nth=0".to_owned()
            }
            ("last", false) => {
                check(&call, 0, &[])?;
                "nth=-1".to_owned()
            }
            ("nth", false) => {
                check(&call, 1, &[])?;
                match call.args.first() {
                    Some(Value::Number(n)) => format!("nth={}", js_number(*n)),
                    _ => return Err(unexpected_argument(&call)),
                }
            }
            ("locator", false) => {
                check(&call, 1, &[])?;
                match call.args.first() {
                    Some(Value::Str(css)) if !css.trim().is_empty() => css.trim().to_owned(),
                    _ => return Err(unexpected_argument(&call)),
                }
            }
            (method, _) => return Err(format!("{method}() is not a locator sh1ft reads here")),
        };
        parts.push(part);
        if !parser.eat('.') {
            break;
        }
    }
    if parser.peek() != &Token::End {
        return Err(parser.unexpected());
    }
    Ok(parts.join(" >> "))
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        let last = self.tokens.len().saturating_sub(1);
        &self.tokens[self.pos.min(last)]
    }

    fn next(&mut self) -> Token {
        let token = self.peek().clone();
        if token != Token::End {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, punctuation: char) -> bool {
        if self.peek() != &Token::Punctuation(punctuation) {
            return false;
        }
        self.next();
        true
    }

    fn expect(&mut self, punctuation: char) -> Result<(), String> {
        if self.eat(punctuation) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    fn expect_identifier(&mut self) -> Result<String, String> {
        match self.peek().clone() {
            Token::Identifier(name) => {
                self.next();
                Ok(name)
            }
            _ => Err(self.unexpected()),
        }
    }

    fn unexpected(&self) -> String {
        match self.peek() {
            Token::End => "unexpected end of input".to_owned(),
            Token::Identifier(name) => format!("unexpected token \"{name}\""),
            Token::Str(text) => format!("unexpected token \"{text}\""),
            Token::Regex(regex) => format!("unexpected token \"{}\"", regex_string(regex)),
            Token::Number(n) => format!("unexpected token \"{}\"", js_number(*n)),
            Token::Punctuation(c) => format!("unexpected token \"{c}\""),
        }
    }

    /// `(arg, arg, { option: value })`, trailing commas allowed; nothing at all without `(`.
    fn parse_arguments(&mut self, method: String) -> Result<Call, String> {
        let mut call = Call {
            method,
            args: Vec::new(),
            options: HashMap::new(),
            has_options: false,
        };
        if self.eat('(') && !self.eat(')') {
            loop {
                self.parse_argument(&mut call)?;
                if !self.eat(',') || self.peek() == &Token::Punctuation(')') {
                    break;
                }
            }
            self.expect(')')?;
        }
        Ok(call)
    }

    fn parse_argument(&mut self, call: &mut Call) -> Result<(), String> {
        if !self.eat('{') {
            if call.has_options {
                return Err(format!(
                    "unexpected argument after options for {}",
                    call.method
                ));
            }
            let value = self.parse_value()?;
            call.args.push(value);
            return Ok(());
        }
        if call.has_options {
            return Err(format!("unexpected options for {}", call.method));
        }
        call.has_options = true;
        while !self.eat('}') {
            let name = self.expect_identifier()?;
            self.expect(':')?;
            let value = self.parse_value()?;
            call.options.insert(name, value);
            if !self.eat(',') {
                self.expect('}')?;
                break;
            }
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        let value = match self.peek().clone() {
            Token::Str(text) => Value::Str(text),
            Token::Number(n) => Value::Number(n),
            Token::Regex(regex) => Value::Regex(regex),
            Token::Identifier(name) if name == "true" => Value::Bool(true),
            Token::Identifier(name) if name == "false" => Value::Bool(false),
            _ => return Err(self.unexpected()),
        };
        self.next();
        Ok(value)
    }
}

fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut pos = 0;
    while let Some(&c) = chars.get(pos) {
        if c.is_whitespace() {
            pos += 1;
        } else if "'\"`".contains(c) {
            let (text, end) = read_string(&chars, pos, source)?;
            tokens.push(Token::Str(text));
            pos = end;
        } else if c == '/' {
            let (source_text, end) = read_regex(&chars, pos, source)?;
            let flags: String = chars[end..]
                .iter()
                .take_while(|c| c.is_ascii_lowercase())
                .collect();
            pos = end + flags.chars().count();
            tokens.push(Token::Regex(regex(source_text, &flags)?));
        } else if "(){}.,:=|".contains(c) {
            tokens.push(Token::Punctuation(c));
            pos += 1;
        } else if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let name: String = chars[pos..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == '_' || **c == '$')
                .collect();
            pos += name.chars().count();
            tokens.push(Token::Identifier(name));
        } else if let Some((n, end)) = read_number(&chars, pos) {
            tokens.push(Token::Number(n));
            pos = end;
        } else {
            return Err(format!("unexpected character \"{c}\" in {source}"));
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

/// A quoted string from `start` (its quote) with JavaScript's escapes, and where it ends.
fn read_string(chars: &[char], start: usize, source: &str) -> Result<(String, usize), String> {
    let quote = chars[start];
    let mut text = String::new();
    let mut pos = start + 1;
    while let Some(&c) = chars.get(pos) {
        if c == quote {
            return Ok((text, pos + 1));
        }
        if quote == '`' && c == '$' && chars.get(pos + 1) == Some(&'{') {
            return Err(format!(
                "template literal placeholders are not supported in {source}"
            ));
        }
        if c != '\\' {
            text.push(c);
            pos += 1;
            continue;
        }
        let next = chars.get(pos + 1).copied().unwrap_or_default();
        pos += 2;
        let (escaped, used) = escape(next, &chars[pos.min(chars.len())..])
            .ok_or_else(|| format!("invalid escape sequence in {source}"))?;
        text.push(escaped);
        pos += used;
    }
    Err(format!("unterminated string in {source}"))
}

/// The character an escape `\<next>` stands for, and how many characters after `next` it
/// takes (`\x41`, `\u0041`, `\u{41}`).
fn escape(next: char, rest: &[char]) -> Option<(char, usize)> {
    let hex = |count: usize| -> Option<(char, usize)> {
        let digits: String = rest.iter().take(count).collect();
        if digits.chars().count() != count || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        Some((code_point(&digits)?, count))
    };
    match next {
        'x' => hex(2),
        'u' if rest.first() == Some(&'{') => {
            let digits: String = rest[1..]
                .iter()
                .take(6)
                .take_while(|c| c.is_ascii_hexdigit())
                .collect();
            let count = digits.chars().count();
            (count > 0 && rest.get(count + 1) == Some(&'}'))
                .then(|| code_point(&digits))
                .flatten()
                .map(|c| (c, count + 2))
        }
        'u' => hex(4),
        'n' => Some(('\n', 0)),
        'r' => Some(('\r', 0)),
        't' => Some(('\t', 0)),
        'b' => Some(('\u{8}', 0)),
        'f' => Some(('\u{c}', 0)),
        other => Some((other, 0)),
    }
}

fn code_point(hex: &str) -> Option<char> {
    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
}

/// A regular expression literal's source from `start` (its slash), raw as Playwright reads it:
/// a backslash escapes the closing slash only and stays otherwise; a slash inside a character
/// class does not close it.
fn read_regex(chars: &[char], start: usize, source: &str) -> Result<(String, usize), String> {
    let mut text = String::new();
    let mut in_class = false;
    let mut pos = start + 1;
    while let Some(&c) = chars.get(pos) {
        if c == '/' && !in_class {
            return Ok((text, pos + 1));
        }
        if c == '\\' {
            let next = chars.get(pos + 1).copied();
            if next != Some('/') {
                text.push('\\');
            }
            text.extend(next);
            pos += 2;
            continue;
        }
        match c {
            '[' => in_class = true,
            ']' => in_class = false,
            _ => {}
        }
        text.push(c);
        pos += 1;
    }
    Err(format!("unterminated regular expression in {source}"))
}

/// `new RegExp(source, flags)`: the flags checked and in the order `RegExp.prototype.flags`
/// gives them, the source as `RegExp.prototype.source` writes it.
fn regex(source: String, flags: &str) -> Result<Regex, String> {
    const ORDER: &str = "dgimsuvy";
    let valid = flags.chars().all(|f| ORDER.contains(f))
        && flags.chars().all(|f| flags.matches(f).count() == 1)
        && !(flags.contains('u') && flags.contains('v'));
    if !valid {
        return Err(format!("invalid regular expression flags \"{flags}\""));
    }
    let flags = ORDER.chars().filter(|f| flags.contains(*f)).collect();
    Ok(Regex {
        source: regex_source(&source),
        flags,
    })
}

/// `RegExp.prototype.source`: `(?:)` for an empty one, a slash outside a character class and a
/// line terminator escaped.
fn regex_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".to_owned();
    }
    let mut out = String::new();
    let mut in_class = false;
    let mut escaped = false;
    for c in source.chars() {
        if escaped {
            out.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '/' if !in_class => out.push('\\'),
            '\n' => {
                out.push_str("\\n");
                continue;
            }
            '\r' => {
                out.push_str("\\r");
                continue;
            }
            '\u{2028}' => {
                out.push_str("\\u2028");
                continue;
            }
            '\u{2029}' => {
                out.push_str("\\u2029");
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// `String(re)`.
fn regex_string(regex: &Regex) -> String {
    format!("/{}/{}", regex.source, regex.flags)
}

/// JavaScript's `-?\d+(\.\d+)?` at `start`.
fn read_number(chars: &[char], start: usize) -> Option<(f64, usize)> {
    let mut pos = start;
    if chars.get(pos) == Some(&'-') {
        pos += 1;
    }
    let digits = |from: usize| {
        chars[from..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    let whole = digits(pos);
    if whole == 0 {
        return None;
    }
    pos += whole;
    if chars.get(pos) == Some(&'.') {
        let fraction = digits(pos + 1);
        if fraction > 0 {
            pos += 1 + fraction;
        }
    }
    let text: String = chars[start..pos].iter().collect();
    text.parse().ok().map(|n| (n, pos))
}

/// `String(n)` for the numbers a locator holds.
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// At most `max_args` positional arguments, and only `allowed` options.
fn check(call: &Call, max_args: usize, allowed: &[&str]) -> Result<(), String> {
    if call.args.len() > max_args {
        return Err(format!("too many arguments for {}", call.method));
    }
    match call
        .options
        .keys()
        .find(|name| !allowed.contains(&name.as_str()))
    {
        Some(name) => Err(format!("unsupported option {name} for {}", call.method)),
        None => Ok(()),
    }
}

fn unexpected_argument(call: &Call) -> String {
    format!("unexpected argument #0 for {}", call.method)
}

/// The text a text method looks for: a string or a regular expression.
#[derive(Debug, Clone, PartialEq)]
enum Text {
    Str(String),
    Regex(Regex),
}

fn text_argument(call: &Call) -> Result<Text, String> {
    match call.args.first() {
        Some(Value::Str(text)) => Ok(Text::Str(text.clone())),
        Some(Value::Regex(regex)) => Ok(Text::Regex(regex.clone())),
        _ => Err(unexpected_argument(call)),
    }
}

fn text_option(call: &Call, name: &str) -> Result<Option<Text>, String> {
    match call.options.get(name) {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(Text::Str(text.clone()))),
        Some(Value::Regex(regex)) => Ok(Some(Text::Regex(regex.clone()))),
        Some(_) => Err(unexpected_option(call, name)),
    }
}

fn bool_option(call: &Call, name: &str) -> Result<Option<bool>, String> {
    match call.options.get(name) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(unexpected_option(call, name)),
    }
}

/// A boolean, or the string `mixed` (`checked`, `pressed`).
fn mixed_option(call: &Call, name: &str) -> Result<Option<String>, String> {
    match call.options.get(name) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(value.to_string())),
        Some(Value::Str(mixed)) if mixed == "mixed" => Ok(Some(mixed.clone())),
        Some(_) => Err(unexpected_option(call, name)),
    }
}

fn unexpected_option(call: &Call, name: &str) -> String {
    format!("unexpected {name} option for {}", call.method)
}

/// `getByText`, `getByLabel`: the text escaped for a text selector.
fn text_selector(call: &Call) -> Result<String, String> {
    check(call, 1, &["exact"])?;
    let text = text_argument(call)?;
    let exact = bool_option(call, "exact")?.unwrap_or(false);
    Ok(escape_text(&text, exact))
}

/// `getByAltText`, `getByTitle`, `getByPlaceholder`.
fn attribute_selector(attribute: &str, call: &Call) -> Result<String, String> {
    check(call, 1, &["exact"])?;
    let text = text_argument(call)?;
    let exact = bool_option(call, "exact")?.unwrap_or(false);
    Ok(format!(
        "internal:attr=[{attribute}={}]",
        escape_attribute(&text, exact)
    ))
}

fn role_selector(call: &Call) -> Result<String, String> {
    check(call, 1, &ROLE_OPTIONS)?;
    let role = match call.args.first() {
        Some(Value::Str(role)) => role,
        _ => return Err(unexpected_argument(call)),
    };
    let exact = bool_option(call, "exact")?.unwrap_or(false);
    let mut props: Vec<(&str, String)> = Vec::new();
    if let Some(checked) = mixed_option(call, "checked")? {
        props.push(("checked", checked));
    }
    for (option, prop) in [
        ("disabled", "disabled"),
        ("selected", "selected"),
        ("expanded", "expanded"),
        ("includeHidden", "include-hidden"),
    ] {
        if let Some(value) = bool_option(call, option)? {
            props.push((prop, value.to_string()));
        }
    }
    match call.options.get("level") {
        None => {}
        Some(Value::Number(level)) => props.push(("level", js_number(*level))),
        Some(_) => return Err(unexpected_option(call, "level")),
    }
    if let Some(name) = text_option(call, "name")? {
        props.push(("name", escape_attribute(&name, exact)));
    }
    if let Some(pressed) = mixed_option(call, "pressed")? {
        props.push(("pressed", pressed));
    }
    let props: String = props
        .iter()
        .map(|(name, value)| format!("[{name}={value}]"))
        .collect();
    Ok(format!("internal:role={role}{props}"))
}

/// `escapeForTextSelector`.
fn escape_text(text: &Text, exact: bool) -> String {
    match text {
        Text::Regex(regex) => escape_regex(regex),
        Text::Str(text) => {
            let quoted = serde_json::to_string(text).unwrap_or_default();
            format!("{quoted}{}", if exact { 's' } else { 'i' })
        }
    }
}

/// `escapeForAttributeSelector`.
fn escape_attribute(text: &Text, exact: bool) -> String {
    match text {
        Text::Regex(regex) => escape_regex(regex),
        Text::Str(text) => format!(
            "\"{}\"{}",
            text.replace('\\', "\\\\").replace('"', "\\\""),
            if exact { 's' } else { 'i' }
        ),
    }
}

/// `escapeRegexForSelector`: unless the expression is in unicode mode, a quote after an even
/// number of backslashes gets one more, and `>>` is written `\>\>`.
fn escape_regex(regex: &Regex) -> String {
    let text = regex_string(regex);
    if regex.flags.contains('u') || regex.flags.contains('v') {
        return text;
    }
    escape_quotes(&text).replace(">>", "\\>\\>")
}

/// JavaScript's `text.replace(/(^|[^\\])(\\\\)*(["'`])/g, '$1$2\\$3')`, match for match: a
/// quote is escaped when an even run of backslashes follows the start or a character that the
/// previous match did not take.
fn escape_quotes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let is_quote = |c: char| "\"'`".contains(c);
    // The match at `start`: where its quote is, the start being a character of its own or not.
    let match_at = |start: usize| -> Option<usize> {
        let after_backslashes = |from: usize| -> Option<usize> {
            let run = chars[from..].iter().take_while(|c| **c == '\\').count();
            let at = from + run - run % 2;
            chars.get(at).copied().filter(|c| is_quote(*c)).map(|_| at)
        };
        let anchored = if start == 0 {
            after_backslashes(0)
        } else {
            None
        };
        anchored.or_else(|| {
            let first = chars.get(start)?;
            (*first != '\\')
                .then(|| after_backslashes(start + 1))
                .flatten()
        })
    };
    let mut out = String::new();
    let mut pos = 0;
    let mut start = 0;
    while start < chars.len() {
        match match_at(start) {
            Some(quote) => {
                out.extend(&chars[pos..quote]);
                out.push('\\');
                out.push(chars[quote]);
                pos = quote + 1;
                start = pos;
            }
            None => start += 1,
        }
    }
    out.extend(&chars[pos..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each input against what Playwright 1.66.1's own parser gives
    /// (`unsafeLocatorOrSelectorAsSelector('javascript', input)`, `playwright-core` 1.66.1 run in a
    /// scratch folder): quoting and option order varied.
    #[test]
    fn a_table_of_locators_gives_playwrights_selectors() {
        let table = [
            (
                "getByRole('button', { name: 'Save' })",
                r#"internal:role=button[name="Save"i]"#,
            ),
            (
                "getByRole('button', { name: 'Save', exact: true })",
                r#"internal:role=button[name="Save"s]"#,
            ),
            (
                r#"getByRole("button", {exact: true, name: "Save"})"#,
                r#"internal:role=button[name="Save"s]"#,
            ),
            (
                "getByRole(`button`,{ name:`Réserver`, })",
                r#"internal:role=button[name="Réserver"i]"#,
            ),
            (
                "getByRole('heading', { level: 2, name: /chambres?/i })",
                "internal:role=heading[level=2][name=/chambres?/i]",
            ),
            (
                "getByRole('checkbox', { pressed: 'mixed', checked: false, includeHidden: true, \
                 disabled: true, expanded: false, selected: true })",
                "internal:role=checkbox[checked=false][disabled=true][selected=true]\
                 [expanded=false][include-hidden=true][pressed=mixed]",
            ),
            ("getByRole('navigation')", "internal:role=navigation"),
            ("getByText(/réserv/i)", "internal:text=/réserv/i"),
            ("getByText('Spa')", r#"internal:text="Spa"i"#),
            (
                "getByText('Spa \"Brumelonde\"', { exact: true })",
                r#"internal:text="Spa \"Brumelonde\""s"#,
            ),
            ("getByText('a\\nb')", r#"internal:text="a\nb"i"#),
            (
                "getByText('\\x41\\u00e9\\u{1F600}')",
                "internal:text=\"Aé😀\"i",
            ),
            (
                "getByLabel('Mot de passe')",
                r#"internal:label="Mot de passe"i"#,
            ),
            (
                "getByPlaceholder('Votre nom', { exact: true })",
                r#"internal:attr=[placeholder="Votre nom"s]"#,
            ),
            ("getByAltText('Logo')", r#"internal:attr=[alt="Logo"i]"#),
            (
                "getByTitle('Fermer \\\\ \"x\"')",
                r#"internal:attr=[title="Fermer \\ \"x\""i]"#,
            ),
            (
                "getByTestId('book')",
                r#"internal:testid=[data-testid="book"s]"#,
            ),
            (
                "getByTestId(/bo+k/)",
                "internal:testid=[data-testid=/bo+k/]",
            ),
            (
                "getByRole('button').nth(2)",
                "internal:role=button >> nth=2",
            ),
            (
                "getByRole('button').first()",
                "internal:role=button >> nth=0",
            ),
            (
                "getByRole('button').last()",
                "internal:role=button >> nth=-1",
            ),
            (
                "getByRole('list').locator('.x')",
                "internal:role=list >> .x",
            ),
            (
                "getByRole('list') . locator( \"li.chambre\" ) . nth( -1 )",
                "internal:role=list >> li.chambre >> nth=-1",
            ),
            ("getByText(/a\"b/)", r#"internal:text=/a\"b/"#),
            ("getByText(/a\\\"b/)", r#"internal:text=/a\"b/"#),
            ("getByText(/a\\\\\"b/)", r#"internal:text=/a\\\"b/"#),
            ("getByText(/a\"\"b/)", r#"internal:text=/a\""b/"#),
            ("getByText(/a>>b/)", r"internal:text=/a\>\>b/"),
            ("getByText(/\"x\"/u)", r#"internal:text=/"x"/u"#),
            ("getByText(/a\\/b/)", r"internal:text=/a\/b/"),
            ("getByText(/[/]/)", "internal:text=/[/]/"),
            ("getByText(/x/gi)", "internal:text=/x/gi"),
            ("getByText(/x/ig)", "internal:text=/x/gi"),
        ];
        for (input, expected) in table {
            assert_eq!(to_selector(input).as_deref(), Ok(expected), "{input}");
        }
    }

    #[test]
    fn anything_else_is_a_selector_as_it_is() {
        for css in [
            "#reserver",
            "button.primary",
            "text=Spa",
            "nav >> a",
            "  li  ",
        ] {
            assert_eq!(to_selector(css), Ok(css.trim().to_owned()));
        }
    }

    #[test]
    fn unknown_forms_list_the_accepted_ones() {
        for input in [
            "frameLocator('#cross').getByRole('button')",
            "getByRole('row').filter({ hasText: 'Spa' })",
            "getByRole('row').and(getByText('Spa'))",
            "getByRole('button', { description: 'x' })",
            "getByRole('button', { name: new RegExp('x') })",
            "getByRole('button').getByText('x')",
            "getByRole('button').first(1)",
            "getByRole('button').nth('2')",
            "getByRole('button').locator(getByText('x'))",
            "getByTestId('x', { exact: true })",
            "getByText()",
            "getByText('a', 'b')",
            "getByText('Spa'",
            "getByText('Spa') extra",
            "getByText(`${x}`)",
            "getByText('\\u12')",
            "getByText(/x/q)",
            "getByRole",
            "locator('.x')",
            "nth(2)",
        ] {
            let refused = to_selector(input).expect_err(input);
            assert!(refused.contains(ACCEPTED), "{input}: {refused}");
            assert!(
                refused.len() > ACCEPTED.len() + 2,
                "{input}: a reason first"
            );
        }
    }
}
