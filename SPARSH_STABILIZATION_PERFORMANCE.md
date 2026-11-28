# Installed Sparsh performance — 2026-10-12

Measurements used installed SHA-256 `8336e6ccba46d62014430072a69ac067e69f3007cf44dd41f07445f049df47a7`; the final installed build is `e5cea037ba8b6d0cba1143d238c83ad412cf456d3cf84ee70533e16579674304` (prompt argument errors and the stale phase4 version label changed afterward).

Host at measurement: `/home` 93% used, 18 GiB free; 939 MiB swap used; Linux I/O pressure `full avg10=49.12%`, `some avg10=54.54%`. These conditions can distort tail latency. Inode counts were unavailable from this filesystem.

Eight real PTY runs per fixture, milliseconds. Startup ends when terminal output settles; redraw ends when the prompt returns. No persistent compiled-config cache exists, so these are source-loaded starts.

| Fixture | Startup median / p95 | First redraw median / p95 | Second redraw median / p95 |
|---|---:|---:|---:|
| Empty config | 40.1 / 47.7 | 1.8 / 2.8 | 1.6 / 4.2 |
| Native, no modules | 328.3 / 2662.1 | 1.6 / 1.8 | 1.5 / 1.6 |
| Native Rust | 494.0 / 1363.9 | 2.6 / 3.2 | 2.3 / 3.0 |
| Native Git + Rust | 295.5 / 516.0 | 8.5 / 110.1 | 10.5 / 12.3 |

A copied real configuration with saved Minimal profile measured startup 1314.3 / 1440.5, `pwd` 2.3 / 2.8, and external `/usr/bin/true` 6.5 / 9.5. Its first `echo` measured 595.1 / 870.0; startup `nitch` and prompt initialization can overlap this measurement, so it is not a clean steady-state command latency. A copied Rich Developer profile in the repository hit Git and Rust detector deadlines under the same I/O pressure; the harness correctly treated prompt errors as failures, so no rich-profile latency is claimed.

The Git and Rust detectors fail gracefully on timeout but can still consume their deadline before the next prompt. This is a remaining performance issue, particularly without compiled configuration reuse.
