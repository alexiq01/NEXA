//! Scripted JSON-RPC session against the real `nexac lsp` binary:
//! initialize, didOpen with a real compiler diagnostic, hover,
//! completion, definition, document symbols, didChange fixing the
//! error, didClose, shutdown/exit.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct LspClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl LspClient {
    fn start() -> LspClient {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexac"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn nexac lsp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        LspClient {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, body: &str) {
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)
            .expect("write message");
        self.stdin.flush().expect("flush");
    }

    /// Read one framed message and return its raw JSON body.
    fn recv(&mut self) -> String {
        let mut content_length = None;
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read header");
            assert!(read > 0, "server closed stdout unexpectedly");
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse::<usize>().ok();
                }
            }
        }
        let length = content_length.expect("Content-Length header");
        let mut buffer = vec![0u8; length];
        self.stdout.read_exact(&mut buffer).expect("read body");
        String::from_utf8(buffer).expect("utf8 body")
    }

    fn finish(mut self) -> i32 {
        self.send(r#"{"jsonrpc":"2.0","id":99,"method":"shutdown","params":null}"#);
        let response = self.recv();
        assert!(response.contains("\"result\":null"), "{response}");
        self.send(r#"{"jsonrpc":"2.0","method":"exit"}"#);
        self.child.wait().expect("wait").code().unwrap_or(-1)
    }
}

const URI: &str = "file:///tmp/nexa-lsp-test/main.nx";
const SOURCE: &str = "module main;\n\nuse std::crypto;\n\nfn helper(x: i64) -> i64 {\n    return x + 1;\n}\n\nfn main() -> i32 {\n    let digest = crypto::sha256(&\"abc\");\n    print(helper(1));\n    print(undefined_name);\n    return 0;\n}\n";

fn json_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[test]
fn lsp_session_diagnostics_hover_completion_definition() {
    let mut client = LspClient::start();

    client.send(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}"#,
    );
    let response = client.recv();
    assert!(response.contains("\"hoverProvider\":true"), "{response}");
    assert!(response.contains("\"completionProvider\""), "{response}");
    assert!(
        response.contains("\"definitionProvider\":true"),
        "{response}"
    );
    assert!(response.contains("\"textDocumentSync\":1"), "{response}");
    client.send(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);

    // didOpen: the undefined name is a real compiler diagnostic
    // (NX0201) at line 11 (0-based), characters 10..24.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\",\"languageId\":\"nexa\",\"version\":1,\"text\":\"{}\"}}}}}}",
        json_escape(SOURCE)
    ));
    let diagnostics = client.recv();
    assert!(
        diagnostics.contains("textDocument/publishDiagnostics"),
        "{diagnostics}"
    );
    assert!(diagnostics.contains("\"code\":\"NX0201\""), "{diagnostics}");
    assert!(diagnostics.contains("\"line\":11"), "{diagnostics}");
    assert!(diagnostics.contains("\"character\":10"), "{diagnostics}");
    assert!(diagnostics.contains("undefined_name"), "{diagnostics}");

    // Hover on crypto::sha256 (line 9): stdlib signature + docs.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/hover\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}},\"position\":{{\"line\":9,\"character\":27}}}}}}"
    ));
    let hover = client.recv();
    assert!(hover.contains("std::crypto::fn sha256"), "{hover}");
    assert!(hover.contains("SHA-256 of the UTF-8 bytes"), "{hover}");

    // Hover on the local helper call (line 10).
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/hover\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}},\"position\":{{\"line\":10,\"character\":12}}}}}}"
    ));
    let hover = client.recv();
    assert!(hover.contains("fn helper(x: i64) -> i64"), "{hover}");

    // Definition of helper jumps to line 4, character 3.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}},\"position\":{{\"line\":10,\"character\":12}}}}}}"
    ));
    let definition = client.recv();
    assert!(definition.contains(URI), "{definition}");
    assert!(definition.contains("\"line\":4"), "{definition}");
    assert!(definition.contains("\"character\":3"), "{definition}");

    // Completion after `crypto::` lists only crypto items.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"textDocument/completion\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}},\"position\":{{\"line\":9,\"character\":25}}}}}}"
    ));
    let completion = client.recv();
    assert!(completion.contains("\"label\":\"sha256\""), "{completion}");
    assert!(
        completion.contains("\"label\":\"hmac_sha256\""),
        "{completion}"
    );
    assert!(
        !completion.contains("\"label\":\"module\""),
        "module-scoped completion must not list keywords: {completion}"
    );

    // General completion includes keywords, types and local symbols.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"textDocument/completion\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}},\"position\":{{\"line\":12,\"character\":4}}}}}}"
    ));
    let completion = client.recv();
    assert!(completion.contains("\"label\":\"module\""), "{completion}");
    assert!(completion.contains("\"label\":\"String\""), "{completion}");
    assert!(completion.contains("\"label\":\"helper\""), "{completion}");
    assert!(
        completion.contains("\"label\":\"crypto::sha256\""),
        "{completion}"
    );

    // Document symbols list helper and main.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"textDocument/documentSymbol\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}}}}}}"
    ));
    let symbols = client.recv();
    assert!(symbols.contains("\"name\":\"helper\""), "{symbols}");
    assert!(symbols.contains("\"name\":\"main\""), "{symbols}");

    // didChange with the error fixed clears diagnostics.
    let fixed = SOURCE.replace("undefined_name", "2");
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\",\"version\":2}},\"contentChanges\":[{{\"text\":\"{}\"}}]}}}}",
        json_escape(&fixed)
    ));
    let diagnostics = client.recv();
    assert!(diagnostics.contains("\"diagnostics\":[]"), "{diagnostics}");

    // Ranged change introducing a syntax error reports diagnostics.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\",\"version\":3}},\"contentChanges\":[{{\"range\":{{\"start\":{{\"line\":12,\"character\":4}},\"end\":{{\"line\":12,\"character\":4}}}},\"text\":\"let broken = ;\\n    \"}}]}}}}"
    ));
    let diagnostics = client.recv();
    assert!(
        !diagnostics.contains("\"diagnostics\":[]"),
        "syntax error must be reported: {diagnostics}"
    );

    // didClose clears diagnostics.
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didClose\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\"}}}}}}"
    ));
    let diagnostics = client.recv();
    assert!(diagnostics.contains("\"diagnostics\":[]"), "{diagnostics}");

    // Unknown method gets a JSON-RPC error, not a crash.
    client.send(r#"{"jsonrpc":"2.0","id":8,"method":"textDocument/references","params":{}}"#);
    let response = client.recv();
    assert!(response.contains("-32601"), "{response}");

    assert_eq!(client.finish(), 0, "shutdown + exit must exit 0");
}

#[test]
fn lsp_exit_without_shutdown_is_code_1() {
    let mut client = LspClient::start();
    client.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#);
    let _ = client.recv();
    client.send(r#"{"jsonrpc":"2.0","method":"exit"}"#);
    let code = client.child.wait().expect("wait").code().unwrap_or(-1);
    assert_eq!(code, 1);
}

/// Send raw bytes, close stdin, and return (exit code, stdout).
/// Used for malformed-framing cases the framed client cannot send.
fn run_raw(input: &[u8]) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nexac lsp");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("write raw input");
    let output = child.wait_with_output().expect("wait");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

fn framed(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
}

#[test]
fn lsp_malformed_messages_get_errors_and_server_survives() {
    // Parse error, then a valid initialize, then exit without
    // shutdown (code 1): the bad message must not kill the server.
    let input = format!(
        "{}{}{}",
        framed("not json"),
        framed(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        framed(r#"{"jsonrpc":"2.0","method":"exit"}"#)
    );
    let (code, stdout) = run_raw(input.as_bytes());
    assert_eq!(code, 1, "{stdout}");
    assert!(stdout.contains("-32700"), "parse error response: {stdout}");
    assert!(stdout.contains("\"hoverProvider\":true"), "{stdout}");

    // Deeply nested JSON used to overflow the stack and abort.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let input = format!(
        "{}{}",
        framed(&deep),
        framed(r#"{"jsonrpc":"2.0","method":"exit"}"#)
    );
    let (code, stdout) = run_raw(input.as_bytes());
    assert_eq!(code, 1, "must exit cleanly, not abort: {stdout}");
    assert!(stdout.contains("-32700"), "{stdout}");

    // Non-finite numbers are invalid JSON, not an `inf` id echoed
    // back into the response.
    let input = framed(r#"{"jsonrpc":"2.0","id":1e999,"method":"initialize","params":{}}"#);
    let (_, stdout) = run_raw(input.as_bytes());
    assert!(stdout.contains("-32700"), "{stdout}");
    assert!(!stdout.contains("inf"), "{stdout}");

    // Batch arrays and missing methods are invalid requests;
    // requests before initialize get -32002.
    let input = format!(
        "{}{}{}{}",
        framed(r#"[{"jsonrpc":"2.0","id":1,"method":"initialize"}]"#),
        framed(r#"{"jsonrpc":"2.0","id":2}"#),
        framed(r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{}}"#),
        framed(r#"{"jsonrpc":"2.0","method":"exit"}"#)
    );
    let (_, stdout) = run_raw(input.as_bytes());
    assert!(stdout.contains("-32600"), "{stdout}");
    assert!(stdout.contains("missing method"), "{stdout}");
    assert!(stdout.contains("-32002"), "{stdout}");

    // After shutdown only exit is accepted.
    let input = format!(
        "{}{}{}{}",
        framed(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        framed(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#),
        framed(r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{}}"#),
        framed(r#"{"jsonrpc":"2.0","method":"exit"}"#)
    );
    let (code, stdout) = run_raw(input.as_bytes());
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("server is shut down"), "{stdout}");
}

#[test]
fn lsp_unusable_framing_exits_without_crashing() {
    // A huge Content-Length used to force a giant allocation and
    // abort the process.
    let (code, _) = run_raw(b"Content-Length: 999999999999\r\n\r\n");
    assert_eq!(code, 1);
    // Negative / missing / conflicting lengths.
    let (code, _) = run_raw(b"Content-Length: -5\r\n\r\nhello");
    assert_eq!(code, 1);
    let (code, _) = run_raw(b"Content-Type: application/vscode-jsonrpc\r\n\r\n{}");
    assert_eq!(code, 1);
    let (code, _) = run_raw(b"Content-Length: 2\r\nContent-Length: 3\r\n\r\n{}");
    assert_eq!(code, 1);
    // Invalid UTF-8 body is a parse error, and serving continues.
    let mut input = b"Content-Length: 2\r\n\r\n\xff\xfe".to_vec();
    input.extend_from_slice(framed(r#"{"jsonrpc":"2.0","method":"exit"}"#).as_bytes());
    let (code, stdout) = run_raw(&input);
    assert_eq!(code, 1, "{stdout}");
    assert!(stdout.contains("-32700"), "{stdout}");
}

#[test]
fn lsp_reversed_ranged_change_does_not_corrupt_document() {
    let mut client = LspClient::start();
    client.send(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}"#,
    );
    let _ = client.recv();
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\",\"languageId\":\"nexa\",\"version\":1,\"text\":\"{}\"}}}}}}",
        json_escape(SOURCE)
    ));
    let _ = client.recv();
    // Reversed range (start after end): ignored, diagnostics stay
    // the original document's (the undefined name on line 11).
    client.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{\"textDocument\":{{\"uri\":\"{URI}\",\"version\":2}},\"contentChanges\":[{{\"range\":{{\"start\":{{\"line\":12,\"character\":4}},\"end\":{{\"line\":0,\"character\":0}}}},\"text\":\"XX\"}}]}}}}"
    ));
    let diagnostics = client.recv();
    assert!(diagnostics.contains("\"line\":11"), "{diagnostics}");
    assert!(diagnostics.contains("undefined_name"), "{diagnostics}");
    assert_eq!(client.finish(), 0);
}
