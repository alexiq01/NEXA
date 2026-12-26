use nexa_semantic::check_source;
use nexa_source::SourceFile;

fn codes(src: &str) -> Vec<&'static str> {
    let file = SourceFile::new("test.nx", src);
    check_source(&file)
        .diagnostics
        .iter()
        .map(|d| d.code)
        .collect()
}

fn clean(src: &str) {
    let got = codes(src);
    assert!(
        got.is_empty(),
        "expected no errors, got {got:?} for:\n{src}"
    );
}

fn has(src: &str, code: &str) {
    let got = codes(src);
    assert!(
        got.contains(&code),
        "expected {code}, got {got:?} for:\n{src}"
    );
}

#[test]
fn hello_program_checks_clean() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/hello.nx");
    let src = std::fs::read_to_string(path).expect("examples/hello.nx must exist");
    clean(&src);
}

#[test]
fn inference_and_literal_adoption() {
    clean(
        "module m;
         fn main() -> i32 {
             let a = 100;
             let b: i32 = 200;
             let c: i8 = 12 + 30;
             let d = a + 1;
             var e: f32 = 1.5;
             e = 2.5;
             print(d);
             return b;
         }",
    );
}

#[test]
fn undefined_names_and_types() {
    has("module m; fn f() { let x = missing; }", "NX0201");
    has("module m; fn f(x: Nope) { }", "NX0202");
    has("module m; fn f() { nosuchfn(1); }", "NX0201");
    // Use before declaration in the same scope.
    has("module m; fn f() { let a = b; let b = 1; }", "NX0201");
}

#[test]
fn duplicate_definitions() {
    has("module m; fn f() {} fn f() {}", "NX0203");
    has(
        "module m; struct S { x: i64 } struct S { y: i64 }",
        "NX0203",
    );
}

#[test]
fn type_mismatches() {
    has("module m; fn f() { let x: i64 = \"text\"; }", "NX0204");
    has(
        "module m; fn g(a: i64) {} fn f() { g(\"text\"); }",
        "NX0204",
    );
    // No implicit numeric conversion.
    has(
        "module m; fn f() { let a: i32 = 1; let b: i64 = a; }",
        "NX0204",
    );
}

#[test]
fn immutability() {
    has("module m; fn f() { let x = 1; x = 2; }", "NX0205");
    has(
        "module m; const MAX: i64 = 10; fn f() { MAX = 11; }",
        "NX0205",
    );
    has("module m; fn f(x: i64) { x = 2; }", "NX0205");
    clean("module m; fn f(var x: i64) { x = 2; print(x); }");
    clean("module m; fn f() { var x = 1; x += 2; x -= 1; print(x); }");
}

#[test]
fn arity() {
    has(
        "module m; fn g(a: i64, b: i64) {} fn f() { g(1); }",
        "NX0206",
    );
    has("module m; fn f() { print(1, 2); }", "NX0206");
}

#[test]
fn literal_ranges() {
    has("module m; fn f() { let x: i8 = 200; }", "NX0207");
    has("module m; fn f() { let x: u8 = 0x1FF; }", "NX0207");
    has(
        "module m; fn f() { let x = 99999999999999999999999999; }",
        "NX0207",
    );
    has("module m; fn f() { let x = 200i8; }", "NX0207");
    clean("module m; fn f() { let x: i8 = -128; let y: u8 = 0b1111_1111; print(x); print(y); }");
}

#[test]
fn operator_rules() {
    has("module m; fn f() { let x = 1 + true; }", "NX0208");
    has("module m; fn f() { let x = 1.5 % 2.0; }", "NX0208");
    has("module m; fn f() { let x = true && 1; }", "NX0208");
    has(
        "module m; fn f() { let a: i32 = 1; let b: i64 = 2; let c = a + b; }",
        "NX0208",
    );
    clean("module m; fn f() -> bool { let a = 1 < 2; let b = a && true; return b; }");
}

#[test]
fn conditions_must_be_bool() {
    has("module m; fn f() { if 1 { print(1); } }", "NX0209");
    has("module m; fn f() { while \"x\" { break; } }", "NX0209");
}

#[test]
fn break_continue_outside_loop() {
    has("module m; fn f() { break; }", "NX0210");
    has("module m; fn f() { continue; }", "NX0210");
    clean("module m; fn f() { loop { break; } while true { continue; } }");
}

#[test]
fn return_checks() {
    has("module m; fn f() -> i64 { return \"x\"; }", "NX0211");
    has("module m; fn f() { return 1; }", "NX0211");
    has("module m; fn f() -> i64 { let x = 1; }", "NX0211");
    has("module m; fn f() -> i64 { return; }", "NX0211");
    clean("module m; fn f() -> i64 { 42 }");
    clean("module m; fn f(x: bool) -> i64 { if x { return 1; } else { return 2; } }");
}

#[test]
fn fields_and_methods() {
    clean(
        "module m;
         struct Point { x: f64, y: f64 }
         impl Point { fn sum(self: &Self) -> f64 { return self.x + self.y; } }
         fn f() -> f64 { let p = Point { x: 1.0, y: 2.0 }; return p.sum(); }",
    );
    has(
        "module m; struct P { x: i64 } fn f() { let p = P { x: 1 }; print(p.z); }",
        "NX0212",
    );
    has("module m; fn f() { let x = 1; x(); }", "NX0213");
}

#[test]
fn indexing() {
    clean("module m; fn f() -> i64 { let a = [1, 2, 3]; return a[0]; }");
    has(
        "module m; fn f() { let a = [1, 2]; print(a[\"x\"]); }",
        "NX0214",
    );
    has("module m; fn f() { let a = 5; print(a[0]); }", "NX0214");
}

#[test]
fn struct_literal_fields() {
    has(
        "module m; struct P { x: i64, y: i64 } fn f() { let p = P { x: 1 }; }",
        "NX0215",
    );
    has(
        "module m; struct P { x: i64 } fn f() { let p = P { x: 1, x: 2 }; }",
        "NX0215",
    );
    has(
        "module m; struct P { x: i64 } fn f() { let p = P { z: 1 }; }",
        "NX0215",
    );
    has(
        "module m; struct P { x: i64 } fn f() { let p = P { x: \"s\" }; }",
        "NX0204",
    );
}

#[test]
fn const_expressions() {
    clean(
        "module m; const A: i64 = 10; const B: i64 = A * 2 + 1;
         fn f() -> i64 { return B; }",
    );
    has(
        "module m; fn g() -> i64 { return 1; } const A: i64 = g();",
        "NX0216",
    );
    has("module m; const A: i64 = \"x\";", "NX0204");
}

#[test]
fn spawn_and_await() {
    clean(
        "module m;
         task fn worker(id: i32) -> i32 { return id * 2; }
         fn main() -> i32 {
             let a = spawn worker(21);
             let result = await a;
             return result;
         }",
    );
    has(
        "module m; fn worker() {} fn f() { let a = spawn worker(); }",
        "NX0217",
    );
    has("module m; fn f() { let x = await 5; }", "NX0217");
}

#[test]
fn resource_blocks() {
    clean(
        "module m;
         resource system { memory: 256 MiB; cpu: 2 cores; timeout: 10 seconds; }
         fn main() -> i32 { return 0; }",
    );
    has("module m; resource r { disk: 10 GiB; }", "NX0218");
    has("module m; resource r { memory: 10 seconds; }", "NX0218");
    has(
        "module m; resource r { cpu: 2 cores; cpu: 4 cores; }",
        "NX0218",
    );
    has("module m; resource r { timeout: 0 seconds; }", "NX0218");
}

#[test]
fn main_signature() {
    clean("module m; fn main() -> i32 { return 0; }");
    clean("module m; fn helper() {}"); // library module: no main is fine
    has("module m; fn main() { }", "NX0219");
    has("module m; fn main(x: i32) -> i32 { return x; }", "NX0219");
    has("module m; fn main() -> i64 { return 0; }", "NX0219");
}

#[test]
fn enums_and_match() {
    clean(
        "module m;
         enum Shape { Circle(f64), Rect(f64, f64), Empty }
         fn area(s: Shape) -> f64 {
             return match s {
                 Circle(r) => r * r,
                 Rect(w, h) => w * h,
                 Empty => 0.0,
             };
         }
         fn f() -> Shape { return Shape::Circle(1.5); }",
    );
    // Non-exhaustive.
    has(
        "module m;
         enum Shape { Circle(f64), Empty }
         fn f(s: Shape) -> i64 {
             return match s { Circle(r) => 1 };
         }",
        "NX0220",
    );
    // Pattern type mismatch.
    has(
        "module m; fn f(x: i64) -> i64 { return match x { \"s\" => 1, _ => 2 }; }",
        "NX0220",
    );
    // Arm type mismatch.
    has(
        "module m; fn f(x: bool) -> i64 { return match x { true => 1, false => \"s\" }; }",
        "NX0204",
    );
    // Variant construction arity/types.
    has(
        "module m; enum S { A(i64) } fn f() -> S { return S::A(1, 2); }",
        "NX0206",
    );
    has(
        "module m; enum S { A(i64) } fn f() -> S { return S::A(\"x\"); }",
        "NX0204",
    );
}

#[test]
fn option_result_and_try() {
    clean(
        "module m;
         fn find(x: i64) -> Option<i64> {
             if x > 0 { return Some(x); }
             return None;
         }
         fn use_it() -> Option<i64> {
             let v = find(3)?;
             return Some(v + 1);
         }",
    );
    has(
        "module m; fn f() -> i64 { let v = 5?; return v; }",
        "NX0223",
    );
    has(
        "module m;
         fn find() -> Option<i64> { return Some(1); }
         fn f() -> i64 { let v = find()?; return v; }",
        "NX0223",
    );
}

#[test]
fn for_loops() {
    clean(
        "module m;
         fn f() -> i64 {
             var total = 0;
             for i in 0..10 { total += i; }
             for x in [1, 2, 3] { total += x; }
             return total;
         }",
    );
    has("module m; fn f() { for x in 5 { print(x); } }", "NX0221");
}

#[test]
fn borrow_and_deref() {
    clean(
        "module m;
         fn read(r: &i64) -> i64 { return *r; }
         fn f() -> i64 { var x = 5; let r = &x; return read(r); }",
    );
    has("module m; fn f() { let x = 5; print(*x); }", "NX0222");
    has("module m; fn f() { let x = 5; let r = &mut x; }", "NX0222");
    // &mut coerces to &.
    clean(
        "module m;
         fn read(r: &i64) -> i64 { return *r; }
         fn f() -> i64 { var x = 5; return read(&mut x); }",
    );
}

#[test]
fn generics() {
    clean(
        "module m;
         fn identity<T>(value: T) -> T { return value; }
         fn f() -> i64 { return identity(42); }",
    );
    has(
        "module m; fn f() { let x: Option<i64, i64> = None; }",
        "NX0224",
    );
    has(
        "module m; struct Box<T> { value: T } fn f() { let b: Box = Box { value: 1 }; }",
        "NX0224",
    );
}

#[test]
fn shadowing_and_scopes() {
    clean(
        "module m;
         fn f() -> i64 {
             let x = 1;
             if true { let x = 2; print(x); }
             return x;
         }",
    );
    // Inner binding does not leak out.
    has(
        "module m; fn f() { if true { let y = 1; } print(y); }",
        "NX0201",
    );
}

#[test]
fn multiple_errors_without_cascades() {
    let src = "module m;
               fn f() {
                   let a = missing;
                   let b = a + 1;
                   print(b);
                   let c: i8 = 999;
                   break;
               }";
    let got = codes(src);
    // Exactly: undefined name, literal range, break outside loop.
    // `a + 1` must not cascade from the undefined `a`.
    assert_eq!(got, vec!["NX0201", "NX0207", "NX0210"], "got {got:?}");
}

#[test]
fn trait_and_impl() {
    clean(
        "module m;
         struct Circle { radius: f64 }
         trait Area { fn area(self: &Self) -> f64; }
         impl Area for Circle {
             fn area(self: &Self) -> f64 { return self.radius * self.radius; }
         }
         fn f() -> f64 { let c = Circle { radius: 2.0 }; return c.area(); }",
    );
}

#[test]
fn imports_resolve_to_unknown_without_error() {
    clean(
        "module m;
         use std::io::File;
         fn f(file: File) { print(file); }",
    );
}
