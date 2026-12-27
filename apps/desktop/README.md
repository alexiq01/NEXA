# NEXA Studio — Desktop (Electron)

Desktop shell around the NEXA Studio web IDE (`../../studio`), bundled
fully offline: Monaco 0.52.2 is copied into `studio/monaco/vs` (no CDN),
and the NEXA compiler runs from the bundled `studio/wasm/nexa.wasm`.

The page is served over a private `nexa-studio://` protocol (see
`main.js`) instead of `file://`, so ES modules, `fetch()` of the WASM
module, Monaco workers and `localStorage` autosave all work offline
exactly like on the hosted site.

Native integration (via `preload.js`, `window.nexaDesktop`):

- File menu: New File (Ctrl+N), Open .nx File… (Ctrl+O),
  Save Active File As… (Ctrl+Shift+S), Run (Ctrl+Enter), Exit
- The Studio import/export buttons use native open/save dialogs
- Passing a `.nx` path on the command line (or double-clicking an
  associated `.nx` file) opens it in the editor
- External links open in the system browser; the window never
  navigates away from the bundled Studio

## Develop

```sh
npm install
npm run sync     # copy ../../studio -> ./studio, patch, bundle Monaco
npm start        # run the app
npm run smoke    # headless self-check (Monaco + WASM + Run), prints SMOKE_JSON
```

`scripts/sync-studio.mjs` regenerates `./studio` from the web Studio
and fails loudly if an upstream patch anchor changes, so re-run it
after changing `../../studio`.

## Package for Windows

```sh
npm run sync
npm run dist:win            # portable zip -> dist/NEXA-Studio-Windows-1.0.0-x64.zip
npm run dist:win:portable   # single-file portable .exe (needs Wine on Linux for rcedit)
```

The zip contains `NEXA Studio.exe` plus the Electron runtime; unzip
anywhere and run it — no installer, no admin rights. The build is
unsigned, so Windows SmartScreen will warn on first launch
("More info" → "Run anyway").
