# NEXA Studio v0.4.0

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
- Run button (Ctrl/Cmd+Enter): executes the active file (or `main.nx`)
  on the WASM VM; stdout, exit code and runtime in the Output panel
- Diagnostics as editor markers + Problems panel (click to jump)
- Examples gallery (hello, calculator, guessing game, generics,
  tasks/channels, strings, JSON, channel pipeline, plus a clearly
  flagged closures v0.4 preview) with English and Iraqi Arabic
  descriptions
- Terminal panel with real commands: `help`, `run [file]`,
  `check [file]`, `fmt [file]`, `ls`, `cat <file>`, `open <file>`,
  `version`, `clear` (with ↑/↓ history)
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
EOF; execution is capped (50M instructions); sibling-file modules
are not resolved (embedded `std::` works) — the current WASM ABI is
single-source (`run`/`check` only, no project map, no formatter),
so importing a project file shows a clear Arabic+English notice in
Output and `fmt` honestly points at the `nexac fmt` CLI instead of
pretending. If a future engine glue exposes `runProject`/`format`,
Studio picks them up automatically. Long-running programs run
synchronously on the page thread.

## Build & deploy

```sh
bash studio/build-wasm.sh        # builds studio/wasm/nexa.wasm (~0.8 MB, ~0.28 MB gzipped)
node studio/tests/wasm-smoke.mjs
python3 -m http.server -d studio 8080
```

Deploy the `studio/` directory as a static site (Vercel: root
directory `studio`, no build command; `studio/vercel.json` sets the
`application/wasm` content type). The built `nexa.wasm` is committed
so deployment needs no Rust toolchain; rebuild it after language
changes.
