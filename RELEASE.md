# Beta installation

The source installer checks for Git, Rust, Cargo, and a C compiler before downloading anything. It clones the Spar compiler, language server, shell, their local Rust dependencies, and `oraclevs/spar-libraries`. It builds `spar`, `spar-ls`, `sparsh`, and the TCP native module for the host, then installs the binaries, standard library sources, and the one first-party `sparsh` package.

```sh
curl -fsSLo install-spar-beta.sh https://raw.githubusercontent.com/oraclevs/sparsh/beta-2026-12/install-from-source.sh
bash install-spar-beta.sh
```

The default binary directory is `~/.local/bin`. Set `SPAR_BIN_DIR` to choose another directory. Standard library and package sources go under `$SPA_HOME` when it is set, or `$XDG_DATA_HOME/spar` (`~/.local/share/spar` by default). The installers save any existing binaries as `NAME.backup.TIMESTAMP.PID` before replacing them. The source installer also backs up a previous `stdlib/` or `libraries/` directory.

The installer uses the `beta-2026-12` branches of Spar, Sparsh, spar-ls, spar-process, and spar-libraries; it uses `main` for spar-command and SCOC. Set `SPAR_SOURCE_REF`, `SPARSH_SOURCE_REF`, `SPAR_LS_SOURCE_REF`, `SPAR_PROCESS_SOURCE_REF`, or `SPAR_LIBRARIES_SOURCE_REF` to test another revision. The matching standard library check stops installation if Spar and spar-libraries disagree.

Package sources are available locally under the Spar data directory. Spar's package manager still owns project dependencies and its global store. The six older individual GitHub package branches use an incompatible manifest layout. With the default data directory, add the installed beta package source by path:

```sh
spar add args "path:$HOME/.local/share/spar/libraries/spar-args"
spar install --offline
```

The beta installer builds the TCP native module in the installed library copy; add TCP from that local path when you need it (for example, `spar add tcp "path:$HOME/.local/share/spar/libraries/spar-tcp"` with the default data directory).

The source installer needs Rust and a C compiler during the beta. It currently targets Unix hosts supported by the TCP build script. A separate prebuilt archive is available for Linux x86_64 GNU; its installer requires no compiler.

## Prebuilt archive

Run `bash build-toolchain.sh` from the Sparsh repository to build a target-named archive and SHA-256 sidecar under `dist/`. The archive contains the three binaries and matching standard library sources.

```sh
bash install-beta.sh dist/spar-toolchain-<version>-sparsh-<version>-<target>.tar.gz
```

For the verified Linux x86_64 GNU archive, download the archive and checksum from this GitHub prerelease. Download the matching installer from the release tag:

```sh
curl -fLO https://github.com/oraclevs/sparsh/releases/download/v2.0.1-beta.1/spar-toolchain-0.6.4-beta.1-sparsh-2.0.1-beta.1-x86_64-unknown-linux-gnu.tar.gz
curl -fLO https://github.com/oraclevs/sparsh/releases/download/v2.0.1-beta.1/spar-toolchain-0.6.4-beta.1-sparsh-2.0.1-beta.1-x86_64-unknown-linux-gnu.tar.gz.sha256
curl -fsSLo install-beta.sh https://raw.githubusercontent.com/oraclevs/sparsh/v2.0.1-beta.1/install-beta.sh
sha256sum -c spar-toolchain-0.6.4-beta.1-sparsh-2.0.1-beta.1-x86_64-unknown-linux-gnu.tar.gz.sha256
bash install-beta.sh ./spar-toolchain-0.6.4-beta.1-sparsh-2.0.1-beta.1-x86_64-unknown-linux-gnu.tar.gz
```

The prebuilt archive includes `share/sparsh/packages/sparsh` with its manifest and source. `install-beta.sh` copies it to `$XDG_DATA_HOME/sparsh/releases/<install-id>/packages/sparsh`; new XDG configurations resolve that package offline. Existing configuration and history are left in place. Older first-party packages remain only as migration sources; new V1 configuration depends on this one package.
