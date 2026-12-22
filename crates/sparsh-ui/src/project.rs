use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use sparsh_core::ShellUiSnapshot;

use crate::git::RefreshPolicy;
use crate::theme::SemanticRole;

const MAX_PROJECT_WORKERS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSnapshot {
    pub root: Option<PathBuf>,
    pub repository_root: Option<PathBuf>,
    pub kinds: Vec<ProjectKind>,
    pub runtime_version: Option<String>,
    pub package_version: Option<String>,
}

struct CachedProject {
    cwd: PathBuf,
    checked_at: Instant,
    snapshot: Option<ProjectSnapshot>,
}

struct PendingProject {
    cwd: PathBuf,
    epoch: u64,
    started: Instant,
    task: thread::JoinHandle<(Instant, ProjectSnapshot)>,
}

pub struct ProjectProbe {
    timeout: Duration,
    ttl: Duration,
    refresh_policy: RefreshPolicy,
    manual_refresh_requested: bool,
    cache: Option<CachedProject>,
    pending: Option<PendingProject>,
    retired: Vec<thread::JoinHandle<(Instant, ProjectSnapshot)>>,
    epoch: u64,
    detector: fn(&Path) -> ProjectSnapshot,
}

impl ProjectProbe {
    pub fn new() -> Self {
        Self {
            timeout: Duration::from_millis(100),
            ttl: Duration::from_secs(1),
            refresh_policy: RefreshPolicy::OnDirectoryChange,
            manual_refresh_requested: false,
            cache: None,
            pending: None,
            retired: Vec::new(),
            epoch: 0,
            detector: project_snapshot,
        }
    }

    pub fn configure(&mut self, timeout: Duration, ttl: Duration, refresh_policy: RefreshPolicy) {
        if (self.timeout, self.ttl, self.refresh_policy) != (timeout, ttl, refresh_policy) {
            self.timeout = timeout;
            self.ttl = ttl;
            self.refresh_policy = refresh_policy;
            self.invalidate();
        }
    }

    pub fn invalidate(&mut self) {
        self.manual_refresh_requested = self.refresh_policy != RefreshPolicy::Manual;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub fn refresh(&mut self) {
        self.invalidate();
        self.manual_refresh_requested = true;
    }

    pub fn state_background(&mut self, cwd: &Path) -> Option<ProjectSnapshot> {
        let mut index = 0;
        while index < self.retired.len() {
            if self.retired[index].is_finished() {
                let _ = self.retired.swap_remove(index).join();
            } else {
                index += 1;
            }
        }

        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.task.is_finished())
        {
            let pending = self.pending.take().expect("finished probe exists");
            if let Ok((completed_at, snapshot)) = pending.task.join() {
                if pending.cwd == cwd && pending.epoch == self.epoch {
                    let snapshot = (completed_at.duration_since(pending.started) < self.timeout)
                        .then_some(snapshot)
                        .or_else(|| {
                            self.cache
                                .as_ref()
                                .filter(|cache| {
                                    cache.cwd == cwd && cache.checked_at.elapsed() < self.ttl
                                })
                                .and_then(|cache| cache.snapshot.clone())
                        });
                    self.cache = Some(CachedProject {
                        cwd: pending.cwd,
                        checked_at: Instant::now(),
                        snapshot,
                    });
                }
            }
        } else if self.pending.as_ref().is_some_and(|pending| {
            pending.started.elapsed() >= self.timeout
                || pending.cwd != cwd
                || pending.epoch != self.epoch
        }) {
            let pending = self.pending.take().expect("stale probe exists");
            if pending.cwd == cwd && pending.epoch == self.epoch {
                self.cache = Some(CachedProject {
                    cwd: pending.cwd,
                    checked_at: Instant::now(),
                    snapshot: self
                        .cache
                        .as_ref()
                        .filter(|cache| cache.cwd == cwd && cache.checked_at.elapsed() < self.ttl)
                        .and_then(|cache| cache.snapshot.clone()),
                });
            }
            // A filesystem call cannot be cancelled; bound detached workers.
            self.retired.push(pending.task);
        }

        let cached = self.cache.as_ref().filter(|cache| cache.cwd == cwd);
        let fresh = !self.manual_refresh_requested
            && cached.is_some_and(|cache| match self.refresh_policy {
                RefreshPolicy::OnDirectoryChange | RefreshPolicy::Manual => true,
                RefreshPolicy::Periodic => cache.checked_at.elapsed() < self.ttl,
            });
        let snapshot = cached.and_then(|cache| cache.snapshot.clone());
        if !fresh
            && self.pending.is_none()
            && self.retired.len() < MAX_PROJECT_WORKERS
            && (self.refresh_policy != RefreshPolicy::Manual || self.manual_refresh_requested)
        {
            self.manual_refresh_requested = false;
            let task_cwd = cwd.to_path_buf();
            let detector = self.detector;
            self.pending = Some(PendingProject {
                cwd: task_cwd.clone(),
                epoch: self.epoch,
                started: Instant::now(),
                task: thread::spawn(move || {
                    let snapshot = detector(&task_cwd);
                    (Instant::now(), snapshot)
                }),
            });
        }
        snapshot
    }

    pub fn pending_for(&self, cwd: &Path) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.cwd == cwd)
    }
}

impl Default for ProjectProbe {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectKind {
    Spar,
    Python,
    Rust,
    Flutter,
    Dart,
    Node,
    Bun,
    Deno,
    Go,
    Cpp,
    Java,
    Kotlin,
    Zig,
    Swift,
    Ruby,
    Php,
    DotNet,
}

impl ProjectKind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Spar => "󰫩",
            Self::Python => "",
            Self::Rust => "",
            Self::Flutter => "",
            Self::Dart => "",
            Self::Node => "",
            Self::Bun => "󰅰",
            Self::Deno => "",
            Self::Go => "",
            Self::Cpp => "",
            Self::Java => "",
            Self::Kotlin => "",
            Self::Zig => "",
            Self::Swift => "",
            Self::Ruby => "",
            Self::Php => "",
            Self::DotNet => "",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Spar => "spar",
            Self::Python => "py",
            Self::Rust => "rs",
            Self::Flutter => "flutter",
            Self::Dart => "dart",
            Self::Node => "node",
            Self::Bun => "bun",
            Self::Deno => "deno",
            Self::Go => "go",
            Self::Cpp => "c++",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Zig => "zig",
            Self::Swift => "swift",
            Self::Ruby => "ruby",
            Self::Php => "php",
            Self::DotNet => ".net",
        }
    }

    pub(crate) fn role(self) -> SemanticRole {
        match self {
            Self::Python => SemanticRole::ProjectPython,
            Self::Rust => SemanticRole::ProjectRust,
            Self::Flutter => SemanticRole::ProjectFlutter,
            Self::Dart => SemanticRole::ProjectDart,
            Self::Node => SemanticRole::ProjectNode,
            Self::Go => SemanticRole::ProjectGo,
            _ => SemanticRole::Secondary,
        }
    }
}

pub fn detect_projects(cwd: &Path) -> Vec<ProjectKind> {
    project_snapshot(cwd).kinds
}

fn project_snapshot(cwd: &Path) -> ProjectSnapshot {
    let repository_root = git_repository_root(cwd).map(ToOwned::to_owned);
    for directory in cwd.ancestors() {
        let kinds = projects_at(directory);
        if !kinds.is_empty() {
            return ProjectSnapshot {
                root: Some(directory.to_path_buf()),
                repository_root,
                runtime_version: runtime_version(directory, kinds[0]),
                package_version: package_version(directory, kinds[0]),
                kinds,
            };
        }
    }
    ProjectSnapshot {
        root: None,
        repository_root,
        kinds: Vec::new(),
        runtime_version: None,
        package_version: None,
    }
}

pub(crate) fn git_repository_root(cwd: &Path) -> Option<&Path> {
    cwd.ancestors().find(|path| {
        if path.join(".git").exists() {
            return true;
        }
        path.join("HEAD").is_file()
            && path.join("objects").is_dir()
            && path.join("refs").is_dir()
            && std::fs::read_to_string(path.join("config")).is_ok_and(|config| {
                config
                    .lines()
                    .any(|line| line.trim().replace(' ', "") == "bare=true")
            })
    })
}

pub fn active_python_environment(snapshot: &ShellUiSnapshot) -> Option<String> {
    if let Some(value) = snapshot.environment_value("VIRTUAL_ENV") {
        let path = Path::new(value);
        return Some(
            path.file_name()
                .filter(|name| !name.is_empty())
                .unwrap_or(value)
                .to_string_lossy()
                .into_owned(),
        );
    }

    snapshot
        .environment_value("CONDA_DEFAULT_ENV")
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
}

fn projects_at(directory: &Path) -> Vec<ProjectKind> {
    let mut projects = Vec::new();

    if directory.join("SparManifest.spar").is_file() {
        projects.push(ProjectKind::Spar);
    }

    if has_any(
        directory,
        &[
            "pyproject.toml",
            "requirements.txt",
            "setup.py",
            "setup.cfg",
            "Pipfile",
            "poetry.lock",
            "uv.lock",
        ],
    ) {
        projects.push(ProjectKind::Python);
    }

    if directory.join("Cargo.toml").is_file() {
        projects.push(ProjectKind::Rust);
    }

    let pubspec = directory.join("pubspec.yaml");
    if pubspec.is_file() {
        if is_flutter_project(directory, &pubspec) {
            projects.push(ProjectKind::Flutter);
        } else {
            projects.push(ProjectKind::Dart);
        }
    }

    if has_any(directory, &["deno.json", "deno.jsonc"]) {
        projects.push(ProjectKind::Deno);
    } else if has_any(directory, &["bun.lock", "bun.lockb", "bunfig.toml"]) {
        projects.push(ProjectKind::Bun);
    } else if directory.join("package.json").is_file() {
        projects.push(ProjectKind::Node);
    }

    if has_any(directory, &["go.mod", "go.work"]) {
        projects.push(ProjectKind::Go);
    }

    if has_any(
        directory,
        &["CMakeLists.txt", "meson.build", "compile_commands.json"],
    ) {
        projects.push(ProjectKind::Cpp);
    }
    if has_any(directory, &["pom.xml", "build.gradle", "build.gradle.kts"]) {
        projects.push(
            if has_any(directory, &["build.gradle.kts", "settings.gradle.kts"]) {
                ProjectKind::Kotlin
            } else {
                ProjectKind::Java
            },
        );
    }
    if has_any(directory, &["build.zig", "build.zig.zon"]) {
        projects.push(ProjectKind::Zig);
    }
    if directory.join("Package.swift").is_file() {
        projects.push(ProjectKind::Swift);
    }
    if directory.join("Gemfile").is_file() {
        projects.push(ProjectKind::Ruby);
    }
    if directory.join("composer.json").is_file() {
        projects.push(ProjectKind::Php);
    }
    if directory.join("global.json").is_file() || has_extension(directory, "csproj") {
        projects.push(ProjectKind::DotNet);
    }

    // SparMake is often a build script in Rust, Flutter, and other projects.
    if projects.is_empty() && directory.join("SparMake.spar").is_file() {
        projects.push(ProjectKind::Spar);
    }

    projects
}

fn has_any(directory: &Path, names: &[&str]) -> bool {
    names.iter().any(|name| directory.join(name).is_file())
}

fn has_extension(directory: &Path, extension: &str) -> bool {
    std::fs::read_dir(directory).is_ok_and(|entries| {
        entries.flatten().take(128).any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|value| value == extension)
        })
    })
}

fn small_file(path: &Path) -> Option<String> {
    (path.metadata().ok()?.len() <= 64 * 1024)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

fn quoted_value(source: &str, key: &str) -> Option<String> {
    source.lines().find_map(|line| {
        let (name, value) = line.trim().split_once(['=', ':'])?;
        (name.trim().trim_matches('"') == key)
            .then(|| {
                value
                    .trim()
                    .trim_end_matches(',')
                    .trim()
                    .trim_matches(['"', '\''])
                    .to_string()
            })
            .filter(|value| !value.is_empty())
    })
}

fn runtime_version(directory: &Path, kind: ProjectKind) -> Option<String> {
    match kind {
        ProjectKind::Rust => small_file(&directory.join("rust-toolchain.toml"))
            .and_then(|source| quoted_value(&source, "channel"))
            .or_else(|| {
                small_file(&directory.join("rust-toolchain")).map(|value| value.trim().to_string())
            }),
        ProjectKind::Python => {
            small_file(&directory.join(".python-version")).map(|value| value.trim().to_string())
        }
        ProjectKind::Node => small_file(&directory.join(".nvmrc"))
            .map(|value| value.trim().trim_start_matches('v').to_string()),
        ProjectKind::Go => small_file(&directory.join("go.mod"))
            .or_else(|| small_file(&directory.join("go.work")))
            .and_then(|source| {
                source
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("go ").map(str::to_string))
            }),
        ProjectKind::DotNet => small_file(&directory.join("global.json"))
            .and_then(|source| serde_json::from_str::<serde_json::Value>(&source).ok())
            .and_then(|value| value.pointer("/sdk/version")?.as_str().map(str::to_string)),
        _ => None,
    }
    .filter(|value| !value.is_empty() && value.len() <= 32)
}

fn package_version(directory: &Path, kind: ProjectKind) -> Option<String> {
    let value = match kind {
        ProjectKind::Spar => small_file(&directory.join("SparManifest.spar")).and_then(|source| {
            let value = source.split("version:").nth(1)?.trim_start();
            let value = value.strip_prefix('"')?;
            value.split('"').next().map(str::to_string)
        }),
        ProjectKind::Rust => small_file(&directory.join("Cargo.toml")).and_then(|source| {
            source.split("[package]").nth(1).and_then(|section| {
                quoted_value(section.split('[').next().unwrap_or(""), "version")
            })
        }),
        ProjectKind::Python => small_file(&directory.join("pyproject.toml")).and_then(|source| {
            source.split("[project]").nth(1).and_then(|section| {
                quoted_value(section.split('[').next().unwrap_or(""), "version")
            })
        }),
        ProjectKind::Node | ProjectKind::Bun => small_file(&directory.join("package.json"))
            .and_then(|source| serde_json::from_str::<serde_json::Value>(&source).ok())
            .and_then(|value| value.get("version")?.as_str().map(str::to_string)),
        ProjectKind::Deno => small_file(&directory.join("deno.json"))
            .and_then(|source| serde_json::from_str::<serde_json::Value>(&source).ok())
            .and_then(|value| value.get("version")?.as_str().map(str::to_string)),
        ProjectKind::Flutter | ProjectKind::Dart => small_file(&directory.join("pubspec.yaml"))
            .and_then(|source| {
                source.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix("version:")
                        .map(|value| value.trim().to_string())
                })
            }),
        _ => None,
    };
    value.filter(|value| !value.is_empty() && value.len() <= 32)
}

fn is_flutter_project(directory: &Path, pubspec: &Path) -> bool {
    if directory.join(".metadata").is_file() {
        return true;
    }

    std::fs::read_to_string(pubspec).is_ok_and(|source| {
        source.lines().any(|line| {
            let line = line.trim();
            line == "flutter:" || line == "sdk: flutter" || line.ends_with("sdk: flutter")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{detect_projects, ProjectKind, ProjectProbe, ProjectSnapshot};
    use crate::git::RefreshPolicy;
    use std::time::{Duration, Instant};

    fn wait_for(probe: &mut ProjectProbe, cwd: &std::path::Path) -> ProjectSnapshot {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(snapshot) = probe.state_background(cwd) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "project result did not arrive");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn background_snapshot_includes_git_root_for_native_prompt() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        let nested = root.path().join("src/nested");
        std::fs::create_dir_all(&nested).unwrap();
        let mut probe = ProjectProbe::new();
        let snapshot = wait_for(&mut probe, &nested);
        assert_eq!(snapshot.repository_root.as_deref(), Some(root.path()));
    }

    #[test]
    fn background_probe_rejects_old_directory_and_keeps_cached_result() {
        let root = tempfile::tempdir().unwrap();
        let rust = root.path().join("rust");
        let node = root.path().join("node");
        std::fs::create_dir_all(&rust).unwrap();
        std::fs::create_dir_all(&node).unwrap();
        std::fs::write(rust.join("Cargo.toml"), "[package]\nname='demo'\n").unwrap();
        std::fs::write(node.join("package.json"), "{}\n").unwrap();
        let mut probe = ProjectProbe::new();
        assert!(probe.state_background(&rust).is_none());
        assert!(probe.state_background(&node).is_none());
        assert_eq!(wait_for(&mut probe, &node).kinds, vec![ProjectKind::Node]);
        assert_eq!(probe.state_background(&node).unwrap().root, Some(node));
    }

    #[test]
    fn project_refresh_policies_and_generation_reject_stale_result() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("Cargo.toml");
        std::fs::write(&manifest, "[package]\nname='demo'\n").unwrap();
        let mut probe = ProjectProbe::new();
        assert_eq!(
            wait_for(&mut probe, root.path()).kinds,
            vec![ProjectKind::Rust]
        );
        std::fs::remove_file(&manifest).unwrap();
        probe.configure(
            Duration::from_millis(100),
            Duration::from_secs(1),
            RefreshPolicy::OnDirectoryChange,
        );
        assert_eq!(
            probe.state_background(root.path()).unwrap().kinds,
            vec![ProjectKind::Rust]
        );
        probe.invalidate();
        assert_eq!(
            probe.state_background(root.path()).unwrap().kinds,
            vec![ProjectKind::Rust]
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if probe
                .state_background(root.path())
                .is_some_and(|state| state.kinds.is_empty())
            {
                break;
            }
            assert!(Instant::now() < deadline, "project refresh did not arrive");
            std::thread::sleep(Duration::from_millis(2));
        }

        probe.configure(
            Duration::from_millis(100),
            Duration::ZERO,
            RefreshPolicy::Manual,
        );
        std::fs::write(&manifest, "[package]\nname='demo'\n").unwrap();
        assert!(probe
            .state_background(root.path())
            .unwrap()
            .kinds
            .is_empty());
        probe.refresh();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if probe
                .state_background(root.path())
                .is_some_and(|state| state.kinds == vec![ProjectKind::Rust])
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "manual project refresh did not arrive"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn slow_project(_: &std::path::Path) -> ProjectSnapshot {
        std::thread::sleep(Duration::from_millis(60));
        ProjectSnapshot {
            root: None,
            repository_root: None,
            kinds: vec![ProjectKind::Rust],
            runtime_version: None,
            package_version: None,
        }
    }

    #[test]
    fn slow_project_probe_does_not_block_and_caches_timeout() {
        let root = tempfile::tempdir().unwrap();
        let mut probe = ProjectProbe::new();
        probe.detector = slow_project;
        probe.configure(
            Duration::from_millis(10),
            Duration::from_secs(1),
            RefreshPolicy::OnDirectoryChange,
        );
        let started = Instant::now();
        assert!(probe.state_background(root.path()).is_none());
        assert!(started.elapsed() < Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(80));
        assert!(probe.state_background(root.path()).is_none());
        assert!(probe.pending.is_none(), "timed-out probe should not retry");
    }

    #[test]
    fn invalidation_rejects_pending_project_generation() {
        let root = tempfile::tempdir().unwrap();
        let mut probe = ProjectProbe::new();
        probe.detector = slow_project;
        assert!(probe.state_background(root.path()).is_none());
        probe.invalidate();
        std::thread::sleep(Duration::from_millis(80));
        assert!(probe.state_background(root.path()).is_none());
        assert_eq!(
            wait_for(&mut probe, root.path()).kinds,
            vec![ProjectKind::Rust]
        );
    }

    fn blocked_project(cwd: &std::path::Path) -> ProjectSnapshot {
        if cwd.file_name().is_some_and(|name| name == "blocked") {
            std::thread::sleep(Duration::from_millis(200));
        }
        ProjectSnapshot {
            root: Some(cwd.to_path_buf()),
            repository_root: None,
            kinds: vec![ProjectKind::Rust],
            runtime_version: None,
            package_version: None,
        }
    }

    #[test]
    fn timed_out_project_worker_does_not_hold_new_directory() {
        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("blocked");
        let current = root.path().join("current");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::create_dir_all(&current).unwrap();
        let mut probe = ProjectProbe::new();
        probe.detector = blocked_project;
        probe.configure(
            Duration::from_millis(20),
            Duration::from_secs(1),
            RefreshPolicy::OnDirectoryChange,
        );
        assert!(probe.state_background(&blocked).is_none());
        std::thread::sleep(Duration::from_millis(30));
        assert!(probe.state_background(&current).is_none());
        assert_eq!(wait_for(&mut probe, &current).root, Some(current));
        assert_eq!(probe.retired.len(), 1);
    }

    #[test]
    fn detects_nearest_project_root_from_a_nested_directory() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n",
        )
        .unwrap();
        let nested = root.path().join("src/deep");
        std::fs::create_dir_all(&nested).unwrap();

        assert_eq!(detect_projects(&nested), vec![ProjectKind::Rust]);
    }

    #[test]
    fn detects_python_and_node_in_a_polyglot_project() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("pyproject.toml"),
            "[project]\nname = \"demo\"\n",
        )
        .unwrap();
        std::fs::write(root.path().join("package.json"), "{}\n").unwrap();

        assert_eq!(
            detect_projects(root.path()),
            vec![ProjectKind::Python, ProjectKind::Node]
        );
    }

    #[cfg(unix)]
    #[test]
    fn sourced_python_virtualenv_name_is_visible_to_the_prompt_layer() {
        use sparsh_core::ShellSession;

        let root = tempfile::tempdir().unwrap();
        let venv = root.path().join(".venv");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        let activate = venv.join("bin/activate");
        std::fs::write(
            &activate,
            format!("export VIRTUAL_ENV='{}'\n", venv.display()),
        )
        .unwrap();

        let mut session = ShellSession::new();
        session
            .submit(&format!("source {}", activate.display()))
            .unwrap();

        assert_eq!(
            super::active_python_environment(&session.ui_snapshot()).as_deref(),
            Some(".venv")
        );
    }

    #[test]
    fn flutter_pubspec_uses_flutter_icon_instead_of_plain_dart() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("pubspec.yaml"),
            "dependencies:\n  flutter:\n    sdk: flutter\n",
        )
        .unwrap();

        assert_eq!(detect_projects(root.path()), vec![ProjectKind::Flutter]);
    }

    #[test]
    fn spar_build_script_does_not_mask_project_language() {
        let root = tempfile::tempdir().unwrap();
        for (name, marker, source, kind) in [
            (
                "rust",
                "Cargo.toml",
                "[package]\nname = \"rust\"\n",
                ProjectKind::Rust,
            ),
            (
                "flutter",
                "pubspec.yaml",
                "dependencies:\n  flutter:\n    sdk: flutter\n",
                ProjectKind::Flutter,
            ),
            ("spar", "SparMake.spar", "", ProjectKind::Spar),
        ] {
            let directory = root.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join(marker), source).unwrap();
            std::fs::write(directory.join("SparMake.spar"), "").unwrap();
            assert_eq!(detect_projects(&directory), vec![kind], "{name}");
        }
    }

    #[test]
    fn required_language_markers_and_versions_are_detected() {
        let root = tempfile::tempdir().unwrap();
        for (name, marker, source, kind) in [
            (
                "spar",
                "SparManifest.spar",
                "var sparConfig: Record = { name: \"app\"; version: \"2.1.0\"; };",
                ProjectKind::Spar,
            ),
            (
                "rust",
                "Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.3.0\"\n",
                ProjectKind::Rust,
            ),
            (
                "python",
                "pyproject.toml",
                "[project]\nname = \"app\"\nversion = \"1.2.0\"\n",
                ProjectKind::Python,
            ),
            (
                "node",
                "package.json",
                "{\"name\":\"app\",\"version\":\"3.4.0\"}",
                ProjectKind::Node,
            ),
            (
                "flutter",
                "pubspec.yaml",
                "name: app\nversion: 4.5.0\ndependencies:\n  flutter:\n    sdk: flutter\n",
                ProjectKind::Flutter,
            ),
            (
                "go",
                "go.mod",
                "module example.com/app\ngo 1.25\n",
                ProjectKind::Go,
            ),
            ("bun", "bun.lock", "", ProjectKind::Bun),
            (
                "deno",
                "deno.json",
                "{\"version\":\"1.4.0\"}",
                ProjectKind::Deno,
            ),
            (
                "dart",
                "pubspec.yaml",
                "name: app\nversion: 1.0.0\n",
                ProjectKind::Dart,
            ),
            ("cpp", "CMakeLists.txt", "project(app)\n", ProjectKind::Cpp),
            ("java", "pom.xml", "<project/>\n", ProjectKind::Java),
            (
                "kotlin",
                "build.gradle.kts",
                "plugins {}\n",
                ProjectKind::Kotlin,
            ),
            ("zig", "build.zig", "", ProjectKind::Zig),
            ("swift", "Package.swift", "", ProjectKind::Swift),
            ("ruby", "Gemfile", "", ProjectKind::Ruby),
            ("php", "composer.json", "{}\n", ProjectKind::Php),
            (
                "dotnet",
                "global.json",
                "{\"sdk\":{\"version\":\"9.0\"}}",
                ProjectKind::DotNet,
            ),
        ] {
            let directory = root.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join(marker), source).unwrap();
            let snapshot = super::project_snapshot(&directory);
            assert_eq!(snapshot.kinds, vec![kind], "{name}");
            if name == "spar" {
                assert_eq!(snapshot.package_version.as_deref(), Some("2.1.0"));
            }
            if name == "go" {
                assert_eq!(snapshot.runtime_version.as_deref(), Some("1.25"));
            }
        }
    }
}
