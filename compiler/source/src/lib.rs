//! Source management for the NEXA compiler.
//!
//! Every compiler stage works against a [`SourceFile`] and refers to
//! locations with byte-offset [`Span`]s. Diagnostics carry a stable error
//! code and can be rendered with file, line, column and source context.

use std::fmt::{self, Write as _};

/// A half-open byte range `[start, end)` inside a [`SourceFile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    #[must_use]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    #[must_use]
    pub const fn len(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    /// Smallest span covering both `self` and `other`.
    #[must_use]
    pub fn join(self, other: Self) -> Self {
        Self::new(self.start.min(other.start), self.end.max(other.end))
    }
}

/// One `.nx` source file held in memory.
#[derive(Debug, Clone)]
pub struct SourceFile {
    name: String,
    text: String,
    /// Byte offset of the start of each line. `line_starts[0]` is always 0.
    line_starts: Vec<u32>,
}

impl SourceFile {
    #[must_use]
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        let text = text.into();
        let mut line_starts = vec![0u32];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(u32::try_from(i + 1).unwrap_or(u32::MAX));
            }
        }
        Self {
            name: name.into(),
            text,
            line_starts,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn len(&self) -> u32 {
        u32::try_from(self.text.len()).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The source text covered by `span` (clamped to the file).
    #[must_use]
    pub fn slice(&self, span: Span) -> &str {
        let start = (span.start as usize).min(self.text.len());
        let end = (span.end as usize).clamp(start, self.text.len());
        // Spans produced by the lexer always land on char boundaries; the
        // fallback keeps this function total for foreign spans.
        self.text.get(start..end).unwrap_or("")
    }

    /// 1-based `(line, column)` of a byte offset. Column counts Unicode
    /// scalar values, not bytes, so it matches what an editor shows.
    #[must_use]
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let offset = offset.min(self.len());
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let line_start = self.line_starts[line_idx] as usize;
        let col = u32::try_from(self.text[line_start..offset as usize].chars().count())
            .unwrap_or(u32::MAX)
            + 1;
        (u32::try_from(line_idx).unwrap_or(u32::MAX) + 1, col)
    }

    /// Text of a 1-based line, without the trailing newline.
    #[must_use]
    pub fn line_text(&self, line: u32) -> &str {
        let idx = line.saturating_sub(1) as usize;
        let Some(&start) = self.line_starts.get(idx) else {
            return "";
        };
        let end = self
            .line_starts
            .get(idx + 1)
            .map_or(self.text.len(), |&next| next as usize);
        self.text[start as usize..end].trim_end_matches(['\n', '\r'])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error => f.write_str("error"),
            Self::Warning => f.write_str("warning"),
            Self::Note => f.write_str("note"),
        }
    }
}

/// A compiler diagnostic with a stable code, e.g. `NX0003`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub help: Option<String>,
}

impl Diagnostic {
    #[must_use]
    pub fn error(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            severity: Severity::Error,
            code,
            message: message.into(),
            span,
            help: None,
        }
    }

    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Render in the canonical NEXA format:
    ///
    /// ```text
    /// error[NX0003]: unterminated string literal
    ///  --> main.nx:2:14
    ///   |
    /// 2 | let s = "oops;
    ///   |              ^^^^^
    ///   = help: close the string with a double quote
    /// ```
    #[must_use]
    pub fn render(&self, file: &SourceFile) -> String {
        let (line, col) = file.line_col(self.span.start);
        let line_text = file.line_text(line);
        let gutter = line.to_string().len();
        let pad = " ".repeat(gutter);
        // Caret width in characters, at least one, not past end of line.
        let span_text = file.slice(self.span);
        let span_chars = span_text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .count()
            .max(1);
        let mut out = String::new();
        // Writing to a String is infallible.
        let _ = writeln!(out, "{}[{}]: {}", self.severity, self.code, self.message);
        let _ = writeln!(out, "{pad} --> {}:{line}:{col}", file.name());
        let _ = writeln!(out, "{pad}  |");
        let _ = writeln!(out, "{line} | {line_text}");
        let _ = writeln!(
            out,
            "{pad}  | {}{}",
            " ".repeat(col.saturating_sub(1) as usize),
            "^".repeat(span_chars)
        );
        if let Some(help) = &self.help {
            let _ = writeln!(out, "{pad}  = help: {help}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_is_one_based() {
        let f = SourceFile::new("main.nx", "let a = 1;\nlet b = 2;\n");
        assert_eq!(f.line_col(0), (1, 1));
        assert_eq!(f.line_col(4), (1, 5));
        assert_eq!(f.line_col(11), (2, 1));
        assert_eq!(f.line_col(15), (2, 5));
    }

    #[test]
    fn line_col_counts_characters_not_bytes() {
        // 'é' is two bytes in UTF-8; the column after it must be 2, not 3.
        let f = SourceFile::new("main.nx", "éx");
        assert_eq!(f.line_col(2), (1, 2));
    }

    #[test]
    fn line_text_strips_newline() {
        let f = SourceFile::new("main.nx", "one\ntwo\r\nthree");
        assert_eq!(f.line_text(1), "one");
        assert_eq!(f.line_text(2), "two");
        assert_eq!(f.line_text(3), "three");
        assert_eq!(f.line_text(99), "");
    }

    #[test]
    fn span_join_covers_both() {
        assert_eq!(Span::new(2, 5).join(Span::new(9, 12)), Span::new(2, 12));
        assert_eq!(Span::new(9, 12).join(Span::new(2, 5)), Span::new(2, 12));
    }

    #[test]
    fn diagnostic_render_has_location_and_caret() {
        let f = SourceFile::new("main.nx", "let s = \"oops;\n");
        let d = Diagnostic::error("NX0003", "unterminated string literal", Span::new(8, 13))
            .with_help("close the string with a double quote");
        let rendered = d.render(&f);
        assert!(rendered.contains("error[NX0003]: unterminated string literal"));
        assert!(rendered.contains("--> main.nx:1:9"));
        assert!(rendered.contains("^^^^^"));
        assert!(rendered.contains("help: close the string"));
    }
}
