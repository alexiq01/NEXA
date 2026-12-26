use nexa_source::SourceFile;

fn codes(src: &str) -> Vec<&'static str> {
    let file = SourceFile::new("test.nx", src);
    nexa_mir::check_source(&file)
        .diagnostics
        .iter()
        .map(|d| d.code)
        .collect()
}

fn clean(src: &str) {
    let file = SourceFile::new("test.nx", src);
    let result = nexa_mir::check_source(&file);
    assert!(
        result.diagnostics.is_empty(),
        "expected clean, got {:?}",
        result.diagnostics
    );
}

#[test]
fn extern_c_call_inside_unsafe_is_clean() {
    clean(
        r#"
module main;
extern "C" {
    fn abs(value: i32) -> i32;
}
fn main() -> i32 {
    let x = unsafe { abs(-42) };
    print(x);
    return 0;
}
"#,
    );
}

#[test]
fn extern_call_outside_unsafe_is_nx0404() {
    let codes = codes(
        r#"
module main;
extern "C" { fn abs(value: i32) -> i32; }
fn main() -> i32 { return abs(-1); }
"#,
    );
    assert!(codes.contains(&"NX0404"), "{codes:?}");
}

#[test]
fn unsupported_abi_is_nx0401_and_cpp_is_nx0406() {
    assert!(codes(
        r#"module main;
extern "system" { fn f(x: i32) -> i32; }
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0401"));
    assert!(codes(
        r#"module main;
extern "C++" { fn f(x: i32) -> i32; }
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0406"));
}

#[test]
fn ffi_unsafe_types_are_nx0402() {
    for ty in [
        "String",
        "i128",
        "Vector<i32>",
        "Option<i32>",
        "&i32",
        "char",
    ] {
        let src = format!(
            "module main;\nextern \"C\" {{ fn f(x: {ty}) -> i32; }}\nfn main() -> i32 {{ return 0; }}"
        );
        assert!(codes(&src).contains(&"NX0402"), "{ty}: {:?}", codes(&src));
    }
    // Non-repr(C) struct by value and by pointer.
    let src = r#"
module main;
struct Point { x: i32, y: i32 }
extern "C" { fn f(p: Point) -> i32; fn g(p: *const Point) -> i32; }
fn main() -> i32 { return 0; }
"#;
    assert!(codes(src).contains(&"NX0402"), "{:?}", codes(src));
    // repr(C) is fine; opaque behind pointer is fine, by value is not.
    clean(
        r#"
module main;
#[repr(C)]
struct Point { x: i32, y: i32 }
extern "C" {
    struct Handle;
    fn f(p: Point) -> i32;
    fn g(p: *mut Handle) -> i32;
}
fn main() -> i32 { return 0; }
"#,
    );
    assert!(codes(
        r#"
module main;
extern "C" { struct Handle; fn f(h: Handle) -> i32; }
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0402"));
}

#[test]
fn invalid_link_attribute_is_nx0407() {
    assert!(codes(
        r#"
module main;
#[link]
extern "C" { fn f(x: i32) -> i32; }
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0407"));
}

#[test]
fn throws_annotation_is_nx0408() {
    assert!(codes(
        r#"
module main;
extern "C" { #[ffi(throws)] fn f(x: i32) -> i32; }
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0408"));
}

#[test]
fn owned_pointer_must_be_released() {
    let leak = r#"
module main;
extern "C" {
    struct Buf;
    #[ffi(owned, release = "buf_free", nullable)]
    fn buf_new() -> *mut Buf;
    fn buf_free(#[ffi(owned)] p: *mut Buf);
}
fn main() -> i32 {
    let p = unsafe { buf_new() };
    print(is_null(p));
    return 0;
}
"#;
    assert!(codes(leak).contains(&"NX0403"), "{:?}", codes(leak));

    let ok = r#"
module main;
extern "C" {
    struct Buf;
    #[ffi(owned, release = "buf_free", nullable)]
    fn buf_new() -> *mut Buf;
    fn buf_free(#[ffi(owned)] p: *mut Buf);
}
fn main() -> i32 {
    let p = unsafe { buf_new() };
    if is_null(p) { return 1; }
    unsafe { buf_free(p) };
    return 0;
}
"#;
    clean(ok);
}

#[test]
fn double_release_and_wrong_release_are_nx0403() {
    let double = r#"
module main;
extern "C" {
    struct Buf;
    #[ffi(owned, release = "buf_free")]
    fn buf_new() -> *mut Buf;
    fn buf_free(#[ffi(owned)] p: *mut Buf);
}
fn main() -> i32 {
    let p = unsafe { buf_new() };
    unsafe { buf_free(p) };
    unsafe { buf_free(p) };
    return 0;
}
"#;
    assert!(codes(double).contains(&"NX0403"), "{:?}", codes(double));

    let missing_release_decl = r#"
module main;
extern "C" {
    struct Buf;
    #[ffi(owned, release = "nope_free")]
    fn buf_new() -> *mut Buf;
}
fn main() -> i32 { return 0; }
"#;
    assert!(
        codes(missing_release_decl).contains(&"NX0405"),
        "{:?}",
        codes(missing_release_decl)
    );
}

#[test]
fn owned_without_release_is_nx0403() {
    assert!(codes(
        r#"
module main;
extern "C" {
    struct Buf;
    #[ffi(owned)]
    fn buf_new() -> *mut Buf;
}
fn main() -> i32 { return 0; }"#
    )
    .contains(&"NX0403"));
}

#[test]
fn pointer_deref_requires_unsafe_and_null_checks_work() {
    let bad = r"
module main;
fn main() -> i32 {
    var x: i32 = 7;
    let p: *mut i32 = unsafe { &mut x as *mut i32 };
    return *p;
}
";
    assert!(codes(bad).contains(&"NX0404"), "{:?}", codes(bad));

    clean(
        r"
module main;
fn main() -> i32 {
    var x: i32 = 7;
    let p: *mut i32 = unsafe { &mut x as *mut i32 };
    let q: *mut i32 = null;
    if is_null(q) && p != null {
        unsafe { *p = 9; }
    }
    return x;
}
",
    );
}

#[test]
fn callback_signature_is_accepted() {
    clean(
        r#"
module main;
extern "C" {
    fn apply(f: extern "C" fn(i32) -> i32, x: i32) -> i32;
}
fn double_it(x: i32) -> i32 { return x * 2; }
fn main() -> i32 {
    return unsafe { apply(double_it, 21) };
}
"#,
    );
}

#[test]
fn vm_target_rejects_native_ffi() {
    let src = r#"
module main;
extern "C" { fn abs(value: i32) -> i32; }
fn main() -> i32 { return unsafe { abs(-1) }; }
"#;
    let file = SourceFile::new("test.nx", src);
    let parsed = nexa_parser::parse(&file);
    let semantic = nexa_semantic::analyze(&parsed.program);
    let diagnostics = nexa_ffi::check_target(nexa_ffi::Target::Vm, &parsed.program, &semantic);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "NX0401");
    assert_eq!(
        nexa_ffi::check_target(nexa_ffi::Target::Native, &parsed.program, &semantic),
        Vec::new()
    );
}
