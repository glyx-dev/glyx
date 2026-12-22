# JS engine benchmark

Times a React update of 1,000 rows (6,000 host calls) in the V8 the runtime ships, with the flags the runtime sets. No window is opened.

```sh
bun install
bun build benches/js-engine/app.jsx --minify --format=iife --define process.env.NODE_ENV='"production"' --outfile target/js-bench.js
cargo run --release -p glyx-runtime --example js_bench -- target/js-bench.js
GLYX_NO_JIT=1 cargo run --release -p glyx-runtime --example js_bench -- target/js-bench.js   # interpreter only, as in 0.2.2
```

PowerShell: `$env:GLYX_NO_JIT=1` before the last command, `Remove-Item Env:GLYX_NO_JIT` after it.

Compare medians from several runs on an idle machine. The tree-walk measurement is a test: `frame_walk_cost` in `crates/glyx-core/src/layout.rs`.
