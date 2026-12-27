# `nexac debug`: the VM debugger

`nexac debug [file|dir] [-- args...]` runs a program on the VM
under a small stdin/stdout debugger. It pauses before the first
instruction so breakpoints can be set before `run`, then pauses on
breakpoint lines and on `step`/`next`. The same protocol works
interactively (a `(nexa-dbg)` prompt appears on a terminal) and
scripted through a pipe, which is how the tests drive it.

```text
$ nexac debug demo.nx
nexa debugger: type 'help' for commands, 'run' to start
paused at entry: main (demo.nx:8)
8 | fn main() -> i32 {
break 11
breakpoint set at line 11
run
breakpoint hit: main (demo.nx:11)
11 |     let total: i64 = add(x, y);
locals
x = 20
y = 22
step
paused: add (demo.nx:4)
4 |     let sum: i64 = a + b;
print a
a = 20
next
paused: add (demo.nx:5)
5 |     return sum;
print sum
sum = 42
continue
42
```

## Commands

| Command | Effect |
|---|---|
| `break <line>` (`b`) | Set a breakpoint on a source line (any file) |
| `break <file>:<line>` | Set a breakpoint only in that file (basename) |
| `breakpoints` | List breakpoints |
| `delete <line>` (`d`) | Remove breakpoints on a line (every file) |
| `delete <file>:<line>` | Remove that file's breakpoint on a line |
| `run` (`r`), `continue` (`c`) | Run until a breakpoint or program exit |
| `step` (`s`) | Step to the next source line, into calls |
| `next` (`n`) | Step to the next source line at this call depth or shallower (over calls) |
| `locals` | Show in-scope locals of the top frame (`name = value`) |
| `inspect` | Like `locals`, with the current frame first |
| `print <var>` (`p`) | Show one local of the top frame |
| `list [line]` (`l`) | Source around the current line (`->` current, `*` breakpoint) |
| `where` (`bt`) | Call stack, innermost first (`#0 ...`) |
| `help` (`h`) | Command list |
| `quit` (`q`) | Stop the program and exit (exit code 0) |

End of input on stdin also quits (exit code 0), so a script that
runs out of commands never leaves a program running unattended.
Otherwise the exit code is the program's exit code, or 1 on a
compile/runtime error (runtime errors print as usual, `NX0604`).
Arguments after `--` go to the program (`std::io::args`).

Program output is shown as it is produced: output captured since
the last pause is printed before each pause banner, and the rest
at exit. Stdin belongs to the debugger, so the program's
`std::io::read_line` sees EOF immediately.

## How it works

The VM gained one additive hook (`nexa_vm::run_module_debug`): a
callback invoked before every instruction with the next location
(task, call depth, function, source line/column from the bytecode
line table) and an inspector closure that snapshots frames, local
slot values and captured output on demand. Ordinary `run_module`
execution pays nothing for it. The CLI (`cli/src/debug.rs`) owns
all policy: breakpoints, step/next, the REPL.

Pausing is line-based. A *place* is (task, function, line, depth)
of the next instruction; execution pauses when the place changes
into a breakpoint or step target, so a line with many instructions
pauses once per visit and loop breakpoints hit once per iteration.
Returning into a breakpoint line from a deeper call (the store
after `let total = add(x, y);`) does not re-hit it, and `next`
over a call lands on the following line. MIR prologue/scope-drop
instructions carry the `fn` declaration line; those are treated as
noise between statements (unless a breakpoint is set there), so
stepping goes statement to statement.

Local names come from MIR (bytecode slots have no names); the CLI
maps each bytecode function to its MIR body — same order, same
slot indices — and shows parameters plus locals whose declaration
line has passed. Shadowed names resolve to the innermost
declaration. Values are formatted by the VM (strings unquoted,
aggregates as `Name(field, ...)`, arrays/vectors as `[1, 2]`).

## Limits, honestly

- **VM only.** No native-target debugging, no attach to a running
  process, no DAP/editor protocol.
- **No expression evaluation.** `print` shows a local by name in
  the top frame only; there is no `print x + 1`, no field/index
  access, no modifying variables, no watchpoints or conditional
  breakpoints.
- **Line granularity.** Breakpoints and stepping are per source
  line; several statements on one line pause once. A local
  declared on the current line is not shown until execution moves
  past that line (parameters always show).
- **Line table has no file identity.** Breakpoints by bare line
  match that line in *every* file; use `break <file>:<line>` to
  scope one. `list`/`where`/banners do know each function's file
  (from MIR spans), so they show the right source.
- **Tasks:** the hook observes whichever task the scheduler runs,
  so breakpoints can hit in spawned tasks; `where`/`locals` show
  that task's stack. There is no per-task control.
- **Output interleaving:** stdout and stderr are captured
  separately by the VM; at a pause, new stdout is shown, then new
  stderr — exact interleaving is not recoverable.
- **Speed:** the hook runs per instruction; compute-heavy
  programs run slower under the debugger, and the usual VM
  instruction limit still applies.
