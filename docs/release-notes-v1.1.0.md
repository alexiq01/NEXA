# NEXA v1.1.0

Box<dyn Trait>, macros, lazy futures, a hosted NPMX registry
(server written in NEXA), PNG/WAV/SMTP standard library modules,
`nexac build apk`, a ~2x faster VM interpreter, and the native
cancel/panic leak fix. Backward compatible with v1.0.0.
By Yassin T. Ibrahim, inventor of NEXA.

> بالعربي: إصدار 1.1.0 يضيف `Box<dyn Trait>` وماكرو
> `macro_rules!` وfutures كسولة وسجل حزم NPMX مستضاف (سيرفره
> مكتوب بـNEXA نفسها) ومكتبات PNG وWAV وبريد SMTP وبناء APK
> مباشرة بـ`nexac build apk` وVM أسرع بحوالي الضعف، ويصلح
> تسرب الذاكرة عند إلغاء المهام native. متوافق ويا 1.0.0.
> تأليف: Yassin T. Ibrahim — مخترع لغة NEXA.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
# Windows PowerShell:
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
nexac version   # nexac 1.1.0
```

## What's new

- **VM speed** — predecoded threaded code, superinstructions,
  pooled frames, i64 fast path. This is interpreter dispatch
  optimization, **not a JIT** (no native code generation;
  bytecode semantics unchanged, fusion disabled under debugger
  and `cpu:` budgets). fib(25): ~326 ms -> ~160 ms median in
  the least-contended interleaved run; see
  `benchmarks/vm-speed-v1.1.md` for method and caveats.
- **Language** — `Box<dyn Trait>` owned trait objects (VM +
  native, bytecode v8: recompile `.nxbc`), `macro_rules!`
  declarative macros, or-patterns and struct/tuple
  destructuring, tuple literals, lazy futures
  (`let f = lazy worker(21);` — deferred task started by
  `await`/`spawn()`, not a poll future).
- **Hosted registry** — `examples/registry_server/` is a
  registry server in NEXA on `std::web` (publish/search/
  download, bearer-token publish auth, SHA-256 checksums,
  optional HTTPS) with a Dockerfile; client:
  `nexac publish/search/add/install --registry <url>`
  (`NX0913`). Local-index NPMX unchanged. Deployment needs a
  container host with disk — it cannot run on Vercel/serverless;
  see `docs/registry-deploy.md`. Limits: sequential server,
  one shared publish token, 900 KB bundle cap, Docker image
  not built in the dev VM (native binary path verified).
- **Stdlib** — `std::image` pure-NEXA PNG (all color types,
  Adam7 decode; stored-deflate encode), `std::audio` WAV
  (PCM/float decode, 16-bit encode, tone synthesis),
  `std::mail` SMTP client (AUTH PLAIN/LOGIN, attachments;
  implicit TLS only — no STARTTLS). Cross-verified against
  Python Pillow/`wave`/fake SMTP server.
- **`nexac build apk`** — debug-signed APK without Gradle
  (needs Android SDK tools + JDK + Kotlin compiler, discovered
  automatically; missing pieces named). Honest limit: the
  shell bundles source/bytecode + web UI and does not yet
  execute the NEXA VM on-device; debug signing only.
- **GUI** — `std::gui` widgets expanded (textarea, checkbox,
  slider, select, progress, list, remove/clear); native X11
  window example via FFI (`examples/gui_x11.nx`, raw Xlib).
- **Fixed** — native task-cancel/panic owning-locals leak via
  a thread-local cleanup stack; live allocations return to
  baseline in repeated cancel/panic tests, ASan-clean.
