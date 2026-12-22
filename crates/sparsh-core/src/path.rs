use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const EXECUTABLE_NAME_CACHE_TTL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
struct ExecutableNameCache {
    generation: u64,
    cwd: PathBuf,
    refreshed_at: Instant,
    names: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PathService {
    directories: Vec<PathBuf>,
    generation: u64,
    executable_names: RefCell<Option<ExecutableNameCache>>,
}

impl PathService {
    pub(crate) fn from_environment(value: Option<&OsStr>) -> Self {
        Self {
            directories: value
                .map(std::env::split_paths)
                .into_iter()
                .flatten()
                .collect(),
            generation: 0,
            executable_names: RefCell::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_directories<I, P>(directories: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        Self {
            directories: directories.into_iter().map(Into::into).collect(),
            generation: 0,
            executable_names: RefCell::new(None),
        }
    }

    pub(crate) fn directories(&self) -> &[PathBuf] {
        &self.directories
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn prepend(
        &mut self,
        directory: &Path,
        cwd: &Path,
        home: Option<&Path>,
    ) -> Result<(), String> {
        let directory = normalize_input(directory, cwd, home)?;
        if !self.directories.contains(&directory) {
            self.directories.insert(0, directory);
            self.bump_generation();
        }
        Ok(())
    }

    pub(crate) fn append(
        &mut self,
        directory: &Path,
        cwd: &Path,
        home: Option<&Path>,
    ) -> Result<(), String> {
        let directory = normalize_input(directory, cwd, home)?;
        if !self.directories.contains(&directory) {
            self.directories.push(directory);
            self.bump_generation();
        }
        Ok(())
    }

    pub(crate) fn remove(
        &mut self,
        directory: &Path,
        cwd: &Path,
        home: Option<&Path>,
    ) -> Result<(), String> {
        let directory = normalize_input(directory, cwd, home)?;
        let old_len = self.directories.len();
        self.directories.retain(|entry| entry != &directory);
        if self.directories.len() != old_len {
            self.bump_generation();
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn replace<I, P>(&mut self, directories: I)
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let directories = directories.into_iter().map(Into::into).collect::<Vec<_>>();
        if self.directories != directories {
            self.directories = directories;
            self.bump_generation();
        }
    }

    pub(crate) fn to_environment(&self) -> Result<OsString, String> {
        std::env::join_paths(&self.directories).map_err(|error| format!("invalid PATH: {error}"))
    }

    pub(crate) fn executable_names(&self, cwd: &Path) -> BTreeSet<String> {
        let cwd_sensitive = self
            .directories
            .iter()
            .any(|directory| !directory.is_absolute());
        if let Some(cached) = self.executable_names.borrow().as_ref() {
            if cached.generation == self.generation
                && (!cwd_sensitive || cached.cwd == cwd)
                && cached.refreshed_at.elapsed() < EXECUTABLE_NAME_CACHE_TTL
            {
                return cached.names.clone();
            }
        }

        let mut names = BTreeSet::new();
        for directory in &self.directories {
            let directory = if directory.as_os_str().is_empty() {
                cwd.to_path_buf()
            } else if directory.is_absolute() {
                directory.clone()
            } else {
                cwd.join(directory)
            };
            let Ok(entries) = std::fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                if crate::resolver::is_executable(&entry.path()) {
                    if let Some(name) = entry.file_name().to_str() {
                        names.insert(name.to_string());
                    }
                }
            }
        }
        *self.executable_names.borrow_mut() = Some(ExecutableNameCache {
            generation: self.generation,
            cwd: cwd.to_path_buf(),
            refreshed_at: Instant::now(),
            names: names.clone(),
        });
        names
    }

    pub(crate) fn invalidate_executable_cache(&mut self) {
        *self.executable_names.borrow_mut() = None;
        self.bump_generation();
    }

    pub(crate) fn render(&self) -> String {
        let mut output = self
            .directories
            .iter()
            .map(|directory| directory.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if !output.is_empty() {
            output.push('\n');
        }
        output
    }

    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        *self.executable_names.borrow_mut() = None;
    }
}

fn normalize_input(directory: &Path, cwd: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    let expanded = if directory == Path::new("~") {
        home.ok_or_else(|| "HOME is not set".to_string())?
            .to_path_buf()
    } else if let Ok(rest) = directory.strip_prefix("~") {
        let home = home.ok_or_else(|| "HOME is not set".to_string())?;
        home.join(rest)
    } else if directory.is_absolute() {
        directory.to_path_buf()
    } else {
        cwd.join(directory)
    };
    Ok(lexical_normalize(&expanded))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !path.is_absolute() {
                    normalized.push(component);
                }
            }
            _ => normalized.push(component),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    #[cfg(unix)]
    use std::time::Instant;

    use super::PathService;
    #[cfg(unix)]
    use super::EXECUTABLE_NAME_CACHE_TTL;

    #[test]
    fn mutation_preserves_order_and_changes_generation() {
        let mut path = PathService::from_directories(["/bin", "/usr/bin"]);
        let generation = path.generation();

        path.prepend(Path::new("/tools/bin"), Path::new("/work"), None)
            .unwrap();

        assert_eq!(
            path.directories(),
            [
                Path::new("/tools/bin"),
                Path::new("/bin"),
                Path::new("/usr/bin")
            ]
        );
        assert!(path.generation() > generation);
    }

    #[test]
    fn duplicate_mutation_is_a_noop_and_remove_drops_every_match() {
        let mut path = PathService::from_directories(["/bin", "/usr/bin", "/bin"]);
        let generation = path.generation();
        path.append(Path::new("/usr/bin"), Path::new("/"), None)
            .unwrap();
        assert_eq!(path.generation(), generation);

        path.remove(Path::new("/bin"), Path::new("/"), None)
            .unwrap();
        assert_eq!(path.directories(), [Path::new("/usr/bin")]);
    }

    #[test]
    fn relative_and_tilde_paths_expand_against_explicit_roots() {
        let mut path = PathService::from_directories(std::iter::empty::<PathBuf>());

        path.append(
            Path::new("tools"),
            Path::new("/work"),
            Some(Path::new("/home/test")),
        )
        .unwrap();
        path.prepend(
            Path::new("~/bin"),
            Path::new("/work"),
            Some(Path::new("/home/test")),
        )
        .unwrap();

        assert_eq!(
            path.directories(),
            [Path::new("/home/test/bin"), Path::new("/work/tools")]
        );
    }

    #[test]
    fn environment_round_trip_preserves_empty_entry() {
        let path = PathService::from_environment(Some(OsStr::new(":/bin")));

        assert_eq!(path.directories(), [Path::new(""), Path::new("/bin")]);
        assert_eq!(path.to_environment().unwrap(), OsStr::new(":/bin"));
    }

    #[cfg(unix)]
    #[test]
    fn executable_names_are_cached_until_explicit_invalidation() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::TempDir::new().unwrap();
        let mut path = PathService::from_directories([temp.path()]);
        assert!(path.executable_names(Path::new("/")).is_empty());

        let executable = temp.path().join("new-command");
        fs::write(&executable, "#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).unwrap();

        assert!(!path
            .executable_names(Path::new("/another-cwd"))
            .contains("new-command"));
        path.invalidate_executable_cache();
        assert!(path
            .executable_names(Path::new("/"))
            .contains("new-command"));
    }

    #[cfg(unix)]
    #[test]
    fn executable_names_refresh_after_external_add_and_remove() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::TempDir::new().unwrap();
        let path = PathService::from_directories([temp.path()]);
        assert!(path.executable_names(Path::new("/")).is_empty());

        let executable = temp.path().join("external-command");
        fs::write(&executable, "#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).unwrap();

        assert!(!path
            .executable_names(Path::new("/"))
            .contains("external-command"));
        path.executable_names
            .borrow_mut()
            .as_mut()
            .unwrap()
            .refreshed_at = Instant::now() - EXECUTABLE_NAME_CACHE_TTL;
        assert!(path
            .executable_names(Path::new("/"))
            .contains("external-command"));

        fs::remove_file(&executable).unwrap();
        path.executable_names
            .borrow_mut()
            .as_mut()
            .unwrap()
            .refreshed_at = Instant::now() - EXECUTABLE_NAME_CACHE_TTL;
        assert!(!path
            .executable_names(Path::new("/"))
            .contains("external-command"));
    }

    #[cfg(unix)]
    #[test]
    fn relative_path_entries_rescan_after_cwd_changes() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::TempDir::new().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir_all(first.join("bin")).unwrap();
        fs::create_dir_all(second.join("bin")).unwrap();
        let executable = first.join("bin/first-command");
        fs::write(&executable, "#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).unwrap();

        let path = PathService::from_directories(["bin"]);
        assert!(path.executable_names(&first).contains("first-command"));
        assert!(!path.executable_names(&second).contains("first-command"));
    }

    #[test]
    fn invalid_join_is_reported() {
        let path = PathService::from_directories(["/valid", "/bad:entry"]);
        assert!(path.to_environment().unwrap_err().contains("PATH"));
    }
}
