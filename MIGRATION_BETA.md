# Migrating to the Sparsh 2.0.1 beta

This beta changes configuration and pipeline behavior. Keep a copy of your current configuration and an independent way to start your previous shell before making Sparsh a login shell.

## Configuration

New configuration uses a `configure() -> ShellConfig` function from the first-party `sparsh` package. The [configuration examples](examples/config.spar) and [source installer](install-from-source.sh) show the package layout. Existing XDG `SparshConfig` files and configurations already migrated to the older four-package setup remain loadable. Legacy `~/.sparsh` files are migration sources; Sparsh does not load them as a second active configuration.

Run `config migrate` explicitly to import legacy configuration. If a new configuration fails validation, the current compiled generation remains active. Use `config status` and `config doctor` to inspect it; `config rollback [ID]` selects an earlier validated generation without changing `.spar` source files. Start with `sparsh --safe` if the active configuration prevents normal startup.

## Commands and pipelines

The `|` operator carries bytes or structured values. Use explicit adapters at a byte/value boundary; Sparsh does not infer a format from command output. See the [pipeline examples](SPARSH_2_PIPELINES.md).

The former `z` history is replaced by `cd` bookmarks. `cd --migrate-z` imports old aliases into bookmarks; visit history is left in place. Existing paths take precedence over implicit bookmark names.

The [beta installer](RELEASE.md) backs up binaries before replacing them. Restore the matching previous binary if you need to return to the older shell, and keep your old configuration separately until the migration is verified.
