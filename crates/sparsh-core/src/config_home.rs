//! The XDG Sparsh configuration package, with explicit migration from `~/.sparsh`.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use spar::package::{
    commands, GitCommandProvider, Lockfile, ModuleLocator, NetworkPolicy, PackageKind,
    PackageManifest, PackageStore, StorePaths, PACKAGE_LOCK_FILE, PACKAGE_MANIFEST_FILE,
};

use crate::environment::EnvironmentService;

#[cfg(test)]
pub(crate) const BACKUP_EXISTS_NOTICE: &str =
    "~/.sparsh.bak exists; move it and restart to migrate";
pub(crate) const LEGACY_NOTICE: &str =
    "legacy configuration exists at ~/.sparsh; run `config migrate` to copy it to XDG";
const TEMPLATE: &str = include_str!("../templates/config.spar");
const PACKAGE_NAME: &str = "sparsh-config";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Prepared {
    AlreadyPackage,
    Seeded,
    #[cfg(test)]
    Migrated,
    LegacyKept {
        notice: String,
    },
}

#[derive(Debug)]
pub(crate) struct PrepareError {
    pub step: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub(crate) struct Migration {
    root: PathBuf,
    recovery_home: PathBuf,
    created_state_files: Vec<PathBuf>,
}

impl Migration {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Keep the validated copy for inspection while making another migration possible.
    pub(crate) fn rollback(self) -> Result<PathBuf, PrepareError> {
        std::fs::create_dir(&self.recovery_home)
            .map_err(|error| step_error("create migration recovery directory", error))?;
        let recovered_config = self.recovery_home.join("sparsh");
        if let Err(error) = std::fs::rename(&self.root, &recovered_config) {
            let _ = std::fs::remove_dir(&self.recovery_home);
            return Err(step_error("deactivate failed XDG config", error));
        }
        if !self.created_state_files.is_empty() {
            let recovered_state = self.recovery_home.join("state");
            std::fs::create_dir(&recovered_state)
                .map_err(|error| step_error("preserve migration state", error))?;
            for source in self.created_state_files {
                if std::fs::symlink_metadata(&source).is_err() {
                    continue;
                }
                let target = recovered_state.join(source.file_name().ok_or_else(|| {
                    step_error("preserve migration state", "state file has no name")
                })?);
                std::fs::rename(&source, &target)
                    .map_err(|error| step_error("preserve migration state", error))?;
            }
        }
        Ok(self.recovery_home)
    }
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "cannot migrate ~/.sparsh ({}): {}",
            self.step, self.message
        )
    }
}

impl std::error::Error for PrepareError {}

fn step_error(step: &'static str, error: impl std::fmt::Display) -> PrepareError {
    PrepareError {
        step,
        message: error.to_string(),
    }
}

pub(crate) fn root_for_home(home: &Path) -> PathBuf {
    home.join(".sparsh")
}

pub(crate) fn root_for(environment: &EnvironmentService) -> Option<PathBuf> {
    environment
        .get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            environment
                .get("HOME")
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .map(|config| config.join("sparsh"))
}

pub(crate) fn entry_for(environment: &EnvironmentService) -> Option<PathBuf> {
    root_for(environment).map(|root| root.join("config.spar"))
}

pub(crate) fn cache_root_for(environment: &EnvironmentService) -> Option<PathBuf> {
    environment
        .get("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            environment
                .get("HOME")
                .map(|home| PathBuf::from(home).join(".cache"))
        })
        .map(|cache| cache.join("sparsh"))
}

pub(crate) fn state_root_for(environment: &EnvironmentService) -> Option<PathBuf> {
    environment
        .get("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            environment
                .get("HOME")
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .map(|state| state.join("sparsh"))
}

/// Prepare only the canonical XDG package. A legacy tree is never loaded or
/// changed until the user requests migration.
pub(crate) fn prepare_for(
    environment: &EnvironmentService,
    store: &PackageStore,
) -> Result<Prepared, PrepareError> {
    let root =
        root_for(environment).ok_or_else(|| step_error("locate XDG config", "HOME is unset"))?;
    // Keep manifest creation and lockfile installation atomic across shell starts.
    let parent = root
        .parent()
        .ok_or_else(|| step_error("locate XDG config", "invalid root"))?;
    std::fs::create_dir_all(parent).map_err(|error| step_error("create XDG config", error))?;
    let _prepare_lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(parent.join(".sparsh-prepare.lock"))
        .map_err(|error| step_error("lock XDG config", error))?;
    if unsafe { libc::flock(_prepare_lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(step_error(
            "lock XDG config",
            std::io::Error::last_os_error(),
        ));
    }
    if root.join(PACKAGE_MANIFEST_FILE).is_file() {
        if !root.join("config.spar").is_file() {
            return Err(step_error(
                "load XDG config",
                format!("{} is missing", root.join("config.spar").display()),
            ));
        }
        let manifest_path = root.join(PACKAGE_MANIFEST_FILE);
        let source = std::fs::read_to_string(&manifest_path)
            .map_err(|error| step_error("read XDG manifest", error))?;
        let manifest = PackageManifest::parse(&source, &manifest_path)
            .map_err(|error| step_error("parse XDG manifest", error))?;
        if manifest.entry != Path::new("config.spar") {
            return Err(step_error(
                "load XDG manifest",
                "package entry must be config.spar",
            ));
        }
        return Ok(Prepared::AlreadyPackage);
    }
    if root.join("config.spar").is_file() {
        write_xdg_manifest_and_lock(&root, store, None)?;
        return Ok(Prepared::Seeded);
    }
    if root.exists() && contains_spar(&root) {
        return Err(step_error(
            "seed XDG config",
            format!("{} contains Spar files but no config.spar", root.display()),
        ));
    }
    if environment
        .get("HOME")
        .map(PathBuf::from)
        .is_some_and(|home| {
            let legacy = root_for_home(&home);
            legacy.join("sparsh.spar").is_file() || legacy.join("src/config.spar").is_file()
        })
    {
        return Ok(Prepared::LegacyKept {
            notice: LEGACY_NOTICE.to_string(),
        });
    }
    std::fs::create_dir_all(&root).map_err(|error| step_error("create XDG config", error))?;
    let package = first_party_config_package(environment)
        .map(Ok)
        .unwrap_or_else(|| crate::config_package::install_into(&root))
        .map_err(|error| step_error("prepare first-party package", error))?;
    std::fs::write(root.join("config.spar"), TEMPLATE)
        .map_err(|error| step_error("write config.spar", error))?;
    write_xdg_manifest_and_lock(&root, store, Some(&package))?;
    Ok(Prepared::Seeded)
}

/// Explicitly copy a legacy configuration into XDG. Validation runs in the
/// bounded config worker before the copy becomes visible to normal startup.
pub(crate) fn migrate_for(
    environment: &EnvironmentService,
    store: &PackageStore,
    exe: &Path,
) -> Result<Migration, PrepareError> {
    let home = environment
        .get("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| step_error("locate legacy config", "HOME is unset"))?;
    let legacy = root_for_home(&home);
    if !entry_for_home(&home).is_file() {
        return Err(step_error(
            "locate legacy config",
            "~/.sparsh has no configuration",
        ));
    }
    let root =
        root_for(environment).ok_or_else(|| step_error("locate XDG config", "HOME is unset"))?;
    if root.exists() {
        return Err(step_error(
            "copy legacy config",
            format!("{} already exists; nothing was overwritten", root.display()),
        ));
    }
    let parent = root
        .parent()
        .ok_or_else(|| step_error("locate XDG config", "invalid path"))?;
    std::fs::create_dir_all(parent).map_err(|error| step_error("create XDG directory", error))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| step_error("create migration directory", error))?
        .as_nanos();
    let staging_home = parent.join(format!(".sparsh-migration-{}-{nonce}", std::process::id()));
    let staging_root = staging_home.join("sparsh");
    if staging_home.exists() {
        return Err(step_error(
            "create migration directory",
            "temporary path already exists",
        ));
    }
    let mut created_state_files = Vec::new();
    let result = (|| {
        copy_dir_recursive(&legacy, &staging_root)
            .map_err(|error| step_error("copy legacy config", error))?;
        move_sources_to_root(&staging_root)?;
        rebase_manifest_dependencies(&staging_root, &legacy)?;
        write_xdg_manifest_and_lock(&staging_root, store, None)?;
        let outcome = crate::config_worker::run_for_config_home(
            exe,
            true,
            crate::watchdog::config_timeout(),
            Some(&staging_home),
            Some(&home),
        );
        if outcome != crate::config_worker::WorkerOutcome::Published {
            return Err(step_error(
                "validate configuration",
                format!("{outcome:?}; legacy configuration remains untouched"),
            ));
        }
        // Compiled paths point at staging; the first reload at XDG recompiles them.
        let cache = staging_root.join(".compiled");
        if cache.exists() {
            std::fs::remove_dir_all(&cache)
                .map_err(|error| step_error("discard staging cache", error))?;
        }
        let state_root = state_root_for(environment)
            .ok_or_else(|| step_error("locate XDG state", "HOME is unset"))?;
        if let Some(source) = legacy_theme_source(&legacy) {
            let target = crate::ThemeFileState::path_in(&state_root);
            if std::fs::symlink_metadata(&target).is_err() {
                let text = std::fs::read_to_string(&source)
                    .map_err(|error| step_error("read legacy theme", error))?;
                crate::theme_file::load_source(&text, &source)
                    .map_err(|error| step_error("validate legacy theme", error))?;
                std::fs::create_dir_all(&state_root)
                    .map_err(|error| step_error("create XDG state", error))?;
                use std::io::Write;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options
                    .open(&target)
                    .map_err(|error| step_error("write XDG theme", error))?;
                created_state_files.push(target);
                file.write_all(text.as_bytes())
                    .and_then(|()| file.sync_all())
                    .map_err(|error| step_error("write XDG theme", error))?;
            }
        }
        for name in ["prompt-profile", "prompt-theme", "prompt-modules-disabled"] {
            if let Some(path) = copy_legacy_preference(&legacy, &state_root, name)? {
                created_state_files.push(path);
            }
        }
        std::fs::rename(&staging_root, &root)
            .map_err(|error| step_error("activate XDG config", error))?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging_home);
    if result.is_err() {
        for path in &created_state_files {
            let _ = std::fs::remove_file(path);
        }
    }
    result.map(|()| Migration {
        root,
        recovery_home: staging_home,
        created_state_files,
    })
}

fn copy_legacy_preference(
    legacy: &Path,
    state_root: &Path,
    name: &str,
) -> Result<Option<PathBuf>, PrepareError> {
    let source = legacy.join(".compiled").join(name);
    let target = state_root.join(name);
    if !source.is_file() || source.is_symlink() || std::fs::symlink_metadata(&target).is_ok() {
        return Ok(None);
    }
    let bytes = std::fs::read(&source)
        .map_err(|error| step_error("read legacy prompt preference", error))?;
    if bytes.len() > 64 * 1024 {
        return Err(step_error(
            "validate prompt preference",
            format!("{} is too large", source.display()),
        ));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| step_error("validate prompt preference", error))?;
    if text.lines().any(|line| line.chars().any(char::is_control)) {
        return Err(step_error(
            "validate prompt preference",
            format!("{} contains control characters", source.display()),
        ));
    }
    std::fs::create_dir_all(state_root).map_err(|error| step_error("create XDG state", error))?;
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&target)
        .map_err(|error| step_error("write XDG prompt preference", error))?;
    if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&target);
        return Err(step_error("write XDG prompt preference", error));
    }
    Ok(Some(target))
}

fn legacy_theme_source(root: &Path) -> Option<PathBuf> {
    [
        root.join(".compiled/theme.generated.spar"),
        root.join("src/.generated/theme.generated.spar"),
        root.join("src/theme.generated.spar"),
    ]
    .into_iter()
    .find(|path| path.is_file() && !path.is_symlink())
}

fn move_sources_to_root(root: &Path) -> Result<(), PrepareError> {
    let src = root.join("src");
    if src.is_dir() {
        for entry in
            std::fs::read_dir(&src).map_err(|error| step_error("read legacy src", error))?
        {
            let entry = entry.map_err(|error| step_error("read legacy src", error))?;
            let target = root.join(entry.file_name());
            if target.exists() {
                return Err(step_error(
                    "move legacy sources",
                    format!("{} already exists", target.display()),
                ));
            }
            std::fs::rename(entry.path(), &target)
                .map_err(|error| step_error("move legacy sources", error))?;
        }
        std::fs::remove_dir(&src).map_err(|error| step_error("remove empty src", error))?;
    }
    let flat = root.join("sparsh.spar");
    let entry = root.join("config.spar");
    if !entry.exists() && flat.is_file() {
        std::fs::rename(flat, &entry).map_err(|error| step_error("rename legacy entry", error))?;
    }
    if !entry.is_file() {
        return Err(step_error("move legacy sources", "config.spar is missing"));
    }
    Ok(())
}

fn rebase_manifest_dependencies(root: &Path, legacy: &Path) -> Result<(), PrepareError> {
    let path = root.join(PACKAGE_MANIFEST_FILE);
    if !path.is_file() {
        return Ok(());
    }
    let source =
        std::fs::read_to_string(&path).map_err(|error| step_error("read manifest", error))?;
    let mut manifest = PackageManifest::parse(&source, &path)
        .map_err(|error| step_error("parse manifest", error))?;
    let entry_changed = manifest.entry != Path::new("config.spar");
    for request in manifest
        .dependencies
        .values_mut()
        .chain(manifest.overrides.values_mut())
    {
        if let Some(relative) = request.strip_prefix("path:") {
            if !Path::new(relative).is_absolute() {
                let source = legacy
                    .join(relative)
                    .canonicalize()
                    .map_err(|error| step_error("resolve legacy dependency", error))?;
                *request = format!("path:{}", source.display());
            }
        }
    }
    manifest.entry = PathBuf::from("config.spar");
    if entry_changed {
        std::fs::write(&path, manifest.render())
            .map_err(|error| step_error("write manifest", error))
    } else {
        manifest
            .write(&path)
            .map_err(|error| step_error("write manifest", error))
    }
}

/// Find a package shipped with the newest local release. A fresh HOME with no
/// installed release keeps a self-contained configuration that still loads.
fn first_party_config_package(environment: &EnvironmentService) -> Option<PathBuf> {
    let home = environment.get("HOME").map(PathBuf::from)?;
    let data = environment
        .get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let releases = data.join("sparsh/releases");
    let mut entries = std::fs::read_dir(releases)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    entries.into_iter().find_map(|release| {
        let package = release.join("packages/sparsh");
        let manifest_path = package.join(PACKAGE_MANIFEST_FILE);
        let source = std::fs::read_to_string(&manifest_path).ok()?;
        let manifest = PackageManifest::parse(&source, &manifest_path).ok()?;
        let config = std::fs::read_to_string(package.join("src/lib.spar")).ok()?;
        (manifest.name == "sparsh"
            && manifest.dependencies.is_empty()
            && package.join(&manifest.entry).is_file()
            && config.contains("export struct ShellConfig"))
        .then_some(package)
    })
}

fn write_xdg_manifest_and_lock(
    root: &Path,
    store: &PackageStore,
    first_party_package: Option<&Path>,
) -> Result<(), PrepareError> {
    let manifest_path = root.join(PACKAGE_MANIFEST_FILE);
    let fresh = !manifest_path.is_file();
    let mut manifest = if !fresh {
        let source = std::fs::read_to_string(&manifest_path)
            .map_err(|error| step_error("read manifest", error))?;
        PackageManifest::parse(&source, &manifest_path)
            .map_err(|error| step_error("parse manifest", error))?
    } else {
        commands::init(root, PACKAGE_NAME, PackageKind::Config)
            .map_err(|error| step_error("write manifest", error))?
    };
    manifest.entry = PathBuf::from("config.spar");
    if let Some(package) = first_party_package {
        let path = package.to_str().ok_or_else(|| {
            step_error(
                "link first-party package",
                "package path is not valid UTF-8",
            )
        })?;
        manifest
            .dependencies
            .insert("sparsh".into(), format!("path:{path}"));
    }
    if fresh {
        std::fs::write(&manifest_path, manifest.render())
            .map_err(|error| step_error("write manifest", error))?;
    } else {
        manifest
            .write(&manifest_path)
            .map_err(|error| step_error("write manifest", error))?;
    }
    let stub = root.join("src/config.spar");
    if stub.is_file() && std::fs::metadata(&stub).is_ok_and(|metadata| metadata.len() == 0) {
        std::fs::remove_file(&stub).map_err(|error| step_error("remove generated stub", error))?;
    }
    commands::install(
        root,
        &GitCommandProvider::default(),
        NetworkPolicy::Offline,
        store,
    )
    .map_err(|error| step_error("write lockfile", error))?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn backup_for_home(home: &Path) -> PathBuf {
    home.join(".sparsh.bak")
}

/// `~/.sparsh/src/config.spar`, or the legacy flat `~/.sparsh/sparsh.spar`
/// when migration was skipped and the package entry does not exist.
pub(crate) fn entry_for_home(home: &Path) -> PathBuf {
    let root = root_for_home(home);
    let entry = root.join("src/config.spar");
    let legacy = root.join("sparsh.spar");
    if !entry.is_file() && legacy.is_file() {
        legacy
    } else {
        entry
    }
}

pub(crate) fn store_for(environment: &EnvironmentService) -> PackageStore {
    let home = environment
        .get("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let data = environment
        .get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let cache = environment
        .get("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".cache"));
    PackageStore::new(StorePaths::new(data, cache))
}

/// The store a session whose `HOME` is `home` (and which has no `XDG_*`
/// overrides) will use; lets tests build the same store `store_for` derives.
#[cfg(test)]
pub(crate) fn store_for_paths_for_tests(home: &Path) -> PackageStore {
    PackageStore::new(StorePaths::new(
        home.join(".local/share"),
        home.join(".cache"),
    ))
}

pub(crate) fn locator_for(
    root: &Path,
    store: &PackageStore,
) -> Result<Option<ModuleLocator>, String> {
    let lock_path = root.join(PACKAGE_LOCK_FILE);
    if !lock_path.is_file() {
        return Ok(None);
    }
    let lockfile = Lockfile::read(&lock_path)
        .map_err(|error| format!("{}: {error}; run: pkg install", lock_path.display()))?;
    Ok(Some(ModuleLocator::for_root(lockfile, store.clone())))
}

#[cfg(test)]
pub(crate) fn prepare(home: &Path, store: &PackageStore) -> Result<Prepared, PrepareError> {
    // Tests must never migrate or seed the developer's real home directory.
    #[cfg(test)]
    assert!(
        std::env::var_os("HOME").as_deref() != Some(home.as_os_str()),
        "test attempted to prepare the real HOME ({}); set HOME to a temp dir first",
        home.display()
    );
    let root = root_for_home(home);
    if root.join(PACKAGE_MANIFEST_FILE).is_file() {
        return Ok(Prepared::AlreadyPackage);
    }
    if root.join("sparsh.spar").is_file() {
        migrate(home, &root, store)
    } else {
        seed(&root, store)?;
        Ok(Prepared::Seeded)
    }
}

#[cfg(test)]
fn migrate(home: &Path, root: &Path, store: &PackageStore) -> Result<Prepared, PrepareError> {
    let backup = backup_for_home(home);
    if backup.exists() {
        return Ok(Prepared::LegacyKept {
            notice: BACKUP_EXISTS_NOTICE.to_string(),
        });
    }
    if let Err(error) = copy_dir_recursive(root, &backup) {
        let _ = std::fs::remove_dir_all(&backup);
        return Err(step_error("backup", error));
    }
    match migrate_in_place(root, store) {
        Ok(()) => Ok(Prepared::Migrated),
        Err(error) => {
            restore(home, root, &backup)?;
            Err(error)
        }
    }
}

#[cfg(test)]
fn migrate_in_place(root: &Path, store: &PackageStore) -> Result<(), PrepareError> {
    let src = root.join("src");
    std::fs::create_dir_all(&src).map_err(|error| step_error("create src/", error))?;
    let mut moves = Vec::new();
    for entry in std::fs::read_dir(root).map_err(|error| step_error("read directory", error))? {
        let entry = entry.map_err(|error| step_error("read directory", error))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "src"
            || name.starts_with('.')
            || name == PACKAGE_MANIFEST_FILE
            || name == PACKAGE_LOCK_FILE
        {
            continue;
        }
        let path = entry.path();
        let movable = if path.is_file() {
            path.extension()
                .is_some_and(|extension| extension == "spar")
        } else {
            path.is_dir() && contains_spar(&path)
        };
        if movable {
            let target = if name == "sparsh.spar" {
                src.join("config.spar")
            } else {
                src.join(&name)
            };
            moves.push((path, target));
        }
    }
    for (from, to) in moves {
        if to.exists() {
            return Err(step_error(
                "move files",
                format!("{} already exists", to.display()),
            ));
        }
        std::fs::rename(&from, &to).map_err(|error| step_error("move files", error))?;
    }
    write_manifest_and_lock(root, store)
}

#[cfg(test)]
fn seed(root: &Path, store: &PackageStore) -> Result<(), PrepareError> {
    let entry = root.join("src/config.spar");
    std::fs::create_dir_all(root.join("src")).map_err(|error| step_error("create src/", error))?;
    if !entry.exists() {
        std::fs::write(&entry, TEMPLATE).map_err(|error| step_error("write config.spar", error))?;
    }
    write_manifest_and_lock(root, store)
}

#[cfg(test)]
fn write_manifest_and_lock(root: &Path, store: &PackageStore) -> Result<(), PrepareError> {
    commands::init(root, PACKAGE_NAME, PackageKind::Config)
        .map_err(|error| step_error("write manifest", error))?;
    commands::install(
        root,
        &GitCommandProvider::default(),
        NetworkPolicy::Offline,
        store,
    )
    .map_err(|error| step_error("write lockfile", error))?;
    Ok(())
}

#[cfg(test)]
fn restore(home: &Path, root: &Path, backup: &Path) -> Result<(), PrepareError> {
    let aside = home.join(".sparsh.failed-migration");
    if aside.exists() {
        return Err(step_error(
            "restore",
            format!(
                "{} already exists; original kept in {}",
                aside.display(),
                backup.display()
            ),
        ));
    }
    std::fs::rename(root, &aside).map_err(|error| step_error("restore", error))?;
    copy_dir_recursive(backup, root).map_err(|error| step_error("restore", error))
}

fn contains_spar(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            contains_spar(&path)
        } else {
            path.extension()
                .is_some_and(|extension| extension == "spar")
        }
    })
}

fn copy_dir_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir_recursive(&source, &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&source)?, &target)?;
        } else {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn test_store(dir: &Path) -> PackageStore {
        PackageStore::new(StorePaths::new(
            dir.join("store-data"),
            dir.join("store-cache"),
        ))
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn xdg_path_is_canonical_and_legacy_is_explicit() {
        let home = tempfile::tempdir().unwrap();
        let xdg = home.path().join("settings");
        let environment = EnvironmentService::from_pairs([
            ("HOME", home.path().as_os_str()),
            ("XDG_CONFIG_HOME", xdg.as_os_str()),
        ]);
        assert_eq!(root_for(&environment), Some(xdg.join("sparsh")));
        assert_eq!(
            entry_for(&environment),
            Some(xdg.join("sparsh/config.spar"))
        );
        write(&home.path().join(".sparsh/sparsh.spar"), "var a: int = 1;");
        assert_eq!(
            prepare_for(&environment, &test_store(home.path())).unwrap(),
            Prepared::LegacyKept {
                notice: LEGACY_NOTICE.to_string()
            }
        );
        assert!(!xdg.join("sparsh").exists());
        assert!(home.path().join(".sparsh/sparsh.spar").is_file());
    }

    #[test]
    fn fresh_xdg_config_has_one_typed_entry() {
        let home = tempfile::tempdir().unwrap();
        let environment = EnvironmentService::from_pairs([("HOME", home.path().as_os_str())]);
        assert_eq!(
            prepare_for(&environment, &test_store(home.path())).unwrap(),
            Prepared::Seeded
        );
        let root = home.path().join(".config/sparsh");
        let source = fs::read_to_string(root.join("config.spar")).unwrap();
        assert!(source.contains("use pkg sparsh::ShellConfig;"));
        assert!(source.contains("fn configure() -> ShellConfig"));
        assert!(!source.contains("struct ShellConfig"));
        assert!(!root.join("src/config.spar").exists());
        let manifest_path = root.join(PACKAGE_MANIFEST_FILE);
        let manifest =
            PackageManifest::parse(&fs::read_to_string(&manifest_path).unwrap(), &manifest_path)
                .unwrap();
        assert_eq!(manifest.entry, PathBuf::from("config.spar"));
        let locator = locator_for(&root, &test_store(home.path()))
            .unwrap()
            .unwrap();
        let mut session = spar::Engine::default()
            .with_base_dir(root)
            .with_locator(locator)
            .session();
        crate::config::evaluate_source_in_session(&mut session, &source).unwrap();
    }

    #[test]
    fn fresh_xdg_config_imports_available_first_party_package() {
        let home = tempfile::tempdir().unwrap();
        let package = home
            .path()
            .join(".local/share/sparsh/releases/2026-11-30-2.0.0/packages/sparsh");
        let bundled = crate::config_package::package_root().unwrap();
        write(
            &package.join(PACKAGE_MANIFEST_FILE),
            &fs::read_to_string(bundled.join(PACKAGE_MANIFEST_FILE)).unwrap(),
        );
        copy_dir_recursive(&bundled.join("src"), &package.join("src")).unwrap();
        let environment = EnvironmentService::from_pairs([("HOME", home.path().as_os_str())]);
        assert_eq!(
            prepare_for(&environment, &test_store(home.path())).unwrap(),
            Prepared::Seeded
        );
        let root = home.path().join(".config/sparsh");
        let source = fs::read_to_string(root.join("config.spar")).unwrap();
        assert!(source.contains("use pkg sparsh::ShellConfig;"));
        assert!(source.contains("fn configure() -> ShellConfig"));
        assert!(!source.contains("struct ShellConfig"));
        let manifest_path = root.join(PACKAGE_MANIFEST_FILE);
        let manifest =
            PackageManifest::parse(&fs::read_to_string(&manifest_path).unwrap(), &manifest_path)
                .unwrap();
        assert_eq!(
            manifest.dependencies["sparsh"],
            format!("path:{}", package.display())
        );
        assert!(root.join(PACKAGE_LOCK_FILE).is_file());
        let locator = locator_for(&root, &test_store(home.path()))
            .unwrap()
            .unwrap();
        let mut session = spar::Engine::default()
            .with_base_dir(root)
            .with_locator(locator)
            .session();
        let config = crate::config::evaluate_source_in_session(&mut session, &source).unwrap();
        assert!(config.aliases.is_empty());
    }

    #[test]
    fn explicit_migration_copies_and_keeps_the_old_package() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join(".sparsh");
        write(
            &old.join("src/config.spar"),
            "struct SparshConfig {}; fn configure() -> SparshConfig { return SparshConfig(); };",
        );
        write(
            &old.join("src/modules/helper.spar"),
            "fn helper() -> int { return 1; };",
        );
        write(&old.join(".compiled/theme.generated.spar"), "var themeState: Record = { source: { kind: \"accent\"; }; theme: { palette: { accent: \"#112233\"; }; }; };");
        write(&old.join(".compiled/prompt-profile"), "tokyo-night\n");
        write(&old.join(".compiled/prompt-theme"), "graphite\n");
        write(
            &old.join(".compiled/prompt-modules-disabled"),
            "git\nclock\n",
        );
        let dep = home.path().join("dep");
        fs::create_dir_all(&dep).unwrap();
        commands::init(&dep, "dep", PackageKind::Library).unwrap();
        let mut manifest = commands::init(&old, PACKAGE_NAME, PackageKind::Config).unwrap();
        manifest
            .dependencies
            .insert("dep".into(), "path:../dep".into());
        manifest.write(&old.join(PACKAGE_MANIFEST_FILE)).unwrap();
        let script = home.path().join("worker");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho '{} published'\n",
                crate::config_worker::PROTOCOL
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let environment = EnvironmentService::from_pairs([("HOME", home.path().as_os_str())]);
        let migration = migrate_for(&environment, &test_store(home.path()), &script).unwrap();
        let result = migration.root().to_path_buf();
        assert_eq!(result, home.path().join(".config/sparsh"));
        assert!(result.join("config.spar").is_file());
        assert!(result.join("modules/helper.spar").is_file());
        assert!(!result.join("src/config.spar").exists());
        assert!(old.join("src/config.spar").is_file());
        assert!(home
            .path()
            .join(".local/state/sparsh/theme.generated.spar")
            .is_file());
        assert!(old.join(".compiled/theme.generated.spar").is_file());
        for name in ["prompt-profile", "prompt-theme", "prompt-modules-disabled"] {
            assert_eq!(
                fs::read(home.path().join(".local/state/sparsh").join(name)).unwrap(),
                fs::read(old.join(".compiled").join(name)).unwrap(),
            );
        }
        let manifest_path = result.join(PACKAGE_MANIFEST_FILE);
        let manifest =
            PackageManifest::parse(&fs::read_to_string(&manifest_path).unwrap(), &manifest_path)
                .unwrap();
        assert_eq!(manifest.entry, PathBuf::from("config.spar"));
        assert_eq!(
            manifest.dependencies["dep"],
            format!("path:{}", dep.display())
        );
        assert!(result.join(PACKAGE_LOCK_FILE).is_file());
        assert!(migrate_for(&environment, &test_store(home.path()), &script)
            .unwrap_err()
            .to_string()
            .contains("nothing was overwritten"));

        let recovery = migration.rollback().unwrap();
        assert!(!result.exists());
        assert!(recovery.join("sparsh/config.spar").is_file());
        for name in [
            "theme.generated.spar",
            "prompt-profile",
            "prompt-theme",
            "prompt-modules-disabled",
        ] {
            assert!(recovery.join("state").join(name).is_file());
            assert!(!home.path().join(".local/state/sparsh").join(name).exists());
        }
        assert!(old.join("src/config.spar").is_file());
        assert!(migrate_for(&environment, &test_store(home.path()), &script).is_ok());
    }

    #[test]
    fn failed_validation_leaves_xdg_unpublished_and_legacy_untouched() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join(".sparsh");
        write(&old.join("src/config.spar"), "invalid {{{");
        let script = home.path().join("worker");
        fs::write(&script, "#!/bin/sh\nexit 10\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let environment = EnvironmentService::from_pairs([("HOME", home.path().as_os_str())]);

        let error = migrate_for(&environment, &test_store(home.path()), &script).unwrap_err();

        assert!(
            error.to_string().contains("validate configuration"),
            "{error}"
        );
        assert!(!home.path().join(".config/sparsh").exists());
        assert_eq!(
            fs::read_to_string(old.join("src/config.spar")).unwrap(),
            "invalid {{{"
        );
        let staging = fs::read_dir(home.path().join(".config"))
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".sparsh-migration-")
            })
            .count();
        assert_eq!(staging, 0);
    }

    fn flat_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".sparsh");
        write(&root.join("sparsh.spar"), "var a: int = 1;\n");
        write(
            &root.join("functions.spar"),
            "function f() -> int { return 1; };\n",
        );
        write(&root.join("sparsh_types.spar"), "// types\n");
        write(&root.join("lib/util.spar"), "var u: int = 2;\n");
        write(&root.join("notes.txt"), "keep me\n");
        write(&root.join(".hidden"), "dot\n");
        home
    }

    #[test]
    fn migrates_flat_layout_into_a_package() {
        let home = flat_home();
        let store = test_store(home.path());
        let outcome = prepare(home.path(), &store).unwrap();
        assert_eq!(outcome, Prepared::Migrated);

        let root = home.path().join(".sparsh");
        assert_eq!(
            fs::read_to_string(root.join("src/config.spar")).unwrap(),
            "var a: int = 1;\n"
        );
        assert!(root.join("src/functions.spar").is_file());
        assert!(root.join("src/sparsh_types.spar").is_file());
        assert!(
            root.join("src/lib/util.spar").is_file(),
            "directories holding .spar files move too"
        );
        assert!(root.join("notes.txt").is_file(), "non-spar files stay");
        assert!(root.join(".hidden").is_file(), "dotfiles stay");
        assert!(!root.join("sparsh.spar").exists());

        let manifest_path = root.join("SparManifest.spar");
        let manifest = spar::package::PackageManifest::parse(
            &fs::read_to_string(&manifest_path).unwrap(),
            &manifest_path,
        )
        .unwrap();
        assert_eq!(manifest.name, "sparsh-config");
        assert_eq!(manifest.kind.as_str(), "config");
        assert!(root.join("SparLock.spar").is_file());
    }

    #[test]
    fn backup_is_a_byte_identical_copy_of_the_original() {
        let home = flat_home();
        prepare(home.path(), &test_store(home.path())).unwrap();
        let backup = backup_for_home(home.path());
        assert_eq!(
            fs::read_to_string(backup.join("sparsh.spar")).unwrap(),
            "var a: int = 1;\n"
        );
        assert_eq!(
            fs::read_to_string(backup.join("lib/util.spar")).unwrap(),
            "var u: int = 2;\n"
        );
        assert_eq!(
            fs::read_to_string(backup.join("notes.txt")).unwrap(),
            "keep me\n"
        );
        assert!(
            !backup.join("SparManifest.spar").exists(),
            "backup predates the manifest"
        );
    }

    #[test]
    fn migration_is_idempotent() {
        let home = flat_home();
        let store = test_store(home.path());
        prepare(home.path(), &store).unwrap();
        assert_eq!(
            prepare(home.path(), &store).unwrap(),
            Prepared::AlreadyPackage
        );
    }

    #[test]
    fn existing_backup_blocks_migration_and_keeps_the_flat_layout() {
        let home = flat_home();
        fs::create_dir(backup_for_home(home.path())).unwrap();
        let outcome = prepare(home.path(), &test_store(home.path())).unwrap();
        assert_eq!(
            outcome,
            Prepared::LegacyKept {
                notice: BACKUP_EXISTS_NOTICE.to_string()
            }
        );
        let root = home.path().join(".sparsh");
        assert!(root.join("sparsh.spar").is_file());
        assert!(!root.join("SparManifest.spar").exists());
        assert_eq!(entry_for_home(home.path()), root.join("sparsh.spar"));
    }

    #[test]
    fn fresh_install_seeds_the_template_without_a_backup() {
        let home = tempfile::tempdir().unwrap();
        let outcome = prepare(home.path(), &test_store(home.path())).unwrap();
        assert_eq!(outcome, Prepared::Seeded);
        let root = home.path().join(".sparsh");
        assert!(root.join("SparManifest.spar").is_file());
        assert!(root.join("SparLock.spar").is_file());
        assert!(fs::read_to_string(root.join("src/config.spar"))
            .unwrap()
            .contains("fn configure() -> ShellConfig"));
        assert!(!backup_for_home(home.path()).exists());
        assert_eq!(entry_for_home(home.path()), root.join("src/config.spar"));
    }

    #[test]
    fn seeding_never_overwrites_an_existing_entry_file() {
        let home = tempfile::tempdir().unwrap();
        write(
            &home.path().join(".sparsh/src/config.spar"),
            "var mine: int = 9;\n",
        );
        prepare(home.path(), &test_store(home.path())).unwrap();
        assert_eq!(
            fs::read_to_string(home.path().join(".sparsh/src/config.spar")).unwrap(),
            "var mine: int = 9;\n"
        );
    }

    #[test]
    fn failure_restores_the_original_tree() {
        let home = flat_home();
        // A file named `src` makes `create_dir_all(src)` fail.
        write(&home.path().join(".sparsh/src"), "i am a file\n");
        let error = prepare(home.path(), &test_store(home.path())).unwrap_err();
        assert!(
            error.to_string().contains("cannot migrate ~/.sparsh"),
            "{error}"
        );
        let root = home.path().join(".sparsh");
        assert_eq!(
            fs::read_to_string(root.join("sparsh.spar")).unwrap(),
            "var a: int = 1;\n"
        );
        assert!(root.join("functions.spar").is_file());
        assert!(!root.join("SparManifest.spar").exists());
        assert!(
            home.path().join(".sparsh.failed-migration").exists(),
            "failed tree kept aside"
        );
    }

    #[test]
    fn locator_is_none_without_a_lockfile_and_some_with_one() {
        let home = tempfile::tempdir().unwrap();
        let store = test_store(home.path());
        let root = home.path().join(".sparsh");
        fs::create_dir_all(&root).unwrap();
        assert!(locator_for(&root, &store).unwrap().is_none());
        prepare(home.path(), &store).unwrap();
        assert!(locator_for(&root, &store).unwrap().is_some());
    }

    #[test]
    fn malformed_lockfile_is_reported_with_the_fix() {
        let home = tempfile::tempdir().unwrap();
        let store = test_store(home.path());
        prepare(home.path(), &store).unwrap();
        let root = home.path().join(".sparsh");
        fs::write(root.join("SparLock.spar"), "this is not a lockfile {{{").unwrap();
        let message = locator_for(&root, &store).expect_err("malformed lock is an error");
        assert!(message.contains("SparLock.spar"), "{message}");
        assert!(message.contains("pkg install"), "{message}");
    }
}
