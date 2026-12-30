//! Milestone 8 native runtime integration tests: NEXA programs using
//! tasks/channels/resources are compiled through the LLVM backend
//! (which links `runtime/native/nexa_runtime.c`) and executed.
//! Assertions use await-joined deterministic output, never timing
//! races; sleeps are short and only order events.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use nexa_llvm::{compile_source, CompileOptions};
use nexa_source::SourceFile;

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn have_clang() -> bool {
    // Runs on Windows too: the runtime has a Win32 shim (SRWLOCK /
    // CONDITION_VARIABLE / CreateThread / Winsock2). This suite is
    // the Windows smoke test for it.
    let ok = Command::new("clang")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipping: clang not available");
    }
    ok
}

fn compile_and_run(source: &str) -> (String, String, i32) {
    compile_and_run_env(source, &[])
}

fn compile_and_run_env(source: &str, env: &[(&str, &str)]) -> (String, String, i32) {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf =
        std::env::temp_dir().join(format!("nexa-runtime-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let exe = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let file = SourceFile::new("main.nx", source);
    let options = CompileOptions {
        output: exe.clone(),
        ..Default::default()
    };
    compile_source(&file, &options)
        .unwrap_or_else(|err| panic!("compile failed: {err}\nsource:\n{source}"));
    let output = Command::new(&exe)
        .envs(env.iter().copied())
        .output()
        .expect("run program");
    let _ = std::fs::remove_dir_all(&dir);
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// Run with `NEXA_ALLOC_STATS=1` and assert the live-allocation
/// count returns to the zero baseline at exit: the leak check for
/// the cleanup-stack unwind paths. A double free would typically
/// crash or corrupt the count instead of reaching this assertion.
fn compile_and_run_no_leaks(source: &str) -> (String, String, i32) {
    let (stdout, stderr, exit) = compile_and_run_env(source, &[("NEXA_ALLOC_STATS", "1")]);
    assert_eq!(exit, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stderr.contains("nexa-alloc-stats: live=0 "),
        "leaked native allocations: {stderr}\nstdout: {stdout}"
    );
    (stdout, stderr, exit)
}

#[test]
fn native_spawn_await_result() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(
        "module main;\n\
         task fn compute(x: i64) -> i64 { return x * 2; }\n\
         fn main() -> i32 { let a = spawn compute(10); let b = spawn compute(11); print(await a + await b); return 0; }",
    );
    assert_eq!(stdout, "42\n");
    assert_eq!(exit, 0);
}

#[test]
fn native_channel_producer_consumer() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(include_str!(
        "../../../examples/runtime/channel_pipeline.nx"
    ));
    assert_eq!(stdout, "60\n");
    assert_eq!(exit, 0);
}

#[test]
fn native_workers_example() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(include_str!("../../../examples/runtime/workers.nx"));
    // Worker print order is thread-scheduled; the sum is exact.
    assert!(stdout.contains("worker 1\n"), "{stdout}");
    assert!(stdout.contains("worker 2\n"), "{stdout}");
    assert!(stdout.ends_with("42\n"), "{stdout}");
    assert_eq!(exit, 0);
}

#[test]
fn native_sleep_and_yield() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(
        "module main;\n\
         task fn slow() -> i64 { sleep_ms(30); return 5; }\n\
         fn main() -> i32 { let h = spawn slow(); yield_now(); print(await h); return 0; }",
    );
    assert_eq!(stdout, "5\n");
    assert_eq!(exit, 0);
}

#[test]
fn native_cancellation_observed_at_sleep() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(
        "module main;\n\
         task fn ticker(ch: Channel<i64>) { var i: i64 = 0; while i < 100 { ch.send(i); i += 1; sleep_ms(5); } }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel(); let h = spawn ticker(ch.clone()); print(ch.recv()); print(h.cancel()); sleep_ms(30); print(h.is_done()); print(\"done\"); return 0; }",
    );
    assert_eq!(stdout, "0\ntrue\ntrue\ndone\n");
    assert_eq!(exit, 0);
}

#[test]
fn native_task_panic_reported_at_await() {
    if !have_clang() {
        return;
    }
    let (_, stderr, exit) = compile_and_run(
        "module main;\n\
         task fn boom() -> i64 { panic(\"kaboom\"); return 0; }\n\
         fn main() -> i32 { let h = spawn boom(); print(await h); return 0; }",
    );
    assert!(stderr.contains("NX0702"), "{stderr}");
    assert!(stderr.contains("kaboom"), "{stderr}");
    assert_eq!(exit, 101);
}

#[test]
fn native_resource_timeout_watchdog() {
    if !have_clang() {
        return;
    }
    let (_, stderr, exit) = compile_and_run(
        "module main;\n\
         resource system { timeout: 100 milliseconds; }\n\
         fn main() -> i32 { sleep_ms(5000); print(\"unreachable\"); return 0; }",
    );
    assert!(stderr.contains("NX0701"), "{stderr}");
    assert_eq!(exit, 124);
}

#[test]
fn native_resource_contract_within_limits() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) =
        compile_and_run(include_str!("../../../examples/runtime/resource_limit.nx"));
    assert_eq!(stdout, "300\n");
    assert_eq!(exit, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn native_memory_limit_via_setrlimit() {
    if !have_clang() {
        return;
    }
    // 256 MiB address-space limit; a 512 MiB malloc must fail (null).
    // The pointer escapes into mlock so clang -O2 cannot eliminate the
    // allocation as dead and fold is_null to false.
    let (stdout, _, exit) = compile_and_run(
        "module main;\n\
         resource system { memory: 256 MiB; }\n\
         extern \"C\" { fn malloc(size: u64) -> *mut u8; fn mlock(p: *mut u8, n: u64) -> i32; }\n\
         fn main() -> i32 { unsafe { let p = malloc(536870912); if !is_null(p) { print(mlock(p, 4096)); } print(is_null(p)); } return 0; }",
    );
    assert_eq!(stdout, "true\n");
    assert_eq!(exit, 0);
}

#[test]
fn native_bounded_channel_and_close() {
    if !have_clang() {
        return;
    }
    let (stdout, _, exit) = compile_and_run(
        "module main;\n\
         task fn producer(ch: Channel<i64>) { ch.send(1); ch.send(2); ch.close(); }\n\
         fn main() -> i32 { let ch: Channel<i64> = channel_bounded(1); let h = spawn producer(ch.clone()); print(ch.recv() + ch.recv()); await h; print(ch.send(3)); return 0; }",
    );
    assert_eq!(stdout, "3\nfalse\n");
    assert_eq!(exit, 0);
}

#[test]
fn huge_bounded_channel_fails_cleanly_not_heap_corruption() {
    // Regression (Milestone 10 security review): capacity * elem_size
    // overflowed size_t in nexa_channel_new, under-allocating the slot
    // buffer. It must now exit 124 with NX0701 instead of corrupting
    // the heap or crashing with a signal.
    if !have_clang() {
        return;
    }
    let (_stdout, stderr, exit) = compile_and_run(
        "module main;\n\
         fn main() -> i32 { let ch: Channel<i64> = channel_bounded(4611686018427387904); ch.send(1); print(ch.recv()); return 0; }",
    );
    assert_eq!(exit, 124, "stderr: {stderr}");
    assert!(stderr.contains("NX0701"), "stderr: {stderr}");
}

/// Owning locals live across a checkpoint (aggregate, vector of
/// strings, `Option`, closure environment, channel with a queued
/// element plus a clone, and a nested task handle) must be dropped
/// by the cleanup stack when the task is cancelled, and likewise
/// when a nested call panics. Repeated 25x each so a per-unwind
/// leak cannot hide in the baseline; handles are dropped without
/// awaiting (awaiting a cancelled/panicked task exits the process).
#[test]
fn native_cancel_and_panic_drop_owning_locals_repeatedly() {
    if !have_clang() {
        return;
    }
    let (stdout, _, _) = compile_and_run_no_leaks(
        "module main;\n\
         struct Bag { name: String, items: Vector<String> }\n\
         task fn inner() -> String { sleep_ms(30); return \"in\" + \"ner\"; }\n\
         fn deep(seed: String) -> i64 {\n\
             let bag = Bag { name: seed + \"-deep\", items: [\"a\" + seed, \"b\" + seed] };\n\
             let captured = seed + \"-cap\";\n\
             let f = || captured + \"!\";\n\
             print(bag.items[0]);\n\
             panic(f());\n\
             return 1;\n\
         }\n\
         task fn sleeper(seed: String) -> i64 {\n\
             let bag = Bag { name: seed + \"-bag\", items: [\"a\" + seed, \"b\" + seed] };\n\
             let opt: Option<String> = Some(bag.name + \"-opt\");\n\
             let captured = seed + \"-cap\";\n\
             let f = || captured + \"!\";\n\
             let ch: Channel<String> = channel();\n\
             let clone = ch.clone();\n\
             ch.send(seed + \"-queued\");\n\
             let handle = spawn inner();\n\
             sleep_ms(1000);\n\
             print(f());\n\
             return 1;\n\
         }\n\
         task fn panicker(seed: String) -> i64 {\n\
             let bag = Bag { name: seed + \"-bag\", items: [\"a\" + seed] };\n\
             print(bag.name);\n\
             return deep(seed);\n\
         }\n\
         fn main() -> i32 {\n\
             var i: i64 = 0;\n\
             while i < 25 {\n\
                 let h = spawn sleeper(\"seed\" + \"x\");\n\
                 sleep_ms(2);\n\
                 h.cancel();\n\
                 while !h.is_done() { sleep_ms(1); }\n\
                 i += 1;\n\
             }\n\
             var j: i64 = 0;\n\
             while j < 25 {\n\
                 let h = spawn panicker(\"seed\" + \"y\");\n\
                 while !h.is_done() { sleep_ms(1); }\n\
                 j += 1;\n\
             }\n\
             sleep_ms(200);\n\
             print(\"done\");\n\
             return 0;\n\
         }",
    );
    assert!(stdout.ends_with("done\n"), "{stdout}");
}

/// Cancellation while blocked in a bounded channel send: the value
/// in the send slot was moved out of its local and not yet queued,
/// so only the cleanup-stack registration can drop it.
#[test]
fn native_cancel_blocked_channel_send_drops_value() {
    if !have_clang() {
        return;
    }
    let (stdout, _, _) = compile_and_run_no_leaks(
        "module main;\n\
         task fn sender(ch: Channel<String>, value: String) -> bool {\n\
             return ch.send(value);\n\
         }\n\
         fn main() -> i32 {\n\
             var i: i64 = 0;\n\
             while i < 25 {\n\
                 let ch: Channel<String> = channel_bounded(1);\n\
                 ch.send(\"first\" + \"x\");\n\
                 let h = spawn sender(ch.clone(), \"second\" + \"y\");\n\
                 sleep_ms(10);\n\
                 h.cancel();\n\
                 while !h.is_done() { sleep_ms(1); }\n\
                 print(ch.recv());\n\
                 i += 1;\n\
             }\n\
             print(\"done\");\n\
             return 0;\n\
         }",
    );
    assert!(stdout.ends_with("done\n"), "{stdout}");
    assert_eq!(stdout.matches("firstx\n").count(), 25, "{stdout}");
}

/// A panic while evaluating a later spawn argument / aggregate
/// field / call argument must drop the owning values already moved
/// into the argument block / aggregate / call, not leak them.
#[test]
fn native_panic_during_argument_evaluation_drops_moved_values() {
    if !have_clang() {
        return;
    }
    let (stdout, _, _) = compile_and_run_no_leaks(
        "module main;\n\
         struct Pair { a: String, b: char }\n\
         task fn pair_task(a: String, b: char) -> i64 { return 1; }\n\
         fn take(a: String, b: char) -> i64 { return 1; }\n\
         task fn bad_spawn() -> i64 {\n\
             let s = \"x\" + \"y\";\n\
             let t = \"abc\";\n\
             let h = spawn pair_task(s, t[100]);\n\
             return 1;\n\
         }\n\
         task fn bad_aggregate() -> i64 {\n\
             let s = \"x\" + \"y\";\n\
             let t = \"abc\";\n\
             let p = Pair { a: s, b: t[100] };\n\
             print(p.a);\n\
             return 1;\n\
         }\n\
         task fn bad_call() -> i64 {\n\
             let s = \"x\" + \"y\";\n\
             let t = \"abc\";\n\
             return take(s, t[100]);\n\
         }\n\
         fn main() -> i32 {\n\
             var i: i64 = 0;\n\
             while i < 25 {\n\
                 let a = spawn bad_spawn();\n\
                 while !a.is_done() { sleep_ms(1); }\n\
                 let b = spawn bad_aggregate();\n\
                 while !b.is_done() { sleep_ms(1); }\n\
                 let c = spawn bad_call();\n\
                 while !c.is_done() { sleep_ms(1); }\n\
                 i += 1;\n\
             }\n\
             print(\"done\");\n\
             return 0;\n\
         }",
    );
    assert_eq!(stdout, "done\n");
}

/// Normal paths must not double-drop now that frames register and
/// unregister: returns of owning aggregates, moves into vectors /
/// channels / closures, break/continue with owning locals in the
/// loop, reassignment, and awaited owning results, repeated so a
/// double free or leak shows up in the allocation baseline.
#[test]
fn native_cleanup_stack_normal_paths_no_double_drop() {
    if !have_clang() {
        return;
    }
    let (stdout, _, _) = compile_and_run_no_leaks(
        "module main;\n\
         struct Bag { name: String, items: Vector<String> }\n\
         fn make(seed: String) -> Bag {\n\
             return Bag { name: seed + \"-bag\", items: [\"a\" + seed, \"b\" + seed] };\n\
         }\n\
         task fn produce(seed: String) -> String { return seed + \"-result\"; }\n\
         fn main() -> i32 {\n\
             var total: i64 = 0;\n\
             var i: i64 = 0;\n\
             while i < 50 {\n\
                 var bag = make(\"seed\" + \"x\");\n\
                 bag = make(\"seed\" + \"y\");\n\
                 var bags: Vector<Bag> = [bag];\n\
                 let captured = \"cap\" + \"tured\";\n\
                 let f = || captured + \"!\";\n\
                 print(f());\n\
                 let ch: Channel<String> = channel();\n\
                 ch.send(\"queued\" + \"z\");\n\
                 print(ch.recv());\n\
                 let h = spawn produce(\"task\" + \"w\");\n\
                 print(await h);\n\
                 var j: i64 = 0;\n\
                 while j < 10 {\n\
                     let tmp = \"tmp\" + \"v\";\n\
                     j += 1;\n\
                     if j == 3 { continue; }\n\
                     if j == 5 { print(tmp); break; }\n\
                 }\n\
                 print(bags[0].name);\n\
                 total += 1;\n\
                 i += 1;\n\
             }\n\
             print(total);\n\
             print(\"done\");\n\
             return 0;\n\
         }",
    );
    assert!(stdout.ends_with("done\n"), "{stdout}");
}
