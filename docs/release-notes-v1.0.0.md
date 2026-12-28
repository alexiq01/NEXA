# NEXA v1.0.0

The first stable release: trait objects, `async fn`, HTTPS,
a concurrent TLS web server, SQLite, ZIP, and the full tooling
set (`fmt` / `test` / `doc` / publish). By Yassin T. Ibrahim,
inventor of NEXA.

> بالعربي: إصدار 1.0.0 هو أول إصدار مستقر من NEXA. يضيف كائنات
> الـtraits المستعارة `&dyn Trait`، ودوال `async fn` ويا `await`،
> وHTTPS حقيقي بتحقق من الشهادات، وسيرفر ويب متزامن ويا TLS
> وWebSocket broadcast، وقاعدة بيانات SQLite، وأرشيف ZIP،
> وأدوات `nexac fmt` و`nexac test` و`nexac doc` والنشر بـNPMX.
> تأليف: Yassin T. Ibrahim — مخترع لغة NEXA.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
# Windows PowerShell:
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
nexac version   # nexac 1.0.0
nexac new myapp --template web && cd myapp && nexac run
```

## What's new

### Language

- **Borrowed trait objects** — `&dyn Trait` / `&mut dyn Trait`
  are fat pointers `{ data, vtable }`; method calls dispatch at
  runtime on both the VM (bytecode v7) and the native target, so
  one `Vector<&dyn Shape>` can hold different concrete types.
  Non-object-safe traits and invalid trait-object uses are
  diagnosed as `NX0231`. Owned `Box<dyn Trait>` does **not**
  exist yet (there is no box type); bare `dyn Trait` is a
  diagnostic, not a value type. Example: `examples/dyn_trait.nx`.
- **`async fn` + `await`** — calling an async function spawns
  its task eagerly and returns a `Task<T>` handle; `await`
  collects the result, including nested `await` inside another
  async function, on both targets. It is deliberately not a lazy
  future: work starts at the call, like `spawn` on a `task fn`.
  Example: `examples/async_await.nx`.
- **Recursive closures** on both targets: annotate the binding
  (`let fib: fn(i64) -> i64 = |n| { ... fib(n - 1) ... };`).
  On the VM the closure environment cycle is not reclaimed
  (documented, not hidden).
- Fixed: a match arm returning a literal no longer emits invalid
  LLVM IR natively.

```nexa
module main;

async fn double(x: i64) -> i64 {
    sleep_ms(1);
    return x * 2;
}

fn main() -> i32 {
    print(await double(21));   // 42, verified VM + native
    return 0;
}
```

### Networking, HTTPS and the web server

- `std::http` speaks `https://` transparently: redirects and
  chunked transfer encoding included, with **real certificate
  verification** — rustls + WebPKI roots on the VM, the system
  OpenSSL loaded at runtime (dlopen) on the native target.
  `std::networking` also exposes explicit insecure and CA-PEM
  modes for local/self-signed servers; they are opt-in by name,
  never the default.
- `std::web`: TLS server (`web::serve_tls`, including WSS),
  concurrent worker pool (`web::serve_concurrent` — a router
  factory is called once per worker), HTTP/1.1 keep-alive, and
  WebSocket broadcast (`web::broadcast` sends one text frame to
  every connected client).
- Honest verification note: a public-CA HTTPS positive test
  could not run in the development sandbox (its proxy intercepts
  TLS), so verification is proven by certificate-rejection tests
  plus the CA-PEM mode against a local CA. Native TLS needs the
  system OpenSSL present at runtime. On the VM, server work is
  bounded by the per-task instruction budget like everything
  else.

### Standard library

- `std::db` — SQLite: bundled (rusqlite) on the VM, dlopen
  `libsqlite3` natively. Prepared statements with bound
  parameters (bound as TEXT; column affinity converts), so
  parameter values can never inject SQL.
- `std::zip` — pure NEXA: writes stored entries, reads stored
  and deflate entries with CRC/size verification, and
  `extract_all` rejects absolute/`..` paths (zip-slip
  protection). Cross-verified against Python's `zipfile`.
- `std::env` — arguments, environment variables, cwd/home,
  OS/arch. `std::process` — run/spawn child processes from an
  argv vector with **no shell**, captured output, kill/wait.
  `std::test` — assertion helpers shared with `nexac test`.

### Tooling and Studio

- `nexac fmt` understands the new dyn/async syntax;
  `nexac test` runs `#[test]` functions with assertion helpers,
  `#[should_panic]` and `--filter`; `nexac doc --out-dir`
  writes one Markdown page per module.
- NPMX: backtracking semver solver, `nexac publish` and
  `nexac search` against a local index. Republishing the same
  name+version is refused (`NX0912`) instead of silently
  replacing a version others may have pinned. There is still no
  hosted public registry.
- NEXA Studio 1.0.0: a real replay-based debugger panel
  (breakpoints, step, locals, call stack, English + Arabic),
  dyn/async/recursive-closure examples, a templates section, and
  a rebuilt WASM engine. Studio apps are at 1.5.0.

### Benchmarks

Updated, honest numbers are in [benchmarks.md](benchmarks.md):
`&dyn` dispatch measures about the same as static dispatch;
native fib is 2.0 ms vs C's 1.34 ms; the native web server does
roughly 4.2–4.6k requests/second on loopback. A VM regression
versus v0.2 is unresolved on the shared measurement host and is
reported as such. **No performance superiority is claimed.**

## Known limitations

- No owned `Box<dyn Trait>` (no box type yet); `async fn` is
  eager, not lazy futures; zip writing is stored-only; database
  parameters bind as TEXT.
- Native TLS needs system OpenSSL and native SQLite needs
  system `libsqlite3` at runtime (clear error naming what to
  install when missing). The VM bundles both.
- Native task cancellation/panic can leak owning locals
  (documented in spec section 10); VM recursive-closure
  environment cycles are not reclaimed.
- The Apple app template is unverified (needs a Mac with
  Xcode); Windows native code is CI-verified, not yet run on a
  real Windows machine by the author; the Studio apps are not
  device-tested. See [targets.md](targets.md).

## Stability

1.0.0 is a commitment, not just a number: see
[stability.md](stability.md) for the semver promise, the
bytecode versioning policy (format v7), and the deprecation
policy for the 1.x series.

Apache-2.0.
