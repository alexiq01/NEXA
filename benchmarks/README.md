# NEXA Benchmarks

Programs in `nexa/` (with C/Rust equivalents in `c/` and `rust/` where
fair) and a runner that verifies identical output across targets and
times repeated runs.

```sh
cargo build --release
python3 benchmarks/run.py --runs 7 --json results.json
```

See [docs/benchmarks.md](../docs/benchmarks.md) for methodology,
published results and caveats.
