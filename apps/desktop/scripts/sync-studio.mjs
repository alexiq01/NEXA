// Prepare the bundled offline Studio copy in ./studio:
//   1. copy ../../studio (the web IDE) when present in the repo,
//   2. patch the copy for desktop/offline use (local Monaco, native
//      open/save dialogs via window.nexaDesktop, menu actions),
//   3. copy Monaco 0.52.2 min/vs from node_modules into studio/monaco/vs.
// Idempotent: safe to re-run. Fails loudly if an expected patch anchor
// disappears upstream, so the desktop copy never silently goes stale.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const desktopDir = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const upstream = path.resolve(desktopDir, "../../studio");
const target = path.join(desktopDir, "studio");
const monacoPkg = path.join(desktopDir, "node_modules/monaco-editor");

const SKIP = new Set(["tests", "build-wasm.sh", "vercel.json"]);
if (fs.existsSync(path.join(upstream, "index.html"))) {
  fs.rmSync(target, { recursive: true, force: true });
  fs.cpSync(upstream, target, {
    recursive: true,
    filter: (src) => !SKIP.has(path.basename(src)),
  });
  console.log(`copied ${upstream} -> ${target}`);
} else if (fs.existsSync(path.join(target, "index.html"))) {
  console.log("upstream studio/ not found; keeping existing bundled copy");
} else {
  throw new Error(`no Studio source at ${upstream} and no bundled copy at ${target}`);
}

function patch(file, pairs) {
  const filePath = path.join(target, file);
  let text = fs.readFileSync(filePath, "utf8");
  for (const [from, to] of pairs) {
    if (text.includes(from)) text = text.replace(from, to);
    else if (!text.includes(to)) {
      throw new Error(`patch anchor not found in ${file}: ${from.slice(0, 80)}…`);
    }
  }
  fs.writeFileSync(filePath, text);
  console.log(`patched ${file} (${pairs.length} patches)`);
}

patch("index.html", [
  ["<title>NEXA Studio — Online IDE</title>", "<title>NEXA Studio</title>"],
  [
    '<script src="https://cdn.jsdelivr.net/npm/monaco-editor@0.52.2/min/vs/loader.js"></script>',
    '<script src="monaco/vs/loader.js"></script>',
  ],
]);

patch("app.js", [
  [
    "// Static, no build step. Monaco editor from CDN; the compiler runs in",
    "// Desktop bundle (fully offline): Monaco is bundled under ./monaco; the compiler runs in",
  ],
  [
    'const MONACO_VERSION = "0.52.2";\nconst MONACO_BASE = `https://cdn.jsdelivr.net/npm/monaco-editor@${MONACO_VERSION}/min/vs`;',
    'const MONACO_VERSION = "0.52.2"; // bundled locally, see scripts/sync-studio.mjs\n' +
      'const MONACO_ROOT = new URL("monaco/", document.baseURI).href;\n' +
      'const MONACO_BASE = MONACO_ROOT + "vs";',
  ],
  [
    "const src = `self.MonacoEnvironment={baseUrl:'https://cdn.jsdelivr.net/npm/monaco-editor@${MONACO_VERSION}/min/'};` +",
    "const src = `self.MonacoEnvironment={baseUrl:'${MONACO_ROOT}'};` +",
  ],
  [
    "The Monaco editor could not be loaded from the CDN, so a plain text editor is shown instead. Run still works.",
    "The bundled Monaco editor could not be loaded, so a plain text editor is shown instead. Run still works.",
  ],
  [
    "ما كدرنا نحمّل محرر Monaco من الـCDN، فدا نعرض محرر نصي بسيط. التشغيل يشتغل عادي.",
    "ما كدرنا نحمّل محرر Monaco المدمج، فدا نعرض محرر نصي بسيط. التشغيل يشتغل عادي.",
  ],
  ["Files autosave in this browser (localStorage).", "Files autosave inside this app."],
  ["الملفات تنحفظ تلقائياً بهذا المتصفح.", "الملفات تنحفظ تلقائياً داخل التطبيق."],
  [
    "Settings and files are stored only in this browser.",
    "Settings and files are stored only in this app.",
  ],
  ["الإعدادات والملفات تنحفظ بهذا المتصفح فقط.", "الإعدادات والملفات تنحفظ داخل التطبيق فقط."],
  // Native-dialog import helper (falls back to the web file picker).
  [
    "function exportActive() {",
    `async function importFromDesktop() {
  if (!window.nexaDesktop?.openFiles) { els["file-input"].click(); return; }
  const files = await window.nexaDesktop.openFiles();
  if (files && files.length) {
    importFiles(files.map((f) => ({ name: f.name, text: async () => f.content })));
  }
}
function exportActive() {`,
  ],
  // Export = native Save As dialog on desktop, download on the web.
  [
    `function exportActive() {
  syncActiveContent();
  const f = activeFile();
  const blob = new Blob([f.content], { type: "text/plain;charset=utf-8" });`,
    `async function exportActive() {
  syncActiveContent();
  const f = activeFile();
  if (window.nexaDesktop?.saveFile) {
    const result = await window.nexaDesktop.saveFile(f.name, f.content);
    if (!result?.canceled) toast(\`\${t("saved")} ✓ \${f.name}\`);
    return;
  }
  const blob = new Blob([f.content], { type: "text/plain;charset=utf-8" });`,
  ],
  [
    'els["btn-import"].addEventListener("click", () => els["file-input"].click());',
    'els["btn-import"].addEventListener("click", importFromDesktop);',
  ],
  // Desktop menu actions + .nx files passed on the command line.
  [
    'els["btn-export"].addEventListener("click", exportActive);',
    `els["btn-export"].addEventListener("click", exportActive);
  window.addEventListener("nexa-desktop-menu", (e) => {
    if (e.detail === "new") createFile(uniqueName("untitled.nx"));
    else if (e.detail === "open") importFromDesktop();
    else if (e.detail === "save") exportActive();
    else if (e.detail === "run") runProgram();
  });
  window.addEventListener("nexa-desktop-open-files", (e) => {
    const files = e.detail || [];
    if (files.length) {
      importFiles(files.map((f) => ({ name: f.name, text: async () => f.content })));
    }
  });`,
  ],
]);

// Monaco: bundle the exact version the web Studio loads from CDN.
const monacoVs = path.join(monacoPkg, "min/vs");
if (!fs.existsSync(path.join(monacoVs, "loader.js"))) {
  throw new Error("monaco-editor not installed; run `npm install` first");
}
const monacoTarget = path.join(target, "monaco");
fs.rmSync(monacoTarget, { recursive: true, force: true });
fs.mkdirSync(monacoTarget, { recursive: true });
fs.cpSync(monacoVs, path.join(monacoTarget, "vs"), { recursive: true });
for (const name of ["LICENSE", "ThirdPartyNotices.txt"]) {
  const src = path.join(monacoPkg, name);
  if (fs.existsSync(src)) fs.copyFileSync(src, path.join(monacoTarget, `${name}-monaco.txt`));
}
console.log(`bundled Monaco from ${monacoVs}`);

let files = 0;
let bytes = 0;
(function walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(p);
    else {
      files++;
      bytes += fs.statSync(p).size;
    }
  }
})(target);
console.log(`studio bundle: ${files} files, ${(bytes / 1024 / 1024).toFixed(1)} MiB`);
