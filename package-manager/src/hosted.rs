//! The hosted NPMX registry client: publish, search, download and
//! install packages over HTTP(S) against a registry server (the
//! reference server, written in NEXA with `std::web`, lives in
//! `examples/registry_server/`; deployment is documented in
//! `docs/registry-deploy.md`).
//!
//! This complements — and does not replace — the local index file
//! ([`crate::registry`]): with no registry URL configured, every
//! command behaves exactly as before. The registry URL comes from
//! `--registry <url>`, else the `NEXA_REGISTRY` environment
//! variable, else `[registry] url` in `nexa.toml`. Publishing
//! requires a bearer token in `NEXA_REGISTRY_TOKEN` (never a
//! command-line argument, so it stays out of shell history and
//! process listings); search and download are public reads.
//!
//! Wire format: a package travels as one UTF-8 text *bundle* —
//! header lines (`name`, `version`, `checksum`, one `dep:` line
//! per registry dependency) followed by one
//! `file: <path> <base64>` line per source file (`nexa.toml`
//! first, then `src/**/*.nx` sorted — exactly the files the
//! package checksum covers). The checksum is the same
//! `sha256:<hex>` as the lockfile/index pin
//! ([`crate::lock::package_checksum`]); the server recomputes it
//! on publish and the client recomputes it on download, so a
//! tampered bundle is refused (`NX0911`) at both ends.
//!
//! Endpoints (base URL may carry a path prefix):
//!
//! ```text
//! GET  /api/v1/search?q=<text>                 -> JSON package list
//! GET  /api/v1/packages/<name>                 -> JSON version list
//! GET  /api/v1/packages/<name>/<ver>/download  -> bundle text
//! POST /api/v1/publish[?force=1]               -> JSON receipt (Bearer token)
//! GET  /health                                 -> {"status":"ok"}
//! ```
//!
//! Transport, honestly: `http://` is a small HTTP/1.1 client over
//! `std::net` (this workspace is zero-dependency, so there is no
//! TLS stack to link). `https://` delegates to the system `curl`
//! when present — the same pattern as delegating clones to the
//! system `git` — with the token passed through curl's stdin
//! config, never argv; `NEXA_REGISTRY_CACERT` names a CA bundle
//! for private/self-signed registries. Without `curl`, an
//! `https://` registry fails with `NX0913` explaining the options
//! instead of silently downgrading to HTTP.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::lock::{normalize_line_endings, package_checksum};
use crate::manifest::{parse_manifest, valid_package_name};
use crate::publish::{collect_nx_relative, validate_publishable};
use crate::registry::{
    parse_index_dependency, upsert_dependency, upsert_registry_url, valid_checksum, Index,
    IndexDependency, IndexEntry, ResolveOptions,
};
use crate::semver::{Constraint, Version};
use crate::sha256::{to_hex, Sha256};
use crate::PackageError;

/// Largest bundle this client will build or accept. The reference
/// server (`std::web`) caps request bodies at 1 MiB; staying under
/// it keeps the error here, with the package named, instead of a
/// bare HTTP 413.
pub const MAX_BUNDLE_BYTES: usize = 900_000;

/// Largest HTTP response body accepted (search results and bundles
/// are both far smaller in practice).
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

fn hosted_error(message: impl Into<String>) -> PackageError {
    PackageError::new("NX0913", message)
}

/// One package version listed by a hosted registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedEntry {
    pub name: String,
    pub version: Version,
    /// `sha256:<hex>` over the package sources.
    pub checksum: String,
    pub dependencies: Vec<IndexDependency>,
}

/// A package bundle: metadata plus the exact source files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub name: String,
    pub version: Version,
    pub checksum: String,
    pub dependencies: Vec<IndexDependency>,
    /// `(relative path, bytes)`: `nexa.toml` first, then
    /// `src/**/*.nx` in sorted order.
    pub files: Vec<(String, Vec<u8>)>,
}

/// Where the registry URL comes from, in priority order: an
/// explicit flag, `NEXA_REGISTRY`, then `[registry] url`.
#[must_use]
pub fn registry_url(flag: Option<&str>, manifest_url: Option<&str>) -> Option<String> {
    if let Some(url) = flag {
        if !url.trim().is_empty() {
            return Some(url.trim().trim_end_matches('/').to_owned());
        }
    }
    if let Ok(url) = std::env::var("NEXA_REGISTRY") {
        if !url.trim().is_empty() {
            return Some(url.trim().trim_end_matches('/').to_owned());
        }
    }
    manifest_url.map(|url| url.trim().trim_end_matches('/').to_owned())
}

/// The publish token from `NEXA_REGISTRY_TOKEN`, if set.
#[must_use]
pub fn registry_token() -> Option<String> {
    std::env::var("NEXA_REGISTRY_TOKEN")
        .ok()
        .filter(|token| !token.trim().is_empty())
}

// ---------------------------------------------------------------------
// Registry URL parsing and the HTTP transport
// ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    /// `host` or `host:port` as written, for the `Host` header.
    authority: String,
    /// Path prefix without trailing slash (`""` or `/registry`).
    base_path: String,
}

fn parse_registry_url(url: &str) -> Result<ParsedUrl, PackageError> {
    let url = url.trim().trim_end_matches('/');
    let (https, rest) = if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else {
        return Err(hosted_error(format!(
            "registry URL `{url}` must start with http:// or https:// \
             (e.g. --registry https://registry.example.com)"
        )));
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '@'))
    {
        return Err(hosted_error(format!(
            "invalid registry URL `{url}` (no credentials, query or fragment; \
             the publish token comes from NEXA_REGISTRY_TOKEN)"
        )));
    }
    let (authority, base_path) = match rest.find('/') {
        Some(at) => (&rest[..at], rest[at..].trim_end_matches('/').to_owned()),
        None => (rest, String::new()),
    };
    if authority.is_empty() {
        return Err(hosted_error(format!("registry URL `{url}` has no host")));
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        // [::1] or [::1]:8080
        let Some((host, tail)) = bracketed.split_once(']') else {
            return Err(hosted_error(format!(
                "invalid registry URL `{url}` (unclosed `[`)"
            )));
        };
        let port = match tail.strip_prefix(':') {
            Some(text) => parse_port(text, url)?,
            None if tail.is_empty() => default_port(https),
            None => return Err(hosted_error(format!("invalid registry URL `{url}`"))),
        };
        (host.to_owned(), port)
    } else if let Some((host, text)) = authority.rsplit_once(':') {
        (host.to_owned(), parse_port(text, url)?)
    } else {
        (authority.to_owned(), default_port(https))
    };
    if host.is_empty() {
        return Err(hosted_error(format!("registry URL `{url}` has no host")));
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        authority: authority.to_owned(),
        base_path,
    })
}

fn default_port(https: bool) -> u16 {
    if https {
        443
    } else {
        80
    }
}

fn parse_port(text: &str, url: &str) -> Result<u16, PackageError> {
    text.parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(|| hosted_error(format!("invalid port in registry URL `{url}`")))
}

/// Percent-encode one path segment or query value.
fn percent_encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

struct HttpResponse {
    status: u16,
    body: String,
}

/// One HTTP request against the registry. `path` starts with `/`
/// and may carry a query string; the URL's base path is prepended.
fn http_request(
    registry: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<HttpResponse, PackageError> {
    if let Some(token) = token {
        if token.chars().any(char::is_control) {
            return Err(hosted_error(
                "NEXA_REGISTRY_TOKEN contains control characters; refusing to send it",
            ));
        }
    }
    let parsed = parse_registry_url(registry)?;
    let full_path = format!("{}{path}", parsed.base_path);
    if parsed.https {
        return https_via_curl(registry, &full_path, method, token, body);
    }
    http_via_tcp(&parsed, registry, method, &full_path, token, body)
}

fn http_via_tcp(
    parsed: &ParsedUrl,
    registry: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<HttpResponse, PackageError> {
    use std::fmt::Write as _;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: nexac-npmx\r\n\
         Accept: application/json, text/plain\r\nConnection: close\r\n",
        parsed.authority
    );
    if let Some(token) = token {
        let _ = write!(request, "Authorization: Bearer {token}\r\n");
    }
    if let Some(body) = body {
        let _ = write!(
            request,
            "Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }

    let addr = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| {
            hosted_error(format!(
                "cannot resolve registry host {}:{}: {e}",
                parsed.host, parsed.port
            ))
        })?
        .next()
        .ok_or_else(|| {
            hosted_error(format!(
                "cannot resolve registry host {}:{}",
                parsed.host, parsed.port
            ))
        })?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| {
        hosted_error(format!(
            "cannot connect to registry {registry} ({addr}): {e}; \
             is the registry server running and reachable?"
        ))
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    stream
        .write_all(request.as_bytes())
        .map_err(|e| hosted_error(format!("cannot send request to registry {registry}: {e}")))?;
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 16_384];
    loop {
        let read = stream.read(&mut chunk).map_err(|e| {
            hosted_error(format!(
                "cannot read response from registry {registry}: {e}"
            ))
        })?;
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
        if raw.len() > MAX_RESPONSE_BYTES + 65_536 {
            return Err(hosted_error(format!(
                "response from registry {registry} is larger than {MAX_RESPONSE_BYTES} bytes; refusing it"
            )));
        }
    }
    parse_http_response(&raw, registry)
}

/// `https://` through the system `curl`: headers (including the
/// token) go through curl's stdin config file, never argv; the
/// request body goes through a temporary file.
fn https_via_curl(
    registry: &str,
    path: &str,
    method: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<HttpResponse, PackageError> {
    use std::fmt::Write as _;
    if let Some(token) = token {
        if token
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        {
            return Err(hosted_error(
                "NEXA_REGISTRY_TOKEN contains characters that cannot be passed to curl safely",
            ));
        }
    }
    let url = format!("{}{path}", registry.trim().trim_end_matches('/'));
    let mut config = String::from(
        "silent\nshow-error\nmax-time = 30\nheader = \"User-Agent: nexac-npmx\"\n\
         header = \"Accept: application/json, text/plain\"\n",
    );
    if let Some(token) = token {
        let _ = writeln!(config, "header = \"Authorization: Bearer {token}\"");
    }
    if body.is_some() {
        config.push_str("header = \"Content-Type: text/plain; charset=utf-8\"\n");
    }
    if let Ok(cacert) = std::env::var("NEXA_REGISTRY_CACERT") {
        if !cacert.trim().is_empty() {
            if cacert
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\'))
            {
                return Err(hosted_error(
                    "NEXA_REGISTRY_CACERT contains characters that cannot be passed to curl safely",
                ));
            }
            let _ = writeln!(config, "cacert = \"{}\"", cacert.trim());
        }
    }
    let body_file = match body {
        Some(text) => {
            let path = std::env::temp_dir().join(format!(
                "nexa-npmx-publish-{}-{}.bundle",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::write(&path, text).map_err(|e| {
                hosted_error(format!(
                    "cannot stage the publish bundle at {}: {e}",
                    path.display()
                ))
            })?;
            Some(path)
        }
        None => None,
    };
    let mut command = Command::new("curl");
    command
        .args(["-K", "-", "-i", "-X", method])
        .arg(&url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = &body_file {
        command
            .arg("--data-binary")
            .arg(format!("@{}", path.display()));
    }
    let spawned = command.spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            if let Some(path) = &body_file {
                let _ = std::fs::remove_file(path);
            }
            return Err(hosted_error(format!(
                "registry {registry} is https:// but the system `curl` could not be run ({e}); \
                 NPMX has no built-in TLS client — install curl, or use an http:// registry \
                 on a trusted network (see docs/registry-deploy.md)"
            )));
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    let output = child.wait_with_output();
    if let Some(path) = &body_file {
        let _ = std::fs::remove_file(path);
    }
    let output = output
        .map_err(|e| hosted_error(format!("cannot run curl for registry {registry}: {e}")))?;
    if !output.status.success() && output.stdout.is_empty() {
        return Err(hosted_error(format!(
            "curl failed talking to registry {registry}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    parse_http_response(&output.stdout, registry)
}

/// Parse a raw HTTP/1.1 response (status line, headers, then a
/// `Content-Length`, chunked, or close-delimited body).
fn parse_http_response(raw: &[u8], registry: &str) -> Result<HttpResponse, PackageError> {
    let bad = |why: &str| {
        hosted_error(format!(
            "registry {registry} sent an invalid HTTP response ({why}); \
             is that URL really an NPMX registry?"
        ))
    };
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| bad("no header terminator"))?;
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.lines();
    let status_line = lines.next().ok_or_else(|| bad("empty response"))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| bad("no status code"))?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = value.trim().parse().ok(),
                "transfer-encoding" => {
                    chunked = value.to_ascii_lowercase().contains("chunked");
                }
                _ => {}
            }
        }
    }
    let rest = &raw[header_end + 4..];
    let body_bytes: Vec<u8> = if chunked {
        decode_chunked(rest).ok_or_else(|| bad("malformed chunked body"))?
    } else if let Some(length) = content_length {
        if rest.len() < length {
            return Err(bad("body shorter than Content-Length"));
        }
        rest[..length].to_vec()
    } else {
        rest.to_vec()
    };
    if body_bytes.len() > MAX_RESPONSE_BYTES {
        return Err(hosted_error(format!(
            "response from registry {registry} is larger than {MAX_RESPONSE_BYTES} bytes; refusing it"
        )));
    }
    let body = String::from_utf8(body_bytes).map_err(|_| bad("body is not UTF-8 text"))?;
    Ok(HttpResponse { status, body })
}

fn decode_chunked(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let line_end = rest.windows(2).position(|window| window == b"\r\n")?;
        let size_text = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.trim().split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if rest.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return None;
        }
        rest = &rest[size + 2..];
        if out.len() > MAX_RESPONSE_BYTES {
            return None;
        }
    }
}

/// Turn a non-2xx registry response into an error carrying the
/// server's `{"error": "..."}` message when it sent one.
fn expect_success(
    response: HttpResponse,
    registry: &str,
    action: &str,
) -> Result<HttpResponse, PackageError> {
    if (200..300).contains(&response.status) {
        return Ok(response);
    }
    let detail = parse_json(&response.body)
        .ok()
        .and_then(|json| json.get("error").and_then(Json::as_str).map(str::to_owned))
        .unwrap_or_else(|| response.body.trim().chars().take(300).collect());
    let hint = match response.status {
        401 | 403 => {
            " (publishing needs a valid token: set NEXA_REGISTRY_TOKEN to the \
             registry's NPMX_REGISTRY_TOKEN)"
        }
        409 => " (bump the version, or pass --force to replace it)",
        _ => "",
    };
    Err(hosted_error(format!(
        "{action} failed: registry {registry} answered HTTP {}: {detail}{hint}",
        response.status
    )))
}

// ---------------------------------------------------------------------
// Minimal JSON reader (registry responses only) and base64
// ---------------------------------------------------------------------

/// A parsed JSON value. Numbers keep their raw text; the registry
/// API only needs objects, arrays and strings.
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(members) => members
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(text) => Some(text),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }
}

fn parse_json(text: &str) -> Result<Json, String> {
    let bytes = text.as_bytes();
    let mut pos = 0_usize;
    let value = parse_json_value(bytes, &mut pos, 0)?;
    skip_json_ws(bytes, &mut pos);
    if pos != bytes.len() {
        return Err(format!("trailing characters at byte {pos}"));
    }
    Ok(value)
}

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\n' | b'\r') {
        *pos += 1;
    }
}

fn parse_json_value(bytes: &[u8], pos: &mut usize, depth: usize) -> Result<Json, String> {
    if depth > 64 {
        return Err("JSON nested too deeply".to_owned());
    }
    skip_json_ws(bytes, pos);
    let byte = *bytes.get(*pos).ok_or("unexpected end of JSON")?;
    match byte {
        b'{' => {
            *pos += 1;
            let mut members = Vec::new();
            skip_json_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Ok(Json::Obj(members));
            }
            loop {
                skip_json_ws(bytes, pos);
                let key = parse_json_string(bytes, pos)?;
                skip_json_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b':') {
                    return Err(format!("expected `:` at byte {pos}"));
                }
                *pos += 1;
                let value = parse_json_value(bytes, pos, depth + 1)?;
                members.push((key, value));
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b'}') => {
                        *pos += 1;
                        return Ok(Json::Obj(members));
                    }
                    _ => return Err(format!("expected `,` or `}}` at byte {pos}")),
                }
            }
        }
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            skip_json_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b']') {
                *pos += 1;
                return Ok(Json::Arr(items));
            }
            loop {
                items.push(parse_json_value(bytes, pos, depth + 1)?);
                skip_json_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b']') => {
                        *pos += 1;
                        return Ok(Json::Arr(items));
                    }
                    _ => return Err(format!("expected `,` or `]` at byte {pos}")),
                }
            }
        }
        b'"' => Ok(Json::Str(parse_json_string(bytes, pos)?)),
        b't' => parse_json_literal(bytes, pos, "true", Json::Bool(true)),
        b'f' => parse_json_literal(bytes, pos, "false", Json::Bool(false)),
        b'n' => parse_json_literal(bytes, pos, "null", Json::Null),
        b'-' | b'0'..=b'9' => {
            let start = *pos;
            while *pos < bytes.len()
                && matches!(bytes[*pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                *pos += 1;
            }
            let text = std::str::from_utf8(&bytes[start..*pos])
                .map_err(|_| "invalid number".to_owned())?;
            text.parse::<f64>()
                .map_err(|_| format!("invalid number `{text}`"))?;
            Ok(Json::Num(text.to_owned()))
        }
        _ => Err(format!("unexpected character at byte {pos}")),
    }
}

fn parse_json_literal(
    bytes: &[u8],
    pos: &mut usize,
    literal: &str,
    value: Json,
) -> Result<Json, String> {
    if bytes[*pos..].starts_with(literal.as_bytes()) {
        *pos += literal.len();
        Ok(value)
    } else {
        Err(format!("invalid literal at byte {pos}"))
    }
}

fn parse_json_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    if bytes.get(*pos) != Some(&b'"') {
        return Err(format!("expected a string at byte {pos}"));
    }
    *pos += 1;
    let mut out = String::new();
    loop {
        let byte = *bytes.get(*pos).ok_or("unterminated JSON string")?;
        match byte {
            b'"' => {
                *pos += 1;
                return Ok(out);
            }
            b'\\' => {
                *pos += 1;
                let escape = *bytes.get(*pos).ok_or("unterminated JSON escape")?;
                *pos += 1;
                match escape {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let unit = parse_json_hex4(bytes, pos)?;
                        if (0xD800..0xDC00).contains(&unit) {
                            // High surrogate: a low one must follow.
                            if bytes.get(*pos) == Some(&b'\\') && bytes.get(*pos + 1) == Some(&b'u')
                            {
                                *pos += 2;
                                let low = parse_json_hex4(bytes, pos)?;
                                if (0xDC00..0xE000).contains(&low) {
                                    let code = 0x1_0000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                                    out.push(
                                        char::from_u32(code)
                                            .ok_or("invalid JSON surrogate pair")?,
                                    );
                                } else {
                                    return Err("invalid JSON surrogate pair".to_owned());
                                }
                            } else {
                                return Err("unpaired JSON surrogate".to_owned());
                            }
                        } else {
                            out.push(char::from_u32(unit).ok_or("invalid JSON \\u escape")?);
                        }
                    }
                    _ => return Err("invalid JSON escape".to_owned()),
                }
            }
            0x00..=0x1F => return Err("control character in JSON string".to_owned()),
            _ => {
                // Copy one UTF-8 scalar verbatim.
                let rest = std::str::from_utf8(&bytes[*pos..])
                    .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                let ch = rest.chars().next().ok_or("unterminated JSON string")?;
                out.push(ch);
                *pos += ch.len_utf8();
            }
        }
    }
}

fn parse_json_hex4(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    let text = bytes
        .get(*pos..*pos + 4)
        .and_then(|slice| std::str::from_utf8(slice).ok())
        .ok_or("truncated JSON \\u escape")?;
    let value = u32::from_str_radix(text, 16).map_err(|_| "invalid JSON \\u escape".to_owned())?;
    *pos += 4;
    Ok(value)
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut value = u32::from(chunk[0]) << 16;
        if chunk.len() > 1 {
            value |= u32::from(chunk[1]) << 8;
        }
        if chunk.len() > 2 {
            value |= u32::from(chunk[2]);
        }
        out.push(char::from(BASE64_ALPHABET[(value >> 18) as usize & 63]));
        out.push(char::from(BASE64_ALPHABET[(value >> 12) as usize & 63]));
        out.push(if chunk.len() > 1 {
            char::from(BASE64_ALPHABET[(value >> 6) as usize & 63])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(BASE64_ALPHABET[value as usize & 63])
        } else {
            '='
        });
    }
    out
}

#[allow(clippy::cast_possible_truncation)] // masked shifts of a 24-bit value
#[allow(clippy::naive_bytecount)] // zero-dependency workspace; 4-byte chunks
fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("base64 length is not a multiple of 4".to_owned());
    }
    let value_of = |byte: u8| -> Result<u32, String> {
        match byte {
            b'A'..=b'Z' => Ok(u32::from(byte - b'A')),
            b'a'..=b'z' => Ok(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Ok(u32::from(byte - b'0') + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 character `{}`", char::from(byte))),
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let last = (index + 1) * 4 == bytes.len();
        let padding = chunk.iter().filter(|byte| **byte == b'=').count();
        if padding > 0 && (!last || padding > 2 || chunk[..4 - padding].contains(&b'=')) {
            return Err("misplaced base64 padding".to_owned());
        }
        let mut value = 0_u32;
        for (offset, byte) in chunk.iter().enumerate() {
            let digit = if *byte == b'=' { 0 } else { value_of(*byte)? };
            value |= digit << (18 - 6 * offset);
        }
        out.push((value >> 16) as u8);
        if padding < 2 {
            out.push((value >> 8) as u8);
        }
        if padding < 1 {
            out.push(value as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// The bundle format
// ---------------------------------------------------------------------

/// Build the bundle for the library package in `package_dir`:
/// the validated metadata plus the rendered bundle text. The same
/// publishability rules as the local index apply (name, version,
/// `src/lib.nx`, no path dependencies).
///
/// # Errors
/// `NX0912` publish refusals, `NX0907` invalid version/constraint,
/// `NX0913` when the bundle would exceed the server's body cap or
/// a source file is not UTF-8 text.
pub fn build_bundle(package_dir: &Path) -> Result<(Bundle, String, Vec<String>), PackageError> {
    let validated = validate_publishable(package_dir)?;
    // package_checksum first: it rejects symlinked sources, so the
    // file walk below cannot be led outside the package.
    let checksum = package_checksum(package_dir)?;
    let mut relative_files = vec![PathBuf::from("nexa.toml")];
    let mut sources = Vec::new();
    collect_nx_relative(&package_dir.join("src"), Path::new("src"), &mut sources, 0)?;
    sources.sort();
    relative_files.extend(sources);

    let mut files = Vec::new();
    for relative in &relative_files {
        let path = package_dir.join(relative);
        let bytes = std::fs::read(&path).map_err(|e| {
            PackageError::new(
                "NX0901",
                format!("cannot read {} to publish: {e}", path.display()),
            )
        })?;
        if std::str::from_utf8(&bytes).is_err() {
            return Err(hosted_error(format!(
                "cannot publish `{}`: {} is not UTF-8 text (bundles carry text sources)",
                validated.name,
                path.display()
            )));
        }
        files.push((relative.display().to_string().replace('\\', "/"), bytes));
    }
    let bundle = Bundle {
        name: validated.name,
        version: validated.version,
        checksum,
        dependencies: validated.dependencies,
        files,
    };
    let text = render_bundle(&bundle);
    if text.len() > MAX_BUNDLE_BYTES {
        return Err(hosted_error(format!(
            "cannot publish `{}` {}: the bundle is {} bytes, over the {MAX_BUNDLE_BYTES}-byte \
             registry limit (the reference server caps request bodies at 1 MiB); \
             split the package or trim generated sources",
            bundle.name,
            bundle.version,
            text.len()
        )));
    }
    Ok((bundle, text, validated.warnings))
}

/// Render a bundle in the wire format (see the module docs).
#[must_use]
pub fn render_bundle(bundle: &Bundle) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("NPMX-BUNDLE 1\n");
    let _ = writeln!(out, "name: {}", bundle.name);
    let _ = writeln!(out, "version: {}", bundle.version);
    let _ = writeln!(out, "checksum: {}", bundle.checksum);
    for dependency in &bundle.dependencies {
        let _ = writeln!(
            out,
            "dep: {} {}",
            dependency.name, dependency.constraint.raw
        );
    }
    for (path, bytes) in &bundle.files {
        let _ = writeln!(out, "file: {path} {}", base64_encode(bytes));
    }
    out
}

/// Parse and fully verify bundle text: header fields, file paths
/// and order, the manifest's declared name/version, and the
/// checksum recomputed over the decoded files.
///
/// # Errors
/// `NX0913` for anything outside the format, `NX0911` when the
/// files do not hash to the declared checksum.
#[allow(clippy::too_many_lines)] // one linear validation pass over the bundle
pub fn parse_bundle(text: &str) -> Result<Bundle, PackageError> {
    if text.len() > MAX_BUNDLE_BYTES + 65_536 {
        return Err(hosted_error(format!(
            "bundle is {} bytes, over the registry limit; refusing it",
            text.len()
        )));
    }
    let mut lines = text.lines();
    match lines.next() {
        Some("NPMX-BUNDLE 1") => {}
        other => {
            return Err(hosted_error(format!(
                "invalid bundle: expected `NPMX-BUNDLE 1` header, found {:?}",
                other.unwrap_or("")
            )))
        }
    }
    let mut name: Option<String> = None;
    let mut version: Option<Version> = None;
    let mut checksum: Option<String> = None;
    let mut dependencies: Vec<IndexDependency> = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("name: ") {
            set_once(&mut name, value.trim().to_owned(), "name")?;
        } else if let Some(value) = line.strip_prefix("version: ") {
            let parsed = Version::parse(value.trim())
                .map_err(|message| hosted_error(format!("invalid bundle version: {message}")))?;
            set_once(&mut version, parsed, "version")?;
        } else if let Some(value) = line.strip_prefix("checksum: ") {
            set_once(&mut checksum, value.trim().to_owned(), "checksum")?;
        } else if let Some(value) = line.strip_prefix("dep: ") {
            let dependency = parse_index_dependency(value.trim())
                .map_err(|message| hosted_error(format!("invalid bundle dependency: {message}")))?;
            if dependencies
                .iter()
                .any(|other: &IndexDependency| other.name == dependency.name)
            {
                return Err(hosted_error(format!(
                    "invalid bundle: dependency `{}` listed twice",
                    dependency.name
                )));
            }
            dependencies.push(dependency);
        } else if let Some(value) = line.strip_prefix("file: ") {
            let (path, encoded) = value
                .split_once(' ')
                .ok_or_else(|| hosted_error(format!("invalid bundle file line `{line}`")))?;
            validate_bundle_path(path)?;
            let bytes = base64_decode(encoded.trim()).map_err(|message| {
                hosted_error(format!("invalid bundle file `{path}`: {message}"))
            })?;
            if std::str::from_utf8(&bytes).is_err() {
                return Err(hosted_error(format!(
                    "invalid bundle: file `{path}` is not UTF-8 text"
                )));
            }
            files.push((path.to_owned(), bytes));
        } else {
            return Err(hosted_error(format!(
                "invalid bundle line `{}`",
                line.chars().take(80).collect::<String>()
            )));
        }
    }
    let name = name.ok_or_else(|| hosted_error("invalid bundle: missing `name:`"))?;
    if !valid_package_name(&name) {
        return Err(hosted_error(format!(
            "invalid bundle: bad package name `{name}`"
        )));
    }
    let version = version.ok_or_else(|| hosted_error("invalid bundle: missing `version:`"))?;
    let checksum = checksum.ok_or_else(|| hosted_error("invalid bundle: missing `checksum:`"))?;
    if !valid_checksum(&checksum) {
        return Err(hosted_error(format!(
            "invalid bundle: checksum of `{name}` must be `sha256:` plus 64 lowercase hex digits"
        )));
    }
    if dependencies.iter().any(|dep| dep.name == name) {
        return Err(hosted_error(format!(
            "invalid bundle: `{name}` depends on itself"
        )));
    }
    // File order is part of the checksum contract: nexa.toml
    // first, then src/**/*.nx strictly sorted, lib.nx present.
    if files.first().map(|(path, _)| path.as_str()) != Some("nexa.toml") {
        return Err(hosted_error(
            "invalid bundle: first file must be `nexa.toml`",
        ));
    }
    if !files.iter().any(|(path, _)| path == "src/lib.nx") {
        return Err(hosted_error(format!(
            "invalid bundle: `{name}` has no src/lib.nx"
        )));
    }
    for pair in files[1..].windows(2) {
        if pair[0].0 >= pair[1].0 {
            return Err(hosted_error(format!(
                "invalid bundle: files out of order or duplicated (`{}` then `{}`)",
                pair[0].0, pair[1].0
            )));
        }
    }
    // The manifest inside must declare the header's name/version.
    let manifest_text = String::from_utf8_lossy(&files[0].1).into_owned();
    let manifest = parse_manifest(&manifest_text)
        .map_err(|e| hosted_error(format!("invalid bundle: nexa.toml does not parse: {e}")))?;
    if manifest.name.as_deref() != Some(name.as_str())
        || manifest.version.as_deref() != Some(version.to_string().as_str())
    {
        return Err(hosted_error(format!(
            "invalid bundle: header says `{name}` {version} but nexa.toml declares \
             name {:?} version {:?}",
            manifest.name, manifest.version
        )));
    }
    let computed = bundle_checksum(&files);
    if computed != checksum {
        return Err(PackageError::new(
            "NX0911",
            format!(
                "checksum mismatch for `{name}` {version}: bundle declares {checksum} \
                 but its files hash to {computed}; refusing to use it"
            ),
        ));
    }
    Ok(Bundle {
        name,
        version,
        checksum,
        dependencies,
        files,
    })
}

fn set_once<T>(slot: &mut Option<T>, value: T, field: &str) -> Result<(), PackageError> {
    if slot.is_some() {
        return Err(hosted_error(format!(
            "invalid bundle: duplicate `{field}:` line"
        )));
    }
    *slot = Some(value);
    Ok(())
}

/// Bundle file paths are `nexa.toml` or `src/**/*.nx` with a
/// conservative charset — nothing that could escape the unpack
/// directory on any platform.
#[allow(clippy::case_sensitive_file_extension_comparisons)] // `.nx` is exact
fn validate_bundle_path(path: &str) -> Result<(), PackageError> {
    let valid = (path == "nexa.toml"
        || (path.starts_with("src/") && path.ends_with(".nx") && path.len() > "src/.nx".len()))
        && !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'));
    if valid {
        Ok(())
    } else {
        Err(hosted_error(format!(
            "invalid bundle file path `{path}` (only nexa.toml and src/**/*.nx are published)"
        )))
    }
}

/// The package checksum over bundle files — the exact
/// [`package_checksum`] algorithm (path, NUL, CRLF-normalized
/// bytes, NUL) applied to the decoded contents.
fn bundle_checksum(files: &[(String, Vec<u8>)]) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update(&[0]);
        hasher.update(&normalize_line_endings(bytes));
        hasher.update(&[0]);
    }
    format!("sha256:{}", to_hex(&hasher.finalize()))
}

/// Write a verified bundle's files under `dest` (created as
/// needed). Callers stage into a temporary directory and rename,
/// so `dest` here is always fresh.
fn unpack_bundle(bundle: &Bundle, dest: &Path) -> Result<(), PackageError> {
    for (path, bytes) in &bundle.files {
        let target = dest.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| hosted_error(format!("cannot create {}: {e}", parent.display())))?;
        }
        std::fs::write(&target, bytes)
            .map_err(|e| hosted_error(format!("cannot write {}: {e}", target.display())))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Publish / search / download
// ---------------------------------------------------------------------

/// What a hosted publish did (or, with `dry_run`, would do).
#[derive(Clone, Debug)]
pub struct HostedPublished {
    pub name: String,
    pub version: Version,
    pub checksum: String,
    pub registry_url: String,
    /// An existing name+version was replaced (`--force`).
    pub replaced: bool,
    pub dry_run: bool,
    pub warnings: Vec<String>,
}

/// Publish the library package in `package_dir` to the hosted
/// registry at `url`. `token` is the bearer token
/// (`NEXA_REGISTRY_TOKEN`); it is required even for a dry run's
/// real counterpart, so a missing token fails before any upload.
///
/// # Errors
/// Publish validation as in [`build_bundle`]; `NX0913` for a
/// missing token, transport failures, or a registry refusal
/// (401 bad token, 409 duplicate version without `force`).
pub fn publish_hosted(
    package_dir: &Path,
    url: &str,
    token: Option<&str>,
    force: bool,
    dry_run: bool,
) -> Result<HostedPublished, PackageError> {
    let (bundle, text, warnings) = build_bundle(package_dir)?;
    if dry_run {
        return Ok(HostedPublished {
            name: bundle.name,
            version: bundle.version,
            checksum: bundle.checksum,
            registry_url: url.to_owned(),
            replaced: false,
            dry_run: true,
            warnings,
        });
    }
    let token = token
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            hosted_error(format!(
                "publishing to {url} needs a token: set NEXA_REGISTRY_TOKEN to the \
             registry's NPMX_REGISTRY_TOKEN (the token is never taken from the \
             command line, so it stays out of shell history)"
            ))
        })?;
    let path = if force {
        "/api/v1/publish?force=1"
    } else {
        "/api/v1/publish"
    };
    let response = http_request(url, "POST", path, Some(token), Some(&text))?;
    let replaced = response.status == 200;
    let response = expect_success(
        response,
        url,
        &format!("publish {} {}", bundle.name, bundle.version),
    )?;
    // The receipt must describe the bundle we sent.
    let receipt = parse_json(&response.body).map_err(|message| {
        hosted_error(format!(
            "registry {url} answered publish with invalid JSON: {message}"
        ))
    })?;
    let receipt_ok = receipt.get("name").and_then(Json::as_str) == Some(bundle.name.as_str())
        && receipt.get("version").and_then(Json::as_str)
            == Some(bundle.version.to_string().as_str())
        && receipt.get("checksum").and_then(Json::as_str) == Some(bundle.checksum.as_str());
    if !receipt_ok {
        return Err(hosted_error(format!(
            "registry {url} publish receipt does not match the uploaded bundle \
             ({} {} {}); treat the publish as failed and check the registry",
            bundle.name, bundle.version, bundle.checksum
        )));
    }
    Ok(HostedPublished {
        name: bundle.name,
        version: bundle.version,
        checksum: bundle.checksum,
        registry_url: url.to_owned(),
        replaced,
        dry_run: false,
        warnings,
    })
}

/// Search the hosted registry: entries whose name contains
/// `query` (case-insensitive; empty query lists everything),
/// sorted by name then version.
///
/// # Errors
/// `NX0913` for transport failures or a malformed response.
pub fn search_hosted(url: &str, query: &str) -> Result<Vec<HostedEntry>, PackageError> {
    let path = format!("/api/v1/search?q={}", percent_encode(query));
    let response = http_request(url, "GET", &path, None, None)?;
    let response = expect_success(response, url, "search")?;
    parse_search_response(&response.body, url)
}

fn parse_search_response(body: &str, url: &str) -> Result<Vec<HostedEntry>, PackageError> {
    let bad = |message: String| {
        hosted_error(format!(
            "registry {url} sent an invalid search response: {message}"
        ))
    };
    let json = parse_json(body).map_err(bad)?;
    let packages = json
        .get("packages")
        .and_then(Json::as_arr)
        .ok_or_else(|| bad("missing `packages` array".to_owned()))?;
    let mut entries = Vec::new();
    for package in packages {
        let field = |key: &str| -> Result<&str, PackageError> {
            package
                .get(key)
                .and_then(Json::as_str)
                .ok_or_else(|| bad(format!("package entry missing `{key}`")))
        };
        let name = field("name")?.to_owned();
        if !valid_package_name(&name) {
            return Err(bad(format!("invalid package name `{name}`")));
        }
        let version = Version::parse(field("version")?)
            .map_err(|message| bad(format!("invalid version of `{name}`: {message}")))?;
        let checksum = field("checksum")?.to_owned();
        if !valid_checksum(&checksum) {
            return Err(bad(format!("invalid checksum of `{name}` {version}")));
        }
        let mut dependencies = Vec::new();
        if let Some(deps) = package.get("dependencies").and_then(Json::as_arr) {
            for dep in deps {
                let text = dep
                    .as_str()
                    .ok_or_else(|| bad(format!("dependency of `{name}` is not a string")))?;
                dependencies.push(
                    parse_index_dependency(text)
                        .map_err(|message| bad(format!("package `{name}`: {message}")))?,
                );
            }
        }
        if entries
            .iter()
            .any(|other: &HostedEntry| other.name == name && other.version == version)
        {
            return Err(bad(format!("duplicate entry for `{name}` {version}")));
        }
        entries.push(HostedEntry {
            name,
            version,
            checksum,
            dependencies,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
    Ok(entries)
}

/// Fetch the whole hosted registry as a solver [`Index`]. Entries
/// carry their download URL in `git` for display; resolution
/// branches on `Index::hosted_url` and downloads bundles instead
/// of cloning.
///
/// # Errors
/// See [`search_hosted`].
pub fn fetch_index(url: &str) -> Result<Index, PackageError> {
    let entries = search_hosted(url, "")?;
    Ok(Index {
        entries: entries
            .into_iter()
            .map(|entry| IndexEntry {
                git: format!(
                    "{}/api/v1/packages/{}/{}/download",
                    url.trim_end_matches('/'),
                    entry.name,
                    entry.version
                ),
                rev: None,
                name: entry.name,
                version: entry.version,
                checksum: entry.checksum,
                dependencies: entry.dependencies,
            })
            .collect(),
        source: url.to_owned(),
        dir: PathBuf::new(),
        hosted_url: Some(url.to_owned()),
    })
}

/// Download and verify one package bundle.
///
/// # Errors
/// `NX0905` when the registry has no such package/version,
/// `NX0911` on checksum mismatch, `NX0913` otherwise.
pub fn download_bundle(url: &str, name: &str, version: Version) -> Result<Bundle, PackageError> {
    if !valid_package_name(name) {
        return Err(hosted_error(format!("invalid package name `{name}`")));
    }
    let path = format!(
        "/api/v1/packages/{}/{}/download",
        percent_encode(name),
        percent_encode(&version.to_string())
    );
    let response = http_request(url, "GET", &path, None, None)?;
    if response.status == 404 {
        return Err(PackageError::new(
            "NX0905",
            format!("package `{name}` {version} is not listed in registry {url}"),
        ));
    }
    let response = expect_success(response, url, &format!("download {name} {version}"))?;
    let bundle = parse_bundle(&response.body)?;
    if bundle.name != name || bundle.version != version {
        return Err(hosted_error(format!(
            "registry {url} sent bundle `{} {}` for `{name} {version}`; refusing it",
            bundle.name, bundle.version
        )));
    }
    Ok(bundle)
}

/// The cache directory for one hosted package version, keyed by
/// checksum prefix so different contents never share a checkout.
fn hosted_cache_dir(cache: &Path, entry: &IndexEntry) -> PathBuf {
    let short = entry
        .checksum
        .strip_prefix("sha256:")
        .map_or("unknown", |hex| &hex[..hex.len().min(16)]);
    cache
        .join("hosted")
        .join(format!("{}-{}-{short}", entry.name, entry.version))
}

/// Download (or reuse the cached copy of) a hosted package,
/// verifying the checksum both ways. A cached copy whose sources
/// no longer hash to the entry checksum is refused, not silently
/// replaced — delete it to re-download, like a tampered git
/// checkout.
///
/// # Errors
/// `NX0911` checksum mismatch, `NX0913` transport/format failures.
pub fn ensure_hosted_package(
    url: &str,
    entry: &IndexEntry,
    cache: &Path,
) -> Result<PathBuf, PackageError> {
    let dir = hosted_cache_dir(cache, entry);
    if dir.is_dir() {
        let checksum = package_checksum(&dir)?;
        if checksum != entry.checksum {
            return Err(PackageError::new(
                "NX0911",
                format!(
                    "cached copy of `{}` {} at {} hashes to {checksum}, but the \
                     registry records {}; refusing to use it (delete that cache \
                     directory and retry)",
                    entry.name,
                    entry.version,
                    dir.display(),
                    entry.checksum
                ),
            ));
        }
        return Ok(dir);
    }
    let bundle = download_bundle(url, &entry.name, entry.version)?;
    if bundle.checksum != entry.checksum {
        return Err(PackageError::new(
            "NX0911",
            format!(
                "checksum mismatch for `{}` {}: registry index records {} but the \
                 downloaded bundle hashes to {}; refusing to use it",
                entry.name, entry.version, entry.checksum, bundle.checksum
            ),
        ));
    }
    stage_into(&bundle, &dir)?;
    Ok(dir)
}

/// Unpack `bundle` beside `dest`, then rename into place, so an
/// interrupted download never leaves a half-package at `dest`.
fn stage_into(bundle: &Bundle, dest: &Path) -> Result<(), PackageError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| hosted_error(format!("cannot create {}: {e}", parent.display())))?;
    }
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let staged = unpack_bundle(bundle, &tmp).and_then(|()| {
        let checksum = package_checksum(&tmp)?;
        if checksum == bundle.checksum {
            Ok(())
        } else {
            Err(PackageError::new(
                "NX0911",
                format!(
                    "unpacked `{}` {} hashes to {checksum}, expected {}; refusing it",
                    bundle.name, bundle.version, bundle.checksum
                ),
            ))
        }
    });
    if let Err(error) = staged {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(error);
    }
    match std::fs::rename(&tmp, dest) {
        Ok(()) => Ok(()),
        Err(_) if dest.is_dir() => {
            // Another process won the race; use its copy.
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(hosted_error(format!(
                "cannot move `{}` {} into place at {}: {e}",
                bundle.name,
                bundle.version,
                dest.display()
            )))
        }
    }
}

// ---------------------------------------------------------------------
// Install into a project (vendored)
// ---------------------------------------------------------------------

/// One package `nexac install` placed in the project.
#[derive(Clone, Debug)]
pub struct InstalledPackage {
    pub name: String,
    pub version: Version,
    /// Checksum of the published bundle, verified on download.
    pub checksum: String,
    /// `vendor/<name>` inside the project.
    pub dir: PathBuf,
    /// The vendored manifest's registry dependencies were rewritten
    /// to sibling `vendor/` path dependencies, so its lockfile
    /// checksum differs from the published one (the published
    /// sources were verified before the rewrite).
    pub rewritten: bool,
}

/// What one `nexac install` did.
#[derive(Clone, Debug)]
pub struct Installed {
    /// The requested package first, then its transitive registry
    /// dependencies sorted by name.
    pub packages: Vec<InstalledPackage>,
    pub registry_url: String,
    /// `[registry] url` was added/updated in the project manifest.
    pub registry_url_recorded: bool,
    pub warnings: Vec<String>,
}

/// The constraint written to `nexa.toml` when the user gave none:
/// caret on the highest non-zero version component.
fn default_written_constraint(version: Version) -> String {
    if version.major > 0 {
        format!("^{}.{}", version.major, version.minor)
    } else if version.minor > 0 {
        format!("^0.{}", version.minor)
    } else {
        format!("^{version}")
    }
}

/// Install `name` (at `constraint`, or the highest version the
/// solver can satisfy) from the hosted registry into the project
/// at `project_dir`:
///
/// 1. the version solver picks a compatible set from the registry
///    metadata (the package plus its transitive registry
///    dependencies),
/// 2. each bundle is downloaded, checksum-verified and vendored
///    into `vendor/<name>/` — a vendored package's own registry
///    dependencies are rewritten to sibling `vendor/` paths, so
///    later builds need neither the registry nor the network,
/// 3. the project manifest gains
///    `name = { path = "vendor/<name>", version = "..." }` (and
///    `[registry] url` when it was not recorded yet), the project
///    is resolved and `nexa.lock` is rewritten; any failure after
///    the manifest edit rolls the manifest back.
///
/// An existing `vendor/<name>` with different contents is refused
/// unless `force` replaces it.
///
/// # Errors
/// `NX0905` package not listed, `NX0903` unsatisfiable
/// constraints, `NX0911` checksum mismatch, `NX0913` transport,
/// vendor conflicts, and the usual resolution diagnostics.
#[allow(clippy::too_many_lines)] // solve -> vendor -> pin -> lock, one flow
pub fn install_hosted(
    project_dir: &Path,
    name: &str,
    constraint: Option<&Constraint>,
    written_constraint: Option<&str>,
    url: &str,
    force: bool,
) -> Result<Installed, PackageError> {
    if !valid_package_name(name) {
        return Err(hosted_error(format!("invalid package name `{name}`")));
    }
    let url = url.trim().trim_end_matches('/');
    let manifest = crate::load_root_manifest(project_dir)?;
    let index = fetch_index(url)?;
    if index.versions_of(name).is_empty() {
        return Err(PackageError::new(
            "NX0905",
            format!(
                "package `{name}` is not listed in registry {url} \
                 (try `nexac search {name} --registry {url}`)"
            ),
        ));
    }
    let requirement = crate::solver::Requirement::new(
        "nexac install",
        name,
        constraint.cloned().unwrap_or_else(Constraint::any),
    );
    let solved = crate::solver::solve(&index, &[requirement])?;

    // Requested package first, then the rest sorted by name.
    let mut order: Vec<String> = solved.keys().cloned().collect();
    order.sort_by(|a, b| match (a == name, b == name) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    });

    let vendor_root = project_dir.join("vendor");
    if vendor_root
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(hosted_error(format!(
            "{} is a symlink; refusing to vendor packages through it",
            vendor_root.display()
        )));
    }
    let mut packages = Vec::new();
    for package_name in &order {
        let version = solved[package_name];
        let entry = index
            .entries
            .iter()
            .find(|entry| &entry.name == package_name && entry.version == version)
            .ok_or_else(|| {
                hosted_error(format!(
                    "registry {url} metadata changed during install \
                     ({package_name} {version} vanished); retry"
                ))
            })?;
        let bundle = download_bundle(url, package_name, version)?;
        if bundle.checksum != entry.checksum {
            return Err(PackageError::new(
                "NX0911",
                format!(
                    "checksum mismatch for `{package_name}` {version}: registry \
                     records {} but the downloaded bundle hashes to {}; \
                     refusing to install",
                    entry.checksum, bundle.checksum
                ),
            ));
        }
        let dest = vendor_root.join(package_name);
        let rewritten = vendor_bundle(&bundle, &dest, &solved, force)?;
        packages.push(InstalledPackage {
            name: package_name.clone(),
            version,
            checksum: bundle.checksum.clone(),
            dir: dest,
            rewritten,
        });
    }

    // Pin the requested package in the manifest, record the
    // registry URL, then resolve + re-lock with rollback.
    let chosen = solved[name];
    let written =
        written_constraint.map_or_else(|| default_written_constraint(chosen), str::to_owned);
    let manifest_path = project_dir.join("nexa.toml");
    let original = std::fs::read_to_string(&manifest_path).map_err(|e| {
        PackageError::new(
            "NX0901",
            format!("cannot read {}: {e}", manifest_path.display()),
        )
    })?;
    let entry_line = format!("{name} = {{ path = \"vendor/{name}\", version = \"{written}\" }}");
    let (mut updated, _) = upsert_dependency(&original, name, &entry_line);
    let mut registry_url_recorded = false;
    if manifest.registry_url.as_deref() != Some(url) {
        let (with_url, _) = upsert_registry_url(&updated, url);
        updated = with_url;
        registry_url_recorded = true;
    }
    std::fs::write(&manifest_path, &updated).map_err(|e| {
        PackageError::new(
            "NX0901",
            format!("cannot write {}: {e}", manifest_path.display()),
        )
    })?;
    let resolved = crate::load_root_manifest(project_dir).and_then(|manifest| {
        crate::resolve_with_manifest_options(
            project_dir,
            &manifest,
            &ResolveOptions {
                registry_url: Some(url.to_owned()),
                ..ResolveOptions::default()
            },
        )
    });
    let resolution = match resolved {
        Ok(resolution) => resolution,
        Err(error) => {
            let _ = std::fs::write(&manifest_path, &original);
            return Err(error);
        }
    };
    if let Err(error) = crate::update_lock(project_dir, &resolution) {
        let _ = std::fs::write(&manifest_path, &original);
        return Err(error);
    }
    Ok(Installed {
        packages,
        registry_url: url.to_owned(),
        registry_url_recorded,
        warnings: resolution.warnings,
    })
}

/// Vendor one verified bundle into `dest`, rewriting its registry
/// dependencies that are part of the solved set to sibling
/// `vendor/` path dependencies. Returns whether a rewrite
/// happened. An existing different `dest` needs `force`.
fn vendor_bundle(
    bundle: &Bundle,
    dest: &Path,
    solved: &std::collections::BTreeMap<String, Version>,
    force: bool,
) -> Result<bool, PackageError> {
    if dest
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(hosted_error(format!(
            "{} is a symlink; refusing to vendor `{}` through it",
            dest.display(),
            bundle.name
        )));
    }
    // Stage beside the destination, rewrite there, then compare /
    // replace — the existing copy is never half-overwritten.
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| hosted_error(format!("cannot create {}: {e}", parent.display())))?;
    }
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let staged = (|| -> Result<bool, PackageError> {
        unpack_bundle(bundle, &tmp)?;
        let checksum = package_checksum(&tmp)?;
        if checksum != bundle.checksum {
            return Err(PackageError::new(
                "NX0911",
                format!(
                    "vendored `{}` {} hashes to {checksum}, expected {}; refusing it",
                    bundle.name, bundle.version, bundle.checksum
                ),
            ));
        }
        rewrite_vendored_manifest(&tmp, solved)
    })();
    let rewritten = match staged {
        Ok(rewritten) => rewritten,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(error);
        }
    };
    if dest.is_dir() {
        let same = package_checksum(dest)
            .is_ok_and(|existing| package_checksum(&tmp).is_ok_and(|staged| existing == staged));
        if same {
            let _ = std::fs::remove_dir_all(&tmp);
            return Ok(rewritten);
        }
        if !force {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(hosted_error(format!(
                "{} already exists with different contents; refusing to overwrite \
                 it (pass --force to replace it with `{} {}` from the registry)",
                dest.display(),
                bundle.name,
                bundle.version
            )));
        }
        std::fs::remove_dir_all(dest).map_err(|e| {
            let _ = std::fs::remove_dir_all(&tmp);
            hosted_error(format!(
                "cannot remove {} for --force install: {e}",
                dest.display()
            ))
        })?;
    } else if dest.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(hosted_error(format!(
            "{} exists and is not a directory; refusing to vendor `{}` over it",
            dest.display(),
            bundle.name
        )));
    }
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_dir_all(&tmp);
        hosted_error(format!(
            "cannot move vendored `{}` into place at {}: {e}",
            bundle.name,
            dest.display()
        ))
    })?;
    Ok(rewritten)
}

/// Rewrite the staged package's registry dependencies that were
/// installed alongside it (`vendor/<dep>`) into path dependencies.
/// Git dependencies stay as they are (the resolver clones them).
fn rewrite_vendored_manifest(
    dir: &Path,
    solved: &std::collections::BTreeMap<String, Version>,
) -> Result<bool, PackageError> {
    let manifest_path = dir.join("nexa.toml");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| hosted_error(format!("cannot read {}: {e}", manifest_path.display())))?;
    let manifest = parse_manifest(&text)
        .map_err(|e| hosted_error(format!("vendored nexa.toml does not parse: {e}")))?;
    let mut updated = text.clone();
    let mut rewritten = false;
    for dependency in &manifest.dependencies {
        if dependency.path.is_some() || dependency.git.is_some() {
            continue;
        }
        if !solved.contains_key(&dependency.name) {
            continue;
        }
        let constraint = dependency.version.as_deref().unwrap_or("*");
        let line = format!(
            "{} = {{ path = \"../{}\", version = \"{constraint}\" }}",
            dependency.name, dependency.name
        );
        let (next, _) = upsert_dependency(&updated, &dependency.name, &line);
        updated = next;
        rewritten = true;
    }
    if rewritten {
        std::fs::write(&manifest_path, updated)
            .map_err(|e| hosted_error(format!("cannot write {}: {e}", manifest_path.display())))?;
    }
    Ok(rewritten)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_urls_parse_and_reject() {
        let parsed = parse_registry_url("http://127.0.0.1:8734").expect("parses");
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 8734);
        assert_eq!(parsed.base_path, "");
        let parsed = parse_registry_url("https://registry.example.com/npmx/").expect("parses");
        assert!(parsed.https);
        assert_eq!(parsed.port, 443);
        assert_eq!(parsed.base_path, "/npmx");
        let parsed = parse_registry_url("http://[::1]:9000").expect("ipv6 parses");
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 9000);
        for bad in [
            "registry.example.com",
            "ftp://registry.example.com",
            "http://user:secret@registry.example.com",
            "http://registry.example.com/?q=1",
            "http://registry.example.com:0",
            "http://",
        ] {
            assert!(parse_registry_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn base64_roundtrips_and_rejects() {
        for sample in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"hello world",
            &[0, 159, 146, 150],
        ] {
            let encoded = base64_encode(sample);
            assert_eq!(base64_decode(&encoded).expect("decodes"), sample);
        }
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        for bad in ["Zm9", "Zm=v", "Zm9v====", "****"] {
            assert!(base64_decode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn json_parses_registry_shapes() {
        let json = parse_json(
            r#"{"packages":[{"name":"mathlib","version":"1.2.0","dependencies":["helper ^1.2"]}],"ok":true,"n":null}"#,
        )
        .expect("parses");
        let packages = json.get("packages").and_then(Json::as_arr).expect("array");
        assert_eq!(
            packages[0].get("name").and_then(Json::as_str),
            Some("mathlib")
        );
        assert_eq!(
            parse_json(r#""aé\ud83d\ude00""#).expect("unicode"),
            Json::Str("aé😀".to_owned())
        );
        for bad in ["{", "[1,]", "{\"a\":}", "\"unterminated", "tru"] {
            assert!(parse_json(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn http_responses_parse() {
        let raw =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        let response = parse_http_response(raw, "http://x").expect("parses");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, "{}");
        let raw =
            b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let response = parse_http_response(raw, "http://x").expect("chunked parses");
        assert_eq!(response.status, 404);
        assert_eq!(response.body, "hello");
        assert!(parse_http_response(b"garbage", "http://x").is_err());
    }

    fn sample_bundle() -> Bundle {
        let files = vec![
            (
                "nexa.toml".to_owned(),
                b"[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\n".to_vec(),
            ),
            (
                "src/lib.nx".to_owned(),
                b"module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n"
                    .to_vec(),
            ),
        ];
        Bundle {
            name: "mathlib".to_owned(),
            version: Version::new(1, 2, 0),
            checksum: bundle_checksum(&files),
            dependencies: vec![parse_index_dependency("helper ^1.2").expect("dep")],
            files,
        }
    }

    #[test]
    fn bundles_roundtrip_and_tampering_is_refused() {
        let bundle = sample_bundle();
        let text = render_bundle(&bundle);
        assert_eq!(parse_bundle(&text).expect("roundtrips"), bundle);

        // Flip a source byte: the checksum no longer matches.
        let tampered = text.replace(
            &base64_encode(&bundle.files[1].1),
            &base64_encode(b"module mathlib;\n"),
        );
        let error = parse_bundle(&tampered).expect_err("tamper refused");
        assert_eq!(error.code, "NX0911", "{error}");

        // Path traversal and header/manifest disagreement.
        let evil = text.replace("file: src/lib.nx", "file: ../evil.nx");
        assert!(parse_bundle(&evil).is_err());
        let renamed = text.replace("name: mathlib", "name: otherlib");
        assert!(parse_bundle(&renamed).is_err());
    }

    #[test]
    fn search_responses_parse_and_validate() {
        let entries = parse_search_response(
            r#"{"packages":[{"name":"mathlib","version":"1.2.0","checksum":"sha256:0000000000000000000000000000000000000000000000000000000000000000","dependencies":["helper ^1.2"]}]}"#,
            "http://x",
        )
        .expect("parses");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].dependencies[0].name, "helper");
        assert!(parse_search_response("{}", "http://x").is_err());
        assert!(parse_search_response(
            r#"{"packages":[{"name":"9bad","version":"1.0.0","checksum":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
            "http://x"
        )
        .is_err());
    }
}
