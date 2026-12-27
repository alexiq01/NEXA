use nexa_hir::{lower, AggregateKind, Callee, Constant, ExprKind, ItemKind, Program, StmtKind};
use nexa_semantic::Ty;
use nexa_source::SourceFile;

fn hir(src: &str) -> Program {
    let file = SourceFile::new("test.nx", src);
    let parsed = nexa_parser::parse(&file);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let semantic = nexa_semantic::analyze(&parsed.program);
    assert!(
        semantic.diagnostics.is_empty(),
        "{:?}",
        semantic.diagnostics
    );
    lower(&parsed.program, &semantic)
}

fn main_body(program: &Program) -> &nexa_hir::Block {
    program
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Function(function) if function.name == "main" => Some(&function.body),
            _ => None,
        })
        .expect("main function")
}

#[test]
fn hello_lowers_with_typed_expressions() {
    let program = hir(include_str!("../../../examples/hello.nx"));
    let body = main_body(&program);
    assert_eq!(body.ty, Ty::Int(nexa_semantic::IntTy::I32));
    // let result = a + b; carries i64.
    let result_stmt = &body.statements[2];
    match &result_stmt.kind {
        StmtKind::Let { value, .. } => {
            assert_eq!(value.ty, Ty::Int(nexa_semantic::IntTy::I64));
            assert!(matches!(value.kind, ExprKind::Binary { .. }));
        }
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn compound_assignment_desugars_to_read_op_write() {
    let program = hir("module main;\nfn main() -> i32 { var x: i64 = 1; x += 2; return 0; }");
    let body = main_body(&program);
    match &body.statements[1].kind {
        StmtKind::Expr(expr) => match &expr.kind {
            ExprKind::Assign { target, value } => {
                assert!(matches!(value.kind, ExprKind::Binary { .. }));
                if let ExprKind::Binary { lhs, .. } = &value.kind {
                    assert!(matches!(lhs.kind, ExprKind::PlaceRead(_)));
                }
                assert_eq!(target.ty, Ty::Int(nexa_semantic::IntTy::I64));
            }
            other => panic!("expected assign, got {other:?}"),
        },
        other => panic!("expected expr stmt, got {other:?}"),
    }
}

#[test]
fn try_operator_desugars_to_match_with_early_return() {
    let program = hir(
        "module main;\nfn f() -> Option<i64> { let x: Option<i64> = Some(1); let y = x?; return Some(y); }\nfn main() -> i32 { return 0; }",
    );
    let f_body = program
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Function(function) if function.name == "f" => Some(&function.body),
            _ => None,
        })
        .unwrap();
    match &f_body.statements[1].kind {
        StmtKind::Let { value, .. } => match &value.kind {
            ExprKind::Match { arms, .. } => {
                assert_eq!(arms.len(), 2);
                assert!(matches!(arms[1].body.kind, ExprKind::Return(_)));
            }
            other => panic!("expected match, got {other:?}"),
        },
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn for_loop_becomes_for_each_with_protocol() {
    let program = hir("module main;\nfn main() -> i32 { for i in 0..10 { print(i); } return 0; }");
    let body = main_body(&program);
    match &body.statements[0].kind {
        StmtKind::Expr(expr) => match &expr.kind {
            ExprKind::ForEach { protocol, .. } => {
                assert_eq!(
                    *protocol,
                    nexa_hir::IterProtocol::Range { inclusive: false }
                );
            }
            other => panic!("expected for-each, got {other:?}"),
        },
        other => panic!("expected expr stmt, got {other:?}"),
    }
}

#[test]
fn method_call_becomes_named_call_with_explicit_self() {
    let program = hir(
        "module main;\nstruct Point { x: i64 }\nimpl Point { fn get(self: &Self) -> i64 { return self.x; } }\nfn main() -> i32 { let p = Point { x: 3 }; let v = p.get(); print(v); return 0; }",
    );
    let body = main_body(&program);
    match &body.statements[1].kind {
        StmtKind::Let { value, .. } => match &value.kind {
            ExprKind::Call { callee, args } => {
                assert_eq!(*callee, Callee::Named("Point::get".to_owned()));
                assert_eq!(args.len(), 1);
                // Receiver borrow-adjusted to &Point.
                assert!(matches!(
                    args[0].kind,
                    ExprKind::Borrow { mutable: false, .. }
                ));
            }
            other => panic!("expected call, got {other:?}"),
        },
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn literals_become_typed_constants() {
    let program = hir(
        "module main;\nfn main() -> i32 { let a: i8 = -128; let b = 255u8; let c = \"hi\"; print(a); print(b); print(c); return 0; }",
    );
    let body = main_body(&program);
    let constants: Vec<&Constant> = body
        .statements
        .iter()
        .filter_map(|stmt| match &stmt.kind {
            StmtKind::Let { value, .. } => match &value.kind {
                ExprKind::Const(constant) => Some(constant),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        constants[0],
        &Constant::Int {
            magnitude: 128,
            negative: true
        }
    );
    assert_eq!(
        constants[1],
        &Constant::Int {
            magnitude: 255,
            negative: false
        }
    );
    assert_eq!(constants[2], &Constant::String("hi".to_owned()));
}

#[test]
fn struct_and_enum_construction_become_aggregates() {
    let program = hir(
        "module main;\nenum Shape { Circle(f64), Empty }\nfn main() -> i32 { let s = Shape::Circle(1.5); let e = Shape::Empty; print(s); print(e); return 0; }",
    );
    let body = main_body(&program);
    match &body.statements[0].kind {
        StmtKind::Let { value, .. } => match &value.kind {
            ExprKind::Aggregate { kind, fields } => {
                assert_eq!(
                    *kind,
                    AggregateKind::Variant {
                        enum_name: "Shape".to_owned(),
                        variant: "Circle".to_owned(),
                        index: 0,
                    }
                );
                assert_eq!(fields.len(), 1);
            }
            other => panic!("expected aggregate, got {other:?}"),
        },
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn resource_block_is_preserved() {
    let program = hir(
        "module main;\nresource system { memory: 256 MiB; cpu: 2 cores; timeout: 10 seconds; }\nfn main() -> i32 { return 0; }",
    );
    let resource = program.items.iter().find_map(|item| match &item.kind {
        ItemKind::Resource(resource) => Some(resource),
        _ => None,
    });
    let resource = resource.expect("resource item");
    assert_eq!(resource.entries.len(), 3);
    assert_eq!(resource.entries[0].amount, 256);
    assert_eq!(resource.entries[0].unit, "MiB");
}

#[test]
fn interpolated_string_desugars_to_concat_calls() {
    let program = hir(
        "module main;\nfn main() -> i32 { let name = \"x\"; let s = f\"hi {name} {1 + 2}\"; print(s); return 0; }",
    );
    let body = main_body(&program);
    match &body.statements[1].kind {
        StmtKind::Let { value, .. } => {
            assert_eq!(value.ty, Ty::Str);
            match &value.kind {
                ExprKind::Call { callee, .. } => {
                    assert_eq!(*callee, Callee::Builtin("__nexa_str_concat".to_owned()));
                }
                other => panic!("expected concat call, got {other:?}"),
            }
        }
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn match_guard_is_preserved_in_hir() {
    let program = hir(
        "module main;\nfn main() -> i32 { let v: Option<i64> = Some(3); let r = match v { Some(x) if x > 10 => 2, Some(x) => x, None => 0 }; print(r); return 0; }",
    );
    let body = main_body(&program);
    match &body.statements[1].kind {
        StmtKind::Let { value, .. } => match &value.kind {
            ExprKind::Match { arms, .. } => {
                assert!(arms[0].guard.is_some());
                assert!(arms[1].guard.is_none());
            }
            other => panic!("expected match, got {other:?}"),
        },
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn closure_lifts_to_synthetic_function_with_env() {
    let program = hir("module main;
         fn main() -> i32 {
             let base = 10;
             let add = |x: i64| x + base;
             print(add(1));
             return 0;
         }");
    // The lifted closure is a top-level function taking the hidden
    // environment reference first.
    let lifted = program
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Function(function) if function.name.starts_with("$closure$") => {
                Some(function)
            }
            _ => None,
        })
        .expect("lifted closure function");
    assert_eq!(lifted.params.len(), 2);
    let env_local = &lifted.locals[lifted.params[0].0 as usize];
    assert_eq!(env_local.name, "$env");
    assert!(matches!(env_local.ty, Ty::Reference { .. }));
    // The creation site carries the capture expressions.
    let body = main_body(&program);
    let found = body.statements.iter().any(|stmt| match &stmt.kind {
        StmtKind::Let { value, .. } => {
            matches!(&value.kind, ExprKind::Closure { captures, .. } if captures.len() == 1)
        }
        _ => false,
    });
    assert!(found, "closure creation with one capture in {body:?}");
}
