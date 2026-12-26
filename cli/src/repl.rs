//! The `nexa` interactive command (REPL).
//!
//! Input is read line by line; a chunk is complete when its
//! delimiters (`{}`, `()`, `[]`) balance and it does not end with a
//! binary operator (so multi-line `fn` declarations and wrapped
//! expressions work). Each chunk is one
//! of:
//!
//! * a declaration (`fn`, `task fn`, `pub ...`, `struct`, `enum`,
//!   `trait`, `impl`, `const`, `use`, `resource`, `extern`, or an
//!   attribute-led item) — added to the session prelude after it
//!   checks;
//! * a statement (`let`/`var`, assignment, a call ending in `;`,
//!   `if`/`while`/`for`/`match` blocks) — appended to the session
//!   history and executed;
//! * an expression — evaluated by wrapping it in `print(...)` and
//!   running on the VM; if that does not type-check (a `Unit`
//!   expression, say), it is retried as a plain statement.
//!
//! Commands: `:help`, `:quit` (also `:exit`), `:reset` (forget all
//! declarations and statements). Errors are printed and the session
//! continues. Piped (non-tty) input works and gets no prompt.
//!
//! Honest limit: there is no persistent VM session yet, so every
//! evaluation re-runs the prelude declarations plus the whole
//! statement history from the start. Output already shown is
//! suppressed by diffing against the previous run's stdout, but
//! external side effects (file writes, network sends) of earlier
//! statements really do repeat. `:reset` starts over.

use std::io::{BufRead, Write};
use std::path::Path;

use nexa_vm::{VmConfig, VmError};

const REPL_HELP: &str = "\
nexa — interactive NEXA

Type a declaration (fn/struct/enum/const/use/...), a statement
(let/var/assignment/call;), or an expression to evaluate it.
Multi-line input continues while delimiters are unbalanced
or the line ends with an operator.

Commands:
    :help    this text
    :quit    leave (also :exit, Ctrl-D)
    :reset   forget all declarations and statements

Example:
    nexa> let x = 40;
    nexa> x + 2
    42
";

/// Session state: accumulated declarations and statements, plus the
/// stdout of the last successful run (for output diffing).
#[derive(Default)]
struct Session {
    declarations: Vec<String>,
    statements: Vec<String>,
    last_stdout: String,
}

impl Session {
    fn program(&self, extra_statements: &[String]) -> String {
        let mut source = String::from("module repl;\n\n");
        for declaration in &self.declarations {
            source.push_str(declaration);
            source.push('\n');
        }
        source.push_str("\nfn main() -> i32 {\n");
        for statement in self.statements.iter().chain(extra_statements) {
            source.push_str(statement);
            source.push('\n');
        }
        source.push_str("    return 0;\n}\n");
        source
    }

    /// Check a candidate program without running it.
    /// `Err` carries rendered diagnostics.
    fn check(source: &str) -> Result<(), String> {
        let loaded = nexa_driver::load_program_str("repl.nx", source, Path::new("."), &[]);
        let result = nexa_driver::check(&loaded);
        if result.has_errors() {
            Err(result
                .diagnostics
                .iter()
                .map(|d| loaded.render_diagnostic(d))
                .collect::<String>())
        } else {
            Ok(())
        }
    }

    /// Run a candidate program on the VM.
    /// `Ok` carries `(stdout, stderr)`; `Err` carries a message.
    fn run(source: &str) -> Result<(String, String), String> {
        let loaded = nexa_driver::load_program_str("repl.nx", source, Path::new("."), &[]);
        let config = VmConfig {
            args: Vec::new(),
            stdin: Some(Vec::new()),
            ..VmConfig::default()
        };
        match nexa_driver::run_vm(&loaded, config) {
            Ok(output) => Ok((output.stdout, output.stderr)),
            Err(VmError::Diagnostics(diagnostics)) => Err(diagnostics
                .iter()
                .map(|d| loaded.render_diagnostic(d))
                .collect::<String>()),
            Err(VmError::Runtime(error)) => Err(format!("{error}\n")),
        }
    }

    /// Print only the part of `stdout` not already shown.
    fn emit_new_output(&mut self, stdout: &str, out: &mut dyn Write) {
        let new = stdout.strip_prefix(&self.last_stdout).unwrap_or(stdout);
        let _ = write!(out, "{new}");
        let _ = out.flush();
        stdout.clone_into(&mut self.last_stdout);
    }

    fn add_declaration(&mut self, chunk: &str, out: &mut dyn Write) {
        let mut candidate = Session {
            declarations: self.declarations.clone(),
            statements: Vec::new(),
            last_stdout: String::new(),
        };
        candidate.declarations.push(chunk.to_owned());
        match Self::check(&candidate.program(&[])) {
            Ok(()) => self.declarations.push(chunk.to_owned()),
            Err(diagnostics) => {
                let _ = write!(out, "{diagnostics}");
            }
        }
    }

    /// Execute a statement chunk; append to history only on success,
    /// so one bad line cannot poison every later evaluation.
    fn execute_statement(&mut self, chunk: &str, out: &mut dyn Write) {
        let source = self.program(std::slice::from_ref(&chunk.to_owned()));
        match Self::run(&source) {
            Ok((stdout, stderr)) => {
                self.emit_new_output(&stdout, out);
                let _ = write!(out, "{stderr}");
                self.statements.push(chunk.to_owned());
            }
            Err(message) => {
                let _ = write!(out, "{message}");
            }
        }
    }

    fn evaluate_expression(&mut self, chunk: &str, out: &mut dyn Write) {
        let printed = format!("print({chunk});");
        let source = self.program(std::slice::from_ref(&printed));
        if Self::check(&source).is_ok() {
            match Self::run(&source) {
                Ok((stdout, stderr)) => {
                    // The expression itself is not history (its value
                    // was just shown), but its output becomes part of
                    // what has been shown... except the history re-run
                    // will not reproduce it. Keep last_stdout as the
                    // history-only prefix so the next diff is right:
                    // shown = history prefix + value; store only the
                    // history prefix by trimming the new suffix.
                    let history_prefix = self.last_stdout.clone();
                    self.emit_new_output(&stdout, out);
                    let _ = write!(out, "{stderr}");
                    self.last_stdout = history_prefix;
                }
                Err(message) => {
                    let _ = write!(out, "{message}");
                }
            }
        } else {
            // Not printable (Unit, a function, ...): run it as a
            // statement so its side effects still happen once here,
            // and record it in history like any statement.
            let statement = format!("{chunk};");
            self.execute_statement(&statement, out);
        }
    }
}

fn is_declaration(chunk: &str) -> bool {
    let first = chunk
        .trim_start()
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("");
    matches!(
        first,
        "fn" | "task"
            | "pub"
            | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "const"
            | "use"
            | "resource"
            | "extern"
    ) || chunk.trim_start().starts_with("#[")
}

fn is_statement(chunk: &str) -> bool {
    let trimmed = chunk.trim();
    if trimmed.ends_with(';') || trimmed.ends_with('}') {
        return true;
    }
    let first = trimmed
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("");
    matches!(first, "let" | "var" | "return" | "break" | "continue")
        || contains_top_level_assignment(trimmed)
}

/// `x = ...`, `x += ...`, `a.b = ...` at brace/paren depth zero,
/// excluding `==`, `<=`, `>=`, `!=` and `=>`.
fn contains_top_level_assignment(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'=' if depth == 0 => {
                let prev = if i == 0 { b' ' } else { bytes[i - 1] };
                let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                if !matches!(
                    prev,
                    b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%'
                ) && next != b'='
                    && next != b'>'
                {
                    return true;
                }
                if matches!(prev, b'+' | b'-' | b'*' | b'/' | b'%') && next != b'=' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Net open delimiters (`{[( ` minus `}])`) outside strings, char
/// literals and comments (`//` line and nested `/* */` block).
/// Positive means the chunk is incomplete; negative is left for the
/// parser to report.
fn delimiter_balance(text: &str) -> i32 {
    let bytes = text.as_bytes();
    let mut balance = 0_i32;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut depth = 1_i32;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 1;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 1;
                    }
                    i += 1;
                }
                continue;
            }
            b'(' | b'[' | b'{' => balance += 1,
            b')' | b']' | b'}' => balance -= 1,
            _ => {}
        }
        i += 1;
    }
    balance
}

/// True when the chunk ends with an operator that needs a right-hand
/// side on the next line (`40 +`, `x ==`, `fn f() ->`, ...).
fn ends_with_operator(text: &str) -> bool {
    let trimmed = text.trim_end();
    // A trailing line comment hides the operator; keep it simple and
    // only look at code when there is no `//` on the last line.
    let last_line = trimmed.rsplit('\n').next().unwrap_or("");
    if last_line.contains("//") {
        return false;
    }
    [
        "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "+", "-",
        "*", "/", "%", "=", "<", ">", ",", ".",
    ]
    .iter()
    .any(|op| trimmed.ends_with(op))
}

/// A chunk needs more input while delimiters are open or it ends
/// with an operator.
fn is_incomplete(text: &str) -> bool {
    delimiter_balance(text) > 0 || ends_with_operator(text)
}

/// Run the REPL over `input`, writing to `output`. Prompts are shown
/// only when `interactive` (a terminal). Returns the exit code (0 on
/// `:quit`/EOF, even if some lines errored).
pub fn run_repl(input: &mut dyn BufRead, output: &mut dyn Write, interactive: bool) -> i32 {
    let mut session = Session::default();
    let mut pending = String::new();
    loop {
        if interactive {
            let prompt = if pending.is_empty() {
                "nexa> "
            } else {
                "...> "
            };
            let _ = write!(output, "{prompt}");
            let _ = output.flush();
        }
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => break, // EOF or read error
            Ok(_) => {}
        }
        pending.push_str(&line);
        if is_incomplete(&pending) {
            continue;
        }
        let chunk = pending.trim().to_owned();
        pending.clear();
        if chunk.is_empty() {
            continue;
        }
        match chunk.as_str() {
            ":quit" | ":exit" => break,
            ":help" => {
                let _ = write!(output, "{REPL_HELP}");
                continue;
            }
            ":reset" => {
                session = Session::default();
                continue;
            }
            _ if chunk.starts_with(':') => {
                let _ = writeln!(
                    output,
                    "unknown command `{chunk}` (try :help, :quit, :reset)"
                );
                continue;
            }
            _ => {}
        }
        if is_declaration(&chunk) {
            session.add_declaration(&chunk, output);
        } else if is_statement(&chunk) {
            let statement = if chunk.ends_with(';') || chunk.ends_with('}') {
                chunk.clone()
            } else {
                format!("{chunk};")
            };
            session.execute_statement(&statement, output);
        } else {
            session.evaluate_expression(&chunk, output);
        }
        let _ = output.flush();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn repl(input: &str) -> String {
        let mut reader = Cursor::new(input.as_bytes());
        let mut output: Vec<u8> = Vec::new();
        assert_eq!(run_repl(&mut reader, &mut output, false), 0);
        String::from_utf8(output).expect("utf8 output")
    }

    #[test]
    fn evaluates_expressions_and_statements() {
        let output =
            repl("let x = 40;\nx + 2\nfn double(n: i64) -> i64 { return n * 2; }\ndouble(x)\n");
        assert_eq!(output, "42\n80\n");
    }

    #[test]
    fn errors_do_not_exit_the_session() {
        let output = repl("nope + 1\n1 + 1\n:quit\n3 + 3\n");
        assert!(output.contains("error"), "{output}");
        assert!(output.contains("2\n"), "{output}");
        assert!(!output.contains("6\n"), "{output}");
    }

    #[test]
    fn multiline_delimiters_and_operators() {
        let output = repl(
            "let x = (40 +\n2);\nx\nfn add(a: i64,\n       b: i64) -> i64 {\n    return a + b;\n}\nadd(x,\n    1)\n40 +\n2\n",
        );
        assert_eq!(output, "42\n43\n42\n");
    }

    #[test]
    fn braces_in_strings_chars_and_comments_do_not_continue() {
        let output = repl("print(\"{\");\nlet c = '}';\nprint(c);\n// {\n1 + 1\n");
        assert_eq!(output, "{\n}\n2\n");
    }

    #[test]
    fn help_and_quit_commands() {
        let output = repl(":help\n:quit\n1 + 1\n");
        assert!(output.contains(":help"), "{output}");
        assert!(output.contains(":quit"), "{output}");
        assert!(!output.contains("\n2\n"), "{output}");
        let output = repl(":bogus\n:exit\n1 + 1\n");
        assert!(output.contains("unknown command"), "{output}");
        assert!(!output.contains("\n2\n"), "{output}");
    }

    #[test]
    fn statement_output_is_shown_once() {
        let output = repl("print(\"hi\");\nprint(\"yo\");\n");
        assert_eq!(output, "hi\nyo\n");
    }
}
