// NEXA Studio — web IDE for the NEXA programming language.
// Desktop bundle (fully offline): Monaco is bundled under ./monaco; the compiler runs in
// WebAssembly via ./wasm/nexa.js (contract: loadNexa(wasmUrl) ->
// { run(source) -> { stdout, diagnostics, exitCode } }).
// Projects live in localStorage; nothing leaves the browser.
import { EXAMPLES } from "./examples.js";

const MONACO_VERSION = "0.52.2"; // bundled locally, see scripts/sync-studio.mjs
const MONACO_ROOT = new URL("monaco/", document.baseURI).href;
const MONACO_BASE = MONACO_ROOT + "vs";
const LS_PROJECT = "nexa-studio:project:v1";
const LS_SETTINGS = "nexa-studio:settings:v1";

/* ------------------------------------------------------------------ i18n */
const I18N = {
  en: {
    run: "Run", examples: "Examples", settings: "Settings", explorer: "Explorer",
    output: "Output", problems: "Problems", terminal: "Terminal", clear: "Clear",
    toggleSidebar: "Toggle sidebar (Ctrl+B)", togglePanel: "Toggle panel (Ctrl+`)",
    newFile: "New file", importFile: "Import .nx file", exportFile: "Download active file",
    project: "PROJECT", autosaveNote: "Files autosave inside this app. Run executes the active file — or main.nx if the active file has no fn main.",
    theme: "Theme", themeDark: "Dark", themeLight: "Light",
    fontSize: "Editor font size", language: "Interface language",
    wordWrap: "Word wrap", minimap: "Minimap",
    settingsNote: "Settings and files are stored only in this app.",
    cancel: "Cancel", retry: "Retry", rename: "Rename", delete: "Delete",
    wasmLoading: "Loading compiler…", wasmReady: "Compiler ready (WASM)",
    wasmError: "Compiler failed to load",
    wasmBanner: "The NEXA compiler (WebAssembly) could not be loaded, so Run is unavailable. Check your connection and retry — your code is safe and autosaved.",
    monacoBanner: "The bundled Monaco editor could not be loaded, so a plain text editor is shown instead. Run still works.",
    saved: "Saved", saving: "Saving…",
    newFileTitle: "New file name", renameTitle: "Rename file",
    nameInvalid: "Use letters, digits, _ - . and end with .nx",
    nameTaken: "A file with this name already exists.",
    deleteTitle: "Delete file?", deleteMsg: "will be deleted from this browser. This cannot be undone.",
    lastFile: "You cannot delete the last file.",
    imported: "Imported", exported: "Downloaded",
    exampleOpened: "Example opened as",
    noProblems: "No problems. Press Run to compile the active file.",
    outputEmpty: "Press Run (Ctrl+Enter) and the program output will appear here.",
    terminalReady: "NEXA Studio ready.",
    running: "Running", exitCode: "exit code", inMs: "in",
    redirectedRun: "has no fn main, running main.nx instead",
    diagnostics: "diagnostic(s)",
    lnCol: (l, c) => `Ln ${l}, Col ${c}`,
  },
  ar: {
    run: "شغّل", examples: "أمثلة", settings: "الإعدادات", explorer: "الملفات",
    output: "الناتج", problems: "المشاكل", terminal: "الطرفية", clear: "مسح",
    toggleSidebar: "إظهار/إخفاء القائمة (Ctrl+B)", togglePanel: "إظهار/إخفاء اللوحة (Ctrl+`)",
    newFile: "ملف جديد", importFile: "استيراد ملف .nx", exportFile: "تنزيل الملف الحالي",
    project: "المشروع", autosaveNote: "الملفات تنحفظ تلقائياً داخل التطبيق. التشغيل ينفّذ الملف الحالي — أو main.nx إذا الملف الحالي ما بيه fn main.",
    theme: "المظهر", themeDark: "داكن", themeLight: "فاتح",
    fontSize: "حجم خط المحرر", language: "لغة الواجهة",
    wordWrap: "التفاف الأسطر", minimap: "الخريطة المصغّرة",
    settingsNote: "الإعدادات والملفات تنحفظ داخل التطبيق فقط.",
    cancel: "إلغاء", retry: "حاول مرة ثانية", rename: "إعادة تسمية", delete: "حذف",
    wasmLoading: "دا يتحمّل المترجم…", wasmReady: "المترجم جاهز (WASM)",
    wasmError: "فشل تحميل المترجم",
    wasmBanner: "ما كدرنا نحمّل مترجم NEXA (WebAssembly)، فالتشغيل مو متاح هسه. تأكد من النت وحاول مرة ثانية — كودك محفوظ وآمن.",
    monacoBanner: "ما كدرنا نحمّل محرر Monaco المدمج، فدا نعرض محرر نصي بسيط. التشغيل يشتغل عادي.",
    saved: "انحفظ", saving: "دا ينحفظ…",
    newFileTitle: "اسم الملف الجديد", renameTitle: "إعادة تسمية الملف",
    nameInvalid: "استعمل حروف وأرقام و _ - . وخلّي النهاية .nx",
    nameTaken: "أكو ملف بهذا الاسم أصلاً.",
    deleteTitle: "تحذف الملف؟", deleteMsg: "راح ينحذف من هذا المتصفح. ما يتراجع.",
    lastFile: "ما تكدر تحذف آخر ملف.",
    imported: "تم الاستيراد", exported: "تم التنزيل",
    exampleOpened: "انفتح المثال باسم",
    noProblems: "ماكو مشاكل. اضغط تشغيل حتى تترجم الملف الحالي.",
    outputEmpty: "اضغط تشغيل (Ctrl+Enter) وناتج البرنامج يطلع هنا.",
    terminalReady: "NEXA Studio جاهز.",
    running: "دا يشتغل", exitCode: "رمز الخروج", inMs: "خلال",
    redirectedRun: "ما بيه fn main، دا نشغّل main.nx بداله",
    diagnostics: "تشخيص",
    lnCol: (l, c) => `سطر ${l}، عمود ${c}`,
  },
};
let lang = "en";
const t = (key) => (I18N[lang] && I18N[lang][key]) || I18N.en[key] || key;

/* ----------------------------------------------------------------- state */
const DEFAULT_CODE = EXAMPLES[0].code;
let project = loadJSON(LS_PROJECT) || {
  files: [{ name: "main.nx", content: DEFAULT_CODE }],
  active: "main.nx",
  openTabs: ["main.nx"],
};
let settings = Object.assign(
  { theme: "dark", fontSize: 14, lang: "en", wordWrap: false, minimap: false },
  loadJSON(LS_SETTINGS) || {}
);
lang = settings.lang === "ar" ? "ar" : "en";

let nexa = null;            // WASM compiler handle
let wasmState = "loading";  // loading | ready | error
let running = false;
let diagnostics = [];       // last run diagnostics
let diagFile = null;        // file the diagnostics belong to
let dirty = false;
let saveTimer = null;

function loadJSON(key) {
  try { const v = localStorage.getItem(key); return v ? JSON.parse(v) : null; }
  catch { return null; }
}
function persistProject() {
  syncActiveContent();
  localStorage.setItem(LS_PROJECT, JSON.stringify(project));
  dirty = false;
  renderTabs();
  setSavedLabel(t("saved") + " ✓");
}
function scheduleSave() {
  dirty = true;
  renderTabs();
  setSavedLabel(t("saving"));
  clearTimeout(saveTimer);
  saveTimer = setTimeout(persistProject, 400);
}
function persistSettings() { localStorage.setItem(LS_SETTINGS, JSON.stringify(settings)); }

const fileByName = (name) => project.files.find((f) => f.name === name);
const activeFile = () => fileByName(project.active) || project.files[0];

function uniqueName(wanted) {
  if (!fileByName(wanted)) return wanted;
  const stem = wanted.replace(/\.nx$/, "");
  for (let i = 2; ; i++) {
    const candidate = `${stem}-${i}.nx`;
    if (!fileByName(candidate)) return candidate;
  }
}
function normalizeName(raw) {
  let name = String(raw || "").trim();
  if (name && !name.endsWith(".nx")) name += ".nx";
  return name;
}
const validName = (name) => /^[A-Za-z0-9_][A-Za-z0-9_.-]*\.nx$/.test(name);

/* ------------------------------------------------------------------- dom */
const $ = (id) => document.getElementById(id);
const els = {};
["topbar","btn-sidebar","btn-examples","btn-settings","btn-run","wasm-banner","wasm-banner-text",
 "btn-wasm-retry","sidebar","sidebar-scrim","file-list","example-list","example-grid","tabs","editor",
 "panel","panel-output","panel-problems","panel-terminal","problems-count","btn-clear-panel",
 "btn-toggle-panel","status-wasm","status-file","status-saved","status-pos","settings-modal",
 "examples-modal","prompt-modal","prompt-title","prompt-input","prompt-error","prompt-ok",
 "prompt-cancel","toast","file-input","btn-new-file","btn-import","btn-export","splash",
 "set-theme","set-font","set-font-val","set-lang","set-wrap","set-minimap",
].forEach((id) => { els[id] = $(id); });

let toastTimer = null;
function toast(msg) {
  els.toast.textContent = msg;
  els.toast.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => els.toast.classList.add("hidden"), 2600);
}
function setSavedLabel(text) { els["status-saved"].textContent = text; }
function esc(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

/* ------------------------------------------------------- prompt / confirm */
let promptResolve = null;
function showPrompt(title, initial, validate) {
  return new Promise((resolve) => {
    promptResolve = (value) => { els["prompt-modal"].classList.add("hidden"); resolve(value); };
    els["prompt-title"].textContent = title;
    els["prompt-input"].classList.remove("hidden");
    els["prompt-input"].value = initial || "";
    els["prompt-error"].classList.add("hidden");
    els["prompt-ok"].textContent = "OK";
    els["prompt-modal"].classList.remove("hidden");
    els["prompt-input"].focus();
    els["prompt-input"].select();
    els["prompt-ok"].onclick = () => {
      const value = els["prompt-input"].value;
      const err = validate ? validate(value) : null;
      if (err) {
        els["prompt-error"].textContent = err;
        els["prompt-error"].classList.remove("hidden");
        return;
      }
      promptResolve(value);
    };
    els["prompt-cancel"].onclick = () => promptResolve(null);
    els["prompt-input"].onkeydown = (e) => {
      if (e.key === "Enter") els["prompt-ok"].click();
      if (e.key === "Escape") promptResolve(null);
    };
  });
}
function showConfirm(title, message) {
  return new Promise((resolve) => {
    promptResolve = (value) => { els["prompt-modal"].classList.add("hidden"); resolve(!!value); };
    els["prompt-title"].textContent = title;
    els["prompt-input"].classList.add("hidden");
    els["prompt-error"].textContent = message;
    els["prompt-error"].classList.remove("hidden");
    els["prompt-error"].style.color = "var(--muted)";
    els["prompt-ok"].textContent = t("delete");
    els["prompt-modal"].classList.remove("hidden");
    els["prompt-ok"].onclick = () => { els["prompt-error"].style.color = ""; promptResolve(true); };
    els["prompt-cancel"].onclick = () => { els["prompt-error"].style.color = ""; promptResolve(false); };
  });
}

/* ------------------------------------------------------------ file ops */
function syncActiveContent() {
  const f = activeFile();
  if (f && editorApi) f.content = editorApi.getValue();
}
function openFile(name, focus = true) {
  if (!fileByName(name)) return;
  syncActiveContent();
  project.active = name;
  if (!project.openTabs.includes(name)) project.openTabs.push(name);
  editorApi && editorApi.setFile(activeFile());
  renderFiles(); renderTabs(); renderStatusFile();
  persistProjectSoon();
  if (focus && editorApi) editorApi.focus();
  if (window.innerWidth <= 760) setSidebar(false);
}
function persistProjectSoon() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(persistProject, 150);
}
function closeTab(name) {
  const idx = project.openTabs.indexOf(name);
  if (idx === -1) return;
  project.openTabs.splice(idx, 1);
  if (project.active === name) {
    const next = project.openTabs[Math.min(idx, project.openTabs.length - 1)] || project.files[0].name;
    openFile(next, false);
  } else {
    renderTabs(); persistProjectSoon();
  }
}
async function createFile(initial = "untitled.nx", content = null) {
  const raw = await showPrompt(t("newFileTitle"), initial, (v) => {
    const name = normalizeName(v);
    if (!validName(name)) return t("nameInvalid");
    if (fileByName(name)) return t("nameTaken");
    return null;
  });
  if (raw === null) return null;
  const name = normalizeName(raw);
  const starter = content !== null ? content :
    `module main;\n\nfn main() -> i32 {\n    print("Hello from ${name}");\n    return 0;\n}\n`;
  project.files.push({ name, content: starter });
  openFile(name);
  logLine(`created <b>${esc(name)}</b>`);
  return name;
}
async function renameFile(oldName) {
  const raw = await showPrompt(t("renameTitle"), oldName, (v) => {
    const name = normalizeName(v);
    if (!validName(name)) return t("nameInvalid");
    if (name !== oldName && fileByName(name)) return t("nameTaken");
    return null;
  });
  if (raw === null) return;
  const name = normalizeName(raw);
  if (name === oldName) return;
  syncActiveContent();
  const f = fileByName(oldName);
  f.name = name;
  project.openTabs = project.openTabs.map((n) => (n === oldName ? name : n));
  if (project.active === oldName) project.active = name;
  if (diagFile === oldName) diagFile = name;
  editorApi && editorApi.renameFile(oldName, f);
  renderFiles(); renderTabs(); renderStatusFile(); persistProjectSoon();
  logLine(`renamed <b>${esc(oldName)}</b> → <b>${esc(name)}</b>`);
}
async function deleteFile(name) {
  if (project.files.length <= 1) { toast(t("lastFile")); return; }
  const ok = await showConfirm(t("deleteTitle"), `${name} ${t("deleteMsg")}`);
  if (!ok) return;
  project.files = project.files.filter((f) => f.name !== name);
  project.openTabs = project.openTabs.filter((n) => n !== name);
  editorApi && editorApi.disposeFile(name);
  if (diagFile === name) { diagnostics = []; diagFile = null; renderProblems(); }
  if (project.active === name) {
    project.active = project.openTabs[0] || project.files[0].name;
    if (!project.openTabs.includes(project.active)) project.openTabs.push(project.active);
    editorApi && editorApi.setFile(activeFile());
  }
  renderFiles(); renderTabs(); renderStatusFile(); persistProjectSoon();
  logLine(`deleted <b>${esc(name)}</b>`);
}
async function importFromDesktop() {
  if (!window.nexaDesktop?.openFiles) { els["file-input"].click(); return; }
  const files = await window.nexaDesktop.openFiles();
  if (files && files.length) {
    importFiles(files.map((f) => ({ name: f.name, text: async () => f.content })));
  }
}
async function exportActive() {
  syncActiveContent();
  const f = activeFile();
  if (window.nexaDesktop?.saveFile) {
    const result = await window.nexaDesktop.saveFile(f.name, f.content);
    if (!result?.canceled) toast(`${t("saved")} ✓ ${f.name}`);
    return;
  }
  const blob = new Blob([f.content], { type: "text/plain;charset=utf-8" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = f.name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 2000);
  toast(`${t("exported")} ${f.name}`);
}
async function importFiles(fileList) {
  let last = null;
  for (const file of fileList) {
    const text = await file.text();
    const wanted = normalizeName(file.name.replace(/[^\w.-]+/g, "_"));
    const name = uniqueName(validName(wanted) ? wanted : "imported.nx");
    project.files.push({ name, content: text });
    last = name;
    logLine(`imported <b>${esc(name)}</b>`);
  }
  if (last) { openFile(last); toast(`${t("imported")} ${last}`); }
}
function openExample(example) {
  const existing = fileByName(example.file);
  if (existing && existing.content === example.code) {
    openFile(example.file);
  } else {
    const name = uniqueName(example.file);
    project.files.push({ name, content: example.code });
    openFile(name);
    toast(`${t("exampleOpened")} ${name}`);
  }
  els["examples-modal"].classList.add("hidden");
  switchSideView("explorer");
}

/* -------------------------------------------------------------- rendering */
function renderFiles() {
  els["file-list"].innerHTML = project.files.map((f) => `
    <li class="file-item ${f.name === project.active ? "active" : ""}" data-file="${esc(f.name)}">
      <span class="file-ico">nx</span>
      <span class="file-name">${esc(f.name)}</span>
      <span class="file-ops">
        <button class="file-op" data-op="rename" title="${esc(t("rename"))}">✎</button>
        <button class="file-op" data-op="delete" title="${esc(t("delete"))}">🗑</button>
      </span>
    </li>`).join("");
  els["file-list"].querySelectorAll(".file-item").forEach((item) => {
    const name = item.dataset.file;
    item.addEventListener("click", (e) => {
      const op = e.target.closest("[data-op]")?.dataset.op;
      if (op === "rename") { e.stopPropagation(); renameFile(name); }
      else if (op === "delete") { e.stopPropagation(); deleteFile(name); }
      else openFile(name);
    });
  });
}
function renderTabs() {
  els.tabs.innerHTML = project.openTabs.map((name) => `
    <div class="tab ${name === project.active ? "active" : ""}" role="tab" data-tab="${esc(name)}">
      ${name === project.active && dirty ? '<span class="tab-dot"></span>' : ""}
      <span class="tab-name">${esc(name)}</span>
      <button class="tab-close" data-close="${esc(name)}" aria-label="Close ${esc(name)}">✕</button>
    </div>`).join("");
  els.tabs.querySelectorAll(".tab").forEach((tab) => {
    tab.addEventListener("click", (e) => {
      const close = e.target.closest("[data-close]")?.dataset.close;
      if (close) { e.stopPropagation(); closeTab(close); }
      else openFile(tab.dataset.tab);
    });
  });
}
function renderStatusFile() { els["status-file"].textContent = project.active; }
function exampleCardHTML(ex) {
  return `
    <button class="example-card" data-example="${ex.id}">
      <span class="ex-ico">nx</span>
      <h3>${esc(ex.title[lang] || ex.title.en)}</h3>
      <p>${esc(ex.desc[lang] || ex.desc.en)}</p>
      <span class="ex-file">${esc(ex.file)}</span>
    </button>`;
}
function renderExamples() {
  const html = EXAMPLES.map(exampleCardHTML).join("");
  els["example-list"].innerHTML = html;
  els["example-grid"].innerHTML = html;
  document.querySelectorAll("[data-example]").forEach((card) => {
    card.addEventListener("click", () => {
      const ex = EXAMPLES.find((e) => e.id === card.dataset.example);
      if (ex) openExample(ex);
    });
  });
}
function switchSideView(view) {
  document.querySelectorAll(".activity-btn[data-view]").forEach((b) =>
    b.classList.toggle("active", b.dataset.view === view));
  $("view-explorer").classList.toggle("hidden", view !== "explorer");
  $("view-examples").classList.toggle("hidden", view !== "examples");
  if (window.innerWidth <= 760) setSidebar(true);
}
function setSidebar(open) {
  document.body.classList.toggle("sidebar-closed", !open);
  els["sidebar-scrim"].classList.toggle("hidden", !open || window.innerWidth > 760);
  setTimeout(() => editorApi && editorApi.layout(), 270);
}
const sidebarOpen = () => !document.body.classList.contains("sidebar-closed");

/* ----------------------------------------------------------------- panel */
let activePanel = "output";
function switchPanel(name) {
  activePanel = name;
  document.querySelectorAll(".panel-tab").forEach((b) =>
    b.classList.toggle("active", b.dataset.panel === name));
  ["output", "problems", "terminal"].forEach((p) =>
    $(`panel-${p}`).classList.toggle("hidden", p !== name));
  els.panel.classList.remove("collapsed");
}
function panelScrollBottom() {
  const body = $("panel-body");
  body.scrollTop = body.scrollHeight;
}
function logLine(html) {
  const el = els["panel-terminal"];
  if (el.dataset.empty) { el.innerHTML = ""; delete el.dataset.empty; }
  const time = new Date().toLocaleTimeString([], { hour12: false });
  el.innerHTML += `<div class="log-line">[${time}] ${html}</div>`;
  if (activePanel === "terminal") panelScrollBottom();
}
function renderProblems() {
  const count = diagnostics.length;
  els["problems-count"].textContent = count;
  els["problems-count"].classList.toggle("hidden", count === 0);
  if (!count) {
    els["panel-problems"].innerHTML = `<div class="panel-empty">${esc(t("noProblems"))}</div>`;
    return;
  }
  els["panel-problems"].innerHTML = diagnostics.map((d, i) => `
    <button class="problem-row" data-diag="${i}">
      <span class="p-code">${esc(d.code || "error")}</span>
      <span class="p-msg">${esc(d.message || "")}</span>
      <span class="p-loc">${esc(diagFile || "")}:${d.line || 1}:${d.column || 1}</span>
    </button>`).join("");
  els["panel-problems"].querySelectorAll("[data-diag]").forEach((row) => {
    row.addEventListener("click", () => {
      const d = diagnostics[Number(row.dataset.diag)];
      if (diagFile && fileByName(diagFile) && diagFile !== project.active) openFile(diagFile, false);
      editorApi && editorApi.reveal(d.line || 1, d.column || 1);
    });
  });
}
function renderOutputEmpty() {
  els["panel-output"].innerHTML = `<div class="panel-empty">${esc(t("outputEmpty"))}</div>`;
  els["panel-output"].dataset.empty = "1";
}

/* ------------------------------------------------- editor (Monaco/text) */
let editorApi = null;

const KEYWORDS = ["module","fn","let","var","const","struct","enum","trait","impl","match",
  "if","else","while","for","in","return","break","continue","spawn","await","task",
  "resource","extern","unsafe","pub","use","as","mut","true","false"];
const TYPES = ["i8","i16","i32","i64","i128","u8","u16","u32","u64","u128","f32","f64",
  "bool","char","String","Vector","Array","Option","Result","Channel","Self"];
const BUILTINS = ["print","channel","Some","None","Ok","Err"];
const KEYWORD_DOCS = {
  module: "`module main;` — declares the module every NEXA file starts with.",
  fn: "`fn name(args) -> Type { ... }` — declares a function.",
  let: "`let x = 1;` — immutable binding. Use `var` when it must change.",
  var: "`var x = 1;` — mutable binding.",
  const: "`const LIMIT: i64 = 100;` — compile-time constant.",
  struct: "`struct Point { x: i64, y: i64 }` — product type; generics: `struct Box<T> { value: T }`.",
  enum: "`enum Shape { Circle(f64), Empty }` — sum type, destructured with `match`.",
  trait: "`trait Area { fn area(&self) -> f64; }` — shared behaviour contract.",
  impl: "`impl Area for Circle { ... }` — implements a trait or inherent methods.",
  match: "`match value { Some(x) => ..., None => ... }` — exhaustive pattern matching.",
  spawn: "`let h = spawn worker(1);` — starts a `task fn`; collect with `await`.",
  await: "`await h` — waits for a spawned task and yields its result.",
  task: "`task fn worker(id: i64) -> i64 { ... }` — a function that can be spawned.",
  resource: "`resource { timeout: 5s }` — declares runtime limits enforced by the runtime.",
  extern: "`extern \"C\" { fn puts(s: *const char) -> i32; }` — FFI declarations.",
  unsafe: "Marks code that may break memory-safety rules; keep it small and audited.",
  pub: "`pub fn ...` — makes an item visible outside its module.",
  use: "`use std::strings;` — imports a standard-library module.",
  print: "`print(value);` — prints a value followed by a newline.",
  channel: "`let ch: Channel<i64> = channel();` — creates a task channel.",
};

function registerNexaLanguage(monaco) {
  monaco.languages.register({ id: "nexa", extensions: [".nx"], aliases: ["NEXA", "nexa"] });
  monaco.languages.setLanguageConfiguration("nexa", {
    comments: { lineComment: "//", blockComment: ["/*", "*/"] },
    brackets: [["{", "}"], ["[", "]"], ["(", ")"]],
    autoClosingPairs: [
      { open: "{", close: "}" }, { open: "[", close: "]" }, { open: "(", close: ")" },
      { open: '"', close: '"', notIn: ["string", "comment"] },
      { open: "'", close: "'", notIn: ["string", "comment"] },
    ],
    surroundingPairs: [
      { open: "{", close: "}" }, { open: "[", close: "]" }, { open: "(", close: ")" },
      { open: '"', close: '"' }, { open: "'", close: "'" },
    ],
    wordPattern: /[A-Za-z_][A-Za-z0-9_]*/,
    indentationRules: {
      increaseIndentPattern: /\{\s*$/,
      decreaseIndentPattern: /^\s*\}/,
    },
  });
  monaco.languages.setMonarchTokensProvider("nexa", {
    keywords: KEYWORDS,
    types: TYPES,
    builtins: BUILTINS,
    operators: ["->","=>","::","==","!=","<=",">=","&&","||","+=","-=","*=","/=","%=",
      "+","-","*","/","%","^","=","<",">","!","&","|","?",".",",",":",";"],
    tokenizer: {
      root: [
        [/#\[[^\]]*\]/, "annotation"],
        [/\/\/.*$/, "comment"],
        [/\/\*/, "comment", "@blockComment"],
        [/"([^"\\]|\\.)*$/, "string.invalid"],
        [/"/, "string", "@string"],
        [/'(?:\\.|[^'\\])'/, "string.char"],
        [/\b0[xX][0-9a-fA-F_]+\b/, "number.hex"],
        [/\b0[bB][01_]+\b/, "number.binary"],
        [/\b\d[\d_]*(\.\d[\d_]*)?([eE][+-]?\d+)?\b/, "number"],
        [/\b[A-Z][A-Za-z0-9_]*\b/, { cases: { "@types": "type", "@builtins": "predefined", "@default": "type.identifier" } }],
        [/\b[a-z_][A-Za-z0-9_]*(?=\s*\()/, { cases: { "@keywords": "keyword", "@builtins": "predefined", "@default": "function" } }],
        [/\b[a-z_][A-Za-z0-9_]*\b/, { cases: { "@keywords": "keyword", "@types": "type", "@builtins": "predefined", "@default": "identifier" } }],
        [/->|=>|::/, "operator.arrow"],
        [/[{}()\[\]]/, "@brackets"],
        [/[<>]=?|==|!=|&&|\|\||[+\-*\/%^]=?|!|&|\||\?/, "operator"],
        [/[.,:;]/, "delimiter"],
        [/\s+/, "white"],
      ],
      blockComment: [
        [/[^/*]+/, "comment"],
        [/\*\//, "comment", "@pop"],
        [/[/*]/, "comment"],
      ],
      string: [
        [/[^"\\]+/, "string"],
        [/\\./, "string.escape"],
        [/"/, "string", "@pop"],
      ],
    },
  });

  const SNIPPETS = [
    ["fn", "Function", "fn ${1:name}(${2:args}) -> ${3:i64} {\n\t$0\n}"],
    ["main", "Main function", "module main;\n\nfn main() -> i32 {\n\t$0\n\treturn 0;\n}"],
    ["match", "Match expression", "match ${1:value} {\n\t${2:Some(x)} => $0,\n\t${3:None} => ${4:0},\n}"],
    ["struct", "Struct", "struct ${1:Name} {\n\t${2:field}: ${3:i64},\n}"],
    ["enum", "Enum", "enum ${1:Name} {\n\t${2:Variant}(${3:i64}),\n\t${4:Empty},\n}"],
    ["task", "Task function + spawn/await", "task fn ${1:worker}(${2:id}: i64) -> i64 {\n\t$0\n}\n\n// let h = spawn ${1:worker}(1);\n// print(await h);"],
    ["channel", "Channel producer/consumer", "let ch: Channel<${1:i64}> = channel();\nch.send(${2:42});\nprint(ch.recv());\nch.close();"],
    ["if", "If / else", "if ${1:condition} {\n\t$0\n} else {\n\t\n}"],
    ["while", "While loop", "while ${1:condition} {\n\t$0\n}"],
    ["for", "For loop", "for ${1:item} in ${2:values} {\n\t$0\n}"],
    ["print", "Print", "print($0);"],
    ["use", "Use std module", "use std::${1|strings,collections,core,io,math,filesystem|};"],
  ];
  monaco.languages.registerCompletionItemProvider("nexa", {
    provideCompletionItems(model, position) {
      const word = model.getWordUntilPosition(position);
      const range = {
        startLineNumber: position.lineNumber, endLineNumber: position.lineNumber,
        startColumn: word.startColumn, endColumn: word.endColumn,
      };
      const K = monaco.languages.CompletionItemKind;
      const suggestions = [];
      for (const kw of KEYWORDS) suggestions.push({
        label: kw, kind: K.Keyword, insertText: kw, range,
        documentation: KEYWORD_DOCS[kw] ? { value: KEYWORD_DOCS[kw] } : undefined,
      });
      for (const ty of TYPES) suggestions.push({ label: ty, kind: K.Class, insertText: ty, range });
      for (const b of BUILTINS) suggestions.push({
        label: b, kind: K.Function, insertText: b, range,
        documentation: KEYWORD_DOCS[b] ? { value: KEYWORD_DOCS[b] } : undefined,
      });
      for (const mod of ["std::strings","std::collections","std::core","std::io","std::math","std::filesystem"])
        suggestions.push({ label: mod, kind: K.Module, insertText: mod, range });
      for (const [label, detail, body] of SNIPPETS) suggestions.push({
        label, kind: K.Snippet, detail, insertText: body, range,
        insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
      });
      return { suggestions };
    },
  });
  monaco.languages.registerHoverProvider("nexa", {
    provideHover(model, position) {
      const word = model.getWordAtPosition(position);
      if (!word || !KEYWORD_DOCS[word.word]) return null;
      return {
        range: new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn),
        contents: [{ value: `**${word.word}** — NEXA` }, { value: KEYWORD_DOCS[word.word] }],
      };
    },
  });

  monaco.editor.defineTheme("nexa-dark", {
    base: "vs-dark", inherit: true,
    rules: [
      { token: "keyword", foreground: "c792ea", fontStyle: "bold" },
      { token: "type", foreground: "4dd0e1" },
      { token: "type.identifier", foreground: "7dd3fc" },
      { token: "function", foreground: "82aaff" },
      { token: "predefined", foreground: "ffcb6b" },
      { token: "string", foreground: "a5e8a0" },
      { token: "string.char", foreground: "a5e8a0" },
      { token: "string.escape", foreground: "f78c6c" },
      { token: "number", foreground: "f78c6c" },
      { token: "comment", foreground: "5c6f96", fontStyle: "italic" },
      { token: "annotation", foreground: "ffcb6b" },
      { token: "operator.arrow", foreground: "89ddff" },
      { token: "delimiter", foreground: "8fa3c8" },
    ],
    colors: {
      "editor.background": "#0a0f1f",
      "editor.foreground": "#e6ecff",
      "editor.lineHighlightBackground": "#131c38",
      "editorCursor.foreground": "#00c2ff",
      "editor.selectionBackground": "#2e7bff55",
      "editorLineNumber.foreground": "#46587f",
      "editorLineNumber.activeForeground": "#9db8e8",
      "editorIndentGuide.background1": "#1a2444",
      "editorWidget.background": "#10162a",
      "editorWidget.border": "#2a3a66",
      "editorSuggestWidget.background": "#10162a",
      "editorSuggestWidget.selectedBackground": "#2e7bff44",
      "scrollbarSlider.background": "#2a3a6688",
    },
  });
  monaco.editor.defineTheme("nexa-light", {
    base: "vs", inherit: true,
    rules: [
      { token: "keyword", foreground: "7c3aed", fontStyle: "bold" },
      { token: "type", foreground: "0284c7" },
      { token: "type.identifier", foreground: "0369a1" },
      { token: "function", foreground: "2563eb" },
      { token: "predefined", foreground: "b45309" },
      { token: "string", foreground: "15803d" },
      { token: "number", foreground: "ea580c" },
      { token: "comment", foreground: "7a8bb0", fontStyle: "italic" },
      { token: "annotation", foreground: "b45309" },
    ],
    colors: {
      "editor.background": "#fbfcff",
      "editor.foreground": "#14204a",
      "editor.lineHighlightBackground": "#e8efff",
      "editorCursor.foreground": "#9333ea",
      "editor.selectionBackground": "#2e7bff33",
    },
  });
}

function createMonacoEditor(monaco) {
  registerNexaLanguage(monaco);
  const models = new Map(); // name -> model
  const viewStates = new Map();
  const modelFor = (file) => {
    let m = models.get(file.name);
    if (!m) {
      m = monaco.editor.createModel(file.content, "nexa",
        monaco.Uri.parse(`inmemory://nexa/${encodeURIComponent(file.name)}`));
      m.onDidChangeContent(() => { if (project.active === file.name) scheduleSave(); });
      models.set(file.name, m);
    }
    return m;
  };
  const editor = monaco.editor.create(els.editor, {
    model: modelFor(activeFile()),
    theme: settings.theme === "light" ? "nexa-light" : "nexa-dark",
    fontSize: settings.fontSize,
    fontFamily: "'Cascadia Code','JetBrains Mono',Consolas,Menlo,monospace",
    automaticLayout: true,
    minimap: { enabled: settings.minimap },
    wordWrap: settings.wordWrap ? "on" : "off",
    bracketPairColorization: { enabled: true },
    guides: { bracketPairs: true, indentation: true },
    matchBrackets: "always",
    tabSize: 4, insertSpaces: true,
    smoothScrolling: true, cursorBlinking: "smooth",
    padding: { top: 12, bottom: 12 },
    scrollBeyondLastLine: false,
    renderLineHighlight: "all",
    suggest: { showSnippets: true },
    quickSuggestions: { other: true, comments: false, strings: false },
  });
  editor.onDidChangeCursorPosition((e) => {
    els["status-pos"].textContent = t("lnCol")(e.position.lineNumber, e.position.column);
  });
  editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Enter, () => runProgram());
  editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => { persistProject(); toast(t("saved") + " ✓"); });
  let current = project.active;
  return {
    kind: "monaco",
    getValue: () => editor.getValue(),
    setFile(file) {
      viewStates.set(current, editor.saveViewState());
      current = file.name;
      editor.setModel(modelFor(file));
      const vs = viewStates.get(file.name);
      if (vs) editor.restoreViewState(vs);
      applyMarkers(monaco, models);
    },
    renameFile(oldName, file) {
      const old = models.get(oldName);
      if (old) { models.delete(oldName); old.dispose(); }
      viewStates.delete(oldName);
      if (current === oldName) { current = file.name; editor.setModel(modelFor(file)); }
      else modelFor(file);
    },
    disposeFile(name) {
      const m = models.get(name);
      if (m) { models.delete(name); m.dispose(); }
      viewStates.delete(name);
    },
    reveal(line, column) {
      editor.revealLineInCenter(line);
      editor.setPosition({ lineNumber: line, column });
      editor.focus();
    },
    setMarkers: () => applyMarkers(monaco, models),
    applySettings() {
      monaco.editor.setTheme(settings.theme === "light" ? "nexa-light" : "nexa-dark");
      editor.updateOptions({
        fontSize: settings.fontSize,
        wordWrap: settings.wordWrap ? "on" : "off",
        minimap: { enabled: settings.minimap },
      });
    },
    focus: () => editor.focus(),
    layout: () => editor.layout(),
  };
}
function applyMarkers(monaco, models) {
  for (const [name, model] of models) {
    if (name !== diagFile || !diagnostics.length) {
      monaco.editor.setModelMarkers(model, "nexa", []);
      continue;
    }
    monaco.editor.setModelMarkers(model, "nexa", diagnostics.map((d) => ({
      severity: d.severity === "warning" ? monaco.MarkerSeverity.Warning : monaco.MarkerSeverity.Error,
      message: `${d.code || "error"}: ${d.message || ""}`,
      startLineNumber: Math.max(1, d.line || 1),
      startColumn: Math.max(1, d.column || 1),
      endLineNumber: Math.max(1, d.line || 1),
      endColumn: Math.max(1, d.column || 1) + 1,
      source: "nexac",
    })));
  }
}
function createFallbackEditor() {
  const ta = document.createElement("textarea");
  ta.dir = "ltr"; ta.spellcheck = false;
  ta.value = activeFile().content;
  ta.style.cssText = "width:100%;height:100%;resize:none;border:none;outline:none;padding:14px;" +
    "background:var(--editor-bg);color:var(--text);font-family:var(--mono);line-height:1.6;";
  els.editor.appendChild(ta);
  const updatePos = () => {
    const upto = ta.value.slice(0, ta.selectionStart);
    const lines = upto.split("\n");
    els["status-pos"].textContent = t("lnCol")(lines.length, lines[lines.length - 1].length + 1);
  };
  ta.addEventListener("input", scheduleSave);
  ta.addEventListener("keyup", updatePos);
  ta.addEventListener("click", updatePos);
  ta.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      e.preventDefault();
      document.execCommand("insertText", false, "    ");
    }
  });
  return {
    kind: "fallback",
    getValue: () => ta.value,
    setFile(file) { ta.value = file.content; updatePos(); },
    renameFile() {}, disposeFile() {},
    reveal(line, column) {
      const lines = ta.value.split("\n");
      let pos = 0;
      for (let i = 0; i < line - 1 && i < lines.length; i++) pos += lines[i].length + 1;
      pos += Math.max(0, column - 1);
      ta.focus(); ta.setSelectionRange(pos, pos + 1);
    },
    setMarkers() {},
    applySettings() { ta.style.fontSize = settings.fontSize + "px"; },
    focus: () => ta.focus(),
    layout() {},
  };
}
function loadMonaco() {
  return new Promise((resolve, reject) => {
    if (typeof window.require !== "function") { reject(new Error("loader missing")); return; }
    window.MonacoEnvironment = {
      getWorkerUrl() {
        const src = `self.MonacoEnvironment={baseUrl:'${MONACO_ROOT}'};` +
          `importScripts('${MONACO_BASE}/base/worker/workerMain.js');`;
        return URL.createObjectURL(new Blob([src], { type: "text/javascript" }));
      },
    };
    window.require.config({ paths: { vs: MONACO_BASE } });
    const timer = setTimeout(() => reject(new Error("monaco timeout")), 20000);
    window.require(["vs/editor/editor.main"],
      () => { clearTimeout(timer); resolve(window.monaco); },
      (err) => { clearTimeout(timer); reject(err); });
  });
}

/* ------------------------------------------------------------------ wasm */
function setWasmState(state, detail) {
  wasmState = state;
  const dot = els["status-wasm"].querySelector(".dot");
  const label = els["status-wasm"].querySelector("span");
  dot.className = "dot " + (state === "ready" ? "ready" : state === "error" ? "error" : "loading");
  label.textContent = state === "ready" ? t("wasmReady")
    : state === "error" ? t("wasmError") : t("wasmLoading");
  els["btn-run"].disabled = state !== "ready" || running;
  if (state === "error") {
    els["wasm-banner-text"].textContent =
      t("wasmBanner") + (detail ? ` (${detail})` : "");
    els["wasm-banner"].classList.remove("hidden");
  } else {
    els["wasm-banner"].classList.add("hidden");
  }
}
async function loadCompiler() {
  setWasmState("loading");
  try {
    const mod = await import("./wasm/nexa.js");
    if (typeof mod.loadNexa !== "function") throw new Error("wasm/nexa.js does not export loadNexa");
    nexa = await mod.loadNexa("./wasm/nexa.wasm");
    if (!nexa || typeof nexa.run !== "function") throw new Error("loadNexa did not return { run }");
    setWasmState("ready");
    logLine("compiler loaded: <b>wasm/nexa.wasm</b>");
  } catch (err) {
    nexa = null;
    setWasmState("error", err && err.message ? err.message : String(err));
    logLine(`compiler load failed: ${esc(err && err.message ? err.message : String(err))}`);
  }
}

/* ------------------------------------------------------------------- run */
async function runProgram() {
  if (running) return;
  if (wasmState !== "ready" || !nexa) { setWasmState(wasmState); switchPanel("terminal"); return; }
  syncActiveContent();
  persistProject();
  let target = activeFile();
  if (!/\bfn\s+main\s*\(/.test(target.content)) {
    const main = fileByName("main.nx");
    if (main && main !== target) {
      logLine(`<b>${esc(target.name)}</b> ${esc(t("redirectedRun"))}`);
      target = main;
    }
  }
  running = true;
  els["btn-run"].disabled = true;
  els["btn-run"].classList.add("running");
  switchPanel("output");
  const out = els["panel-output"];
  if (out.dataset.empty) { out.innerHTML = ""; delete out.dataset.empty; }
  const stamp = new Date().toLocaleTimeString([], { hour12: false });
  out.innerHTML += `<div class="run-head">$ nexac run ${esc(target.name)} <span class="run-meta">· ${stamp}</span></div>`;
  panelScrollBottom();
  const started = performance.now();
  let result;
  try {
    result = await nexa.run(target.content);
  } catch (err) {
    result = { stdout: "", exitCode: 1, diagnostics: [{ code: "NX-STUDIO", message: String(err && err.message || err), line: 1, column: 1 }] };
  }
  const ms = Math.max(0, Math.round(performance.now() - started));
  diagnostics = Array.isArray(result.diagnostics) ? result.diagnostics : [];
  diagFile = target.name;
  const stdout = typeof result.stdout === "string" ? result.stdout : "";
  if (stdout) out.innerHTML += `<div>${esc(stdout.replace(/\n$/, ""))}</div>`;
  if (typeof result.stderr === "string" && result.stderr) {
    out.innerHTML += `<div class="diag-line">${esc(result.stderr.replace(/\n$/, ""))}</div>`;
  }
  for (const d of diagnostics) {
    out.innerHTML += `<div class="diag-line">${esc(target.name)}:${d.line || 1}:${d.column || 1} ${esc(d.code || "error")}: ${esc(d.message || "")}</div>`;
  }
  const code = typeof result.exitCode === "number" ? result.exitCode : (diagnostics.length ? 1 : 0);
  const okCls = code === 0 && !diagnostics.length ? "ok" : "bad";
  out.innerHTML += `<div class="run-meta">— ${esc(t("exitCode"))} <span class="${okCls}">${code}</span>` +
    (diagnostics.length ? ` · ${diagnostics.length} ${esc(t("diagnostics"))}` : "") +
    ` · ${esc(t("inMs"))} ${ms}ms</div><div> </div>`;
  panelScrollBottom();
  renderProblems();
  editorApi && editorApi.setMarkers();
  if (diagnostics.length) switchPanel("problems");
  logLine(`ran <b>${esc(target.name)}</b> → exit ${code}, ${diagnostics.length} diagnostic(s), ${ms}ms`);
  running = false;
  els["btn-run"].classList.remove("running");
  els["btn-run"].disabled = wasmState !== "ready";
}

/* ------------------------------------------------------- settings / i18n */
function applyI18n() {
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === "ar" ? "rtl" : "ltr";
  document.querySelectorAll("[data-i18n]").forEach((el) => { el.textContent = t(el.dataset.i18n); });
  document.querySelectorAll("[data-i18n-title]").forEach((el) => { el.title = t(el.dataset.i18nTitle); });
  renderFiles(); renderExamples(); renderProblems();
  if (els["panel-output"].dataset.empty) renderOutputEmpty();
  setWasmState(wasmState);
  setSavedLabel(t("saved") + " ✓");
}
function applySettings() {
  document.body.dataset.theme = settings.theme;
  document.querySelector('meta[name="theme-color"]').content =
    settings.theme === "light" ? "#e8eefc" : "#0b1020";
  els["set-theme"].value = settings.theme;
  els["set-font"].value = settings.fontSize;
  els["set-font-val"].textContent = settings.fontSize;
  els["set-lang"].value = lang;
  els["set-wrap"].checked = settings.wordWrap;
  els["set-minimap"].checked = settings.minimap;
  editorApi && editorApi.applySettings();
  persistSettings();
}

/* ---------------------------------------------------------------- events */
function bindEvents() {
  els["btn-run"].addEventListener("click", runProgram);
  els["btn-wasm-retry"].addEventListener("click", loadCompiler);
  els["btn-sidebar"].addEventListener("click", () => setSidebar(!sidebarOpen()));
  els["sidebar-scrim"].addEventListener("click", () => setSidebar(false));
  document.querySelectorAll(".activity-btn[data-view]").forEach((b) =>
    b.addEventListener("click", () => {
      if (b.classList.contains("active") && sidebarOpen() && window.innerWidth > 760) setSidebar(false);
      else { switchSideView(b.dataset.view); setSidebar(true); }
    }));
  els["btn-new-file"].addEventListener("click", () => createFile(uniqueName("untitled.nx")));
  els["btn-import"].addEventListener("click", importFromDesktop);
  els["file-input"].addEventListener("change", (e) => {
    importFiles(e.target.files);
    e.target.value = "";
  });
  els["btn-export"].addEventListener("click", exportActive);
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
  });
  els["btn-examples"].addEventListener("click", () => els["examples-modal"].classList.remove("hidden"));
  els["btn-settings"].addEventListener("click", () => els["settings-modal"].classList.remove("hidden"));
  document.querySelectorAll("[data-close-modal]").forEach((b) =>
    b.addEventListener("click", () => b.closest(".modal").classList.add("hidden")));
  document.querySelectorAll(".modal").forEach((m) =>
    m.addEventListener("click", (e) => { if (e.target === m && m.id !== "prompt-modal") m.classList.add("hidden"); }));
  document.querySelectorAll(".panel-tab").forEach((b) =>
    b.addEventListener("click", () => switchPanel(b.dataset.panel)));
  els["btn-toggle-panel"].addEventListener("click", () => {
    els.panel.classList.toggle("collapsed");
    setTimeout(() => editorApi && editorApi.layout(), 240);
  });
  els["btn-clear-panel"].addEventListener("click", () => {
    if (activePanel === "output") renderOutputEmpty();
    else if (activePanel === "terminal") { els["panel-terminal"].innerHTML = ""; els["panel-terminal"].dataset.empty = "1"; }
    else { diagnostics = []; renderProblems(); editorApi && editorApi.setMarkers(); }
  });
  els["set-theme"].addEventListener("change", (e) => { settings.theme = e.target.value; applySettings(); });
  els["set-font"].addEventListener("input", (e) => { settings.fontSize = Number(e.target.value); applySettings(); });
  els["set-lang"].addEventListener("change", (e) => {
    lang = e.target.value; settings.lang = lang; applySettings(); applyI18n();
  });
  els["set-wrap"].addEventListener("change", (e) => { settings.wordWrap = e.target.checked; applySettings(); });
  els["set-minimap"].addEventListener("change", (e) => { settings.minimap = e.target.checked; applySettings(); });

  document.addEventListener("keydown", (e) => {
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key === "Enter") { e.preventDefault(); runProgram(); }
    else if (mod && (e.key === "s" || e.key === "S")) {
      e.preventDefault(); persistProject(); toast(t("saved") + " ✓");
    }
    else if (mod && (e.key === "b" || e.key === "B")) { e.preventDefault(); setSidebar(!sidebarOpen()); }
    else if (mod && e.key === "`") {
      e.preventDefault(); els.panel.classList.toggle("collapsed");
      setTimeout(() => editorApi && editorApi.layout(), 240);
    }
    else if (e.key === "Escape") {
      document.querySelectorAll(".modal:not(.hidden)").forEach((m) => {
        if (m.id === "prompt-modal" && promptResolve) promptResolve(null);
        else m.classList.add("hidden");
      });
    }
  });
  window.addEventListener("beforeunload", () => { syncActiveContent(); localStorage.setItem(LS_PROJECT, JSON.stringify(project)); });
  window.addEventListener("resize", () => {
    if (window.innerWidth > 760) els["sidebar-scrim"].classList.add("hidden");
    else if (sidebarOpen()) els["sidebar-scrim"].classList.remove("hidden");
  });
}

/* ------------------------------------------------------------------ init */
async function init() {
  // Sanitize restored project.
  if (!project.files.length) project.files = [{ name: "main.nx", content: DEFAULT_CODE }];
  project.openTabs = (project.openTabs || []).filter((n) => fileByName(n));
  if (!fileByName(project.active)) project.active = project.files[0].name;
  if (!project.openTabs.includes(project.active)) project.openTabs.push(project.active);

  bindEvents();
  renderFiles(); renderTabs(); renderExamples(); renderStatusFile();
  renderOutputEmpty(); renderProblems();
  els["panel-terminal"].dataset.empty = "1";
  applySettings();
  applyI18n();
  if (window.innerWidth <= 760) setSidebar(false);
  logLine(esc(t("terminalReady")));

  const splashStarted = Date.now();
  try {
    const monaco = await loadMonaco();
    editorApi = createMonacoEditor(monaco);
  } catch (err) {
    editorApi = createFallbackEditor();
    els["wasm-banner-text"].textContent = t("monacoBanner");
    els["wasm-banner"].classList.remove("hidden");
    logLine(`Monaco failed to load (${esc(err && err.message || String(err))}); plain editor fallback active.`);
  }
  editorApi.applySettings();
  const wait = Math.max(0, 650 - (Date.now() - splashStarted));
  setTimeout(() => els.splash.classList.add("done"), wait);
  loadCompiler();
}
init();
