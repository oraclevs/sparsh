# Sparsh Phase 5 performance observations

Measured on 2026-10-11 with `/home/occ/.cargo/bin/sparsh`, a release build of the current working tree. The installed binary and `target/release/sparsh` had the same SHA-256 digest, `8abe6f627bbd0d5abe93c6c33d217a6245c68ef6bbb8cc2517cc53430e241cbf`.

## Host condition

At the start of this phase, `df -h /home` reported 215 GiB used of 238 GiB, 21 GiB available (92%). `vmstat 1 3` showed roughly 4 GiB swap used and 7–18% I/O wait in sampled seconds. Another Rust project's `cargo test` and `rustc` ran during part of the work. These observations establish a loaded host, but do not attribute delay to any one process or filesystem.

## Real PTY baseline

The first three-run baseline with the installed Phase 4 binary and the existing benchmark fixture measured startup median/p95: plain empty 54.2/363.3 ms, native no modules 388.8/431.0 ms, native Rust callback 396.6/409.5 ms. Three samples are insufficient for a meaningful tail estimate.

After installing the Phase 5 release binary, a 12-run PTY sweep used a disposable home with the official `sparsh-prompts` package, active `modern-minimal`, no personal startup function, and a non-Git `/tmp` working directory. Times below are wall clock milliseconds from input submission to a settled prompt. They include command execution, prompt update, editor readiness, and terminal I/O.

| Case | Median | p95 |
| --- | ---: | ---: |
| Startup | 375.0 | 625.3 |
| `cd` | 29.7 | 54.1 |
| `cd ..` | 29.0 | 53.0 |
| `pwd` | 2.8 | 5.3 |
| `echo hello` | 2.9 | 13.4 |
| `true` | 5.3 | 13.3 |
| `false` | 5.6 | 81.3 |
| Empty input | 3.0 | 4.4 |

One trace-enabled run reported `cd` submission at 0.287 ms and native prompt engine work at 1.88 ms, while the pre-read path spent 45.56 ms before native prompt work. A following `pwd` had 0.534 ms submission, 5.15 ms engine work, and 2.68 ms before native prompt work. This locates the observed `cd` delay outside command execution and native module rendering in that sample. Trace mode adds overhead; these figures are diagnostic, not comparable to the untraced PTY medians.

The current personal configuration runs `nitch` on startup. The existing benchmark helper returned before the first usable prompt and queued later commands behind it, so its personal-config command timings were invalid and excluded. Real PTY smoke checks of that configuration passed. During one reload under the loaded host, the Git detector hit its existing deadline and printed a timeout; the shell remained usable and recovered on the next prompt.

## Remaining measurements

No quiet-host run, Git and language project matrix, cold versus warm cache matrix, separate editor-readiness distribution, or reliable personal-config p95 exists yet. No performance improvement claim is made from these samples. The earlier Phase 3 benchmark used a different host load and fixture, so it is context, not a direct before/after comparison.
