use std::path::PathBuf;
#[cfg(test)]
use std::sync::OnceLock;

#[cfg(test)]
const CONFIG_SOURCE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/config-package/src/config.spar"
));
const V1_MANIFEST: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/sparsh/SparManifest.spar"
));
const V1_LIBRARY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/sparsh/src/lib.spar"
));
const V1_MODULES: &[(&str, &str)] = &[
    (
        "color.spar",
        include_str!("../../../packages/sparsh/src/color.spar"),
    ),
    (
        "settings.spar",
        include_str!("../../../packages/sparsh/src/settings.spar"),
    ),
    (
        "terminal.spar",
        include_str!("../../../packages/sparsh/src/terminal.spar"),
    ),
    (
        "prompt/path.spar",
        include_str!("../../../packages/sparsh/src/prompt/path.spar"),
    ),
    (
        "prompt/status.spar",
        include_str!("../../../packages/sparsh/src/prompt/status.spar"),
    ),
];

#[cfg(test)]
static PACKAGE_ROOT: OnceLock<Result<tempfile::TempDir, String>> = OnceLock::new();

#[cfg(test)]
pub(crate) fn package_root() -> Result<PathBuf, String> {
    PACKAGE_ROOT
        .get_or_init(materialize)
        .as_ref()
        .map(|directory| directory.path().to_path_buf())
        .map_err(Clone::clone)
}

#[cfg(test)]
fn materialize() -> Result<tempfile::TempDir, String> {
    // A private random directory keeps package source out of shared writable paths.
    let directory = private_builder()
        .tempdir()
        .map_err(|error| format!("failed to create bundled Sparsh config package: {error}"))?;
    let root = directory.path();
    write_source(&root.join("config.spar"), CONFIG_SOURCE)?;
    write_source(&root.join("SparManifest.spar"), V1_MANIFEST)?;
    std::fs::create_dir(root.join("src"))
        .map_err(|error| format!("failed to create bundled Sparsh package source: {error}"))?;
    write_source(&root.join("src/lib.spar"), V1_LIBRARY)?;
    write_modules(&root.join("src"))?;
    // Keep the old module available while existing user packages migrate.
    write_source(&root.join("lib.spar"), V1_LIBRARY)?;
    write_modules(root)?;
    Ok(directory)
}

pub(crate) fn install_into(config_root: &std::path::Path) -> Result<PathBuf, String> {
    let target = config_root.join(".bundled-sparsh");
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(format!(
            "bundled package path already exists: {}",
            target.display()
        ));
    }
    let staging = private_builder()
        .tempdir_in(config_root)
        .map_err(|error| format!("failed to stage bundled package: {error}"))?;
    let root = staging.path();
    write_source(&root.join("SparManifest.spar"), V1_MANIFEST)?;
    std::fs::create_dir(root.join("src"))
        .map_err(|error| format!("failed to stage bundled package source: {error}"))?;
    write_source(&root.join("src/lib.spar"), V1_LIBRARY)?;
    write_modules(&root.join("src"))?;
    std::fs::rename(root, &target)
        .map_err(|error| format!("failed to install bundled package: {error}"))?;
    let _ = staging.keep();
    Ok(target)
}

fn private_builder() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".sparsh-bundled-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder
}

fn write_source(path: &std::path::Path, source: &str) -> Result<(), String> {
    std::fs::write(path, source)
        .map_err(|error| format!("failed to materialize {}: {error}", path.display()))
}

fn write_modules(root: &std::path::Path) -> Result<(), String> {
    for (name, source) in V1_MODULES {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("module has a parent"))
            .map_err(|error| format!("failed to stage {}: {error}", path.display()))?;
        write_source(&path, source)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_config_package_contains_public_schema() {
        let root = super::package_root().unwrap();
        let source = std::fs::read_to_string(root.join("config.spar")).unwrap();
        assert!(source.contains("export struct SparshConfig"));
        assert!(source.contains("command: List<string>"));
        assert!(source.contains("keybindings: Option<List<KeybindingConfig>>"));
        assert!(std::fs::read_to_string(root.join("src/lib.spar"))
            .unwrap()
            .contains("export struct ShellConfig"));
        assert!(root.join("src/prompt/status.spar").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn bundled_config_package_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = super::package_root().unwrap();
        assert_eq!(
            std::fs::metadata(root).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn installed_package_is_private_and_does_not_follow_existing_path() {
        let config = tempfile::tempdir().unwrap();
        let target = super::install_into(config.path()).unwrap();
        assert!(target.join("src/lib.spar").is_file());
        assert!(super::install_into(config.path()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(target).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn hostile_symlink_cannot_redirect_package_install() {
        use std::os::unix::fs::symlink;

        let config = tempfile::tempdir().unwrap();
        let victim = config.path().join("victim");
        std::fs::write(&victim, "preserve").unwrap();
        symlink(&victim, config.path().join(".bundled-sparsh")).unwrap();
        assert!(super::install_into(config.path()).is_err());
        assert_eq!(std::fs::read_to_string(victim).unwrap(), "preserve");
    }
}
