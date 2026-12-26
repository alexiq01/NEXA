# Calling C++ from NEXA

There is deliberately **no direct C++ ABI support**: mangled names,
exceptions, templates and class layout are not a stable interface
(`extern "C++"` is diagnostic `NX0406`). Instead, expose a small
`extern "C"` bridge from C++ and declare that in NEXA. Classes become
opaque handles; exceptions are caught inside the bridge and returned as
error codes — they must never cross into NEXA (`NX0408`).

```cpp
// counter.cpp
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
```

Build as a shared library (`g++ -shared -fPIC -std=c++17 counter.cpp -o
libcounter.so`) or a static archive, then declare the bridge in NEXA:

```nexa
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
    print(unsafe { counter_add(c, 2) });          // 42
    var out: i32 = 0;
    print(unsafe { counter_divide(c, 0, &mut out as *mut i32) }); // 2, no throw
    unsafe { counter_free(c) };
    return 0;
}
```

Bridge rules:

- Every entry point is `extern "C"`, catches `...`, and returns an error
  code or nullable pointer.
- No C++ types in the bridge signature: only the FFI-safe types from the
  [ABI matrix](../specs/ffi-spec.md#4-abi-type-compatibility-matrix).
  POD structs may cross as `#[repr(C)]` mirrors; classes cross as
  opaque pointers with explicit create/free functions.
- Ownership is explicit: the create function returns
  `#[ffi(owned, release = "...")]`, the free function takes
  `#[ffi(owned)]`.
