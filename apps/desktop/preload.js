// Preload bridge: the only desktop surface exposed to the Studio page.
// The bundled app.js checks `window.nexaDesktop` and uses native
// open/save dialogs when present (it still works without it on the web).
"use strict";

const { contextBridge, ipcRenderer } = require("electron");

contextBridge.exposeInMainWorld("nexaDesktop", {
  isDesktop: true,
  platform: process.platform,
  openFiles: () => ipcRenderer.invoke("desktop:open-files"),
  saveFile: (name, content) => ipcRenderer.invoke("desktop:save-file", name, content),
});

ipcRenderer.on("desktop-menu", (_event, action) => {
  window.dispatchEvent(new CustomEvent("nexa-desktop-menu", { detail: action }));
});

ipcRenderer.on("desktop-open-files", (_event, files) => {
  window.dispatchEvent(new CustomEvent("nexa-desktop-open-files", { detail: files }));
});
