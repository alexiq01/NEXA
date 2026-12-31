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
    // `cpu` cores (parallelism) and instructions (per-task budget)
    // are independent slots and may coexist; duplicates of either
    // slot, and unknown cpu units, are still NX0218.
    clean(
        "module m;
         resource system { cpu: 2 cores; cpu: 1000000 instructions; }
         fn main() -> i32 { return 0; }",
    );
    has(
        "module m; resource r { cpu: 10 instructions; cpu: 20 instructions; }",
        "NX0218",
    );
    has("module m; resource r { cpu: 5 widgets; }", "NX0218");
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

#[test]
fn interpolated_strings_type_check() {
    clean(
        "module m;\n\
         fn f(name: &String, n: i32, big: u64, ok: bool) -> String {\n\
             return f\"{name} {n} {big} {ok} {3.5} {'x'} {{}}\";\n\
         }",
    );
    // Aggregates and 128-bit integers are not printable.
    has(
        "module m; struct P { pub x: i64 } fn f(p: P) -> String { return f\"{p}\"; }",
        "NX0226",
    );
    has(
        "module m; fn f(v: i128) -> String { return f\"{v}\"; }",
        "NX0226",
    );
    has(
        "module m; fn f(v: Vector<i64>) -> String { return f\"{v}\"; }",
        "NX0226",
    );
}

#[test]
fn try_requires_matching_enum_and_error_type() {
    // Result `?` inside an Option function (and vice versa) would
    // construct the wrong enum on the error path.
    has(
        "module m;\n\
         fn f() -> Option<i64> { let r: Result<i64, String> = Ok(1); let v = r?; return Some(v); }",
        "NX0223",
    );
    has(
        "module m;\n\
         fn f() -> Result<i64, String> { let o: Option<i64> = Some(1); let v = o?; return Ok(v); }",
        "NX0223",
    );
    // Error types must match exactly; there is no conversion.
    has(
        "module m;\n\
         fn f() -> Result<i64, i64> { let r: Result<i64, String> = Ok(1); let v = r?; return Ok(v); }",
        "NX0223",
    );
    clean(
        "module m;\n\
         fn f() -> Result<i64, String> { let r: Result<i64, String> = Ok(1); let v = r?; return Ok(v); }",
    );
}

#[test]
fn match_guards() {
    clean(
        "module m;\n\
         fn f(v: Option<i64>) -> i64 {\n\
             match v {\n\
                 Some(x) if x > 10 => 2,\n\
                 Some(x) => x,\n\
                 None => 0,\n\
             }\n\
         }",
    );
    // A guarded arm does not count toward exhaustiveness.
    has(
        "module m;\n\
         fn f(v: Option<i64>) -> i64 {\n\
             match v { Some(x) if x > 10 => 2, None => 0 }\n\
         }",
        "NX0220",
    );
    // Guard must be bool.
    has(
        "module m; fn f(v: i64) -> i64 { match v { x if x => 1, _ => 0 } }",
        "NX0209",
    );
    // Guard bindings must be copy types.
    has(
        "module m;\n\
         fn f(v: Option<String>) -> i64 {\n\
             match v { Some(s) if true => 1, Some(_) => 2, None => 0 }\n\
         }",
        "NX0227",
    );
}

#[test]
fn did_you_mean_suggestions() {
    let file = SourceFile::new(
        "test.nx",
        "module m;\n\
         struct Point { pub width: i64, pub height: i64 }\n\
         fn f() -> i64 {\n\
             let count = 1;\n\
             let p = Point { width: 2, height: 3 };\n\
             return cuont + p.widht;\n\
         }",
    );
    let result = check_source(&file);
    let helps: Vec<String> = result
        .diagnostics
        .iter()
        .filter_map(|d| d.help.clone())
        .collect();
    assert!(
        helps.iter().any(|h| h == "did you mean `count`?"),
        "{helps:?}"
    );
    assert!(
        helps.iter().any(|h| h == "did you mean `width`?"),
        "{helps:?}"
    );
    // A far-off name gets the generic help, not a guess.
    let file = SourceFile::new("test.nx", "module m; fn f() { print(zzzzzz); }");
    let result = check_source(&file);
    assert!(
        result.diagnostics.iter().all(|d| !d
            .help
            .as_deref()
            .unwrap_or("")
            .contains("did you mean")),
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn range_types_and_unit_literal() {
    clean(
        "module m;\n\
         fn f() -> i64 {\n\
             let r: RangeInclusive<i64> = 1..=3;\n\
             var total = 0;\n\
             for i in r { total += i; }\n\
             let u: Unit = ();\n\
             return total;\n\
         }",
    );
    // Inclusive and exclusive ranges are different types.
    has("module m; fn f() { let r: Range<i64> = 1..=3; }", "NX0204");
}

#[test]
fn closure_inference_and_captures() {
    // Inference from the expected function type.
    clean(
        "module m;
         fn apply(f: fn(i64) -> i64, x: i64) -> i64 { return f(x); }
         fn main() -> i32 {
             let base = 10;
             print(apply(|x| x + base, 1));
             let add = |x: i64| x + base;
             print(add(2));
             print(base);
             return 0;
         }",
    );
    // No annotation and no expected type: NX0228.
    has("module m; fn f() { let g = |x| x + 1; }", "NX0228");
    // Arity mismatch against the expected type.
    has(
        "module m;
         fn apply(f: fn(i64) -> i64) -> i64 { return f(1); }
         fn f() { apply(|x, y| x + y); }",
        "NX0228",
    );
    // Duplicate parameters.
    has("module m; fn f() { let g = |x: i64, x: i64| x; }", "NX0203");
    // Assigning to an immutable capture.
    has(
        "module m;
         fn f() {
             let count = 0;
             let g = || { count += 1; count };
         }",
        "NX0205",
    );
    // Mutable capture assignment is fine.
    clean(
        "module m;
         fn f() -> i64 {
             var count = 0;
             let g = || { count += 1; count };
             return g();
         }",
    );
    // Closures are not equatable and cannot be cast to a pointer.
    has(
        "module m;
         fn f() -> bool {
             let a = |x: i64| x;
             let b = |x: i64| x;
             return a == b;
         }",
        "NX0228",
    );
    has(
        "module m;
         fn f() {
             let a = |x: i64| x;
             let p = a as *const i64;
         }",
        "NX0208",
    );
    // A closure cannot stand in for an extern "C" function pointer.
    has(
        "module m;
         fn register(cb: extern \"C\" fn(i64) -> i64) { }
         fn f() { register(|x| x); }",
        "NX0228",
    );
    // Closures cannot return references.
    has(
        "module m;
         fn f() {
             let value = 1;
             let g = || &value;
         }",
        "NX0228",
    );
    // break/continue cannot cross a closure boundary.
    assert_ne!(
        codes(
            "module m;
         fn f() {
             while true {
                 let g = || { break; };
             }
         }"
        ),
        Vec::<&str>::new()
    );
}

#[test]
fn generic_bounds_ord_and_eq() {
    clean(
        "module m;
         fn smaller<T: Ord>(a: T, b: T) -> T {
             if a < b { return a; }
             return b;
         }
         fn same<T: Eq>(a: &T, b: &T) -> bool { return *a == *b; }
         fn f() -> i64 {
             print(smaller(3, 7));
             print(smaller(\"b\", \"a\"));
             print(same(&1, &1));
             return 0;
         }",
    );
    // Operators on an unbounded type parameter are rejected.
    assert_ne!(
        codes(
            "module m;
         fn smaller<T>(a: T, b: T) -> T {
             if a < b { return a; }
             return b;
         }"
        ),
        Vec::<&str>::new()
    );
    // Arithmetic has no bound yet, even with Ord.
    assert_ne!(
        codes(
            "module m;
         fn add<T: Ord>(a: T, b: T) -> T { return a + b; }"
        ),
        Vec::<&str>::new()
    );
    // Unknown bound name.
    has(
        "module m;
         fn f<T: Clone>(value: T) -> T { return value; }",
        "NX0229",
    );
    // Instantiating with a type that does not satisfy the bound.
    has(
        "module m;
         struct Pair { x: i64 }
         fn smaller<T: Ord>(a: T, b: T) -> T {
             if a < b { return a; }
             return b;
         }
         fn f() {
             let p = smaller(Pair { x: 1 }, Pair { x: 2 });
         }",
        "NX0229",
    );
    // A generic caller must declare the bound it forwards.
    has(
        "module m;
         fn smaller<T: Ord>(a: T, b: T) -> T {
             if a < b { return a; }
             return b;
         }
         fn forward<U>(a: U, b: U) -> U { return smaller(a, b); }",
        "NX0229",
    );
    clean(
        "module m;
         fn smaller<T: Ord>(a: T, b: T) -> T {
             if a < b { return a; }
             return b;
         }
         fn forward<U: Ord>(a: U, b: U) -> U { return smaller(a, b); }",
    );
}

// -- v1.1: Box<dyn Trait>, lazy futures, or/struct/tuple patterns ---------

#[test]
fn box_dyn_coercion_and_methods_check_clean() {
    clean(
        "module m;
         trait Shape { fn area(self: &Self) -> i64; }
         struct Sq { side: i64 }
         impl Shape for Sq {
             fn area(self: &Self) -> i64 { return self.side * self.side; }
         }
         fn make() -> Box<dyn Shape> { return Sq { side: 2 }; }
         fn main() -> i32 {
             let shapes: Vector<Box<dyn Shape>> = [Sq { side: 3 }, make()];
             var total: i64 = 0;
             for shape in shapes { total += shape.area(); }
             print(total);
             return 0;
         }",
    );
}

#[test]
fn box_dyn_rejects_non_implementor_and_borrowed_value() {
    // Concrete type does not implement the trait.
    has(
        "module m;
         trait Shape { fn area(self: &Self) -> i64; }
         struct Rock { weight: i64 }
         fn main() -> i32 {
             let boxed: Box<dyn Shape> = Rock { weight: 1 };
             return 0;
         }",
        "NX0229",
    );
    // Boxing a reference instead of the owned value.
    assert_ne!(
        codes(
            "module m;
             trait Shape { fn area(self: &Self) -> i64; }
             struct Sq { side: i64 }
             impl Shape for Sq {
                 fn area(self: &Self) -> i64 { return self.side; }
             }
             fn main() -> i32 {
                 let sq = Sq { side: 2 };
                 let boxed: Box<dyn Shape> = &sq;
                 return 0;
             }"
        ),
        Vec::<&str>::new()
    );
}

#[test]
fn user_generic_box_struct_still_works() {
    // `Box<T>` for non-dyn T is an ordinary user struct (v1.0 code).
    clean(
        "module m;
         struct Box<T> { value: T }
         fn main() -> i32 {
             let boxed = Box { value: 41 };
             print(boxed.value + 1);
             return 0;
         }",
    );
}

#[test]
fn lazy_future_checks_clean_and_rejects_plain_fn() {
    clean(
        "module m;
         async fn work(x: i64) -> i64 { return x * 2; }
         fn main() -> i32 {
             let future: Future<i64> = lazy work(21);
             print(await future);
             let other = lazy work(1);
             let handle = other.spawn();
             print(await handle);
             return 0;
         }",
    );
    assert_ne!(
        codes(
            "module m;
             fn plain(x: i64) -> i64 { return x; }
             fn main() -> i32 {
                 let future = lazy plain(1);
                 print(await future);
                 return 0;
             }"
        ),
        Vec::<&str>::new()
    );
}

#[test]
fn or_pattern_binding_mismatch_is_nx0220() {
    has(
        "module m;
         fn main() -> i32 {
             let r: Result<i64, i64> = Ok(1);
             let value = match r { Ok(x) | Err(y) => x };
             print(value);
             return 0;
         }",
        "NX0220",
    );
    clean(
        "module m;
         fn main() -> i32 {
             let r: Result<i64, i64> = Ok(1);
             let value = match r { Ok(x) | Err(x) => x };
             print(value);
             return 0;
         }",
    );
}

#[test]
fn struct_pattern_must_name_every_field_without_rest() {
    has(
        "module m;
         struct Point { x: i64, y: i64 }
         fn main() -> i32 {
             let p = Point { x: 1, y: 2 };
             let value = match p { Point { x } => x };
             print(value);
             return 0;
         }",
        "NX0220",
    );
    clean(
        "module m;
         struct Point { x: i64, y: i64 }
         fn main() -> i32 {
             let p = Point { x: 1, y: 2 };
             let value = match p { Point { x, .. } => x };
             print(value);
             return 0;
         }",
    );
}
