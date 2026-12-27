use nexa_mir::{check_source, dump};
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
    let file = SourceFile::new("test.nx", src);
    let result = check_source(&file);
    assert!(
        result.diagnostics.is_empty(),
        "expected clean, got {:?}",
        result.diagnostics
    );
    assert!(result.mir.is_some());
}

fn mir_dump(src: &str) -> String {
    let file = SourceFile::new("test.nx", src);
    let result = check_source(&file);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    dump(result.mir.as_ref().expect("mir"))
}

// -- MIR structure -----------------------------------------------------------

#[test]
fn hello_mir_dump_has_calls_and_return() {
    let text = mir_dump(include_str!("../../../examples/hello.nx"));
    assert!(text.contains("fn main() -> i32"), "{text}");
    assert!(text.contains("print(\"NEXA is running!\")"), "{text}");
    assert!(text.contains("return;"), "{text}");
    // a + b is a binary rvalue.
    assert!(text.contains(" + "), "{text}");
}

#[test]
fn if_else_lowers_to_switch_and_join() {
    let text = mir_dump(
        "module main;\nfn main() -> i32 { var x: i64 = 0; if x > 1 { x = 2; } else { x = 3; } print(x); return 0; }",
    );
    assert!(text.contains("switch"), "{text}");
    assert!(text.matches("bb").count() >= 4, "{text}");
}

#[test]
fn while_lowers_to_header_loop() {
    let text = mir_dump(
        "module main;\nfn main() -> i32 { var i: i64 = 0; while i < 10 { i += 1; } print(i); return 0; }",
    );
    assert!(text.contains("switch"), "{text}");
    assert!(text.contains("goto bb"), "{text}");
}

#[test]
fn match_lowers_to_discriminant_switches() {
    let text = mir_dump(
        "module main;\nenum Shape { Circle(f64), Empty }\nfn main() -> i32 { let s = Shape::Empty; match s { Circle(r) => print(r), Empty => print(0), } return 0; }",
    );
    assert!(text.contains("discriminant("), "{text}");
    assert!(text.contains("switch"), "{text}");
}

#[test]
fn function_call_is_a_terminator() {
    let text = mir_dump(
        "module main;\nfn add(a: i64, b: i64) -> i64 { return a + b; }\nfn main() -> i32 { let r = add(1, 2); print(r); return 0; }",
    );
    assert!(text.contains("add(1, 2)"), "{text}");
}

#[test]
fn spawn_and_await_are_terminators() {
    let text = mir_dump(
        "module main;\ntask fn worker(id: i32) { print(id); }\nfn main() -> i32 { let a = spawn worker(1); await a; return 0; }",
    );
    assert!(text.contains("spawn worker(1)"), "{text}");
    assert!(text.contains("await"), "{text}");
}

// -- Ownership: valid programs ------------------------------------------------

#[test]
fn hello_is_ownership_clean() {
    clean(include_str!("../../../examples/hello.nx"));
}

#[test]
fn copy_types_can_be_reused() {
    clean("module main;\nfn main() -> i32 { let x: i64 = 5; let y = x; print(x); print(y); return 0; }");
}

#[test]
fn reinitialization_after_move_is_ok() {
    clean("module main;\nfn main() -> i32 { var s = \"a\"; let t = s; print(t); s = \"b\"; print(s); return 0; }");
}

#[test]
fn sequential_mutable_borrows_are_ok() {
    clean("module main;\nfn main() -> i32 { var x: i64 = 1; let a = &mut x; print(a); let b = &mut x; print(b); return 0; }");
}

#[test]
fn many_shared_borrows_are_ok() {
    clean("module main;\nfn main() -> i32 { let x: i64 = 1; let a = &x; let b = &x; print(a); print(b); return 0; }");
}

#[test]
fn disjoint_field_borrows_are_ok() {
    clean("module main;\nstruct Pair { a: String, b: String }\nfn main() -> i32 { var p = Pair { a: \"x\", b: \"y\" }; let x = &mut p.a; let y = &mut p.b; print(x); print(y); return 0; }");
}

#[test]
fn partial_move_leaves_other_fields_usable() {
    clean("module main;\nstruct Pair { a: String, b: String }\nfn main() -> i32 { let p = Pair { a: \"x\", b: \"y\" }; let x = p.a; print(x); print(p.b); return 0; }");
}

#[test]
fn borrow_ends_at_last_use_before_mutation() {
    clean("module main;\nfn main() -> i32 { var x: i64 = 1; let r = &x; print(r); x = 2; print(x); return 0; }");
}

#[test]
fn returning_borrow_of_parameter_reference_is_ok() {
    clean("module main;\nfn f(r: &String) -> &String { return r; }\nfn main() -> i32 { let s = \"x\"; let t = f(&s); print(t); return 0; }");
}

#[test]
fn for_loop_over_range_and_vector_is_clean() {
    clean("module main;\nfn main() -> i32 { for i in 0..10 { print(i); } return 0; }");
}

// -- Ownership: errors ---------------------------------------------------------

#[test]
fn use_after_move_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { let s = \"a\"; let t = s; print(t); print(s); return 0; }",
    );
    assert_eq!(found, vec!["NX0301"]);
}

#[test]
fn move_in_branch_then_use_is_possibly_moved() {
    let found = codes(
        "module main;\nfn main() -> i32 { let s = \"a\"; let c = true; if c { let t = s; print(t); } print(s); return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

#[test]
fn move_inside_loop_then_reuse_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { let s = \"a\"; var i: i64 = 0; while i < 2 { let t = s; print(t); i += 1; } return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

#[test]
fn two_live_mutable_borrows_conflict() {
    let found = codes(
        "module main;\nfn main() -> i32 { var x: i64 = 1; let a = &mut x; let b = &mut x; print(a); print(b); return 0; }",
    );
    assert!(found.contains(&"NX0305"), "{found:?}");
}

#[test]
fn shared_and_mutable_borrow_conflict() {
    let found = codes(
        "module main;\nfn main() -> i32 { var x: i64 = 1; let a = &x; let b = &mut x; print(a); print(b); return 0; }",
    );
    assert!(found.contains(&"NX0305"), "{found:?}");
}

#[test]
fn mutate_while_shared_borrow_live_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { var x: i64 = 1; let r = &x; x = 2; print(r); return 0; }",
    );
    assert!(found.contains(&"NX0304"), "{found:?}");
}

#[test]
fn use_while_mutably_borrowed_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { var x: i64 = 1; let r = &mut x; print(x); print(r); return 0; }",
    );
    assert!(found.contains(&"NX0306"), "{found:?}");
}

#[test]
fn move_while_borrowed_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { let s = \"a\"; let r = &s; let t = s; print(r); print(t); return 0; }",
    );
    assert!(found.contains(&"NX0304"), "{found:?}");
}

#[test]
fn returning_reference_to_local_is_an_error() {
    let found = codes(
        "module main;\nfn f() -> &String { let s = \"x\"; return &s; }\nfn main() -> i32 { return 0; }",
    );
    assert!(found.contains(&"NX0307"), "{found:?}");
}

#[test]
fn move_out_of_borrowed_content_is_an_error() {
    let found = codes(
        "module main;\nfn f(r: &String) -> String { return *r; }\nfn main() -> i32 { return 0; }",
    );
    assert!(found.contains(&"NX0303"), "{found:?}");
}

#[test]
fn borrow_escaping_block_is_an_error() {
    let found = codes(
        "module main;\nfn main() -> i32 { let s = \"a\"; let r = if true { let t = \"x\"; &t } else { &s }; print(r); return 0; }",
    );
    assert!(found.contains(&"NX0308"), "{found:?}");
}

#[test]
fn whole_use_after_partial_move_is_an_error() {
    let found = codes(
        "module main;\nstruct Pair { a: String, b: String }\nfn main() -> i32 { let p = Pair { a: \"x\", b: \"y\" }; let x = p.a; print(x); print(p); return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

#[test]
fn spawn_moves_arguments() {
    let found = codes(
        "module main;\ntask fn worker(s: String) { print(s); }\nfn main() -> i32 { let s = \"x\"; let h = spawn worker(s); print(s); await h; return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

#[test]
fn awaiting_twice_moves_handle() {
    let found = codes(
        "module main;\ntask fn worker() { print(1); }\nfn main() -> i32 { let h = spawn worker(); await h; await h; return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

// -- Pipeline ------------------------------------------------------------------

#[test]
fn pipeline_short_circuits_on_semantic_errors() {
    let file = SourceFile::new(
        "test.nx",
        "module main;\nfn main() -> i32 { let x: i64 = \"no\"; return 0; }",
    );
    let result = check_source(&file);
    assert!(result.has_errors());
    assert!(result.hir.is_none());
    assert!(result.mir.is_none());
    assert!(result
        .diagnostics
        .iter()
        .all(|d| !d.code.starts_with("NX03")));
}

#[test]
fn pipeline_short_circuits_on_parse_errors() {
    let file = SourceFile::new("test.nx", "module main;\nfn main( -> i32 { return 0; }");
    let result = check_source(&file);
    assert!(result.has_errors());
    assert!(result.mir.is_none());
    assert!(result
        .diagnostics
        .iter()
        .all(|d| d.code.starts_with("NX01")));
}

#[test]
fn write_through_mutable_borrow_is_ok() {
    clean("module main;\nfn main() -> i32 { var x: i64 = 1; let r = &mut x; *r = 2; print(x); return 0; }");
}

#[test]
fn mutable_reborrow_is_ok() {
    clean("module main;\nfn main() -> i32 { var x: i64 = 1; let r = &mut x; let s = &mut *r; print(s); print(r); return 0; }");
}

#[test]
fn borrow_of_temporary_is_ok() {
    clean("module main;\nfn main() -> i32 { let r = &\"hi\"; print(r); return 0; }");
}

#[test]
fn for_loop_moves_vector_elements() {
    clean("module main;\nfn main() -> i32 { let v: Vector<String> = [\"a\", \"b\"]; for s in v { print(s); } return 0; }");
}

#[test]
fn all_copy_struct_is_copy() {
    clean("module main;\nstruct Point { x: i64, y: i64 }\nfn main() -> i32 { let p = Point { x: 1, y: 2 }; let q = p; print(p.x); print(q.y); return 0; }");
}

#[test]
fn match_binding_moves_scrutinee() {
    let found = codes(
        "module main;\nfn main() -> i32 { let o: Option<String> = Some(\"x\"); match o { Some(s) => print(s), None => print(0), } print(o); return 0; }",
    );
    assert!(found.contains(&"NX0301"), "{found:?}");
}

#[test]
fn closure_capture_ownership() {
    // Copy capture: the source stays usable.
    clean(
        "module m;
         fn f() -> i64 {
             let base = 10;
             let add = |x: i64| x + base;
             return add(base);
         }",
    );
    // Move capture: using the source afterwards is NX0301.
    let got = codes(
        "module m;
         fn f() -> String {
             let text = \"hi\";
             let g = || text + \"!\";
             print(text);
             return g();
         }",
    );
    assert!(got.contains(&"NX0301"), "got {got:?}");
    // Moving a non-Copy capture out of the environment is rejected.
    let got = codes(
        "module m;
         fn f() -> String {
             let text = \"hi\";
             let g = || text;
             return g();
         }",
    );
    assert!(got.contains(&"NX0303"), "got {got:?}");
    // A closure capturing a reference cannot outlive the referent.
    let got = codes(
        "module m;
         fn make() -> fn() -> i64 {
             let value = 41;
             let reference = &value;
             return || *reference + 1;
         }",
    );
    assert!(!got.is_empty(), "reference capture escape must be rejected");
    // Nested closure capturing a Copy value through the outer closure.
    clean(
        "module m;
         fn f() -> i64 {
             let outer = 100;
             let inner = |x: i64| {
                 let g = |y: i64| x + y + outer;
                 return g(1);
             };
             return inner(10);
         }",
    );
    // Generic function containing a closure monomorphizes.
    let text = mir_dump(
        "module m;
         fn twice<T>(value: T, f: fn(T) -> T) -> T { return f(f(value)); }
         fn main() -> i32 {
             let factor = 3;
             print(twice(2, |x| x * factor));
             return 0;
         }",
    );
    assert!(text.contains("closure $closure$"), "{text}");
}
