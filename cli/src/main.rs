//! `nexac` binary: thin wrapper over `nexa_cli::run_nexac`.

#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(nexa_cli::run_nexac(&args));
}
