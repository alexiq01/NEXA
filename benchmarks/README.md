# NEXA Benchmarks

Programs in `nexa/` (with C/Rust equivalents in `c/` and `rust/` where
fair) and a runner that verifies identical output across targets and
times repeated runs.

```sh
cargo build --release
python3 benchmarks/run.py --runs 7 --json results.json   # core suite
python3 benchmarks/run.py --all --json results.json      # + compile
        # times, binary/WASM sizes, std::web requests/sec
python3 benchmarks/run.py --only fib,dyn_dispatch        # subset
python3 benchmarks/run.py --web                          # web only
```

Core benchmarks: `fib`, `sieve`, `strings`, `sort`, `channel`,
`ffi` (native only), `startup`, plus the v1.0 additions
`closure_fib` (recursive closure), `dyn_dispatch` vs
`static_dispatch` vs `generic_dispatch` (1M trait-method calls each),
and `async_spawn` vs `async_group` (2,000 async tasks each).
`nexa/web_server.nx` is the minimal `std::web` server used by the
`--web` section; it serves forever and is not part of the core suite.

See [docs/benchmarks.md](../docs/benchmarks.md) for methodology,
published results and caveats.
