// NEXA Studio — Electron main process.
//
// The bundled Studio web IDE (./studio) is served over a private
// `nexa-studio://` protocol instead of file:// so that ES modules,
// fetch() of the WASM compiler, Monaco workers and localStorage all
// behave like they do on the hosted site — fully offline, no server.
"use strict";

const { app, BrowserWindow, Menu, dialog, ipcMain, protocol, shell } = require("electron");
const fs = require("node:fs");
const fsp = require("node:fs/promises");
const path = require("node:path");

const STUDIO_DIR = path.join(__dirname, "studio");
const ICON = path.join(__dirname, "build", "icon.png");
const SMOKE = process.env.NEXA_STUDIO_SMOKE === "1";

protocol.registerSchemesAsPrivileged([
  {
    scheme: "nexa-studio",
    privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true },
  },
]);

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".webmanifest": "application/manifest+json; charset=utf-8",
  ".map": "application/json; charset=utf-8",
  ".wasm": "application/wasm",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".ttf": "font/ttf",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
};

async function serveStudio(request) {
  let pathname;
  try {
    pathname = decodeURIComponent(new URL(request.url).pathname);
  } catch {
    return new Response("Bad request", { status: 400 });
  }
  if (pathname === "/" || pathname === "") pathname = "/index.html";
  const filePath = path.normalize(path.join(STUDIO_DIR, pathname));
  if (filePath !== STUDIO_DIR && !filePath.startsWith(STUDIO_DIR + path.sep)) {
    return new Response("Forbidden", { status: 403 });
  }
  try {
    const data = await fsp.readFile(filePath);
    return new Response(data, {
      headers: {
        "content-type": MIME[path.extname(filePath).toLowerCase()] || "application/octet-stream",
        "cache-control": "no-store",
      },
    });
  } catch {
    return new Response("Not found", { status: 404 });
  }
}

let mainWindow = null;

function sendMenuAction(action) {
  if (mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.webContents.send("desktop-menu", action);
  }
}

function buildMenu() {
  const template = [
    {
      label: "File",
      submenu: [
        { label: "New File", accelerator: "CmdOrCtrl+N", click: () => sendMenuAction("new") },
        { label: "Open .nx File…", accelerator: "CmdOrCtrl+O", click: () => sendMenuAction("open") },
        { label: "Save Active File As…", accelerator: "CmdOrCtrl+Shift+S", click: () => sendMenuAction("save") },
        { type: "separator" },
        { label: "Run", accelerator: "CmdOrCtrl+Enter", click: () => sendMenuAction("run") },
        { type: "separator" },
        { role: "quit", label: "Exit" },
      ],
    },
    {
      label: "Edit",
      submenu: [
        { role: "undo" },
        { role: "redo" },
        { type: "separator" },
        { role: "cut" },
        { role: "copy" },
        { role: "paste" },
        { role: "selectAll" },
      ],
    },
    {
      label: "View",
      submenu: [
        { role: "reload" },
        { role: "toggleDevTools" },
        { type: "separator" },
        { role: "resetZoom" },
        { role: "zoomIn" },
        { role: "zoomOut" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ],
    },
    {
      label: "Help",
      submenu: [
        {
          label: "About NEXA Studio",
          click: () => {
            dialog.showMessageBox(mainWindow, {
              type: "info",
              title: "About NEXA Studio",
              message: `NEXA Studio ${app.getVersion()}`,
              detail:
                "Desktop IDE for the NEXA programming language.\n" +
                "Editor, examples and the NEXA compiler (WebAssembly) are bundled and work fully offline.\n" +
                "Your files autosave inside the app; use File → Open / Save As for .nx files on disk.",
              icon: fs.existsSync(ICON) ? ICON : undefined,
            });
          },
        },
        {
          label: "NEXA on GitHub",
          click: () => shell.openExternal("https://github.com/alexiq01/NEXA"),
        },
      ],
    },
  ];
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

const MAX_OPEN_BYTES = 5 * 1024 * 1024;

async function readNxFiles(filePaths) {
  const files = [];
  for (const filePath of filePaths) {
    const stat = await fsp.stat(filePath);
    if (!stat.isFile() || stat.size > MAX_OPEN_BYTES) continue;
    files.push({ name: path.basename(filePath), content: await fsp.readFile(filePath, "utf8") });
  }
  return files;
}

function registerIpc() {
  ipcMain.handle("desktop:open-files", async () => {
    const result = await dialog.showOpenDialog(mainWindow, {
      title: "Open NEXA file",
      properties: ["openFile", "multiSelections"],
      filters: [
        { name: "NEXA source", extensions: ["nx"] },
        { name: "Text files", extensions: ["txt"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    if (result.canceled || !result.filePaths.length) return [];
    return readNxFiles(result.filePaths);
  });

  ipcMain.handle("desktop:save-file", async (_event, name, content) => {
    const safeName = path.basename(String(name || "main.nx")) || "main.nx";
    const result = await dialog.showSaveDialog(mainWindow, {
      title: "Save NEXA file",
      defaultPath: safeName,
      filters: [
        { name: "NEXA source", extensions: ["nx"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    if (result.canceled || !result.filePath) return { canceled: true };
    await fsp.writeFile(result.filePath, String(content ?? ""), "utf8");
    return { canceled: false, filePath: result.filePath };
  });
}

function nxFilesFromArgv(argv) {
  return argv.filter((a) => /\.nx$/i.test(a) && fs.existsSync(a));
}

async function openArgvFiles(argv) {
  const paths = nxFilesFromArgv(argv);
  if (!paths.length || !mainWindow) return;
  try {
    const files = await readNxFiles(paths);
    if (files.length) mainWindow.webContents.send("desktop-open-files", files);
  } catch (err) {
    console.error("failed to open .nx file from argv:", err);
  }
}

function createWindow() {
  mainWindow = new BrowserWindow({
    width: 1280,
    height: 800,
    minWidth: 720,
    minHeight: 480,
    title: "NEXA Studio",
    icon: fs.existsSync(ICON) ? ICON : undefined,
    backgroundColor: "#0b1020",
    autoHideMenuBar: false,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
    },
  });

  // External links (e.g. the GitHub button) open in the system browser;
  // the app window itself never navigates away from the bundled Studio.
  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
    return { action: "deny" };
  });
  mainWindow.webContents.on("will-navigate", (event, url) => {
    if (!url.startsWith("nexa-studio://")) event.preventDefault();
  });
  mainWindow.on("page-title-updated", (event) => event.preventDefault());

  if (SMOKE) {
    mainWindow.webContents.on("console-message", (_e, level, message) => {
      console.log(`[renderer:${level}] ${message}`);
    });
  }

  mainWindow.loadURL("nexa-studio://app/index.html");
  mainWindow.webContents.once("did-finish-load", () => {
    openArgvFiles(process.argv);
    if (SMOKE) runSmoke();
  });
  mainWindow.on("closed", () => {
    mainWindow = null;
  });
}

// Headless self-check: NEXA_STUDIO_SMOKE=1 electron .
// Waits for Monaco + the WASM compiler, clicks Run, prints SMOKE_JSON.
async function runSmoke() {
  const wc = mainWindow.webContents;
  const deadline = Date.now() + 30000;
  let state = null;
  while (Date.now() < deadline) {
    state = await wc.executeJavaScript(`(() => ({
      title: document.title,
      bridge: typeof window.nexaDesktop,
      monaco: typeof window.monaco,
      editorChildren: document.querySelectorAll('#editor .monaco-editor').length,
      wasmStatus: (document.querySelector('#status-wasm') || {}).textContent || '',
      runDisabled: document.querySelector('#btn-run')?.disabled,
    }))()`);
    if (state.monaco === "object" && /ready/i.test(state.wasmStatus) && !state.runDisabled) break;
    await new Promise((r) => setTimeout(r, 500));
  }
  let output = "";
  if (state && !state.runDisabled) {
    await wc.executeJavaScript(`document.querySelector('#btn-run').click()`);
    await new Promise((r) => setTimeout(r, 2000));
    output = await wc.executeJavaScript(
      `(document.querySelector('#panel-output') || {}).textContent || ''`,
    );
  }
  const ok =
    !!state &&
    state.bridge === "object" &&
    state.monaco === "object" &&
    state.editorChildren > 0 &&
    /ready/i.test(state.wasmStatus) &&
    output.trim().length > 0;
  console.log("SMOKE_JSON " + JSON.stringify({ ok, ...state, output: output.trim().slice(0, 500) }));
  app.exit(ok ? 0 : 1);
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on("second-instance", (_event, argv) => {
    if (mainWindow) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.focus();
      openArgvFiles(argv);
    }
  });

  app.whenReady().then(() => {
    protocol.handle("nexa-studio", serveStudio);
    registerIpc();
    buildMenu();
    createWindow();
    app.on("activate", () => {
      if (BrowserWindow.getAllWindows().length === 0) createWindow();
    });
  });

  app.on("window-all-closed", () => {
    if (process.platform !== "darwin") app.quit();
  });
}
