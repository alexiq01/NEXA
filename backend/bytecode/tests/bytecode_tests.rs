use nexa_bytecode::{
    compile_mir, verify, AggregateKind, BinOp, Constant, Function, Instruction, Module, TypeTag,
    UnOp, VecOp,
};
use nexa_source::SourceFile;

fn compile(src: &str) -> Module {
    let file = SourceFile::new("test.nx", src);
    let pipeline = nexa_mir::check_source(&file);
    assert!(
        pipeline.diagnostics.is_empty(),
        "frontend: {:?}",
        pipeline.diagnostics
    );
    compile_mir(pipeline.mir.as_ref().expect("mir"), &file).expect("bytecode")
}

fn module_with_code(code: Vec<u8>, max_stack: u16) -> Module {
    Module {
        name: "main".to_owned(),
        constants: vec![Constant::Str("Point".to_owned())],
        functions: vec![Function {
            name: "main".to_owned(),
            is_task: false,
            arity: 0,
            locals: 2,
            max_stack,
            code,
            lines: Vec::new(),
        }],
        entry: Some(0),
        resources: nexa_runtime::ResourceContract::default(),
    }
}

fn encode_all(instructions: &[Instruction]) -> Vec<u8> {
    let mut code = Vec::new();
    for instr in instructions {
        instr.encode(&mut code);
    }
    code
}

#[test]
fn hello_compiles_verifies_and_roundtrips() {
    let module = compile(include_str!("../../../examples/hello.nx"));
    assert_eq!(module.name, "main");
    assert!(module.entry.is_some());
    verify(&module).expect("verify");
    let bytes = module.encode();
    assert_eq!(&bytes[0..4], b"NXBC");
    let decoded = Module::decode(&bytes).expect("decode");
    assert_eq!(decoded, module);
    verify(&decoded).expect("verify decoded");
    let text = module.disassemble();
    assert!(text.contains("fn main"), "{text}");
    assert!(text.contains("Print"), "{text}");
    assert!(text.contains("[entry]"), "{text}");
}

#[test]
fn instruction_encode_decode_roundtrip() {
    let instructions = vec![
        Instruction::Const(3),
        Instruction::LoadLocal(1),
        Instruction::MoveLocal(2),
        Instruction::StoreLocal(0),
        Instruction::Pop,
        Instruction::Dup,
        Instruction::DeepClone,
        Instruction::LocalRef(1),
        Instruction::FieldRef(0),
        Instruction::IndexRef,
        Instruction::DerefRef,
        Instruction::DowncastRef(1),
        Instruction::LoadRef,
        Instruction::StoreRef,
        Instruction::GetField(2),
        Instruction::IndexValue,
        Instruction::Len,
        Instruction::Discriminant,
        Instruction::IterElement,
        Instruction::Binary(BinOp::Add, TypeTag::Int(nexa_semantic::IntTy::I64)),
        Instruction::Unary(UnOp::Neg, TypeTag::Float(nexa_semantic::FloatTy::F64)),
        Instruction::Cast(
            TypeTag::Int(nexa_semantic::IntTy::I32),
            TypeTag::Float(nexa_semantic::FloatTy::F32),
        ),
        Instruction::Jump(10),
        Instruction::JumpIfTrue(20),
        Instruction::JumpIfFalse(30),
        Instruction::Call(1, 2),
        Instruction::CallIndirect(1),
        Instruction::Return,
        Instruction::MakeAggregate {
            kind: AggregateKind::Variant,
            name_const: 0,
            variant: 1,
            count: 2,
        },
        Instruction::Print(TypeTag::Str),
        Instruction::Panic,
        Instruction::Trap,
        Instruction::MakeClosure {
            func: 1,
            captures: 2,
            recursive: None,
        },
        Instruction::FnToClosure,
        Instruction::VectorOp(VecOp::Push, 2),
        Instruction::VectorOp(VecOp::Swap, 3),
        // Format v5 structured-concurrency timeouts.
        Instruction::ChannelTryRecv,
        Instruction::ChannelRecvTimeout,
        Instruction::TaskAwaitTimeout,
    ];
    let code = encode_all(&instructions);
    let mut offset = 0;
    for expected in &instructions {
        let (decoded, len) = Instruction::decode(&code, offset).expect("decode");
        assert_eq!(&decoded, expected);
        offset += len;
    }
    assert_eq!(offset, code.len());
}

#[test]
fn decode_rejects_bad_magic_version_truncation_and_trailing() {
    let module = compile(include_str!("../../../examples/hello.nx"));
    let bytes = module.encode();

    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert_eq!(Module::decode(&bad_magic).unwrap_err().code, "NX0602");

    let mut bad_version = bytes.clone();
    bad_version[4] = 99;
    assert_eq!(Module::decode(&bad_version).unwrap_err().code, "NX0602");

    for cut in [0, 3, 10, bytes.len() / 2, bytes.len() - 1] {
        assert_eq!(
            Module::decode(&bytes[..cut]).unwrap_err().code,
            "NX0602",
            "cut {cut}"
        );
    }

    let mut trailing = bytes;
    trailing.push(0);
    assert_eq!(Module::decode(&trailing).unwrap_err().code, "NX0602");
}

#[test]
fn decode_rejects_corrupted_counts() {
    // A constant count claiming a billion entries must not allocate.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"NXBC");
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(b"main");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Module::decode(&bytes).unwrap_err().code, "NX0602");
}

#[test]
fn verifier_rejects_jump_out_of_range() {
    let code = encode_all(&[Instruction::Jump(9999)]);
    let errors = verify(&module_with_code(code, 4)).unwrap_err();
    assert!(errors.iter().all(|d| d.code == "NX0603"), "{errors:?}");
}

#[test]
fn verifier_rejects_jump_into_instruction_middle() {
    // Const is 5 bytes; jumping to offset 2 lands inside it.
    let code = encode_all(&[
        Instruction::Const(0),
        Instruction::Pop,
        Instruction::Jump(2),
    ]);
    let errors = verify(&module_with_code(code, 4)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("boundary")),
        "{errors:?}"
    );
}

#[test]
fn verifier_rejects_stack_underflow() {
    let code = encode_all(&[Instruction::Pop, Instruction::Trap]);
    let errors = verify(&module_with_code(code, 4)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("underflow")),
        "{errors:?}"
    );
}

#[test]
fn verifier_rejects_inconsistent_join_depth() {
    // One path reaches offset of Trap with depth 1, the other with 0.
    let mut code = Vec::new();
    Instruction::Const(0).encode(&mut code); // 0: push (depth 1)
                                             // JumpIfFalse pops the constant; fallthrough depth 0, target depth 0.
                                             // Instead: Dup then conditional jump leaves depth 1 on one path.
    let mut code = Vec::new();
    Instruction::Const(0).encode(&mut code); // 0..5 depth 1
    Instruction::Dup.encode(&mut code); // 5 depth 2
    let jump_at = code.len();
    Instruction::JumpIfFalse(0).encode(&mut code); // 6..11 pops -> depth 1 both paths
    Instruction::Pop.encode(&mut code); // 11 depth 0
    let trap_at = code.len();
    Instruction::Trap.encode(&mut code); // 12
                                         // Patch jump target to the Trap: arrives with depth 1 vs fallthrough 0.
    code[jump_at + 1..jump_at + 5]
        .copy_from_slice(&u32::try_from(trap_at).unwrap_or(0).to_le_bytes());
    let errors = verify(&module_with_code(code, 8)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("inconsistent")),
        "{errors:?}"
    );
}

#[test]
fn verifier_rejects_bad_indices_and_arity() {
    let code = encode_all(&[
        Instruction::Const(42),
        Instruction::Pop,
        Instruction::LoadLocal(9),
        Instruction::Pop,
        Instruction::Call(0, 3),
        Instruction::Pop,
        Instruction::Trap,
    ]);
    let errors = verify(&module_with_code(code, 8)).unwrap_err();
    assert!(errors.len() >= 3, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == "NX0603"));
}

#[test]
fn verifier_rejects_too_small_max_stack() {
    let code = encode_all(&[
        Instruction::Const(0),
        Instruction::Const(0),
        Instruction::Pop,
        Instruction::Pop,
        Instruction::Trap,
    ]);
    let errors = verify(&module_with_code(code.clone(), 1)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("max_stack")),
        "{errors:?}"
    );
    // And the same code verifies with an honest max_stack.
    verify(&module_with_code(code, 2)).expect("verify");
}

#[test]
fn verifier_rejects_fallthrough_and_empty_code() {
    let code = encode_all(&[Instruction::Const(0), Instruction::Pop]);
    let errors = verify(&module_with_code(code, 4)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("falls off")),
        "{errors:?}"
    );
    let errors = verify(&module_with_code(Vec::new(), 4)).unwrap_err();
    assert!(errors.iter().any(|d| d.code == "NX0603"));
}

#[test]
fn spawn_and_await_compile_to_scheduler_instructions() {
    let module = compile(
        "module main;\ntask fn worker(id: i32) { print(id); }\nfn main() -> i32 { let a = spawn worker(1); await a; return 0; }",
    );
    verify(&module).expect("verify");
    let text = module.disassemble();
    assert!(text.contains("Spawn"), "{text}");
    assert!(text.contains("Await"), "{text}");
    assert!(text.contains("[task]"), "{text}");
    let decoded = Module::decode(&module.encode()).expect("decode");
    assert_eq!(decoded, module);
}

#[test]
fn resource_contract_is_stored_in_module() {
    let module = compile(
        "module main;\nresource system { memory: 256 MiB; cpu: 2 cores; cpu: 1000000 instructions; timeout: 10 seconds; }\nfn main() -> i32 { return 0; }",
    );
    assert_eq!(module.resources.memory_bytes, Some(256 * 1024 * 1024));
    assert_eq!(module.resources.cpu_cores, Some(2));
    assert_eq!(module.resources.timeout_ms, Some(10_000));
    assert_eq!(module.resources.cpu_instructions, Some(1_000_000));
    let decoded = Module::decode(&module.encode()).expect("decode");
    assert_eq!(decoded.resources, module.resources);
}

#[test]
fn extern_is_unsupported_nx0601() {
    let src = "module main;\nextern \"C\" { fn abs(value: i32) -> i32; }\nfn main() -> i32 { unsafe { print(abs(-5)); } return 0; }";
    let file = SourceFile::new("test.nx", src);
    let pipeline = nexa_mir::check_source(&file);
    assert!(
        pipeline.diagnostics.is_empty(),
        "{:?}",
        pipeline.diagnostics
    );
    let errors = compile_mir(pipeline.mir.as_ref().expect("mir"), &file).unwrap_err();
    assert!(errors.iter().any(|d| d.code == "NX0601"), "{errors:?}");
}

#[test]
fn closure_and_vector_instructions_verify() {
    // A closure program compiles to MakeClosure and verifies.
    let module = compile(
        "module main;
         fn main() -> i32 {
             let base = 10;
             let add = |x: i64| x + base;
             print(add(1));
             return 0;
         }",
    );
    verify(&module).expect("verify closure module");
    let text = module.disassemble();
    assert!(text.contains("MakeClosure"), "{text}");
    assert!(text.contains("bytecode v7"), "{text}");

    // Verifier rejects a closure naming a missing function and a
    // vector operation with the wrong argument count.
    let code = encode_all(&[
        Instruction::MakeClosure {
            func: 9,
            captures: 0,
            recursive: None,
        },
        Instruction::Return,
    ]);
    let errors = verify(&module_with_code(code, 1)).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("closure function")),
        "{errors:?}"
    );
    let code = encode_all(&[Instruction::VectorOp(VecOp::Push, 1), Instruction::Return]);
    let errors = verify(&module_with_code(code, 1)).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("vector operation")),
        "{errors:?}"
    );
}

#[test]
fn dyn_trait_v7_instructions_verify_and_roundtrip() {
    let module = compile(include_str!("../../../examples/dyn_trait.nx"));
    verify(&module).expect("verify dyn module");
    let decoded = Module::decode(&module.encode()).expect("decode dyn module");
    assert_eq!(decoded, module);
    let text = module.disassemble();
    assert!(text.contains("MakeDyn"), "{text}");
    assert!(text.contains("CallVirtual"), "{text}");
    assert!(
        module
            .constants
            .iter()
            .any(|c| matches!(c, Constant::VTable(entries) if entries.len() == 2)),
        "vtable constant: {:?}",
        module.constants
    );

    // Verifier: MakeDyn must name a vtable constant.
    let code = encode_all(&[
        Instruction::Const(0),
        Instruction::MakeDyn { vtable_const: 0 },
        Instruction::Return,
    ]);
    let errors = verify(&module_with_code(code, 1)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("vtable")),
        "{errors:?}"
    );
    // Verifier: CallVirtual slot beyond every vtable is rejected.
    let mut bad = module_with_code(
        encode_all(&[
            Instruction::Const(0),
            Instruction::CallVirtual { slot: 9, argc: 0 },
            Instruction::Return,
        ]),
        1,
    );
    bad.constants.push(Constant::VTable(vec![0]));
    let errors = verify(&bad).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("slot")),
        "{errors:?}"
    );
    // Verifier: recursive closure index must be a capture slot.
    let code = encode_all(&[
        Instruction::Const(0),
        Instruction::MakeClosure {
            func: 0,
            captures: 1,
            recursive: Some(1),
        },
        Instruction::Return,
    ]);
    let errors = verify(&module_with_code(code, 1)).unwrap_err();
    assert!(
        errors.iter().any(|d| d.message.contains("recursive")),
        "{errors:?}"
    );
}

#[test]
fn recursive_closure_compiles_with_self_capture() {
    let module = compile(
        "module main;\nfn main() -> i32 {\n    let fib: fn(i64) -> i64 = |n| {\n        if n < 2 { return n; }\n        return fib(n - 1) + fib(n - 2);\n    };\n    print(fib(10));\n    return 0;\n}\n",
    );
    verify(&module).expect("verify recursive closure module");
    let text = module.disassemble();
    assert!(text.contains("MakeClosure"), "{text}");
}
