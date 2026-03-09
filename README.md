# LIME

## Dependencies
- Up-to-date C++ and Rust toolchains
- COIN-OR CBC solver

Rust 1.85.0 or newer is required because the workspace uses edition 2024.

On Ubuntu/Debian, install the CBC development package so the linker can find
`libCbcSolver`:

```bash
sudo apt update
sudo apt install coinor-libcbc-dev
```

## Reproducing Results
```
// Create binary
git submodule update --init --recursive
mkdir build
cd build
cmake .. -DCMAKE_BUILD_TYPE=Release
make lime_gp_benchmark

// Minimal mockturtle equivalence example
make mockturtle_equiv_example
./mockturtle_equiv_example

// Run benchmarks
cd ..
cd bench
cargo run --bin bench-script
// wait for out-TIMESTAMP.json to be created after benchmarks finish
```

## Interesting Files and Folders
- `src/gp_benchmark_main.cpp`: Benchmark entrypoint
- `crates/generic`: Main implementation
  - `crates/generic/mod.rs`: Rust-side optimization & code generation entrypoint
  - `crates/generic/definitions.rs`: Architecture defintions
- `crates/[generic-def | macros]`: ADL
