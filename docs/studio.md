# NEXA Studio

<p align="center"><img src="https://nexa-studio-tau.vercel.app/assets/logo.jpg" alt="NEXA logo" width="360"></p>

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
  tasks/channels, strings) with English and Iraqi Arabic descriptions
- Settings: dark/light theme, font size, word wrap, minimap,
  Arabic (RTL) UI toggle — editor stays LTR; PWA-installable
- Official logo branding: splash, header, favicon, blue-purple
  gradient theme matching the emblem

## Browser limitations (honest stubs)

Filesystem and networking intrinsics return clear runtime errors in
the browser ("filesystem is not available in the browser"); stdin is
EOF; execution is capped (50M instructions). Multi-file projects
run via the `nexa_run_project` WASM ABI (sibling modules bundled,
diagnostics attributed per file); NPMX package roots are not
resolved in the browser (embedded `std::` works). There is no
debugger panel yet. Long-running programs run synchronously on the
page thread.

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
