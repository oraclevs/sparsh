# Native prompt performance and regression check

Measured on 2026-10-11 with the debug `sparsh` binary on an Intel Core i5-8350U (4 cores, 8 threads), 15 GiB RAM, Linux 7.2.9-arch1-1. The machine was shared with concurrent development work, so the p95 values include host contention. Each case used a fresh PTY shell. The benchmark installed SPA packages before starting its timer and used a fake `rustc` that prints `rustc 1.98.1 (test)`. An initial Git repository had no commit. Redraw samples ran `echo BENCH_n` and `echo WARM_n`; latency ends when the next prompt has arrived. The benchmark waits 80 ms for quiet output, but excludes that wait from the recorded duration.

Run from `sparsh/`:

```sh
PYTHONDONTWRITEBYTECODE=1 \
SPARSH_BIN="$PWD/target/debug/sparsh" \
SPAR_BIN="$(realpath ../spar/target/debug/spar)" \
SPARSH_SDK_PATH=/home/occ/Projects/Spar/SparLibs/sparsh \
SPARSH_THEMES_PATH=/home/occ/Projects/Spar/SparLibs/sparsh-themes \
SPARSH_DETECTORS_PATH=/home/occ/Projects/Spar/SparLibs/sparsh-detectors \
python3 tests/tty/bench_native_prompt.py --runs 12
```

`bench_native_prompt.py` reports nearest-rank p95 in milliseconds. These are process startup and interactive command-to-prompt timings, not pure renderer timings. Package installation, fixture creation, and Python setup are excluded; the `echo` command itself is included in redraw timings.

## PTY samples before the native fallback optimization

The first 12-run pass completed for plain, Rust callback, and Git+Rust cases:

| Case | Startup median / p95 | First redraw median / p95 | Second redraw median / p95 |
| --- | ---: | ---: | ---: |
| Plain empty directory | 61.3 / 104.7 ms | 15.5 / 27.8 ms | 19.3 / 35.0 ms |
| Native Rust callback in Rust project | 1144.5 / 1745.7 ms | 490.9 / 632.6 ms | 448.2 / 615.4 ms |
| Native Git+Rust in initial Git repo | 1345.8 / 7931.5 ms | 457.2 / 1506.9 ms | 485.3 / 1288.6 ms |

A second pass added an empty native module list to isolate callback cost. It completed eight samples per case before the Git+Rust case failed:

| Case | Startup median / p95 | First redraw median / p95 | Second redraw median / p95 |
| --- | ---: | ---: | ---: |
| Plain empty directory | 64.1 / 138.2 ms | 16.1 / 26.7 ms | 16.3 / 25.8 ms |
| Native, no enabled modules | 1244.6 / 2571.5 ms | 515.7 / 728.8 ms | 576.7 / 795.2 ms |
| Native Rust callback | 1052.6 / 1218.5 ms | 452.9 / 546.9 ms | 451.2 / 520.1 ms |

The no-module case was as slow as the Rust callback case. In a separate PTY run, `prompt timings` reported the Rust module at 24.229 ms cold and 0.031 ms cached. Its measured callback and render portions were 15.000 ms and 9.128 ms on the cold run. Module cost alone does not explain the complete redraw latency. Code inspection found that the REPL constructs the built-in prompt, including Git and system samples, before replacing it with native output. The lead integrator moved that work to the fallback branch. The follow-up run below shows no material latency gain, so that extra work was not the main measured cost.

The eight-run Git+Rust pass stopped on sample 8: SPA reported that `gitModule` and `rustModule` were not exported by `sparshDetectors` during an interactive `echo`. The 12-run pass completed, but the benchmark did not yet reject such prompt errors. The script now fails fast on resolver or prompt errors; rerun Git measurements after package resolution is stable. Do not use these Git numbers as proof of snapshot cost.

## PTY samples after the native fallback optimization

The updated debug binary was rebuilt with `cargo build --quiet` and measured with `--runs 12 --skip-git`:

| Case | Startup median / p95 | First redraw median / p95 | Second redraw median / p95 |
| --- | ---: | ---: | ---: |
| Plain empty directory | 74.9 / 101.2 ms | 19.6 / 26.5 ms | 18.7 / 31.0 ms |
| Native, no enabled modules | 1210.9 / 1404.1 ms | 537.2 / 816.8 ms | 524.0 / 976.5 ms |
| Native Rust callback | 1171.8 / 2526.8 ms | 512.8 / 1032.7 ms | 480.2 / 987.7 ms |

The native no-module and Rust medians remain close. Moving built-in prompt construction out of the native path did not produce a measurable gain on this host. Startup and redraw are still much slower than the plain shell, but this PTY probe cannot identify the exact internal phase. Add internal timers around configuration and package loading, session command execution, native detection, and renderer calls before choosing another optimization.

## Regression checks during this measurement

- `cd sparsh && cargo test --workspace --quiet` ran. The `sparsh-core` library portion had 427 passed, 3 failed, 1 ignored, and stopped the workspace run. The failures were two package completion tests (`import_braces_work_across_lines_and_for_packages`, `std_fs_package_lists_a_known_export`) and a Starship preset test that exceeded its 300 ms timeout. All three passed when rerun individually in sequence. The full workspace suite is therefore unverified under the current shared load.
- `cd spar && cargo test --quiet` ran: 1,381 passed, 14 failed, 1 ignored. Thirteen failures match the earlier baseline: one formatter, one loader, and eleven typechecker fixtures using removed struct bindings. The extra `engine::tests::native_redirections_support_generic_fds_order_and_both_streams` failure was an `sh` spawn error (`EBADF`) and passed its isolated rerun (1/1, 0.05 s). No new deterministic SPA failure was established by this run.

The benchmark does not yet separate configuration parsing from package resolution, renderer processing from REPL overhead, theme switching, resize, large repositories, or community callbacks. The next performance run should use a release binary on an otherwise idle host. Internal phase timers are justified by the persistent native no-module cost. Repeat Git measurements after package resolution is stable.

## Final serial regression rerun

After concurrent benchmark work ended, `cargo test --workspace --quiet -- --test-threads=1` passed across the Sparsh workspace: 430 core tests passed with one ignored, 231 UI tests passed, and all remaining integration tests passed. The earlier parallel Starship timeout was not reproducible in this serial run. `cd ../spar && cargo test --quiet -- --test-threads=1` returned the established SPA baseline of 1,382 passed, 13 failed, and one ignored. The 13 failures are one formatter test, one import-loader test, and 11 typechecker fixtures that use removed struct type bindings. No additional deterministic failure appeared.
