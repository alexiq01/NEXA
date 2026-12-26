//! Deterministic bytecode corruption fuzz (Milestone 10).
//!
//! Valid modules are encoded, mutated byte-wise, then decoded,
//! verified and (when verification passes) executed with tight
//! limits. Invariant: structured errors only, never a host panic
//! or hang.

use nexa_bytecode::Module;
use nexa_source::SourceFile;
use nexa_vm::VmConfig;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
}

fn valid_bytes() -> Vec<u8> {
    let file = SourceFile::new(
        "main.nx",
        "module main;\nfn main() -> i32 { var s: i64 = 0; var i: i64 = 0; \
         while i < 10 { s += i * 2; i += 1; } print(s); return 0; }",
    );
    let module = nexa_vm::compile_source_to_bytecode(&file).expect("valid program compiles");
    module.encode()
}

#[test]
fn corrupted_bytecode_never_panics() {
    let original = valid_bytes();
    let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
    for _ in 0..800 {
        let mut bytes = original.clone();
        for _ in 0..=rng.below(8) {
            match rng.below(3) {
                0 if !bytes.is_empty() => {
                    let at = rng.below(bytes.len());
                    bytes[at] = u8::try_from(rng.next() % 256).unwrap();
                }
                1 if !bytes.is_empty() => {
                    let at = rng.below(bytes.len());
                    bytes.truncate(at);
                }
                _ => {
                    let at = rng.below(bytes.len() + 1);
                    bytes.insert(at, u8::try_from(rng.next() % 256).unwrap());
                }
            }
        }
        if let Ok(module) = Module::decode(&bytes) {
            let config = VmConfig {
                max_call_depth: 32,
                max_instructions: 20_000,
                args: Vec::new(),
                stdin: Some(Vec::new()),
            };
            // run_module verifies first; either outcome is fine.
            let _ = nexa_vm::run_module(&module, config);
        }
    }
}

#[test]
fn random_garbage_is_rejected() {
    let mut rng = Rng(42);
    for _ in 0..200 {
        let len = rng.below(256);
        let bytes: Vec<u8> = (0..len)
            .map(|_| u8::try_from(rng.next() % 256).unwrap())
            .collect();
        if let Ok(module) = Module::decode(&bytes) {
            let config = VmConfig {
                max_call_depth: 8,
                max_instructions: 1_000,
                args: Vec::new(),
                stdin: Some(Vec::new()),
            };
            let _ = nexa_vm::run_module(&module, config);
        }
    }
}
