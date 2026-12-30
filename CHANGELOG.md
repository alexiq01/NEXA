# Changelog

All notable changes to NEXA are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.1.0] - 2026-12-30

By Yassin T. Ibrahim, inventor of NEXA. Backward compatible with
1.0.0 (see [docs/stability.md](docs/stability.md)); bytecode
format v8 — recompile `.nxbc` from source.
See [docs/release-notes-v1.1.0.md](docs/release-notes-v1.1.0.md).

### Added

- VM interpreter dispatch optimization (not a JIT): predecoded
  threaded code, superinstructions, pooled call frames, i64 fast
  path. fib(25) VM median ~326 ms -> ~160 ms in the
  least-contended interleaved measurement
  ([benchmarks/vm-speed-v1.1.md](benchmarks/vm-speed-v1.1.md)).
- `Box<dyn Trait>` owned trait objects on VM and native
  (coercion or `as Box<dyn Trait>`; bytecode v8).
- Declarative `macro_rules!` macros (expr/ty/ident/literal/
  block/tt fragments, one repetition level; `NX0109`).
- Or-patterns, struct/tuple destructuring patterns, negative
  literal patterns, tuple literals.
- Lazy futures: `let f = lazy worker(21);` starts on `await` or
  `f.spawn()`; dropping unstarted cancels. Deferred task, not a
  poll/state-machine future.
- NPMX hosted registry: registry server written in NEXA
  (`examples/registry_server/`, Dockerfile), client
  `nexac publish/search/add/install --registry <url>` with
  checksums and token auth (`NX0913`); local index unchanged.
  Deploy guide: [docs/registry-deploy.md](docs/registry-deploy.md)
  (container host required, not Vercel/serverless).
- `std::image` (pure-NEXA PNG decode/encode), `std::audio`
  (WAV read/write + tone synthesis), `std::mail` (SMTP client;
  implicit TLS only, no STARTTLS).
- `nexac build apk`: packages a program/project into a
  debug-signed Android APK without Gradle (aapt2/kotlinc/d8/
  zipalign/apksigner). The shell bundles source/bytecode and a
  web UI; it does not execute the VM on-device yet.
- `std::gui` expanded widgets (textarea/checkbox/slider/select/
  progress/list/...) and a native X11 window example via FFI
  (`examples/gui_x11.nx`).

### Fixed

- Native task-cancel/panic owning-locals leak: thread-local
  cleanup stack registered by generated code runs before
  `longjmp`; repeated cancel/panic tests return live
  allocations to baseline, ASan-clean.

## [1.0.0] - 2026-12-28

The first stable release. By Yassin T. Ibrahim, inventor of NEXA.
See [docs/release-notes-v1.0.0.md](docs/release-notes-v1.0.0.md) and
[docs/stability.md](docs/stability.md) for what 1.x promises.

### Added

- Borrowed trait objects: `&dyn Trait` and `&mut dyn Trait` with
  vtable dispatch on both the VM and the native target, including
  heterogeneous `Vector<&dyn Trait>` collections. Object-safety and
  invalid trait-object uses are `NX0231`. There is no owned
  `Box<dyn Trait>` (NEXA has no box type yet); bare `dyn Trait`
  stays a diagnostic. Bytecode format v7.
- `async fn` + `await`: calling an async function spawns its task
  eagerly and returns a `Task<T>` handle; nested `await` inside
  another async function works on both targets. This is not a lazy
  future — work starts at the call, exactly like `spawn` on a
  `task fn`.
- Recursive closures on both targets (annotate the binding's
  `fn(A) -> B` type). On the VM the closure environment cycle is
  not reclaimed; documented in the spec.
- HTTPS: `std::http` speaks `https://` transparently (redirects,
  chunked decoding) with real certificate verification — rustls +
  WebPKI roots on the VM, the system OpenSSL (dlopen) natively —
  plus explicit insecure and CA-PEM modes in `std::networking`
  for local/self-signed servers.
- Web server: TLS (`web::serve_tls`, WSS), concurrent worker pool
  (`web::serve_concurrent`, one router per worker from a factory),
  HTTP/1.1 keep-alive, and WebSocket broadcast
  (`web::broadcast`).
- New standard library modules: `std::db` (SQLite — bundled
  rusqlite on the VM, dlopen `libsqlite3` natively; prepared
  parameters, bound as TEXT), `std::zip` (pure NEXA; writes stored
  entries, reads stored + deflate, zip-slip protection),
  `std::env`, `std::process` (argv execution, no shell), and
  `std::test` assertion helpers.
- Tooling: `nexac fmt` (dyn/async aware), `nexac test` with
  `#[test]`, assertion helpers, `#[should_panic]` and `--filter`,
  `nexac doc --out-dir`, NPMX backtracking semver solver,
  `nexac publish` + `nexac search` against a local index
  (republishing the same name+version is `NX0912`).
- NEXA Studio 1.0.0: replay-based debugger panel (breakpoints,
  step, locals, call stack; English + Arabic), dyn/async/
  recursive-closure examples, templates section, rebuilt WASM
  engine. Studio apps bumped to 1.5.0.

### Fixed

- Match-arm `return` of a literal no longer emits invalid LLVM IR
  on the native target.

### Known limitations

- No owned `Box<dyn Trait>`; `async fn` is eager, not lazy
  futures; zip writing is stored-only (no compression); database
  parameters bind as TEXT; native TLS/SQLite need the system
  OpenSSL / `libsqlite3` present at runtime; native task
  cancellation/panic can leak owning locals (spec section 10);
  the Apple app template is unverified (needs a Mac/Xcode);
  Windows native code is CI-verified, not device-verified; the
  Studio apps are not device-tested. A public-CA HTTPS positive
  test could not run in the development sandbox (proxy);
  verification is proven by certificate rejection tests and the
  CA-PEM mode. Benchmarks are published honestly in
  docs/benchmarks.md — no superiority is claimed.

## [0.7.0] - 2026-12-27

### Added

- `std::web` framework: HTTP server with routing (`:param`, `*`
  capture), query/header accessors, JSON responses, static files
  (path-traversal guarded), request logging, CORS preflight, and
  WebSocket server (RFC 6455 handshake/frames; SHA-1 in
  `std::crypto`). Sequential server, documented honestly.
  Example: `examples/web_app/` (website + API + WS echo),
  curl-verified on VM and native.
- Networking: UDP sockets, DNS lookup, TCP timeouts and
  binary-safe `send_bytes`/`recv_bytes` intrinsics across VM,
  native and WASM (browser stubs). UDP exchange could not run in
  the dev sandbox (blocked); loopback test exercises it in CI.
- `std::gui`: immediate-mode-ish localhost web UI (label, button,
  text input, counter, list) served by NEXA itself;
  `examples/gui_counter.nx`, curl-verified VM + native.
- `nexac new <name> --template cli|web|android|desktop|apple`
  app templates (embedded); all generated NEXA cores compile.
  Android/desktop/apple shells need platform toolchains to
  build/sign — see docs/targets.md (Apple unverified, needs macOS).
- Resource contracts: `cpu: N instructions` per-task VM
  instruction budget enforced (NX0701/NX0702); native declared.
  Bytecode format v6. `dyn Trait`/`async fn` design documented in
  docs/design-dyn-async.md, not faked.
- Studio: web-app and gui-counter examples (code-only in browser,
  run locally with nexac), templates note.

## [0.6.0] - 2026-12-27

### Fixed

- LSP hardening: deeply nested JSON stack overflow, huge
  `Content-Length` allocation abort, invalid-JSON `inf` id echo,
  surrogate/control-char validation, body/header caps, parse-error
  recovery (`-32700`), lifecycle enforcement, reversed ranged
  `didChange` document corruption, `file://localhostfoo` misparse,
  mid-char span panics.
- NPMX security: symlinked sources under `src/` bypassed checksum
  pins while the compiler loaded through them (now rejected);
  planted `nexa.lock` symlink write redirection (temp+rename);
  cached git checkout config audited before git runs (hooks/
  fsmonitor/ext-transport disabled); credential-bearing URLs
  refused; package-name cache-path validation; dependency depth
  cap; duplicate lockfile keys rejected.
- Debugger: `delete <file>:<line>`, clear errors for bad `list`
  arguments and extra arguments, invalid-UTF-8 stdin handling.
- `nexac fmt/doc/test` no longer hangs on symlinked-directory
  cycles in file collection.
- Studio bundler: a bare variant name shared by two enums in one
  module resolved to an arbitrary (hash-order) enum; now diagnosed
  as ambiguous (`NX0803`) with a qualify-it hint.
- CLI: did-you-mean for unknown commands/options, `--check=false`
  rejected, `-o=value` accepted.

### Added

- `std::regex` (Thompson NFA/Pike VM, no backtracking blowup),
  `std::csv` (RFC 4180-shaped), `std::xml` (well-formedness subset
  + escaping/entities), with examples verified on VM and native.
- VM call-frame allocation optimization (arg locals built directly,
  pre-sized operand stack).

### Known limitations

- No HTTPS yet (no subprocess intrinsic; documented, no fake TLS),
  no `dyn Trait`/`async fn`/recursive closures, `cpu` contracts
  declared not enforced, long-text regex/csv/xml quadratic via the
  char-at intrinsic, Studio debugger panel not yet (replay design
  documented).

## [0.5.0] - 2026-12-27

### Added

- Traits with static dispatch: `trait Area { fn area(self: &Self) -> f64; }`,
  `impl Area for Circle { ... }`, generic bounds `fn show<T: Area>(x: &T)`
  (combine with `+` and builtin `Ord`/`Eq`). Monomorphized, no vtable;
  `dyn Trait` is `NX0104` pointing at bounds. Trait/impl errors are
  `NX0230`, unsatisfied bounds `NX0229`. No default methods, associated
  types/consts, supertraits, or generic traits yet.
- Structured concurrency: `ch.try_recv()`, `ch.recv_timeout(ms)`,
  `handle.await_timeout(ms)` (consumes the handle, cancels on timeout),
  `std::concurrency` task groups (`group_new/add/len/cancel_all/join`)
  and `select2` (honest polling). `async fn` is `NX0105` pointing at
  `task fn` + `spawn`/`await`. Bytecode format is now v5; old `.nxbc`
  files are rejected.
- NPMX registry + git dependencies: local TOML index (no hosted
  registry), `nexac add <pkg>[@constraint] [--index <path>]`, git deps
  cloned via system git into a cache, SHA-256 checksum pins verified on
  every resolution (`NX0909`-`NX0911`), lockfile records
  `git+<url>#<exact commit>`. Path dependencies unchanged.
- `nexac debug`: VM debugger REPL over stdin — breakpoints
  (`break [file:]<line>`), `step`/`next`, `locals`/`print`, `list`,
  `where`. VM-only, line granularity, no expression evaluation.
- NEXA Studio 0.5.0: multi-file projects run in the browser
  (`nexa_run_project` WASM ABI, diagnostics attributed to the right
  file/line), multi-file + traits + crypto examples, terminal tab
  completion/history. No debugger panel yet (needs a VM stepping API
  exposed to WASM).

### Fixed

- Native `const String` globals no longer fail to link; const
  evaluation matches the VM (concat, logic, comparisons, chains), and
  cyclic consts are `NX0216`.
- Aggregate equality (`==`/`!=` on structs/enums/`Option`/`Result`/
  `Vector`/arrays/ranges, nested) now compiles natively with VM
  semantics instead of `NX0501` (still `NX0501` for aggregates
  containing closures/opaque types).

## [0.4.0] - 2026-12-27

### Added

- Closures/lambdas with captures: `|x| expr`, `|x: i64| { ... }`,
  `|| 42`, type `fn(A) -> B`, on VM and native. Captures are by
  value at creation (Copy copied, non-Copy moved, `NX0301` on later
  use; moving out of the environment is `NX0303`). Closures are
  values: pass, store (struct/enum/vector/channel), return; named
  functions coerce. Higher-order stdlib `map`/`fold`/`for_each`/
  `any`/`all` (borrowed) and `map_owned`/`filter_owned`/
  `fold_owned`, plus concrete `*_i64`/`*_str` variants.
- Generic `Vector<T>` for every finite-layout element type on both
  targets, generic `collections` API, and builtin bounds
  `T: Ord` / `T: Eq` (`NX0229` when unsatisfied) enabling generic
  `core::min`/`max`/`clamp` and `sort`/`contains`.
- `nexac lsp`: hand-written stdio JSON-RPC language server
  (diagnostics, hover, completion, go-to-definition, document
  symbols), plus a dependency-free VS Code extension in
  `editors/vscode/`.
- `std::crypto` (pure-NEXA SHA-256/HMAC-SHA-256, FIPS/RFC 4231
  vectors), `std::base64` (RFC 4648 + hex), `std::datetime`
  (UTC civil date/time, ISO-8601 parse/format).
- NEXA Studio 0.4.0: terminal commands, find/replace, minimap/wrap
  toggles, Arabic first-visit language choice, new examples
  (closures/json/pipeline), honest multi-file import notice
  (single-file WASM engine).

## [0.3.0] - 2026-12-27

### Added

- String interpolation: `f"text {expr} text"` on both targets.
  Embedded expressions are full expressions (nested f-strings
  included), evaluated left to right and formatted exactly as
  `print` formats them. Printable types are `String`, `bool`,
  `char`, `f32`/`f64`, integers up to 64 bits (including the full
  `u64` range), and references to those; embedded `String` places
  are borrowed, not moved. `{{`/`}}` are literal braces, a lone
  `}` is `NX0007`, a non-printable value is `NX0226`, and there are
  no format specifiers yet. `nexac fmt` formats f-strings.
- Match guards: `pattern if cond => body` on both targets. The
  guard is checked with the pattern bindings in scope, must be
  `bool`, and a false guard falls through to the next arm. Guarded
  arms never count toward exhaustiveness. Guard bindings must be
  copy types (`NX0227`), because a failed guard must leave the
  scrutinee intact for later arms.
- Did-you-mean diagnostics: undefined names, fields, methods,
  types, structs, enum variants and struct-literal fields suggest
  the closest in-scope candidate by edit distance when one is
  plausibly a typo (equally close candidates suggest nothing).
- `std::json` (pure NEXA, both targets): `validate`/`is_valid`
  with character positions in errors (nesting depth at most 128,
  `\uXXXX` surrogate pairs checked), `quote`, `encode_bool`/
  `encode_int`/`encode_float` (non-finite encodes as `null`),
  `encode_array_i64`/`encode_array_str`, `encode_object_str`/
  `encode_object_i64`, top-level object readers `get_string`/
  `get_int`/`get_float`/`get_bool`/`has_key` (first key wins), and
  `parse_string_array`/`parse_int_array`. There is no recursive
  `Json` value type: native `Vector<T>` supports only
  `i64`/`String` elements, so a tree type could not run on both
  targets.
- `std::http`: a blocking HTTP client (`get`, `post`, `request`)
  over the TCP intrinsics, returning `Response { status, headers,
  body }`. Honest limits: HTTP/1.0 with `Connection: close`, no
  TLS, no redirects, no chunked decoding, no compression, no
  built-in timeout (use a `resource` timeout contract).
- `strings::parse_float` (strict grammar, overflow is `None`),
  `strings::bool_to_string`, `strings::char_to_string`, and
  `strings::uint_to_string` (full `u64` range), backed by four
  intrinsics appended to the intrinsic table (bytecode format
  unchanged, still v3; old bytecode runs unchanged).
- `()` unit literal, and `Range<T>` / `RangeInclusive<T>` type
  annotations. Examples: `examples/interpolation_guards.nx`,
  `examples/stdlib/json.nx`. Arabic guide updated with the new
  features (snippets verified on VM and native).

### Fixed

- `?` checking: previously `Result` `?` inside an `Option`
  function (or vice versa), or with a mismatched error type,
  type-checked and constructed the wrong enum on the error path.
  It is now `NX0223` unless the function returns the same kind
  with the identical error type. There is no implicit error
  conversion.
- Stored inclusive ranges: `let r = 1..=4; for i in r` iterated
  `1, 2, 3` (the end was excluded) because inclusivity was not
  part of the range type. `Range`/`RangeInclusive` are now
  distinct types and stored ranges iterate like the literal.
- A match arm that definitely returns (`{ return ...; }`) no
  longer constrains the match result type, so
  `match x { Ok(v) => v, Err(_) => { return None; } }` type-checks.

### Known limitations

- No closures/lambdas yet (named functions are values; captures
  are not supported). F-string format specifiers, guard bindings
  of non-copy types, and 128-bit integer interpolation are not
  supported yet and fail with clear diagnostics.

## [0.2.0] - 2026-12-27

### Fixed

- VM/native parity: native reference equality compared addresses, so
  `&String == &String` (and `&i64`, `&bool`, etc.) was `false` for
  distinct values with equal contents while the VM compared
  contents. Native reference equality now compares pointees —
  string equality is content-based for owned, borrowed
  (`&String`/`&mut String`, nested references) and literal operands,
  for both `==` and `!=` — with differential VM/native tests.
  Aggregate equality (structs/enums/`Option`/`Result`/`Vector`/
  tuples/arrays, owned or through a reference) remains `NX0501` on
  the native target instead of silently comparing addresses; the VM
  deep-compares aggregates.

### Added

- Native memory freeing: strings, vectors and nested aggregates
  (structs/enums/`Option`/`Result`/tuples/arrays containing them),
  queued channel elements and un-awaited task results are freed at
  scope exit/drop on the native target via MIR `Drop` insertion and
  per-type drop glue. Values live across a panic are not dropped.
  `NEXA_ALLOC_STATS=1` prints live/total registered allocations at
  native process exit for leak checking.
- Windows native runtime: the C runtime has a Win32 platform shim
  (SRWLOCK/CONDITION_VARIABLE mutexes and condition variables,
  CreateThread tasks, SwitchToThread/Sleep, GetSystemTimeAsFileTime,
  Winsock2 TCP, job-object process memory limit replacing
  `setrlimit`), the CLI no longer rejects `--target native` on
  Windows with `NX0501`, and the backend links `-lws2_32` instead of
  `-pthread -lm` there. `repr(C)` struct-by-value FFI stays `NX0501`
  on Windows (Win64 ABI classification not implemented; scalar and
  pointer FFI works). Honest status: no Windows host or mingw
  cross-compiler was available, so the shim is syntax-checked
  against faithful Win32/Winsock declarations
  (`scripts/check-windows-runtime.sh`) and the native test suites
  now run on Windows CI, but it has not yet run on a real Windows
  machine.
- Stdlib additions (both targets, differential-tested, no new
  intrinsics): `strings::replace`, `collections::sort_str` /
  `reverse_str`, `math::min_i64`/`max_i64`/`min_f64`/`max_f64` /
  `pow_i64`, and generic `core::is_some<T>` / `is_none<T>` /
  `unwrap_or<T>`. Examples: `examples/calculator.nx`,
  `examples/guessing_game.nx` (deterministic seed),
  `examples/word_count.nx`. Arabic quickstart `docs/guide-ar.md`
  (every snippet verified on VM and native). REPL: multi-line input
  now continues on unbalanced `()`/`[]` and trailing operators, and
  braces inside strings/char literals/comments no longer continue.
- Generics monomorphization: generic functions, structs, enums and
  `impl` methods compile on both the VM and native targets for each
  concrete instantiation used. Type arguments are inferred from
  arguments/destination/expected type (no turbofish); expanding
  recursive instantiation is rejected with `NX0501` past 256
  instantiations or type depth 32.

- Android/Termux support: Termux section in `docs/install.md` (build
  from source in Termux today; Linux-gnu binaries do not run on
  Android/bionic), `install.sh` detects Termux and selects the
  `aarch64-linux-android` asset installing into `$PREFIX/bin`, and the
  release workflow cross-compiles that asset with the Android NDK
  (build-verified in CI, device-verified in Termux).
- Installation for every platform: `install.sh` (Linux/macOS) and
  `install.ps1` (Windows) one-line installers with SHA-256 verification,
  `scripts/package.sh` / `scripts/package.ps1` producing
  `nexa-v<version>-<target>.tar.gz`/`.zip` release assets plus
  `SHA256SUMS`, a tag-triggered release workflow building Linux
  x86_64/ARM64, Windows x86_64, and macOS Intel/Apple Silicon assets,
  and `docs/install.md` (with an Arabic summary) covering downloads,
  source builds, PATH setup, update and uninstall.

## [0.1.0] - 2026-12-26

First release. Everything below shipped in 0.1.0; see
`docs/release-notes-v0.1.0.md` for the summary and known limitations,
`docs/benchmarks.md` for measured performance and
`docs/security-review-v0.1.md` for the security review.

### Added

- Benchmarks (Milestone 10): `benchmarks/` programs (fib, sieve,
  strings, sort, channel, FFI call overhead, startup) with C/Rust
  equivalents and a runner verifying identical output across targets;
  results and methodology in `docs/benchmarks.md`. No superiority
  claims.
- Security review (Milestone 10): deterministic fuzz harnesses for
  hostile source and corrupted bytecode; fixed a native heap-corruption
  overflow in channel allocation and an NPMX checksum hang via symlink
  cycles, both with regression tests. See
  `docs/security-review-v0.1.md`.

- Language Specification v1 (draft) and formal EBNF grammar (`specs/`).
- Architecture document and ADR 0001 (hybrid execution, resource model).
- `nexa-source` crate: `SourceFile`, `Span`, and diagnostics with stable
  error codes, line/column resolution and source-context rendering.
- `nexa-lexer` crate (Milestone 2): full tokenizer for `.nx` files —
  keywords, identifiers, lifetimes, integer/float/string/char/bool
  literals, operators, nested block comments — with error recovery and
  diagnostics `NX0001`–`NX0006`.
- `nexa-parser` crate (Milestone 3): AST and recursive-descent parser for
  the full v1 grammar — items, generics, types, statements, expressions
  with grammar precedence, patterns, resource blocks, `spawn`/`await` —
  with error recovery and diagnostics `NX0101`–`NX0108`.
- `nexa-semantic` crate (Milestone 4): symbol table, lexical scopes and
  a strict type checker — inference with literal adoption, literal range
  checks, immutability, operator/call/field/index rules, return and
  control-flow checks, struct literals, enum construction, exhaustive
  match checking for enums/`Option`/`Result`/`bool`, const-expression
  validation, `spawn`/`await` checking, resource-block validation and
  `main` signature checking — diagnostics `NX0201`–`NX0224`, with an
  `Unknown` recovery type so errors do not cascade.
- `nexa-hir` crate (Milestone 5): typed, desugared high-level IR —
  names resolved to locals, every expression typed, `for` loops as an
  explicit iteration protocol, compound assignment and `?` desugared,
  method calls as named calls with explicit `self`, typed constants.
  `nexa-semantic` now also exposes per-expression types and resolved
  definitions/methods for lowering.
- `nexa-mir` crate (Milestone 5): control-flow-graph MIR (basic blocks,
  locals, places, rvalues, call/spawn/await/switch terminators) as the
  shared input for the VM and LLVM backends, a deterministic textual
  dump, and ownership analysis as dataflow over the CFG — move/copy
  tracking at field granularity, possibly-moved joins, loop fixpoints,
  non-lexical borrow liveness, reinitialization and dangling-reference
  checks — diagnostics `NX0301`–`NX0308`. Includes the full front-end
  `check_source` pipeline with stage short-circuiting. See ADR 0002.
- Polyglot native interoperability (Milestone 6, reordered — see
  ADR 0003): `extern "C"` blocks with `#[link]`, opaque types, raw
  pointers, `#[repr(C)]` structs, `extern "C" fn` callbacks, `as`
  casts, contextual `null` and `is_null`; FFI-safe type checking and
  ownership annotations (`borrowed`/`owned`/`nullable`) with diagnostics
  `NX0401`–`NX0408`. C is called directly; C++ and Rust through C ABI
  bridges with exceptions/panics caught at the boundary.
- `nexa-ffi` crate: owned-pointer discharge validation (leak, double
  release, wrong release) and target checks (native FFI on the VM
  target is `NX0401`).
- `nexa-llvm` crate (`backend/llvm`): minimal real native backend —
  MIR to LLVM IR text, clang compile/link driver with library/include
  options, System V struct coercion (`byval`/`sret` for large structs),
  missing-symbol mapping to `NX0405`, and `NX0501` for unsupported
  constructs. `examples/hello.nx` compiles natively and prints
  `NEXA is running!` / `300`.
- FFI integration tests compiling real C, C++ and Rust fixture
  libraries (static and dynamic linking, struct by value/pointer,
  callbacks, ownership transfer, null handling), FFI specification
  with ABI compatibility matrix (`specs/ffi-spec.md`), guides
  (`docs/ffi-c.md`, `docs/ffi-cpp.md`, `docs/ffi-rust.md`), ADR 0003,
  and `examples/ffi/*.nx`. The bytecode VM moves to a later milestone.
- Bytecode + NEXA VM (Milestone 7): versioned `.nxbc` format with
  constant pool, function table and line tables (`specs/bytecode.md`),
  `nexa-bytecode` MIR-to-bytecode compiler and verifier (index bounds,
  jump boundaries, call arity, stack-depth consistency — `NX0603`),
  and `nexa-vm` stack interpreter with checked integer arithmetic,
  bounds-checked indexing, structured runtime errors (`NX0604`),
  call-depth/instruction limits, and captured `print` output. Enums,
  `Option`/`Result` and `?` run on the VM; native FFI on the VM is
  `NX0401` and `spawn`/`await` is `NX0601` until the runtime
  milestone. Differential tests check VM/native parity on the shared
  subset. See ADR 0004 and `examples/vm/*.nx`.
- Runtime, tasks and resource enforcement (Milestone 8): `nexa-runtime`
  crate (resource-contract model, strictest-limit composition,
  declared-vs-enforced reporting, diagnostics `NX0701`–`NX0705`);
  cooperative deterministic FIFO task scheduler in the VM (spawn yields,
  await/channel/sleep/`yield_now`/quantum yield points, virtual sleep
  clock, panic `NX0702` and cancellation `NX0703` at await, deadlock
  `NX0704` instead of hanging); `Channel<T>` builtin with
  `channel()`/`channel_bounded(n)`, `send`/`recv`/`close`/`clone`;
  `sleep_ms`, `yield_now`, `handle.cancel()`/`is_done()`; bytecode
  format v2 (`is_task`, resource contract, runtime opcodes, verifier
  spawn checks); VM resource enforcement (timeout via virtual + wall
  clock, memory via cumulative heap accounting, `cpu` declared-only).
  Native target: C runtime in `runtime/native/` (pthread task threads,
  join on await, cooperative cancellation checkpoints, panic boundary,
  mutex/condvar channels, watchdog timeout exit 124, Linux
  `setrlimit(RLIMIT_AS)` memory) linked by the LLVM driver only when a
  program needs it. Spec sections 9–10, `specs/bytecode.md` v2,
  ADR 0005, `examples/runtime/*.nx`.
- Fixed `?`/match-arm and block-tail lowering marking pattern bindings
  dead before the result was assigned (spurious `NX0302`), HIR
  indirect calls through local function-typed bindings, and semantic
  assignment through `&mut` field/index places (`self.n += 1`).
- Example program `examples/hello.nx` (the v0.1.0 acceptance program).
- CI workflow definition (`.github/workflows/ci.yml`): build, test,
  rustfmt check and Clippy on Linux, Windows and macOS. Note: pushing it
  needs the GitHub App `workflows` permission, which is not yet granted,
  so it is not live on GitHub yet.
- Multi-module compilation and standard library (Milestone 9 Stage 1):
  `nexa-driver` crate loads an entry file plus modules reached through
  `use` (`std::` modules, sibling files, programmatic package roots for
  the future NPMX), merges ASTs with name mangling and per-file span
  offsets, enforces `pub` visibility, and reports module errors as
  `NX0801`–`NX0807` rendered against the originating file. Standard
  library in `std/*.nx` (embedded in the driver): `core`, `strings`,
  `collections`, `io`, `filesystem`, `math`, `time`, `concurrency`,
  `networking` (blocking TCP), built on 51 reserved `__nexa_`
  intrinsics (`NX0225` for user definitions) implemented on both
  targets — bytecode format v3 (`Intrinsic` instruction, vector
  aggregates, verifier arity checks) and native C runtime functions
  (POSIX sockets, stdin/argv). Native backend now supports
  enums/`Option`/`Result` (tag + payload layout), `Vector<i64>` /
  `Vector<String>`, and string operations; `NX0501` remains for
  generics and aggregate equality. Also: reference call arguments are
  reborrows, nested match patterns test recursively, qualified
  unit-variant and positional struct-variant patterns, string
  indexing `s[i]`, `String + String` / `+=`. See ADR 0006,
  `docs/stdlib.md`, `examples/stdlib/*.nx`. The `nexac` CLI and NPMX
  are later Milestone 9 stages.
- `nexac` CLI and `nexa` REPL (Milestone 9 Stage 2): new `cli/`
  crate (`nexa-cli`, zero external dependencies) with `nexac` and
  `nexa` binaries on the driver API. Commands: `init` (scaffold
  `nexa.toml` + `src/main.nx`, refuse non-empty dirs), `check`,
  `build`/`run` (`--target vm|native`, default vm; args after `--`
  and stdin forwarded, exit code propagated), `compile`
  (`--emit bytecode|ir`), `test` (discover `tests/*.nx`, `#[test]`
  functions or `main`, per-test results on the VM), `fmt`/`fmt
  --check` (AST pretty-printer with comment preservation,
  idempotent and parse-preserving over `examples/` + `std/`, which
  are now fmt-clean), `bench` (VM timings, output suppressed),
  `doc` (Markdown from `///` comments and `pub` signatures),
  `target`, `version` and per-command `--help`. Exit codes
  0/1/2 (ok / compile-or-runtime / usage). Project detection
  (`.nx` file, project dir, or current project) and a minimal
  reusable `nexa.toml` parser: `[dependencies]` are parsed and
  warned about but not resolved until NPMX (Stage 3). The `nexa`
  REPL accumulates declarations/statements and evaluates
  expressions on the VM, with errors shown without exiting; it
  re-runs session history per evaluation (output diffed, external
  side effects repeat — documented). See `docs/cli.md`.
- NPMX package manager (Milestone 9 Stage 3, completing
  Milestone 9): new `package-manager/` crate (`nexa-npmx`, zero
  external dependencies — TOML-subset manifest parser moved from
  the CLI, semver and SHA-256 implemented in-crate with
  known-answer tests). Path dependencies
  (`mathlib = { path = "../mathlib", version = "^1.2" }`) resolve
  transitively into driver module roots; diamonds deduplicate,
  conflicting packages for one name error listing every
  requirement, cycles error with the full chain, and constraints
  (`^ ~ >= <= > < =`, bare = caret, wildcards, comma ranges) are
  checked against actual versions. Registry dependencies fail
  with `NX0905` (not available yet; use a path dependency) —
  nothing is downloaded or faked. `nexa.lock` is generated on the
  first check/build/run/compile/bench/test with dependencies and
  verified exactly afterwards (name, version, relative source,
  SHA-256 over `nexa.toml` + `src/**/*.nx`, dependency list);
  drift stops the command with `NX0906` until `nexac update`
  re-locks. New `nexac update` and `nexac tree` commands;
  `[link] libs` from the project and its dependencies reach the
  native linker; `nexac test` can import dependency and project
  modules; library projects (`src/lib.nx`) check/test/tree
  directly. Package diagnostics are `NX0901`–`NX0908`. See
  ADR 0007, `docs/npmx.md`, `examples/packages/`.
