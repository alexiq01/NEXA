//! Milestone 8 runtime tests: tasks, channels, cancellation,
//! deadlock detection and resource enforcement on the VM.
//! Scheduling is deterministic (FIFO + virtual sleep clock), so
//! these assert exact output ordering, never wall-clock timing.

use nexa_source::SourceFile;
use nexa_vm::{run_source, VmConfig};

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
fn spawn_yields_and_tasks_interleave() {
    let (stdout, exit) = run(
        "module main;\n\
         task fn worker() { print(\"a1\"); yield_now(); print(\"a2\"); }\n\
         fn main() -> i32 { let h = spawn worker(); print(\"main1\"); yield_now(); print(\"main2\"); await h; return 0; }",
    );
    assert_eq!(stdout, "a1\nmain1\na2\nmain2\n");
    assert_eq!(exit, 0);
}

#[test]
fn await_returns_task_result() {
    let (stdout, _) = run(
        "module main;\n\
         task fn compute(x: i64) -> i64 { return x * 2; }\n\
         fn main() -> i32 { let a = spawn compute(10); let b = spawn compute(11); print(await a + await b); return 0; }",
    );
    assert_eq!(stdout, "42\n");
}

#[test]
fn nested_spawn() {
    let (stdout, _) = run("module main;\n\
         task fn inner() -> i64 { return 20; }\n\
         task fn outer() -> i64 { let h = spawn inner(); return await h + 22; }\n\
         fn main() -> i32 { let h = spawn outer(); print(await h); return 0; }");
    assert_eq!(stdout, "42\n");
}

#[test]
fn task_panic_propagates_to_awaiter_nx0702() {
    let err = run_err(
        "module main;\n\
         task fn boom() -> i64 { panic(\"kaboom\"); return 0; }\n\
         fn main() -> i32 { let h = spawn boom(); print(await h); return 0; }",
    );
    assert!(err.contains("NX0702"), "{err}");
    assert!(err.contains("kaboom"), "{err}");
}

#[test]
fn task_runtime_error_propagates_to_awaiter() {
    let err = run_err(
        "module main;\n\
         task fn div(x: i64) -> i64 { return 100 / x; }\n\
         fn main() -> i32 { let h = spawn div(0); print(await h); return 0; }",
    );
    assert!(err.contains("NX0702"), "{err}");
    assert!(err.contains("division by zero"), "{err}");
}

#[test]
fn cancellation_stops_a_yielding_task() {
    let (stdout, exit) = run(
        "module main;\n\
         task fn ticker() { var i: i64 = 0; while i < 100 { print(i); i += 1; yield_now(); } }\n\
         fn main() -> i32 { let h = spawn ticker(); yield_now(); yield_now(); print(h.cancel()); print(h.is_done()); yield_now(); print(h.is_done()); print(\"done\"); return 0; }",
    );
    // ticker prints 0 (spawn yield), 1, 2 across main's yields, then
    // cancellation lands before it can print 3.
    assert_eq!(stdout, "0\n1\n2\ntrue\nfalse\ntrue\ndone\n");
    assert_eq!(exit, 0);
}

#[test]
fn await_cancelled_task_is_nx0703() {
    let err = run_err(
        "module main;\n\
         task fn sleeper() -> i64 { sleep_ms(1000); return 1; }\n\
         fn main() -> i32 { let h = spawn sleeper(); print(h.cancel()); print(await h); return 0; }",
    );
    assert!(err.contains("NX0703"), "{err}");
}

#[test]
fn channel_producer_consumer() {
    let (stdout, _) = run(
        "module main;\n\
         task fn producer(ch: Channel<i64>) { var i: i64 = 1; while i <= 3 { ch.send(i * 10); i += 1; } ch.close(); }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); let h = spawn producer(ch.clone()); var sum: i64 = 0; var n: i64 = 0; while n < 3 { sum += ch.recv(); n += 1; } await h; print(sum); return 0; }",
    );
    assert_eq!(stdout, "60\n");
}

#[test]
fn bounded_channel_blocks_sender_until_recv() {
    let (stdout, _) = run(
        "module main;\n\
         task fn producer(ch: Channel<i64>) { print(\"p1\"); ch.send(1); print(\"p2\"); ch.send(2); print(\"p3\"); }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel_bounded(1); let h = spawn producer(ch.clone()); yield_now(); print(ch.recv()); print(ch.recv()); await h; return 0; }",
    );
    // Capacity 1: p2 prints after first send queued; second send
    // blocks until main receives.
    assert_eq!(stdout, "p1\np2\n1\np3\n2\n");
}

#[test]
fn channel_close_semantics() {
    let (stdout, _) = run(
        "module main;\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); print(ch.send(7)); ch.close(); print(ch.send(8)); print(ch.recv()); return 0; }",
    );
    assert_eq!(stdout, "true\nfalse\n7\n");
    let err = run_err(
        "module main;\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); ch.close(); print(ch.recv()); return 0; }",
    );
    assert!(err.contains("NX0705"), "{err}");
}

#[test]
fn deadlock_is_diagnosed_not_a_hang() {
    let err = run_err(
        "module main;\n\
         task fn waiter(ch: Channel<i64>) -> i64 { return ch.recv(); }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); let h = spawn waiter(ch.clone()); print(ch.recv() + await h); return 0; }",
    );
    assert!(err.contains("NX0704"), "{err}");
    assert!(err.contains("deadlock"), "{err}");
}

#[test]
fn sleep_uses_virtual_clock_ordering() {
    let (stdout, _) = run(
        "module main;\n\
         task fn slow() { sleep_ms(50); print(\"slow\"); }\n\
         fn main() -> i32 { let h = spawn slow(); sleep_ms(10); print(\"fast\"); await h; return 0; }",
    );
    assert_eq!(stdout, "fast\nslow\n");
}

#[test]
fn main_return_abandons_pending_tasks() {
    let (stdout, exit) = run("module main;\n\
         task fn late() { sleep_ms(10000); print(\"late\"); }\n\
         fn main() -> i32 { let h = spawn late(); print(h.is_done()); return 7; }");
    assert_eq!(stdout, "false\n");
    assert_eq!(exit, 7);
}

#[test]
fn many_tasks_sum_through_channel() {
    let (stdout, _) = run(
        "module main;\n\
         task fn worker(ch: Channel<i64>, value: i64) { ch.send(value); }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); var i: i64 = 1; while i <= 5 { let h = spawn worker(ch.clone(), i); await h; i += 1; } var sum: i64 = 0; var n: i64 = 0; while n < 5 { sum += ch.recv(); n += 1; } print(sum); return 0; }",
    );
    assert_eq!(stdout, "15\n");
}

#[test]
fn resource_timeout_virtual_clock_nx0701() {
    let err = run_err(
        "module main;\n\
         resource system { timeout: 10 milliseconds; }\n\
         fn main() -> i32 { sleep_ms(50); print(\"unreachable\"); return 0; }",
    );
    assert!(err.contains("NX0701"), "{err}");
    assert!(err.contains("timeout"), "{err}");
}

#[test]
fn resource_timeout_wall_clock_nx0701() {
    let err = run_err(
        "module main;\n\
         resource system { timeout: 1 milliseconds; }\n\
         fn main() -> i32 { var i: i64 = 0; while true { i += 1; } return 0; }",
    );
    assert!(err.contains("NX0701"), "{err}");
}

#[test]
fn resource_memory_limit_nx0701() {
    let err = run_err(
        "module main;\n\
         resource system { memory: 1 KiB; }\n\
         fn main() -> i32 { var i: i64 = 0; var total: i64 = 0; while i < 100 { let a = [1, 2, 3, 4, 5, 6, 7, 8]; total += a[0]; i += 1; } print(total); return 0; }",
    );
    assert!(err.contains("NX0701"), "{err}");
    assert!(err.contains("memory"), "{err}");
}

#[test]
fn resource_contract_within_limits_runs_and_reports() {
    let file = SourceFile::new(
        "test.nx",
        "module main;\n\
         resource system { memory: 256 MiB; cpu: 2 cores; timeout: 10 seconds; }\n\
         fn main() -> i32 { print(300); return 0; }",
    );
    let output = run_source(&file, VmConfig::default()).expect("run");
    assert_eq!(output.stdout, "300\n");
    assert_eq!(output.resources.declared.cpu_cores, Some(2));
    let report = output.resources.enforcement.join("\n");
    assert!(report.contains("timeout: enforced"), "{report}");
    assert!(report.contains("memory: enforced"), "{report}");
    assert!(report.contains("cpu: declared 2"), "{report}");
    assert!(report.contains("not enforced"), "{report}");
}

#[test]
fn resource_cpu_instruction_budget_nx0701() {
    // Main alone burns through a tiny per-task budget.
    let err = run_err(
        "module main;\n\
         resource system { cpu: 1000 instructions; }\n\
         fn main() -> i32 { var i: i64 = 0; while true { i += 1; } return 0; }",
    );
    assert!(err.contains("NX0701"), "{err}");
    assert!(err.contains("cpu instruction budget 1000"), "{err}");
}

#[test]
fn resource_cpu_instruction_budget_is_per_task() {
    // The budget is per task, not global: main stays far under it,
    // the spawned task exceeds it, and the failure surfaces at the
    // await point as NX0702 carrying the NX0701 budget message.
    let err = run_err(
        "module main;\n\
         resource system { cpu: 2 cores; cpu: 5000 instructions; }\n\
         task fn spin() -> i64 { var i: i64 = 0; while true { i += 1; } return i; }\n\
         fn main() -> i32 { let h = spawn spin(); print(await h); return 0; }",
    );
    assert!(err.contains("NX0702"), "{err}");
    assert!(err.contains("cpu instruction budget 5000"), "{err}");
}

#[test]
fn resource_cpu_instruction_budget_within_limit_reports_enforced() {
    let file = SourceFile::new(
        "test.nx",
        "module main;\n\
         resource system { cpu: 2 cores; cpu: 1000000 instructions; }\n\
         fn main() -> i32 { print(300); return 0; }",
    );
    let output = run_source(&file, VmConfig::default()).expect("run");
    assert_eq!(output.stdout, "300\n");
    assert_eq!(output.resources.declared.cpu_cores, Some(2));
    assert_eq!(output.resources.declared.cpu_instructions, Some(1_000_000));
    let report = output.resources.enforcement.join("\n");
    assert!(report.contains("cpu: declared 2"), "{report}");
    assert!(
        report.contains("cpu: enforced (per-task instruction budget"),
        "{report}"
    );
}

#[test]
fn channel_type_errors_are_semantic() {
    let err = run_err(
        "module main;\n\
         fn main() -> i32 { let ch = channel(); return 0; }",
    );
    assert!(
        err.contains("cannot infer the channel element type"),
        "{err}"
    );
    let err = run_err(
        "module main;\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); ch.send(\"no\"); return 0; }",
    );
    assert!(err.contains("channel element type is i64"), "{err}");
    let err = run_err(
        "module main;\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); ch.frobnicate(); return 0; }",
    );
    assert!(err.contains("NX0212"), "{err}");
}

#[test]
fn shipped_runtime_examples_run() {
    let (stdout, exit) = run(include_str!("../../../examples/runtime/workers.nx"));
    assert_eq!(stdout, "worker 1\nworker 2\n42\n");
    assert_eq!(exit, 0);
    let (stdout, exit) = run(include_str!(
        "../../../examples/runtime/channel_pipeline.nx"
    ));
    assert_eq!(stdout, "60\n");
    assert_eq!(exit, 0);
    let (stdout, exit) = run(include_str!("../../../examples/runtime/resource_limit.nx"));
    assert_eq!(stdout, "300\n");
    assert_eq!(exit, 0);
}
