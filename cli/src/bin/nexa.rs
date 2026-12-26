//! `nexa` binary: the interactive REPL (see `nexa_cli::repl`).

#![forbid(unsafe_code)]

use std::io::IsTerminal as _;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {}
        Some("--version" | "-V" | "version") => {
            println!("nexa {}", nexa_cli::VERSION);
            return;
        }
        Some("--help" | "-h" | "help") => {
            println!(
                "nexa — interactive NEXA REPL\n\n\
                 Usage: nexa [--help] [--version]\n\n\
                 Reads declarations, statements and expressions line by line\n\
                 and evaluates them on the VM. :help inside the REPL lists\n\
                 its commands. Piped input works without prompts."
            );
            return;
        }
        Some(other) => {
            eprintln!("error: unknown argument `{other}` (nexa takes no arguments; try --help)");
            std::process::exit(2);
        }
    }
    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let mut input = stdin.lock();
    let mut output = std::io::stdout().lock();
    std::process::exit(nexa_cli::run_repl(&mut input, &mut output, interactive));
}
