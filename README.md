# NEXA

**Next-generation Execution Architecture** — a new systems programming
language with a hybrid execution model and a first-class resource system.

NEXA programs compile to **native code through LLVM** or to **bytecode for
the NEXA VM**, with identical semantics on both targets. Programs can
declare the resources they need (`memory`, `cpu`, `timeout`) as checked
contracts in the source itself.

```nexa
module main;

fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    let result = a + b;

    print("NEXA is running!");
    print(result);

    return 0;
}
```

Expected output (target for v0.1.0):

```
NEXA is running!
300
```

## Status

NEXA is under active development, milestone by milestone. What exists today
is marked honestly; nothing is advertised before it works and is tested.

| Milestone | Component | Status |
|---|---|---|
| 1 | Language specification v1, grammar, architecture, ADRs | ✅ Done |
| 2 | Lexer (`nexa-lexer`) + source/diagnostics (`nexa-source`) | ✅ Done |
| 3 | Parser + AST (`nexa-parser`) | ✅ Done |
| 4 | Semantic analysis + type checker (`nexa-semantic`) | ✅ Done |
| 5 | HIR, MIR, ownership analysis (`nexa-hir`, `nexa-mir`) | ✅ Done |
| 6 | Bytecode + NEXA VM | ⏳ Next |
| 7 | LLVM native backend | Planned |
| 8 | Runtime, tasks, resource enforcement | Planned |
| 9 | Standard library, `nexac` CLI, NPMX package manager | Planned |
| 10 | Benchmarks, security review, v1.0 preparation | Planned |

## Language at a glance

- Static, strong typing with inference where unambiguous
- `let` (immutable), `var` (mutable), `const` (compile-time)
- Integers `i8`–`i128` / `u8`–`u128`, `f32`/`f64`, `bool`, `char`,
  `String`, `Array`, `Vector`, `Option`, `Result`
- Ownership, move semantics, borrowing and lifetimes — no mandatory GC
- `task fn`, `spawn`, `await` with a real runtime scheduler
- `resource` contracts validated by the compiler, enforced by the runtime
  where the OS allows
- Errors as values (`Option`/`Result`), no exceptions by default
- Diagnostics with file, line, column, stable error codes and source context

See [specs/language-spec-v1.md](specs/language-spec-v1.md) and
[specs/grammar.md](specs/grammar.md).

## Building

The compiler is written in Rust (stable, edition 2021).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

## Repository layout

```
compiler/source/   SourceFile, Span, Diagnostic
compiler/lexer/    Tokenizer for .nx files
compiler/parser/   Recursive-descent parser and AST
compiler/semantic/ Name resolution and type checking
compiler/hir/      Typed, desugared high-level IR
compiler/mir/      Control-flow-graph MIR and ownership analysis
specs/             Language specification and grammar
docs/              Architecture and decision records (ADRs)
examples/          Example .nx programs
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Commits follow
[Conventional Commits](https://www.conventionalcommits.org/).

## License

Apache-2.0 — see [LICENSE](LICENSE).
