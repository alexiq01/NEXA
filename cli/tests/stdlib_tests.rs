//! `std::crypto` / `std::datetime` / `std::base64` against published
//! vectors (FIPS 180-4, RFC 4231, RFC 4648), run on the VM through
//! the real `nexac` binary. The shipped examples under
//! `examples/stdlib/` are asserted byte-for-byte too.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn run_source(source: &str) -> String {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexa-stdlib-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let file = dir.join("main.nx");
    std::fs::write(&file, source).expect("write source");
    let output = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .arg("run")
        .arg(&file)
        .output()
        .expect("run nexac");
    assert!(
        output.status.success(),
        "nexac run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 stdout")
}

fn run_example(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../examples/stdlib")
        .join(name);
    let output = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .arg("run")
        .arg(&path)
        .output()
        .expect("run nexac");
    assert!(
        output.status.success(),
        "example {name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 stdout")
}

#[test]
fn crypto_example_matches_fips_and_rfc4231_vectors() {
    assert_eq!(
        run_example("crypto.nx"),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
         ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n\
         248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1\n\
         5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843\n\
         b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7\n\
         true\nfalse\n"
    );
}

#[test]
fn hmac_rfc4231_cases_3_6_7() {
    // Case 3: key 0xaa*20, data 0xdd*50.
    // Case 6: key 0xaa*131 (longer than the block: hashed first).
    // Case 7: key 0xaa*131, longer data.
    let stdout = run_source(
        r#"
module main;

use std::base64;
use std::collections;
use std::crypto;

fn filled(byte: i64, count: i64) -> Vector<i64> {
    var out = collections::new_i64();
    var i: i64 = 0;
    while i < count {
        collections::push_i64(&mut out, byte);
        i += 1;
    }
    return out;
}

fn main() -> i32 {
    let key20 = filled(0xAA, 20);
    let data50 = filled(0xDD, 50);
    print(base64::hex_encode_bytes(&crypto::hmac_sha256_bytes(&key20, &data50)));
    let key131 = filled(0xAA, 131);
    let data6 = base64::bytes_of(
        &"Test Using Larger Than Block-Size Key - Hash Key First",
    );
    print(base64::hex_encode_bytes(&crypto::hmac_sha256_bytes(&key131, &data6)));
    let data7 = base64::bytes_of(
        &"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.",
    );
    print(base64::hex_encode_bytes(&crypto::hmac_sha256_bytes(&key131, &data7)));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe\n\
         60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54\n\
         9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2\n"
    );
}

#[test]
fn base64_example_matches_rfc4648_vectors() {
    assert_eq!(
        run_example("base64.nx"),
        "Zg==\nZm8=\nZm9v\nZm9vYg==\nZm9vYmE=\nZm9vYmFy\nfoobar\ntrue\n\
         4e455841\nNEXA\nhéllo\n"
    );
}

#[test]
fn base64_and_hex_reject_malformed_input() {
    let stdout = run_source(
        r#"
module main;

use std::base64;
use std::collections;
use std::core;

fn main() -> i32 {
    // Bad length, whitespace, non-zero pad bits, misplaced padding,
    // character outside the alphabet.
    let a = base64::decode(&"Zg=");
    print(core::is_none_str(&a));
    let b = base64::decode(&"Zg== ");
    print(core::is_none_str(&b));
    let c = base64::decode(&"Zh==");
    print(core::is_none_str(&c));
    let d = base64::decode(&"Z===");
    print(core::is_none_str(&d));
    let e = base64::decode(&"Zm9*");
    print(core::is_none_str(&e));
    // Hex: odd length and non-hex digit.
    let f = base64::hex_decode(&"abc");
    print(core::is_none_str(&f));
    let g = base64::hex_decode(&"zz");
    print(core::is_none_str(&g));
    // Invalid UTF-8 payloads: 0xFF, and overlong NUL (0xC0 0x80).
    var bad = collections::new_i64();
    collections::push_i64(&mut bad, 0xFF);
    let h = base64::string_of_bytes(&bad);
    print(core::is_none_str(&h));
    var overlong = collections::new_i64();
    collections::push_i64(&mut overlong, 0xC0);
    collections::push_i64(&mut overlong, 0x80);
    let i = base64::string_of_bytes(&overlong);
    print(core::is_none_str(&i));
    // Empty inputs are valid and round-trip.
    print(base64::encode(&""));
    print(core::unwrap_or_str(base64::decode(&""), "?"));
    print(base64::hex_encode(&""));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n\n\n\n"
    );
}

#[test]
fn datetime_example_output() {
    assert_eq!(
        run_example("datetime.nx"),
        "1970-01-01T00:00:00.000Z\n4\n2023-11-14T22:13:20.000Z\n\
         2023/11/14 22:13:20\n1700000000000\n2000-02-29T12:00:00.500Z\n\
         invalid date rejected\ntrue\n29\n"
    );
}

#[test]
fn datetime_edges_negative_leap_and_parse() {
    let stdout = run_source(
        r#"
module main;

use std::datetime;

fn show(value: Option<datetime::DateTime>) {
    match value {
        Some(dt) => print(datetime::format_iso8601(&dt)),
        None => print("none"),
    }
}

fn main() -> i32 {
    // One millisecond before the epoch (a Wednesday).
    let before = datetime::from_unix_ms(-1);
    print(datetime::format_iso8601(&before));
    print(before.weekday);
    print(datetime::to_unix_ms(&before));
    // Leap-day arithmetic across February 2024.
    show(datetime::parse_iso8601(&"2024-02-28"));
    match datetime::parse_iso8601(&"2024-02-28T23:00:00Z") {
        Some(dt) => print(datetime::format_iso8601(&datetime::add_days(&dt, 1))),
        None => print("none"),
    }
    // Fraction digits scale to milliseconds; offsets are rejected.
    show(datetime::parse_iso8601(&"2026-12-27 03:12:25.5"));
    show(datetime::parse_iso8601(&"2026-12-27T03:12:25+03:00"));
    show(datetime::parse_iso8601(&"2026-13-01"));
    show(datetime::from_parts(2023, 2, 29, 0, 0, 0, 0));
    // Round-trip a far-future timestamp and format weekday/percent.
    let far = datetime::from_unix_seconds(4102444800);
    print(datetime::format_iso8601(&far));
    print(datetime::format(&far, &"%w %%"));
    print(datetime::is_leap_year(1900));
    print(datetime::is_leap_year(2000));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "1969-12-31T23:59:59.999Z\n3\n-1\n2024-02-28T00:00:00.000Z\n\
         2024-02-29T23:00:00.000Z\n2026-12-27T03:12:25.500Z\nnone\nnone\nnone\n\
         2100-01-01T00:00:00.000Z\n5 %\nfalse\ntrue\n"
    );
}
