//! Atomic, content-checked compiled configuration artifacts.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const FORMAT: u16 = 3;
const BITCODE_VERSION: &str = "0.6.9";
const MAGIC: &[u8; 8] = b"SPARSHBC";
const HEADER_LEN: usize = 8 + 2 + 1 + 1 + 32 + 32 + 8 + 32;
const MAX_MANIFEST: usize = 1024 * 1024;
const MAX_ARTIFACT: usize = 64 * 1024 * 1024;
const MANIFEST_KIND: u8 = 1;
const PROGRAM_KIND: u8 = 2;
const SESSION_KIND: u8 = 3;
const CONFIG_KIND: u8 = 4;
/// Validated generations kept on disk: the newest ones, always including the active one.
const KEEP_GENERATIONS: usize = 3;
/// Files younger than this may belong to a concurrent publisher or reader.
const AGE_FLOOR_SECS: u64 = 60;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test hook: fail every `write_atomic` after this many more successful ones.
    #[cfg(test)]
    static WRITES_BEFORE_FAILURE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Artifact manifest reads on this thread; lets tests prove the command path never reloads.
pub fn load_count() -> usize {
    LOADS.with(|count| count.get())
}

#[derive(Debug)]
pub struct Artifacts {
    pub program: Vec<u8>,
    pub session: Vec<u8>,
    pub config: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Input {
    path: PathBuf,
    digest: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u16,
    compiler: String,
    bitcode: String,
    generation: [u8; 32],
    /// Monotonic generation id shown by `config generations`.
    seq: u64,
    created: u64,
    profile: String,
    theme: String,
    /// `<config path>@<digest prefix>` of the entry source this was compiled from.
    source: String,
    /// Digest of the package lock the generation was compiled against.
    packages: String,
    inputs: Vec<Input>,
    program: String,
    session: String,
    config: String,
}

/// One retained compiled generation, as `config generations` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationInfo {
    pub seq: u64,
    pub created: u64,
    pub active: bool,
    pub valid: bool,
    pub profile: String,
    pub theme: String,
    pub source: String,
    pub packages: String,
    /// Why the generation cannot be activated, when `valid` is false.
    pub problem: Option<String>,
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(bytes: &[u8]) -> String {
    hex(&digest(bytes))
}

/// Content digest of an input.
fn file_hash(path: &Path) -> Result<String, String> {
    fs::read(path)
        .map(|bytes| hash(&bytes))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn normalized(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Identifies the Spar compiler/runtime that wrote an artifact (a content hash of its sources,
/// computed by `build.rs`), the Bitcode version and [`COMPAT_EPOCH`]. Artifacts from any other
/// runtime are refused before decoding; the same runtime in a rebuilt executable is accepted.
pub const RUNTIME_ID: &str = env!("SPARSH_RUNTIME_ID");

/// Bump when sparsh changes what it expects from a compiled configuration in a way the Spar
/// sources do not show (for example a new required field of `SparshConfig`).
const COMPAT_EPOCH: u32 = 1;

fn compatibility() -> [u8; 32] {
    digest(format!("{RUNTIME_ID}:{BITCODE_VERSION}:{COMPAT_EPOCH}").as_bytes())
}

fn generation(inputs: &[Input], artifacts: &Artifacts) -> [u8; 32] {
    let mut sha = Sha256::new();
    for bytes in [&artifacts.program, &artifacts.session, &artifacts.config] {
        sha.update(digest(bytes));
    }
    for input in inputs {
        sha.update(input.path.to_string_lossy().as_bytes());
        sha.update(input.digest.as_bytes());
    }
    sha.finalize().into()
}

fn envelope(kind: u8, generation: &[u8; 32], payload: &[u8]) -> Result<Vec<u8>, String> {
    let limit = if kind == MANIFEST_KIND {
        MAX_MANIFEST
    } else {
        MAX_ARTIFACT
    };
    if payload.len() > limit {
        return Err("compiled artifact exceeds size limit".into());
    }
    let mut bytes = Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&FORMAT.to_le_bytes());
    bytes.extend_from_slice(&[kind, 0]);
    bytes.extend_from_slice(generation);
    bytes.extend_from_slice(&compatibility());
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&digest(payload));
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

fn decode_envelope<'a>(
    bytes: &'a [u8],
    kind: u8,
    expected_generation: Option<&[u8; 32]>,
) -> Result<(&'a [u8], [u8; 32]), String> {
    let limit = if kind == MANIFEST_KIND {
        MAX_MANIFEST
    } else {
        MAX_ARTIFACT
    };
    if bytes.len() < HEADER_LEN || bytes.len() > HEADER_LEN + limit {
        return Err("compiled artifact length invalid".into());
    }
    if &bytes[..8] != MAGIC
        || u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != FORMAT
        || bytes[10] != kind
        || bytes[11] != 0
    {
        return Err("compiled artifact format or kind changed".into());
    }
    let generation: [u8; 32] = bytes[12..44].try_into().unwrap();
    if expected_generation.is_some_and(|expected| expected != &generation) {
        return Err("compiled artifact generation mismatch".into());
    }
    if bytes[44..76] != compatibility() {
        return Err("written by a different Spar runtime build, so it is not decoded".into());
    }
    let length = u64::from_le_bytes(bytes[76..84].try_into().unwrap());
    let payload = &bytes[HEADER_LEN..];
    if length != payload.len() as u64 || digest(payload) != bytes[84..116] {
        return Err("compiled artifact length or checksum invalid".into());
    }
    Ok((payload, generation))
}

fn cache_dir(root: &Path, create: bool) -> Result<PathBuf, String> {
    let dir = root.join(".compiled");
    if create {
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let meta = fs::symlink_metadata(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("compiled cache directory is not a real directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err("compiled cache directory has another owner".into());
        }
        if create {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(dir)
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > limit as u64 {
        return Err(format!(
            "{}: compiled artifact type or size invalid",
            path.display()
        ));
    }
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err("compiled artifact exceeds size limit".into());
    }
    Ok(bytes)
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    #[cfg(test)]
    if let Some(left) = WRITES_BEFORE_FAILURE.with(|cell| cell.get()) {
        if left == 0 {
            return Err("injected write failure (no space left on device)".into());
        }
        WRITES_BEFORE_FAILURE.with(|cell| cell.set(Some(left - 1)));
    }
    let temp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&temp, dir.join(name)).map_err(|error| error.to_string())?;
        File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn read_manifest_file(path: &Path) -> Result<Option<(Manifest, Vec<u8>)>, String> {
    let bytes = match read_bounded(path, HEADER_LEN + MAX_MANIFEST) {
        Ok(bytes) => bytes,
        Err(_) if !path.exists() => return Ok(None),
        Err(error) => return Err(error),
    };
    let (payload, generation) = decode_envelope(&bytes, MANIFEST_KIND, None)?;
    let manifest: Manifest = bitcode::deserialize(payload)
        .map_err(|error| format!("invalid compiled manifest: {error}"))?;
    if manifest.format != FORMAT
        || manifest.compiler != env!("CARGO_PKG_VERSION")
        || manifest.bitcode != BITCODE_VERSION
        || manifest.generation != generation
    {
        return Err("compiled manifest version or generation changed".into());
    }
    Ok(Some((manifest, bytes)))
}

fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    Ok(read_manifest_file(&dir.join("manifest.bin"))?.map(|(manifest, _)| manifest))
}

fn read_artifact(
    dir: &Path,
    kind: &str,
    kind_id: u8,
    expected: &str,
    generation: &[u8; 32],
) -> Result<Vec<u8>, String> {
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("invalid {kind} artifact digest"));
    }
    let path = dir.join(format!("{kind}-{expected}.bin"));
    let bytes = read_bounded(&path, HEADER_LEN + MAX_ARTIFACT)?;
    if hash(&bytes) != expected {
        return Err(format!("{kind} artifact is corrupt"));
    }
    let (payload, _) = decode_envelope(&bytes, kind_id, Some(generation))?;
    Ok(payload.to_vec())
}

/// Checks the required inputs and reads every artifact the manifest references.
fn restore(
    dir: &Path,
    manifest: &Manifest,
    required_inputs: &[PathBuf],
) -> Result<Artifacts, String> {
    for required in required_inputs {
        let path = normalized(required)?;
        let input = manifest
            .inputs
            .iter()
            .find(|input| input.path == path)
            .ok_or_else(|| format!("compiled manifest does not track {}", path.display()))?;
        if file_hash(&path)? != input.digest {
            return Err(format!(
                "compiled required input changed: {}",
                path.display()
            ));
        }
    }
    Ok(Artifacts {
        program: read_artifact(
            dir,
            "program",
            PROGRAM_KIND,
            &manifest.program,
            &manifest.generation,
        )?,
        session: read_artifact(
            dir,
            "session",
            SESSION_KIND,
            &manifest.session,
            &manifest.generation,
        )?,
        config: read_artifact(
            dir,
            "config",
            CONFIG_KIND,
            &manifest.config,
            &manifest.generation,
        )?,
    })
}

/// A missing or legacy JSON manifest triggers source compilation. Corrupt new
/// artifacts are rejected before Bitcode decoding and the source is rebuilt.
pub fn load(root: &Path, required_inputs: &[PathBuf]) -> Result<Option<Artifacts>, String> {
    LOADS.with(|count| count.set(count.get() + 1));
    let dir = match cache_dir(root, false) {
        Ok(dir) => dir,
        Err(_) if !root.join(".compiled").exists() => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(manifest) = read_manifest(&dir)? else {
        return Ok(None);
    };
    restore(&dir, &manifest, required_inputs).map(Some)
}

fn generation_file(seq: u64) -> String {
    format!("gen-{seq:08}.bin")
}

/// Retained generation files, oldest first. The name carries the id so a file
/// whose contents are unreadable can still be listed and pruned.
fn generation_files(dir: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let seq = name
                .strip_prefix("gen-")?
                .strip_suffix(".bin")?
                .parse::<u64>()
                .ok()?;
            Some((seq, entry.path()))
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

/// Serializes publishers and rollbacks across processes. Held only for the
/// short write phase; a crashed holder releases it when its descriptor closes.
struct Lock(
    #[expect(
        dead_code,
        reason = "file descriptor holds the process lock until drop"
    )]
    File,
);

fn lock(dir: &Path) -> Result<Lock, String> {
    use std::os::fd::AsRawFd;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))
        .map_err(|error| format!("compiled cache lock: {error}"))?;
    for _ in 0..100 {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Lock(file));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err("compiled cache is busy: another sparsh is publishing a configuration".into())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn root_text(root: &Path, name: &str) -> String {
    fs::read_to_string(root.join(name))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn dependency_digest(inputs: &[Input], file_name: &str) -> String {
    inputs
        .iter()
        .find(|input| input.path.file_name().is_some_and(|name| name == file_name))
        .map(|input| input.digest.clone())
        .unwrap_or_default()
}

/// Immutable content-addressed artifacts are written before the manifests. A
/// generation becomes active only when `manifest.bin` is swapped in, so a
/// failed or interrupted publish leaves the previous generation active. The
/// newest `KEEP_GENERATIONS` valid generations are retained for rollback.
pub fn publish(root: &Path, dependencies: &[PathBuf], artifacts: &Artifacts) -> Result<(), String> {
    let dir = cache_dir(root, true)?;
    let _lock = lock(&dir)?;
    let mut inputs = dependencies
        .iter()
        .map(|path| {
            let path = normalized(path)?;
            Ok(Input {
                digest: file_hash(&path)?,
                path,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    inputs.sort_by(|a, b| a.path.cmp(&b.path));
    inputs.dedup_by(|a, b| a.path == b.path);
    let generation = generation(&inputs, artifacts);
    let program = envelope(PROGRAM_KIND, &generation, &artifacts.program)?;
    let session = envelope(SESSION_KIND, &generation, &artifacts.session)?;
    let config = envelope(CONFIG_KIND, &generation, &artifacts.config)?;
    let program_hash = hash(&program);
    let session_hash = hash(&session);
    let config_hash = hash(&config);
    for (kind, digest, bytes) in [
        ("program", &program_hash, &program),
        ("session", &session_hash, &session),
        ("config", &config_hash, &config),
    ] {
        let name = format!("{kind}-{digest}.bin");
        let destination = dir.join(&name);
        if read_bounded(&destination, HEADER_LEN + MAX_ARTIFACT)
            .is_ok_and(|existing| hash(&existing) == *digest)
        {
            continue;
        }
        write_atomic(&dir, &name, bytes)?;
    }
    // Identical content keeps its slot: an unchanged `reload` must not push a
    // real rollback point out of the retained set.
    for (_, path) in generation_files(&dir).into_iter().rev() {
        let Ok(Some((existing, bytes))) = read_manifest_file(&path) else {
            continue;
        };
        if existing.generation == generation && restore(&dir, &existing, &[]).is_ok() {
            write_atomic(&dir, "manifest.bin", &bytes)?;
            prune(&dir);
            return Ok(());
        }
    }
    let seq = generation_files(&dir)
        .last()
        .map_or(0, |(seq, _)| *seq)
        .max(read_manifest(&dir).ok().flatten().map_or(0, |m| m.seq))
        + 1;
    let source = inputs
        .iter()
        .find(|input| {
            input
                .path
                .file_name()
                .is_some_and(|name| name == "config.spar")
        })
        .map(|input| {
            format!(
                "{}@{}",
                input.path.display(),
                &input.digest[..12.min(input.digest.len())]
            )
        })
        .unwrap_or_default();
    let manifest = Manifest {
        format: FORMAT,
        compiler: env!("CARGO_PKG_VERSION").into(),
        bitcode: BITCODE_VERSION.into(),
        generation,
        seq,
        created: now(),
        profile: root_text(root, "prompt-profile"),
        theme: root_text(root, "prompt-theme"),
        source,
        packages: dependency_digest(&inputs, "SparLock.spar"),
        inputs,
        program: program_hash,
        session: session_hash,
        config: config_hash,
    };
    let payload = bitcode::serialize(&manifest).map_err(|error| error.to_string())?;
    let bytes = envelope(MANIFEST_KIND, &generation, &payload)?;
    write_atomic(&dir, &generation_file(seq), &bytes)?;
    write_atomic(&dir, "manifest.bin", &bytes)?;
    prune(&dir);
    Ok(())
}

/// Keeps the newest valid generations plus the active one and drops everything
/// else. The age floor keeps a concurrent publisher's not-yet-referenced files
/// and slow readers safe; readers load whole artifacts into memory, so an old
/// process never needs a file after it has started.
fn prune(dir: &Path) {
    let active = read_manifest(dir)
        .ok()
        .flatten()
        .map(|manifest| manifest.seq);
    let mut keep = Vec::<(u64, Manifest)>::new();
    let mut removable = Vec::<PathBuf>::new();
    for (seq, path) in generation_files(dir).into_iter().rev() {
        match read_manifest_file(&path) {
            Ok(Some((manifest, _)))
                if restore(dir, &manifest, &[]).is_ok()
                    && (keep.len() < KEEP_GENERATIONS || Some(seq) == active) =>
            {
                keep.push((seq, manifest))
            }
            _ => removable.push(path),
        }
    }
    let live = keep
        .iter()
        .flat_map(|(_, m)| [m.program.clone(), m.session.clone(), m.config.clone()])
        .collect::<Vec<_>>();
    let old = |path: &Path| {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > AGE_FLOOR_SECS)
    };
    // Generation manifests are only touched under the publish lock and a reader
    // that already holds one has read it whole, so excess or damaged ones go at
    // once; only artifacts (which a slow reader may still open) wait out the age floor.
    for path in removable {
        let _ = fs::remove_file(path);
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let artifact =
            name.ends_with(".bin") && !name.starts_with("gen-") && name != "manifest.bin";
        let stale = (artifact && !live.iter().any(|digest| name.contains(digest.as_str())))
            || name == "manifest.json";
        if stale && old(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Every retained generation with its validity against the current binary and
/// package lock (`required_inputs`), newest first.
pub fn generations(
    root: &Path,
    required_inputs: &[PathBuf],
) -> Result<Vec<GenerationInfo>, String> {
    let dir = match cache_dir(root, false) {
        Ok(dir) => dir,
        Err(_) if !root.join(".compiled").exists() => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let active = read_manifest(&dir)
        .ok()
        .flatten()
        .map(|manifest| manifest.generation);
    let mut infos = generation_files(&dir)
        .into_iter()
        .rev()
        .map(|(seq, path)| match read_manifest_file(&path) {
            Ok(Some((manifest, _))) => {
                let problem = restore(&dir, &manifest, required_inputs).err();
                GenerationInfo {
                    seq,
                    created: manifest.created,
                    active: active == Some(manifest.generation),
                    valid: problem.is_none(),
                    profile: manifest.profile,
                    theme: manifest.theme,
                    source: manifest.source,
                    packages: manifest.packages,
                    problem,
                }
            }
            Ok(None) => unreachable_missing(seq),
            Err(problem) => GenerationInfo {
                seq,
                created: 0,
                active: false,
                valid: false,
                profile: String::new(),
                theme: String::new(),
                source: String::new(),
                packages: String::new(),
                problem: Some(problem),
            },
        })
        .collect::<Vec<_>>();
    // An active manifest with no generation file (e.g. written by an older build) still shows up.
    if !infos.iter().any(|info| info.active) {
        if let Ok(Some(manifest)) = read_manifest(&dir) {
            let problem = restore(&dir, &manifest, required_inputs).err();
            infos.insert(
                0,
                GenerationInfo {
                    seq: manifest.seq,
                    created: manifest.created,
                    active: true,
                    valid: problem.is_none(),
                    profile: manifest.profile,
                    theme: manifest.theme,
                    source: manifest.source,
                    packages: manifest.packages,
                    problem,
                },
            );
        }
    }
    Ok(infos)
}

fn unreachable_missing(seq: u64) -> GenerationInfo {
    GenerationInfo {
        seq,
        created: 0,
        active: false,
        valid: false,
        profile: String::new(),
        theme: String::new(),
        source: String::new(),
        packages: String::new(),
        problem: Some("generation file vanished".into()),
    }
}

/// Loads one retained generation without changing which one is active.
pub fn load_generation(
    root: &Path,
    seq: u64,
    required_inputs: &[PathBuf],
) -> Result<Artifacts, String> {
    let dir = cache_dir(root, false)?;
    let path = dir.join(generation_file(seq));
    let (manifest, _) =
        read_manifest_file(&path)?.ok_or_else(|| format!("generation {seq} does not exist"))?;
    restore(&dir, &manifest, required_inputs)
}

/// Makes a retained generation the active one by swapping `manifest.bin`.
/// With no `target`, picks the newest valid generation older than the active
/// one. Newer generations stay on disk, so a rollback can be undone with
/// `rollback <id>`. Source files are never touched.
pub fn rollback(
    root: &Path,
    target: Option<u64>,
    required_inputs: &[PathBuf],
) -> Result<u64, String> {
    let dir = match cache_dir(root, false) {
        Ok(dir) => dir,
        Err(_) if !root.join(".compiled").exists() => {
            return Err("no compiled configuration exists yet (nothing has been compiled)".into())
        }
        Err(error) => return Err(error),
    };
    let _lock = lock(&dir)?;
    let infos = generations(root, required_inputs)?;
    let chosen = match target {
        Some(seq) => infos
            .iter()
            .find(|info| info.seq == seq)
            .ok_or_else(|| format!("generation {seq} does not exist; see `config generations`"))?,
        None => {
            let active = infos
                .iter()
                .find(|info| info.active)
                .map_or(u64::MAX, |info| info.seq);
            infos
                .iter()
                .find(|info| info.valid && !info.active && info.seq < active)
                .ok_or_else(|| "no earlier valid generation to roll back to".to_string())?
        }
    };
    if chosen.active && chosen.valid {
        return Ok(chosen.seq);
    }
    if let Some(problem) = &chosen.problem {
        return Err(format!(
            "generation {} cannot be activated: {problem}",
            chosen.seq
        ));
    }
    let seq = chosen.seq;
    let (_, bytes) = read_manifest_file(&dir.join(generation_file(seq)))?
        .ok_or_else(|| format!("generation {seq} does not exist"))?;
    write_atomic(&dir, "manifest.bin", &bytes)?;
    Ok(seq)
}

/// Compare every recorded source/dependency on an explicit reload.
pub fn changed_dependencies(root: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = cache_dir(root, false)?;
    let manifest = read_manifest(&dir)?.ok_or_else(|| "compiled manifest missing".to_string())?;
    let mut changed = Vec::new();
    for input in manifest.inputs {
        if file_hash(&input.path).as_deref() != Ok(input.digest.as_str()) {
            changed.push(input.path);
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifacts(text: &[u8]) -> Artifacts {
        Artifacts {
            program: text.to_vec(),
            session: b"session".to_vec(),
            config: b"config".to_vec(),
        }
    }

    #[test]
    fn source_changes_wait_for_explicit_reload() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("config.spar");
        fs::write(&source, "original").unwrap();
        assert!(load(root.path(), &[]).unwrap().is_none());
        publish(
            root.path(),
            std::slice::from_ref(&source),
            &artifacts(b"compiled"),
        )
        .unwrap();
        fs::write(&source, "changed").unwrap();
        assert_eq!(
            load(root.path(), &[]).unwrap().unwrap().program,
            b"compiled"
        );
        assert_eq!(
            changed_dependencies(root.path()).unwrap(),
            vec![source.clone()]
        );
        assert!(load(root.path(), &[source]).is_err());
    }

    #[test]
    fn legacy_and_corrupt_artifacts_rebuild() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".compiled")).unwrap();
        fs::write(
            root.path().join(".compiled/manifest.json"),
            br#"{"format":1}"#,
        )
        .unwrap();
        assert!(load(root.path(), &[]).unwrap().is_none());
        publish(root.path(), &[], &artifacts(b"compiled")).unwrap();
        let dir = root.path().join(".compiled");
        let manifest = read_manifest(&dir).unwrap().unwrap();
        let config = dir.join(format!("config-{}.bin", manifest.config));
        fs::remove_file(&config).unwrap();
        assert!(load(root.path(), &[]).is_err());
        fs::write(&config, vec![0; HEADER_LEN + MAX_ARTIFACT + 1]).unwrap();
        assert!(load(root.path(), &[]).is_err());
    }

    #[test]
    fn concurrent_publishers_leave_complete_generation() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("config.spar");
        fs::write(&source, "valid").unwrap();
        std::thread::scope(|scope| {
            for text in [b"one".as_slice(), b"two".as_slice()] {
                let root = root.path().to_path_buf();
                let source = source.clone();
                scope.spawn(move || publish(&root, &[source], &artifacts(text)).unwrap());
            }
        });
        let current = load(root.path(), &[]).unwrap().unwrap();
        assert!(current.program == b"one" || current.program == b"two");
        assert_eq!(current.session, b"session");
        assert_eq!(current.config, b"config");
    }

    fn age(path: &Path) {
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(aged)
            .unwrap();
    }

    fn age_all(root: &Path) {
        for entry in fs::read_dir(root.join(".compiled")).unwrap().flatten() {
            if entry.path().is_file() {
                age(&entry.path());
            }
        }
    }

    fn seqs(root: &Path) -> Vec<u64> {
        generations(root, &[])
            .unwrap()
            .iter()
            .map(|info| info.seq)
            .collect()
    }

    #[test]
    fn publish_collects_legacy_files_and_keeps_three_generations() {
        let root = tempfile::tempdir().unwrap();
        for name in ["one", "two", "three", "four", "five"] {
            publish(root.path(), &[], &artifacts(name.as_bytes())).unwrap();
            let legacy = root.path().join(".compiled/manifest.json");
            fs::write(&legacy, b"{}").unwrap();
            age_all(root.path());
        }
        publish(root.path(), &[], &artifacts(b"six")).unwrap();
        assert!(!root.path().join(".compiled/manifest.json").exists());
        assert_eq!(seqs(root.path()), vec![6, 5, 4]);
        let infos = generations(root.path(), &[]).unwrap();
        assert!(infos[0].active && infos.iter().all(|info| info.valid));
        let dir = root.path().join(".compiled");
        let programs = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("program-"))
            .count();
        assert_eq!(
            programs, 3,
            "artifacts of dropped generations are collected"
        );
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"six");
    }

    #[test]
    fn unchanged_reload_does_not_consume_a_rollback_slot() {
        let root = tempfile::tempdir().unwrap();
        publish(root.path(), &[], &artifacts(b"one")).unwrap();
        publish(root.path(), &[], &artifacts(b"two")).unwrap();
        publish(root.path(), &[], &artifacts(b"two")).unwrap();
        assert_eq!(seqs(root.path()), vec![2, 1]);
    }

    #[test]
    fn rollback_activates_an_older_generation_without_touching_newer_ones() {
        let root = tempfile::tempdir().unwrap();
        for name in ["one", "two", "three"] {
            publish(root.path(), &[], &artifacts(name.as_bytes())).unwrap();
        }
        assert_eq!(rollback(root.path(), None, &[]).unwrap(), 2);
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"two");
        assert_eq!(seqs(root.path()), vec![3, 2, 1]);
        assert_eq!(rollback(root.path(), None, &[]).unwrap(), 1);
        assert!(
            rollback(root.path(), None, &[]).is_err(),
            "nothing older than generation 1"
        );
        assert_eq!(
            rollback(root.path(), Some(3), &[]).unwrap(),
            3,
            "roll forward by id"
        );
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"three");
        assert!(rollback(root.path(), Some(9), &[])
            .unwrap_err()
            .contains("does not exist"));
    }

    #[test]
    fn corrupt_generations_are_never_rollback_targets_or_retained_slots() {
        let root = tempfile::tempdir().unwrap();
        for name in ["one", "two", "three"] {
            publish(root.path(), &[], &artifacts(name.as_bytes())).unwrap();
        }
        let dir = root.path().join(".compiled");
        let (_, victim) = generation_files(&dir).remove(1);
        fs::write(&victim, b"garbage").unwrap();
        let infos = generations(root.path(), &[]).unwrap();
        assert!(!infos.iter().find(|i| i.seq == 2).unwrap().valid);
        assert_eq!(
            rollback(root.path(), None, &[]).unwrap(),
            1,
            "skips the corrupt middle generation"
        );
        assert!(rollback(root.path(), Some(2), &[])
            .unwrap_err()
            .contains("cannot be activated"));
        // A fourth publish drops the corrupt file once it ages, and still keeps three valid ones.
        age_all(root.path());
        publish(root.path(), &[], &artifacts(b"four")).unwrap();
        assert_eq!(seqs(root.path()), vec![4, 3, 1]);
        assert!(generations(root.path(), &[])
            .unwrap()
            .iter()
            .all(|i| i.valid));
    }

    #[test]
    fn rollback_refuses_generations_built_for_another_required_input() {
        let root = tempfile::tempdir().unwrap();
        let lock_file = root.path().join("lock.spar");
        fs::write(&lock_file, "v1").unwrap();
        publish(
            root.path(),
            std::slice::from_ref(&lock_file),
            &artifacts(b"one"),
        )
        .unwrap();
        fs::write(&lock_file, "v2").unwrap();
        publish(
            root.path(),
            std::slice::from_ref(&lock_file),
            &artifacts(b"two"),
        )
        .unwrap();
        let error = rollback(root.path(), None, std::slice::from_ref(&lock_file)).unwrap_err();
        assert!(error.contains("no earlier valid generation"), "{error}");
        let infos = generations(root.path(), &[lock_file]).unwrap();
        assert!(infos[1]
            .problem
            .as_deref()
            .unwrap()
            .contains("required input changed"));
        assert_eq!(
            rollback(root.path(), None, &[]).unwrap(),
            1,
            "without the requirement it is compatible"
        );
    }

    #[test]
    fn failed_or_interrupted_publish_keeps_the_active_generation() {
        let root = tempfile::tempdir().unwrap();
        publish(root.path(), &[], &artifacts(b"old")).unwrap();
        for allowed in 0..6 {
            WRITES_BEFORE_FAILURE.with(|cell| cell.set(Some(allowed)));
            let result = publish(
                root.path(),
                &[],
                &artifacts(format!("new{allowed}").as_bytes()),
            );
            WRITES_BEFORE_FAILURE.with(|cell| cell.set(None));
            if result.is_ok() {
                return;
            }
            assert_eq!(
                load(root.path(), &[]).unwrap().unwrap().program,
                b"old",
                "after {allowed} writes"
            );
            assert!(generations(root.path(), &[])
                .unwrap()
                .iter()
                .all(|i| i.valid || !i.active));
        }
        panic!("publish never succeeded within six writes");
    }

    #[test]
    fn failed_publication_keeps_previous_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("config.spar");
        fs::write(&source, "valid").unwrap();
        publish(
            root.path(),
            std::slice::from_ref(&source),
            &artifacts(b"old"),
        )
        .unwrap();
        assert!(publish(
            root.path(),
            &[root.path().join("missing.spar")],
            &artifacts(b"new")
        )
        .is_err());
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"old");
    }
}
