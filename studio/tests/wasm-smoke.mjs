// Smoke test for the NEXA Studio WASM engine.
//
//   node studio/tests/wasm-smoke.mjs
//
// Loads studio/wasm/nexa.wasm through the same nexa.js glue the
// browser uses (bytes from disk instead of fetch) and runs real NEXA
// programs: hello, invalid code, stdlib + generics, plus the browser
// stub behaviour. Exits non-zero on the first failed expectation.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { loadNexa } from "../wasm/nexa.js";

const here = dirname(fileURLToPath(import.meta.url));
const wasmBytes = await readFile(join(here, "..", "wasm", "nexa.wasm"));
const nexa = await loadNexa(wasmBytes);

let failures = 0;
function expect(name, condition, detail) {
  if (condition) {
    console.log(`ok - ${name}`);
  } else {
    failures += 1;
    console.error(`FAIL - ${name}: ${detail}`);
  }
}

// 1. Hello program (examples/hello.nx).
const hello = await nexa.run(`module main;

fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    let result = a + b;

    print("NEXA is running!");
    print(result);

    return 0;
}
`);
expect("hello exitCode 0", hello.exitCode === 0, JSON.stringify(hello));
expect(
  "hello stdout has greeting",
  hello.stdout.includes("NEXA is running!"),
  JSON.stringify(hello.stdout),
);
expect("hello stdout has 300", hello.stdout.includes("300"), JSON.stringify(hello.stdout));
expect("hello has no diagnostics", hello.diagnostics.length === 0, JSON.stringify(hello.diagnostics));

// 2. Invalid code reports diagnostics instead of running.
const invalid = await nexa.run(`module main;

fn main() -> i32 {
    return does_not_exist;
}
`);
expect("invalid exitCode non-zero", invalid.exitCode !== 0, JSON.stringify(invalid));
expect(
  "invalid diagnostics non-empty",
  invalid.diagnostics.length > 0,
  JSON.stringify(invalid),
);
expect(
  "invalid diagnostic has NX code and position",
  /^NX\d{4}$/.test(invalid.diagnostics[0].code) &&
    invalid.diagnostics[0].line >= 1 &&
    invalid.diagnostics[0].column >= 1,
  JSON.stringify(invalid.diagnostics[0]),
);

// 3. Standard library + generics.
const stdlibGenerics = await nexa.run(`module main;

use std::strings;

fn identity<T>(value: T) -> T { return value; }

fn main() -> i32 {
    print(identity(42));
    print(identity("gen" + "eric"));
    let text: String = "  NEXA  ";
    print(strings::trim(&text));
    print(strings::len(&"héllo"));
    match strings::parse_int(&"-42") {
        Some(value) => print(value),
        None => print("not a number"),
    }
    return 0;
}
`);
expect(
  "stdlib+generics exitCode 0",
  stdlibGenerics.exitCode === 0,
  JSON.stringify(stdlibGenerics),
);
for (const expected of ["42", "generic", "NEXA", "5", "-42"]) {
  expect(
    `stdlib+generics stdout has ${expected}`,
    stdlibGenerics.stdout.includes(expected),
    JSON.stringify(stdlibGenerics.stdout),
  );
}

// 4. check() compiles without executing.
const checked = await nexa.check(`module main;

fn main() -> i32 {
    print("must not run");
    return 0;
}
`);
expect("check exitCode 0", checked.exitCode === 0, JSON.stringify(checked));
expect("check stdout empty", checked.stdout === "", JSON.stringify(checked.stdout));

// 5. Filesystem is an honest browser stub, not a fake success.
const fsProgram = await nexa.run(`module main;

use std::filesystem;

fn main() -> i32 {
    match filesystem::read_file(&"secret.txt") {
        Ok(content) => print(content),
        Err(message) => print(message),
    }
    return 0;
}
`);
expect(
  "filesystem stub reports browser limit",
  fsProgram.stdout.includes("filesystem is not available in the browser"),
  JSON.stringify(fsProgram),
);

// 6. Runtime error keeps partial stdout and reports a diagnostic.
const runtimeError = await nexa.run(`module main;

fn main() -> i32 {
    print("before");
    let zero: i64 = 0;
    print(1 / zero);
    return 0;
}
`);
expect("runtime error exitCode non-zero", runtimeError.exitCode !== 0, JSON.stringify(runtimeError));
expect(
  "runtime error keeps partial stdout",
  runtimeError.stdout.includes("before"),
  JSON.stringify(runtimeError.stdout),
);
expect(
  "runtime error diagnostic present",
  runtimeError.diagnostics.length > 0,
  JSON.stringify(runtimeError.diagnostics),
);

if (failures > 0) {
  console.error(`\n${failures} expectation(s) failed`);
  process.exit(1);
}
console.log("\nall WASM smoke tests passed");
