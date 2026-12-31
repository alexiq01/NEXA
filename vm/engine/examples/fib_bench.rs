//! Reproducible VM fib benchmark (v1.1.0 workstream A).
//!
//! Compiles the same program as `benchmarks/nexa/fib.nx` once, then
//! times repeated `run_module` calls in-process (so each timed run
//! includes bytecode verification and any per-run VM preparation,
//! matching `nexac bench`, but excludes process startup and source
//! compilation). Prints median/min/mean/max over the timed runs
//! after one warmup run, and verifies the output on every run.
//!
//! Usage: `cargo run --release -p nexa-vm --example fib_bench -- [runs] [--dump]`

use nexa_source::SourceFile;
use nexa_vm::{compile_source_to_bytecode, run_module, VmConfig};
use std::time::Instant;

const FIB: &str = "module main;\nfn fib(n: i64) -> i64 {\n    if n < 2 { return n; }\n    return fib(n - 1) + fib(n - 2);\n}\nfn main() -> i32 { print(fib(25)); return 0; }\n";

fn main() {
    let mut runs = 15usize;
    let mut dump = false;
    for arg in std::env::args().skip(1) {
        if arg == "--dump" {
            dump = true;
        } else if let Ok(n) = arg.parse::<usize>() {
            runs = n.max(1);
        }
    }
    let file = SourceFile::new("fib.nx", FIB);
    let module = compile_source_to_bytecode(&file).expect("fib compiles");
    if dump {
        for (index, func) in module.functions.iter().enumerate() {
            println!(
                "fn {index} {} arity={} locals={} max_stack={} code={}B",
                func.name,
                func.arity,
                func.locals,
                func.max_stack,
                func.code.len()
            );
            let mut pc = 0usize;
            while pc < func.code.len() {
                let (instr, len) =
                    nexa_bytecode::Instruction::decode(&func.code, pc).expect("valid code");
                println!("  {pc:4} {instr:?}");
                pc += len;
            }
        }
        println!("constants: {:?}", module.constants);
    }
    let config = VmConfig {
        stdin: Some(Vec::new()),
        ..VmConfig::default()
    };
    let run_once = || {
        let output = run_module(&module, config.clone()).expect("fib runs");
        assert_eq!(output.stdout, "75025\n");
        assert_eq!(output.exit_code, 0);
    };
    run_once(); // warmup, untimed
    let mut times_ms: Vec<f64> = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        run_once();
        times_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    times_ms.sort_by(f64::total_cmp);
    let median = if runs % 2 == 1 {
        times_ms[runs / 2]
    } else {
        (times_ms[runs / 2 - 1] + times_ms[runs / 2]) / 2.0
    };
    #[allow(clippy::cast_precision_loss)]
    let mean = times_ms.iter().sum::<f64>() / runs as f64;
    println!("fib(25) VM: {runs} runs (1 warmup, output verified)");
    println!("  min:    {:.3} ms", times_ms[0]);
    println!("  median: {median:.3} ms");
    println!("  mean:   {mean:.3} ms");
    println!("  max:    {:.3} ms", times_ms[runs - 1]);
}
