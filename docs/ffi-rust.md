# Calling Rust from NEXA

Rust libraries expose a C ABI exactly like C++ does: `#[no_mangle]
pub extern "C"` functions and `#[repr(C)]` structs, built as a `cdylib`
or `staticlib`. Panics must not unwind into NEXA — either build with
`panic = "abort"` or `catch_unwind` at the boundary and return an error
code.

```rust
// rustx.rs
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
```

```sh
rustc --crate-type cdylib -C panic=unwind rustx.rs -o librustx.so
# or: rustc --crate-type staticlib rustx.rs -o librustx.a
```

```nexa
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
    print(unsafe { rust_point_sum(p) });        // 42
    print(unsafe { rust_checked_div(1, 0) });   // -1, panic caught in Rust
    return 0;
}
```

Rules:

- Only FFI-safe types cross (see the
  [ABI matrix](../specs/ffi-spec.md#4-abi-type-compatibility-matrix)):
  no `String`, `Vec`, `Option`, references, or non-`repr(C)` structs.
- Opaque Rust types cross as raw pointers created with `Box::into_raw`
  and released by an exported free function (`Box::from_raw`); declare
  the pair with `#[ffi(owned, release = "...")]` / `#[ffi(owned)]`.
- A `staticlib` may need `-lpthread -ldl` on Linux depending on what it
  uses; add them through driver library options if the linker asks.
