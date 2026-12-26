//! Milestone 9 Stage 1: module loading, standard library, and
//! VM-vs-native differential tests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nexa_driver::{LoadedProgram, ModuleRoot};
use nexa_llvm::CompileOptions;
use nexa_vm::VmConfig;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-driver-{label}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Escape a filesystem path for interpolation into a NEXA string
/// literal in generated source. Windows temp paths contain
/// backslashes (`C:\Users\...\Temp\...`), which the lexer would
/// otherwise reject as invalid escape sequences (NX0004).
fn escape_path_for_nexa_string(path: &std::path::Path) -> String {
    let mut escaped = String::new();
    for ch in path.to_string_lossy().chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[test]
fn escape_path_for_nexa_string_escapes_windows_paths() {
    assert_eq!(
        escape_path_for_nexa_string(std::path::Path::new(
            r"C:\Users\runneradmin\AppData\Local\Temp\data.txt"
        )),
        r"C:\\Users\\runneradmin\\AppData\\Local\\Temp\\data.txt"
    );
    assert_eq!(
        escape_path_for_nexa_string(std::path::Path::new("/tmp/a\"b\\c")),
        "/tmp/a\\\"b\\\\c"
    );
    // The escaped form must lex and evaluate back to the raw path.
    let source = format!(
        "module main;\nfn main() -> i32 {{\n    print(\"{}\");\n    return 0;\n}}\n",
        escape_path_for_nexa_string(std::path::Path::new(r"C:\Temp\data.txt"))
    );
    assert_eq!(run_vm(&source), "C:\\Temp\\data.txt\n");
}

fn load(source: &str) -> LoadedProgram {
    nexa_driver::load_program_str("main.nx", source, &temp_dir("entry"), &[])
}

fn diagnostics_text(loaded: &LoadedProgram) -> String {
    let result = nexa_driver::check(loaded);
    result
        .diagnostics
        .iter()
        .map(|d| loaded.render_diagnostic(d))
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_vm(source: &str) -> String {
    run_vm_config(source, VmConfig::default())
}

fn run_vm_config(source: &str, config: VmConfig) -> String {
    let loaded = load(source);
    match nexa_driver::run_vm(&loaded, config) {
        Ok(output) => {
            assert_eq!(output.exit_code, 0, "stderr: {}", output.stderr);
            output.stdout
        }
        Err(error) => panic!("VM run failed: {error:?}\n{}", diagnostics_text(&loaded)),
    }
}

/// Compile and run natively; `None` when clang is unavailable or on
/// Windows, where the native target is unsupported (NX0501 at the CLI).
fn run_native(source: &str, args: &[&str], stdin: &str) -> Option<(String, String, i32)> {
    if cfg!(windows) {
        eprintln!("skipping native run: native target unsupported on Windows");
        return None;
    }
    let dir = temp_dir("native");
    let loaded = nexa_driver::load_program_str("main.nx", source, &dir, &[]);
    let output = dir.join("prog");
    let options = CompileOptions {
        output: output.clone(),
        ..CompileOptions::default()
    };
    if Command::new("clang").arg("--version").output().is_err() {
        eprintln!("skipping native run: clang unavailable");
        return None;
    }
    if let Err(error) = nexa_driver::compile_native(&loaded, &options) {
        panic!(
            "native compile failed: {error:?}\n{}",
            diagnostics_text(&loaded)
        );
    }
    let mut child = Command::new(&output)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn native program");
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(stdin.as_bytes());
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().expect("wait native program") {
            let mut stdout = String::new();
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stdout.take() {
                let _ = pipe.read_to_string(&mut stdout);
            }
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            return Some((stdout, stderr, status.code().unwrap_or(-1)));
        }
        assert!(Instant::now() < deadline, "native program timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run the same program on both targets and require identical stdout.
fn assert_differential(source: &str, expected: &str) {
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) = run_native(source, &[], "") {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
    }
}

// ---------------------------------------------------------------------
// Module resolution
// ---------------------------------------------------------------------

#[test]
fn std_module_alias_item_and_renamed_imports() {
    let stdout = run_vm(
        r#"
module main;
use std::strings;
use std::collections::push_i64;
use std::strings::len as length;
use std;

fn main() -> i32 {
    let text: String = "héllo";
    print(strings::len(&text));
    print(length(&text));
    print(std::strings::to_upper(&text));
    var values: Vector<i64> = std::collections::new_i64();
    push_i64(&mut values, 7);
    print(std::core::unwrap_or_i64(std::collections::get_i64(&values, 0), 0));
    return 0;
}
"#,
    );
    assert_eq!(stdout, "5\n5\nHéLLO\n7\n");
}

#[test]
fn sibling_module_and_item_imports() {
    let dir = temp_dir("sibling");
    std::fs::write(
        dir.join("helper.nx"),
        r"
module helper;

pub struct Counter {
    pub value: i64,
}

impl Counter {
    pub fn doubled(self: &Self) -> i64 {
        return self.value * 2;
    }
}

pub enum Sign {
    Negative,
    Zero,
    Positive,
}

pub fn classify(value: i64) -> Sign {
    if value < 0 {
        return Sign::Negative;
    }
    if value == 0 {
        return Sign::Zero;
    }
    return Sign::Positive;
}

fn secret() -> i64 {
    return 99;
}

pub fn reveal() -> i64 {
    return secret();
}
",
    )
    .expect("write helper");
    let entry = dir.join("main.nx");
    std::fs::write(
        &entry,
        r#"
module main;
use helper;
use helper::reveal;

fn main() -> i32 {
    let counter = helper::Counter { value: 21 };
    print(counter.doubled());
    print(reveal());
    match helper::classify(-3) {
        helper::Sign::Negative => print("neg"),
        helper::Sign::Zero => print("zero"),
        helper::Sign::Positive => print("pos"),
    }
    return 0;
}
"#,
    )
    .expect("write entry");
    let loaded = nexa_driver::load_program(&entry, &[]);
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "42\n99\nneg\n");
}

#[test]
fn package_root_and_submodule() {
    let root = temp_dir("pkg");
    std::fs::write(
        root.join("lib.nx"),
        "module greeter;\npub fn hello() -> String { return \"hello\"; }\n",
    )
    .expect("write lib");
    std::fs::write(
        root.join("extra.nx"),
        "module extra;\npub fn answer() -> i64 { return 42; }\n",
    )
    .expect("write submodule");
    let source = r"
module main;
use greeter::hello;
use greeter::extra::answer;
use greeter;

fn main() -> i32 {
    print(hello());
    print(answer());
    print(greeter::extra::answer());
    return 0;
}
";
    let loaded = nexa_driver::load_program_str(
        "main.nx",
        source,
        &temp_dir("pkg-entry"),
        &[ModuleRoot::new("greeter", root)],
    );
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "hello\n42\n42\n");
}

#[test]
fn unknown_module_is_nx0801() {
    let loaded = load("module main;\nuse nope;\nfn main() -> i32 { return 0; }\n");
    assert!(loaded.has_errors());
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0801"), "{text}");
    assert!(text.contains("main.nx"), "{text}");
}

#[test]
fn unknown_std_module_and_item_are_diagnosed() {
    let loaded = load("module main;\nuse std::nope;\nfn main() -> i32 { return 0; }\n");
    assert!(diagnostics_text(&loaded).contains("NX0801"));
    let loaded = load("module main;\nuse std::strings::nope;\nfn main() -> i32 { return 0; }\n");
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0802"), "{text}");
}

#[test]
fn private_item_import_is_nx0803() {
    let dir = temp_dir("private");
    std::fs::write(
        dir.join("helper.nx"),
        "module helper;\nfn secret() -> i64 { return 1; }\npub fn open() -> i64 { return 2; }\n",
    )
    .expect("write helper");
    let loaded = nexa_driver::load_program_str(
        "main.nx",
        "module main;\nuse helper::secret;\nfn main() -> i32 { print(secret()); return 0; }\n",
        &dir,
        &[],
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0803"), "{text}");

    // Same through a module alias path.
    let loaded = nexa_driver::load_program_str(
        "main.nx",
        "module main;\nuse helper;\nfn main() -> i32 { print(helper::secret()); return 0; }\n",
        &dir,
        &[],
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0803"), "{text}");
}

#[test]
fn module_declaration_mismatch_is_nx0804() {
    let dir = temp_dir("mismatch");
    std::fs::write(
        dir.join("helper.nx"),
        "module other;\npub fn f() -> i64 { return 1; }\n",
    )
    .expect("write helper");
    let loaded = nexa_driver::load_program_str(
        "main.nx",
        "module main;\nuse helper;\nfn main() -> i32 { return 0; }\n",
        &dir,
        &[],
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0804"), "{text}");
    assert!(text.contains("helper.nx"), "{text}");
}

#[test]
fn duplicate_import_alias_is_nx0805() {
    let loaded = load(
        "module main;\nuse std::strings::len;\nuse std::collections::len_i64 as len;\nfn main() -> i32 { return 0; }\n",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0805"), "{text}");
}

#[test]
fn reserved_intrinsic_namespace_is_rejected() {
    let loaded = load(
        "module main;\nfn __nexa_evil() -> i64 { return 1; }\nfn main() -> i32 { return 0; }\n",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0225"), "{text}");
}

#[test]
fn import_cycles_work() {
    let dir = temp_dir("cycle");
    std::fs::write(
        dir.join("a.nx"),
        "module a;\nuse b;\npub fn value() -> i64 { return b::value() + 1; }\n",
    )
    .expect("write a");
    std::fs::write(
        dir.join("b.nx"),
        "module b;\nuse a;\npub fn value() -> i64 { return 41; }\npub fn via_a() -> i64 { return a::value(); }\n",
    )
    .expect("write b");
    let loaded = nexa_driver::load_program_str(
        "main.nx",
        "module main;\nuse a;\nfn main() -> i32 { print(a::value()); return 0; }\n",
        &dir,
        &[],
    );
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "42\n");
}

// ---------------------------------------------------------------------
// Standard library on the VM
// ---------------------------------------------------------------------

#[test]
fn stdlib_core_and_math_vm() {
    let stdout = run_vm(
        r#"
module main;
use std::core;
use std::math;

fn main() -> i32 {
    print(core::min_i64(3, 7));
    print(core::max_i64(3, 7));
    print(core::clamp_i64(99, 0, 10));
    print(core::min_f64(2.5, 1.5));
    print(core::max_f64(2.5, 1.5));
    core::assert(1 < 2, &"math broke");
    print(core::is_some_i64(&Some(1)));
    print(core::is_none_i64(&None));
    print(core::unwrap_or_i64(None, 9));
    print(core::is_ok_str(&Ok("x")));
    print(core::unwrap_or_str(Err("e"), "fallback"));
    print(math::abs_i64(-5));
    print(math::abs_f64(-2.5));
    print(math::sqrt(16.0));
    print(math::pow(2.0, 10.0));
    print(math::floor(3.7));
    print(math::ceil(3.2));
    print(math::PI > 3.14 && math::PI < 3.15);
    print(math::E > 2.71 && math::E < 2.72);
    print(math::is_nan(0.0 / 0.0));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "3\n7\n10\n1.5\n2.5\ntrue\ntrue\n9\ntrue\nfallback\n5\n2.5\n4\n1024\n3\n4\ntrue\ntrue\ntrue\n"
    );
}

#[test]
fn stdlib_strings_vm() {
    let stdout = run_vm(
        r#"
module main;
use std::strings;
use std::collections;

fn main() -> i32 {
    let text: String = "  Héllo, World  ";
    print(strings::len(&text));
    print(strings::trim(&text));
    print(strings::to_upper(&"aBc"));
    print(strings::to_lower(&"aBc"));
    print(strings::contains(&text, &"World"));
    print(strings::starts_with(&strings::trim(&text), &"Hé"));
    print(strings::ends_with(&strings::trim(&text), &"ld"));
    print(strings::substr(&"héllo", 1, 3));
    print(strings::substr(&"abc", 5, 2));
    match strings::char_at(&"héllo", 1) {
        Some(c) => print(c),
        None => print("none"),
    }
    match strings::char_at(&"abc", 9) {
        Some(c) => print(c),
        None => print("none"),
    }
    match strings::parse_int(&"-42") {
        Some(v) => print(v),
        None => print("none"),
    }
    match strings::parse_int(&"12x") {
        Some(v) => print(v),
        None => print("none"),
    }
    match strings::parse_int(&"99999999999999999999") {
        Some(v) => print(v),
        None => print("none"),
    }
    print(strings::to_string(-123));
    print(strings::float_to_string(2.5));
    print(strings::is_empty(&""));
    print(strings::repeat(&"ab", 3));
    print(strings::concat(&"foo", &"bar"));
    print(strings::equals(&"same", &"same"));
    let parts = strings::split(&"a,b,,c,", &",");
    print(collections::len_str(&parts));
    print(strings::join(&parts, &"|"));
    let whole = strings::split(&"abc", &"");
    print(collections::len_str(&whole));
    // String operators.
    var greeting: String = "hel";
    greeting += "lo";
    print(greeting + "!");
    print(greeting == "hello");
    print(greeting[1]);
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "16\nHéllo, World\nABC\nabc\ntrue\ntrue\ntrue\néll\n\né\nnone\n-42\nnone\nnone\n-123\n2.5\ntrue\nababab\nfoobar\ntrue\n5\na|b||c|\n1\nhello!\ntrue\ne\n"
    );
}

#[test]
fn stdlib_collections_vm() {
    let stdout = run_vm(
        r#"
module main;
use std::collections;
use std::core;

fn main() -> i32 {
    var values = collections::new_i64();
    collections::push_i64(&mut values, 5);
    collections::push_i64(&mut values, 3);
    collections::push_i64(&mut values, 9);
    collections::push_i64(&mut values, 3);
    print(collections::len_i64(&values));
    print(core::unwrap_or_i64(collections::get_i64(&values, 2), -1));
    print(core::is_none_i64(&collections::get_i64(&values, 99)));
    print(collections::set_i64(&mut values, 0, 1));
    print(collections::set_i64(&mut values, 99, 1));
    collections::sort_i64(&mut values);
    print(values[0]);
    print(values[3]);
    print(collections::sum_i64(&values));
    print(collections::contains_i64(&values, 9));
    print(core::unwrap_or_i64(collections::pop_i64(&mut values), -1));
    collections::reverse_i64(&mut values);
    print(values[0]);
    var empty = collections::new_i64();
    print(core::is_none_i64(&collections::pop_i64(&mut empty)));
    // Vector literal assigned to a Vector place.
    var literal: Vector<i64> = [10, 20, 30];
    print(collections::len_i64(&literal));
    literal[1] = 25;
    print(literal[1]);

    var names = collections::new_str();
    collections::push_str(&mut names, "ana");
    collections::push_str(&mut names, "bob");
    print(collections::len_str(&names));
    print(core::unwrap_or_str(collections::get_str(&names, 1), "?"));
    print(collections::contains_str(&names, &"ana"));
    print(collections::set_str(&mut names, 0, "amy"));
    print(core::unwrap_or_str(collections::pop_str(&mut names), "?"));
    print(core::unwrap_or_str(collections::pop_str(&mut names), "?"));
    print(core::is_none_str(&collections::pop_str(&mut names)));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "4\n9\ntrue\ntrue\nfalse\n1\n9\n16\ntrue\n9\n3\ntrue\n3\n25\n2\nbob\ntrue\ntrue\nbob\namy\ntrue\n"
    );
}

#[test]
fn stdlib_io_vm() {
    let source = r#"
module main;
use std::io;
use std::collections;
use std::core;

fn main() -> i32 {
    io::print(&"no-newline");
    io::println(&" then line");
    io::eprintln(&"to stderr");
    print(io::arg_count());
    print(io::arg(0));
    print(io::arg(99));
    let all = io::args();
    print(collections::len_str(&all));
    print(core::unwrap_or_str(collections::get_str(&all, 1), "?"));
    let first = io::read_line();
    print(first);
    let second = io::read_line();
    print(second);
    let eof = io::read_line();
    print(eof == "");
    return 0;
}
"#;
    let loaded = load(source);
    let config = VmConfig {
        args: vec!["alpha".to_owned(), "beta".to_owned()],
        stdin: Some(vec!["hello".to_owned(), "world".to_owned()]),
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(
        output.stdout,
        "no-newline then line\n2\nalpha\n\n2\nbeta\nhello\nworld\ntrue\n"
    );
    assert_eq!(output.stderr, "to stderr\n");
}

#[test]
fn stdlib_filesystem_vm() {
    let dir = temp_dir("fs-vm");
    let path = dir.join("data.txt");
    let source = format!(
        r#"
module main;
use std::filesystem;
use std::core;

fn main() -> i32 {{
    let path: String = "{}";
    print(filesystem::exists(&path));
    match filesystem::write_file(&path, &"file content\nsecond line") {{
        Ok(_) => print("written"),
        Err(message) => print(message),
    }}
    print(filesystem::exists(&path));
    match filesystem::read_file(&path) {{
        Ok(content) => print(content),
        Err(message) => print(message),
    }}
    let missing: String = "{}/missing.txt";
    print(core::is_err_str(&filesystem::read_file(&missing)));
    return 0;
}}
"#,
        escape_path_for_nexa_string(&path),
        escape_path_for_nexa_string(&dir)
    );
    assert_eq!(
        run_vm(&source),
        "false\nwritten\ntrue\nfile content\nsecond line\ntrue\n"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read back"),
        "file content\nsecond line"
    );
}

#[test]
fn stdlib_time_and_concurrency_vm() {
    let stdout = run_vm(
        r"
module main;
use std::time;
use std::concurrency;

task fn worker(id: i64) -> i64 {
    concurrency::yield_now();
    time::sleep_ms(5);
    return id * 14;
}

fn main() -> i32 {
    print(time::now_ms() > 0);
    let handle = spawn worker(3);
    print(await handle);
    let ch: Channel<i64> = channel();
    print(ch.send(11));
    print(ch.recv());
    ch.close();
    return 0;
}
",
    );
    assert_eq!(stdout, "true\n42\ntrue\n11\n");
}

// ---------------------------------------------------------------------
// Differential VM vs native
// ---------------------------------------------------------------------

#[test]
fn differential_strings_and_collections() {
    assert_differential(
        r#"
module main;
use std::strings;
use std::collections;
use std::core;

fn main() -> i32 {
    let text: String = "  Héllo, World  ";
    print(strings::len(&text));
    print(strings::trim(&text));
    print(strings::to_upper(&"aBc"));
    print(strings::substr(&"héllo", 1, 3));
    match strings::char_at(&"héllo", 1) {
        Some(c) => print(c),
        None => print("none"),
    }
    print(core::unwrap_or_i64(strings::parse_int(&"-42"), 0));
    print(strings::to_string(-123));
    print(strings::float_to_string(2.5));
    print(strings::repeat(&"ab", 3));
    let parts = strings::split(&"a,b,,c,", &",");
    print(strings::join(&parts, &"|"));
    var greeting: String = "hel";
    greeting += "lo";
    print(greeting + "!");
    print(greeting == "hello");
    print(greeting < "hellp");
    print(greeting[1]);

    var values = collections::new_i64();
    collections::push_i64(&mut values, 5);
    collections::push_i64(&mut values, 3);
    collections::push_i64(&mut values, 9);
    collections::sort_i64(&mut values);
    print(collections::sum_i64(&values));
    print(values[0] + values[2]);
    values[1] = 100;
    print(core::unwrap_or_i64(collections::pop_i64(&mut values), -1));
    var names = collections::new_str();
    collections::push_str(&mut names, "ana");
    collections::push_str(&mut names, "bob");
    print(core::unwrap_or_str(collections::get_str(&names, 1), "?"));
    print(collections::contains_str(&names, &"ana"));
    return 0;
}
"#,
        "16\nHéllo, World\nABC\néll\né\n-42\n-123\n2.5\nababab\na|b||c|\nhello!\ntrue\ntrue\ne\n17\n12\n9\nbob\ntrue\n",
    );
}

#[test]
fn differential_core_and_math() {
    assert_differential(
        r#"
module main;
use std::core;
use std::math;

fn main() -> i32 {
    print(core::clamp_i64(99, 0, 10));
    print(core::min_f64(2.5, 1.5));
    core::assert(2 > 1, &"no");
    print(math::abs_i64(-5));
    print(math::sqrt(16.0));
    print(math::pow(2.0, 10.0));
    print(math::floor(-3.2));
    print(math::ceil(-3.7));
    print(math::PI > 3.14 && math::PI < 3.15);
    return 0;
}
"#,
        "10\n1.5\n5\n4\n1024\n-4\n-3\ntrue\n",
    );
}

#[test]
fn differential_io_args_and_read_line() {
    let source = r#"
module main;
use std::io;
use std::collections;
use std::core;

fn main() -> i32 {
    print(io::arg_count());
    print(io::arg(0));
    let all = io::args();
    print(core::unwrap_or_str(collections::get_str(&all, 1), "?"));
    let line = io::read_line();
    io::println(&line);
    io::eprintln(&"err-line");
    return 0;
}
"#;
    let loaded = load(source);
    let config = VmConfig {
        args: vec!["alpha".to_owned(), "beta".to_owned()],
        stdin: Some(vec!["from-stdin".to_owned()]),
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "2\nalpha\nbeta\nfrom-stdin\n");
    assert_eq!(output.stderr, "err-line\n");
    if let Some((stdout, stderr, code)) = run_native(source, &["alpha", "beta"], "from-stdin\n") {
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, output.stdout);
        assert_eq!(stderr, output.stderr);
    }
}

#[test]
fn differential_filesystem() {
    // The path comes from argv so each target uses its own temp file
    // while running identical source.
    let source = r#"
module main;
use std::io;
use std::filesystem;
use std::core;

fn main() -> i32 {
    let path = io::arg(0);
    print(filesystem::exists(&path));
    match filesystem::write_file(&path, &"shared content") {
        Ok(_) => print("written"),
        Err(_) => print("write failed"),
    }
    print(filesystem::exists(&path));
    match filesystem::read_file(&path) {
        Ok(content) => print(content),
        Err(_) => print("read failed"),
    }
    let missing = path + ".missing";
    print(core::is_err_str(&filesystem::read_file(&missing)));
    return 0;
}
"#;
    let vm_path = temp_dir("fs-diff-vm").join("data.txt");
    let loaded = load(source);
    let config = VmConfig {
        args: vec![vm_path.display().to_string()],
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    let expected = "false\nwritten\ntrue\nshared content\ntrue\n";
    assert_eq!(output.stdout, expected);
    let native_path = temp_dir("fs-diff-native").join("data.txt");
    if let Some((stdout, stderr, code)) =
        run_native(source, &[&native_path.display().to_string()], "")
    {
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, expected);
    }
}

#[test]
fn native_enum_option_result() {
    assert_differential(
        r#"
module main;
use std::strings;

enum Shape {
    Circle(f64),
    Rect { w: i64, h: i64 },
    Point,
}

struct Holder {
    shape: Shape,
    label: String,
}

fn area(shape: &Shape) -> i64 {
    match *shape {
        Shape::Circle(r) => r as i64,
        Shape::Rect(w, h) => w * h,
        Shape::Point => 0,
    }
}

fn parse_or(text: &String) -> Result<i64, String> {
    match strings::parse_int(text) {
        Some(value) => Ok(value),
        None => Err("bad int"),
    }
}

fn double_parsed(text: &String) -> Result<i64, String> {
    let value = parse_or(text)?;
    return Ok(value * 2);
}

fn main() -> i32 {
    let holder = Holder { shape: Shape::Rect { w: 3, h: 4 }, label: "rect" };
    print(area(&holder.shape));
    print(holder.label);
    print(area(&Shape::Circle(9.0)));
    print(area(&Shape::Point));
    let maybe: Option<String> = Some("present");
    match maybe {
        Some(text) => print(text),
        None => print("absent"),
    }
    let nothing: Option<i64> = None;
    match nothing {
        Some(value) => print(value),
        None => print("absent"),
    }
    match double_parsed(&"21") {
        Ok(value) => print(value),
        Err(message) => print(message),
    }
    match double_parsed(&"nope") {
        Ok(value) => print(value),
        Err(message) => print(message),
    }
    let nested: Option<Result<i64, String>> = Some(Err("inner"));
    match nested {
        Some(Ok(value)) => print(value),
        Some(Err(message)) => print(message),
        None => print("absent"),
    }
    return 0;
}
"#,
        "12\nrect\n9\n0\npresent\nabsent\n42\nbad int\ninner\n",
    );
}

// ---------------------------------------------------------------------
// Networking (loopback)
// ---------------------------------------------------------------------

/// Start a one-shot echo server; returns its port and join handle.
fn echo_server() -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind echo server");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buffer = [0_u8; 4];
        stream.read_exact(&mut buffer).expect("read ping");
        assert_eq!(&buffer, b"ping");
        stream.write_all(b"pong").expect("write pong");
    });
    (port, handle)
}

fn networking_client_source(port: u16) -> String {
    format!(
        r#"
module main;
use std::networking;

fn main() -> i32 {{
    match networking::connect(&"127.0.0.1", {port}) {{
        Ok(stream) => {{
            match networking::send(&stream, &"ping") {{
                Ok(_) => print("sent"),
                Err(message) => print(message),
            }}
            match networking::recv(&stream, 64) {{
                Ok(data) => print(data),
                Err(message) => print(message),
            }}
            print(networking::close(&stream));
        }}
        Err(message) => print(message),
    }}
    return 0;
}}
"#
    )
}

#[test]
fn networking_loopback_vm() {
    let (port, server) = echo_server();
    let source = networking_client_source(port);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    let stdout = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("VM networking timed out");
    server.join().expect("echo server");
    assert_eq!(stdout, "sent\npong\ntrue\n");
}

#[test]
fn networking_loopback_native() {
    let (port, server) = echo_server();
    let source = networking_client_source(port);
    if let Some((stdout, stderr, code)) = run_native(&source, &[], "") {
        server.join().expect("echo server");
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "sent\npong\ntrue\n");
    } else {
        // No clang: unblock the server thread with a dummy
        // connection so the test process can exit cleanly.
        let _ = TcpStream::connect(("127.0.0.1", port));
        let _ = server.join();
    }
}

#[test]
fn networking_listen_accept_vm() {
    // Pick a free port, release it, then let the NEXA program listen
    // there while a Rust client retries connecting.
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let source = format!(
        r#"
module main;
use std::networking;

fn main() -> i32 {{
    match networking::listen({port}) {{
        Ok(listener) => {{
            print(networking::local_port(&listener) == {port});
            match networking::accept(&listener) {{
                Ok(stream) => {{
                    match networking::recv(&stream, 64) {{
                        Ok(data) => print(data),
                        Err(message) => print(message),
                    }}
                    match networking::send(&stream, &"ack") {{
                        Ok(_) => print("acked"),
                        Err(message) => print(message),
                    }}
                    networking::close(&stream);
                }}
                Err(message) => print(message),
            }}
            networking::close_listener(&listener);
        }}
        Err(message) => print(message),
    }}
    return 0;
}}
"#
    );
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    let mut client = None;
    for _ in 0..100 {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                client = Some(stream);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let mut client = client.expect("connect to NEXA listener");
    client.write_all(b"hello-nexa").expect("send to NEXA");
    let mut reply = [0_u8; 3];
    client.read_exact(&mut reply).expect("read ack");
    assert_eq!(&reply, b"ack");
    drop(client);
    let stdout = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("VM listen timed out");
    assert_eq!(stdout, "true\nhello-nexa\nacked\n");
}

#[test]
fn networking_connect_refused_is_err() {
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let source = format!(
        r#"
module main;
use std::networking;
use std::core;

fn main() -> i32 {{
    match networking::connect(&"127.0.0.1", {port}) {{
        Ok(_) => print("connected"),
        Err(_) => print("refused"),
    }}
    return 0;
}}
"#
    );
    assert_eq!(run_vm(&source), "refused\n");
    if let Some((stdout, stderr, code)) = run_native(&source, &[], "") {
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "refused\n");
    }
}

#[test]
fn stdlib_examples_run() {
    assert_eq!(
        run_vm(include_str!("../../../examples/stdlib/strings.nx")),
        "15\nHéllo, NEXA\nHéLLO, NEXA\ntrue\néll\n-42\n3\na | b | c\n"
    );
    assert_eq!(
        run_vm(include_str!("../../../examples/stdlib/collections.nx")),
        "17\n12\n9\ntrue\nbob\n"
    );
    let dir = temp_dir("example-fs");
    let path = dir.join("example.txt");
    let loaded = load(include_str!("../../../examples/stdlib/filesystem.nx"));
    let config = VmConfig {
        args: vec![path.display().to_string()],
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "written\ntrue\nwritten by NEXA stdlib\n");

    let loaded = load(include_str!("../../../examples/stdlib/io.nx"));
    let config = VmConfig {
        args: vec!["first".to_owned()],
        stdin: Some(vec!["nexa".to_owned()]),
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "1\nfirst\nname? hello, nexa\n");
}
