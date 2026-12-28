// Smoke test for the NEXA Studio WASM engine.
//
//   node studio/tests/wasm-smoke.mjs
//
// Loads studio/wasm/nexa.wasm through the same nexa.js glue the
// browser uses (bytes from disk instead of fetch) and runs real NEXA
// programs: hello, invalid code, stdlib + generics, the browser
// stub behaviour, multi-file projects (runProject/checkProject with
// per-file diagnostic attribution), and every Studio example.
// Exits non-zero on the first failed expectation.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { loadNexa } from "../wasm/nexa.js";
import { EXAMPLES } from "../examples.js";
import { TEMPLATES } from "../templates.js";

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

// 7. Multi-file project: entry imports a sibling module (struct +
// impl, enum, private helper, module and item imports).
const projectFiles = [
  {
    name: "main.nx",
    content: `module main;
use helper;
use helper::reveal;

fn main() -> i32 {
    let counter = helper::Counter { value: 21 };
    print(counter.doubled());
    print(reveal());
    match helper::classify(-3) {
        helper::Sign::Negative => print("neg"),
        helper::Sign::Zero => print("zero"),
        helper::Sign::Positive => print("pos"),
    }
    return 0;
}
`,
  },
  {
    name: "helper.nx",
    content: `module helper;

pub struct Counter {
    pub value: i64,
}

impl Counter {
    pub fn doubled(self: &Self) -> i64 {
        return self.value * 2;
    }
}

pub enum Sign {
    Negative,
    Zero,
    Positive,
}

pub fn classify(value: i64) -> Sign {
    if value < 0 {
        return Sign::Negative;
    }
    if value == 0 {
        return Zero;
    }
    return Positive;
}

fn secret() -> i64 {
    return 99;
}

pub fn reveal() -> i64 {
    return secret();
}
`,
  },
];
const project = await nexa.runProject(projectFiles, "main.nx");
expect("project exitCode 0", project.exitCode === 0, JSON.stringify(project));
expect(
  "project stdout is 42/99/neg",
  project.stdout === "42\n99\nneg\n",
  JSON.stringify(project.stdout),
);

// 8. checkProject compiles the project without executing it.
const projectChecked = await nexa.checkProject(projectFiles, "main.nx");
expect("checkProject exitCode 0", projectChecked.exitCode === 0, JSON.stringify(projectChecked));
expect("checkProject stdout empty", projectChecked.stdout === "", JSON.stringify(projectChecked.stdout));

// 9. Diagnostics are attributed to the file they came from.
const brokenHelper = await nexa.runProject(
  [
    projectFiles[0],
    {
      name: "helper.nx",
      content: `module helper;

pub struct Counter { pub value: i64 }
impl Counter { pub fn doubled(self: &Self) -> i64 { return self.value * 2; } }
pub enum Sign { Negative, Zero, Positive }
pub fn classify(value: i64) -> Sign { return Sign::Zero; }
pub fn reveal() -> i64 {
    return missing_name;
}
`,
    },
  ],
  "main.nx",
);
expect("broken helper exitCode non-zero", brokenHelper.exitCode !== 0, JSON.stringify(brokenHelper));
expect(
  "broken helper diagnostic names helper.nx line 8",
  brokenHelper.diagnostics.length > 0 &&
    brokenHelper.diagnostics[0].file === "helper.nx" &&
    brokenHelper.diagnostics[0].line === 8,
  JSON.stringify(brokenHelper.diagnostics),
);
expect(
  "single-file diagnostic names main.nx",
  invalid.diagnostics[0].file === "main.nx",
  JSON.stringify(invalid.diagnostics[0]),
);

// 10. Module resolution failures keep the driver's codes.
const privateImport = await nexa.runProject(
  [
    {
      name: "main.nx",
      content: "module main;\nuse helper::secret;\nfn main() -> i32 { print(secret()); return 0; }\n",
    },
    { name: "helper.nx", content: "module helper;\nfn secret() -> i64 { return 1; }\n" },
  ],
  "main.nx",
);
expect(
  "private import is NX0803 in main.nx",
  privateImport.diagnostics[0]?.code === "NX0803" &&
    privateImport.diagnostics[0]?.file === "main.nx",
  JSON.stringify(privateImport.diagnostics),
);
const unknownModule = await nexa.runProject(
  [{ name: "main.nx", content: "module main;\nuse nope;\nfn main() -> i32 { return 0; }\n" }],
  "main.nx",
);
expect(
  "unknown module is NX0801",
  unknownModule.diagnostics[0]?.code === "NX0801",
  JSON.stringify(unknownModule.diagnostics),
);
const mismatch = await nexa.runProject(
  [
    { name: "main.nx", content: "module main;\nuse helper;\nfn main() -> i32 { return 0; }\n" },
    { name: "helper.nx", content: "module other;\npub fn f() -> i64 { return 1; }\n" },
  ],
  "main.nx",
);
expect(
  "module mismatch is NX0804 in helper.nx",
  mismatch.diagnostics[0]?.code === "NX0804" &&
    mismatch.diagnostics[0]?.file === "helper.nx",
  JSON.stringify(mismatch.diagnostics),
);

// 11. Sibling files keep their own std imports and locals shadow
// module items; import aliases work.
const stdSibling = await nexa.runProject(
  [
    {
      name: "main.nx",
      content: `module main;
use std::strings;
use helper::shout as yell;
fn main() -> i32 {
    print(strings::trim(&"  main  "));
    print(yell(&"hi"));
    return 0;
}
`,
    },
    {
      name: "helper.nx",
      content: `module helper;
use std::strings;
pub fn shout(text: &String) -> String {
    let shout = strings::to_upper(text);
    return shout + "!";
}
`,
    },
  ],
  "main.nx",
);
expect("std-in-sibling exitCode 0", stdSibling.exitCode === 0, JSON.stringify(stdSibling));
expect(
  "std-in-sibling stdout",
  stdSibling.stdout === "main\nHI!\n",
  JSON.stringify(stdSibling.stdout),
);

// 12. Runtime errors in a sibling file are attributed to it.
const runtimeHelper = await nexa.runProject(
  [
    {
      name: "main.nx",
      content: "module main;\nuse helper;\nfn main() -> i32 { print(helper::boom()); return 0; }\n",
    },
    {
      name: "helper.nx",
      content: "module helper;\n\npub fn boom() -> i64 {\n    let zero: i64 = 0;\n    return 1 / zero;\n}\n",
    },
  ],
  "main.nx",
);
const runtimeDiag = runtimeHelper.diagnostics[runtimeHelper.diagnostics.length - 1];
expect(
  "runtime error names helper.nx line 5",
  runtimeHelper.exitCode !== 0 &&
    runtimeDiag?.file === "helper.nx" &&
    runtimeDiag?.line === 5,
  JSON.stringify(runtimeHelper),
);

// 13. Every Studio example actually runs on this engine, except
// codeOnly server examples (web/GUI): a browser page cannot listen
// on a socket, so those are read-and-run-locally code. They must
// still exist with real code; executing them here would only test
// the honest TCP stub error, not the server.
for (const example of EXAMPLES) {
  if (example.codeOnly) {
    expect(
      `example ${example.id} is code-only with code present`,
      typeof example.code === "string" && example.code.includes("module main;"),
      JSON.stringify(example.id),
    );
    continue;
  }
  const result = Array.isArray(example.files)
    ? await nexa.runProject(example.files, example.file)
    : await nexa.run(example.code);
  expect(
    `example ${example.id} exitCode 0`,
    result.exitCode === 0 && result.diagnostics.length === 0,
    JSON.stringify(result),
  );
  expect(`example ${example.id} prints something`, result.stdout.length > 0, JSON.stringify(result));
}

// 14. Exact output of the v1.0 language-core examples (dyn Trait,
// async fn, recursive closures) on the WASM VM.
const expectedExampleOutput = {
  "dyn-trait": "square\n9\nrect\n10\n19\n11\n12\n12\n",
  "async-await": "42\n40\n10\n",
  "recursive-closure": "610\nfact\n3628800\n",
};
for (const [id, stdout] of Object.entries(expectedExampleOutput)) {
  const example = EXAMPLES.find((ex) => ex.id === id);
  const result = example ? await nexa.run(example.code) : null;
  expect(
    `example ${id} exact stdout`,
    result !== null && result.stdout === stdout,
    JSON.stringify(result),
  );
}

// 15. Project templates mirror `nexac new --template ...`: the cli
// core runs in the browser; the server cores are code-only but must
// still compile-check clean, so the starter code is real.
expect(
  "five templates (cli/web/android/desktop/apple)",
  TEMPLATES.map((tpl) => tpl.template).join(",") ===
    "cli,web,android,desktop,apple",
  JSON.stringify(TEMPLATES.map((tpl) => tpl.template)),
);
for (const template of TEMPLATES) {
  if (template.codeOnly) {
    const checked = await nexa.check(template.code);
    expect(
      `template ${template.template} is code-only and compiles`,
      checked.exitCode === 0 && checked.diagnostics.length === 0,
      JSON.stringify(checked),
    );
  } else {
    const result = await nexa.run(template.code);
    expect(
      `template ${template.template} runs in the browser`,
      result.exitCode === 0 && result.stdout.includes("Hello from myapp!"),
      JSON.stringify(result),
    );
  }
}
// Code-only examples must compile too (read-and-run-locally code,
// not stale pseudocode).
for (const example of EXAMPLES.filter((ex) => ex.codeOnly)) {
  const checked = await nexa.check(example.code);
  expect(
    `code-only example ${example.id} compiles`,
    checked.exitCode === 0 && checked.diagnostics.length === 0,
    JSON.stringify(checked),
  );
}

// 16. Debugger (replay-based): entry pause, breakpoint inside a
// called function with named locals + call stack, second loop hit,
// step over, continue to the real exit.
const debugFiles = [
  {
    name: "main.nx",
    content: `module main;
fn add(a: i64, b: i64) -> i64 {
    let sum = a + b;
    return sum;
}
fn main() -> i32 {
    var total: i64 = 0;
    var i: i64 = 0;
    while i < 3 {
        total = add(total, i);
        i += 1;
    }
    print(total);
    return 0;
}
`,
  },
];
const dbgEntry = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "entry",
  breakpoints: [{ file: "main.nx", line: 4 }],
});
expect(
  "debug entry pauses in main",
  dbgEntry.debug?.state === "paused" &&
    dbgEntry.debug?.reason === "entry" &&
    dbgEntry.debug?.function === "main" &&
    dbgEntry.debug?.file === "main.nx",
  JSON.stringify(dbgEntry),
);
const dbgHit = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "continue",
  from: dbgEntry.debug,
  breakpoints: [{ file: "main.nx", line: 4 }],
});
const dbgTop = dbgHit.debug?.frames?.[dbgHit.debug.frames.length - 1];
expect(
  "debug breakpoint hits add() line 4 with stack and named locals",
  dbgHit.debug?.state === "paused" &&
    dbgHit.debug?.reason === "breakpoint" &&
    dbgHit.debug?.line === 4 &&
    dbgHit.debug?.function === "add" &&
    dbgHit.debug?.frames?.length === 2 &&
    dbgTop?.locals?.some((l) => l.name === "a" && l.value === "0" && l.param) &&
    dbgTop?.locals?.some((l) => l.name === "sum" && l.value === "0"),
  JSON.stringify(dbgHit),
);
const dbgHit2 = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "continue",
  from: dbgHit.debug,
  breakpoints: [{ file: "main.nx", line: 4 }],
});
const dbgTop2 = dbgHit2.debug?.frames?.[dbgHit2.debug.frames.length - 1];
expect(
  "debug breakpoint hits again next loop iteration (b = 1)",
  dbgHit2.debug?.reason === "breakpoint" &&
    dbgHit2.debug?.event > dbgHit.debug.event &&
    dbgTop2?.locals?.some((l) => l.name === "b" && l.value === "1"),
  JSON.stringify(dbgHit2),
);
const dbgStep = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "step",
  from: dbgHit2.debug,
  breakpoints: [],
});
expect(
  "debug step advances to a later event",
  dbgStep.debug?.state === "paused" &&
    dbgStep.debug?.event > dbgHit2.debug.event,
  JSON.stringify(dbgStep),
);
const dbgNext = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "next",
  from: dbgHit2.debug,
  breakpoints: [],
});
expect(
  "debug step-over returns to main depth",
  dbgNext.debug?.state === "paused" &&
    dbgNext.debug?.depth <= dbgHit2.debug.depth,
  JSON.stringify(dbgNext),
);
const dbgDone = await nexa.debugProject(debugFiles, "main.nx", {
  mode: "continue",
  from: dbgNext.debug,
  breakpoints: [],
});
expect(
  "debug continue runs to real exit with stdout",
  dbgDone.debug?.state === "exited" &&
    dbgDone.stdout === "3\n" &&
    dbgDone.exitCode === 0,
  JSON.stringify(dbgDone),
);

if (failures > 0) {
  console.error(`\n${failures} expectation(s) failed`);
  process.exit(1);
}
console.log("\nall WASM smoke tests passed");
