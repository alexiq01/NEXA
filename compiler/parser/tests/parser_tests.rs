use nexa_parser::ast::*;
use nexa_parser::parse;
use nexa_source::SourceFile;

fn ok(src: &str) -> Program {
    let file = SourceFile::new("test.nx", src);
    let result = parse(&file);
    assert!(
        result.diagnostics.is_empty(),
        "unexpected diagnostics for {src:?}:\n{}",
        result
            .diagnostics
            .iter()
            .map(|d| d.render(&file))
            .collect::<String>()
    );
    result.program
}

fn codes(src: &str) -> Vec<&'static str> {
    let file = SourceFile::new("test.nx", src);
    parse(&file).diagnostics.iter().map(|d| d.code).collect()
}

/// Parse `fn main() { <body> }` and return main's block.
fn body(src: &str) -> Block {
    let program = ok(&format!("module main;\nfn main() {{\n{src}\n}}"));
    match &program.items[0].kind {
        ItemKind::Fn(f) => f.body.clone(),
        other => panic!("expected fn, got {other:?}"),
    }
}

fn first_expr(src: &str) -> Expr {
    let block = body(&format!("let x = {src};"));
    match &block.statements[0].kind {
        StmtKind::Let { value, .. } => value.clone(),
        other => panic!("expected let, got {other:?}"),
    }
}

#[test]
fn hello_example_parses_fully() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/hello.nx");
    let src = std::fs::read_to_string(path).expect("examples/hello.nx");
    let program = ok(&src);
    assert_eq!(program.module.name, "main");
    assert_eq!(program.items.len(), 1);
    let ItemKind::Fn(main) = &program.items[0].kind else {
        panic!("expected fn main");
    };
    assert_eq!(main.name.name, "main");
    assert!(!main.is_task);
    assert_eq!(main.params.len(), 0);
    let ret = main.return_type.as_ref().expect("return type");
    assert!(matches!(&ret.kind, TypeKind::Named { path, .. } if path.last() == "i32"));
    // let a, let b, let result, print, print, return
    assert_eq!(main.body.statements.len(), 6);
    assert!(main.body.tail.is_none());
    let StmtKind::Let {
        name, ty, value, ..
    } = &main.body.statements[2].kind
    else {
        panic!("expected let result");
    };
    assert_eq!(name.name, "result");
    assert!(ty.is_none(), "result type is inferred");
    assert!(matches!(
        &value.kind,
        ExprKind::Binary {
            op: BinaryOp::Add,
            ..
        }
    ));
    assert!(matches!(
        &main.body.statements[5].kind,
        StmtKind::Return(Some(_))
    ));
}

#[test]
fn functions_params_and_generics() {
    let program = ok("module m;
         pub fn add(a: i64, var b: i64) -> i64 { return a + b; }
         fn id<T: Clone + Send>(x: T) -> T { return x; }
         fn borrow<'a>(x: &'a mut i32) -> &'a i32 { return x; }
         fn nothing() { }");
    assert!(program.items[0].public);
    let ItemKind::Fn(add) = &program.items[0].kind else {
        panic!()
    };
    assert_eq!(add.params.len(), 2);
    assert!(!add.params[0].mutable);
    assert!(add.params[1].mutable);
    let ItemKind::Fn(id) = &program.items[1].kind else {
        panic!()
    };
    assert_eq!(id.generics.len(), 1);
    let GenericKind::Type { name, bounds } = &id.generics[0].kind else {
        panic!()
    };
    assert_eq!(name.name, "T");
    assert_eq!(bounds.len(), 2);
    let ItemKind::Fn(borrow) = &program.items[2].kind else {
        panic!()
    };
    assert!(matches!(
        borrow.generics[0].kind,
        GenericKind::Lifetime(ref n) if n == "a"
    ));
    assert!(matches!(
        &borrow.params[0].ty.kind,
        TypeKind::Reference {
            mutable: true,
            lifetime: Some(_),
            ..
        }
    ));
    let ItemKind::Fn(nothing) = &program.items[3].kind else {
        panic!()
    };
    assert!(nothing.return_type.is_none());
}

#[test]
fn nested_generic_closing_brackets() {
    // `>>` lexes as one token; the parser must split it.
    let program =
        ok("module m; fn f(x: Vector<Vector<i64>>) -> Option<Result<i64, String>> { return x; }");
    let ItemKind::Fn(f) = &program.items[0].kind else {
        panic!()
    };
    let TypeKind::Named { path, args } = &f.params[0].ty.kind else {
        panic!()
    };
    assert_eq!(path.last(), "Vector");
    assert!(matches!(&args[0].kind, TypeKind::Named { path, .. } if path.last() == "Vector"));
}

#[test]
fn let_var_const_and_assignment() {
    let program = ok("module m; const MAX: i64 = 1024;");
    let ItemKind::Const(c) = &program.items[0].kind else {
        panic!()
    };
    assert_eq!(c.name.name, "MAX");

    let block = body("let a: i64 = 1; var b = 2; b += a; b = 3;");
    assert!(matches!(
        &block.statements[0].kind,
        StmtKind::Let {
            mutable: false,
            ty: Some(_),
            ..
        }
    ));
    assert!(matches!(
        &block.statements[1].kind,
        StmtKind::Let {
            mutable: true,
            ty: None,
            ..
        }
    ));
    let StmtKind::Expr(e) = &block.statements[2].kind else {
        panic!()
    };
    assert!(matches!(
        &e.kind,
        ExprKind::Assign {
            op: AssignOp::AddAssign,
            ..
        }
    ));
}

#[test]
fn control_flow() {
    let block = body(
        "if x > 0 { print(x); } else if x < 0 { print(0); } else { print(1); }
         while x > 0 { x -= 1; }
         for i in 0..10 { print(i); }
         loop { break; }
         while true { continue; }",
    );
    // The final `while` has no semicolon before `}`, so it is the tail.
    assert_eq!(block.statements.len(), 4);
    assert!(matches!(
        block.tail.as_ref().map(|e| &e.kind),
        Some(ExprKind::While { .. })
    ));
    let StmtKind::Expr(if_expr) = &block.statements[0].kind else {
        panic!()
    };
    let ExprKind::If { else_block, .. } = &if_expr.kind else {
        panic!()
    };
    // else-if chains as a nested If.
    assert!(matches!(
        else_block.as_ref().map(|e| &e.kind),
        Some(ExprKind::If { .. })
    ));
    let StmtKind::Expr(for_expr) = &block.statements[2].kind else {
        panic!()
    };
    let ExprKind::For { name, iterable, .. } = &for_expr.kind else {
        panic!()
    };
    assert_eq!(name.name, "i");
    assert!(matches!(
        &iterable.kind,
        ExprKind::Binary {
            op: BinaryOp::Range,
            ..
        }
    ));
}

#[test]
fn match_expressions_and_patterns() {
    let expr = first_expr("match opt { Some(v) => v, None => 0, _ => { print(1); 2 } }");
    let ExprKind::Match { arms, .. } = &expr.kind else {
        panic!("expected match, got {:?}", expr.kind)
    };
    assert_eq!(arms.len(), 3);
    assert!(matches!(
        &arms[0].pattern.kind,
        PatternKind::Tuple { path, fields } if path.last() == "Some" && fields.len() == 1
    ));
    assert!(matches!(&arms[2].pattern.kind, PatternKind::Wildcard));
    assert!(matches!(&arms[2].body, MatchBody::Block(_)));
}

#[test]
fn struct_enum_trait_impl() {
    let program = ok("module m;
         pub struct Point { pub x: f64, y: f64 }
         enum Shape { Circle(f64), Rect(f64, f64), Empty, Named { label: String } }
         trait Area { fn area(self: &Self) -> f64; }
         impl Area for Point {
             fn area(self: &Self) -> f64 { return self.x * self.y; }
         }
         impl Point {
             pub fn new(x: f64, y: f64) -> Point { return Point { x: x, y: y }; }
         }");
    let ItemKind::Struct(point) = &program.items[0].kind else {
        panic!()
    };
    assert_eq!(point.fields.len(), 2);
    assert!(point.fields[0].public);
    assert!(!point.fields[1].public);

    let ItemKind::Enum(shape) = &program.items[1].kind else {
        panic!()
    };
    assert_eq!(shape.variants.len(), 4);
    assert!(matches!(&shape.variants[0].kind, VariantKind::Tuple(t) if t.len() == 1));
    assert!(matches!(&shape.variants[2].kind, VariantKind::Unit));
    assert!(matches!(&shape.variants[3].kind, VariantKind::Struct(_)));

    let ItemKind::Trait(area) = &program.items[2].kind else {
        panic!()
    };
    assert_eq!(area.methods.len(), 1);
    assert_eq!(area.methods[0].params[0].name.name, "self");

    let ItemKind::Impl(imp) = &program.items[3].kind else {
        panic!()
    };
    assert_eq!(imp.trait_path.as_ref().map(Path::last), Some("Area"));
    assert_eq!(imp.methods.len(), 1);

    let ItemKind::Impl(inherent) = &program.items[4].kind else {
        panic!()
    };
    assert!(inherent.trait_path.is_none());
    // Struct literal in return position.
    let StmtKind::Return(Some(ret)) = &inherent.methods[0].body.statements[0].kind else {
        panic!()
    };
    assert!(matches!(
        &ret.kind,
        ExprKind::StructLiteral { fields, .. } if fields.len() == 2
    ));
}

#[test]
fn resource_block_and_use() {
    let program = ok("module m;
         use std::strings::String;
         use std::io::File as F;
         resource system { memory: 256 MiB; cpu: 2 cores; timeout: 10 seconds; }");
    let ItemKind::Use(u) = &program.items[1].kind else {
        panic!()
    };
    assert_eq!(u.alias.as_ref().map(|a| a.name.as_str()), Some("F"));
    let ItemKind::Resource(r) = &program.items[2].kind else {
        panic!()
    };
    assert_eq!(r.name.name, "system");
    assert_eq!(r.entries.len(), 3);
    assert_eq!(r.entries[0].key.name, "memory");
    assert_eq!(r.entries[0].value, "256");
    assert_eq!(r.entries[0].unit.name, "MiB");
    assert_eq!(r.entries[2].unit.name, "seconds");
}

#[test]
fn spawn_and_await() {
    let program = ok("module m;
         task fn worker(id: i32) { print(id); }
         fn main() -> i32 {
             let a = spawn worker(1);
             let b = spawn worker(2);
             await a;
             await b;
             return 0;
         }");
    let ItemKind::Fn(worker) = &program.items[0].kind else {
        panic!()
    };
    assert!(worker.is_task);
    let ItemKind::Fn(main) = &program.items[1].kind else {
        panic!()
    };
    let StmtKind::Let { value, .. } = &main.body.statements[0].kind else {
        panic!()
    };
    assert!(matches!(&value.kind, ExprKind::Spawn(_)));
    let StmtKind::Expr(await_expr) = &main.body.statements[2].kind else {
        panic!()
    };
    assert!(matches!(&await_expr.kind, ExprKind::Await(_)));
}

#[test]
fn operator_precedence() {
    // a + b * c  ==  a + (b * c)
    let e = first_expr("a + b * c");
    let ExprKind::Binary { op, rhs, .. } = &e.kind else {
        panic!()
    };
    assert_eq!(*op, BinaryOp::Add);
    assert!(matches!(
        &rhs.kind,
        ExprKind::Binary {
            op: BinaryOp::Mul,
            ..
        }
    ));

    // a * b + c  ==  (a * b) + c
    let e = first_expr("a * b + c");
    let ExprKind::Binary { op, lhs, .. } = &e.kind else {
        panic!()
    };
    assert_eq!(*op, BinaryOp::Add);
    assert!(matches!(
        &lhs.kind,
        ExprKind::Binary {
            op: BinaryOp::Mul,
            ..
        }
    ));

    // !a && b || c  ==  ((!a) && b) || c
    let e = first_expr("!a && b || c");
    let ExprKind::Binary { op, lhs, .. } = &e.kind else {
        panic!()
    };
    assert_eq!(*op, BinaryOp::Or);
    assert!(matches!(
        &lhs.kind,
        ExprKind::Binary {
            op: BinaryOp::And,
            ..
        }
    ));

    // a < b == c > d : comparisons bind tighter than equality
    let e = first_expr("a < b == c > d");
    let ExprKind::Binary { op, lhs, rhs } = &e.kind else {
        panic!()
    };
    assert_eq!(*op, BinaryOp::Eq);
    assert!(matches!(
        &lhs.kind,
        ExprKind::Binary {
            op: BinaryOp::Lt,
            ..
        }
    ));
    assert!(matches!(
        &rhs.kind,
        ExprKind::Binary {
            op: BinaryOp::Gt,
            ..
        }
    ));

    // -x.y[0]? : postfix binds tightest, then unary
    let e = first_expr("-x.y[0]?");
    let ExprKind::Unary {
        op: UnaryOp::Neg,
        operand,
    } = &e.kind
    else {
        panic!("got {:?}", e.kind)
    };
    assert!(matches!(&operand.kind, ExprKind::Try(_)));

    // assignment is right-associative and lowest
    let e = first_expr("a = b = 1");
    let ExprKind::Assign { value, .. } = &e.kind else {
        panic!()
    };
    assert!(matches!(&value.kind, ExprKind::Assign { .. }));
}

#[test]
fn block_tail_expression() {
    let block = body("let y = 1; y + 1");
    assert_eq!(block.statements.len(), 1);
    let tail = block.tail.expect("tail expression");
    assert!(matches!(
        &tail.kind,
        ExprKind::Binary {
            op: BinaryOp::Add,
            ..
        }
    ));
}

#[test]
fn unsafe_and_try_and_arrays() {
    let block = body("unsafe { print(1); } let v = [1, 2, 3]; let r = read()?;");
    assert!(matches!(
        &block.statements[0].kind,
        StmtKind::Expr(Expr {
            kind: ExprKind::Unsafe(_),
            ..
        })
    ));
    let StmtKind::Let { value, .. } = &block.statements[1].kind else {
        panic!()
    };
    assert!(matches!(&value.kind, ExprKind::Array(elems) if elems.len() == 3));
}

#[test]
fn errors_have_codes_and_recovery() {
    // Missing semicolon after module decl, then a valid item still parses.
    let file = SourceFile::new("t.nx", "module main\nfn f() { }");
    let result = parse(&file);
    assert_ne!(result.diagnostics.len(), 0);
    assert_eq!(result.diagnostics[0].code, "NX0101");

    // Missing expression.
    assert!(codes("module m; fn f() { let x = ; }").contains(&"NX0103"));
    // Missing identifier.
    assert!(codes("module m; fn () { }").contains(&"NX0102"));
    // Bad item.
    assert!(codes("module m; banana").contains(&"NX0105"));
    // Missing semicolon between statements.
    assert!(codes("module m; fn f() { print(1) print(2); }").contains(&"NX0107"));
    // Bad pattern.
    assert!(codes("module m; fn f() { match x { + => 1 } }").contains(&"NX0106"));
    // Bad type.
    assert!(codes("module m; fn f(x: ) { }").contains(&"NX0104"));
    // No module declaration.
    assert!(codes("fn f() { }").contains(&"NX0101"));
}

#[test]
fn multiple_errors_one_file_and_items_recover() {
    let file = SourceFile::new(
        "t.nx",
        "module m;
         fn broken( { }
         fn also_broken() { let = 1; }
         fn fine() -> i32 { return 0; }",
    );
    let result = parse(&file);
    assert!(
        result.diagnostics.len() >= 2,
        "expected several diagnostics, got {:?}",
        result.diagnostics
    );
    let program = result.program;
    assert!(
        program
            .items
            .iter()
            .any(|i| matches!(&i.kind, ItemKind::Fn(f) if f.name.name == "fine")),
        "the valid fn after the broken ones must still parse: {:?}",
        program.items
    );
}

#[test]
fn hostile_input_never_panics() {
    for src in [
        "",
        "module",
        "module m;",
        "module m; fn f() {",
        "module m; fn f() { let x = ((((((((((1;",
        "module m; struct S {",
        "}}}}",
        "module m; fn f() { match x {",
        "module m; resource r { memory: ; }",
    ] {
        let file = SourceFile::new("t.nx", src);
        let _ = parse(&file); // must return, not panic or hang
    }
    // Deep nesting is capped with a diagnostic instead of a stack overflow.
    let deep = format!(
        "module m; fn f() {{ let x = {}1{}; }}",
        "(".repeat(500),
        ")".repeat(500)
    );
    assert!(codes(&deep).contains(&"NX0108"));
}

#[test]
fn interpolated_strings_and_match_guards() {
    let expr = first_expr(r#"f"hi {name} {{x}} {n + 1}""#);
    let ExprKind::InterpolatedString(parts) = &expr.kind else {
        panic!("expected interpolated string, got {:?}", expr.kind)
    };
    assert_eq!(parts.len(), 5);
    assert!(matches!(&parts[0], InterpPart::Text(t) if t == "hi "));
    assert!(matches!(&parts[1], InterpPart::Expr(_)));
    assert!(matches!(&parts[2], InterpPart::Text(t) if t == " {x} "));
    assert!(matches!(&parts[4], InterpPart::Text(t) if t.is_empty()));

    let expr = first_expr("match v { Some(x) if x > 10 => 2, Some(x) => x, None => 0 }");
    let ExprKind::Match { arms, .. } = &expr.kind else {
        panic!("expected match")
    };
    assert!(arms[0].guard.is_some());
    assert!(arms[1].guard.is_none());

    assert!(matches!(first_expr("()").kind, ExprKind::UnitLiteral));
}

#[test]
fn closure_forms_parse() {
    // Expression body, unannotated parameter.
    let expr = first_expr("|x| x + 1");
    let ExprKind::Closure(closure) = &expr.kind else {
        panic!("expected closure, got {:?}", expr.kind)
    };
    assert_eq!(closure.params.len(), 1);
    assert_eq!(closure.params[0].name.name, "x");
    assert!(closure.params[0].ty.is_none());
    assert!(matches!(closure.body, ClosureBody::Expr(_)));

    // Annotated parameters, return type and block body.
    let expr = first_expr("|var count: i64, step: i64| -> i64 { count += step; count }");
    let ExprKind::Closure(closure) = &expr.kind else {
        panic!("expected closure, got {:?}", expr.kind)
    };
    assert_eq!(closure.params.len(), 2);
    assert!(closure.params[0].mutable);
    assert!(closure.params[0].ty.is_some());
    assert!(closure.return_type.is_some());
    assert!(matches!(closure.body, ClosureBody::Block(_)));

    // Zero parameters.
    let expr = first_expr("|| 42");
    let ExprKind::Closure(closure) = &expr.kind else {
        panic!("expected closure, got {:?}", expr.kind)
    };
    assert_eq!(closure.params.len(), 0);

    // Immediately called, and as a call argument.
    let expr = first_expr("(|x: i64| x + 1)(2)");
    assert!(matches!(expr.kind, ExprKind::Call { .. }));
    let expr = first_expr("apply(|x| x * 2, 21)");
    let ExprKind::Call { args, .. } = &expr.kind else {
        panic!("expected call, got {:?}", expr.kind)
    };
    assert!(matches!(args[0].kind, ExprKind::Closure(_)));

    // Bitwise and logical OR still parse as binary operators.
    let expr = first_expr("a | b");
    assert!(matches!(
        expr.kind,
        ExprKind::Binary {
            op: BinaryOp::BitOr,
            ..
        }
    ));
    let expr = first_expr("a || b");
    assert!(matches!(
        expr.kind,
        ExprKind::Binary {
            op: BinaryOp::Or,
            ..
        }
    ));

    // A return type without a block body is a parse error.
    assert_ne!(
        codes("module m; fn f() { let g = |x| -> i64 x; }"),
        Vec::<&str>::new()
    );
}

// -- v1.1: macros, patterns, Box<dyn Trait>, lazy futures ----------------

#[test]
fn macro_expression_expands() {
    let program = ok("module main;\n\
         macro_rules! twice { ($e:expr) => { ($e) + ($e) }; }\n\
         fn main() -> i32 { print(twice!(21)); return 0; }");
    // Definition is consumed; only main remains.
    assert_eq!(program.items.len(), 1);
}

#[test]
fn macro_repetition_and_item_expansion() {
    let program = ok("module main;\n\
         macro_rules! sum { ($($e:expr),*) => { 0 $(+ ($e))* }; }\n\
         macro_rules! make { ($name:ident) => { fn $name() -> i64 { return sum!(1, 2); } }; }\n\
         make!(answer);\n\
         fn main() -> i32 { print(answer()); return 0; }");
    assert_eq!(program.items.len(), 2);
}

#[test]
fn macro_unknown_and_no_matching_rule_are_nx0109() {
    assert!(codes("module main;\nfn main() { print(nope!(1)); }").contains(&"NX0109"));
    assert!(codes(
        "module main;\n\
         macro_rules! one { ($e:expr) => { $e }; }\n\
         fn main() { print(one!(1, 2)); }"
    )
    .contains(&"NX0109"));
}

#[test]
fn macro_recursive_expansion_is_capped() {
    assert!(codes(
        "module main;\n\
         macro_rules! spin { () => { spin!() }; }\n\
         fn main() { print(spin!()); }"
    )
    .contains(&"NX0109"));
}

#[test]
fn macro_definition_errors_are_nx0109() {
    // Unknown fragment kind.
    assert!(codes("module main;\nmacro_rules! m { ($e:banana) => { $e }; }").contains(&"NX0109"));
    // Unbound metavariable in transcriber.
    assert!(codes("module main;\nmacro_rules! m { ($e:expr) => { $f }; }").contains(&"NX0109"));
    // Nested repetition.
    assert!(
        codes("module main;\nmacro_rules! m { ($($($e:expr),*),*) => { 0 }; }").contains(&"NX0109")
    );
}

#[test]
fn or_struct_tuple_and_negative_patterns_parse() {
    ok("module main;\n\
         struct Point { x: i64, y: i64 }\n\
         fn main() -> i32 {\n\
             let r: Result<i64, i64> = Ok(1);\n\
             let a = match r { Ok(x) | Err(x) => x };\n\
             let p = Point { x: 1, y: 0 };\n\
             let b = match p { Point { y: 0, .. } => 1, Point { x, y } => x + y };\n\
             let c = match (1, 2) { (n, 1 | 2) => n, (n, _) => n };\n\
             let d = match a { -1 => 0, 1 | 2 => 3, _ => 4 };\n\
             print(a + b + c + d);\n\
             return 0;\n\
         }");
}

#[test]
fn box_dyn_and_lazy_parse() {
    ok("module main;\n\
         trait Shape { fn area(self: &Self) -> i64; }\n\
         async fn work(x: i64) -> i64 { return x; }\n\
         fn main() -> i32 {\n\
             let f: Future<i64> = lazy work(1);\n\
             print(await f);\n\
             return 0;\n\
         }");
    // Bare `dyn Trait` is still not a value type.
    assert_ne!(
        codes(
            "module main;\n\
         trait Shape { fn area(self: &Self) -> i64; }\n\
         fn f(s: dyn Shape) { }"
        ),
        Vec::<&str>::new()
    );
}
