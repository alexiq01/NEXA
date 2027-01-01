use nexa_source::SourceFile;
use nexa_vm::{compile_source_to_bytecode, run_module, run_source, VmConfig, VmError};

fn run(src: &str) -> (String, i32) {
    let file = SourceFile::new("test.nx", src);
    let output = run_source(&file, VmConfig::default())
        .unwrap_or_else(|err| panic!("expected success for {src:?}, got {err}"));
    (output.stdout, output.exit_code)
}

fn run_err(src: &str) -> String {
    let file = SourceFile::new("test.nx", src);
    match run_source(&file, VmConfig::default()) {
        Ok(output) => panic!("expected error for {src:?}, got {output:?}"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn hello_prints_and_exits_zero() {
    let (stdout, exit) = run(include_str!("../../../examples/hello.nx"));
    assert_eq!(stdout, "NEXA is running!\n300\n");
    assert_eq!(exit, 0);
}

#[test]
fn arithmetic_and_precedence() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { print(2 + 3 * 4); print((2 + 3) * 4); print(17 % 5); print(17 / 5); print(1 << 10); print(255 & 15); return 0; }",
    );
    assert_eq!(stdout, "14\n20\n2\n3\n1024\n15\n");
}

#[test]
fn loops_and_break_continue() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { var s: i64 = 0; var i: i64 = 0; while i < 10 { i += 1; if i == 3 { continue; } if i > 6 { break; } s += i; } print(s); return 0; }",
    );
    assert_eq!(stdout, "18\n");
}

#[test]
fn recursion_fib() {
    let (stdout, _) = run(
        "module main;\nfn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }\nfn main() -> i32 { print(fib(15)); return 0; }",
    );
    assert_eq!(stdout, "610\n");
}

#[test]
fn if_else_and_match_on_enum() {
    let (stdout, _) = run(
        "module main;\nenum Shape { Circle(f64), Empty }\nfn describe(s: Shape) -> i64 { match s { Circle(r) => 1, Empty => 0, } }\nfn main() -> i32 { print(describe(Shape::Circle(2.5))); print(describe(Shape::Empty)); if 1 < 2 { print(\"yes\"); } else { print(\"no\"); } return 0; }",
    );
    assert_eq!(stdout, "1\n0\nyes\n");
}

#[test]
fn option_and_result_with_try() {
    let (stdout, _) = run(
        "module main;\nfn f() -> Result<i64, String> { let r: Result<i64, String> = Ok(41); let v = r?; return Ok(v + 1); }\nfn g() -> Option<i64> { return Some(7); }\nfn main() -> i32 { match f() { Ok(v) => print(v), Err(e) => print(e), } match g() { Some(v) => print(v), None => print(0), } return 0; }",
    );
    assert_eq!(stdout, "42\n7\n");
}

#[test]
fn struct_fields_mutation_and_copy_semantics() {
    let (stdout, _) = run(
        "module main;\nstruct Point { x: i64, y: i64 }\nfn main() -> i32 { var p = Point { x: 1, y: 2 }; p.x += 10; var q = p; q.x = 99; print(p.x); print(q.x); print(p.x + p.y); return 0; }",
    );
    assert_eq!(stdout, "11\n99\n13\n");
}

#[test]
fn arrays_for_and_index() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { let a = [10, 20, 30]; var s: i64 = 0; for x in a { s += x; } print(s); print(a[1]); var b = [1, 2, 3]; b[0] = 9; print(b[0] + b[2]); return 0; }",
    );
    assert_eq!(stdout, "60\n20\n12\n");
}

#[test]
fn range_and_string_iteration() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { var s: i64 = 0; for i in 1..=5 { s += i; } print(s); for c in \"ab\" { print(c); } return 0; }",
    );
    assert_eq!(stdout, "15\na\nb\n");
}

#[test]
fn references_and_methods() {
    let (stdout, _) = run(
        "module main;\nstruct Counter { n: i64 }\nimpl Counter { fn get(self: &Self) -> i64 { return self.n; } fn bump(self: &mut Self) { self.n += 1; } }\nfn inc(x: &mut i64) { *x += 1; }\nfn main() -> i32 { var v: i64 = 41; inc(&mut v); print(v); var c = Counter { n: 9 }; c.bump(); print(c.get()); return 0; }",
    );
    assert_eq!(stdout, "42\n10\n");
}

#[test]
fn casts_floats_and_print_formatting() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { let x: f64 = 1.5; print(x * 2.0); print(x as i64); print(3 as f64); print(true); print('z'); return 0; }",
    );
    assert_eq!(stdout, "3\n1\n3\ntrue\nz\n");
}

#[test]
fn constants_and_function_values() {
    let (stdout, _) = run(
        "module main;\nconst MAX: i64 = 100;\nfn double(x: i64) -> i64 { return x * 2; }\nfn apply(f: fn(i64) -> i64, v: i64) -> i64 { return f(v); }\nfn main() -> i32 { print(MAX + 1); print(apply(double, 21)); return 0; }",
    );
    assert_eq!(stdout, "101\n42\n");
}

#[test]
fn strings_compare_and_print() {
    let (stdout, _) = run(
        "module main;\nfn main() -> i32 { let s = \"hi\"; print(s == \"hi\"); print(s); return 0; }",
    );
    assert_eq!(stdout, "true\nhi\n");
}

#[test]
fn exit_code_from_main() {
    let (stdout, exit) = run("module main;\nfn main() -> i32 { print(1); return 7; }");
    assert_eq!(stdout, "1\n");
    assert_eq!(exit, 7);
}

#[test]
fn bytecode_file_roundtrip_runs() {
    let file = SourceFile::new("hello.nx", include_str!("../../../examples/hello.nx"));
    let module = compile_source_to_bytecode(&file).expect("compile");
    let decoded = nexa_bytecode::Module::decode(&module.encode()).expect("decode");
    let output = run_module(&decoded, VmConfig::default()).expect("run");
    assert_eq!(output.stdout, "NEXA is running!\n300\n");
    assert_eq!(output.exit_code, 0);
}

#[test]
fn runtime_division_by_zero() {
    let err =
        run_err("module main;\nfn main() -> i32 { var x: i64 = 0; print(10 / x); return 0; }");
    assert!(err.contains("NX0604"), "{err}");
    assert!(err.contains("division by zero"), "{err}");
}

#[test]
fn runtime_integer_overflow() {
    let err =
        run_err("module main;\nfn main() -> i32 { var x: i8 = 127; print(x + 1); return 0; }");
    assert!(err.contains("integer overflow"), "{err}");
}

#[test]
fn runtime_index_out_of_bounds() {
    let err = run_err(
        "module main;\nfn main() -> i32 { let a = [1, 2]; var i: usize = 5; print(a[i]); return 0; }",
    );
    assert!(err.contains("index out of bounds"), "{err}");
}

#[test]
fn runtime_panic_message() {
    let err = run_err("module main;\nfn main() -> i32 { panic(\"boom\"); return 0; }");
    assert!(err.contains("panic: boom"), "{err}");
    assert!(err.contains("NX0604"), "{err}");
}

#[test]
fn deep_recursion_hits_stack_limit() {
    let file = SourceFile::new(
        "test.nx",
        "module main;\nfn f(n: i64) -> i64 { return f(n + 1); }\nfn main() -> i32 { print(f(0)); return 0; }",
    );
    let config = VmConfig {
        max_call_depth: 64,
        ..VmConfig::default()
    };
    match run_source(&file, config) {
        Err(VmError::Runtime(err)) => {
            assert!(err.message.contains("stack overflow"), "{err}");
        }
        other => panic!("expected stack overflow, got {other:?}"),
    }
}

#[test]
fn infinite_loop_hits_instruction_limit() {
    let file = SourceFile::new(
        "test.nx",
        "module main;\nfn main() -> i32 { while true { } return 0; }",
    );
    let config = VmConfig {
        max_instructions: 10_000,
        ..VmConfig::default()
    };
    match run_source(&file, config) {
        Err(VmError::Runtime(err)) => {
            assert!(err.message.contains("instruction limit"), "{err}");
        }
        other => panic!("expected instruction limit, got {other:?}"),
    }
}

#[test]
fn ffi_on_vm_is_rejected_nx0401() {
    let err = run_err(
        "module main;\nextern \"C\" { fn abs(value: i32) -> i32; }\nfn main() -> i32 { unsafe { print(abs(-5)); } return 0; }",
    );
    assert!(err.contains("NX0401"), "{err}");
}

#[test]
fn spawn_and_await_run_on_vm() {
    let (stdout, exit) = run(
        "module main;\ntask fn worker(id: i32) { print(id); }\nfn main() -> i32 { let a = spawn worker(1); await a; return 0; }",
    );
    assert_eq!(stdout, "1\n");
    assert_eq!(exit, 0);
}

#[test]
fn corrupt_module_is_rejected_before_execution() {
    let mut module = compile_source_to_bytecode(&SourceFile::new(
        "hello.nx",
        include_str!("../../../examples/hello.nx"),
    ))
    .expect("compile");
    // Corrupt the entry function into a jump to nowhere.
    let entry = module.entry.expect("entry") as usize;
    let mut code = Vec::new();
    nexa_bytecode::Instruction::Jump(9999).encode(&mut code);
    module.functions[entry].code = code;
    match run_module(&module, VmConfig::default()) {
        Err(VmError::Diagnostics(diags)) => {
            assert!(diags.iter().all(|d| d.code == "NX0603"), "{diags:?}");
        }
        other => panic!("expected verification failure, got {other:?}"),
    }
}

/// Differential parity: programs in the shared subset must produce
/// identical stdout and exit code on the VM and the native backend.
#[test]
fn differential_vm_vs_native() {
    if std::process::Command::new("clang")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping differential test: clang not available");
        return;
    }
    let programs: &[&str] = &[
        include_str!("../../../examples/hello.nx"),
        "module main;\nfn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }\nfn main() -> i32 { print(fib(15)); return 0; }",
        "module main;\nstruct Point { x: i64, y: i64 }\nfn main() -> i32 { var p = Point { x: 1, y: 2 }; p.x += 10; print(p.x + p.y); return 0; }",
        "module main;\nfn main() -> i32 { let a = [10, 20, 30]; var s: i64 = 0; for x in a { s += x; } print(s); for i in 1..=5 { s += i; } print(s); return 0; }",
        "module main;\nfn inc(x: &mut i64) { *x += 1; }\nfn main() -> i32 { var v: i64 = 41; inc(&mut v); print(v); print(1.5 * 2.0); print(true); print('z'); return 3; }",
        "module main;\nfn main() -> i32 { var i: i64 = 0; while i < 5 { print(i * i); i += 1; } return 0; }",
    ];
    for (index, src) in programs.iter().enumerate() {
        let file = SourceFile::new("test.nx", *src);
        let vm_output = run_source(&file, VmConfig::default())
            .unwrap_or_else(|err| panic!("vm program {index}: {err}"));
        let exe = std::env::temp_dir().join(format!("nexa-diff-{}-{index}", std::process::id()));
        let options = nexa_llvm::CompileOptions {
            output: exe.clone(),
            ..Default::default()
        };
        nexa_llvm::compile_source(&file, &options)
            .unwrap_or_else(|err| panic!("native program {index}: {err}"));
        let native = std::process::Command::new(&exe)
            .output()
            .expect("run native");
        let _ = std::fs::remove_file(&exe);
        assert_eq!(
            vm_output.stdout,
            String::from_utf8_lossy(&native.stdout),
            "stdout differs for program {index}"
        );
        assert_eq!(
            vm_output.exit_code,
            native.status.code().unwrap_or(-1),
            "exit code differs for program {index}"
        );
    }
}

#[test]
fn shipped_vm_examples_run() {
    let (stdout, exit) = run(include_str!("../../../examples/vm/fib.nx"));
    assert_eq!(stdout, "610\n");
    assert_eq!(exit, 0);
    let (stdout, exit) = run(include_str!("../../../examples/vm/enum_match.nx"));
    assert_eq!(stdout, "2.5\n60\n");
    assert_eq!(exit, 0);
}

#[test]
fn interpolated_strings_guards_and_stored_ranges() {
    let (stdout, _) = run("module main;\n\
         fn half(x: i64) -> Result<i64, String> {\n\
             if x % 2 != 0 { return Err(\"odd\"); }\n\
             return Ok(x / 2);\n\
         }\n\
         fn compute() -> Result<i64, String> {\n\
             let a = half(20)?;\n\
             let b = half(a)?;\n\
             return Ok(a + b);\n\
         }\n\
         fn main() -> i32 {\n\
             let name = \"Yassin\";\n\
             print(f\"hi {name} {1 + 2} {true} {2.5} {'x'} {{}}\");\n\
             print(name);\n\
             let r = 1..=4;\n\
             var total: i64 = 0;\n\
             for i in r { total += i; }\n\
             print(f\"total={total}\");\n\
             match compute() {\n\
                 Ok(v) if v > 100 => print(\"big\"),\n\
                 Ok(v) => print(f\"compute={v}\"),\n\
                 Err(e) => print(e),\n\
             }\n\
             match half(3) {\n\
                 Ok(v) => print(v),\n\
                 Err(e) => print(f\"err={e}\"),\n\
             }\n\
             return 0;\n\
         }");
    assert_eq!(
        stdout,
        "hi Yassin 3 true 2.5 x {}\nYassin\ntotal=10\ncompute=15\nerr=odd\n"
    );
}

#[test]
fn fused_superinstruction_patterns_preserve_semantics() {
    // Exercises the v1.1.0 prepared-code fusion shapes: local/const
    // binary stores, call/store/jump, branch-on-local, return tails
    // and string binary stores, across nested and recursive calls.
    let (stdout, exit) = run(
        "module main;\n\
         fn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }\n\
         fn classify(n: i64) -> i64 { if n < 0 { return 0 - 1; } if n == 0 { return 0; } return 1; }\n\
         fn greet(name: String) -> String { let msg = \"hi \" + name; return msg; }\n\
         fn main() -> i32 {\n\
             print(fib(20));\n\
             print(classify(0 - 5));\n\
             print(classify(0));\n\
             print(classify(9));\n\
             print(greet(\"nexa\"));\n\
             var total: i64 = 0;\n\
             var i: i64 = 0;\n\
             while i < 100 { i += 1; if i % 2 == 0 { total += i; } }\n\
             print(total);\n\
             let a: i64 = 9223372036854775807;\n\
             print(a - 1);\n\
             print(1 << 62);\n\
             return 0;\n\
         }",
    );
    assert_eq!(
        stdout,
        "6765\n-1\n0\n1\nhi nexa\n2550\n9223372036854775806\n4611686018427387904\n"
    );
    assert_eq!(exit, 0);
}

#[test]
fn fused_integer_overflow_and_shift_still_error() {
    // The 64-bit fast path must report the same overflow errors as
    // the generic i128 path, including left shifts that would wrap
    // in i64.
    let err = run_err(
        "module main;\nfn main() -> i32 { let a: i64 = 9223372036854775807; print(a + 1); return 0; }",
    );
    assert!(err.contains("integer overflow"), "{err}");
    let err = run_err(
        "module main;\nfn main() -> i32 { let a: i64 = 4611686018427387904; print(a << 1); return 0; }",
    );
    assert!(err.contains("integer overflow"), "{err}");
    let err =
        run_err("module main;\nfn main() -> i32 { let a: i64 = 1; print(a << 64); return 0; }");
    assert!(err.contains("shift overflow"), "{err}");
    let err = run_err(
        "module main;\nfn main() -> i32 { let a: i64 = 7; let b: i64 = 0; print(a / b); return 0; }",
    );
    assert!(err.contains("division by zero"), "{err}");
}

#[test]
fn pooled_frames_do_not_alias_escaped_cells() {
    // Closures capturing locals and references into locals must keep
    // observing their own cells after many intervening calls reuse
    // pooled frames.
    let (stdout, _) = run("module main;\n\
         fn make_adder(n: i64) -> fn(i64) -> i64 { return |x| x + n; }\n\
         fn churn(n: i64) -> i64 { if n <= 0 { return 0; } return churn(n - 1) + 1; }\n\
         fn inc(x: &mut i64) { *x += 1; }\n\
         fn main() -> i32 {\n\
             let add5 = make_adder(5);\n\
             let add7 = make_adder(7);\n\
             print(churn(200));\n\
             print(add5(10));\n\
             print(add7(10));\n\
             var v: i64 = 1;\n\
             inc(&mut v);\n\
             print(churn(50));\n\
             inc(&mut v);\n\
             print(v);\n\
             return 0;\n\
         }");
    assert_eq!(stdout, "200\n15\n17\n50\n3\n");
}

#[test]
fn debugger_hook_observes_unfused_instructions() {
    // With a debug hook attached, fusion is disabled: the hook runs
    // before every original instruction and execution is unchanged.
    let file = SourceFile::new(
        "test.nx",
        "module main;\nfn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }\nfn main() -> i32 { print(fib(10)); return 0; }",
    );
    let module = compile_source_to_bytecode(&file).expect("compiles");
    let mut seen = 0usize;
    let mut max_depth = 0usize;
    let mut hook = |location: &nexa_vm::DebugLocation,
                    _inspect: &dyn Fn() -> nexa_vm::DebugSnapshot| {
        seen += 1;
        max_depth = max_depth.max(location.depth);
        nexa_vm::DebugAction::Continue
    };
    let output = nexa_vm::run_module_debug(&module, VmConfig::default(), &mut hook).expect("runs");
    assert_eq!(output.stdout, "55\n");
    // fib(10) executes well over a thousand original instructions;
    // a fused dispatch would report only a few hundred operations.
    assert!(seen > 1000, "hook saw only {seen} instructions");
    assert!(max_depth >= 10, "hook max depth {max_depth}");
}
