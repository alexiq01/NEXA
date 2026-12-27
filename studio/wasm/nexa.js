// NEXA Studio — WebAssembly glue for the real NEXA execution engine.
//
// The module (nexa.wasm, built by studio/build-wasm.sh from the
// `nexa-wasm` crate) contains the actual NEXA driver, bytecode
// compiler and VM. This file is the only JS needed to talk to its
// hand-written extern "C" ABI:
//
//   nexa_alloc(len) -> ptr          nexa_free(ptr, len)
//   nexa_run(ptr, len) -> result    nexa_check(ptr, len) -> result
//   nexa_free_result(ptr)           nexa_last_panic() -> result | 0
//
// A result buffer is a little-endian u32 byte length followed by
// UTF-8 JSON:
//   { stdout, stderr, diagnostics: [{code, message, line, column,
//     severity}], exitCode }
//
// Usage:
//   import { loadNexa } from "./wasm/nexa.js";
//   const nexa = await loadNexa("./wasm/nexa.wasm");
//   const result = nexa.run(source);    // compile + execute
//   const checked = nexa.check(source); // compile only, no execution
//
// `loadNexa` also accepts raw bytes (Uint8Array / ArrayBuffer), which
// is how the Node smoke test loads it from disk.
//
// Browser limits are honest errors, not fakes: filesystem and TCP
// intrinsics fail with "not available in the browser", stdin is at
// EOF, there are no program arguments, only the embedded std::
// library can be imported, and an instruction limit bounds runaway
// loops. Runs are synchronous: a long program blocks the calling
// thread, so call from a Web Worker if the UI must stay responsive.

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
    const fn = instance.exports[exportName] ?? instance.exports.nexa_run;
    const sourceBytes = encoder.encode(source);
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
  };
}

function failure(message) {
  return {
    stdout: "",
    stderr: "",
    diagnostics: [
      { code: "NX0604", message, line: 1, column: 1, severity: "error" },
    ],
    exitCode: 1,
  };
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
