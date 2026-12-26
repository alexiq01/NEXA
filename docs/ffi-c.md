# Calling C from NEXA

Declare the functions you need in an `extern "C"` block, name the library
with `#[link]`, and call inside `unsafe`. Full rules:
[specs/ffi-spec.md](../specs/ffi-spec.md).

```nexa
module main;

#[link(name = "m")]
extern "C" {
    fn abs(value: i32) -> i32;
    fn strlen(s: *const u8) -> usize;
    fn puts(s: *const u8) -> i32;
}

fn main() -> i32 {
    print(unsafe { abs(-42) });
    print(unsafe { strlen("nexa") });   // string literal = C string
    unsafe { puts("from C") };
    return 0;
}
```

## Structs

Mirror the C struct with `#[repr(C)]`; fields must be FFI-safe. Passing
by value, returning by value, and mutating through a pointer all follow
the platform C ABI:

```nexa
#[repr(C)]
struct Point { x: i32, y: i32 }

extern "C" {
    fn point_sum(p: Point) -> i32;
    fn point_move(p: *mut Point, dx: i32, dy: i32);
}
```

## Opaque handles and ownership

```nexa
extern "C" {
    struct Buf;
    #[ffi(owned, release = "buf_free", nullable)]
    fn buf_new() -> *mut Buf;
    fn buf_len(#[ffi(borrowed)] b: *mut Buf) -> i32;
    fn buf_free(#[ffi(owned)] b: *mut Buf);
}

fn main() -> i32 {
    let b = unsafe { buf_new() };
    if is_null(b) { return 1; }
    print(unsafe { buf_len(b) });
    unsafe { buf_free(b) };   // forgetting this is NX0403
    return 0;
}
```

## Callbacks

A NEXA function coerces to an `extern "C" fn` pointer:

```nexa
extern "C" {
    fn apply(f: extern "C" fn(i32) -> i32, x: i32) -> i32;
}
fn double_it(x: i32) -> i32 { return x * 2; }
// unsafe { apply(double_it, 21) } == 42
```

## Linking

`#[link(name = "foo")]` links `-lfoo` (static `.a` or dynamic `.so`,
whichever the linker finds). Library directories, rpath, include
directories and extra object/archive inputs are `CompileOptions` driver
options in `nexa-llvm`. A missing symbol is reported as `NX0405` against
the declaration.
