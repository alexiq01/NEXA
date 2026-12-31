use nexa_lexer::{lex, TokenKind};
use nexa_source::SourceFile;

fn kinds(src: &str) -> Vec<TokenKind> {
    let file = SourceFile::new("test.nx", src);
    let result = lex(&file);
    assert!(
        result.diagnostics.is_empty(),
        "unexpected diagnostics for {src:?}: {:?}",
        result.diagnostics
    );
    result.tokens.into_iter().map(|t| t.kind).collect()
}

fn errors(src: &str) -> Vec<&'static str> {
    let file = SourceFile::new("test.nx", src);
    lex(&file).diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn hello_program_tokenizes() {
    let src = r#"
module main;

fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    let result = a + b;
    print("NEXA is running!");
    print(result);
    return 0;
}
"#;
    let ks = kinds(src);
    assert_eq!(ks[0], TokenKind::Module);
    assert_eq!(ks[1], TokenKind::Ident("main".into()));
    assert_eq!(ks[2], TokenKind::Semicolon);
    assert!(ks.contains(&TokenKind::Arrow));
    assert!(ks.contains(&TokenKind::StringLiteral("NEXA is running!".into())));
    assert!(ks.contains(&TokenKind::IntLiteral("100".into())));
    assert_eq!(ks.last(), Some(&TokenKind::Eof));
}

#[test]
fn keywords_are_not_identifiers() {
    let ks = kinds("let var const fn struct enum trait impl task spawn await resource unsafe");
    assert_eq!(
        ks,
        vec![
            TokenKind::Let,
            TokenKind::Var,
            TokenKind::Const,
            TokenKind::Fn,
            TokenKind::Struct,
            TokenKind::Enum,
            TokenKind::Trait,
            TokenKind::Impl,
            TokenKind::Task,
            TokenKind::Spawn,
            TokenKind::Await,
            TokenKind::Resource,
            TokenKind::Unsafe,
            TokenKind::Eof,
        ]
    );
    // A keyword prefix is still an identifier.
    assert_eq!(
        kinds("letter variable"),
        vec![
            TokenKind::Ident("letter".into()),
            TokenKind::Ident("variable".into()),
            TokenKind::Eof,
        ]
    );
}

#[test]
fn numbers() {
    assert_eq!(
        kinds("0 42 1_000_000 0xFF 0b1010 0o17 42i64 7u8"),
        vec![
            TokenKind::IntLiteral("0".into()),
            TokenKind::IntLiteral("42".into()),
            TokenKind::IntLiteral("1_000_000".into()),
            TokenKind::IntLiteral("0xFF".into()),
            TokenKind::IntLiteral("0b1010".into()),
            TokenKind::IntLiteral("0o17".into()),
            TokenKind::IntLiteral("42i64".into()),
            TokenKind::IntLiteral("7u8".into()),
            TokenKind::Eof,
        ]
    );
    assert_eq!(
        kinds("1.5 1e10 1.5e-3 2.0f32"),
        vec![
            TokenKind::FloatLiteral("1.5".into()),
            TokenKind::FloatLiteral("1e10".into()),
            TokenKind::FloatLiteral("1.5e-3".into()),
            TokenKind::FloatLiteral("2.0f32".into()),
            TokenKind::Eof,
        ]
    );
}

#[test]
fn range_is_not_a_float() {
    assert_eq!(
        kinds("1..10"),
        vec![
            TokenKind::IntLiteral("1".into()),
            TokenKind::DotDot,
            TokenKind::IntLiteral("10".into()),
            TokenKind::Eof,
        ]
    );
    assert_eq!(
        kinds("0..=9"),
        vec![
            TokenKind::IntLiteral("0".into()),
            TokenKind::DotDotEq,
            TokenKind::IntLiteral("9".into()),
            TokenKind::Eof,
        ]
    );
}

#[test]
fn strings_decode_escapes() {
    assert_eq!(
        kinds(r#""a\nb\t\"q\" \\ \u{41}""#),
        vec![
            TokenKind::StringLiteral("a\nb\t\"q\" \\ A".into()),
            TokenKind::Eof,
        ]
    );
}

#[test]
fn chars_and_lifetimes() {
    assert_eq!(
        kinds("'a' '\\n' '\\''"),
        vec![
            TokenKind::CharLiteral('a'),
            TokenKind::CharLiteral('\n'),
            TokenKind::CharLiteral('\''),
            TokenKind::Eof,
        ]
    );
    assert_eq!(
        kinds("fn f<'a>(x: &'a i32)"),
        vec![
            TokenKind::Fn,
            TokenKind::Ident("f".into()),
            TokenKind::Lt,
            TokenKind::Lifetime("a".into()),
            TokenKind::Gt,
            TokenKind::LParen,
            TokenKind::Ident("x".into()),
            TokenKind::Colon,
            TokenKind::Amp,
            TokenKind::Lifetime("a".into()),
            TokenKind::Ident("i32".into()),
            TokenKind::RParen,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn operators_longest_match() {
    assert_eq!(
        kinds("== != <= >= && || << >> += -= *= /= %= -> => :: .. ..= = < > ! & | ^ ~ ?"),
        vec![
            TokenKind::EqEq,
            TokenKind::NotEq,
            TokenKind::LtEq,
            TokenKind::GtEq,
            TokenKind::AndAnd,
            TokenKind::OrOr,
            TokenKind::Shl,
            TokenKind::Shr,
            TokenKind::PlusEq,
            TokenKind::MinusEq,
            TokenKind::StarEq,
            TokenKind::SlashEq,
            TokenKind::PercentEq,
            TokenKind::Arrow,
            TokenKind::FatArrow,
            TokenKind::ColonColon,
            TokenKind::DotDot,
            TokenKind::DotDotEq,
            TokenKind::Eq,
            TokenKind::Lt,
            TokenKind::Gt,
            TokenKind::Bang,
            TokenKind::Amp,
            TokenKind::Pipe,
            TokenKind::Caret,
            TokenKind::Tilde,
            TokenKind::Question,
            TokenKind::Eof,
        ]
    );
}

#[test]
fn comments_are_skipped_and_block_comments_nest() {
    assert_eq!(
        kinds("// line\nlet /* outer /* inner */ still */ x"),
        vec![TokenKind::Let, TokenKind::Ident("x".into()), TokenKind::Eof,]
    );
}

#[test]
fn spans_track_positions() {
    let file = SourceFile::new("test.nx", "let x = 1;\nlet y = 2;");
    let result = lex(&file);
    let y = &result.tokens[6];
    assert_eq!(y.kind, TokenKind::Ident("y".into()));
    assert_eq!(file.line_col(y.span.start), (2, 5));
    assert_eq!(file.slice(y.span), "y");
}

#[test]
fn resource_block_tokenizes() {
    let ks = kinds("resource system { memory: 256 MiB; cpu: 2 cores; timeout: 10 seconds; }");
    assert_eq!(ks[0], TokenKind::Resource);
    assert!(ks.contains(&TokenKind::Ident("MiB".into())));
    assert!(ks.contains(&TokenKind::Ident("seconds".into())));
}

#[test]
fn errors_are_reported_and_lexing_recovers() {
    // Unterminated string: error, but the next line still lexes.
    let file = SourceFile::new("test.nx", "let s = \"oops;\nlet x = 1;");
    let result = lex(&file);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].code, "NX0003");
    assert!(result
        .tokens
        .iter()
        .any(|t| t.kind == TokenKind::Ident("x".into())));
}

#[test]
fn error_codes() {
    assert_eq!(errors("let x = @;"), vec!["NX0001"]);
    assert_eq!(errors("/* never closed"), vec!["NX0002"]);
    assert_eq!(errors("\"never closed"), vec!["NX0003"]);
    assert_eq!(errors(r#""bad \q escape""#), vec!["NX0004"]);
    assert_eq!(errors("'ab'"), vec!["NX0005"]);
    assert_eq!(errors("''"), vec!["NX0005"]);
    assert_eq!(errors("0b12"), vec!["NX0006"]);
    assert_eq!(errors("42zz"), vec!["NX0006"]);
    assert_eq!(errors("0x"), vec!["NX0006"]);
}

#[test]
fn multiple_errors_in_one_file() {
    let codes = errors("@ \\ `"); // `$` is the macro token now
    assert_eq!(codes, vec!["NX0001", "NX0001", "NX0001"]);
}

#[test]
fn empty_file_is_just_eof() {
    assert_eq!(kinds(""), vec![TokenKind::Eof]);
    assert_eq!(kinds("  \n\t // only a comment\n"), vec![TokenKind::Eof]);
}

#[test]
fn shipped_example_lexes_without_errors() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/hello.nx");
    let src = std::fs::read_to_string(path).expect("examples/hello.nx must exist");
    let file = SourceFile::new("hello.nx", src);
    let result = lex(&file);
    assert!(
        result.diagnostics.is_empty(),
        "hello.nx must lex cleanly: {:?}",
        result.diagnostics
    );
}

#[test]
fn interpolated_string_tokens() {
    assert_eq!(
        kinds(r#"f"hi {name}, {{literal}} {x + 1}!""#),
        vec![
            TokenKind::FormatStringStart("hi ".into()),
            TokenKind::Ident("name".into()),
            TokenKind::FormatStringMiddle(", {literal} ".into()),
            TokenKind::Ident("x".into()),
            TokenKind::Plus,
            TokenKind::IntLiteral("1".into()),
            TokenKind::FormatStringEnd("!".into()),
            TokenKind::Eof,
        ]
    );
    // No interpolation: a single end token. `f` alone stays an ident,
    // and `f "..."` (with a space) is not an f-string.
    assert_eq!(
        kinds(r#"f"plain" f"#),
        vec![
            TokenKind::FormatStringEnd("plain".into()),
            TokenKind::Ident("f".into()),
            TokenKind::Eof,
        ]
    );
    // Nested f-strings and braces in embedded strings/chars.
    let ks = kinds(r#"f"a {f"b {x}"} {'}'} c""#);
    assert_eq!(
        ks.iter()
            .filter(|k| matches!(k, TokenKind::FormatStringStart(_)))
            .count(),
        2
    );
    assert!(ks.contains(&TokenKind::CharLiteral('}')));
    // A lone `}` in the text is NX0007; unterminated is NX0003.
    assert_eq!(errors(r#"f"oops }""#), vec!["NX0007"]);
    assert_eq!(errors(r#"f"oops {x""#), vec!["NX0003"]);
}
