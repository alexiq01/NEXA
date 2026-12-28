// NEXA Studio — WebAssembly glue for the real NEXA execution engine.
//
// The module (nexa.wasm, built by studio/build-wasm.sh from the
// `nexa-wasm` crate) contains the actual NEXA driver, bytecode
// compiler and VM. This file is the only JS needed to talk to its
// hand-written extern "C" ABI:
//
//   nexa_alloc(len) -> ptr          nexa_free(ptr, len)
//   nexa_run(ptr, len) -> result    nexa_check(ptr, len) -> result
//   nexa_run_project(ptr, len)      nexa_check_project(ptr, len)
//   nexa_debug_project(ptr, len)    (project frame + debug trailer)
//   nexa_free_result(ptr)           nexa_last_panic() -> result | 0
//
// A result buffer is a little-endian u32 byte length followed by
// UTF-8 JSON:
//   { stdout, stderr, diagnostics: [{code, message, file, line,
//     column, severity}], exitCode }
// `file` attributes each diagnostic to a project file (or an
// embedded stdlib file such as "std/strings.nx").
//
// Usage:
//   import { loadNexa } from "./wasm/nexa.js";
//   const nexa = await loadNexa("./wasm/nexa.wasm");
//   const result = nexa.run(source);    // compile + execute one file
//   const checked = nexa.check(source); // compile only, no execution
//   const project = nexa.runProject(    // whole multi-file project:
//     [{ name: "main.nx", content },    // entry may `use helper;`
//      { name: "helper.nx", content }], // for sibling modules
//     "main.nx");
//   const projectChecked = nexa.checkProject(files, "main.nx");
//   const paused = nexa.debugProject(files, "main.nx", {
//     mode: "entry", breakpoints: [{ file: "main.nx", line: 5 }] });
//   // -> result.debug: { state: "paused"|"exited"|"error", reason,
//   //    event, task, depth, functionIndex, function, file, line,
//   //    column, frames: [{ function, file, line, column,
//   //    locals: [{ name, value, param }] }] }
//   // Advance with mode "continue" | "step" | "next", passing the
//   // previous result.debug back as `from`.
//
// `loadNexa` also accepts raw bytes (Uint8Array / ArrayBuffer), which
// is how the Node smoke test loads it from disk.
//
// Browser limits are honest errors, not fakes: filesystem and TCP
// intrinsics fail with "not available in the browser", stdin is at
// EOF, there are no program arguments, and an instruction limit
// bounds runaway loops. The single-source run/check resolve only
// the embedded std:: library; runProject/checkProject also resolve
// sibling project modules (bundled in memory by the engine, since
// the driver loads modules from disk and a browser has no disk).
// The debugger is real but replay-based: the VM hook can only
// continue or abort and a browser run is one synchronous call, so
// each debugProject advance re-executes the deterministic program
// (virtual clock, empty stdin/args, stubbed filesystem/TCP) from
// the start and aborts at the target pause event, capturing genuine
// frames, named locals and output there. Cost grows with progress
// through the program; `nexac debug` is the local debugger.
// Runs are synchronous: a long program blocks the calling thread,
// so call from a Web Worker if the UI must stay responsive.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/**
 * Load and instantiate the NEXA WASM engine.
 *
 * @param {string | URL | Uint8Array | ArrayBuffer} wasmUrl
 *   URL of nexa.wasm (fetched), or the module bytes directly.
 * @returns {Promise<{run: (source: string) => object,
 *                    check: (source: string) => object}>}
 *   Both return the parsed result object described above; they never
 *   throw for NEXA-level errors (those are diagnostics).
 */
export async function loadNexa(wasmUrl) {
  const bytes = await loadBytes(wasmUrl);
  // Compile once; re-instantiating from the compiled module is cheap
  // and is how we recover after a trap (see callEngine).
  const module = await WebAssembly.compile(bytes);
  let instance = await WebAssembly.instantiate(module, {});

  function readResult(ptr) {
    if (!ptr) return null;
    const { memory, nexa_free_result } = instance.exports;
    try {
      // Fresh views every time: memory may have grown (detaching old
      // ArrayBuffers) during the engine call.
      const length = new DataView(memory.buffer).getUint32(ptr, true);
      const payload = new Uint8Array(memory.buffer, ptr + 4, length);
      return decoder.decode(payload.slice());
    } finally {
      nexa_free_result(ptr);
    }
  }

  function callEngine(exportName, source) {
    const { memory, nexa_alloc, nexa_free } = instance.exports;
    const fn = instance.exports[exportName];
    if (typeof fn !== "function") {
      return failure(
        `the loaded NEXA WASM engine does not export ${exportName} ` +
          "(rebuild it with studio/build-wasm.sh)",
      );
    }
    const sourceBytes =
      source instanceof Uint8Array ? source : encoder.encode(source);
    const ptr = nexa_alloc(sourceBytes.length);
    if (!ptr && sourceBytes.length > 0) {
      return failure("out of memory allocating the source buffer");
    }
    try {
      // View created after alloc: allocation may grow memory.
      new Uint8Array(memory.buffer, ptr, sourceBytes.length).set(sourceBytes);
      const resultPtr = fn(ptr, sourceBytes.length);
      const json = readResult(resultPtr);
      if (json === null) {
        return failure("out of memory allocating the result buffer");
      }
      return JSON.parse(json);
    } catch (error) {
      // A trap means the Rust side panicked (panic = "abort" is the
      // only stable strategy on wasm32-unknown-unknown) or hit a
      // hard fault. Recover the recorded panic message if possible,
      // then swap in a fresh instance so the next run starts clean.
      let detail = error instanceof Error ? error.message : String(error);
      try {
        const panicMessage = readResult(instance.exports.nexa_last_panic());
        if (panicMessage) detail = panicMessage;
      } catch {
        // Instance too damaged to answer; keep the trap message.
      }
      const message = `internal error: the NEXA engine panicked: ${detail} (this is a NEXA bug)`;
      try {
        // Synchronous re-instantiation from the compiled module
        // keeps run()/check() synchronous even after a trap.
        instance = new WebAssembly.Instance(module, {});
        return failure(message);
      } catch {
        // Some environments restrict synchronous instantiation;
        // fall back to async recovery (callers may await the result).
        return WebAssembly.instantiate(module, {}).then(
          (fresh) => {
            instance = fresh;
            return failure(message);
          },
          () => failure(message),
        );
      }
    } finally {
      try {
        nexa_free(ptr, sourceBytes.length);
      } catch {
        // Freeing on a trapped instance may itself trap; the fresh
        // instance replaces it anyway.
      }
    }
  }

  return {
    run(source) {
      return callEngine("nexa_run", source);
    },
    check(source) {
      return callEngine("nexa_check", source);
    },
    // files: [{ name, content }] (or a { name: content } map);
    // entry: the entry file name, default "main.nx".
    runProject(files, entry = "main.nx") {
      return callEngine("nexa_run_project", encodeProjectFrame(files, entry));
    },
    checkProject(files, entry = "main.nx") {
      return callEngine("nexa_check_project", encodeProjectFrame(files, entry));
    },
    // Debugger advance (replay-based, see header). request:
    // { mode: "entry"|"continue"|"step"|"next",
    //   from: previous result.debug (required except for "entry"),
    //   breakpoints: [{ file, line }] }
    debugProject(files, entry = "main.nx", request = {}) {
      const frame = encodeProjectFrame(files, entry);
      const trailer = encodeDebugTrailer(request);
      const bytes = new Uint8Array(frame.length + trailer.length);
      bytes.set(frame, 0);
      bytes.set(trailer, frame.length);
      return callEngine("nexa_debug_project", bytes);
    },
  };
}

function failure(message) {
  return {
    stdout: "",
    stderr: "",
    diagnostics: [
      {
        code: "NX0604",
        message,
        file: "main.nx",
        line: 1,
        column: 1,
        severity: "error",
      },
    ],
    exitCode: 1,
  };
}

// Project frame for nexa_run_project / nexa_check_project:
// little-endian u32 entry-name length + entry name, u32 file count,
// then per file u32 name length + name, u32 source length + source.
function encodeProjectFrame(files, entry) {
  const list = Array.isArray(files)
    ? files
    : Object.entries(files ?? {}).map(([name, content]) => ({ name, content }));
  const chunks = [];
  let total = 0;
  const pushText = (text) => {
    const bytes = encoder.encode(String(text ?? ""));
    const header = new Uint8Array(4);
    new DataView(header.buffer).setUint32(0, bytes.length, true);
    chunks.push(header, bytes);
    total += 4 + bytes.length;
  };
  pushText(entry);
  const count = new Uint8Array(4);
  new DataView(count.buffer).setUint32(0, list.length, true);
  chunks.push(count);
  total += 4;
  for (const file of list) {
    pushText(file.name);
    pushText(file.content);
  }
  const frame = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    frame.set(chunk, offset);
    offset += chunk.length;
  }
  return frame;
}

// Debug-request trailer for nexa_debug_project, appended after the
// project frame: u32 mode (0 entry, 1 continue, 2 step, 3 next),
// u32 from-event/task/depth/function-index/line/from-breakpoint,
// from-file text, u32 breakpoint count, per breakpoint file text +
// u32 line. Text is u32 length + UTF-8, as in the project frame.
const DEBUG_MODES = { entry: 0, continue: 1, step: 2, next: 3 };
function encodeDebugTrailer(request) {
  const mode = DEBUG_MODES[request.mode] ?? 0;
  const from = request.from ?? {};
  const breakpoints = Array.isArray(request.breakpoints)
    ? request.breakpoints
    : [];
  const chunks = [];
  let total = 0;
  const pushU32 = (value) => {
    const chunk = new Uint8Array(4);
    new DataView(chunk.buffer).setUint32(0, value >>> 0, true);
    chunks.push(chunk);
    total += 4;
  };
  const pushText = (text) => {
    const bytes = encoder.encode(String(text ?? ""));
    pushU32(bytes.length);
    chunks.push(bytes);
    total += bytes.length;
  };
  pushU32(mode);
  pushU32(from.event ?? 0);
  pushU32(from.task ?? 0);
  pushU32(from.depth ?? 0);
  pushU32(from.functionIndex ?? 0);
  pushU32(from.line ?? 0);
  pushU32(from.reason === "breakpoint" ? 1 : 0);
  pushText(from.file ?? "");
  pushU32(breakpoints.length);
  for (const bp of breakpoints) {
    pushText(bp.file);
    pushU32(bp.line ?? 0);
  }
  const trailer = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    trailer.set(chunk, offset);
    offset += chunk.length;
  }
  return trailer;
}

async function loadBytes(wasmUrl) {
  if (wasmUrl instanceof Uint8Array) return wasmUrl;
  if (wasmUrl instanceof ArrayBuffer) return new Uint8Array(wasmUrl);
  const response = await fetch(wasmUrl);
  if (response.ok) return new Uint8Array(await response.arrayBuffer());
  // Split deployment fallback: some static hosts/tooling cap single
  // file uploads, so the module may ship as nexa.wasm.part0..N chunks
  // listed in nexa.wasm.parts.json. Concatenate in order.
  const manifestUrl = `${wasmUrl}.parts.json`;
  const manifestResponse = await fetch(manifestUrl);
  if (!manifestResponse.ok) {
    throw new Error(`failed to load NEXA WASM engine from ${wasmUrl}: HTTP ${response.status}`);
  }
  const parts = await manifestResponse.json();
  const chunks = [];
  let total = 0;
  for (const part of parts) {
    const partResponse = await fetch(new URL(part, new URL(manifestUrl, location.href)));
    if (!partResponse.ok) throw new Error(`failed to load WASM part ${part}: HTTP ${partResponse.status}`);
    const chunk = new Uint8Array(await partResponse.arrayBuffer());
    chunks.push(chunk);
    total += chunk.length;
  }
  const bytes = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.length; }
  return bytes;
}
