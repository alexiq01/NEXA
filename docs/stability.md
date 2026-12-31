# NEXA stability policy

NEXA 1.0.0 is the first stable release, by Yassin T. Ibrahim,
inventor of NEXA. This page says exactly what "stable" promises
for the 1.x series — and, just as honestly, what it does not.

> بالعربي: إصدار 1.0.0 وعد استقرار. الكود اللي يشتغل على 1.0.0
> يبقى يشتغل على كل إصدارات 1.x بدون تغييرات كاسرة. التغييرات
> الكاسرة تحتاج إصداراً رئيسياً جديداً (2.0) وملاحظة ترحيل
> بـCHANGELOG. البايت كود (.nxbc) مو وعد توافق طويل الأمد:
> أعد ترجمته من المصدر. الصيانة بيد شخص واحد — بصراحة.

## The semver promise

NEXA uses [Semantic Versioning](https://semver.org/):

- **Patch (1.0.x)** — bug fixes only. No new features, no
  behaviour changes except fixing behaviour that was wrong
  (a crash, a miscompilation, a security hole). A fix that
  changes output is called out in `CHANGELOG.md`.
- **Minor (1.x.0)** — backwards-compatible additions: new
  standard-library functions/modules, new compiler flags, new
  diagnostics for programs that were previously accepted only by
  accident. Code that compiled and ran correctly on 1.0.0 keeps
  compiling and behaving the same on every later 1.x.
- **Major (2.0.0)** — the only place breaking changes may land:
  removed/renamed syntax, changed semantics, removed stdlib
  APIs. Every breaking change ships with a migration note in
  `CHANGELOG.md`.

## What is stable in 1.x

- **Language syntax and semantics** as specified in
  `specs/language-spec-v1.md` and `specs/grammar.md`, including
  ownership/borrowing, traits with static dispatch, borrowed
  trait objects (`&dyn Trait` / `&mut dyn Trait`), `task fn` /
  `spawn` / `await`, eager `async fn`, closures (including
  recursive ones), generics, match guards, f-strings, and
  resource contracts.
- **Standard library APIs** in `std/*.nx` (`core`, `strings`,
  `collections`, `io`, `filesystem`, `math`, `time`,
  `concurrency`, `networking`, `json`, `http`, `web`, `gui`,
  `crypto`, `base64`, `datetime`, `regex`, `csv`, `xml`, `db`,
  `zip`, `env`, `process`, `test`): existing public functions
  keep their signatures and documented behaviour; new ones may
  be added in minor releases.
- **Diagnostic codes** (`NX####`): a code keeps its meaning for
  the whole 1.x series. Message wording may improve; codes are
  never reused for a different error.
- **CLI surface**: existing `nexac` commands and flags keep
  working; exit codes stay 0 (ok), 1 (compile/runtime error),
  2 (usage error). New commands/flags are minor additions.
- **Project format**: `nexa.toml` manifests and `nexa.lock`
  lockfiles written by 1.0.0 remain readable by later 1.x.

## What is not promised

- **Bytecode compatibility.** `.nxbc` files are a build
  artifact, not a distribution format. The format is versioned
  (v7 in 1.0.0, v8 in 1.1.0, see `specs/bytecode.md`) and the VM rejects
  other versions with a clear error: recompile from source.
  Within one bytecode version, the intrinsic registry is
  append-only; a new bytecode version may renumber. Do not ship
  `.nxbc` files expecting a future VM to run them — ship source
  or a native binary.
- **Undocumented behaviour.** Anything the spec/stdlib docs do
  not describe (exact panic message text, scheduling order
  between native tasks, REAL cell formatting from `std::db`,
  performance characteristics) may change in any release.
- **Known limitations are not features.** The honest limits
  listed in the release notes (no `Box<dyn Trait>`, eager-only
  `async fn`, stored-only zip writing, TEXT-bound DB parameters,
  native OpenSSL/`libsqlite3` runtime dependencies, the native
  cancellation/panic owning-locals leak in spec section 10) may
  be *fixed* in a minor release; code must not depend on them
  staying broken.
- **Preview surfaces**: app templates (`nexac new --template
  android|desktop|apple`), the Studio debugger panel, and the
  local-index package registry may change shape in minor
  releases while they mature. The Apple template is unverified
  (needs a Mac/Xcode) and carries no stability promise yet.

## Deprecation policy

Nothing is removed in a minor or patch release. When something
is on its way out:

1. It is marked deprecated in the docs and `CHANGELOG.md`, with
   the replacement named, in a minor release.
2. Where the compiler can detect its use, it warns (it does not
   error) for at least one minor release.
3. Removal happens only in the next major release, with a
   migration note.

Security fixes are the one exception to "no behaviour change in
a patch": if keeping a behaviour would keep a vulnerability,
the fix ships in a patch release and is documented as such.

## Support policy (honest)

NEXA is maintained by **one person** — its inventor, Yassin
T. Ibrahim. That means, plainly:

- Bug reports and questions go through the GitHub repository
  (<https://github.com/alexiq01/NEXA>). There is no support
  contract, no SLA, and no guaranteed response time.
- Fixes land on the latest 1.x release; old minor versions do
  not receive backports. Upgrading within 1.x is the supported
  path, which is exactly what the compatibility promise above
  is for.
- Platform verification is what [targets.md](targets.md) says
  it is: Linux is verified locally, Windows/macOS/Android are
  CI-built, the Apple template is unverified. "It builds in CI"
  is never dressed up as "tested on a device".

Apache-2.0.
