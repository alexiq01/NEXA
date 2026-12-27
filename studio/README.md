# NEXA Studio v0.5.0

<p align="center"><img src="assets/logo.jpg" alt="NEXA logo" width="360"></p>

NEXA Studio is the official web IDE for NEXA: a VSCode-like editor that
runs in the browser or on a phone, with **real NEXA execution** — the
compiler and bytecode VM compiled to WebAssembly (`studio/wasm/`),
not a JavaScript imitation.

## Features

- Monaco editor with NEXA syntax highlighting, bracket matching,
  snippets, keyword/type/builtin completion, hover docs
- Multi-file projects in `localStorage`: create/rename/delete files,
  tabs, autosave, import/export `.nx`
- Run button (Ctrl/Cmd+Enter): sends the whole project to the WASM
  VM (entry = active file, or `main.nx` if it has no `fn main`), so
  sibling-module imports (`use helper;`) resolve in the browser;
  stdout, exit code and runtime in the Output panel
- Diagnostics attributed to their file, as editor markers +
  Problems panel (click to jump to the right file)
- Examples gallery (hello, calculator, guessing game, generics,
  tasks/channels, strings, JSON, channel pipeline, closures,
  traits, crypto/base64/datetime, and a multi-file project) with
  English and Iraqi Arabic descriptions; the smoke test executes
  every example
- Terminal panel with real commands: `help`, `run [file]`,
  `check [file]`, `fmt [file]`, `ls`, `cat <file>`, `open <file>`,
  `examples`, `history`, `version`, `clear` (↑/↓ history, Tab
  completion for commands and file names)
- Find/replace (Ctrl+F / Ctrl+H, top-bar button; Monaco's built-in
  widget, prompt-driven in the plain-editor fallback); word wrap
  (Alt+Z) and minimap toggles in Settings
- First-visit language choice (Arabic first) plus a prominent
  top-bar language toggle; Settings: dark/light theme, font size,
  word wrap, minimap, Arabic (RTL) UI — editor stays LTR;
  PWA-installable
- Official logo branding: splash, header, favicon, blue-purple
  gradient theme matching the emblem

## Browser limitations (honest stubs)

Filesystem and networking intrinsics return clear runtime errors in
the browser ("filesystem is not available in the browser"); stdin is
EOF; execution is capped (50M instructions). Multi-file projects
run through the WASM ABI's `runProject`/`checkProject`: the driver
loads sibling modules from disk only and a browser has no disk, so
the engine bundles the project in memory (mirroring driver module
semantics and NX08xx diagnostics; see `wasm/src/project.rs` for the
exact model and its documented divergences — no NPMX package roots
in the browser). There is no formatter in the WASM ABI, so `fmt`
honestly points at the `nexac fmt` CLI instead of pretending, and
no debugger: the VM exposes no stepping API, so breakpoints cannot
be offered honestly yet. Long-running programs run synchronously
on the page thread.

## Build & deploy

```sh
bash studio/build-wasm.sh        # builds studio/wasm/nexa.wasm (~1.0 MB, ~0.33 MB gzipped)
node studio/tests/wasm-smoke.mjs
python3 -m http.server -d studio 8080
```

Deploy the `studio/` directory as a static site (Vercel: root
directory `studio`, no build command; `studio/vercel.json` sets the
`application/wasm` content type). The built `nexa.wasm` is committed
so deployment needs no Rust toolchain; rebuild it after language
changes.
