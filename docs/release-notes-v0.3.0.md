# NEXA v0.3.0 Release Notes

2026-12-27. Language ergonomics release: string interpolation,
match guards, stricter `?`, did-you-mean diagnostics, and JSON/HTTP
in the standard library. Everything below runs identically on the
VM and the native (LLVM) target and is covered by differential
tests; anything not supported fails with a clear diagnostic.

## NEXA Studio IDE + official logo

v0.3.0 ships **NEXA Studio**, a VSCode-like web IDE (Monaco editor,
NEXA highlighting/completion/snippets, multi-file local projects,
examples gallery, Arabic UI) that runs real NEXA in the browser via
the compiler+VM compiled to WebAssembly — phone-friendly and
deployable as a static site. This release also introduces the
official NEXA logo (blue-purple gradient emblem, `assets/`), used in
the README, Studio branding/favicon, and docs.

## String interpolation

```nexa
let name = "NEXA";
let version: f64 = 0.3;
print(f"hello {name}, version {version}");   // hello NEXA, version 0.3
print(f"literal braces {{{{}}}}");           // literal braces {{}}
```

- One syntax: `f"..."` with `{expr}`. Embedded expressions are
  full expressions — arithmetic, calls, method calls, struct
  literals, `match`, even nested f-strings — evaluated left to
  right.
- Printable types: `String`, `bool`, `char`, `f32`/`f64`, integers
  up to 64 bits (the full `u64` range included), and references to
  those. Values are formatted exactly as `print` formats them
  (`true`/`false`, `%g` floats). Anything else — structs, enums,
  `Vector`, `Option`, `i128`/`u128` — is error `NX0226` with a
  hint to format fields individually.
- Embedded `String` places are borrowed, not moved, so the
  variable stays usable afterwards.
- `{{` and `}}` are literal braces; a lone `}` is `NX0007`.
  There are no format specifiers (`{x:.2}`) yet.
- `nexac fmt` formats f-strings and is idempotent on them.

## Match guards

```nexa
match total() {
    Ok(v) if v > 100 => print("big"),
    Ok(v) => print(f"total = {v}"),
    Err(e) => print(e),
}
```

The guard is checked with the pattern bindings in scope, must be
`bool`, runs only when the pattern matches, and a false guard falls
through to the next arm. Guarded arms never count toward
exhaustiveness, so the unguarded arm above is still required.
Guard bindings must be copy types (`NX0227`): a failed guard must
leave the scrutinee intact for later arms, so binding a `String`
in a guarded arm is rejected — match without a guard and test
inside the arm instead.

## `?` propagation, checked properly

`?` already existed; v0.3.0 makes its checking sound. The enclosing
function must return the same kind (`Option` for `Option`,
`Result` for `Result`) and, for `Result`, the identical error
type. Previously a mismatch type-checked and constructed the wrong
enum on the error path; it is now `NX0223` with an explanation.
There is no implicit error conversion — convert with `match` if
the error types differ.

Also fixed: a match arm that definitely returns no longer
constrains the match result type, so
`match x { Ok(v) => v, Err(_) => { return None; } }` type-checks.

## Ranges and `for`

`for` over `0..n`, `0..=n`, arrays, `Vector<T>` and `String` chars
already worked. What was broken: a stored inclusive range lost its
inclusivity — `let r = 1..=4; for i in r` iterated `1, 2, 3`.
Inclusivity is now part of the type: `Range<T>` and
`RangeInclusive<T>` are distinct, annotatable types, and stored
ranges iterate like the literal that produced them.

## Did-you-mean diagnostics

Mistyped names, fields, methods, types, structs, enum variants and
struct-literal fields now suggest the closest candidate by edit
distance:

```text
error[NX0201]: undefined name `cuont` (did you mean `count`?)
```

Suggestions appear only when a candidate is plausibly a typo, and
never when two candidates are equally close.

## Standard library

### std::json (pure NEXA)

```nexa
use std::json;

let text = "{\"lang\": \"NEXA\", \"version\": 3}";
print(json::is_valid(&text));                    // true
match json::get_string(&text, &"lang") {
    Some(lang) => print(lang),                   // NEXA
    None => print("missing"),
}
print(json::encode_object_str(&keys, &values));  // {"lang":"NEXA",...}
```

`validate` checks a whole document and reports the character
position of the first error (nesting depth at most 128, `\uXXXX`
surrogate pairs checked, lone surrogates rejected). `quote`,
`encode_bool`/`encode_int`/`encode_float` (non-finite encodes as
`null`), `encode_array_i64`/`encode_array_str` and
`encode_object_str`/`encode_object_i64` build JSON text.
`get_string`/`get_int`/`get_float`/`get_bool`/`has_key` read
members of a top-level object (first key wins; scanning stops at
the requested value — call `validate` for whole-document checks),
and `parse_string_array`/`parse_int_array` parse whole top-level
arrays.

There is deliberately no recursive `Json` value type: native
`Vector<T>` supports only `i64`/`String` elements, so a tree type
could not run on both targets today.

### std::http (blocking client)

```nexa
use std::http;

match http::get(&"127.0.0.1", 8080, &"/hello") {
    Ok(response) => print(response.body),
    Err(message) => print(message),
}
```

`get`, `post` and the general `request` run over the TCP
intrinsics and return `Response { status, headers, body }`.
Honest limits: HTTP/1.0 with `Connection: close`, response read
until the server closes; no TLS (https does not work), no redirect
following, no chunked decoding, no compression, no built-in
timeout (use a `resource` timeout contract). Blocking semantics
match `std::networking`. Verified against a loopback server on
both targets.

### std::strings additions

`parse_float` (strict grammar; whitespace, `inf`, `nan`, hex and
overflow are `None`), `bool_to_string`, `char_to_string`, and
`uint_to_string` (full `u64` range). Four intrinsics were appended
to the intrinsic table; the bytecode format is unchanged (still
v3) and old bytecode runs unchanged.

## Also

- `()` unit literal.
- New examples: `examples/interpolation_guards.nx`,
  `examples/stdlib/json.nx` (both verified VM + native).
- Arabic guide (`docs/guide-ar.md`) updated; every snippet in it
  was run on both targets.
- No closures/lambdas yet: named functions are values, captures
  are not supported. This stays future work rather than shipping
  a half version.
