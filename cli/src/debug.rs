//! `nexac debug`: a stdin/stdout debugger REPL over the VM debug
//! hook (`nexa_vm::run_module_debug`). See `docs/debugger.md` for
//! the protocol and its honest limits.
//!
//! The debugger pauses before the first instruction so breakpoints
//! can be set before `run`. After that it pauses on breakpoint
//! lines, on `step` (next source line, into calls) and on `next`
//! (next source line at the same or a shallower call depth).
//! Pausing is line-based: a location is the (task, function, line,
//! depth) of the next instruction, and execution pauses when that
//! location *changes* into a breakpoint/step target, so a line
//! executing many instructions pauses once per visit, loops
//! included.
//!
//! Local names come from MIR (bytecode slots have no names); the
//! caller supplies one [`FunctionInfo`] per bytecode function, in
//! the same order, with the source text of the file each function
//! came from. Values are formatted by the VM.

use std::io::{BufRead, Write};

use nexa_vm::{DebugAction, DebugLocation, DebugSnapshot};

/// Per-function debug info supplied by the caller.
#[derive(Clone, Debug)]
pub struct FunctionInfo {
    pub name: String,
    /// Display name of the source file (basename), used in banners
    /// and `break <file>:<line>`.
    pub file: String,
    /// Full source text of that file, for `list`.
    pub source: String,
    /// Line of the `fn` declaration. MIR prologue/scope-drop
    /// instructions carry this span, so the debugger treats it as
    /// noise between statements (unless a breakpoint is set there):
    /// stepping goes statement to statement, not back to the `fn`
    /// line between each one. 0 when unknown.
    pub decl_line: u32,
    /// Local slot names with declaration lines and whether the slot
    /// is a parameter, in slot order; `None` for compiler
    /// temporaries and the return place. A non-parameter local is
    /// shown once execution passes its declaration line.
    pub locals: Vec<Option<(String, u32, bool)>>,
}

const HELP: &str = "commands:\n  \
    break <line> | break <file>:<line>   set a breakpoint (b)\n  \
    breakpoints                          list breakpoints\n  \
    delete <line> | delete <file>:<line> remove breakpoints (d)\n  \
    run | continue                       run until a breakpoint or exit (r, c)\n  \
    step                                 step to the next line, into calls (s)\n  \
    next                                 step over calls (n)\n  \
    locals | inspect                     show local variables\n  \
    print <var>                          show one local variable (p)\n  \
    list [line]                          show source around the current line (l)\n  \
    where                                show the call stack (bt)\n  \
    quit                                 stop the program and exit (q)\n";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Pause before the first instruction.
    Entry,
    Continue,
    Step,
    Next {
        depth: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Place {
    task: usize,
    function_index: usize,
    line: Option<u32>,
    depth: usize,
}

impl From<&DebugLocation> for Place {
    fn from(location: &DebugLocation) -> Self {
        Self {
            task: location.task,
            function_index: location.function_index,
            line: location.line,
            depth: location.depth,
        }
    }
}

/// The debugger state machine plus its REPL streams.
pub struct Debugger<R: BufRead, W: Write> {
    functions: Vec<FunctionInfo>,
    breakpoints: Vec<(Option<String>, u32)>,
    mode: Mode,
    previous: Option<Place>,
    /// Place of the last breakpoint pause. Returning into that same
    /// line from a deeper call (the store after `let total = add(..)`
    /// on the breakpoint line) does not re-hit the breakpoint;
    /// visiting another line at that depth re-arms it, so loops
    /// still hit every iteration.
    breakpoint_suppress: Option<Place>,
    /// Place execution resumed from with `next`; returning to that
    /// exact place from a deeper call is not a new line, so `next`
    /// over `let total = add(..)` lands on the following line.
    resume_place: Option<Place>,
    reader: R,
    writer: W,
    interactive: bool,
    greeted: bool,
    printed_stdout: usize,
    printed_stderr: usize,
    quit: bool,
}

impl<R: BufRead, W: Write> Debugger<R, W> {
    pub fn new(functions: Vec<FunctionInfo>, reader: R, writer: W, interactive: bool) -> Self {
        Self {
            functions,
            breakpoints: Vec::new(),
            mode: Mode::Entry,
            previous: None,
            breakpoint_suppress: None,
            resume_place: None,
            reader,
            writer,
            interactive,
            greeted: false,
            printed_stdout: 0,
            printed_stderr: 0,
            quit: false,
        }
    }

    /// Whether the user quit (or stdin hit EOF) before the program
    /// finished.
    #[must_use]
    pub fn quit(&self) -> bool {
        self.quit
    }

    /// Bytes of program stdout already shown at pauses; the caller
    /// prints the remainder when execution ends.
    #[must_use]
    pub fn printed_stdout(&self) -> usize {
        self.printed_stdout
    }

    #[must_use]
    pub fn printed_stderr(&self) -> usize {
        self.printed_stderr
    }

    /// VM debug hook: decide whether to pause before this
    /// instruction, and if so run the REPL until a resume command.
    pub fn on_instruction(
        &mut self,
        location: &DebugLocation,
        inspect: &dyn Fn() -> DebugSnapshot,
    ) -> DebugAction {
        let place = Place::from(location);
        // Prologue/epilogue noise on the `fn` declaration line:
        // skip without updating `previous`, so a statement line
        // either side of it is one visit, not two.
        if self.mode != Mode::Entry
            && place.line.is_some()
            && place.line
                == self
                    .functions
                    .get(place.function_index)
                    .map(|info| info.decl_line)
            && !self.at_breakpoint(place)
        {
            return DebugAction::Continue;
        }
        let transition = self.previous != Some(place);
        if let Some(suppressed) = self.breakpoint_suppress {
            if place.depth <= suppressed.depth
                && (place.function_index, place.line)
                    != (suppressed.function_index, suppressed.line)
            {
                self.breakpoint_suppress = None;
            }
        }
        let reason = if self.mode == Mode::Entry {
            Some("entry")
        } else if transition && self.breakpoint_suppress != Some(place) && self.at_breakpoint(place)
        {
            Some("breakpoint")
        } else if transition
            && place.line.is_some()
            && (self.mode == Mode::Step
                || (matches!(self.mode, Mode::Next { depth } if place.depth <= depth)
                    && self.resume_place != Some(place)))
        {
            Some("step")
        } else {
            None
        };
        self.previous = Some(place);
        let Some(reason) = reason else {
            return DebugAction::Continue;
        };
        if reason == "breakpoint" {
            self.breakpoint_suppress = Some(place);
        }
        let snapshot = inspect();
        let action = self.pause(reason, &snapshot);
        if matches!(self.mode, Mode::Next { .. }) {
            self.resume_place = Some(place);
        }
        action
    }

    fn at_breakpoint(&self, place: Place) -> bool {
        let Some(line) = place.line else {
            return false;
        };
        let file = self
            .functions
            .get(place.function_index)
            .map(|info| info.file.as_str());
        self.breakpoints.iter().any(|(break_file, break_line)| {
            *break_line == line
                && break_file
                    .as_deref()
                    .map_or(true, |wanted| Some(wanted) == file)
        })
    }

    fn function_info(&self, index: usize) -> Option<&FunctionInfo> {
        self.functions.get(index)
    }

    fn place_text(&self, function_index: usize, line: Option<u32>) -> String {
        let info = self.function_info(function_index);
        let name = info.map_or("<unknown>", |info| info.name.as_str());
        match (info, line) {
            (Some(info), Some(line)) => format!("{name} ({}:{line})", info.file),
            (_, Some(line)) => format!("{name} (line {line})"),
            _ => name.to_owned(),
        }
    }

    fn source_line(&self, function_index: usize, line: u32) -> Option<String> {
        self.function_info(function_index)?
            .source
            .lines()
            .nth(usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX))
            .map(str::to_owned)
    }

    /// Show program output produced since the last pause, then the
    /// pause banner. Program stderr is shown on the same stream,
    /// after stdout (the VM captures them separately, so exact
    /// interleaving is not recoverable).
    fn show_new_output(&mut self, snapshot: &DebugSnapshot) {
        // The VM's captured output only grows, but never slice on
        // trust: if a snapshot were shorter or the offset landed
        // mid-char, show the whole buffer instead of panicking.
        for (text, printed) in [
            (&snapshot.stdout, &mut self.printed_stdout),
            (&snapshot.stderr, &mut self.printed_stderr),
        ] {
            if text.len() > *printed {
                let from = if text.is_char_boundary(*printed) {
                    *printed
                } else {
                    0
                };
                let _ = write!(self.writer, "{}", &text[from..]);
                *printed = text.len();
            } else if text.len() < *printed {
                *printed = text.len();
            }
        }
    }

    fn pause(&mut self, reason: &str, snapshot: &DebugSnapshot) -> DebugAction {
        self.show_new_output(snapshot);
        if !self.greeted {
            self.greeted = true;
            let _ = writeln!(
                self.writer,
                "nexa debugger: type 'help' for commands, 'run' to start"
            );
        }
        if let Some(frame) = snapshot.frames.last() {
            let banner = match reason {
                "entry" => format!(
                    "paused at entry: {}",
                    self.place_text(frame.function_index, frame.line)
                ),
                "breakpoint" => format!(
                    "breakpoint hit: {}",
                    self.place_text(frame.function_index, frame.line)
                ),
                _ => format!(
                    "paused: {}",
                    self.place_text(frame.function_index, frame.line)
                ),
            };
            let _ = writeln!(self.writer, "{banner}");
            if let Some(line) = frame.line {
                if let Some(text) = self.source_line(frame.function_index, line) {
                    let _ = writeln!(self.writer, "{line} | {}", text.trim_end());
                }
            }
        }
        loop {
            if self.interactive {
                let _ = write!(self.writer, "(nexa-dbg) ");
            }
            let _ = self.writer.flush();
            let mut input = String::new();
            match self.reader.read_line(&mut input) {
                Ok(0) => {
                    let _ = writeln!(self.writer, "debugger: end of input, quitting");
                    self.quit = true;
                    return DebugAction::Abort;
                }
                Err(error) => {
                    // Includes invalid UTF-8 on stdin, which
                    // `read_line` reports as an I/O error.
                    let _ = writeln!(
                        self.writer,
                        "debugger: cannot read input ({error}), quitting"
                    );
                    self.quit = true;
                    return DebugAction::Abort;
                }
                Ok(_) => {}
            }
            if let Some(action) = self.command(input.trim(), snapshot) {
                return action;
            }
        }
    }

    /// Commands take at most one argument. Silently ignoring a
    /// second word would let `run junk` or `break 5 junk` do
    /// something the user did not quite ask for. Returns false
    /// (after printing the error) when the count is wrong.
    fn check_argument_count(
        &mut self,
        command: &str,
        argument: Option<&str>,
        extra: Option<&str>,
    ) -> bool {
        let takes_argument = matches!(
            command,
            "break" | "b" | "delete" | "d" | "print" | "p" | "list" | "l"
        );
        let known_no_argument = matches!(
            command,
            "help"
                | "h"
                | "breakpoints"
                | "run"
                | "r"
                | "continue"
                | "c"
                | "step"
                | "s"
                | "next"
                | "n"
                | "locals"
                | "inspect"
                | "where"
                | "bt"
                | "backtrace"
                | "quit"
                | "q"
        );
        if (takes_argument && extra.is_some()) || (known_no_argument && argument.is_some()) {
            let _ = writeln!(
                self.writer,
                "error: '{command}' takes {} (type 'help')",
                if takes_argument {
                    "one argument"
                } else {
                    "no arguments"
                }
            );
            return false;
        }
        true
    }

    /// Run one REPL command; `Some(action)` resumes or aborts
    /// execution, `None` stays paused.
    fn command(&mut self, input: &str, snapshot: &DebugSnapshot) -> Option<DebugAction> {
        let mut parts = input.split_whitespace();
        let command = parts.next().unwrap_or("");
        let argument = parts.next();
        let extra = parts.next();
        if !self.check_argument_count(command, argument, extra) {
            return None;
        }
        match command {
            "" => None,
            "help" | "h" => {
                let _ = write!(self.writer, "{HELP}");
                None
            }
            "break" | "b" => {
                self.cmd_break(argument);
                None
            }
            "breakpoints" => {
                self.cmd_breakpoints();
                None
            }
            "delete" | "d" => {
                self.cmd_delete(argument);
                None
            }
            "run" | "r" | "continue" | "c" => {
                self.mode = Mode::Continue;
                Some(DebugAction::Continue)
            }
            "step" | "s" => {
                self.mode = Mode::Step;
                Some(DebugAction::Continue)
            }
            "next" | "n" => {
                self.mode = Mode::Next {
                    depth: snapshot.frames.len(),
                };
                Some(DebugAction::Continue)
            }
            "locals" | "inspect" => {
                if command == "inspect" {
                    if let Some(frame) = snapshot.frames.last() {
                        let _ = writeln!(
                            self.writer,
                            "frame: {}",
                            self.place_text(frame.function_index, frame.line)
                        );
                    }
                }
                self.cmd_locals(snapshot);
                None
            }
            "print" | "p" => {
                self.cmd_print(argument, snapshot);
                None
            }
            "list" | "l" => {
                self.cmd_list(argument, snapshot);
                None
            }
            "where" | "bt" | "backtrace" => {
                for (index, frame) in snapshot.frames.iter().rev().enumerate() {
                    let _ = writeln!(
                        self.writer,
                        "#{index} {}",
                        self.place_text(frame.function_index, frame.line)
                    );
                }
                None
            }
            "quit" | "q" => {
                let _ = writeln!(self.writer, "quitting");
                self.quit = true;
                Some(DebugAction::Abort)
            }
            other => {
                let _ = writeln!(
                    self.writer,
                    "error: unknown command '{other}' (type 'help')"
                );
                None
            }
        }
    }

    /// Parse `<line>` or `<file>:<line>` (the `break`/`delete`
    /// argument). `Err` carries the message to show.
    fn parse_location(argument: &str) -> Result<(Option<String>, u32), String> {
        let (file, line_text) = match argument.rsplit_once(':') {
            Some((file, line)) if !file.is_empty() => (Some(file.to_owned()), line),
            _ => (None, argument),
        };
        let line = line_text.parse::<u32>().map_err(|_| {
            format!("error: '{argument}' is not a line number (usage: break <line> | break <file>:<line>)")
        })?;
        if line == 0 {
            return Err("error: line numbers start at 1".to_owned());
        }
        Ok((file, line))
    }

    fn cmd_delete(&mut self, argument: Option<&str>) {
        let Some(argument) = argument else {
            let _ = writeln!(self.writer, "usage: delete <line> | delete <file>:<line>");
            return;
        };
        let (file, line) = match Self::parse_location(argument) {
            Ok(location) => location,
            Err(message) => {
                let _ = writeln!(self.writer, "{message}");
                return;
            }
        };
        let before = self.breakpoints.len();
        // `delete <line>` removes every breakpoint on that line;
        // `delete <file>:<line>` only that file's.
        self.breakpoints.retain(|(break_file, break_line)| {
            !(*break_line == line
                && file
                    .as_ref()
                    .map_or(true, |wanted| break_file.as_ref() == Some(wanted)))
        });
        if self.breakpoints.len() < before {
            match &file {
                Some(file) => {
                    let _ = writeln!(self.writer, "deleted breakpoint at {file}:{line}");
                }
                None => {
                    let _ = writeln!(self.writer, "deleted breakpoint at line {line}");
                }
            }
        } else {
            match &file {
                Some(file) => {
                    let _ = writeln!(self.writer, "no breakpoint at {file}:{line}");
                }
                None => {
                    let _ = writeln!(self.writer, "no breakpoint at line {line}");
                }
            }
        }
    }

    fn cmd_breakpoints(&mut self) {
        if self.breakpoints.is_empty() {
            let _ = writeln!(self.writer, "no breakpoints");
            return;
        }
        for (file, line) in &self.breakpoints {
            match file {
                Some(file) => {
                    let _ = writeln!(self.writer, "breakpoint at {file}:{line}");
                }
                None => {
                    let _ = writeln!(self.writer, "breakpoint at line {line}");
                }
            }
        }
    }

    fn cmd_break(&mut self, argument: Option<&str>) {
        let Some(argument) = argument else {
            let _ = writeln!(self.writer, "usage: break <line> | break <file>:<line>");
            return;
        };
        let (file, line) = match Self::parse_location(argument) {
            Ok(location) => location,
            Err(message) => {
                let _ = writeln!(self.writer, "{message}");
                return;
            }
        };
        if !self.breakpoints.contains(&(file.clone(), line)) {
            self.breakpoints.push((file.clone(), line));
        }
        match &file {
            Some(file) => {
                let _ = writeln!(self.writer, "breakpoint set at {file}:{line}");
            }
            None => {
                let _ = writeln!(self.writer, "breakpoint set at line {line}");
            }
        }
    }

    /// Named locals of the top frame that are in scope at its line,
    /// shadowed names resolved to the innermost declaration.
    fn visible_locals(&self, snapshot: &DebugSnapshot) -> Vec<(String, String)> {
        let Some(frame) = snapshot.frames.last() else {
            return Vec::new();
        };
        let Some(info) = self.function_info(frame.function_index) else {
            return Vec::new();
        };
        let current_line = frame.line.unwrap_or(u32::MAX);
        let mut visible: Vec<(String, String)> = Vec::new();
        for (slot, value) in frame.locals.iter().enumerate() {
            let Some(Some((name, declared_line, is_param))) = info.locals.get(slot) else {
                continue;
            };
            if !is_param && *declared_line >= current_line {
                continue;
            }
            if let Some(existing) = visible.iter_mut().find(|(n, _)| n == name) {
                existing.1.clone_from(value);
            } else {
                visible.push((name.clone(), value.clone()));
            }
        }
        visible
    }

    fn cmd_locals(&mut self, snapshot: &DebugSnapshot) {
        let visible = self.visible_locals(snapshot);
        if visible.is_empty() {
            let _ = writeln!(self.writer, "(no locals in scope)");
            return;
        }
        for (name, value) in visible {
            let _ = writeln!(self.writer, "{name} = {value}");
        }
    }

    fn cmd_print(&mut self, argument: Option<&str>, snapshot: &DebugSnapshot) {
        let Some(name) = argument else {
            let _ = writeln!(self.writer, "usage: print <var>");
            return;
        };
        if let Some((name, value)) = self
            .visible_locals(snapshot)
            .into_iter()
            .find(|(local, _)| local == name)
        {
            let _ = writeln!(self.writer, "{name} = {value}");
        } else {
            let function = snapshot
                .frames
                .last()
                .map_or("<unknown>", |frame| frame.function.as_str());
            let _ = writeln!(self.writer, "error: no local named '{name}' in {function}");
        }
    }

    fn cmd_list(&mut self, argument: Option<&str>, snapshot: &DebugSnapshot) {
        let Some(frame) = snapshot.frames.last() else {
            return;
        };
        let Some(info) = self.function_info(frame.function_index).cloned() else {
            let _ = writeln!(self.writer, "(no source available)");
            return;
        };
        let center = match argument {
            Some(text) => match text.parse::<u32>() {
                Ok(line) if line >= 1 => line,
                _ => {
                    let _ = writeln!(
                        self.writer,
                        "error: '{text}' is not a line number (usage: list [line])"
                    );
                    return;
                }
            },
            None => frame.line.unwrap_or(1),
        };
        let total = u32::try_from(info.source.lines().count()).unwrap_or(u32::MAX);
        if center > total {
            let _ = writeln!(
                self.writer,
                "error: line {center} is past the end of {} ({total} lines)",
                info.file
            );
            return;
        }
        let start = center.saturating_sub(5).max(1);
        let end = center.saturating_add(5).min(total.max(1));
        for line in start..=end {
            let Some(text) = info
                .source
                .lines()
                .nth(usize::try_from(line - 1).unwrap_or(usize::MAX))
            else {
                continue;
            };
            let marker = if Some(line) == frame.line {
                "-> "
            } else if self.breakpoints.iter().any(|(file, break_line)| {
                *break_line == line && file.as_deref().map_or(true, |f| f == info.file)
            }) {
                "*  "
            } else {
                "   "
            };
            let _ = writeln!(self.writer, "{marker}{line:>4} | {}", text.trim_end());
        }
    }
}
