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

/// Compile and run natively; `None` when clang is unavailable. Runs
/// on Windows too (Win32 runtime shim), where clang appends `.exe`.
fn run_native(source: &str, args: &[&str], stdin: &str) -> Option<(String, String, i32)> {
    run_native_env(source, args, stdin, &[])
}

fn run_native_env(
    source: &str,
    args: &[&str],
    stdin: &str,
    env: &[(&str, &str)],
) -> Option<(String, String, i32)> {
    let dir = temp_dir("native");
    let loaded = nexa_driver::load_program_str("main.nx", source, &dir, &[]);
    let output = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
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
        .envs(env.iter().copied())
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
fn differential_stdlib_replace_sort_str_math_and_generic_core() {
    // v0.2.0 stdlib additions, identical on VM and native, with no
    // leaked native allocations (sort_str/reverse_str swap owned
    // string copies through set_str).
    let source = r#"
module main;
use std::strings;
use std::math;
use std::collections;
use std::core;
use std::io;

fn main() -> i32 {
    print(strings::replace(&"aaa", &"aa", &"b"));
    print(strings::replace(&"hello world", &"o", &"0"));
    print(strings::replace(&"abc", &"", &"x"));
    print(strings::replace(&"abc", &"z", &"x"));
    print(strings::contains(&"hello", &"ell"));
    print(strings::trim(&"  hi  "));
    print(math::abs_i64(-5));
    print(math::min_i64(3, 7));
    print(math::max_i64(3, 7));
    print(math::min_f64(2.5, 1.5));
    print(math::max_f64(2.5, 1.5));
    print(math::pow(2.0, 10.0));
    print(math::sqrt(16.0));
    print(math::pow_i64(2, 10));
    var names = collections::new_str();
    collections::push_str(&mut names, "bob");
    collections::push_str(&mut names, "ana");
    collections::push_str(&mut names, "cid");
    collections::push_str(&mut names, "ana");
    collections::sort_str(&mut names);
    print(strings::join(&names, &","));
    collections::reverse_str(&mut names);
    print(strings::join(&names, &","));
    print(collections::contains_str(&names, &"cid"));
    var values: Vector<i64> = [5, 3, 9];
    collections::sort_i64(&mut values);
    collections::reverse_i64(&mut values);
    print(values[0] + values[2]);
    print(collections::contains_i64(&values, 3));
    let some: Option<i64> = Some(3);
    let none: Option<String> = None;
    print(core::is_some(&some));
    print(core::is_none(&none));
    print(core::unwrap_or(some, 9));
    print(core::unwrap_or(none, "fallback"));
    print(io::read_line());
    return 0;
}
"#;
    let expected = "ba\nhell0 w0rld\nabc\nabc\ntrue\nhi\n5\n3\n7\n1.5\n2.5\n1024\n4\n1024\nana,ana,bob,cid\ncid,bob,ana,ana\ntrue\n12\ntrue\ntrue\ntrue\n3\nfallback\nfrom-stdin\n";
    let loaded = load(source);
    let config = VmConfig {
        stdin: Some(vec!["from-stdin".to_owned()]),
        ..VmConfig::default()
    };
    let output = nexa_driver::run_vm(&loaded, config)
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "from-stdin\n", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        assert!(
            stderr.contains("nexa-alloc-stats: live=0 "),
            "leaked native allocations: {stderr}"
        );
    }
}

#[test]
fn examples_calculator_guessing_game_word_count() {
    // Shipped examples run identically on VM and native; the
    // guessing game is deterministic for a given seed (42 -> 28).
    let calculator = include_str!("../../../examples/calculator.nx");
    let guessing = include_str!("../../../examples/guessing_game.nx");
    let word_count = include_str!("../../../examples/word_count.nx");

    let run_example =
        |source: &str, args: &[&str], stdin_lines: &[&str], stdin: &str, expected: &str| {
            let loaded = load(source);
            let config = VmConfig {
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                stdin: Some(stdin_lines.iter().map(|line| (*line).to_owned()).collect()),
                ..VmConfig::default()
            };
            let output = nexa_driver::run_vm(&loaded, config)
                .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
            assert_eq!(output.stdout, expected, "VM output");
            if let Some((stdout, stderr, code)) = run_native(source, args, stdin) {
                assert_eq!(code, 0, "native stderr: {stderr}");
                assert_eq!(stdout, expected, "native output");
            }
        };

    run_example(calculator, &["6", "*", "7"], &[], "", "42\n");
    run_example(calculator, &[], &["2 ^ 10"], "2 ^ 10\n", "1024\n");
    run_example(
        calculator,
        &["1", "/", "0"],
        &[],
        "",
        "error: division by zero\n",
    );
    run_example(
        guessing,
        &[],
        &["50", "10", "28"],
        "50\n10\n28\n",
        "I picked a number between 1 and 100. Guess it!\nToo high.\nToo low.\nCorrect! You needed 3 attempt(s).\n",
    );
    run_example(
        guessing,
        &["42"],
        &[],
        "",
        "I picked a number between 1 and 100. Guess it!\nGiving up? The number was 28.\n",
    );
    let dir = temp_dir("example-word-count");
    let path = dir.join("words.txt");
    std::fs::write(&path, "hello world\nsecond line\n").expect("write words file");
    let path_text = path.display().to_string();
    run_example(
        word_count,
        &[&path_text],
        &[],
        "",
        "lines: 2\nwords: 4\nchars: 24\n",
    );
    run_example(
        word_count,
        &[],
        &["hello world", "second line"],
        "hello world\nsecond line\n",
        "lines: 2\nwords: 4\nchars: 24\n",
    );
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

// ---------------------------------------------------------------------
// v0.2.0: native memory freeing (drop glue) and generics
// monomorphization. Differential tests run identical programs on the
// VM and native target; allocation-stats tests additionally require
// zero live registered allocations at native process exit.
// ---------------------------------------------------------------------

/// Parse `nexa-alloc-stats: live=N total=M` from native stderr.
fn alloc_stats(stderr: &str) -> (u64, u64) {
    let line = stderr
        .lines()
        .find(|line| line.starts_with("nexa-alloc-stats:"))
        .unwrap_or_else(|| panic!("no allocation stats in stderr: {stderr}"));
    let mut live_count = None;
    let mut total = None;
    for field in line.split_whitespace() {
        if let Some(value) = field.strip_prefix("live=") {
            live_count = value.parse().ok();
        }
        if let Some(value) = field.strip_prefix("total=") {
            total = value.parse().ok();
        }
    }
    (live_count.expect("live count"), total.expect("total count"))
}

#[test]
fn native_loop_allocations_are_freed() {
    // 20k iterations allocating strings and Vector<String>: with drop
    // glue every allocation is freed at scope exit, so the live
    // count at exit is zero despite hundreds of thousands allocated.
    let source = r#"
module main;
use std::collections;
fn make() -> String { return "item-" + "x"; }
fn main() -> i32 {
    var i: i64 = 0;
    var total: i64 = 0;
    while i < 20000 {
        var s = make() + make();
        s = s + "y";
        var v = collections::new_str();
        collections::push_str(&mut v, s);
        collections::push_str(&mut v, make());
        total += collections::len_str(&v);
        i += 1;
    }
    print(total);
    return 0;
}
"#;
    assert_eq!(run_vm(source), "40000\n");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, "40000\n");
        let (live, total) = alloc_stats(&stderr);
        assert!(total > 100_000, "expected many allocations, got {total}");
        assert_eq!(live, 0, "allocations leaked: {stderr}");
    }
}

#[test]
fn native_nested_structures_drop_recursively() {
    let source = r#"
module main;
use std::collections;
use std::strings;
struct Person { name: String, tags: Vector<String> }
enum Wrap { Text(String), Pair(Person, String), Empty }
fn main() -> i32 {
    var p = Person { name: "an" + "a", tags: collections::new_str() };
    collections::push_str(&mut p.tags, "t" + "1");
    collections::push_str(&mut p.tags, "t2");
    p.name = "bo" + "b";
    print(strings::len(&p.name));
    var w = Wrap::Pair(p, "end" + "!");
    match w {
        Text(t) => print(t),
        Pair(person, tail) => {
            print(person.name);
            print(tail);
            for tag in person.tags {
                print(tag);
            }
        }
        Empty => print("empty"),
    }
    var arr: [String; 3] = ["a" + "1", "b2", "c" + "3"];
    arr[1] = "B" + "2";
    for item in arr {
        print(item);
    }
    let opt: Option<String> = Some("opt" + "ion");
    match opt {
        Some(v) => print(v),
        None => print("none"),
    }
    let res: Result<String, String> = Err("err" + "or");
    match res {
        Ok(v) => print(v),
        Err(e) => print(e),
    }
    return 0;
}
"#;
    let expected = "3\nbob\nend!\nt1\nt2\na1\nB2\nc3\noption\nerror\n";
    assert_eq!(run_vm(source), expected);
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected);
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn native_early_return_break_continue_free_locals() {
    let source = r#"
module main;
use std::collections;
fn early(flag: bool) -> String {
    var s = "a" + "b";
    var v = collections::new_str();
    collections::push_str(&mut v, "x" + "y");
    if flag {
        return s;
    }
    return "z" + "w";
}
fn main() -> i32 {
    print(early(true));
    print(early(false));
    var i: i64 = 0;
    while i < 10 {
        var s = "iter" + "ation";
        if i == 3 {
            i += 1;
            continue;
        }
        if i == 5 {
            break;
        }
        print(s);
        i += 1;
    }
    return 0;
}
"#;
    let expected = "ab\nzw\niteration\niteration\niteration\niteration\n";
    assert_eq!(run_vm(source), expected);
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected);
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn native_reassignment_and_discarded_temps_free_old_values() {
    let source = r#"
module main;
use std::collections;
use std::strings;
struct Pair { a: String, b: String }
fn make() -> String { return "ma" + "de"; }
fn consume(s: String) -> i64 { return strings::len(&s); }
fn main() -> i32 {
    var i: i64 = 0;
    var total: i64 = 0;
    while i < 5000 {
        make();
        make() + make();
        total += consume(make() + "x");
        var s = make();
        if i == 2500 {
            s = make() + "y";
        }
        total += strings::len(&s);
        var v = collections::new_str();
        collections::push_str(&mut v, make());
        collections::push_str(&mut v, "lit");
        collections::set_str(&mut v, 0, make() + "z");
        match collections::pop_str(&mut v) {
            Some(popped) => total += strings::len(&popped),
            None => total += 0,
        }
        for item in v {
            total += strings::len(&item);
        }
        i += 1;
    }
    print(total);
    var a = "first" + "!";
    var b = "second" + "!";
    var tmp = a;
    a = b;
    b = tmp;
    a = a;
    print(a);
    print(b);
    var p = Pair { a: "A" + "1", b: "B" + "2" };
    p.a = p.b;
    print(p.a);
    var v2 = collections::new_str();
    collections::push_str(&mut v2, "one" + "1");
    collections::push_str(&mut v2, "two" + "2");
    v2[0] = v2[1];
    print(v2[0]);
    return 0;
}
"#;
    let expected = "85001\nsecond!\nfirst!\nB2\ntwo2\n";
    assert_eq!(run_vm(source), expected);
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected);
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn native_conditional_move_then_drop_is_safe() {
    let source = r#"
module main;
use std::strings;
fn main() -> i32 {
    var i: i64 = 0;
    var total: i64 = 0;
    while i < 1000 {
        var s = "cond" + "move";
        if i % 2 == 0 {
            var taken = s;
            total += strings::len(&taken);
        }
        i += 1;
    }
    print(total);
    return 0;
}
"#;
    assert_differential(source, "4000\n");
    if let Some((_, stderr, code)) = run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")]) {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn native_channel_and_task_values_are_freed() {
    // Queued channel elements drop with the last channel reference;
    // a send on a closed channel drops the unsent value; an
    // un-awaited task handle drop releases its result. The sleep
    // lets the detached task finish before process exit so the
    // allocation counter can observe the release.
    let source = r#"
module main;
task fn worker(msg: String) -> String {
    var local = msg + "!";
    return local;
}
fn main() -> i32 {
    let ch: Channel<String> = channel();
    let ch2 = ch.clone();
    ch.send("queued" + "1");
    ch2.send("queued2");
    print(ch.recv());
    ch.close();
    print(ch.send("lost" + "value"));
    let h = spawn worker("hel" + "lo");
    print(await h);
    let h2 = spawn worker("drop" + "me");
    print("spawned");
    sleep_ms(200);
    return 0;
}
"#;
    let expected = "queued1\nfalse\nhello!\nspawned\n";
    assert_eq!(run_vm(source), expected);
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected);
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn generics_multiple_instantiations_differential() {
    let source = r#"
module main;
struct Box<T> { value: T }
enum Maybe<T> { Just(T), Nothing }
fn identity<T>(value: T) -> T { return value; }
fn wrap<T>(value: T) -> Box<T> { return Box { value: value }; }
fn unwrap<T>(boxed: Box<T>) -> T { return boxed.value; }
fn twice<T>(value: T) -> T { return identity(identity(value)); }
fn first<A, B>(a: A, b: B) -> A { return a; }
task fn echo<T>(value: T) -> T { return value; }
impl<T> Box<T> {
    fn get(self: Self) -> T { return self.value; }
    fn map<U>(self: Self, other: U) -> U { return other; }
}
fn main() -> i32 {
    print(identity(42));
    print(identity("text" + "!"));
    print(identity(true));
    print(identity(2.5));
    print(unwrap(wrap(7)));
    print(unwrap(wrap("boxed" + "str")));
    print(twice(9));
    print(first("a" + "b", 3));
    print(first(5, "ignored" + "x"));
    let b = wrap(11);
    print(b.get());
    let c = wrap("hi" + "!");
    print(c.get());
    let c2 = wrap(5);
    print(c2.map(123));
    let m: Maybe<String> = Maybe::Just("maybe" + "!");
    match m {
        Just(v) => print(v),
        Nothing => print("nothing"),
    }
    let n: Maybe<i64> = Maybe::Nothing;
    match n {
        Just(v) => print(v),
        Nothing => print("nothing"),
    }
    let h = spawn echo("task" + "gen");
    print(await h);
    let f: fn(i64) -> i64 = identity;
    print(f(33));
    return 0;
}
"#;
    let expected =
        "42\ntext!\ntrue\n2.5\n7\nboxedstr\n9\nab\n5\n11\nhi!\n123\nmaybe!\nnothing\ntaskgen\n33\n";
    assert_eq!(run_vm(source), expected);
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected);
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn generics_recursive_same_type_differential() {
    let source = r#"
module main;
fn countdown<T>(value: T, n: i64) -> T {
    if n <= 0 {
        return value;
    }
    return countdown(value, n - 1);
}
fn main() -> i32 {
    print(countdown("deep" + "!", 100));
    print(countdown(42, 3));
    return 0;
}
"#;
    assert_differential(source, "deep!\n42\n");
}

#[test]
fn generics_expanding_recursion_is_nx0501() {
    let source = r"
module main;
fn grow<T>(value: T) -> i64 {
    return grow([value]);
}
fn main() -> i32 {
    print(grow(1));
    return 0;
}
";
    let loaded = load(source);
    let diagnostics = diagnostics_text(&loaded);
    assert!(
        diagnostics.contains("NX0501"),
        "expected NX0501, got: {diagnostics}"
    );
}

#[test]
fn generics_unused_definitions_do_not_break_backends() {
    let source = r"
module main;
struct Unused<T> { value: T }
enum UnusedEnum<T> { One(T), None }
fn unused<T>(value: T) -> T { return value; }
fn main() -> i32 {
    print(1);
    return 0;
}
";
    assert_differential(source, "1\n");
}

#[test]
fn generics_imported_from_sibling_module_differential() {
    let dir = temp_dir("generic-sibling");
    std::fs::write(
        dir.join("helper.nx"),
        r"
module helper;

pub struct Box<T> {
    pub value: T,
}

pub fn identity<T>(value: T) -> T {
    return value;
}

pub fn wrap<T>(value: T) -> Box<T> {
    return Box { value: value };
}
",
    )
    .expect("write helper");
    let main_source = r#"
module main;
use helper;

fn main() -> i32 {
    print(helper::identity(42));
    print(helper::identity("from" + "helper"));
    let boxed = helper::wrap("boxed" + "!");
    print(boxed.value);
    return 0;
}
"#;
    std::fs::write(dir.join("main.nx"), main_source).expect("write main");
    let loaded = nexa_driver::load_program(&dir.join("main.nx"), &[]);
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "42\nfromhelper\nboxed!\n");
    if Command::new("clang").arg("--version").output().is_ok() {
        let exe = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        let options = CompileOptions {
            output: exe.clone(),
            ..CompileOptions::default()
        };
        nexa_driver::compile_native(&loaded, &options)
            .unwrap_or_else(|e| panic!("native compile failed: {e:?}"));
        let run = Command::new(&exe)
            .env("NEXA_ALLOC_STATS", "1")
            .output()
            .expect("run native program");
        assert!(
            run.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "42\nfromhelper\nboxed!\n"
        );
        assert_eq!(
            alloc_stats(&String::from_utf8_lossy(&run.stderr)).0,
            0,
            "leaked"
        );
    }
}

// ---------------------------------------------------------------------
// String/reference equality parity: native `&String == &String` used
// to compare addresses while the VM compared contents. Reference
// equality now compares pointees on both targets; aggregate
// equality (owned or through a reference) stays NX0501 natively.
// ---------------------------------------------------------------------

#[test]
fn string_equality_owned_borrowed_literal_differential() {
    let source = r#"
module main;
fn eq_ref(a: &String, b: &String) -> bool { return a == b; }
fn ne_ref(a: &String, b: &String) -> bool { return a != b; }
fn eq_generic<T>(a: &T, b: &T) -> bool { return a == b; }
fn main() -> i32 {
    var a: String = "he" + "llo";
    var b: String = "hel" + "lo";
    let c: String = "world";
    let empty1: String = "";
    let empty2: String = "" + "";
    // Owned / literal combinations.
    print(a == b);
    print(a == "hello");
    print("hello" == a);
    print("hello" == "hello");
    print(a != c);
    print(a == c);
    // Borrowed combinations: distinct allocations, equal contents.
    print(&a == &b);
    print(&a == &"hello");
    print(&"hello" == &a);
    print(&"hello" == &"hello");
    print(&mut a == &mut b);
    print(&a != &c);
    print(&a == &c);
    print(eq_ref(&a, &b));
    print(ne_ref(&a, &c));
    print(eq_generic(&a, &b));
    print(eq_generic(&"x", &"x"));
    // Nested references and dereference combinations.
    let ra: &String = &a;
    let rb: &String = &b;
    print(&ra == &rb);
    print(*&a == b);
    print(a == *&b);
    print(*ra == *rb);
    // Empty strings.
    print(&empty1 == &empty2);
    print(&empty1 != &a);
    return 0;
}
"#;
    let expected = "true\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        assert_eq!(alloc_stats(&stderr).0, 0, "leaked: {stderr}");
    }
}

#[test]
fn reference_equality_scalars_differential() {
    // The same parity bug applied to every reference type: the VM
    // dereferences, so `&x == &y` is pointee equality, not identity.
    let source = r"
module main;
fn main() -> i32 {
    var x: i64 = 42;
    var y: i64 = 42;
    var z: i64 = 43;
    print(&x == &y);
    print(&x != &z);
    print(&x == &z);
    var t: bool = true;
    var u: bool = true;
    print(&t == &u);
    var ch1: char = 'x';
    var ch2: char = 'x';
    print(&ch1 == &ch2);
    var f: f64 = 1.5;
    var g: f64 = 1.5;
    var h: f64 = 2.5;
    print(&f == &g);
    print(&f != &h);
    let rx: &i64 = &x;
    let ry: &i64 = &y;
    print(&rx == &ry);
    return 0;
}
";
    assert_differential(source, "true\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\ntrue\n");
}

#[test]
fn aggregate_equality_structural_both_targets() {
    // v0.5: native structural equality matches the VM deep
    // comparison (owned and through a reference alike), replacing
    // the old NX0501 refusal.
    let cases = [
        // Owned struct equality.
        r#"
module main;
struct P { x: i64, s: String }
fn main() -> i32 {
    let p: P = P { x: 1, s: "a" };
    let q: P = P { x: 1, s: "a" };
    print(p == q);
    print(p != q);
    return 0;
}
"#,
        // Borrowed struct equality.
        r#"
module main;
struct P { x: i64, s: String }
fn main() -> i32 {
    let p: P = P { x: 1, s: "a" };
    let q: P = P { x: 1, s: "a" };
    print(&p == &q);
    print(p.s);
    return 0;
}
"#,
        // Borrowed Vector / Option / array equality.
        r"
module main;
fn main() -> i32 {
    var v: Vector<i64> = [1, 2];
    var w: Vector<i64> = [1, 2];
    print(&v == &w);
    return 0;
}
",
        r"
module main;
fn main() -> i32 {
    let a: Option<i64> = Some(1);
    let b: Option<i64> = Some(1);
    print(&a == &b);
    return 0;
}
",
        r"
module main;
fn main() -> i32 {
    var a: [i64; 2] = [1, 2];
    var b: [i64; 2] = [1, 2];
    print(&a == &b);
    return 0;
}
",
    ];
    let expected = ["true\nfalse\n", "true\na\n", "true\n", "true\n", "true\n"];
    for (source, expected) in cases.iter().zip(expected) {
        assert_differential(source, expected);
    }
}

// ---------------------------------------------------------------------
// v0.3.0: f-string interpolation, match guards, stored ranges,
// stricter `?`, std::json and std::http.
// ---------------------------------------------------------------------

#[test]
fn differential_v03_language_features() {
    let source = include_str!("../../../examples/interpolation_guards.nx");
    let expected = "hello NEXA, version 0.3, braces {{}}\n\
                    NEXA\n\
                    sum 1..=4 = 10\n\
                    compute = 15\n\
                    positive 42\n\
                    big\n\
                    missing\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
}

#[test]
fn differential_json_stdlib() {
    let source = r#"
module main;
use std::collections;
use std::core;
use std::json;
use std::strings;

fn main() -> i32 {
    let doc = "{\"name\": \"Yassin\", \"age\": 30, \"score\": 9.5, \"admin\": true, \"nested\": {\"x\": [1, null]}}";
    print(json::is_valid(&doc));
    print(core::unwrap_or_str(json::get_string(&doc, &"name"), "?"));
    print(core::unwrap_or_i64(json::get_int(&doc, &"age"), -1));
    match json::get_float(&doc, &"score") {
        Some(v) => print(v),
        None => print("none"),
    }
    print(json::has_key(&doc, &"nested"));
    print(json::has_key(&doc, &"missing"));
    print(json::quote(&"a\"b\nc"));
    match json::parse_string_array(&"[\"x\", \"\\u0041\"]") {
        Some(values) => print(core::unwrap_or_str(collections::get_str(&values, 1), "?")),
        None => print("none"),
    }
    print(json::is_valid(&"[01]"));
    print(json::is_valid(&"{\"a\":1,}"));
    print(json::is_valid(&"\"\\ud800\""));
    match strings::parse_float(&"-2.5e2") {
        Some(v) => print(v),
        None => print("none"),
    }
    match strings::parse_float(&"1.2.3") {
        Some(v) => print(v),
        None => print("none"),
    }
    print(strings::uint_to_string(18446744073709551615u64));
    return 0;
}
"#;
    assert_differential(
        source,
        "true\nYassin\n30\n9.5\ntrue\nfalse\n\"a\\\"b\\nc\"\nA\nfalse\nfalse\nfalse\n-250\nnone\n18446744073709551615\n",
    );
    assert_differential(
        include_str!("../../../examples/stdlib/json.nx"),
        "true\nYassin\n30\ntrue\n{\"lang\":\"NEXA\",\"version\":\"0.3.0\"}\n6\ninvalid JSON at character 11: expected a JSON value\n",
    );
}

fn http_server(requests: usize) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http server");
    let port = listener.local_addr().expect("http addr").port();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().expect("accept http");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = stream.read(&mut buffer).expect("read http request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            seen.push(String::from_utf8_lossy(&request).into_owned());
            stream
                .write_all(
                    b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 10\r\n\r\nhello-http",
                )
                .expect("write http response");
        }
        seen
    });
    (port, server)
}

fn http_client_source(port: u16) -> String {
    format!(
        r#"
module main;
use std::http;

fn main() -> i32 {{
    match http::get(&"127.0.0.1", {port}, &"/hello") {{
        Ok(response) => print(f"{{response.status}} {{response.body}}"),
        Err(message) => print(message),
    }}
    return 0;
}}
"#
    )
}

#[test]
fn http_get_loopback_vm_and_native() {
    let (port, server) = http_server(1);
    let source = http_client_source(port);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    let stdout = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("VM http timed out");
    let requests = server.join().expect("http server");
    assert_eq!(stdout, "200 hello-http\n");
    assert!(
        requests[0].starts_with("GET /hello HTTP/1.1\r\n"),
        "{:?}",
        requests[0]
    );
    assert!(
        requests[0].contains("\r\nUser-Agent: nexa-http\r\n"),
        "{:?}",
        requests[0]
    );

    let (port, server) = http_server(1);
    let source = http_client_source(port);
    if let Some((stdout, stderr, code)) = run_native(&source, &[], "") {
        let requests = server.join().expect("http server");
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "200 hello-http\n");
        assert!(requests[0].starts_with("GET /hello HTTP/1.1\r\n"));
        assert!(requests[0].contains("\r\nUser-Agent: nexa-http\r\n"));
    } else {
        let _ = TcpStream::connect(("127.0.0.1", port));
        let _ = server.join();
    }
}

// ---------------------------------------------------------------------
// std::gui (localhost web UI served by NEXA itself)
// ---------------------------------------------------------------------

fn gui_source(port: u16) -> String {
    format!(
        r#"
module main;
use std::gui;
use std::strings;

fn main() -> i32 {{
    var app = gui::new(&"Counter");
    gui::label(&mut app, &"status", &"ready");
    gui::counter(&mut app, &"count", &"Count", 0);
    gui::text_input(&mut app, &"name", &"Name", &"");
    gui::button(&mut app, &"add", &"Add");
    gui::list(&mut app, &"names", &"Names");
    match gui::serve_n(&mut app, {port}, 2, |app, event| {{
        if event.id == "add" {{
            let name = strings::trim(&gui::value(app, &"name"));
            if strings::len(&name) > 0 {{
                gui::add_item(app, &"names", &name);
                gui::set_value(app, &"name", &"");
            }}
        }}
        let n = gui::number(app, &"count");
        gui::set_text(app, &"status", &f"count={{n}}");
    }}) {{
        Ok(_) => print("served"),
        Err(message) => print(message),
    }}
    print(gui::number(&app, &"count"));
    print(gui::value(&app, &"names"));
    return 0;
}}
"#
    )
}

/// One raw HTTP request to the gui server, retrying the connect
/// until the NEXA program is listening. Returns the whole response.
fn gui_request(port: u16, request: &str) -> String {
    let mut client = None;
    for _ in 0..1200 {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                client = Some(stream);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let mut client = client.expect("connect to gui server");
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    client.write_all(request.as_bytes()).expect("send request");
    let mut response = String::new();
    client
        .read_to_string(&mut response)
        .expect("read gui response");
    response
}

fn gui_post_event(port: u16, body: &str) -> String {
    gui_request(
        port,
        &format!(
            "POST /event HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        ),
    )
}

/// Drive one gui server through page, state and two events; the
/// second event ends `serve_n`, so the program then prints and
/// exits. Returns the responses for assertion by the caller.
fn gui_drive(port: u16) -> (String, String, String, String) {
    let page = gui_request(
        port,
        "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    let state = gui_request(
        port,
        "GET /state HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    let inc = gui_post_event(port, r#"{"id":"count","value":"inc","inputs":{}}"#);
    let add = gui_post_event(
        port,
        r#"{"id":"add","value":"","inputs":{"name":"Yassin"}}"#,
    );
    (page, state, inc, add)
}

fn gui_assert_responses(page: &str, state: &str, inc: &str, add: &str) {
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    assert!(page.contains("text/html"), "{page}");
    assert!(page.contains("fetch('/event'"), "{page}");
    assert!(
        state.contains(r#""kind":"counter","id":"count""#),
        "{state}"
    );
    assert!(state.contains(r#""number":0"#), "{state}");
    assert!(inc.contains(r#""number":1"#), "{inc}");
    assert!(inc.contains(r#""text":"count=1""#), "{inc}");
    assert!(add.contains(r#""kind":"list","id":"names""#), "{add}");
    assert!(add.contains(r#""value":"Yassin""#), "{add}");
}

#[test]
fn gui_counter_loopback_vm() {
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let source = gui_source(port);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    let (page, state, inc, add) = gui_drive(port);
    gui_assert_responses(&page, &state, &inc, &add);
    let stdout = receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("VM gui timed out");
    assert!(stdout.contains("served\n1\nYassin\n"), "{stdout}");
}

#[test]
fn gui_counter_loopback_native() {
    if Command::new("clang").arg("--version").output().is_err() {
        eprintln!("skipping native gui: clang unavailable");
        return;
    }
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let source = gui_source(port);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_native(&source, &[], ""));
    });
    let (page, state, inc, add) = gui_drive(port);
    gui_assert_responses(&page, &state, &inc, &add);
    let (stdout, stderr, code) = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("native gui timed out")
        .expect("clang checked above");
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("served\n1\nYassin\n"), "{stdout}");
}

#[test]
fn differential_closures_basic() {
    let source = r#"
module main;

struct Holder {
    f: fn(i64) -> i64,
}

fn apply(f: fn(i64) -> i64, x: i64) -> i64 {
    return f(x);
}

fn double(x: i64) -> i64 {
    return x * 2;
}

fn main() -> i32 {
    let base = 10;
    let add = |x: i64| x + base;
    print(add(5));
    print(base);
    var count = 0;
    let bump = |step: i64| -> i64 {
        count += step;
        return count;
    };
    print(bump(1));
    print(bump(2));
    print(apply(|x| x * 3, 7));
    print(apply(double, 21));
    let holder = Holder { f: |x| x - 1 };
    print((holder.f)(10));
    var fns: Vector<fn(i64) -> i64> = [|x| x + 100, double];
    print((fns[0])(1));
    print((fns[1])(2));
    let greeting = "hi";
    let greet = |name: &String| greeting + " " + *name;
    print(greet(&"nexa"));
    print((|x: i64| x + 1)(41));
    return 0;
}
"#;
    let expected = "15\n10\n1\n3\n21\n42\n9\n101\n4\nhi nexa\n42\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
}

#[test]
fn differential_closures_example() {
    let source = include_str!("../../../examples/closures.nx");
    let expected =
        "15\n10\n1\n2\n0\n21\n42\n42\nhello nexa\n101\n4\n28\n1\nbanana\npear!\n3\n10\nbanana\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
}

#[test]
fn differential_generic_vectors_and_comparisons() {
    let source = r#"
module main;
use std::collections;
use std::core;

struct Point {
    x: i64,
    label: String,
}

fn main() -> i32 {
    var floats: Vector<f64> = [1.5, 0.5];
    collections::push(&mut floats, 2.5);
    collections::sort(&mut floats);
    print(floats[0]);
    print(floats[2]);
    match collections::pop(&mut floats) {
        Some(v) => print(v),
        None => print("none"),
    }
    var points: Vector<Point> = [
        Point { x: 2, label: "b" },
        Point { x: 1, label: "a" },
    ];
    collections::sort_by(&mut points, |a, b| a.x < b.x);
    print(&points[0].label);
    let labels = collections::map(&points, |p| p.label + "!");
    print(&labels[1]);
    let kept = collections::filter_owned(points, |p| p.x > 1);
    print(collections::len(&kept));
    var nested: Vector<Vector<i64>> = [[1, 2], [3]];
    collections::push(&mut nested[0], 9);
    print(nested[0][2]);
    var words: Vector<String> = ["pear", "fig"];
    print(collections::contains(&words, &"fig"));
    collections::reverse(&mut words);
    print(&words[0]);
    print(collections::fold_str(&words, "", |acc, w| acc + *w + ","));
    print(core::min('b', 'a'));
    print(core::clamp(2.5, 0.0, 2.0));
    print(core::max("apple", "banana"));
    var units: Vector<Unit> = [(), ()];
    collections::push(&mut units, ());
    print(collections::len(&units));
    return 0;
}
"#;
    let expected = "0.5\n2.5\n2.5\na\nb!\n1\n9\ntrue\nfig\nfig,pear,\na\n2\nbanana\n3\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
}

#[test]
fn closure_and_bound_diagnostics() {
    // Moved capture used afterwards.
    let loaded = load(
        "module main;
         fn main() -> i32 {
             let text = \"hi\";
             let g = || text + \"!\";
             print(text);
             print(g());
             return 0;
         }",
    );
    assert!(
        diagnostics_text(&loaded).contains("NX0301"),
        "{}",
        diagnostics_text(&loaded)
    );
    // Unsatisfied Ord bound at a call site.
    let loaded = load(
        "module main;
         use std::core;
         struct Pair { x: i64 }
         fn main() -> i32 {
             let p = core::min(Pair { x: 1 }, Pair { x: 2 });
             print(p.x);
             return 0;
         }",
    );
    assert!(
        diagnostics_text(&loaded).contains("NX0229"),
        "{}",
        diagnostics_text(&loaded)
    );
}

// ---------------------------------------------------------------------
// v0.5 core language: const String globals, native aggregate
// equality, static trait bounds, structured-concurrency timeouts.
// ---------------------------------------------------------------------

#[test]
fn differential_const_string_globals() {
    // The const value never appears as a literal in a function body:
    // native codegen must still emit its string global (this used to
    // fail at link time with an undefined @.str symbol). Chains and
    // concatenation in const initializers agree on both targets.
    let source = r#"
module main;
const GREETING: String = "hello const xyz";
const ALIAS: String = GREETING;
const JOINED: String = "x" + "y";
const EMPTY: String = "";
fn main() -> i32 {
    print(GREETING);
    print(ALIAS);
    print(JOINED);
    print(EMPTY == "");
    var s: String = GREETING;
    s = s + "!";
    print(s);
    print(GREETING == "hello const xyz");
    return 0;
}
"#;
    assert_eq!(
        run_vm(source),
        "hello const xyz\nhello const xyz\nxy\ntrue\nhello const xyz!\ntrue\n"
    );
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(
            stdout,
            "hello const xyz\nhello const xyz\nxy\ntrue\nhello const xyz!\ntrue\n"
        );
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
    // Cyclic const initializers are a semantic error, not a backend
    // failure.
    let loaded = load(
        "module main;
         const A: i64 = B;
         const B: i64 = A;
         fn main() -> i32 { print(A); return 0; }",
    );
    assert!(
        diagnostics_text(&loaded).contains("NX0216"),
        "{}",
        diagnostics_text(&loaded)
    );
}

#[test]
fn differential_aggregate_equality_deep() {
    let source = r#"
module main;
use std::collections;
struct Person { name: String, tags: Vector<String>, score: f64 }
enum Shape { Circle(f64), Rect(f64, f64), Unit }
struct Node { name: String, kids: Vector<Node> }
fn make() -> Person {
    var tags: Vector<String> = ["a", "b"];
    return Person { name: "ana", tags: tags, score: 1.5 };
}
fn same<T: Eq>(a: &T, b: &T) -> bool { return a == b; }
fn main() -> i32 {
    let p = make();
    let q = make();
    print(p == q);
    print(p != q);
    print(make() == make());
    print(same(&p, &q));
    print(Shape::Circle(1.0) == Shape::Circle(1.0));
    print(Shape::Circle(1.0) == Shape::Rect(1.0, 1.0));
    print(Shape::Unit == Shape::Unit);
    var inner: Vector<i64> = [1, 2];
    let some_a: Option<Vector<i64>> = Some(inner);
    var inner2: Vector<i64> = [1, 2];
    let some_b: Option<Vector<i64>> = Some(inner2);
    print(some_a == some_b);
    let none_a: Option<Vector<i64>> = None;
    print(some_a == none_a);
    let ok_a: Result<i64, String> = Ok(3);
    let ok_b: Result<i64, String> = Ok(3);
    let err_a: Result<i64, String> = Err("no");
    print(ok_a == ok_b);
    print(ok_a == err_a);
    var nested_a: Vector<Vector<String>> = [["x"], ["y", "z"]];
    var nested_b: Vector<Vector<String>> = [["x"], ["y", "z"]];
    print(nested_a == nested_b);
    var people: Vector<Person> = [make()];
    print(collections::contains(&people, &q));
    var kids: Vector<Node> = [Node { name: "kid", kids: [] }];
    let tree_a = Node { name: "root", kids: kids };
    var kids2: Vector<Node> = [Node { name: "kid", kids: [] }];
    let tree_b = Node { name: "root", kids: kids2 };
    print(tree_a == tree_b);
    // Float semantics match the VM: NaN is unequal (even to
    // itself), -0.0 equals 0.0.
    let nan_a = Person { name: "n", tags: [], score: 0.0 / 0.0 };
    let nan_b = Person { name: "n", tags: [], score: 0.0 / 0.0 };
    print(nan_a == nan_b);
    print(nan_a == nan_a);
    let neg = Person { name: "n", tags: [], score: -0.0 };
    let pos = Person { name: "n", tags: [], score: 0.0 };
    print(neg == pos);
    // Operands stay owned after comparison (no double-free): both
    // values are still usable and drop cleanly at scope exit.
    print(p.name);
    print(q.tags[1]);
    var i: i64 = 0;
    var equal_count: i64 = 0;
    while i < 100 {
        if make() == make() { equal_count += 1; }
        i += 1;
    }
    print(equal_count);
    return 0;
}
"#;
    let expected = "true\nfalse\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\nana\nb\n100\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) =
        run_native_env(source, &[], "", &[("NEXA_ALLOC_STATS", "1")])
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
        let (live, _) = alloc_stats(&stderr);
        assert_eq!(live, 0, "leaked native allocations: {stderr}");
    }
}

#[test]
fn differential_traits_static_bounds() {
    let source = r#"
module main;
struct Circle { radius: f64 }
struct Square { side: f64 }
struct Box<T> { value: T }
trait Area { fn area(self: &Self) -> f64; }
trait Named { fn label(self: &Self) -> String; }
trait Describe { fn describe(self: &Self) -> String; }
trait Counter {
    fn bump(self: &mut Self) -> i64;
    fn clone_it(self: &Self) -> Self;
}
struct Count { n: i64 }
impl Area for Circle { fn area(self: &Self) -> f64 { return self.radius * self.radius; } }
impl Area for Square { fn area(self: &Self) -> f64 { return self.side * self.side; } }
impl Named for Circle { fn label(self: &Self) -> String { return "circle"; } }
impl Named for Square { fn label(self: &Self) -> String { return "square"; } }
impl Area for i64 { fn area(self: &Self) -> f64 { return *self as f64; } }
impl<T> Describe for Box<T> { fn describe(self: &Self) -> String { return "boxed"; } }
impl Counter for Count {
    fn bump(self: &mut Self) -> i64 { self.n = self.n + 1; return self.n; }
    fn clone_it(self: &Self) -> Self { return Count { n: self.n }; }
}
fn show<T: Area>(x: &T) -> f64 { return x.area(); }
fn describe<T: Area + Named>(x: &T) -> String { return x.label(); }
fn forward<T: Area>(x: &T) -> f64 { return show(x); }
fn describe_box<T: Describe>(x: &T) -> String { return x.describe(); }
fn bump<T: Counter>(x: &mut T) -> i64 { return x.bump(); }
fn main() -> i32 {
    let c = Circle { radius: 2.0 };
    let s = Square { side: 3.0 };
    print(show(&c));
    print(show(&s));
    print(describe(&c));
    print(describe(&s));
    print(forward(&s));
    var n: i64 = 7;
    print(show(&n));
    print(n.area());
    print(c.area());
    let b = Box { value: 3 };
    print(describe_box(&b));
    var count = Count { n: 10 };
    print(bump(&mut count));
    let cloned = count.clone_it();
    print(cloned.n);
    return 0;
}
"#;
    assert_differential(source, "4\n9\ncircle\nsquare\n9\n7\n7\n4\nboxed\n11\n11\n");
}

#[test]
fn trait_diagnostics() {
    // Instantiation with a type that does not implement the bound.
    let loaded = load(
        "module main;
         struct Circle { radius: f64 }
         struct Square { side: f64 }
         trait Area { fn area(self: &Self) -> f64; }
         impl Area for Circle { fn area(self: &Self) -> f64 { return 1.0; } }
         fn show<T: Area>(x: &T) -> f64 { return x.area(); }
         fn main() -> i32 { let s = Square { side: 1.0 }; print(show(&s)); return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0229"), "{text}");
    assert!(text.contains("impl Area for Square"), "{text}");
    // Method call on an unbounded generic parameter.
    let loaded = load(
        "module main;
         struct Circle { radius: f64 }
         trait Area { fn area(self: &Self) -> f64; }
         impl Area for Circle { fn area(self: &Self) -> f64 { return 1.0; } }
         fn show<T>(x: &T) -> f64 { return x.area(); }
         fn main() -> i32 { return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0212"), "{text}");
    assert!(text.contains("<T: Area>"), "{text}");
    // Concrete type without an impl.
    let loaded = load(
        "module main;
         struct Square { side: f64 }
         trait Area { fn area(self: &Self) -> f64; }
         fn main() -> i32 { let s = Square { side: 1.0 }; print(s.area()); return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("NX0212"), "{text}");
    assert!(text.contains("does not implement trait `Area`"), "{text}");
    // Missing / mismatched / extra impl methods, duplicate impl.
    let loaded = load(
        "module main;
         struct Circle { radius: f64 }
         trait Area { fn area(self: &Self) -> f64; fn name(self: &Self) -> String; }
         impl Area for Circle {
             fn area(self: &Self) -> i64 { return 1; }
             fn extra(self: &Self) -> i64 { return 2; }
         }
         impl Area for Circle {
             fn area(self: &Self) -> f64 { return 1.0; }
             fn name(self: &Self) -> String { return \"c\"; }
         }
         fn main() -> i32 { return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("missing method `name`"), "{text}");
    assert!(text.contains("does not match trait `Area`"), "{text}");
    assert!(text.contains("not declared in trait `Area`"), "{text}");
    assert!(text.contains("duplicate implementation"), "{text}");
    // Unknown bound and bound naming a non-trait.
    let loaded = load(
        "module main;
         struct Circle { radius: f64 }
         fn a<T: Bogus>(x: &T) -> i64 { return 0; }
         fn b<T: Circle>(x: &T) -> i64 { return 0; }
         fn main() -> i32 { return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("unknown bound `Bogus`"), "{text}");
    assert!(text.contains("is not a trait"), "{text}");
    // Generic traits and receiver-less trait methods are diagnosed.
    let loaded = load(
        "module main;
         trait Convert<T> { fn convert(self: &Self) -> T; }
         trait Maker { fn make() -> i64; }
         fn main() -> i32 { return 0; }",
    );
    let text = diagnostics_text(&loaded);
    assert!(text.contains("generic traits are not supported"), "{text}");
    assert!(text.contains("must take `self: &Self`"), "{text}");
    // Bare dyn is a diagnostic; &dyn Trait and async fn are supported.
    let loaded = load(
        "module main;
         trait Area { fn area(self: &Self) -> f64; }
         fn main() -> i32 { let x: dyn Area = todo; return 0; }",
    );
    assert!(
        diagnostics_text(&loaded).contains("bare `dyn Trait`"),
        "{}",
        diagnostics_text(&loaded)
    );
    let loaded = load(
        "module main;
         async fn work() -> i64 { return 1; }
         fn main() -> i32 { print(await work()); return 0; }",
    );
    assert!(!loaded.has_errors(), "{}", diagnostics_text(&loaded));
}

#[test]
fn differential_concurrency_timeouts() {
    // Native uses real time, the VM a virtual clock; the margins
    // (10-50 ms work vs 2000 ms timeouts) keep both deterministic.
    let source = r#"
module main;
task fn producer(ch: Channel<i64>, delay: i64, value: i64) -> i64 {
    sleep_ms(delay);
    ch.send(value);
    return value;
}
task fn slow() -> String { sleep_ms(5000); return "slow"; }
task fn quick() -> String { sleep_ms(10); return "quick"; }
fn show(o: Option<i64>) {
    match o { Some(v) => print(v), None => print("none") }
}
fn main() -> i32 {
    let ch: Channel<i64> = channel();
    show(ch.try_recv());
    ch.send(1);
    show(ch.try_recv());
    show(ch.try_recv());
    show(ch.recv_timeout(0));
    let h1 = spawn producer(ch.clone(), 30, 42);
    show(ch.recv_timeout(2000));
    print(await h1);
    let h2 = spawn producer(ch.clone(), 300, 7);
    show(ch.recv_timeout(50));
    show(ch.recv_timeout(2000));
    print(await h2);
    ch.close();
    show(ch.recv_timeout(10));
    show(ch.try_recv());
    let a = spawn quick();
    match a.await_timeout(2000) { Some(v) => print(v), None => print("timeout") }
    let b = spawn slow();
    match b.await_timeout(50) { Some(v) => print(v), None => print("timeout") }
    return 0;
}
"#;
    assert_differential(
        source,
        "none\n1\nnone\nnone\n42\n42\nnone\n7\n7\nnone\nnone\nquick\ntimeout\n",
    );
}

#[test]
fn differential_concurrency_cancellation_and_bounded() {
    let source = r#"
module main;
task fn sender(ch: Channel<String>) -> i64 {
    ch.send("first");
    ch.send("second");
    return 9;
}
task fn sleeper(ch: Channel<i64>) -> i64 {
    sleep_ms(5000);
    ch.send(99);
    return 99;
}
fn main() -> i32 {
    // Bounded channel: try_recv frees the slot a blocked sender
    // is waiting for.
    let ch: Channel<String> = channel_bounded(1);
    let h = spawn sender(ch.clone());
    sleep_ms(20);
    match ch.try_recv() { Some(v) => print(v), None => print("none") }
    match ch.recv_timeout(2000) { Some(v) => print(v), None => print("none") }
    print(await h);
    // await_timeout cancels the sleeper: it never sends.
    let ch2: Channel<i64> = channel();
    let s = spawn sleeper(ch2.clone());
    match s.await_timeout(30) { Some(v) => print(v), None => print("timeout") }
    match ch2.recv_timeout(100) { Some(v) => print(v), None => print("no-send") }
    // Borrowed receivers work through &Channel / &Task parameters.
    let ch3: Channel<i64> = channel();
    ch3.send(3);
    print(poll(&ch3));
    return 0;
}
fn poll(ch: &Channel<i64>) -> i64 {
    var out: i64 = -1;
    match ch.try_recv() { Some(v) => out = v, None => out = -1 }
    return out;
}
"#;
    assert_differential(source, "first\nsecond\n9\ntimeout\nno-send\n3\n");
    // await_timeout on a borrowed handle is a semantic error: it
    // consumes the handle like `await`.
    let loaded = load(
        "module main;
         task fn w() -> i64 { return 1; }
         fn peek(h: &Task<i64>) -> i64 {
             var out: i64 = 0;
             match h.await_timeout(10) { Some(v) => out = v, None => out = -1 }
             return out;
         }
         fn main() -> i32 { return 0; }",
    );
    assert!(
        diagnostics_text(&loaded).contains("NX0217"),
        "{}",
        diagnostics_text(&loaded)
    );
}

#[test]
fn differential_task_group_and_select() {
    let source = r#"
module main;
use std::concurrency;
task fn worker(id: i64) -> i64 { sleep_ms(id * 10); return id * 14; }
task fn slow() -> i64 { sleep_ms(5000); return 1; }
fn main() -> i32 {
    var group: concurrency::TaskGroup<i64> = concurrency::group_new();
    concurrency::group_add(&mut group, spawn worker(1));
    concurrency::group_add(&mut group, spawn worker(2));
    concurrency::group_add(&mut group, spawn worker(3));
    print(concurrency::group_len(&group));
    let results = concurrency::group_join(group);
    print(results[0]);
    print(results[1]);
    print(results[2]);
    var group2: concurrency::TaskGroup<i64> = concurrency::group_new();
    concurrency::group_add(&mut group2, spawn slow());
    concurrency::group_add(&mut group2, spawn slow());
    print(concurrency::group_cancel_all(&group2));
    let a: Channel<i64> = channel();
    let b: Channel<String> = channel();
    b.send("bee");
    match concurrency::select2(&a, &b, 100) {
        concurrency::Select2::First(v) => print(v),
        concurrency::Select2::Second(v) => print(v),
        concurrency::Select2::Timeout => print("timeout")
    }
    // Both ready: the first channel wins.
    a.send(1);
    b.send("two");
    match concurrency::select2(&a, &b, 100) {
        concurrency::Select2::First(v) => print(v),
        concurrency::Select2::Second(v) => print(v),
        concurrency::Select2::Timeout => print("timeout")
    }
    // Drain b, then select times out.
    match b.try_recv() { Some(v) => print(v), None => print("none") }
    match concurrency::select2(&a, &b, 30) {
        concurrency::Select2::First(v) => print(v),
        concurrency::Select2::Second(v) => print(v),
        concurrency::Select2::Timeout => print("timeout")
    }
    return 0;
}
"#;
    assert_differential(source, "3\n14\n28\n42\n2\nbee\n1\ntwo\ntimeout\n");
}

#[test]
fn trait_bounds_across_modules() {
    // Trait defined in a sibling module, implemented there for its
    // own type and in main for a local type; the bounded generic
    // from the sibling module dispatches to both impls.
    let dir = temp_dir("trait-xmod");
    std::fs::write(
        dir.join("shapes.nx"),
        r"
module shapes;
pub trait Area { fn area(self: &Self) -> f64; }
pub struct Circle { pub radius: f64 }
impl Area for Circle {
    fn area(self: &Self) -> f64 { return self.radius * self.radius; }
}
pub fn show<T: Area>(x: &T) -> f64 { return x.area(); }
",
    )
    .expect("write shapes");
    let entry = dir.join("main.nx");
    std::fs::write(
        &entry,
        r"
module main;
use shapes;
struct Square { side: f64 }
impl shapes::Area for Square {
    fn area(self: &Self) -> f64 { return self.side * self.side; }
}
fn main() -> i32 {
    let c = shapes::Circle { radius: 2.0 };
    let s = Square { side: 3.0 };
    print(shapes::show(&c));
    print(shapes::show(&s));
    return 0;
}
",
    )
    .expect("write entry");
    let loaded = nexa_driver::load_program(&entry, &[]);
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
    assert_eq!(output.stdout, "4\n9\n");
    if Command::new("clang").arg("--version").output().is_ok() {
        let exe = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
        let options = CompileOptions {
            output: exe.clone(),
            ..CompileOptions::default()
        };
        nexa_driver::compile_native(&loaded, &options)
            .unwrap_or_else(|e| panic!("{e:?}\n{}", diagnostics_text(&loaded)));
        let run = Command::new(&exe).output().expect("run native program");
        assert_eq!(String::from_utf8_lossy(&run.stdout), "4\n9\n");
    }
}

// ---------------------------------------------------------------------
// v0.7.0 workstream A: socket timeouts, binary TCP, UDP, DNS,
// std::web (HTTP routing/static/JSON) and WebSocket echo, SHA-1.
// ---------------------------------------------------------------------

#[test]
fn differential_sha1_vectors_and_websocket_accept_key() {
    // FIPS 180-4 examples plus the RFC 6455 handshake example.
    let source = r#"
module main;
use std::crypto;
use std::web;

fn main() -> i32 {
    print(crypto::sha1(&"abc"));
    print(crypto::sha1(&""));
    print(crypto::sha1(&"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"));
    print(web::websocket_accept_key(&"dGhlIHNhbXBsZSBub25jZQ=="));
    return 0;
}
"#;
    assert_differential(
        source,
        "a9993e364706816aba3e25717850c26c9cd0d89d\n\
         da39a3ee5e6b4b0d3255bfef95601890afd80709\n\
         84983e441c3bd26ebaae4aa1f95129e5e54670f1\n\
         s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\n",
    );
}

#[test]
fn dns_lookup_loopback_vm_and_native() {
    let source = r#"
module main;
use std::collections;
use std::networking;

fn main() -> i32 {
    match networking::dns_lookup(&"127.0.0.1") {
        Ok(addresses) => {
            print(collections::len_str(&addresses));
            print(&addresses[0]);
        }
        Err(_) => print("err"),
    }
    match networking::dns_lookup(&"localhost") {
        Ok(addresses) => print(collections::len_str(&addresses) > 0),
        Err(_) => print("err"),
    }
    return 0;
}
"#;
    assert_differential(source, "1\n127.0.0.1\ntrue\n");
}

/// True when this host allows UDP loopback datagrams. Some
/// sandboxes block UDP outright (EPERM on sendto, reproduced with
/// Python); the UDP test skips there instead of failing, the same
/// way native tests skip without clang.
fn udp_loopback_works() -> bool {
    let Ok(socket) = std::net::UdpSocket::bind("127.0.0.1:0") else {
        return false;
    };
    let Ok(addr) = socket.local_addr() else {
        return false;
    };
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .is_ok()
        && socket.send_to(b"probe", addr).is_ok()
        && socket.recv_from(&mut [0_u8; 8]).is_ok()
}

#[test]
fn udp_loopback_vm_and_native() {
    if !udp_loopback_works() {
        eprintln!("skipping UDP loopback: host blocks UDP datagrams");
        return;
    }
    // One NEXA program binds an ephemeral UDP socket and exchanges
    // a binary datagram with itself.
    let source = r#"
module main;
use std::collections;
use std::networking;

fn main() -> i32 {
    let socket = match networking::udp_bind(0) {
        Ok(socket) => socket,
        Err(message) => { print(message); return 1; }
    };
    let port = networking::udp_local_port(&socket);
    print(port > 0);
    match networking::udp_set_timeout(&socket, 5000) {
        Ok(_) => print("timeout-set"),
        Err(_) => print("timeout-err"),
    }
    var payload: Vector<i64> = [0, 1, 255, 104, 105];
    match networking::udp_send_to(&socket, &"127.0.0.1", port, &payload) {
        Ok(_) => print("sent"),
        Err(_) => print("send-err"),
    }
    match networking::udp_recv_from(&socket, 64) {
        Ok(datagram) => {
            print(datagram.peer == f"127.0.0.1:{port}");
            print(collections::len_i64(&datagram.bytes));
            print(datagram.bytes[0]);
            print(datagram.bytes[2]);
            print(datagram.bytes[4]);
        }
        Err(_) => print("recv-err"),
    }
    print(networking::udp_close(&socket));
    print(networking::udp_close(&socket));
    return 0;
}
"#;
    assert_differential(
        source,
        "true\ntimeout-set\nsent\ntrue\n5\n0\n255\n105\ntrue\nfalse\n",
    );
}

#[test]
fn tcp_bytes_and_timeout_vm_and_native() {
    // Rust peer: read 3 binary bytes, reply 3 binary bytes, then
    // hold the connection open so the client's second recv must
    // hit its 300 ms timeout instead of blocking forever.
    fn peer() -> (u16, std::thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind peer");
        let port = listener.local_addr().expect("peer addr").port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept peer");
            let mut received = [0_u8; 3];
            stream.read_exact(&mut received).expect("read bytes");
            stream.write_all(&[0, 1, 2]).expect("write bytes");
            std::thread::sleep(Duration::from_millis(1500));
            received.to_vec()
        });
        (port, handle)
    }
    fn client_source(port: u16) -> String {
        format!(
            r#"
module main;
use std::collections;
use std::networking;

fn main() -> i32 {{
    let stream = match networking::connect(&"127.0.0.1", {port}) {{
        Ok(stream) => stream,
        Err(message) => {{ print(message); return 1; }}
    }};
    match networking::set_timeout(&stream, 300) {{
        Ok(_) => print("timeout-set"),
        Err(_) => print("timeout-err"),
    }}
    var payload: Vector<i64> = [0, 255, 65];
    match networking::send_bytes(&stream, &payload) {{
        Ok(_) => print("sent"),
        Err(_) => print("send-err"),
    }}
    match networking::recv_bytes(&stream, 64) {{
        Ok(bytes) => {{
            print(collections::len_i64(&bytes));
            print(bytes[0]);
            print(bytes[2]);
        }}
        Err(_) => print("recv-err"),
    }}
    match networking::recv_bytes(&stream, 64) {{
        Ok(_) => print("no-timeout"),
        Err(_) => print("timed-out"),
    }}
    var bad: Vector<i64> = [256];
    match networking::send_bytes(&stream, &bad) {{
        Ok(_) => print("bad-sent"),
        Err(_) => print("bad-rejected"),
    }}
    networking::close(&stream);
    return 0;
}}
"#
        )
    }
    let expected = "timeout-set\nsent\n3\n0\n2\ntimed-out\nbad-rejected\n";
    let (port, server) = peer();
    let (sender, receiver) = std::sync::mpsc::channel();
    let source = client_source(port);
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    let stdout = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("VM tcp bytes timed out");
    assert_eq!(server.join().expect("peer"), vec![0, 255, 65]);
    assert_eq!(stdout, expected);

    let (port, server) = peer();
    if let Some((stdout, stderr, code)) = run_native(&client_source(port), &[], "") {
        assert_eq!(server.join().expect("peer"), vec![0, 255, 65]);
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, expected);
    } else {
        let _ = TcpStream::connect(("127.0.0.1", port));
        let _ = server.join();
    }
}

/// Pick a currently-free TCP port (released before the server binds;
/// the same approach as `networking_listen_accept_vm`).
fn free_port() -> u16 {
    let probe = TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    port
}

/// Send one raw HTTP request, retrying while the server is still
/// starting (connection refused). Returns the whole response.
fn http_request(port: u16, request: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(mut stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .expect("read timeout");
                stream.write_all(request.as_bytes()).expect("send request");
                let mut response = String::new();
                stream.read_to_string(&mut response).expect("read response");
                return response;
            }
            Err(error) => {
                assert!(Instant::now() < deadline, "server never listened: {error}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn web_server_source(port: u16, static_dir: &str, requests: i64) -> String {
    format!(
        r#"
module main;
use std::web;

fn main() -> i32 {{
    var router = web::router();
    router.log = false;
    web::get(&mut router, &"/users/:id", |req| {{
        let id = web::param(req, &"id");
        let q = web::query_param(req, &"q");
        return web::text(&f"user {{id}} q={{q}}");
    }});
    web::post(&mut router, &"/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"{static_dir}");
    web::websocket(&mut router, &"/ws", |message| f"echo: {{message}}");
    match web::serve_n({port}, router, {requests}) {{
        Ok(_) => {{ print("served"); 0 }}
        Err(message) => {{ print(message); 1 }}
    }}
}}
"#
    )
}

fn exercise_web_server(port: u16) {
    let response = http_request(
        port,
        "GET /users/7?q=hi+there HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.ends_with("user 7 q=hi there"), "{response}");

    let response = http_request(
        port,
        "POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{\"a\":1}",
    );
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.contains("Content-Type: application/json\r\n"),
        "{response}"
    );
    assert!(response.ends_with("{\"a\":1}"), "{response}");

    let response = http_request(port, "GET /static/hello.txt HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.ends_with("static-hello\n"), "{response}");

    let response = http_request(
        port,
        "GET /static/%2e%2e/secret.txt HTTP/1.1\r\nHost: x\r\n\r\n",
    );
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");

    let response = http_request(port, "DELETE /echo HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(response.starts_with("HTTP/1.1 405"), "{response}");

    let response = http_request(port, "GET /nope HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(response.starts_with("HTTP/1.1 404"), "{response}");
    assert!(
        response.ends_with("{\"error\":\"not found\"}"),
        "{response}"
    );
}

#[test]
fn web_server_routing_static_json_vm_and_native() {
    let dir = temp_dir("web-static");
    std::fs::write(dir.join("hello.txt"), "static-hello\n").expect("write static file");
    let static_dir = escape_path_for_nexa_string(&dir);

    // VM: serve exactly the six requests exercise_web_server makes.
    let port = free_port();
    let source = web_server_source(port, &static_dir, 6);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    exercise_web_server(port);
    let stdout = receiver
        .recv_timeout(Duration::from_secs(90))
        .expect("VM web server timed out");
    assert_eq!(stdout, "served\n");

    // Native: compile, spawn, exercise, wait for clean exit.
    if Command::new("clang").arg("--version").output().is_err() {
        eprintln!("skipping native web server: clang unavailable");
        return;
    }
    let port = free_port();
    let source = web_server_source(port, &static_dir, 6);
    let loaded = load(&source);
    let exe = dir.join(if cfg!(windows) { "web.exe" } else { "web" });
    let options = CompileOptions {
        output: exe.clone(),
        ..CompileOptions::default()
    };
    nexa_driver::compile_native(&loaded, &options)
        .unwrap_or_else(|error| panic!("{error:?}\n{}", diagnostics_text(&loaded)));
    let mut child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn native web server");
    exercise_web_server(port);
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait native web server") {
            break status;
        }
        assert!(Instant::now() < deadline, "native web server timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "native web server exit: {status}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn websocket_echo_vm_and_native() {
    // Raw RFC 6455 client: handshake with the RFC example key,
    // one masked text frame, expect the echo frame, then close.
    fn exercise(port: u16) {
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(error) => {
                    assert!(Instant::now() < deadline, "server never listened: {error}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        stream
            .write_all(
                b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
                  Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                  Sec-WebSocket-Version: 13\r\n\r\n",
            )
            .expect("send handshake");
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("read handshake");
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(
            head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            "{head}"
        );
        // Masked text frame "hello" with mask 01 02 03 04.
        let payload = b"hello";
        let mask = [1_u8, 2, 3, 4];
        let mut frame = vec![
            0x81,
            0x80 | u8::try_from(payload.len()).expect("short payload"),
        ];
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        stream.write_all(&frame).expect("send frame");
        let mut reply_head = [0_u8; 2];
        stream.read_exact(&mut reply_head).expect("read reply head");
        assert_eq!(reply_head[0], 0x81, "text frame, FIN set");
        let length = usize::from(reply_head[1] & 0x7f);
        let mut reply = vec![0_u8; length];
        stream.read_exact(&mut reply).expect("read reply");
        assert_eq!(reply, b"echo: hello");
        // Masked close frame (code 1000); expect a close echo.
        let close_payload = [0x03_u8, 0xe8];
        let mut frame = vec![0x88, 0x82];
        frame.extend_from_slice(&mask);
        frame.extend(
            close_payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ mask[i % 4]),
        );
        stream.write_all(&frame).expect("send close");
        let mut close_head = [0_u8; 2];
        stream.read_exact(&mut close_head).expect("read close");
        assert_eq!(close_head[0], 0x88, "close frame echo");
        let mut close_body = vec![0_u8; usize::from(close_head[1] & 0x7f)];
        stream.read_exact(&mut close_body).expect("read close body");
        assert_eq!(close_body, close_payload);
    }

    let dir = temp_dir("ws-static");
    let static_dir = escape_path_for_nexa_string(&dir);
    let port = free_port();
    let source = web_server_source(port, &static_dir, 1);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_vm(&source));
    });
    exercise(port);
    let stdout = receiver
        .recv_timeout(Duration::from_secs(90))
        .expect("VM websocket timed out");
    assert_eq!(stdout, "served\n");

    if Command::new("clang").arg("--version").output().is_err() {
        eprintln!("skipping native websocket: clang unavailable");
        return;
    }
    let port = free_port();
    let source = web_server_source(port, &static_dir, 1);
    let loaded = load(&source);
    let exe = dir.join(if cfg!(windows) { "ws.exe" } else { "ws" });
    let options = CompileOptions {
        output: exe.clone(),
        ..CompileOptions::default()
    };
    nexa_driver::compile_native(&loaded, &options)
        .unwrap_or_else(|error| panic!("{error:?}\n{}", diagnostics_text(&loaded)));
    let mut child = Command::new(&exe)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn native websocket server");
    exercise(port);
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait native websocket") {
            break status;
        }
        assert!(Instant::now() < deadline, "native websocket timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "native websocket exit: {status}");
}

#[test]
fn web_app_example_typechecks() {
    let source = include_str!("../../../examples/web_app/main.nx");
    let loaded = load(source);
    let result = nexa_driver::check(&loaded);
    assert!(
        !result.has_errors(),
        "web_app example diagnostics:\n{}",
        diagnostics_text(&loaded)
    );
}

// ---------------------------------------------------------------------
// v1.0 language core: dyn Trait, async fn, recursive closures,
// diverging match/if tail regression.
// ---------------------------------------------------------------------

#[test]
fn differential_dyn_trait_objects() {
    let source = include_str!("../../../examples/dyn_trait.nx");
    assert_differential(source, "square\n9\nrect\n10\n19\n11\n12\n12\n");
}

#[test]
fn differential_async_await() {
    let source = include_str!("../../../examples/async_await.nx");
    assert_differential(source, "42\n40\n10\n");
}

#[test]
fn differential_box_dyn_trait_objects() {
    let source = include_str!("../../../examples/box_dyn_trait.nx");
    assert_differential(
        source,
        "square\n9\nrect\n10\nlabel\n7\n26\nrect\n18\n25\n11\n12\n",
    );
}

#[test]
fn differential_patterns() {
    let source = include_str!("../../../examples/patterns.nx");
    assert_differential(
        source,
        "minus one\nzero\nsmall\nbig\nother\n9\nfive\none or two\n7\non x axis\n42\n8\n",
    );
}

#[test]
fn differential_lazy_futures() {
    let source = include_str!("../../../examples/lazy_future.nx");
    assert_differential(
        source,
        "created\nworker runs\n42\nworker runs\n20\nworker runs\n10\nworker runs\n2\nworker runs\n4\ndropping\ndropped\n",
    );
}

#[test]
fn differential_macros() {
    let source = include_str!("../../../examples/macros.nx");
    assert_differential(source, "42\n30\n10\n0\n0\n42\n100\n200\n6\n");
}

#[test]
fn differential_recursive_closure() {
    assert_differential(
        r#"
module main;
fn main() -> i32 {
    let fib: fn(i64) -> i64 = |n| {
        if n < 2 { return n; }
        return fib(n - 1) + fib(n - 2);
    };
    print(fib(15));
    let label: String = "fact";
    let fact: fn(i64) -> i64 = |n| {
        if n <= 1 { return 1; }
        return n * fact(n - 1);
    };
    print(label);
    print(fact(10));
    return 0;
}
"#,
        "610\nfact\n3628800\n",
    );
}

#[test]
fn differential_diverging_match_and_if_tail_return() {
    // Regression: `return 0;` inside a match arm used to generate
    // invalid LLVM (`i64` temp stored into the `i32` return place).
    assert_differential(
        r"
module main;
fn classify(x: i64) -> i32 {
    match x {
        1 => { return 10; }
        _ => { return 20; }
    }
}
fn main() -> i32 {
    let x = 1;
    print(classify(x));
    print(classify(9));
    if x == 1 {
        return 0;
    } else {
        return 1;
    }
}
",
        "10\n20\n",
    );
}

#[test]
fn dyn_and_async_diagnostics() {
    let cases: &[(&str, &str)] = &[
        (
            "module main;\ntrait Area { fn area(self: &Self) -> i64; }\nfn f(x: dyn Area) {}\nfn main() -> i32 { return 0; }",
            "NX0104",
        ),
        (
            "module main;\ntrait Bad { fn dup(self: &Self) -> Self; }\nstruct S { n: i64 }\nimpl Bad for S { fn dup(self: &Self) -> Self { return S { n: self.n }; } }\nfn f(x: &dyn Bad) {}\nfn main() -> i32 { return 0; }",
            "NX0231",
        ),
        (
            "module main;\ntrait Area { fn area(self: &Self) -> i64; }\nstruct S { n: i64 }\nfn f(x: &dyn Area) {}\nfn main() -> i32 { let s = S { n: 1 }; f(&s); return 0; }",
            "NX0229",
        ),
        (
            "module main;\nasync fn work() -> i64 { return 1; }\nfn main() -> i32 { let f = work; return 0; }",
            "NX0217",
        ),
    ];
    for (source, code) in cases {
        let loaded = load(source);
        let text = diagnostics_text(&loaded);
        assert!(text.contains(code), "expected {code} in:\n{text}");
    }
}

#[test]
fn differential_dyn_generic_and_nested() {
    assert_differential(
        r"
module main;
trait Area { fn area(self: &Self) -> i64; }
struct Box<T> { value: T }
impl<T> Area for Box<T> {
    fn area(self: &Self) -> i64 { return 7; }
}
struct Sq { side: i64 }
impl Area for Sq {
    fn area(self: &Self) -> i64 { return self.side * self.side; }
}
struct Holder { shape: &dyn Area }
fn via_generic<T: Area>(x: &T) -> i64 {
    let d: &dyn Area = x;
    return d.area();
}
fn main() -> i32 {
    let b = Box { value: 3 };
    let d: &dyn Area = &b;
    print(d.area());
    let sq = Sq { side: 4 };
    print(via_generic(&sq));
    let holder = Holder { shape: &sq };
    print(holder.shape.area());
    let nested = &holder.shape;
    print(nested.area());
    let casted = &sq as &dyn Area;
    print(casted.area());
    return 0;
}
",
        "7\n16\n16\n16\n16\n",
    );
}

// ---------------------------------------------------------------------
// std::db / std::zip / std::env / std::process / std::test
// (v1.0.0 stdlib completion)
// ---------------------------------------------------------------------

/// The native target dlopens the system libsqlite3; the VM bundles
/// SQLite. Differential db tests only compare native output when a
/// system library is actually present to load.
fn system_sqlite_available() -> bool {
    if cfg!(windows) {
        return true; // winsqlite3.dll ships with Windows 10+
    }
    [
        "/usr/lib/x86_64-linux-gnu/libsqlite3.so.0",
        "/usr/lib/aarch64-linux-gnu/libsqlite3.so.0",
        "/usr/lib/libsqlite3.so.0",
        "/usr/lib64/libsqlite3.so.0",
        "/usr/lib/libsqlite3.dylib",
        "/opt/homebrew/opt/sqlite/lib/libsqlite3.dylib",
    ]
    .iter()
    .any(|path| std::path::Path::new(path).exists())
}

#[test]
fn std_db_sqlite_crud_params_and_transactions() {
    let source = r#"
module main;
use std::db;
use std::io;

fn main() -> i32 {
    match db::open(&":memory:") {
        Ok(database) => {
            match db::exec0(&database, &"CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, score REAL, note TEXT)") {
                Ok(_) => io::println(&"created"),
                Err(message) => io::eprintln(&message),
            }
            var alice: Vector<String> = ["Alice", "9.5"];
            var obrien: Vector<String> = ["O'Brien'); DROP TABLE users; --", "7.25"];
            match db::exec(&database, &"INSERT INTO users (name, score, note) VALUES (?, ?, NULL)", &alice) {
                Ok(changed) => print(changed),
                Err(message) => io::eprintln(&message),
            }
            match db::exec(&database, &"INSERT INTO users (name, score) VALUES (?, ?)", &obrien) {
                Ok(changed) => print(changed),
                Err(message) => io::eprintln(&message),
            }
            match db::last_insert_rowid(&database) {
                Ok(rowid) => print(rowid),
                Err(message) => io::eprintln(&message),
            }
            match db::query0(&database, &"SELECT id, name, score, note FROM users ORDER BY id") {
                Ok(rows) => {
                    print(db::row_count(&rows));
                    print(db::column_count(&rows));
                    io::println(&db::column_name(&rows, 1));
                    io::println(&db::cell(&rows, 0, 1));
                    io::println(&db::cell(&rows, 1, 1));
                    print(db::cell_is_null(&rows, 0, 3));
                    match db::cell_i64(&rows, 1, 0) {
                        Some(value) => print(value),
                        None => io::println(&"none"),
                    }
                    match db::cell_f64(&rows, 0, 2) {
                        Some(value) => print(value),
                        None => io::println(&"none"),
                    }
                }
                Err(message) => io::eprintln(&message),
            }
            var by_id: Vector<String> = ["2"];
            match db::query(&database, &"SELECT name FROM users WHERE id = ?", &by_id) {
                Ok(rows) => io::println(&db::cell(&rows, 0, 0)),
                Err(message) => io::eprintln(&message),
            }
            var update: Vector<String> = ["10", "Alice"];
            match db::exec(&database, &"UPDATE users SET score = ? WHERE name = ?", &update) {
                Ok(changed) => print(changed),
                Err(message) => io::eprintln(&message),
            }
            match db::exec(&database, &"DELETE FROM users WHERE id = ?", &by_id) {
                Ok(changed) => print(changed),
                Err(message) => io::eprintln(&message),
            }
            match db::exec0(&database, &"SELEC oops") {
                Ok(_) => io::println(&"bad sql accepted"),
                Err(_) => io::println(&"bad sql rejected"),
            }
            match db::begin(&database) {
                Ok(_) => io::println(&"begin"),
                Err(message) => io::eprintln(&message),
            }
            match db::exec0(&database, &"INSERT INTO users (name) VALUES ('ghost')") {
                Ok(_) => {
                }
                Err(message) => io::eprintln(&message),
            }
            match db::rollback(&database) {
                Ok(_) => io::println(&"rollback"),
                Err(message) => io::eprintln(&message),
            }
            match db::query0(&database, &"SELECT count(*) FROM users") {
                Ok(rows) => io::println(&db::cell(&rows, 0, 0)),
                Err(message) => io::eprintln(&message),
            }
            print(db::close(&database));
            print(db::close(&database));
        }
        Err(message) => io::eprintln(&message),
    }
    return 0;
}
"#;
    let expected = "created\n1\n1\n2\n2\n4\nname\nAlice\nO'Brien'); DROP TABLE users; --\ntrue\n2\n9.5\nO'Brien'); DROP TABLE users; --\n1\n1\nbad sql rejected\nbegin\nrollback\n1\ntrue\nfalse\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if system_sqlite_available() {
        if let Some((stdout, stderr, code)) = run_native(source, &[], "") {
            assert_eq!(code, 0, "native stderr: {stderr}");
            assert_eq!(stdout, expected, "native output");
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // embedded zip fixtures dominate
fn std_zip_round_trip_deflate_read_and_traversal_rejection() {
    let dir = temp_dir("zip");
    let archive_path = escape_path_for_nexa_string(&dir.join("out.zip"));
    let extract_dir = escape_path_for_nexa_string(&dir.join("extracted"));
    // A deflated archive written by Python zipfile (fox.txt =
    // "the quick brown fox..." x20, 900 bytes, plus empty.txt),
    // embedded so the deflate reader is tested against a real
    // external writer without a zip crate in the test harness.
    let deflated: &[u8] = &[
        80, 75, 3, 4, 20, 0, 0, 0, 8, 0, 219, 97, 156, 93, 30, 174, 5, 202, 55, 0, 0, 0, 132, 3, 0,
        0, 7, 0, 0, 0, 102, 111, 120, 46, 116, 120, 116, 43, 201, 72, 85, 40, 44, 205, 76, 206, 86,
        72, 42, 202, 47, 207, 83, 72, 203, 175, 80, 200, 42, 205, 45, 40, 86, 200, 47, 75, 45, 82,
        40, 1, 74, 231, 36, 86, 85, 42, 164, 228, 167, 235, 129, 121, 163, 138, 71, 21, 143, 42,
        166, 170, 98, 0, 80, 75, 3, 4, 20, 0, 0, 0, 8, 0, 219, 97, 156, 93, 0, 0, 0, 0, 2, 0, 0, 0,
        0, 0, 0, 0, 9, 0, 0, 0, 101, 109, 112, 116, 121, 46, 116, 120, 116, 3, 0, 80, 75, 1, 2, 20,
        3, 20, 0, 0, 0, 8, 0, 219, 97, 156, 93, 30, 174, 5, 202, 55, 0, 0, 0, 132, 3, 0, 0, 7, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1, 0, 0, 0, 0, 102, 111, 120, 46, 116, 120, 116, 80, 75,
        1, 2, 20, 3, 20, 0, 0, 0, 8, 0, 219, 97, 156, 93, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 9, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1, 92, 0, 0, 0, 101, 109, 112, 116, 121, 46, 116, 120,
        116, 80, 75, 5, 6, 0, 0, 0, 0, 2, 0, 2, 0, 108, 0, 0, 0, 133, 0, 0, 0, 0, 0,
    ];
    // A stored archive whose only entry is "../evil.txt" (zip-slip).
    let evil: &[u8] = &[
        80, 75, 3, 4, 20, 0, 0, 0, 0, 0, 225, 97, 156, 93, 126, 83, 4, 217, 5, 0, 0, 0, 5, 0, 0, 0,
        11, 0, 0, 0, 46, 46, 47, 101, 118, 105, 108, 46, 116, 120, 116, 112, 119, 110, 101, 100,
        80, 75, 1, 2, 20, 3, 20, 0, 0, 0, 0, 0, 225, 97, 156, 93, 126, 83, 4, 217, 5, 0, 0, 0, 5,
        0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1, 0, 0, 0, 0, 46, 46, 47, 101, 118,
        105, 108, 46, 116, 120, 116, 80, 75, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0, 57, 0, 0, 0, 46, 0, 0,
        0, 0, 0,
    ];
    let byte_list = |bytes: &[u8]| {
        bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source = format!(
        r#"
module main;
use std::filesystem;
use std::io;
use std::zip;

fn main() -> i32 {{
    var archive = zip::new_archive();
    zip::add_text(&mut archive, &"hello.txt", &"hello zip\n");
    zip::add_dir(&mut archive, &"sub");
    zip::add_text(&mut archive, &"sub/nested.txt", &"nested\n");
    match zip::write(&archive, &"{archive_path}") {{
        Ok(_) => io::println(&"written"),
        Err(message) => io::eprintln(&message),
    }}
    match zip::list(&"{archive_path}") {{
        Ok(entries) => {{
            var i: i64 = 0;
            while i < __nexa_vec_len(&entries) {{
                io::print(&entries[i].name);
                io::print(&" ");
                print(entries[i].size);
                i += 1;
            }}
        }}
        Err(message) => io::eprintln(&message),
    }}
    match zip::read_entry_text(&"{archive_path}", &"sub/nested.txt") {{
        Ok(text) => io::print(&text),
        Err(message) => io::eprintln(&message),
    }}
    match zip::extract_all(&"{archive_path}", &"{extract_dir}") {{
        Ok(count) => print(count),
        Err(message) => io::eprintln(&message),
    }}
    match filesystem::read_file(&"{extract_dir}/hello.txt") {{
        Ok(content) => io::print(&content),
        Err(message) => io::eprintln(&message),
    }}
    var deflated: Vector<i64> = [{deflated}];
    match zip::read_entry_bytes(&deflated, &"fox.txt") {{
        Ok(bytes) => {{
            print(__nexa_vec_len_i64(&bytes));
            print(zip::crc32(&bytes));
        }}
        Err(message) => io::eprintln(&message),
    }}
    match zip::read_entry_bytes(&deflated, &"empty.txt") {{
        Ok(bytes) => print(__nexa_vec_len_i64(&bytes)),
        Err(message) => io::eprintln(&message),
    }}
    var evil: Vector<i64> = [{evil}];
    match zip::extract_all_bytes(&evil, &"{extract_dir}") {{
        Ok(count) => print(count),
        Err(_) => io::println(&"traversal rejected"),
    }}
    match zip::read_entry_text(&"{archive_path}", &"missing.txt") {{
        Ok(_) => io::println(&"missing accepted"),
        Err(_) => io::println(&"missing rejected"),
    }}
    return 0;
}}
"#,
        deflated = byte_list(deflated),
        evil = byte_list(evil),
    );
    let expected = "written\nhello.txt 10\nsub/ 0\nsub/nested.txt 7\nnested\n2\nhello zip\n900\n3389369886\n0\ntraversal rejected\nmissing rejected\n";
    assert_eq!(run_vm(&source), expected, "VM output");
    assert!(
        !dir.join("evil.txt").exists(),
        "zip-slip entry must not be written outside the extract dir"
    );
    if let Some((stdout, stderr, code)) = run_native(&source, &[], "") {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
    }
}

#[cfg(unix)]
#[test]
fn std_process_and_env_capture_exit_codes_and_round_trip() {
    // echo/false/sleep are real executables on Unix; on Windows
    // they are shell builtins, so this differential is Unix-only.
    let source = r#"
module main;
use std::env;
use std::io;
use std::process;

fn main() -> i32 {
    var argv: Vector<String> = ["echo", "hello; not a shell"];
    match process::run(&argv) {
        Ok(output) => {
            print(output.exit_code);
            io::print(&output.stdout);
            io::print(&output.stderr);
        }
        Err(message) => io::eprintln(&message),
    }
    var failing: Vector<String> = ["false"];
    match process::run(&failing) {
        Ok(output) => print(output.exit_code),
        Err(message) => io::eprintln(&message),
    }
    var missing: Vector<String> = ["nexa-no-such-program-7f3a"];
    match process::run(&missing) {
        Ok(_) => io::println(&"missing accepted"),
        Err(_) => io::println(&"missing rejected"),
    }
    var sleeper: Vector<String> = ["sleep", "30"];
    match process::spawn_child(&sleeper) {
        Ok(child) => {
            print(process::kill(&child));
            match process::wait(&child) {
                Ok(output) => print(output.exit_code),
                Err(message) => io::eprintln(&message),
            }
            print(process::kill(&child));
        }
        Err(message) => io::eprintln(&message),
    }
    env::set(&"NEXA_DRIVER_TEST_VAR_7F3A", &"round-trip");
    io::println(&env::get_or(&"NEXA_DRIVER_TEST_VAR_7F3A", &"unset"));
    env::remove(&"NEXA_DRIVER_TEST_VAR_7F3A");
    io::println(&env::get_or(&"NEXA_DRIVER_TEST_VAR_7F3A", &"unset"));
    print(env::os() != "");
    print(env::arch() != "");
    match env::cwd() {
        Ok(_) => io::println(&"cwd ok"),
        Err(message) => io::eprintln(&message),
    }
    return 0;
}
"#;
    let expected =
        "0\nhello; not a shell\n1\nmissing rejected\ntrue\n-1\nfalse\nround-trip\nunset\ntrue\ntrue\ncwd ok\n";
    assert_eq!(run_vm(source), expected, "VM output");
    if let Some((stdout, stderr, code)) = run_native(source, &[], "") {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, expected, "native output");
    }
}

#[test]
fn std_process_exit_ends_program_with_code() {
    let source = r#"
module main;
use std::io;
use std::process;
fn main() -> i32 {
    io::println(&"before");
    process::exit(3);
    io::println(&"after");
    return 0;
}
"#;
    let loaded = load(source);
    let output = nexa_driver::run_vm(&loaded, VmConfig::default())
        .unwrap_or_else(|e| panic!("VM run failed: {e:?}"));
    assert_eq!(output.stdout, "before\n");
    assert_eq!(output.exit_code, 3);
    if let Some((stdout, _stderr, code)) = run_native(source, &[], "") {
        assert_eq!(stdout, "before\n");
        assert_eq!(code, 3);
    }
}

#[test]
fn std_test_assertions_and_failure_messages() {
    assert_differential(
        include_str!("../../../examples/stdlib/test.nx"),
        "all assertions passed\n",
    );
    let failing = r#"
module main;
use std::test;
fn main() -> i32 {
    test::assert_eq_i64(3, 4, &"three is four");
    return 0;
}
"#;
    let loaded = load(failing);
    match nexa_driver::run_vm(&loaded, VmConfig::default()) {
        Ok(output) => panic!("failing assertion must not pass: {output:?}"),
        Err(error) => {
            let text = format!("{error:?}");
            assert!(text.contains("three is four: expected 4, got 3"), "{text}");
        }
    }
}

#[test]
fn std_db_and_zip_examples_match() {
    let db_expected =
        "table created\n1\n1\nAlice score=9.5\nO'Brien score=7.25\nrolled back\nusers: 2\ntrue\n";
    let db_source = include_str!("../../../examples/stdlib/db.nx");
    assert_eq!(run_vm(db_source), db_expected, "VM db example");
    if system_sqlite_available() {
        if let Some((stdout, stderr, code)) = run_native(db_source, &[], "") {
            assert_eq!(code, 0, "native stderr: {stderr}");
            assert_eq!(stdout, db_expected, "native db example");
        }
    }
    let dir = temp_dir("zip-example");
    let zip_path = dir.join("example.zip");
    let zip_source = include_str!("../../../examples/stdlib/zip.nx");
    let config = VmConfig {
        args: vec![zip_path.display().to_string()],
        ..VmConfig::default()
    };
    let zip_expected =
        "archive written\nhello.txt (20 bytes)\nnotes/ (0 bytes)\nnotes/todo.txt (14 bytes)\nhello from NEXA zip\n";
    assert_eq!(
        run_vm_config(zip_source, config),
        zip_expected,
        "VM zip example"
    );
    if let Some((stdout, stderr, code)) =
        run_native(zip_source, &[&zip_path.display().to_string()], "")
    {
        assert_eq!(code, 0, "native stderr: {stderr}");
        assert_eq!(stdout, zip_expected, "native zip example");
    }
}
