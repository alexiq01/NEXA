// NEXA Studio — web IDE for the NEXA programming language.
// Desktop bundle (fully offline): Monaco is bundled under ./monaco; the compiler runs in
// WebAssembly via ./wasm/nexa.js (contract: loadNexa(wasmUrl) ->
// { run, check, runProject, checkProject }, each returning
// { stdout, stderr, diagnostics: [{code, message, file, line,
// column, severity}], exitCode }).
// Projects live in localStorage; nothing leaves the browser. Run
// sends the whole project to the engine, so sibling-module imports
// (`use helper;`) resolve in the browser and diagnostics are
// attributed to the file they came from.
import { EXAMPLES } from "./examples.js";
import { TEMPLATES } from "./templates.js";

const STUDIO_VERSION = "1.0.0";
const MONACO_VERSION = "0.52.2"; // bundled locally, see scripts/sync-studio.mjs
const MONACO_ROOT = new URL("monaco/", document.baseURI).href;
const MONACO_BASE = MONACO_ROOT + "vs";
const LS_PROJECT = "nexa-studio:project:v1";
const LS_SETTINGS = "nexa-studio:settings:v1";
const LS_BREAKPOINTS = "nexa-studio:breakpoints:v1";

/* ------------------------------------------------------------------ i18n */
const I18N = {
  en: {
    run: "Run", examples: "Examples", settings: "Settings", explorer: "Explorer",
    output: "Output", problems: "Problems", terminal: "Terminal", debug: "Debug", clear: "Clear",
    toggleSidebar: "Toggle sidebar (Ctrl+B)", togglePanel: "Toggle panel (Ctrl+`)",
    newFile: "New file", importFile: "Import .nx file", exportFile: "Download active file",
    project: "PROJECT", autosaveNote: "Files autosave inside this app. Run sends the whole project to the engine — sibling imports (use helper;) resolve here. Entry is the active file, or main.nx if it has no fn main.",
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
    noProblems: "No problems. Press Run to compile the project.",
    outputEmpty: "Press Run (Ctrl+Enter) and the program output will appear here.",
    terminalReady: "NEXA Studio ready.",
    running: "Running", exitCode: "exit code", inMs: "in",
    redirectedRun: "has no fn main, running main.nx instead",
    diagnostics: "diagnostic(s)",
    find: "Find (Ctrl+F) — Shift+click for replace (Ctrl+H)",
    findPrompt: "Find text", replacePrompt: "Replace with (all occurrences)",
    notFound: "Not found:", replacedCount: "occurrence(s) replaced",
    langNote: "You can change this anytime from the top bar or Settings. The code editor always stays left-to-right.",
    previewBadge: "v0.4 preview — needs the updated engine",
    codeOnlyBadge: "code only — run locally with nexac",
    templatesNote: "Templates above insert the template's NEXA core (main.nx). The full project — manifest and platform shell (Android/Electron/Apple) — is scaffolded locally with nexac new myapp --template <kind>. Server templates/examples are code-only here because a browser page cannot listen on a socket.",
    templates: "Project templates",
    dbgStart: "Start", dbgContinue: "Continue", dbgStep: "Step into", dbgNext: "Step over",
    dbgStop: "Stop", dbgToggleBp: "Toggle breakpoint",
    dbgStack: "Call stack", dbgLocals: "Locals", dbgBreakpoints: "Breakpoints",
    dbgNote: "Real stepping via deterministic replay: each advance re-runs the program from the start and stops at the target line, so locals and output are genuine — cost grows the further execution has progressed. Click the editor gutter (or Toggle breakpoint) to set breakpoints. For a local session use nexac debug.",
    dbgIdle: "Press Start to pause at the first line, or set breakpoints and Continue.",
    dbgPaused: "Paused", dbgReasonEntry: "at entry", dbgReasonBreakpoint: "breakpoint hit",
    dbgReasonStep: "step", dbgReasonNext: "step over",
    dbgExited: "Program exited", dbgError: "Program failed", dbgStopped: "Debugger stopped.",
    dbgChanged: "Code changed since the session started — press Start to debug the new code.",
    dbgNoLocals: "(no locals in scope)", dbgNoStack: "(not paused)",
    dbgNoBreakpoints: "(none — click the editor gutter)",
    dbgParam: "param", dbgUnavailable: "Debugger unavailable: this engine build has no debugProject (rebuild with studio/build-wasm.sh).",
    terminalPlaceholder: "type a command — try: help",
    termUnknown: "unknown command — type `help`",
    termNoFile: "no such file:",
    termCatUsage: "usage: cat <file>",
    checkOk: "check OK — no diagnostics",
    checkFailed: "check found",
    fmtDone: "formatted",
    wrapOn: "Word wrap on", wrapOff: "Word wrap off",
    lnCol: (l, c) => `Ln ${l}, Col ${c}`,
  },
  ar: {
    run: "شغّل", examples: "أمثلة", settings: "الإعدادات", explorer: "الملفات",
    output: "الناتج", problems: "المشاكل", terminal: "الطرفية", debug: "التصحيح", clear: "مسح",
    toggleSidebar: "إظهار/إخفاء القائمة (Ctrl+B)", togglePanel: "إظهار/إخفاء اللوحة (Ctrl+`)",
    newFile: "ملف جديد", importFile: "استيراد ملف .nx", exportFile: "تنزيل الملف الحالي",
    project: "المشروع", autosaveNote: "الملفات تنحفظ تلقائياً داخل التطبيق. التشغيل يدز المشروع كله للمحرك — استيراد ملفات المشروع (use helper;) يشتغل هنا. نقطة البداية الملف الحالي، أو main.nx إذا ما بيه fn main.",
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
    noProblems: "ماكو مشاكل. اضغط تشغيل حتى تترجم المشروع.",
    outputEmpty: "اضغط تشغيل (Ctrl+Enter) وناتج البرنامج يطلع هنا.",
    terminalReady: "NEXA Studio جاهز.",
    running: "دا يشتغل", exitCode: "رمز الخروج", inMs: "خلال",
    redirectedRun: "ما بيه fn main، دا نشغّل main.nx بداله",
    diagnostics: "تشخيص",
    find: "بحث (Ctrl+F) — Shift+نقرة للاستبدال (Ctrl+H)",
    findPrompt: "النص المطلوب", replacePrompt: "الاستبدال بـ (كل المواضع)",
    notFound: "ما لكيناه:", replacedCount: "موضع تم استبداله",
    langNote: "تكدر تغيّرها بأي وقت من الشريط الفوك أو الإعدادات. محرر الكود يبقى دائماً من اليسار لليمين.",
    previewBadge: "معاينة v0.4 — يحتاج المحرك المحدّث",
    codeOnlyBadge: "كود فقط — شغّله محلياً بـ nexac",
    templatesNote: "القوالب فوك تدخّل نواة NEXA مال القالب (main.nx). المشروع الكامل — المانيفست وهيكل المنصة (أندرويد/Electron/آبل) — ينبني محلياً بـ nexac new myapp --template <kind>. قوالب وأمثلة الخوادم كود فقط هنا لأن صفحة المتصفح ما تكدر تستمع على socket.",
    templates: "قوالب المشاريع",
    dbgStart: "ابدأ", dbgContinue: "كمّل", dbgStep: "ادخل خطوة", dbgNext: "تخطّى خطوة",
    dbgStop: "وكّف", dbgToggleBp: "نقطة توقف",
    dbgStack: "مكدّس الاستدعاءات", dbgLocals: "المتغيرات المحلية", dbgBreakpoints: "نقاط التوقف",
    dbgNote: "تنقّل حقيقي بإعادة تشغيل حتمية: كل تقدّم يعيد تشغيل البرنامج من البداية ويوكف عند السطر المطلوب، فالمتغيرات والناتج حقيقية — والكلفة تزيد كل ما تقدّم التنفيذ. انقر هامش المحرر (أو زر نقطة توقف) حتى تخلي نقاط توقف. لجلسة محلية استعمل nexac debug.",
    dbgIdle: "اضغط ابدأ حتى توكف عند أول سطر، أو خلّي نقاط توقف واضغط كمّل.",
    dbgPaused: "واكف", dbgReasonEntry: "عند البداية", dbgReasonBreakpoint: "نقطة توقف",
    dbgReasonStep: "خطوة", dbgReasonNext: "تخطّي",
    dbgExited: "البرنامج خلّص", dbgError: "البرنامج فشل", dbgStopped: "وكّفنا المصحّح.",
    dbgChanged: "الكود تغيّر من بدت الجلسة — اضغط ابدأ حتى تصحّح الكود الجديد.",
    dbgNoLocals: "(ماكو متغيرات بالنطاق)", dbgNoStack: "(مو واكف)",
    dbgNoBreakpoints: "(ماكو — انقر هامش المحرر)",
    dbgParam: "معامل", dbgUnavailable: "المصحّح مو متاح: نسخة المحرك هاي ما بيها debugProject (أعد البناء بـ studio/build-wasm.sh).",
    terminalPlaceholder: "اكتب أمر — جرّب: help",
    termUnknown: "أمر غير معروف — اكتب `help`",
    termNoFile: "ماكو هيج ملف:",
    termCatUsage: "الاستعمال: cat <file>",
    checkOk: "الفحص تمام — ماكو تشخيصات",
    checkFailed: "الفحص لكى",
    fmtDone: "تم التنسيق",
    wrapOn: "التفاف الأسطر مشتغل", wrapOff: "التفاف الأسطر مطفي",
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
const savedSettings = loadJSON(LS_SETTINGS);
const isFirstVisit = !savedSettings; // no stored settings yet -> language chooser
let settings = Object.assign(
  { theme: "dark", fontSize: 14, lang: "en", wordWrap: false, minimap: false },
  savedSettings || {}
);
lang = settings.lang === "ar" ? "ar" : "en";

let nexa = null;            // WASM compiler handle
let wasmState = "loading";  // loading | ready | error
let running = false;
let diagnostics = [];       // last run diagnostics
let diagFile = null;        // entry file of the last run (diagnostics carry their own `file`)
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
let languageChosen = !isFirstVisit;
function persistSettings() {
  // On first visit, wait for the language choice before writing
  // settings, so reloading the chooser shows it again.
  if (!languageChosen) return;
  localStorage.setItem(LS_SETTINGS, JSON.stringify(settings));
}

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
 "panel-debug","debug-status","debug-stack","debug-locals","debug-breakpoints","debug-output",
 "btn-debug-start","btn-debug-continue","btn-debug-step","btn-debug-next","btn-debug-stop","btn-debug-bp",
 "btn-find","btn-lang","lang-modal","terminal-log","terminal-input",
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
  refreshDebugDecorations();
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
  for (const d of diagnostics) if (d.file === oldName) d.file = name;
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
  if (diagnostics.some((d) => d.file === name)) {
    diagnostics = diagnostics.filter((d) => d.file !== name);
    renderProblems();
  }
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
  if (Array.isArray(example.files) && example.files.length) {
    // Multi-file project example: add every file (reusing identical
    // ones already in the project), then open the entry file.
    let entryName = null;
    for (const file of example.files) {
      const existing = fileByName(file.name);
      if (existing && existing.content === file.content) {
        if (file.name === example.file) entryName = file.name;
        continue;
      }
      const name = uniqueName(file.name);
      project.files.push({ name, content: file.content });
      if (file.name === example.file) entryName = name;
    }
    openFile(entryName || example.file);
    toast(`${t("exampleOpened")} ${entryName || example.file} (+${example.files.length - 1})`);
  } else {
    const existing = fileByName(example.file);
    if (existing && existing.content === example.code) {
      openFile(example.file);
    } else {
      const name = uniqueName(example.file);
      project.files.push({ name, content: example.code });
      openFile(name);
      toast(`${t("exampleOpened")} ${name}`);
    }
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
function exampleCardHTML(ex, attr = "data-example") {
  return `
    <button class="example-card" ${attr}="${ex.id}">
      <span class="ex-ico">nx</span>
      <h3>${esc(ex.title[lang] || ex.title.en)}</h3>
      <p>${esc(ex.desc[lang] || ex.desc.en)}</p>
      ${ex.codeOnly ? `<span class="ex-badge">${esc(t("codeOnlyBadge"))}</span>` : ex.preview ? `<span class="ex-badge">${esc(t("previewBadge"))}</span>` : ""}
      <span class="ex-file">${esc(ex.file)}${Array.isArray(ex.files) && ex.files.length > 1 ? ` +${ex.files.length - 1}` : ""}</span>
    </button>`;
}
function renderExamples() {
  const html = EXAMPLES.map((ex) => exampleCardHTML(ex)).join("") +
    `<div class="side-subhead">${esc(t("templates"))}</div>` +
    TEMPLATES.map((tpl) => exampleCardHTML(tpl, "data-template")).join("");
  els["example-list"].innerHTML = html;
  els["example-grid"].innerHTML = html;
  document.querySelectorAll("[data-example]").forEach((card) => {
    card.addEventListener("click", () => {
      const ex = EXAMPLES.find((e) => e.id === card.dataset.example);
      if (ex) openExample(ex);
    });
  });
  document.querySelectorAll("[data-template]").forEach((card) => {
    card.addEventListener("click", () => {
      const tpl = TEMPLATES.find((e) => e.id === card.dataset.template);
      if (tpl) openExample(tpl);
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
  ["output", "problems", "terminal", "debug"].forEach((p) =>
    $(`panel-${p}`).classList.toggle("hidden", p !== name));
  els.panel.classList.remove("collapsed");
  if (name === "terminal") setTimeout(() => els["terminal-input"].focus(), 0);
}
function panelScrollBottom() {
  const body = $("panel-body");
  body.scrollTop = body.scrollHeight;
}
function logLine(html) {
  const time = new Date().toLocaleTimeString([], { hour12: false });
  els["terminal-log"].innerHTML += `<div class="log-line">[${time}] ${html}</div>`;
  if (activePanel === "terminal") panelScrollBottom();
}
// Raw terminal output (command echo/results), no timestamp. Caller
// passes already-escaped HTML.
function termPrint(html, cls = "") {
  els["terminal-log"].innerHTML += `<div class="term-line ${cls}">${html}</div>`;
  panelScrollBottom();
}
function clearTerminal() {
  els["terminal-log"].innerHTML = "";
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
      <span class="p-loc">${esc(d.file || diagFile || "")}:${d.line || 1}:${d.column || 1}</span>
    </button>`).join("");
  els["panel-problems"].querySelectorAll("[data-diag]").forEach((row) => {
    row.addEventListener("click", () => {
      const d = diagnostics[Number(row.dataset.diag)];
      const file = d.file || diagFile;
      if (file && fileByName(file) && file !== project.active) openFile(file, false);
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
  "resource","extern","unsafe","pub","use","as","mut","true","false","async","dyn"];
const TYPES = ["i8","i16","i32","i64","i128","u8","u16","u32","u64","u128","f32","f64",
  "bool","char","String","Vector","Array","Option","Result","Channel","Self"];
const BUILTINS = ["print","channel","Some","None","Ok","Err","sleep_ms"];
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
  async: "`async fn work() -> i64 { ... }` — calling it spawns the task and returns a handle; collect with `await`.",
  dyn: "`&dyn Shape` — borrowed trait object (fat pointer); method calls dispatch at runtime.",
  sleep_ms: "`sleep_ms(1);` — sleeps the current task (virtual clock in the browser).",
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
    ["async", "Async function + await", "async fn ${1:work}(${2:x}: i64) -> i64 {\n\t$0\n}\n\n// print(await ${1:work}(21));"],
    ["dyn", "Trait object (&dyn)", "fn ${1:describe}(shape: &dyn ${2:Shape}) {\n\tprint(shape.${3:area}());\n}"],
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
    glyphMargin: true,
    quickSuggestions: { other: true, comments: false, strings: false },
  });
  const debugDecorations = editor.createDecorationsCollection([]);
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
    setValue(text) {
      const model = editor.getModel();
      if (!model || model.getValue() === text) return;
      // Full-range edit keeps the undo stack (unlike model.setValue).
      editor.executeEdits("nexa-studio", [{
        range: model.getFullModelRange(), text, forceMoveMarkers: true,
      }]);
    },
    find(replace) {
      editor.focus();
      const action = editor.getAction(
        replace ? "editor.action.startFindReplaceAction" : "actions.find");
      if (action) action.run();
    },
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
    getCursorLine: () => editor.getPosition()?.lineNumber || 1,
    // Breakpoint dots in the glyph margin + paused-line highlight
    // for the active file (debugger panel owns the state).
    setDebugDecorations(breakpointLines, pausedLine) {
      const decorations = breakpointLines.map((line) => ({
        range: new monaco.Range(line, 1, line, 1),
        options: { glyphMarginClassName: "bp-glyph", glyphMarginHoverMessage: { value: "breakpoint" } },
      }));
      if (pausedLine) {
        decorations.push({
          range: new monaco.Range(pausedLine, 1, pausedLine, 1),
          options: { isWholeLine: true, className: "debug-current-line" },
        });
      }
      debugDecorations.set(decorations);
    },
    onGutterClick(handler) {
      editor.onMouseDown((e) => {
        if (e.target.type === monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN &&
            e.target.position) {
          handler(e.target.position.lineNumber);
        }
      });
    },
  };
}
function applyMarkers(monaco, models) {
  for (const [name, model] of models) {
    const own = diagnostics.filter((d) => (d.file || diagFile) === name);
    if (!own.length) {
      monaco.editor.setModelMarkers(model, "nexa", []);
      continue;
    }
    monaco.editor.setModelMarkers(model, "nexa", own.map((d) => ({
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
    setValue(text) {
      if (ta.value === text) return;
      ta.value = text;
      scheduleSave();
    },
    // Plain-editor find/replace: prompt-driven, searches from the
    // cursor and wraps; replace replaces every occurrence.
    async find(replace) {
      const needle = await showPrompt(t("findPrompt"), "", null);
      if (!needle) { ta.focus(); return; }
      if (replace) {
        const replacement = await showPrompt(t("replacePrompt"), "", null);
        if (replacement === null) { ta.focus(); return; }
        const count = ta.value.split(needle).length - 1;
        if (!count) { toast(`${t("notFound")} ${needle}`); ta.focus(); return; }
        ta.value = ta.value.split(needle).join(replacement);
        scheduleSave();
        toast(`${count} ${t("replacedCount")}`);
        ta.focus();
        return;
      }
      let idx = ta.value.indexOf(needle, ta.selectionEnd);
      if (idx === -1) idx = ta.value.indexOf(needle);
      if (idx === -1) { toast(`${t("notFound")} ${needle}`); ta.focus(); return; }
      ta.focus();
      ta.setSelectionRange(idx, idx + needle.length);
      updatePos();
    },
    applySettings() {
      ta.style.fontSize = settings.fontSize + "px";
      ta.style.whiteSpace = settings.wordWrap ? "pre-wrap" : "pre";
      ta.style.overflowX = settings.wordWrap ? "hidden" : "auto";
    },
    focus: () => ta.focus(),
    layout() {},
    getCursorLine() {
      return ta.value.slice(0, ta.selectionStart).split("\n").length;
    },
    // No gutter in the plain editor: breakpoints are managed from
    // the Debug panel list / Toggle breakpoint button instead.
    setDebugDecorations() {},
    onGutterClick() {},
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
    logLine(`compiler loaded: <b>wasm/nexa.wasm</b>${typeof nexa.runProject === "function" ? " (multi-file projects)" : " (single-file)"}`);
  } catch (err) {
    nexa = null;
    setWasmState("error", err && err.message ? err.message : String(err));
    logLine(`compiler load failed: ${esc(err && err.message ? err.message : String(err))}`);
  }
}

/* ------------------------------------------------------------------- run */
// Run/check send the WHOLE project to the engine
// (runProject(files, entryName) / checkProject), so sibling-module
// imports resolve in the browser and diagnostics come back
// attributed to their file. If an older engine glue without
// runProject is loaded, we fall back to single-source run(source)
// and say so plainly (Arabic + English) when the entry imports
// sibling files, instead of letting a bare NX0801 be the only
// explanation. There is still no formatter in the WASM ABI, so fmt
// points at the nexac CLI honestly. The debugger panel below uses
// the engine's replay-based debugProject (see wasm/nexa.js).
function detectProjectImports(content) {
  // Strip comments and string literals so mentions inside them do
  // not count as imports.
  const code = String(content)
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/[^\n]*/g, " ")
    .replace(/"(?:\\.|[^"\\])*"/g, '""');
  const found = new Map(); // module -> { module, file, exists }
  const add = (mod) => {
    if (!mod || mod === "std" || found.has(mod)) return;
    const file = `${mod}.nx`;
    found.set(mod, { module: mod, file, exists: !!fileByName(file) });
  };
  for (const m of code.matchAll(/^\s*(?:pub\s+)?use\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:::|;)/gm)) add(m[1]);
  // Qualified use of a sibling module without a `use` line, e.g.
  // helper::add(...) where helper.nx is in the project.
  for (const f of project.files) {
    const stem = f.name.replace(/\.nx$/, "");
    if (/^[a-z_][A-Za-z0-9_]*$/.test(stem) &&
        new RegExp(`(?<![A-Za-z0-9_])${stem}\\s*::`).test(code)) add(stem);
  }
  return [...found.values()];
}
function multiFileNoticeHTML(imports, targetName) {
  const list = imports.map((i) =>
    i.exists ? `${i.file} (in project / موجود بالمشروع)` : `${i.file} (not in project / مو موجود بالمشروع)`
  ).join(", ");
  return `<div class="warn-line">⚠ Multi-file run is not available in the browser yet: ` +
    `${esc(targetName)} imports ${esc(list)}, but the WASM engine compiles one file at a time ` +
    `(only embedded std:: modules resolve), so sibling-file imports will fail below. ` +
    `Workaround: put the code in a single file here, or run the project with the nexac CLI locally.</div>` +
    `<div class="warn-line" dir="rtl">⚠ تشغيل المشاريع متعددة الملفات ما متوفر بالمتصفح هسه: ` +
    `الملف ${esc(targetName)} يستورد ${esc(list)}، بس محرك WASM يترجم ملف واحد كل مرة ` +
    `(بس وحدات std:: المدمجة تشتغل)، فاستيراد ملفات المشروع راح يفشل جوّه. ` +
    `الحل المؤقت: خلّي الكود بملف واحد هنا، أو شغّل المشروع بأداة nexac على جهازك.</div>`;
}
function resolveTarget(requestedName) {
  syncActiveContent();
  if (requestedName) {
    const wanted = normalizeName(requestedName);
    const file = fileByName(wanted) || fileByName(requestedName);
    if (!file) { toast(`${t("termNoFile")} ${requestedName}`); return null; }
    return file;
  }
  let target = activeFile();
  if (!/\bfn\s+main\s*\(/.test(target.content)) {
    const main = fileByName("main.nx");
    if (main && main !== target) {
      logLine(`<b>${esc(target.name)}</b> ${esc(t("redirectedRun"))}`);
      target = main;
    }
  }
  return target;
}
async function runProgram(requestedName) {
  if (running) return;
  if (wasmState !== "ready" || !nexa) { setWasmState(wasmState); switchPanel("terminal"); return; }
  const target = resolveTarget(requestedName);
  if (!target) return;
  persistProject();
  running = true;
  els["btn-run"].disabled = true;
  els["btn-run"].classList.add("running");
  switchPanel("output");
  const out = els["panel-output"];
  if (out.dataset.empty) { out.innerHTML = ""; delete out.dataset.empty; }
  const stamp = new Date().toLocaleTimeString([], { hour12: false });
  out.innerHTML += `<div class="run-head">$ nexac run ${esc(target.name)} <span class="run-meta">· ${stamp}</span></div>`;
  const imports = detectProjectImports(target.content);
  const canRunProject = typeof nexa.runProject === "function";
  if (imports.length && !canRunProject) out.innerHTML += multiFileNoticeHTML(imports, target.name);
  panelScrollBottom();
  const started = performance.now();
  let result;
  try {
    result = canRunProject
      ? await nexa.runProject(project.files.map((f) => ({ name: f.name, content: f.content })), target.name)
      : await nexa.run(target.content);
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
    out.innerHTML += `<div class="diag-line">${esc(d.file || target.name)}:${d.line || 1}:${d.column || 1} ${esc(d.code || "error")}: ${esc(d.message || "")}</div>`;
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

// Compile-only check (nexa.check): diagnostics go to the Problems
// panel + editor markers, summary to the terminal. No execution.
async function checkProgram(requestedName) {
  if (wasmState !== "ready" || !nexa) {
    termPrint(esc(t("wasmError")) + " — " + esc(t("wasmLoading")), "term-err");
    return;
  }
  const target = resolveTarget(requestedName);
  if (!target) { termPrint(`${esc(t("termNoFile"))} ${esc(requestedName || "")}`, "term-err"); return; }
  persistProject();
  const imports = detectProjectImports(target.content);
  if (imports.length && typeof nexa.checkProject !== "function") {
    termPrint(multiFileNoticeHTML(imports, target.name));
  }
  let result;
  try {
    result = typeof nexa.checkProject === "function"
      ? await nexa.checkProject(project.files.map((f) => ({ name: f.name, content: f.content })), target.name)
      : typeof nexa.check === "function"
        ? await nexa.check(target.content)
        : await nexa.run(target.content);
  } catch (err) {
    termPrint(esc(String(err && err.message || err)), "term-err");
    return;
  }
  diagnostics = Array.isArray(result.diagnostics) ? result.diagnostics : [];
  diagFile = target.name;
  renderProblems();
  editorApi && editorApi.setMarkers();
  if (!diagnostics.length) {
    termPrint(`✓ ${esc(target.name)}: ${esc(t("checkOk"))}`, "term-ok");
  } else {
    termPrint(`${esc(target.name)}: ${esc(t("checkFailed"))} ${diagnostics.length} ${esc(t("diagnostics"))}`, "term-err");
    for (const d of diagnostics) {
      termPrint(`${esc(d.file || target.name)}:${d.line || 1}:${d.column || 1} ${esc(d.code || "error")}: ${esc(d.message || "")}`, "term-err");
    }
  }
  logLine(`checked <b>${esc(target.name)}</b> → ${diagnostics.length} diagnostic(s)`);
}
// Format: the current WASM ABI has no formatter export, so say so
// honestly (Arabic + English) and point at `nexac fmt`. If a future
// glue exposes format(source) -> string | {stdout|formatted|code},
// apply its result to the file/editor.
async function fmtProgram(requestedName) {
  const target = resolveTarget(requestedName);
  if (!target) { termPrint(`${esc(t("termNoFile"))} ${esc(requestedName || "")}`, "term-err"); return; }
  if (!nexa || typeof nexa.format !== "function") {
    termPrint(`⚠ Formatting is not available in the browser engine yet (no formatter in the WASM ABI). ` +
      `Use the CLI instead: <b>nexac fmt ${esc(target.name)}</b> — your code was not changed.`, "term-warn");
    termPrint(`⚠ التنسيق ما متوفر بمحرك المتصفح هسه (ماكو منسّق بواجهة WASM). ` +
      `استعمل أداة سطر الأوامر: <b>nexac fmt ${esc(target.name)}</b> — كودك ما تغيّر.`, "term-warn");
    return;
  }
  try {
    const result = await nexa.format(target.content);
    const formatted = typeof result === "string" ? result
      : result && (result.formatted || result.stdout || result.code);
    if (typeof formatted !== "string") throw new Error("format() returned no source");
    target.content = formatted;
    if (target.name === project.active && editorApi) editorApi.setValue(formatted);
    persistProject();
    termPrint(`✓ ${esc(t("fmtDone"))} ${esc(target.name)}`, "term-ok");
  } catch (err) {
    termPrint(esc(String(err && err.message || err)), "term-err");
  }
}

/* -------------------------------------------------------------- terminal */
const termHistory = [];
let termHistoryIdx = -1;
function termHelp() {
  const rows = lang === "ar" ? [
    ["help", "عرض هاي القائمة"],
    ["run [file]", "تشغيل المشروع كله (نقطة البداية: الملف الحالي أو محدد)"],
    ["check [file]", "فحص ترجمة المشروع بدون تشغيل"],
    ["fmt [file]", "تنسيق الكود (إذا المحرك يدعمه)"],
    ["ls", "قائمة ملفات المشروع"],
    ["cat <file>", "عرض محتوى ملف"],
    ["open <file>", "فتح ملف بالمحرر"],
    ["examples", "قائمة الأمثلة"],
    ["debug", "فتح لوحة التصحيح (نقاط توقف وخطوات)"],
    ["history", "أوامر الطرفية السابقة"],
    ["version", "إصدار NEXA Studio والمحرك"],
    ["clear", "مسح الطرفية"],
    ["Tab", "إكمال الأمر أو اسم الملف"],
  ] : [
    ["help", "show this list"],
    ["run [file]", "run the whole project (entry: active or named file)"],
    ["check [file]", "compile-check the project without running"],
    ["fmt [file]", "format code (if the engine supports it)"],
    ["ls", "list project files"],
    ["cat <file>", "print a file's content"],
    ["open <file>", "open a file in the editor"],
    ["examples", "list the example gallery"],
    ["debug", "open the Debug panel (breakpoints + stepping)"],
    ["history", "previous terminal commands"],
    ["version", "NEXA Studio + engine version"],
    ["clear", "clear the terminal"],
    ["Tab", "complete a command or file name"],
  ];
  for (const [cmd, desc] of rows) {
    termPrint(`  <b>${esc(cmd.padEnd(14))}</b>${esc(desc)}`);
  }
}
async function execTerminal(raw) {
  const line = String(raw || "").trim();
  termPrint(`<span class="term-prompt">$</span> ${esc(line)}`, "term-cmd");
  if (!line) return;
  termHistory.push(line);
  termHistoryIdx = termHistory.length;
  const [cmdRaw, ...args] = line.split(/\s+/);
  const cmd = cmdRaw.toLowerCase();
  const arg = args[0];
  switch (cmd) {
    case "help":
      termHelp();
      break;
    case "clear":
      clearTerminal();
      break;
    case "version":
      termPrint(`NEXA Studio <b>${STUDIO_VERSION}</b>`);
      termPrint(`engine: ${wasmState === "ready" ? "nexac WASM ready (run/check" +
        (typeof nexa.format === "function" ? "/fmt" : "") +
        (typeof nexa.runProject === "function" ? ", multi-file" : ", single-file") +
        (typeof nexa.debugProject === "function" ? ", debugger" : "") + ")"
        : wasmState}`);
      break;
    case "ls": {
      syncActiveContent();
      for (const f of project.files) {
        const bytes = new Blob([f.content]).size;
        termPrint(`${f.name === project.active ? "*" : " "} <b>${esc(f.name)}</b>  <span class="term-dim">${bytes} B</span>`);
      }
      break;
    }
    case "cat": {
      if (!arg) { termPrint(esc(t("termCatUsage")), "term-err"); break; }
      syncActiveContent();
      const file = fileByName(normalizeName(arg)) || fileByName(arg);
      if (!file) { termPrint(`${esc(t("termNoFile"))} ${esc(arg)}`, "term-err"); break; }
      termPrint(esc(file.content.replace(/\n$/, "")), "term-cat");
      break;
    }
    case "open": {
      if (!arg) { termPrint(esc(t("termCatUsage").replace("cat", "open")), "term-err"); break; }
      const file = fileByName(normalizeName(arg)) || fileByName(arg);
      if (!file) { termPrint(`${esc(t("termNoFile"))} ${esc(arg)}`, "term-err"); break; }
      openFile(file.name);
      termPrint(`✓ ${esc(file.name)}`, "term-ok");
      break;
    }
    case "run":
      await runProgram(arg);
      break;
    case "check":
      await checkProgram(arg);
      break;
    case "fmt":
    case "format":
      await fmtProgram(arg);
      break;
    case "echo":
      termPrint(esc(args.join(" ")));
      break;
    case "history":
      termHistory.forEach((entry, index) => {
        termPrint(`  ${index + 1}  ${esc(entry)}`);
      });
      break;
    case "debug":
      switchPanel("debug");
      renderDebug();
      break;
    case "examples":
      for (const ex of EXAMPLES) {
        const files = Array.isArray(ex.files) && ex.files.length > 1
          ? ` (+${ex.files.length - 1} files)` : "";
        termPrint(`  <b>${esc(ex.id)}</b>  ${esc(ex.title[lang] || ex.title.en)} <span class="term-dim">${esc(ex.file)}${files}</span>`);
      }
      break;
    default:
      termPrint(`${esc(cmdRaw)}: ${esc(t("termUnknown"))}`, "term-err");
  }
}
const TERM_COMMANDS = ["help", "run", "check", "fmt", "format", "ls", "cat",
  "open", "echo", "examples", "debug", "history", "version", "clear"];
function completeTerminal(input) {
  const value = input.value;
  const parts = value.split(/\s+/);
  const word = parts[parts.length - 1] || "";
  const candidates = (parts.length <= 1
    ? TERM_COMMANDS
    : project.files.map((f) => f.name)
  ).filter((candidate) => candidate.startsWith(word));
  if (!candidates.length) return;
  let prefix = candidates[0];
  for (const candidate of candidates.slice(1)) {
    while (!candidate.startsWith(prefix)) prefix = prefix.slice(0, -1);
  }
  if (prefix.length > word.length) {
    parts[parts.length - 1] = prefix;
    input.value = parts.join(" ") + (candidates.length === 1 ? " " : "");
  } else if (candidates.length > 1) {
    termPrint(candidates.map((candidate) => esc(candidate)).join("  "), "term-dim");
  }
}
function bindTerminal() {
  const input = els["terminal-input"];
  input.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      e.preventDefault();
      completeTerminal(input);
    } else if (e.key === "Enter") {
      const value = input.value;
      input.value = "";
      execTerminal(value);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (termHistoryIdx > 0) input.value = termHistory[--termHistoryIdx] || "";
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (termHistoryIdx < termHistory.length) {
        termHistoryIdx += 1;
        input.value = termHistory[termHistoryIdx] || "";
      }
    }
  });
  // Clicking the terminal body focuses the input (unless selecting text).
  els["panel-terminal"].addEventListener("click", () => {
    if (!window.getSelection || !String(window.getSelection())) input.focus();
  });
}


/* -------------------------------------------------------------- debugger */
// Real breakpoints/stepping via the engine's replay-based
// debugProject: each advance re-executes the deterministic program
// from the start and aborts at the target pause event (see
// wasm/nexa.js). Nothing runs between advances, so Stop simply
// drops the session. Editing code invalidates the session (the
// replay would no longer match the pause point) and asks for Start.
let breakpoints = loadJSON(LS_BREAKPOINTS) || {}; // { file: [line, ...] }
let debugSession = null;   // { entry, hash, debug } while paused
let debugLast = null;      // last debugProject result, for display
let debugSelectedFrame = -1; // frames index (outermost first); -1 = top
let debugBusy = false;
let debugStatusOverride = null;

function breakpointList() {
  const list = [];
  for (const [file, lines] of Object.entries(breakpoints)) {
    for (const line of lines) list.push({ file, line });
  }
  return list.sort((a, b) => a.file.localeCompare(b.file) || a.line - b.line);
}
function toggleBreakpoint(file, line) {
  const lines = new Set(breakpoints[file] || []);
  if (lines.has(line)) lines.delete(line); else lines.add(line);
  if (lines.size) breakpoints[file] = [...lines].sort((a, b) => a - b);
  else delete breakpoints[file];
  localStorage.setItem(LS_BREAKPOINTS, JSON.stringify(breakpoints));
  refreshDebugDecorations();
  renderDebug();
}
function refreshDebugDecorations() {
  if (!editorApi || !editorApi.setDebugDecorations) return;
  const paused = debugSession && debugSession.debug.file === project.active
    ? debugSession.debug.line : null;
  editorApi.setDebugDecorations(breakpoints[project.active] || [], paused);
}
function projectHash(entry) {
  syncActiveContent();
  return entry + "\0" + project.files.map((f) => f.name + "\0" + f.content).join("\0");
}
async function debugAdvance(mode) {
  if (debugBusy) return;
  switchPanel("debug");
  if (wasmState !== "ready" || !nexa) { setWasmState(wasmState); return; }
  if (typeof nexa.debugProject !== "function") {
    debugStatusOverride = t("dbgUnavailable");
    renderDebug();
    return;
  }
  let entry, hash, from = null;
  if (mode === "entry") {
    const target = resolveTarget();
    if (!target) return;
    entry = target.name;
    hash = projectHash(entry);
    persistProject();
  } else {
    if (!debugSession) return;
    entry = debugSession.entry;
    hash = projectHash(entry);
    if (hash !== debugSession.hash) {
      debugSession = null;
      debugStatusOverride = t("dbgChanged");
      refreshDebugDecorations();
      renderDebug();
      return;
    }
    from = debugSession.debug;
  }
  debugBusy = true;
  debugStatusOverride = null;
  renderDebug();
  let result;
  try {
    result = await nexa.debugProject(
      project.files.map((f) => ({ name: f.name, content: f.content })),
      entry,
      { mode, from, breakpoints: breakpointList() });
  } catch (err) {
    result = { stdout: "", stderr: "", exitCode: 1,
      diagnostics: [{ code: "NX-STUDIO", message: String(err && err.message || err), file: entry, line: 1, column: 1 }],
      debug: { state: "error", reason: "error", file: entry, line: 1, frames: [] } };
  }
  debugBusy = false;
  debugLast = result;
  diagnostics = Array.isArray(result.diagnostics) ? result.diagnostics : [];
  diagFile = entry;
  renderProblems();
  editorApi && editorApi.setMarkers();
  const debug = result.debug || {};
  if (debug.state === "paused") {
    debugSession = { entry, hash, debug };
    debugSelectedFrame = -1;
    if (debug.file && fileByName(debug.file) && debug.file !== project.active) {
      openFile(debug.file, false);
    }
    refreshDebugDecorations();
    editorApi && editorApi.reveal(debug.line || 1, debug.column || 1);
  } else {
    debugSession = null;
    refreshDebugDecorations();
  }
  logLine(`debug ${mode} → ${esc(debug.state || "?")}` +
    (debug.state === "paused" ? ` ${esc(debug.file)}:${debug.line}` : ""));
  renderDebug();
}
function debugStop() {
  debugSession = null;
  debugStatusOverride = t("dbgStopped");
  refreshDebugDecorations();
  renderDebug();
}
function renderDebug() {
  const paused = !!debugSession;
  els["btn-debug-start"].disabled = debugBusy || wasmState !== "ready";
  els["btn-debug-continue"].disabled = debugBusy || !paused;
  els["btn-debug-step"].disabled = debugBusy || !paused;
  els["btn-debug-next"].disabled = debugBusy || !paused;
  els["btn-debug-stop"].disabled = debugBusy || !paused;
  const debug = (debugSession && debugSession.debug) ||
    (debugLast && debugLast.debug) || null;
  // Status line.
  let status = debugStatusOverride || "";
  if (!status && debugBusy) status = t("running") + "…";
  if (!status && debug && debug.state === "paused") {
    const reason = { entry: "dbgReasonEntry", breakpoint: "dbgReasonBreakpoint",
      step: "dbgReasonStep", next: "dbgReasonNext" }[debug.reason];
    status = `${t("dbgPaused")} (${reason ? t(reason) : debug.reason}) — ` +
      `<span class="loc">${esc(debug.function)} · ${esc(debug.file)}:${debug.line}</span>`;
  }
  if (!status && debug && debug.state === "exited") {
    status = `${t("dbgExited")} — ${t("exitCode")} ${debugLast.exitCode}`;
  }
  if (!status && debug && debug.state === "error") {
    const diag = (debugLast.diagnostics || [])[debugLast.diagnostics.length - 1];
    status = `${t("dbgError")}` + (diag
      ? ` — <span class="loc">${esc(diag.file || "")}:${diag.line || 1} ${esc(diag.code || "")}: ${esc(diag.message || "")}</span>`
      : "");
  }
  els["debug-status"].innerHTML = status || esc(t("dbgIdle"));
  // Call stack (top frame first) + locals of the selected frame.
  const frames = (debug && debug.frames) || [];
  if (!frames.length) {
    els["debug-stack"].innerHTML = `<div class="debug-empty">${esc(t("dbgNoStack"))}</div>`;
    els["debug-locals"].innerHTML = `<div class="debug-empty">${esc(t("dbgNoLocals"))}</div>`;
  } else {
    const selected = debugSelectedFrame >= 0 && debugSelectedFrame < frames.length
      ? debugSelectedFrame : frames.length - 1;
    els["debug-stack"].innerHTML = frames.map((frame, i) => `
      <button class="debug-row ${i === selected ? "active" : ""}" data-frame="${i}">
        <span>${esc(frame.function)}</span>
        <span class="d-loc">${esc(frame.file)}:${frame.line}</span>
      </button>`).reverse().join("");
    els["debug-stack"].querySelectorAll("[data-frame]").forEach((row) => {
      row.addEventListener("click", () => {
        debugSelectedFrame = Number(row.dataset.frame);
        const frame = frames[debugSelectedFrame];
        if (frame && fileByName(frame.file)) {
          if (frame.file !== project.active) openFile(frame.file, false);
          editorApi && editorApi.reveal(frame.line || 1, frame.column || 1);
        }
        renderDebug();
      });
    });
    const locals = frames[selected].locals || [];
    els["debug-locals"].innerHTML = locals.length
      ? locals.map((local) => `
        <div class="debug-row">
          <span>${esc(local.name)}${local.param ? ` <span class="d-param">(${esc(t("dbgParam"))})</span>` : ""}</span>
          <span class="d-val">= ${esc(local.value)}</span>
        </div>`).join("")
      : `<div class="debug-empty">${esc(t("dbgNoLocals"))}</div>`;
  }
  // Breakpoints list.
  const bps = breakpointList();
  els["debug-breakpoints"].innerHTML = bps.length
    ? bps.map((bp) => `
      <button class="debug-row" data-bp-file="${esc(bp.file)}" data-bp-line="${bp.line}">
        <span class="bp-dot">●</span><span>${esc(bp.file)}:${bp.line}</span>
        <span class="d-loc">✕</span>
      </button>`).join("")
    : `<div class="debug-empty">${esc(t("dbgNoBreakpoints"))}</div>`;
  els["debug-breakpoints"].querySelectorAll("[data-bp-file]").forEach((row) => {
    row.addEventListener("click", () =>
      toggleBreakpoint(row.dataset.bpFile, Number(row.dataset.bpLine)));
  });
  // Output so far (stdout, then stderr — the VM captures them
  // separately, so exact interleaving is not recoverable).
  const out = debugLast
    ? (debugLast.stdout || "") + (debugLast.stderr || "") : "";
  els["debug-output"].textContent = out.replace(/\n$/, "");
}
function bindDebug() {
  els["btn-debug-start"].addEventListener("click", () => debugAdvance("entry"));
  els["btn-debug-continue"].addEventListener("click", () => debugAdvance("continue"));
  els["btn-debug-step"].addEventListener("click", () => debugAdvance("step"));
  els["btn-debug-next"].addEventListener("click", () => debugAdvance("next"));
  els["btn-debug-stop"].addEventListener("click", debugStop);
  els["btn-debug-bp"].addEventListener("click", () => {
    const line = editorApi && editorApi.getCursorLine ? editorApi.getCursorLine() : 1;
    toggleBreakpoint(project.active, line);
  });
}

/* ------------------------------------------------------- settings / i18n */
function applyI18n() {
  document.documentElement.lang = lang;
  document.documentElement.dir = lang === "ar" ? "rtl" : "ltr";
  document.querySelectorAll("[data-i18n]").forEach((el) => { el.textContent = t(el.dataset.i18n); });
  document.querySelectorAll("[data-i18n-title]").forEach((el) => { el.title = t(el.dataset.i18nTitle); });
  document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => { el.placeholder = t(el.dataset.i18nPlaceholder); });
  document.querySelectorAll("[data-studio-version]").forEach((el) => { el.textContent = `v${STUDIO_VERSION}`; });
  els["btn-lang"].textContent = lang === "ar" ? "EN" : "العربية";
  renderFiles(); renderExamples(); renderProblems(); renderDebug();
  if (els["panel-output"].dataset.empty) renderOutputEmpty();
  setWasmState(wasmState);
  setSavedLabel(t("saved") + " ✓");
}
// Single entry point for language changes: settings select, top-bar
// toggle and the first-visit chooser all go through here. The editor
// itself always stays LTR (dir="ltr" on #editor / output / terminal).
function setLanguage(next) {
  languageChosen = true;
  lang = next === "ar" ? "ar" : "en";
  settings.lang = lang;
  applySettings();
  applyI18n();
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
  els["btn-find"].addEventListener("click", (e) => editorApi && editorApi.find(e.shiftKey));
  els["btn-lang"].addEventListener("click", () => setLanguage(lang === "ar" ? "en" : "ar"));
  document.querySelectorAll("[data-lang-choice]").forEach((b) =>
    b.addEventListener("click", () => {
      setLanguage(b.dataset.langChoice);
      els["lang-modal"].classList.add("hidden");
      editorApi && editorApi.focus();
    }));
  document.querySelectorAll("[data-close-modal]").forEach((b) =>
    b.addEventListener("click", () => b.closest(".modal").classList.add("hidden")));
  document.querySelectorAll(".modal").forEach((m) =>
    m.addEventListener("click", (e) => {
      // Prompt and first-visit language chooser need an explicit choice.
      if (e.target === m && m.id !== "prompt-modal" && m.id !== "lang-modal") m.classList.add("hidden");
    }));
  document.querySelectorAll(".panel-tab").forEach((b) =>
    b.addEventListener("click", () => switchPanel(b.dataset.panel)));
  els["btn-toggle-panel"].addEventListener("click", () => {
    els.panel.classList.toggle("collapsed");
    setTimeout(() => editorApi && editorApi.layout(), 240);
  });
  els["btn-clear-panel"].addEventListener("click", () => {
    if (activePanel === "output") renderOutputEmpty();
    else if (activePanel === "terminal") { clearTerminal(); els["terminal-input"].focus(); }
    else { diagnostics = []; renderProblems(); editorApi && editorApi.setMarkers(); }
  });
  els["set-theme"].addEventListener("change", (e) => { settings.theme = e.target.value; applySettings(); });
  els["set-font"].addEventListener("input", (e) => { settings.fontSize = Number(e.target.value); applySettings(); });
  els["set-lang"].addEventListener("change", (e) => setLanguage(e.target.value));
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
    else if (mod && (e.key === "f" || e.key === "F")) {
      e.preventDefault(); editorApi && editorApi.find(false);
    }
    else if (mod && (e.key === "h" || e.key === "H")) {
      e.preventDefault(); editorApi && editorApi.find(true);
    }
    else if (e.altKey && (e.key === "z" || e.key === "Z")) {
      e.preventDefault();
      settings.wordWrap = !settings.wordWrap;
      applySettings();
      toast(t(settings.wordWrap ? "wrapOn" : "wrapOff"));
    }
    else if (e.key === "Escape") {
      document.querySelectorAll(".modal:not(.hidden)").forEach((m) => {
        if (m.id === "prompt-modal" && promptResolve) promptResolve(null);
        else if (m.id !== "lang-modal") m.classList.add("hidden");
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
  bindTerminal();
  bindDebug();
  renderFiles(); renderTabs(); renderExamples(); renderStatusFile();
  renderOutputEmpty(); renderProblems();
  applySettings();
  applyI18n();
  if (window.innerWidth <= 760) setSidebar(false);
  logLine(`${esc(t("terminalReady"))} <b>v${STUDIO_VERSION}</b> — type <b>help</b>`);
  if (isFirstVisit) els["lang-modal"].classList.remove("hidden");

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
  if (editorApi.onGutterClick) {
    editorApi.onGutterClick((line) => toggleBreakpoint(project.active, line));
  }
  refreshDebugDecorations();
  renderDebug();
  const wait = Math.max(0, 650 - (Date.now() - splashStarted));
  setTimeout(() => els.splash.classList.add("done"), wait);
  loadCompiler();
}
init();
