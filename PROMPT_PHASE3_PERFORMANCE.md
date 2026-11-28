# Native prompt Phase 3 performance

Measured 2026-10-11 in PTYs on the local Linux development host. The benchmark records elapsed time from sending a command to receiving a settled prompt, including parsing, expansion, execution, shell state updates, prompt evaluation, rendering, and terminal I/O. Startup includes configuration and package loading. These are local samples, not a cross-machine guarantee.

## Bottleneck and fix

With `SPARSH_PROMPT_PROFILE=1`, the prior 510–730 ms command delay was inside `Session::submit_streaming`: `submit_statement` took 373–724 ms while native rendering took about 0.2–0.3 ms. Job polling was 6–9 µs, name splitting 80–130 µs, and statement splitting 140–220 µs. The expensive branch used `eval_shell_plan_with_context` to compile the loaded SPA configuration and import graph for a literal shell command.

The command path now calls `spar::parse_shell_plan` for literal commands and retains the existing evaluator for dynamic shell syntax and parse failures. Alias, function, and structured command dispatch still precede this branch. A focused equivalence test passes. Gated trace output now prints exclusive `poll_jobs`, `split_names`, and `split_statements` phases and per-statement inclusive time. The editor trace includes prompt loading, context preparation, engine work, output conversion, and time before input read. PTY elapsed time is the inclusive user-visible measure; trace output itself adds overhead and was disabled for the samples below.

## Release results

Command: `SPARSH_BIN=$PWD/target/release/sparsh SPAR_BIN=/home/occ/Projects/Rust/occ_lang/spar/target/debug/spar SPARSH_SDK_PATH=/home/occ/Projects/Spar/SparLibs/sparsh SPARSH_THEMES_PATH=/home/occ/Projects/Spar/SparLibs/sparsh-themes SPARSH_DETECTORS_PATH=/home/occ/Projects/Spar/SparLibs/sparsh-detectors python3 tests/tty/bench_native_prompt.py --runs 12` from `sparsh/`. Each case has 12 fresh shells. “Second redraw” is the second `echo` in a shell.

| Case | Startup median / p95 | Second redraw median / p95 |
| --- | ---: | ---: |
| Built-in prompt, empty directory | 51.7 / 94.8 ms | 1.9 / 2.4 ms |
| Native, no modules | 211.4 / 356.1 ms | 1.5 / 4.4 ms |
| Native, Rust callback | 271.6 / 479.9 ms | 1.6 / 2.1 ms |
| Native, Git and Rust callbacks | 441.9 / 567.9 ms | 24.3 / 27.2 ms |

A separate 12-run release PTY command sweep recorded command-to-prompt median / p95 in ms: built-in empty 1.3 / 2.5; built-in `pwd` 1.5 / 1.8; built-in external `true` 2.7 / 72.8; native empty 1.5 / 2.0; native `pwd` 1.7 / 2.3; native external `true` 3.2 / 3.5; native `git status --short` in a repository with the Rust module 4.0 / 4.8. The external-command p95 contains one host-load outlier; more runs are needed to characterize tails.

## Debug comparison

The same `bench_native_prompt.py --runs 12` with `SPARSH_BIN=$PWD/target/debug/sparsh` measured second redraw median / p95: built-in 4.5 / 5.7 ms; native no modules 3.1 / 5.5 ms; native Rust 3.3 / 4.8 ms; native Git and Rust 26.9 / 28.9 ms. Startup medians / p95 were 73.8 / 98.6, 806.0 / 2028.1, 963.1 / 1027.9, and 987.0 / 1149.4 ms, respectively.

The prior debug report recorded 524.0 ms native no-module and 480.2 ms native Rust second-redraw medians using this PTY benchmark. Current values are 3.1 and 3.3 ms, respectively. These observations strongly support the command-path fix; host load and build state differed across runs. Release rendering alone was never used as the improvement claim.

An isolated callback fixture with a reused worker measured release startup median / p95 76.0 / 284.2 ms and second redraw 1.4 / 6.9 ms with its default cache. With `cacheMs: 0`, startup was 80.6 / 103.0 ms, first redraw 5.6 / 10.4 ms, and second redraw 5.4 / 9.7 ms. These include the full shell and PTY path.

## Limits

The measurements use a small temporary Git repository and a fake `rustc`; large or heavily loaded repositories were not benchmarked. The Git detector has a 500 ms subprocess deadline and 64 KiB output cap. Native startup still loads SPA packages and is materially slower than built-in startup. Slow isolated callbacks block prompt readiness until their deadline or result; the worker is killed and reaped when the deadline expires.
