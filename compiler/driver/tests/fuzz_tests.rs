//! Deterministic fuzz harness (Milestone 10 security review).
//!
//! Seeded mutations of valid programs and token soup are fed through
//! the full pipeline (load -> check -> bytecode -> VM with tight
//! limits). The invariant under test: the compiler and VM always
//! return diagnostics or a bounded runtime result — never a panic,
//! never a hang. Seeds are fixed so failures reproduce exactly.

use std::path::Path;

use nexa_vm::VmConfig;

/// Tiny deterministic PRNG (xorshift64) so the corpus is stable.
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

const SEEDS: &[&str] = &[
    "module main;\nfn main() -> i32 { print(1 + 2 * 3); return 0; }\n",
    "module main;\nuse std::strings;\nfn main() -> i32 { print(strings::len(&\"héllo\")); return 0; }\n",
    "module main;\nenum Shape { Circle(f64), Empty }\nfn main() -> i32 { let s = Shape::Circle(1.5); match s { Shape::Circle(r) => print(r), Shape::Empty => print(0), } return 0; }\n",
    "module main;\ntask fn w(ch: Channel<i64>) { ch.send(1); ch.close(); }\nfn main() -> i32 { let ch: Channel<i64> = channel(); let h = spawn w(ch.clone()); print(ch.recv()); await h; return 0; }\n",
    "module main;\nresource system { memory: 1 MiB; timeout: 1 seconds; }\nfn main() -> i32 { var v: Vector<i64> = [1, 2, 3]; print(v[0]); return 0; }\n",
    "module main;\nextern \"C\" { fn abs(value: i32) -> i32; }\nfn main() -> i32 { print(unsafe { abs(-1) }); return 0; }\n",
];

const TOKENS: &[&str] = &[
    "module",
    "fn",
    "let",
    "var",
    "if",
    "else",
    "while",
    "match",
    "return",
    "spawn",
    "await",
    "unsafe",
    "extern",
    "\"C\"",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ";",
    ":",
    "::",
    "->",
    "=>",
    "=",
    "==",
    "+",
    "-",
    "*",
    "/",
    "%",
    "<",
    ">",
    "&",
    "&mut",
    "*const",
    "i64",
    "String",
    "main",
    "x",
    "42",
    "1.5",
    "\"text\"",
    "'a'",
    "'a",
    "true",
    "print",
    "Channel<i64>",
    "..",
    "..=",
    "?",
    "struct",
    "enum",
    "resource",
    "MiB",
    "#[repr(C)]",
    "@",
    "\\",
    "\"unterminated",
    "/*",
    "*/",
    "// comment\n",
    "\u{1F600}",
];

fn mutate(rng: &mut Rng, seed: &str) -> String {
    let mut text = seed.to_owned();
    for _ in 0..=rng.below(6) {
        match rng.below(4) {
            0 if !text.is_empty() => {
                // Delete a slice on char boundaries.
                let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
                let start = starts[rng.below(starts.len())];
                let end = starts
                    .iter()
                    .copied()
                    .find(|&i| i > start + rng.below(12))
                    .unwrap_or(text.len());
                text.replace_range(start..end, "");
            }
            1 => {
                let starts: Vec<usize> = text
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain([text.len()])
                    .collect();
                let at = starts[rng.below(starts.len())];
                text.insert_str(at, TOKENS[rng.below(TOKENS.len())]);
            }
            2 if !text.is_empty() => {
                // Truncate.
                let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
                let at = starts[rng.below(starts.len())];
                text.truncate(at);
            }
            _ => {
                // Duplicate a slice.
                if text.len() > 8 {
                    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
                    let start = starts[rng.below(starts.len() / 2)];
                    let end = starts
                        .iter()
                        .copied()
                        .find(|&i| i > start + 4)
                        .unwrap_or(text.len());
                    let slice = text[start..end].to_owned();
                    text.push_str(&slice);
                }
            }
        }
    }
    text
}

fn exercise(source: &str) {
    let loaded = nexa_driver::load_program_str("main.nx", source, Path::new("."), &[]);
    let _ = nexa_driver::check(&loaded);
    if let Ok(module) = nexa_driver::compile_to_bytecode(&loaded) {
        let config = VmConfig {
            max_call_depth: 64,
            max_instructions: 50_000,
            args: Vec::new(),
            stdin: Some(Vec::new()),
        };
        let _ = nexa_vm::run_module(&module, config);
    }
}

#[test]
fn mutated_programs_never_panic_the_pipeline() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..600 {
        let seed = SEEDS[round % SEEDS.len()];
        let source = mutate(&mut rng, seed);
        exercise(&source);
    }
}

#[test]
fn token_soup_never_panics_the_pipeline() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF0);
    for _ in 0..300 {
        let mut source = String::new();
        for _ in 0..rng.below(60) {
            source.push_str(TOKENS[rng.below(TOKENS.len())]);
            source.push(' ');
        }
        exercise(&source);
    }
}

#[test]
fn deeply_nested_input_is_bounded() {
    for depth in [50, 200, 1000, 5000] {
        let source = format!(
            "module main;\nfn main() -> i32 {{ print({}1{}); return 0; }}",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        exercise(&source);
        let source = format!(
            "module main;\nfn main() -> i32 {{ {} return 0; }}",
            "if true { ".repeat(depth / 10 + 1)
        );
        exercise(&source);
    }
}
