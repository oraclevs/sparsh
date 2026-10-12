//! Evaluate a SPA configuration source with imports relative to its file.

use std::path::Path;

pub(crate) fn emit(source: &str, path: &Path) -> Result<serde_json::Value, String> {
    let base = path.parent().ok_or("SPA source has no parent directory")?;
    let mut engine = spar::Engine::default()
        .with_base_dir(base)
        .with_package_command("pkg");
    if let Some(root) = base
        .ancestors()
        .find(|dir| dir.join("spar.package.spar").is_file())
    {
        let lock = root.join(spar::package::PACKAGE_LOCK_FILE);
        if lock.is_file() {
            let lockfile = spar::package::Lockfile::read(&lock)
                .map_err(|error| format!("{}: {error}", lock.display()))?;
            let store = spar::package::PackageStore::new(spar::package::StorePaths::from_env());
            engine = engine.with_locator(spar::package::ModuleLocator::for_root(lockfile, store));
        }
    }
    let compilation = engine.emit_source(source);
    if !compilation.errors.is_empty() {
        return Err(compilation
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"));
    }
    spar::emit::build_emit_json(
        compilation
            .result
            .as_ref()
            .ok_or("SPA source did not evaluate")?,
        compilation
            .symbols
            .as_ref()
            .ok_or("SPA source did not resolve")?,
    )
}
