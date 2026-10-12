//! Atomic, content-checked compiled configuration artifacts.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const FORMAT: u16 = 2;
const BITCODE_VERSION: &str = "0.6.9";
const MAGIC: &[u8; 8] = b"SPARSHBC";
const HEADER_LEN: usize = 8 + 2 + 1 + 1 + 32 + 32 + 8 + 32;
const MAX_MANIFEST: usize = 1024 * 1024;
const MAX_ARTIFACT: usize = 64 * 1024 * 1024;
const MANIFEST_KIND: u8 = 1;
const PROGRAM_KIND: u8 = 2;
const SESSION_KIND: u8 = 3;
const CONFIG_KIND: u8 = 4;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Artifact manifest reads on this thread; lets tests prove the command path never reloads.
pub fn load_count() -> usize { LOADS.with(|count| count.get()) }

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
    inputs: Vec<Input>,
    program: String,
    session: String,
    config: String,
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

fn file_hash(path: &Path) -> Result<String, String> {
    fs::read(path).map(|bytes| hash(&bytes)).map_err(|error| format!("{}: {error}", path.display()))
}

fn normalized(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize().map_err(|error| format!("{}: {error}", path.display()))
}

fn compatibility() -> [u8; 32] {
    digest(format!("{}:{BITCODE_VERSION}", env!("CARGO_PKG_VERSION")).as_bytes())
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
    let limit = if kind == MANIFEST_KIND { MAX_MANIFEST } else { MAX_ARTIFACT };
    if payload.len() > limit { return Err("compiled artifact exceeds size limit".into()); }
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

fn decode_envelope<'a>(bytes: &'a [u8], kind: u8, expected_generation: Option<&[u8; 32]>) -> Result<(&'a [u8], [u8; 32]), String> {
    let limit = if kind == MANIFEST_KIND { MAX_MANIFEST } else { MAX_ARTIFACT };
    if bytes.len() < HEADER_LEN || bytes.len() > HEADER_LEN + limit { return Err("compiled artifact length invalid".into()); }
    if &bytes[..8] != MAGIC || u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != FORMAT || bytes[10] != kind || bytes[11] != 0 {
        return Err("compiled artifact format or kind changed".into());
    }
    let generation: [u8; 32] = bytes[12..44].try_into().unwrap();
    if expected_generation.is_some_and(|expected| expected != &generation) {
        return Err("compiled artifact generation mismatch".into());
    }
    if bytes[44..76] != compatibility() { return Err("compiled artifact runtime or Bitcode version changed".into()); }
    let length = u64::from_le_bytes(bytes[76..84].try_into().unwrap());
    let payload = &bytes[HEADER_LEN..];
    if length != payload.len() as u64 || digest(payload) != bytes[84..116] {
        return Err("compiled artifact length or checksum invalid".into());
    }
    Ok((payload, generation))
}

fn cache_dir(root: &Path, create: bool) -> Result<PathBuf, String> {
    let dir = root.join(".compiled");
    if create { fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?; }
    let meta = fs::symlink_metadata(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if !meta.is_dir() || meta.file_type().is_symlink() { return Err("compiled cache directory is not a real directory".into()); }
    #[cfg(unix)] {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != unsafe { libc::geteuid() } { return Err("compiled cache directory has another owner".into()); }
        if create { fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|error| error.to_string())?; }
    }
    Ok(dir)
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > limit as u64 {
        return Err(format!("{}: compiled artifact type or size invalid", path.display()));
    }
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > limit { return Err("compiled artifact exceeds size limit".into()); }
    Ok(bytes)
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let temp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
    let result = (|| -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)] {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&temp, dir.join(name)).map_err(|error| error.to_string())?;
        File::open(dir).and_then(|file| file.sync_all()).map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result
}

fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("manifest.bin");
    let bytes = match read_bounded(&path, HEADER_LEN + MAX_MANIFEST) {
        Ok(bytes) => bytes,
        Err(_) if !path.exists() => return Ok(None),
        Err(error) => return Err(error),
    };
    let (payload, generation) = decode_envelope(&bytes, MANIFEST_KIND, None)?;
    let manifest: Manifest = bitcode::deserialize(payload).map_err(|error| format!("invalid compiled manifest: {error}"))?;
    if manifest.format != FORMAT || manifest.compiler != env!("CARGO_PKG_VERSION") || manifest.bitcode != BITCODE_VERSION || manifest.generation != generation {
        return Err("compiled manifest version or generation changed".into());
    }
    Ok(Some(manifest))
}

fn read_artifact(dir: &Path, kind: &str, kind_id: u8, expected: &str, generation: &[u8; 32]) -> Result<Vec<u8>, String> {
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("invalid {kind} artifact digest"));
    }
    let path = dir.join(format!("{kind}-{expected}.bin"));
    let bytes = read_bounded(&path, HEADER_LEN + MAX_ARTIFACT)?;
    if hash(&bytes) != expected { return Err(format!("{kind} artifact is corrupt")); }
    let (payload, _) = decode_envelope(&bytes, kind_id, Some(generation))?;
    Ok(payload.to_vec())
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
    let Some(manifest) = read_manifest(&dir)? else { return Ok(None); };
    for required in required_inputs {
        let path = normalized(required)?;
        let input = manifest.inputs.iter().find(|input| input.path == path)
            .ok_or_else(|| format!("compiled manifest does not track {}", path.display()))?;
        if file_hash(&path)? != input.digest {
            return Err(format!("compiled required input changed: {}", path.display()));
        }
    }
    Ok(Some(Artifacts {
        program: read_artifact(&dir, "program", PROGRAM_KIND, &manifest.program, &manifest.generation)?,
        session: read_artifact(&dir, "session", SESSION_KIND, &manifest.session, &manifest.generation)?,
        config: read_artifact(&dir, "config", CONFIG_KIND, &manifest.config, &manifest.generation)?,
    }))
}

/// Immutable content-addressed artifacts are written before the manifest swap.
/// Readers of the old manifest can finish using the old files.
pub fn publish(root: &Path, dependencies: &[PathBuf], artifacts: &Artifacts) -> Result<(), String> {
    let dir = cache_dir(root, true)?;
    let mut inputs = dependencies.iter().map(|path| {
        let path = normalized(path)?;
        Ok(Input { digest: file_hash(&path)?, path })
    }).collect::<Result<Vec<_>, String>>()?;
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
        if read_bounded(&destination, HEADER_LEN + MAX_ARTIFACT).is_ok_and(|existing| hash(&existing) == *digest) {
            continue;
        }
        write_atomic(&dir, &name, bytes)?;
    }
    let manifest = Manifest {
        format: FORMAT, compiler: env!("CARGO_PKG_VERSION").into(), bitcode: BITCODE_VERSION.into(), generation,
        inputs, program: program_hash, session: session_hash, config: config_hash,
    };
    let payload = bitcode::serialize(&manifest).map_err(|error| error.to_string())?;
    let bytes = envelope(MANIFEST_KIND, &generation, &payload)?;
    write_atomic(&dir, "manifest.bin", &bytes)?;
    collect_garbage(&dir, &manifest);
    Ok(())
}

/// Drops superseded artifacts and the legacy JSON manifest. The age floor keeps
/// a concurrent publisher's not-yet-referenced files and slow readers safe.
fn collect_garbage(dir: &Path, live: &Manifest) {
    let keep = [&live.program, &live.session, &live.config];
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let legacy = name == "manifest.json";
        let stale = name.ends_with(".bin") && name != "manifest.bin"
            && !keep.iter().any(|digest| name.contains(digest.as_str()));
        let old = entry.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 60);
        if (legacy || stale) && old { let _ = fs::remove_file(entry.path()); }
    }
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
        Artifacts { program: text.to_vec(), session: b"session".to_vec(), config: b"config".to_vec() }
    }

    #[test]
    fn source_changes_wait_for_explicit_reload() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("config.spar");
        fs::write(&source, "original").unwrap();
        assert!(load(root.path(), &[]).unwrap().is_none());
        publish(root.path(), &[source.clone()], &artifacts(b"compiled")).unwrap();
        fs::write(&source, "changed").unwrap();
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"compiled");
        assert_eq!(changed_dependencies(root.path()).unwrap(), vec![source.clone()]);
        assert!(load(root.path(), &[source]).is_err());
    }

    #[test]
    fn legacy_and_corrupt_artifacts_rebuild() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".compiled")).unwrap();
        fs::write(root.path().join(".compiled/manifest.json"), br#"{"format":1}"#).unwrap();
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

    #[test]
    fn publish_collects_legacy_and_superseded_files() {
        let root = tempfile::tempdir().unwrap();
        publish(root.path(), &[], &artifacts(b"one")).unwrap();
        let dir = root.path().join(".compiled");
        let old = read_manifest(&dir).unwrap().unwrap();
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        let legacy = dir.join("manifest.json");
        fs::write(&legacy, b"{}").unwrap();
        for path in [legacy.clone(), dir.join(format!("program-{}.bin", old.program))] {
            File::options().write(true).open(&path).unwrap().set_modified(aged).unwrap();
        }
        publish(root.path(), &[], &artifacts(b"two")).unwrap();
        assert!(!legacy.exists());
        assert!(!dir.join(format!("program-{}.bin", old.program)).exists());
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"two");
    }

    #[test]
    fn failed_publication_keeps_previous_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("config.spar");
        fs::write(&source, "valid").unwrap();
        publish(root.path(), &[source.clone()], &artifacts(b"old")).unwrap();
        assert!(publish(root.path(), &[root.path().join("missing.spar")], &artifacts(b"new")).is_err());
        assert_eq!(load(root.path(), &[]).unwrap().unwrap().program, b"old");
    }
}
