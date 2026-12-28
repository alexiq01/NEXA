# NEXA Grammar v1

Status: stable for NEXA 1.0.0; see `docs/stability.md`.

EBNF for the surface syntax. Terminals in quotes are keywords/punctuation;
`IDENT`, `INT`, `FLOAT`, `STRING`, `CHAR`, `LIFETIME` are lexical tokens
produced by `nexa-lexer`. The parser (Milestone 3) implements this grammar;
where the grammar and the parser disagree, one of them is a bug.

```ebnf
program        = module_decl { item } ;
module_decl    = "module" IDENT ";" ;

item           = { attribute } [ "pub" ] ( fn_decl | task_fn_decl
                           | async_fn_decl
                           | struct_decl | enum_decl | trait_decl
                           | impl_decl | const_decl | use_decl
                           | resource_decl | extern_block ) ;

attribute      = "#" "[" IDENT [ "(" attr_args ")" ] "]" ;
attr_args      = attr_arg { "," attr_arg } [ "," ] ;
attr_arg       = IDENT [ "=" STRING ] | STRING ;

(* Foreign functions (Milestone 6, see specs/ffi-spec.md). The ABI
   string must be "C"; C++ and Rust are reached through a C ABI bridge. *)
extern_block   = "extern" STRING "{" { extern_item } "}" ;
extern_item    = { attribute } "fn" IDENT "(" [ extern_params ] ")"
                 [ "->" type ] ";"
               | "struct" IDENT ";" ;   (* opaque foreign type *)
extern_params  = extern_param { "," extern_param } [ "," ] ;
extern_param   = { attribute } IDENT ":" type ;

use_decl       = "use" path [ "as" IDENT ] ";" ;
path           = IDENT { "::" IDENT } ;

const_decl     = "const" IDENT ":" type "=" expr ";" ;

fn_decl        = "fn" IDENT [ generics ] "(" [ params ] ")"
                 [ "->" type ] block ;
task_fn_decl   = "task" fn_decl ;
async_fn_decl  = "async" fn_decl ;  (* v1.0: eager task; calling it
                    spawns and returns Task<T>. "async task fn" and
                    "task async fn" are NX0105. Impl methods may
                    parse "async" but are NX0217 semantically. *)
params         = param { "," param } [ "," ] ;
param          = [ "var" ] IDENT ":" type ;
generics       = "<" generic { "," generic } ">" ;
generic        = LIFETIME | IDENT [ ":" path { "+" path } ] ;

struct_decl    = "struct" IDENT [ generics ] "{" [ fields ] "}" ;
fields         = field { "," field } [ "," ] ;
field          = [ "pub" ] IDENT ":" type ;

enum_decl      = "enum" IDENT [ generics ] "{" variants "}" ;
variants       = variant { "," variant } [ "," ] ;
variant        = IDENT [ "(" type { "," type } ")" ]
               | IDENT "{" fields "}" ;

trait_decl     = "trait" IDENT [ generics ] "{" { fn_signature } "}" ;
                 (* generics on a trait parse but are NX0230; trait
                    methods must take self: Self / &Self / &mut Self.
                    A generic bound path may name a user trait
                    (static dispatch) as well as Ord/Eq. Borrowed
                    trait objects "&dyn Trait" / "&mut dyn Trait"
                    exist (v1.0); bare "dyn Trait" is NX0104. *)
fn_signature   = "fn" IDENT "(" [ params ] ")" [ "->" type ] ";" ;
impl_decl      = "impl" [ generics ] [ path "for" ] type "{" { fn_decl } "}" ;

resource_decl  = "resource" IDENT "{" { resource_entry } "}" ;
resource_entry = IDENT ":" INT IDENT ";" ;   (* e.g. memory: 256 MiB; *)

type           = path [ "<" type { "," type } ">" ]
               | "&" [ LIFETIME ] [ "mut" ] ( "dyn" path | type )
               | "*" ( "const" | "mut" ) type      (* raw pointer *)
               | [ "extern" STRING ] "fn" "(" [ type { "," type } ] ")"
                 [ "->" type ]                      (* function pointer *)
               | "[" type ";" INT "]"
               | "(" [ type { "," type } ] ")"
               | "Unit" ;

block          = "{" { statement } [ expr ] "}" ;

statement      = let_stmt | var_stmt | return_stmt
               | break_stmt | continue_stmt
               | if_stmt | while_stmt | for_stmt | loop_stmt
               | match_stmt | expr ";" ;

let_stmt       = "let" IDENT [ ":" type ] "=" expr ";" ;
var_stmt       = "var" IDENT [ ":" type ] "=" expr ";" ;
return_stmt    = "return" [ expr ] ";" ;
break_stmt     = "break" ";" ;
continue_stmt  = "continue" ";" ;
if_stmt        = "if" expr block [ "else" ( if_stmt | block ) ] ;
while_stmt     = "while" expr block ;
for_stmt       = "for" IDENT "in" expr block ;
loop_stmt      = "loop" block ;
match_stmt     = "match" expr "{" { match_arm } "}" ;
match_arm      = pattern [ "if" expr ] "=>" ( expr "," | block ) ;
pattern        = "_" | IDENT [ "(" pattern { "," pattern } ")" ]
               | INT | STRING | CHAR | "true" | "false" ;

expr           = assignment ;
assignment     = logic_or [ assign_op expr ] ;
assign_op      = "=" | "+=" | "-=" | "*=" | "/=" | "%=" ;
logic_or       = logic_and { "||" logic_and } ;
logic_and      = equality { "&&" equality } ;
equality       = comparison { ( "==" | "!=" ) comparison } ;
comparison     = range { ( "<" | "<=" | ">" | ">=" ) range } ;
range          = bitwise { ( ".." | "..=" ) bitwise } ;
bitwise        = shift { ( "&" | "|" | "^" ) shift } ;
shift          = term { ( "<<" | ">>" ) term } ;
term           = factor { ( "+" | "-" ) factor } ;
factor         = cast { ( "*" | "/" | "%" ) cast } ;
cast           = unary { "as" type } ;   (* binds looser than unary:
                                            &mut x as *mut i32 *)
unary          = ( "-" | "!" | "~" | "&" [ "mut" ] | "*" ) unary
               | "spawn" unary
               | "await" unary
               | postfix ;
postfix        = primary { call | index | field_access | "?" } ;
call           = "(" [ expr { "," expr } [ "," ] ] ")" ;
index          = "[" expr "]" ;
field_access   = "." IDENT ;
primary        = INT | FLOAT | STRING | FSTRING | CHAR | "true" | "false"
               | path
               | "(" [ expr ] ")"   (* "()" is the unit literal *)
               | "[" [ expr { "," expr } ] "]"
               | struct_literal
               | "if" expr block [ "else" block ]
               | "match" expr "{" { match_arm } "}"
               | "unsafe" block
               | closure ;
closure        = "|" [ closure_params ] "|" [ "->" type block | expr ] ;
closure_params = closure_param { "," closure_param } [ "," ] ;
closure_param  = [ "var" ] IDENT [ ":" type ] ;
struct_literal = path "{" IDENT ":" expr { "," IDENT ":" expr } [ "," ] "}" ;
```

Notes:

- `spawn` and `await` are prefix operators with unary precedence.
- `&` is both reference-type syntax and the borrow operator; the parser
  decides from context (type position vs expression position).
- Struct literals are not allowed directly as an `if`/`while` condition
  (the `{` would be ambiguous with the block); parenthesize them.
- Semicolons terminate statements. A block's final expression without a
  semicolon is its value.
- `extern` is a keyword (Milestone 6). Attributes (`#[...]`) may precede
  items, extern functions and extern parameters; their meaning is defined
  in [ffi-spec.md](ffi-spec.md) (`#[link]`, `#[repr(C)]`, `#[ffi(...)]`).
- `null` is a contextual null-pointer expression: it is only valid where
  a raw pointer type is expected (or compared against one).
- `FSTRING` is an interpolated string `f"text {expr} text"` (v0.3.0):
  the lexer emits text parts around ordinary expression tokens, so
  embedded expressions are full expressions (nested f-strings
  included). `{{` and `}}` are literal braces; a lone `}` is
  `NX0007`. There are no format specifiers. Embedded values must be
  printable (`String`, `bool`, `char`, floats, integers up to 64
  bits, or references to those), else `NX0226`.
- A match guard (`pattern if expr =>`, v0.3.0) is checked with the
  pattern bindings in scope and must be `bool`. A guarded arm never
  counts toward exhaustiveness, and its bindings must be copy types
  (`NX0227`).
- A closure (v0.4) is `|x| expr`, `|x: i64| expr`, `|| expr`, or
  with a block body `|x| { statements }`; an explicit return type
  requires the block form (`|x| -> i64 { x }`). The expression body
  is greedy (it extends as far right as possible), so parenthesize a
  closure used as an operand: `(|x| x + 1)(2)`. A closure is only
  recognized where an operand starts with `|`, so `a | b` is still
  bitwise OR and `a || b` is still logical OR. The type of a closure
  value is `fn(A) -> B`; `extern "C" fn(A) -> B` remains the thin C
  function pointer type. Semantics (captures, inference, limits) are
  in language-spec-v1.md section 5a.
- Generic bounds (v0.4): `generic = IDENT [ ":" path { "+" path } ]`
  where each bound path must be the builtin `Ord` or `Eq`; anything
  else is `NX0229`. See language-spec-v1.md section 5b.

- `async fn` (v1.0) declares an eager task function: calling it
  spawns the task and returns `Task<T>`; `await` collects the
  result. It is not a lazy future. See language-spec-v1.md
  section 10.
- `&dyn Trait` / `&mut dyn Trait` (v1.0) are borrowed trait
  objects (fat pointers with a vtable). `dyn` is only valid
  directly after `&`/`&mut` (optionally with a lifetime); bare
  `dyn Trait` is `NX0104`. Object-safety and coercion rules are
  in language-spec-v1.md section 5c.
- A self-recursive closure (v1.0) needs its type known up front:
  `let fib: fn(i64) -> i64 = |n| { ... fib(n - 1) ... };` or a
  fully annotated closure. The binding must be `let`, not `var`.
