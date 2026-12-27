//! Real native FFI integration tests: fixture libraries are compiled with
//! the system C/C++/Rust toolchains, NEXA programs are compiled through
//! the LLVM backend and linked against them, then executed.
//!
//! A test whose toolchain is missing is skipped with a message instead of
//! failing, so the suite stays green on machines without e.g. g++.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use nexa_llvm::{compile_source, CompileError, CompileOptions};
use nexa_source::SourceFile;

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexa-ffi-{name}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn have(tool: &str) -> bool {
    let ok = Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipping: {tool} not available");
    }
    ok
}

/// File name for a shared library fixture. macOS's linker searches
/// `lib<name>.dylib` (not `.so`), and dyld only consults the
/// executable's rpath — which the backend sets to the library
/// directory — when the library's install name starts with `@rpath/`.
/// A `.so` built the Linux way records a bare relative install name
/// and the program dies in dyld before `main`.
fn dyn_lib_file(name: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{name}.dylib")
    } else if cfg!(windows) {
        format!("{name}.dll")
    } else {
        format!("lib{name}.so")
    }
}

/// Extra compiler arguments when building a shared-library fixture.
fn dyn_lib_args(name: &str) -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec![format!("-Wl,-install_name,@rpath/{}", dyn_lib_file(name))]
    } else {
        Vec::new()
    }
}

fn run(cmd: &mut Command) {
    let output = cmd.output().expect("spawn command");
    assert!(
        output.status.success(),
        "command failed: {cmd:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Compile `source` to `dir/prog` and run it, returning (stdout, exit code).
fn compile_and_run(dir: &Path, source: &str, options: &CompileOptions) -> (String, i32) {
    let file = SourceFile::new("main.nx", source);
    let exe = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let mut options = options.clone();
    options.output.clone_from(&exe);
    match compile_source(&file, &options) {
        Ok(_) => {}
        Err(CompileError::Diagnostics(ds)) => {
            panic!("nexa diagnostics: {ds:?}\nsource:\n{source}")
        }
        Err(e) => panic!("compile failed: {e}"),
    }
    let output = Command::new(&exe).output().expect("run program");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

#[test]
fn hello_native() {
    if !have("clang") {
        return;
    }
    let dir = temp_dir("hello");
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello.nx"),
    )
    .expect("read hello.nx");
    let (stdout, code) = compile_and_run(&dir, &source, &CompileOptions::default());
    assert_eq!(code, 0);
    assert_eq!(stdout, "NEXA is running!\n300\n");
}

#[test]
fn c_abs_and_multi_arg_static_link() {
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("c-static");
    std::fs::write(
        dir.join("mathx.c"),
        "int add3(int a, int b, int c) { return a + b + c; }\n\
         double scale(double x, double f) { return x * f; }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "mathx.c", "-o", "mathx.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libmathx.a", "mathx.o"])
        .current_dir(&dir));

    let source = r#"
module main;
#[link(name = "mathx")]
extern "C" {
    fn abs(value: i32) -> i32;
    fn add3(a: i32, b: i32, c: i32) -> i32;
    fn scale(x: f64, f: f64) -> f64;
}
fn main() -> i32 {
    print(unsafe { abs(-42) });
    print(unsafe { add3(10, 20, 12) });
    print(unsafe { scale(2.5, 4.0) });
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n42\n10\n");
}

#[test]
fn c_dynamic_link() {
    if !have("clang") || !have("cc") {
        return;
    }
    let dir = temp_dir("c-dynamic");
    std::fs::write(dir.join("dyn.c"), "int dyn_answer(void) { return 42; }\n").unwrap();
    run(Command::new("cc")
        .args(["-shared", "-fPIC", "dyn.c", "-o"])
        .arg(dyn_lib_file("dynx"))
        .args(dyn_lib_args("dynx"))
        .current_dir(&dir));
    let source = r#"
module main;
#[link(name = "dynx")]
extern "C" { fn dyn_answer() -> i32; }
fn main() -> i32 {
    print(unsafe { dyn_answer() });
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n");
}

#[test]
fn repr_c_struct_by_value_and_pointer_mutation() {
    if cfg!(windows) {
        // Aggregate FFI is NX0501 on Windows (Win64 ABI classification
        // not implemented); scalar/pointer FFI tests still run there.
        eprintln!("skipping aggregate FFI test on Windows");
        return;
    }
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("struct");
    std::fs::write(
        dir.join("point.c"),
        "struct Point { int x; int y; };\n\
         int point_sum(struct Point p) { return p.x + p.y; }\n\
         struct Point point_make(int x, int y) { struct Point p = {x, y}; return p; }\n\
         void point_move(struct Point *p, int dx, int dy) { p->x += dx; p->y += dy; }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "point.c", "-o", "point.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libpoint.a", "point.o"])
        .current_dir(&dir));
    let source = r#"
module main;
#[repr(C)]
struct Point { x: i32, y: i32 }
#[link(name = "point")]
extern "C" {
    fn point_sum(p: Point) -> i32;
    fn point_make(x: i32, y: i32) -> Point;
    fn point_move(p: *mut Point, dx: i32, dy: i32);
}
fn main() -> i32 {
    var p = Point { x: 10, y: 32 };
    print(unsafe { point_sum(p) });
    unsafe { point_move(&mut p as *mut Point, 1, 2) };
    print(p.x);
    print(p.y);
    let q = unsafe { point_make(20, 22) };
    print(q.x + q.y);
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n11\n34\n42\n");
}

#[test]
fn cpp_through_c_abi_bridge() {
    if !have("clang") || !have("g++") {
        return;
    }
    let dir = temp_dir("cpp");
    std::fs::write(
        dir.join("counter.cpp"),
        r#"
#include <stdexcept>
class Counter {
public:
    explicit Counter(int start) : value_(start) {}
    int add(int delta) { value_ += delta; return value_; }
    int divide(int by) {
        if (by == 0) throw std::runtime_error("division by zero");
        return value_ / by;
    }
private:
    int value_;
};
extern "C" {
Counter *counter_new(int start) {
    try { return new Counter(start); } catch (...) { return nullptr; }
}
int counter_add(Counter *c, int delta) {
    if (!c) return -1;
    try { return c->add(delta); } catch (...) { return -1; }
}
int counter_divide(Counter *c, int by, int *out) {
    if (!c || !out) return 1;
    try { *out = c->divide(by); return 0; } catch (...) { return 2; }
}
void counter_free(Counter *c) { delete c; }
}
"#,
    )
    .unwrap();
    run(Command::new("g++")
        .args(["-shared", "-fPIC", "-std=c++17", "counter.cpp", "-o"])
        .arg(dyn_lib_file("counter"))
        .args(dyn_lib_args("counter"))
        .current_dir(&dir));
    let source = r#"
module main;
#[link(name = "counter")]
extern "C" {
    struct Counter;
    #[ffi(owned, release = "counter_free", nullable)]
    fn counter_new(start: i32) -> *mut Counter;
    fn counter_add(c: *mut Counter, delta: i32) -> i32;
    fn counter_divide(c: *mut Counter, by: i32, out: *mut i32) -> i32;
    fn counter_free(#[ffi(owned)] c: *mut Counter);
}
fn main() -> i32 {
    let c = unsafe { counter_new(40) };
    if is_null(c) { return 1; }
    print(unsafe { counter_add(c, 2) });
    var out: i32 = 0;
    print(unsafe { counter_divide(c, 0, &mut out as *mut i32) });
    print(unsafe { counter_divide(c, 2, &mut out as *mut i32) });
    print(out);
    unsafe { counter_free(c) };
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n2\n0\n21\n");
}

#[test]
fn rust_through_c_abi() {
    if cfg!(windows) {
        // Aggregate FFI is NX0501 on Windows (Win64 ABI classification
        // not implemented); scalar/pointer FFI tests still run there.
        eprintln!("skipping aggregate FFI test on Windows");
        return;
    }
    if !have("clang") || !have("rustc") {
        return;
    }
    let dir = temp_dir("rust");
    std::fs::write(
        dir.join("rustx.rs"),
        r#"
use std::panic::{catch_unwind, AssertUnwindSafe};
#[repr(C)]
pub struct RPoint { pub x: i32, pub y: i32 }
#[no_mangle]
pub extern "C" fn rust_point_sum(p: RPoint) -> i32 { p.x + p.y }
#[no_mangle]
pub extern "C" fn rust_checked_div(a: i32, b: i32) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        if b == 0 { panic!("division by zero"); }
        a / b
    })) {
        Ok(v) => v,
        Err(_) => -1,
    }
}
"#,
    )
    .unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let mut rustc_cmd = Command::new(rustc);
    rustc_cmd
        .args([
            "--crate-type",
            "cdylib",
            "-C",
            "panic=unwind",
            "rustx.rs",
            "-o",
        ])
        .arg(dyn_lib_file("rustx"));
    if cfg!(target_os = "macos") {
        // Match the @rpath install name convention dyld expects.
        rustc_cmd.args([
            "-C",
            &format!(
                "link-arg=-Wl,-install_name,@rpath/{}",
                dyn_lib_file("rustx")
            ),
        ]);
    }
    run(rustc_cmd.current_dir(&dir));
    let source = r#"
module main;
#[repr(C)]
struct RPoint { x: i32, y: i32 }
#[link(name = "rustx")]
extern "C" {
    fn rust_point_sum(p: RPoint) -> i32;
    fn rust_checked_div(a: i32, b: i32) -> i32;
}
fn main() -> i32 {
    let p = RPoint { x: 19, y: 23 };
    print(unsafe { rust_point_sum(p) });
    print(unsafe { rust_checked_div(84, 2) });
    print(unsafe { rust_checked_div(1, 0) });
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n42\n-1\n");
}

#[test]
fn null_pointer_handling() {
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("null");
    std::fs::write(
        dir.join("maybe.c"),
        "static int value = 42;\n\
         int *maybe_value(int present) { return present ? &value : 0; }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "maybe.c", "-o", "maybe.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libmaybe.a", "maybe.o"])
        .current_dir(&dir));
    let source = r#"
module main;
#[link(name = "maybe")]
extern "C" {
    #[ffi(nullable)]
    fn maybe_value(present: i32) -> *mut i32;
}
fn main() -> i32 {
    let missing = unsafe { maybe_value(0) };
    print(is_null(missing));
    print(missing == null);
    let present = unsafe { maybe_value(1) };
    if present != null {
        print(unsafe { *present });
    }
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "true\ntrue\n42\n");
}

#[test]
fn ownership_transfer_alloc_and_release() {
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("owned");
    std::fs::write(
        dir.join("buf.c"),
        "#include <stdlib.h>\n#include <string.h>\n\
         struct Buf { int len; char data[8]; };\n\
         struct Buf *buf_new(void) { struct Buf *b = malloc(sizeof *b); \
           if (!b) return 0; b->len = 42; memcpy(b->data, \"nexa\", 5); return b; }\n\
         int buf_len(struct Buf *b) { return b ? b->len : -1; }\n\
         void buf_free(struct Buf *b) { free(b); }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "buf.c", "-o", "buf.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libbuf.a", "buf.o"])
        .current_dir(&dir));
    let source = r#"
module main;
#[link(name = "buf")]
extern "C" {
    struct Buf;
    #[ffi(owned, release = "buf_free", nullable)]
    fn buf_new() -> *mut Buf;
    fn buf_len(b: *mut Buf) -> i32;
    fn buf_free(#[ffi(owned)] b: *mut Buf);
}
fn main() -> i32 {
    let b = unsafe { buf_new() };
    if is_null(b) { return 1; }
    print(unsafe { buf_len(b) });
    unsafe { buf_free(b) };
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n");
}

#[test]
fn callback_into_nexa() {
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("callback");
    std::fs::write(
        dir.join("apply.c"),
        "int apply(int (*f)(int), int x) { return f(x); }\n\
         int apply_twice(int (*f)(int), int x) { return f(f(x)); }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "apply.c", "-o", "apply.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libapply.a", "apply.o"])
        .current_dir(&dir));
    let source = r#"
module main;
#[link(name = "apply")]
extern "C" {
    fn apply(f: extern "C" fn(i32) -> i32, x: i32) -> i32;
    fn apply_twice(f: extern "C" fn(i32) -> i32, x: i32) -> i32;
}
fn double_it(x: i32) -> i32 { return x * 2; }
fn main() -> i32 {
    print(unsafe { apply(double_it, 21) });
    print(unsafe { apply_twice(double_it, 10) + 2 });
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n42\n");
}

#[test]
fn c_string_argument() {
    if !have("clang") {
        return;
    }
    let dir = temp_dir("cstring");
    let source = r#"
module main;
extern "C" {
    fn strlen(s: *const u8) -> usize;
    fn puts(s: *const u8) -> i32;
}
fn main() -> i32 {
    print(unsafe { strlen("nexa") });
    unsafe { puts("from C") };
    return 0;
}
"#;
    let (stdout, code) = compile_and_run(&dir, source, &CompileOptions::default());
    assert_eq!(code, 0);
    assert_eq!(stdout, "4\nfrom C\n");
}

#[test]
fn missing_symbol_is_nx0405() {
    if !have("clang") {
        return;
    }
    let dir = temp_dir("missing");
    let source = r#"
module main;
extern "C" { fn definitely_not_a_real_symbol_xyz(x: i32) -> i32; }
fn main() -> i32 { return unsafe { definitely_not_a_real_symbol_xyz(1) }; }
"#;
    let file = SourceFile::new("main.nx", source);
    let options = CompileOptions {
        output: dir.join(if cfg!(windows) { "prog.exe" } else { "prog" }),
        ..CompileOptions::default()
    };
    match compile_source(&file, &options) {
        Err(CompileError::Link { diagnostics, .. }) => {
            assert!(
                diagnostics.iter().any(|d| d.code == "NX0405"),
                "expected NX0405, got {diagnostics:?}"
            );
        }
        other => panic!("expected NX0405 link error, got {other:?}"),
    }
}

#[test]
fn unsupported_backend_construct_is_nx0501() {
    if !have("clang") {
        return;
    }
    // Plain aggregate equality is structural natively since v0.5,
    // but an aggregate containing a closure still has no native
    // equality: it must be a clear NX0501 diagnostic, never a
    // silent miscompile.
    let dir = temp_dir("unsupported");
    let exe = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let options = CompileOptions {
        output: exe,
        ..Default::default()
    };
    let source = "module main; struct P { x: i64 } fn main() -> i32 { let a = P { x: 1 }; let b = P { x: 1 }; print(a == b); return 0; }";
    let file = SourceFile::new("main.nx", source);
    compile_source(&file, &options).expect("aggregate equality compiles natively");
    let source = "module main; struct Holder { f: fn(i64) -> i64 } fn inc(x: i64) -> i64 { return x + 1; } fn main() -> i32 { let a = Holder { f: inc }; let b = Holder { f: inc }; print(a == b); return 0; }";
    let file = SourceFile::new("main.nx", source);
    match compile_source(&file, &options) {
        Err(CompileError::Diagnostics(ds)) => {
            assert!(
                ds.iter().any(|d| d.code == "NX0501"),
                "expected NX0501, got {ds:?}"
            );
        }
        other => panic!("expected NX0501 diagnostics, got {other:?}"),
    }
}

#[test]
fn large_struct_byval_sret_and_float_struct() {
    if cfg!(windows) {
        // Aggregate FFI is NX0501 on Windows (Win64 ABI classification
        // not implemented); scalar/pointer FFI tests still run there.
        eprintln!("skipping aggregate FFI test on Windows");
        return;
    }
    if !have("clang") || !have("cc") || !have("ar") {
        return;
    }
    let dir = temp_dir("big-struct");
    std::fs::write(
        dir.join("big.c"),
        "struct Big { long a; long b; long c; };\n\
         long big_sum(struct Big v) { return v.a + v.b + v.c; }\n\
         struct Big big_make(long a, long b, long c) { struct Big v = {a, b, c}; return v; }\n\
         struct Vec { double x; double y; };\n\
         double vec_sum(struct Vec v) { return v.x + v.y; }\n\
         struct Vec vec_make(double x, double y) { struct Vec v = {x, y}; return v; }\n\
         int renamed_impl(int x) { return x + 1; }\n",
    )
    .unwrap();
    run(Command::new("cc")
        .args(["-c", "big.c", "-o", "big.o"])
        .current_dir(&dir));
    run(Command::new("ar")
        .args(["rcs", "libbig.a", "big.o"])
        .current_dir(&dir));
    let source = r#"
module main;
#[repr(C)]
struct Big { a: i64, b: i64, c: i64 }
#[repr(C)]
struct Vec { x: f64, y: f64 }
#[link(name = "big")]
extern "C" {
    fn big_sum(v: Big) -> i64;
    fn big_make(a: i64, b: i64, c: i64) -> Big;
    fn vec_sum(v: Vec) -> f64;
    fn vec_make(x: f64, y: f64) -> Vec;
    #[ffi(symbol = "renamed_impl")]
    fn renamed(x: i32) -> i32;
}
fn main() -> i32 {
    let big = unsafe { big_make(10, 20, 12) };
    print(unsafe { big_sum(big) });
    let v = unsafe { vec_make(20.5, 21.5) };
    print(unsafe { vec_sum(v) });
    print(unsafe { renamed(41) });
    return 0;
}
"#;
    let options = CompileOptions {
        library_dirs: vec![dir.clone()],
        ..CompileOptions::default()
    };
    let (stdout, code) = compile_and_run(&dir, source, &options);
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n42\n42\n");
}

#[test]
fn native_loops_branches_and_pointer_arithmetic() {
    if !have("clang") {
        return;
    }
    let dir = temp_dir("loops");
    let source = r"
module main;
fn fib(n: i32) -> i32 {
    if n < 2 { return n; }
    return fib(n - 1) + fib(n - 2);
}
fn main() -> i32 {
    var total: i64 = 0;
    for i in 1..=10 {
        total += i;
    }
    print(total);
    print(fib(10));
    var values: [i32; 3] = [10, 20, 12];
    let base: *mut i32 = unsafe { &mut values[0] as *mut i32 };
    print(unsafe { *(base + 1) });
    print(unsafe { base[2] });
    var i: i32 = 0;
    while i < 3 {
        i += 1;
    }
    print(i);
    return 0;
}
";
    let (stdout, code) = compile_and_run(&dir, source, &CompileOptions::default());
    assert_eq!(code, 0);
    assert_eq!(stdout, "55\n55\n20\n12\n3\n");
}

#[test]
fn shipped_ffi_examples_typecheck_and_c_abs_runs() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/ffi");
    for entry in std::fs::read_dir(&examples).expect("examples/ffi exists") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "nx") {
            let source = std::fs::read_to_string(&path).expect("read example");
            let file = SourceFile::new(path.to_string_lossy(), source);
            let checked = nexa_mir::check_source(&file);
            assert!(
                checked.diagnostics.is_empty(),
                "{}: {:?}",
                path.display(),
                checked.diagnostics
            );
        }
    }
    if !have("clang") {
        return;
    }
    let dir = temp_dir("example-c-abs");
    let source = std::fs::read_to_string(examples.join("c_abs.nx")).expect("read c_abs");
    let (stdout, code) = compile_and_run(&dir, &source, &CompileOptions::default());
    assert_eq!(code, 0);
    assert_eq!(stdout, "42\n4\nfrom C\n");
}
