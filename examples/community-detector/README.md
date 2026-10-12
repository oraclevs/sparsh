# Community detector example

This package detects a `justfile` in the current directory. It returns a label, not a made-up tool version. The module is not built into Sparsh.

In a package manifest, set `sparsh` to the installed SDK package path. Run `spar install` in this package, then add a path dependency for this package to `~/.sparsh/spar.package.spar`. Import `justModule` from that dependency, add `justModule()` to `modules`, and add `community-example/just` to `enabled`.

The PTY test builds this package in a temporary directory and installs it through the SPA package manager. It then imports the module into a live Sparsh session without recompiling the shell.
