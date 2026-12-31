//! Simple declarative macros (`macro_rules!`), expanded by the parser.
//!
//! ```text
//! macro_rules! twice {
//!     ($e:expr) => { ($e) + ($e) };
//!     ($e:expr, $n:expr) => { ($e) * ($n) };
//! }
//! let x = twice!(21);
//! ```
//!
//! A definition is a list of rules `(matcher) => { transcriber };`.
//! The matcher is a token pattern with metavariables `$name:kind`:
//!
//! - `expr` — an expression (validated by parsing it)
//! - `ty` — a type (validated by parsing it)
//! - `ident` — one identifier
//! - `literal` — one literal token (number, string, char, bool)
//! - `block` — one `{ ... }` block (validated by parsing it)
//! - `tt` — one token tree (a single token or a balanced `(...)`,
//!   `[...]` or `{...}` group)
//!
//! One level of repetition is supported in both matcher and
//! transcriber: `$( ... ),*`, `$( ... );+`, `$( ... )?` — an optional
//! single separator token, then `*` (zero or more), `+` (one or more)
//! or `?` (zero or one). In the transcriber, `$name` splices the
//! captured tokens and `$$` is a literal `$`.
//!
//! Honest limits (this is deliberately a small system):
//!
//! - Macros must be defined before use, in the same file. A definition
//!   is in scope from that point to the end of the file, wherever it
//!   appears; redefining a name replaces the earlier definition.
//! - Expansion is token-based and **unhygienic**: names introduced by
//!   a transcriber can capture or collide with names at the call site.
//!   Prefer wrapping statement expansions in a block and giving
//!   introduced locals distinctive names.
//! - No automatic parenthesization: an expression expansion splices
//!   its tokens into the surrounding expression, so write
//!   `{ ($e) + ($e) }`, not `{ $e + $e }`, when precedence matters.
//! - Invocations work in expression, statement and top-level item
//!   position (an item expansion may produce several items). They do
//!   not work in type or pattern position.
//! - Nested repetitions (`$( $( ... )* )*`) are not supported.
//! - `expr`/`ty` capture is greedy with backtracking: the longest
//!   capture that parses and lets the rest of the matcher match wins.

use std::collections::HashMap;

use nexa_lexer::{Token, TokenKind};

/// Fragment kind of a metavariable `$name:kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FragKind {
    Expr,
    Ty,
    Ident,
    Literal,
    Block,
    Tt,
}

impl FragKind {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "expr" => Self::Expr,
            "ty" => Self::Ty,
            "ident" => Self::Ident,
            "literal" => Self::Literal,
            "block" => Self::Block,
            "tt" => Self::Tt,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatOp {
    Star,
    Plus,
    Question,
}

#[derive(Debug, Clone)]
enum Matcher {
    /// A literal token that must match exactly.
    Token(Token),
    Meta {
        name: String,
        frag: FragKind,
    },
    Repeat {
        inner: Vec<Matcher>,
        sep: Option<Token>,
        op: RepeatOp,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Rule {
    matcher: Vec<Matcher>,
    transcriber: Vec<Token>,
}

#[derive(Debug, Clone)]
pub(crate) struct MacroDef {
    pub(crate) rules: Vec<Rule>,
}

pub(crate) type MacroMap = HashMap<String, MacroDef>;

/// What one metavariable captured: a single token sequence, or one
/// sequence per repetition iteration.
#[derive(Debug, Clone)]
enum Binding {
    Single(Vec<Token>),
    Repeated(Vec<Vec<Token>>),
}

type Bindings = HashMap<String, Binding>;

fn is_opener(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
    )
}

fn is_closer(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
    )
}

fn matching_closer(kind: &TokenKind) -> Option<TokenKind> {
    Some(match kind {
        TokenKind::LParen => TokenKind::RParen,
        TokenKind::LBracket => TokenKind::RBracket,
        TokenKind::LBrace => TokenKind::RBrace,
        _ => return None,
    })
}

/// Index just past the balanced group starting at `start` (which must
/// be an opener), or `None` if the group never closes / mismatches.
fn group_end(tokens: &[Token], start: usize) -> Option<usize> {
    let mut stack: Vec<TokenKind> = Vec::new();
    let mut i = start;
    while i < tokens.len() {
        let kind = &tokens[i].kind;
        if is_opener(kind) {
            stack.push(matching_closer(kind)?);
        } else if is_closer(kind) {
            if stack.pop().as_ref() != Some(kind) {
                return None;
            }
            if stack.is_empty() {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

// -- definition parsing ---------------------------------------------------

/// Parse the inside of `macro_rules! name { ... }` into rules.
/// Returns a human-readable error on malformed definitions.
pub(crate) fn parse_definition(tokens: &[Token]) -> Result<MacroDef, String> {
    let mut pos = 0usize;
    let mut rules = Vec::new();
    while pos < tokens.len() {
        // Matcher group.
        if !is_opener(&tokens[pos].kind) {
            return Err(format!(
                "expected a matcher group `(...)` in macro definition, found {}",
                tokens[pos].kind.describe()
            ));
        }
        let end = group_end(tokens, pos)
            .ok_or_else(|| "unbalanced delimiters in macro matcher".to_owned())?;
        let matcher = parse_matcher(&tokens[pos + 1..end - 1], false)?;
        pos = end;
        if !matches!(tokens.get(pos).map(|t| &t.kind), Some(TokenKind::FatArrow)) {
            return Err("expected `=>` after the macro matcher".to_owned());
        }
        pos += 1;
        // Transcriber group.
        if !matches!(tokens.get(pos), Some(t) if is_opener(&t.kind)) {
            return Err("expected a transcriber group `{ ... }` after `=>`".to_owned());
        }
        let end = group_end(tokens, pos)
            .ok_or_else(|| "unbalanced delimiters in macro transcriber".to_owned())?;
        let transcriber = tokens[pos + 1..end - 1].to_vec();
        pos = end;
        // Optional rule separator.
        if matches!(
            tokens.get(pos).map(|t| &t.kind),
            Some(TokenKind::Semicolon | TokenKind::Comma)
        ) {
            pos += 1;
        }
        validate_transcriber(&matcher, &transcriber)?;
        rules.push(Rule {
            matcher,
            transcriber,
        });
    }
    if rules.is_empty() {
        return Err("a macro definition needs at least one rule".to_owned());
    }
    Ok(MacroDef { rules })
}

fn parse_matcher(tokens: &[Token], in_repeat: bool) -> Result<Vec<Matcher>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < tokens.len() {
        if matches!(tokens[pos].kind, TokenKind::Dollar) {
            match tokens.get(pos + 1).map(|t| &t.kind) {
                // `$$` matches a literal `$`.
                Some(TokenKind::Dollar) => {
                    out.push(Matcher::Token(tokens[pos].clone()));
                    pos += 2;
                }
                // `$( ... ) sep? op` repetition.
                Some(TokenKind::LParen) => {
                    if in_repeat {
                        return Err("nested macro repetitions are not supported".to_owned());
                    }
                    let end = group_end(tokens, pos + 1)
                        .ok_or_else(|| "unbalanced `$( ... )` in macro matcher".to_owned())?;
                    let inner = parse_matcher(&tokens[pos + 2..end - 1], true)?;
                    if inner.is_empty() {
                        return Err("empty macro repetition `$( )`".to_owned());
                    }
                    let (sep, op, next) = parse_repeat_tail(tokens, end)?;
                    out.push(Matcher::Repeat { inner, sep, op });
                    pos = next;
                }
                // `$name:kind` metavariable.
                Some(TokenKind::Ident(name)) => {
                    let name = name.clone();
                    if !matches!(tokens.get(pos + 2).map(|t| &t.kind), Some(TokenKind::Colon)) {
                        return Err(format!(
                            "expected `:` and a fragment kind after `${name}` in macro matcher (e.g. `${name}:expr`)"
                        ));
                    }
                    let frag = match tokens.get(pos + 3).map(|t| &t.kind) {
                        Some(TokenKind::Ident(kind)) => FragKind::from_name(kind)
                            .ok_or_else(|| {
                                format!(
                                    "unknown macro fragment kind `{kind}` (expected expr, ty, ident, literal, block or tt)"
                                )
                            })?,
                        _ => {
                            return Err(format!(
                                "expected a fragment kind after `${name}:` (expr, ty, ident, literal, block or tt)"
                            ))
                        }
                    };
                    out.push(Matcher::Meta { name, frag });
                    pos += 4;
                }
                _ => {
                    return Err(
                        "expected `$name:kind`, `$( ... )` or `$$` after `$` in macro matcher"
                            .to_owned(),
                    )
                }
            }
        } else {
            out.push(Matcher::Token(tokens[pos].clone()));
            pos += 1;
        }
    }
    // A metavariable may be bound once per matcher level; inside a
    // repetition it is bound once per iteration.
    let mut seen: Vec<&str> = Vec::new();
    for matcher in &out {
        if let Matcher::Meta { name, .. } = matcher {
            if seen.contains(&name.as_str()) {
                return Err(format!(
                    "metavariable `${name}` is bound twice in one macro matcher"
                ));
            }
            seen.push(name);
        }
    }
    Ok(out)
}

/// Parse `sep? op` after a `$( ... )` group. Returns
/// (separator, operator, next index).
fn parse_repeat_tail(
    tokens: &[Token],
    pos: usize,
) -> Result<(Option<Token>, RepeatOp, usize), String> {
    let op_of = |kind: &TokenKind| match kind {
        TokenKind::Star => Some(RepeatOp::Star),
        TokenKind::Plus => Some(RepeatOp::Plus),
        TokenKind::Question => Some(RepeatOp::Question),
        _ => None,
    };
    match tokens.get(pos) {
        Some(tok) if op_of(&tok.kind).is_some() => Ok((None, op_of(&tok.kind).unwrap(), pos + 1)),
        Some(sep) => {
            let sep = sep.clone();
            match tokens.get(pos + 1) {
                Some(tok) if op_of(&tok.kind).is_some() => {
                    Ok((Some(sep), op_of(&tok.kind).unwrap(), pos + 2))
                }
                _ => {
                    Err("expected `*`, `+` or `?` after `$( ... )` in macro definition".to_owned())
                }
            }
        }
        None => Err("expected `*`, `+` or `?` after `$( ... )` in macro definition".to_owned()),
    }
}

/// Names bound by a matcher, split into (single, repeated).
fn bound_names(matcher: &[Matcher]) -> (Vec<String>, Vec<String>) {
    let mut single = Vec::new();
    let mut repeated = Vec::new();
    for item in matcher {
        match item {
            Matcher::Meta { name, .. } => single.push(name.clone()),
            Matcher::Repeat { inner, .. } => {
                for inner_item in inner {
                    if let Matcher::Meta { name, .. } = inner_item {
                        repeated.push(name.clone());
                    }
                }
            }
            Matcher::Token(_) => {}
        }
    }
    (single, repeated)
}

fn validate_transcriber(matcher: &[Matcher], tokens: &[Token]) -> Result<(), String> {
    let (single, repeated) = bound_names(matcher);
    validate_transcriber_inner(tokens, &single, &repeated, false)
}

fn validate_transcriber_inner(
    tokens: &[Token],
    single: &[String],
    repeated: &[String],
    in_repeat: bool,
) -> Result<(), String> {
    let mut pos = 0usize;
    while pos < tokens.len() {
        if matches!(tokens[pos].kind, TokenKind::Dollar) {
            match tokens.get(pos + 1).map(|t| &t.kind) {
                Some(TokenKind::Dollar) => pos += 2,
                Some(TokenKind::LParen) => {
                    if in_repeat {
                        return Err("nested macro repetitions are not supported".to_owned());
                    }
                    let end = group_end(tokens, pos + 1)
                        .ok_or_else(|| "unbalanced `$( ... )` in macro transcriber".to_owned())?;
                    let inner = &tokens[pos + 2..end - 1];
                    // The repetition must mention a repeated
                    // metavariable, or its length is unknown.
                    let mentions_repeated = inner.windows(2).any(|pair| {
                        matches!(pair[0].kind, TokenKind::Dollar)
                            && matches!(&pair[1].kind, TokenKind::Ident(name) if repeated.contains(name))
                    });
                    if !mentions_repeated {
                        return Err(
                            "a `$( ... )` repetition in the transcriber must use a metavariable bound inside a matcher repetition"
                                .to_owned(),
                        );
                    }
                    validate_transcriber_inner(inner, single, repeated, true)?;
                    let (_, _, next) = parse_repeat_tail(tokens, end)?;
                    pos = next;
                }
                Some(TokenKind::Ident(name)) => {
                    if repeated.contains(name) {
                        if !in_repeat {
                            return Err(format!(
                                "metavariable `${name}` is bound by a repetition and can only be used inside `$( ... )` in the transcriber"
                            ));
                        }
                    } else if !single.contains(name) {
                        return Err(format!(
                            "metavariable `${name}` is not bound by the macro matcher"
                        ));
                    }
                    pos += 2;
                }
                _ => {
                    return Err(
                        "expected `$name`, `$( ... )` or `$$` after `$` in macro transcriber"
                            .to_owned(),
                    )
                }
            }
        } else {
            pos += 1;
        }
    }
    Ok(())
}

// -- matching ---------------------------------------------------------------

/// Try one rule against the invocation's inner tokens. `validate`
/// checks an `expr`/`ty`/`block` fragment capture by parsing it.
pub(crate) fn try_match(
    rule: &Rule,
    input: &[Token],
    validate: &dyn Fn(FragKind, &[Token]) -> bool,
) -> Option<Vec<Token>> {
    let bindings = match_seq(&rule.matcher, input, 0, Bindings::new(), validate)
        .filter(|(end, _)| *end == input.len())
        .map(|(_, bindings)| bindings)?;
    expand(&rule.transcriber, &bindings, None).ok()
}

fn match_seq(
    matcher: &[Matcher],
    input: &[Token],
    pos: usize,
    bindings: Bindings,
    validate: &dyn Fn(FragKind, &[Token]) -> bool,
) -> Option<(usize, Bindings)> {
    let Some((first, rest)) = matcher.split_first() else {
        return Some((pos, bindings));
    };
    match first {
        Matcher::Token(want) => {
            if input.get(pos).is_some_and(|tok| tok.kind == want.kind) {
                match_seq(rest, input, pos + 1, bindings, validate)
            } else {
                None
            }
        }
        Matcher::Meta { name, frag } => {
            for end in capture_ends(*frag, input, pos, validate) {
                let mut next_bindings = bindings.clone();
                next_bindings.insert(name.clone(), Binding::Single(input[pos..end].to_vec()));
                if let Some(result) = match_seq(rest, input, end, next_bindings, validate) {
                    return Some(result);
                }
            }
            None
        }
        Matcher::Repeat { inner, sep, op } => match_repeat(
            inner,
            sep.as_ref(),
            *op,
            rest,
            input,
            pos,
            bindings,
            0,
            validate,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn match_repeat(
    inner: &[Matcher],
    sep: Option<&Token>,
    op: RepeatOp,
    rest: &[Matcher],
    input: &[Token],
    pos: usize,
    bindings: Bindings,
    count: usize,
    validate: &dyn Fn(FragKind, &[Token]) -> bool,
) -> Option<(usize, Bindings)> {
    // Greedy: try one more iteration first, then stop.
    let maxed = op == RepeatOp::Question && count >= 1;
    if !maxed {
        let inner_start = if count > 0 {
            match sep {
                Some(sep_tok) => {
                    if input.get(pos).is_some_and(|tok| tok.kind == sep_tok.kind) {
                        Some(pos + 1)
                    } else {
                        None
                    }
                }
                None => Some(pos),
            }
        } else {
            Some(pos)
        };
        if let Some(inner_start) = inner_start {
            if let Some((end, inner_bindings)) =
                match_seq(inner, input, inner_start, Bindings::new(), validate)
            {
                if end > inner_start {
                    let mut next_bindings = bindings.clone();
                    for (name, binding) in inner_bindings {
                        if let Binding::Single(tokens) = binding {
                            match next_bindings
                                .entry(name)
                                .or_insert_with(|| Binding::Repeated(Vec::new()))
                            {
                                Binding::Repeated(list) => list.push(tokens),
                                Binding::Single(_) => {}
                            }
                        }
                    }
                    if let Some(result) = match_repeat(
                        inner,
                        sep,
                        op,
                        rest,
                        input,
                        end,
                        next_bindings,
                        count + 1,
                        validate,
                    ) {
                        return Some(result);
                    }
                }
            }
        }
    }
    // Stop here if the count satisfies the operator. A trailing
    // separator is allowed (`sum!(1, 2,)`).
    let satisfied = match op {
        RepeatOp::Star | RepeatOp::Question => true,
        RepeatOp::Plus => count >= 1,
    };
    if !satisfied {
        return None;
    }
    if let Some(result) = match_seq(rest, input, pos, bindings.clone(), validate) {
        return Some(result);
    }
    if count > 0 {
        if let Some(sep_tok) = sep {
            if input.get(pos).is_some_and(|tok| tok.kind == sep_tok.kind) {
                return match_seq(rest, input, pos + 1, bindings, validate);
            }
        }
    }
    None
}

/// Candidate end positions for a fragment capture starting at `pos`,
/// longest first (greedy with backtracking in `match_seq`).
fn capture_ends(
    frag: FragKind,
    input: &[Token],
    pos: usize,
    validate: &dyn Fn(FragKind, &[Token]) -> bool,
) -> Vec<usize> {
    match frag {
        FragKind::Ident => match input.get(pos).map(|t| &t.kind) {
            Some(TokenKind::Ident(_)) => vec![pos + 1],
            _ => Vec::new(),
        },
        FragKind::Literal => match input.get(pos).map(|t| &t.kind) {
            Some(
                TokenKind::IntLiteral(_)
                | TokenKind::FloatLiteral(_)
                | TokenKind::StringLiteral(_)
                | TokenKind::CharLiteral(_)
                | TokenKind::BoolLiteral(_),
            ) => vec![pos + 1],
            _ => Vec::new(),
        },
        FragKind::Tt => match input.get(pos) {
            Some(tok) if is_opener(&tok.kind) => group_end(input, pos).into_iter().collect(),
            Some(_) => vec![pos + 1],
            None => Vec::new(),
        },
        FragKind::Block => match input.get(pos) {
            Some(tok) if matches!(tok.kind, TokenKind::LBrace) => match group_end(input, pos) {
                Some(end) if validate(frag, &input[pos..end]) => vec![end],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        },
        FragKind::Expr | FragKind::Ty => {
            let mut ends = Vec::new();
            // Only ends where delimiter depth is back to zero can be
            // a whole fragment.
            let mut depth = 0i32;
            for end in pos + 1..=input.len() {
                let kind = &input[end - 1].kind;
                if is_opener(kind) {
                    depth += 1;
                } else if is_closer(kind) {
                    depth -= 1;
                }
                if depth == 0 && validate(frag, &input[pos..end]) {
                    ends.push(end);
                }
                if depth < 0 {
                    break;
                }
            }
            ends.reverse(); // longest first
            ends
        }
    }
}

// -- expansion --------------------------------------------------------------

fn expand(
    tokens: &[Token],
    bindings: &Bindings,
    repeat_index: Option<usize>,
) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < tokens.len() {
        if matches!(tokens[pos].kind, TokenKind::Dollar) {
            match tokens.get(pos + 1).map(|t| &t.kind) {
                Some(TokenKind::Dollar) => {
                    out.push(tokens[pos].clone());
                    pos += 2;
                }
                Some(TokenKind::LParen) => {
                    let end = group_end(tokens, pos + 1)
                        .ok_or_else(|| "unbalanced `$( ... )` in macro transcriber".to_owned())?;
                    let inner = &tokens[pos + 2..end - 1];
                    let (sep, op, next) = parse_repeat_tail(tokens, end)?;
                    // Repetition length from the repeated
                    // metavariables it mentions.
                    let mut count: Option<usize> = None;
                    let mut scan = 0usize;
                    while scan + 1 < inner.len() {
                        if matches!(inner[scan].kind, TokenKind::Dollar) {
                            if let TokenKind::Ident(name) = &inner[scan + 1].kind {
                                if let Some(Binding::Repeated(list)) = bindings.get(name) {
                                    match count {
                                        None => count = Some(list.len()),
                                        Some(existing) if existing != list.len() => {
                                            return Err(
                                                "macro repetition metavariables have different lengths"
                                                    .to_owned(),
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        scan += 1;
                    }
                    let count = count.unwrap_or(0);
                    if op == RepeatOp::Plus && count == 0 {
                        return Err("macro repetition `$( ... )+` matched zero times".to_owned());
                    }
                    let count = if op == RepeatOp::Question {
                        count.min(1)
                    } else {
                        count
                    };
                    for index in 0..count {
                        if index > 0 {
                            if let Some(sep_tok) = &sep {
                                out.push(sep_tok.clone());
                            }
                        }
                        out.extend(expand(inner, bindings, Some(index))?);
                    }
                    pos = next;
                }
                Some(TokenKind::Ident(name)) => {
                    match bindings.get(name) {
                        Some(Binding::Single(captured)) => out.extend(captured.iter().cloned()),
                        Some(Binding::Repeated(list)) => {
                            let index = repeat_index.ok_or_else(|| {
                                format!("metavariable `${name}` used outside a repetition")
                            })?;
                            if let Some(captured) = list.get(index) {
                                out.extend(captured.iter().cloned());
                            }
                        }
                        None => {
                            return Err(format!("unbound metavariable `${name}`"));
                        }
                    }
                    pos += 2;
                }
                _ => return Err("malformed `$` in macro transcriber".to_owned()),
            }
        } else {
            out.push(tokens[pos].clone());
            pos += 1;
        }
    }
    Ok(out)
}
