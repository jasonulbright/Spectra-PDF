//! Validation helpers for a staged update of an installed Windows copy. The
//! release-owned `payload-files.txt` is the allow-list for the
//! install tree; unknown files make the installed copy ineligible for staged update.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::portable_update::{self, entry_components, Layout, MAIN_EXE, UPDATE_DIR};
use super::source::Artifact;
use super::version::Version;
use minisign_verify::PublicKey;

pub const INVENTORY_FILE: &str = "payload-files.txt";
pub const INVENTORY_SIGNATURE_FILE: &str = "payload-files.txt.sig";
const MAX_INVENTORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_INVENTORY_ENTRIES: usize = 250_000;
const MAX_STAGE_DIAGNOSTIC_BYTES: usize = 4096;
const MAX_STAGE_DIAGNOSTIC_CHARS: usize = 512;
/// Preparation runs while the installed app stays usable, so it can wait out a
/// scanner that still reads the new tree.
const STAGE_PUBLISH_PATIENCE: Duration = Duration::from_secs(60);
const ALLOWED_EXTRA_FILES: [&str; 3] = ["uninstall.exe", "install-record.json", "install-record.json.tmp"];
const LEGACY_LIBREOFFICE_PYTHON_ROOTS: [&str; 6] = [
    "libreoffice/program",
    "libreoffice/program/python-core-3.12.13/lib",
    "libreoffice/share/extensions/dict-en/pythonpath",
    "libreoffice/share/extensions/dict-hu/pythonpath",
    "libreoffice/share/extensions/dict-pt-br/pythonpath",
    "libreoffice/share/extensions/dict-ru/pythonpath",
];
const PYTHON_312_MAGIC: [u8; 4] = [0xcb, 0x0d, 0x0d, 0x0a];

pub fn inventory_signed_name(version: Version) -> String {
    format!("spectrapdf-{version}-{INVENTORY_FILE}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    /// Canonical relative file paths, sorted by ordinal spelling.
    pub files: Vec<String>,
    /// Expected file or directory kind for each path, folded for Windows
    /// case-insensitive comparison.
    paths: BTreeMap<String, bool>,
    /// Top-level names carried by the payload, folded for Windows comparison.
    pub top_levels: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledStageRecord {
    pub run_id: String,
    pub version: String,
    pub from_version: String,
    #[serde(default = "super::automatic_by_default")]
    pub automatic: bool,
    #[serde(default)]
    pub estimated_size_kib: Option<u32>,
}

impl Inventory {
    /// True when the new payload can replace every existing top-level name
    /// without leaving old files behind. The swap journal moves whole
    /// top-level entries rather than deleting individual stale paths.
    pub fn covers(&self, existing: &Inventory) -> bool {
        existing.top_levels.is_subset(&self.top_levels)
    }
}

/// Parses the build-produced inventory. The format is UTF-8, one canonical
/// forward-slash file path per LF-terminated line, with no blank lines.
pub fn parse_inventory(bytes: &[u8]) -> Result<Inventory, String> {
    if bytes.len() > MAX_INVENTORY_BYTES {
        return Err("The payload inventory is too large".to_string());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The payload inventory is not UTF-8".to_string())?;
    if !text.ends_with('\n') || text.contains('\r') {
        return Err("The payload inventory must use LF and end with LF".to_string());
    }
    let mut files = Vec::new();
    let mut paths = BTreeMap::new();
    let mut top_levels = BTreeSet::new();
    let mut previous: Option<&str> = None;
    for path in text[..text.len() - 1].split('\n') {
        if path.is_empty() {
            return Err("The payload inventory has an empty line".to_string());
        }
        if files.len() >= MAX_INVENTORY_ENTRIES {
            return Err("The payload inventory has too many entries".to_string());
        }
        if previous.is_some_and(|prior| prior.encode_utf16().cmp(path.encode_utf16()).is_ge()) {
            return Err("The payload inventory is not in strict ordinal order".to_string());
        }
        previous = Some(path);
        let (components, is_dir) = entry_components(path)?;
        if is_dir {
            return Err(format!("The payload inventory names a folder: {path}"));
        }
        if components[0].eq_ignore_ascii_case(UPDATE_DIR)
            || ALLOWED_EXTRA_FILES.iter().any(|name| components[0].eq_ignore_ascii_case(name))
        {
            return Err(format!("The payload inventory names a reserved install path: {path}"));
        }
        top_levels.insert(components[0].to_lowercase());
        let mut prefix = String::new();
        for (index, component) in components.iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            let folded = prefix.to_lowercase();
            let is_file = index + 1 == components.len();
            match paths.insert(folded, is_file) {
                None => {}
                Some(was_file) if !was_file && !is_file => {}
                Some(_) => return Err(format!("The payload inventory has a duplicate or conflicting path: {path}")),
            }
        }
        files.push(path.to_string());
    }
    if !files.iter().any(|path| path.eq_ignore_ascii_case(MAIN_EXE)) {
        return Err(format!("The payload inventory has no {MAIN_EXE}"));
    }
    if !files.iter().any(|path| path.eq_ignore_ascii_case(INVENTORY_FILE)) {
        return Err(format!("The payload inventory does not list itself ({INVENTORY_FILE})"));
    }
    if !files.iter().any(|path| path.eq_ignore_ascii_case(INVENTORY_SIGNATURE_FILE)) {
        return Err(format!("The payload inventory does not list its signature ({INVENTORY_SIGNATURE_FILE})"));
    }
    Ok(Inventory { files, paths, top_levels })
}

/// Verifies this version's release signature over the local inventory, parses
/// it, then proves that the install root contains exactly that payload plus
/// installer-owned records. A mutable or unlisted tree is not stageable.
pub fn validate_signed_install_tree(root: &Path, version: Version, key: &PublicKey) -> Result<Inventory, String> {
    validate_signed_install_tree_with_cache_policy(root, version, key, false)
}

/// Old installed payloads can contain Python bytecode caches generated by
/// LibreOffice after installation. They are accepted only while validating
/// the old tree that will be moved to the rollback backup; prepared payloads
/// always use the strict validator above.
fn validate_signed_old_install_tree(root: &Path, version: Version, key: &PublicKey) -> Result<Inventory, String> {
    validate_signed_install_tree_with_cache_policy(root, version, key, true)
}

fn validate_signed_install_tree_with_cache_policy(
    root: &Path,
    version: Version,
    key: &PublicKey,
    allow_legacy_cache: bool,
) -> Result<Inventory, String> {
    let root_meta = fs::symlink_metadata(root)
        .map_err(|e| format!("Cannot inspect install folder {}: {e}", root.display()))?;
    if !root_meta.is_dir() || is_link_or_reparse(&root_meta) {
        return Err("The install folder is not a real directory".to_string());
    }
    let inventory_path = root.join(INVENTORY_FILE);
    let signature_path = root.join(INVENTORY_SIGNATURE_FILE);
    let inventory_meta = fs::symlink_metadata(&inventory_path)
        .map_err(|e| format!("Cannot inspect {}: {e}", inventory_path.display()))?;
    if is_link_or_reparse(&inventory_meta) || !inventory_meta.is_file() {
        return Err("The payload inventory is not a plain file".to_string());
    }
    let inventory_bytes = fs::read(&inventory_path)
        .map_err(|e| format!("Cannot read {}: {e}", inventory_path.display()))?;
    let signature_meta = fs::symlink_metadata(&signature_path)
        .map_err(|e| format!("Cannot inspect {}: {e}", signature_path.display()))?;
    if is_link_or_reparse(&signature_meta) || !signature_meta.is_file() || signature_meta.len() > 4096 {
        return Err("The payload inventory signature is not a plain bounded file".to_string());
    }
    let encoded_signature = fs::read_to_string(&signature_path)
        .map_err(|e| format!("Cannot read {}: {e}", signature_path.display()))?;
    // Tauri's signer stores the detached signature as base64-encoded minisign
    // text in the installer resource. Decode that outer encoding before the
    // minisign parser reads the four-line signature.
    let signature_text = super::verify::signature_text(&encoded_signature)?;
    let signature = super::verify::signature(&signature_text)?;
    super::verify::verify_reader(
        inventory_bytes.as_slice(),
        &signature,
        key,
        &inventory_signed_name(version),
    )
    .map_err(|e| e.to_string())?;
    let inventory = parse_inventory(&inventory_bytes)?;
    validate_tree(root, &inventory, allow_legacy_cache)?;
    Ok(inventory)
}

/// Proves that an installed root contains exactly the listed payload plus
/// installer-owned records. Test-only for unsigned fixtures; production must
/// call [`validate_signed_install_tree`].
#[cfg(test)]
fn validate_install_tree(root: &Path) -> Result<Inventory, String> {
    let inventory_path = root.join(INVENTORY_FILE);
    let inventory = parse_inventory(&fs::read(&inventory_path)
        .map_err(|e| format!("Cannot read {}: {e}", inventory_path.display()))?)?;
    validate_tree(root, &inventory, false)?;
    Ok(inventory)
}

fn validate_tree(root: &Path, inventory: &Inventory, allow_legacy_cache: bool) -> Result<(), String> {
    let root_meta = fs::symlink_metadata(root)
        .map_err(|e| format!("Cannot inspect install folder {}: {e}", root.display()))?;
    if !root_meta.is_dir() || is_link_or_reparse(&root_meta) {
        return Err("The install folder is not a real directory".to_string());
    }
    let mut actual = BTreeMap::<String, bool>::new();
    collect(root, root, inventory, &mut actual, allow_legacy_cache)?;
    for (path, expected_file) in &inventory.paths {
        if actual.get(path) != Some(expected_file) {
            return Err(format!("The installed payload is missing or changes type at {path}"));
        }
    }
    for path in actual.keys() {
        if !inventory.paths.contains_key(path) && !allowed_extra(path) {
            return Err(format!("The install folder has an unlisted entry: {path}"));
        }
    }
    Ok(())
}

/// Verifies and extracts the release's portable payload plus its separately
/// signed uninstaller into a private stage. The caller must secure the update
/// directory before invoking this function. `check` starts the extracted app
/// in its side-effect-free stage-check mode before the ready record is written.
pub fn prepare_package(
    installed_root: &Path,
    layout: &Layout,
    current_version: Version,
    new_version: Version,
    run_id: &str,
    archive: &Path,
    archive_signature_text: &str,
    uninstaller: &Path,
    uninstaller_signature_text: &str,
    key: &PublicKey,
    automatic: bool,
    admit_space: impl FnMut(portable_update::Plan) -> Result<(), String>,
    check: impl FnOnce(&Path, Version) -> Result<(), String>,
) -> Result<Inventory, String> {
    if new_version <= current_version {
        return Err("The staged update is not newer than the installed version".to_string());
    }
    if layout.staging.exists() || layout.staged.exists() || layout.staged_record.exists() || layout.swap_record.exists() {
        return Err("An earlier update stage or swap is not finished".to_string());
    }
    verify_artifact(archive, archive_signature_text, Artifact::Portable, new_version, key)?;
    verify_artifact(uninstaller, uninstaller_signature_text, Artifact::Uninstaller, new_version, key)?;
    // Accept only bytecode caches under signed LibreOffice source directories.
    // Leave them untouched during preparation: the existing top-level swap
    // moves the old payload into its rollback backup if this stage is applied.
    let installed = validate_signed_old_install_tree(installed_root, current_version, key)?;

    let result = (|| {
        portable_update::extract(archive, &layout.staging, admit_space)?;
        let staged = validate_signed_install_tree(&layout.staging, new_version, key)?;
        if !staged.covers(&installed) {
            return Err("The new payload does not carry every top-level folder in the installed payload".to_string());
        }
        copy_verified_uninstaller(uninstaller, uninstaller_signature_text, &layout.staging, new_version, key)?;
        let estimated_size_kib = tree_size_kib(&layout.staging);
        check(&layout.staging, new_version)?;
        portable_update::publish_folder(&layout.staging, &layout.staged, STAGE_PUBLISH_PATIENCE)
            .map_err(|e| format!("Cannot publish the prepared update: {e}"))?;
        if let Err(error) = portable_update::write_json(
            &layout.staged_record,
            &InstalledStageRecord {
                run_id: run_id.to_string(),
                version: new_version.to_string(),
                from_version: current_version.to_string(),
                automatic,
                estimated_size_kib,
            },
        ) {
            let _ = fs::remove_dir_all(&layout.staged);
            return Err(format!("Cannot record the prepared update: {error}"));
        }
        Ok(staged)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&layout.staging);
    }
    result
}

fn tree_size_kib(root: &Path) -> Option<u32> {
    let mut pending = vec![root.to_path_buf()];
    let mut bytes = 0u64;
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).ok()?;
            if metadata.file_type().is_symlink() {
                return None;
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                bytes = bytes.checked_add(metadata.len())?;
            } else {
                return None;
            }
        }
    }
    u32::try_from(bytes / 1024).ok()
}

/// Starts the prepared executable in its non-mutating validation mode. A
/// timeout or process failure refuses the stage before it can become Ready.
pub fn run_stage_check(stage: &Path, version: Version, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let exe = stage.join(MAIN_EXE);
    let mut child = Command::new(&exe)
        .arg(super::cli::STAGE_CHECK)
        .arg(version.to_string())
        .current_dir(stage)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("The staged version could not be started: {e}"))?;
    wait_for_stage_check(&mut child, deadline, "The staged version check")?;

    // The executable check only validates the payload paths. Exercise the
    // bundled Python and pikepdf core before the ready record is published,
    // while the current installation is still untouched and usable.
    let python = stage.join("python").join("python.exe");
    let smoke = stage.join("engine").join("startup.py");
    let mut child = Command::new(&python)
        .arg("-I")
        .arg("-B")
        .arg(&smoke)
        .current_dir(stage)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("The staged PDF engine could not be started: {e}"))?;
    wait_for_python_stage_check(&mut child, deadline)
}

fn wait_for_python_stage_check(child: &mut Child, deadline: Instant) -> Result<(), String> {
    let mut stderr = child.stderr.take().ok_or("The staged PDF engine diagnostic stream is unavailable")?;
    let reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut buffer = [0u8; 512];
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let keep = read.min(MAX_STAGE_DIAGNOSTIC_BYTES.saturating_sub(captured.len()));
                    captured.extend_from_slice(&buffer[..keep]);
                }
            }
        }
        bounded_stage_diagnostic(&String::from_utf8_lossy(&captured))
    });

    let result = wait_for_stage_check(child, deadline, "The staged PDF engine check");
    let diagnostic = reader.join().ok().flatten();
    match (result, diagnostic) {
        (Ok(()), _) => Ok(()),
        (Err(error), Some(detail)) => Err(format!("{error}: {detail}")),
        (Err(error), None) => Err(error),
    }
}

fn bounded_stage_diagnostic(text: &str) -> Option<String> {
    let detail: String = text
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_STAGE_DIAGNOSTIC_CHARS)
        .collect();
    let detail = detail.trim();
    (!detail.is_empty()).then(|| detail.to_string())
}

fn wait_for_stage_check(child: &mut Child, deadline: Instant, label: &str) -> Result<(), String> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{label} ended with {status}")),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label} did not finish in time"));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label} could not be watched: {error}"));
            }
        }
    }
}

fn verify_artifact(
    path: &Path,
    signature_text: &str,
    artifact: Artifact,
    version: Version,
    key: &PublicKey,
) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!("{} is not a plain update file", path.display()));
    }
    if metadata.len() > artifact.cap() {
        return Err(format!("{} is larger than an update can be", path.display()));
    }
    let signature = super::verify::signature(signature_text)?;
    super::verify::verify_file(path, &signature, key, &artifact.signed_name(version)).map_err(|e| e.to_string())
}

fn copy_verified_uninstaller(
    source: &Path,
    signature_text: &str,
    stage: &Path,
    version: Version,
    key: &PublicKey,
) -> Result<(), String> {
    verify_artifact(source, signature_text, Artifact::Uninstaller, version, key)?;
    let destination = stage.join("uninstall.exe");
    let input = fs::File::open(source).map_err(|e| format!("Cannot open the uninstaller: {e}"))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|e| format!("Cannot stage the uninstaller: {e}"))?;
    let copied = std::io::copy(&mut input.take(Artifact::Uninstaller.cap() + 1), &mut output)
        .map_err(|e| format!("Cannot stage the uninstaller: {e}"))?;
    if copied > Artifact::Uninstaller.cap() {
        let _ = fs::remove_file(&destination);
        return Err("The uninstaller is larger than an update can be".to_string());
    }
    output.sync_all().map_err(|e| format!("Cannot flush the staged uninstaller: {e}"))?;
    drop(output);
    verify_artifact(&destination, signature_text, Artifact::Uninstaller, version, key)
}

fn allowed_extra(path: &str) -> bool {
    ALLOWED_EXTRA_FILES.iter().any(|name| path.eq_ignore_ascii_case(name))
}

fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn collect(
    root: &Path,
    dir: &Path,
    inventory: &Inventory,
    actual: &mut BTreeMap<String, bool>,
    allow_legacy_cache: bool,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot read {}: {e}", dir.display()))?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(|_| "An install path escaped its folder".to_string())?;
        let relative = relative.to_str().ok_or("An install path is not valid Unicode")?.replace('\\', "/");
        if relative.eq_ignore_ascii_case(UPDATE_DIR) {
            continue;
        }
        if ALLOWED_EXTRA_FILES.iter().any(|name| relative.eq_ignore_ascii_case(name)) {
            let metadata = fs::symlink_metadata(&path).map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
            if is_link_or_reparse(&metadata) || !metadata.is_file() {
                return Err(format!("The install folder has an invalid installer record: {relative}"));
            }
            actual.insert(relative.to_lowercase(), true);
            continue;
        }
        entry_components(&relative)?;
        let metadata = fs::symlink_metadata(&path).map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
        if is_link_or_reparse(&metadata) {
            return Err(format!("The install folder contains a link: {relative}"));
        }
        let is_file = metadata.is_file();
        let is_dir = metadata.is_dir();
        if !is_file && !is_dir {
            return Err(format!("The install folder contains a special file: {relative}"));
        }
        if is_dir && allow_legacy_cache && is_legacy_libreoffice_cache(root, &path, &relative, inventory, actual)? {
            continue;
        }
        let folded = relative.to_lowercase();
        if let Some(existing) = actual.insert(folded, is_file) {
            if existing != is_file {
                return Err(format!("The install folder has conflicting paths: {relative}"));
            }
            return Err(format!("The install folder has duplicate paths: {relative}"));
        }
        if is_dir {
            if !inventory.paths.get(&relative.to_lowercase()).is_some_and(|file| !file) {
                return Err(format!("The install folder has an unlisted directory: {relative}"));
            }
            collect(root, &path, inventory, actual, allow_legacy_cache)?;
        }
    }
    Ok(())
}

/// Recognizes runtime-created CPython 3.12 cache directories below the known
/// LibreOffice Python roots. Each bytecode file must match a signed sibling.
fn is_legacy_libreoffice_cache(
    root: &Path,
    cache_dir: &Path,
    relative: &str,
    inventory: &Inventory,
    actual: &mut BTreeMap<String, bool>,
) -> Result<bool, String> {
    cache_dir
        .strip_prefix(root)
        .map_err(|_| "A cache directory escaped the install folder".to_string())?;
    let components: Vec<_> = relative.split('/').collect();
    if components.len() < 3
        || !components[0].eq_ignore_ascii_case("libreoffice")
        || !components.last().is_some_and(|name| name.eq_ignore_ascii_case("__pycache__"))
    {
        return Ok(false);
    }
    let parent_spelling = components[..components.len() - 1].join("/");
    let parent = parent_spelling.to_lowercase();
    if !LEGACY_LIBREOFFICE_PYTHON_ROOTS.iter().any(|known| {
        parent == *known || parent.starts_with(&format!("{known}/"))
    }) || inventory.paths.get(&parent) != Some(&false)
    {
        return Ok(false);
    }

    let mut entries = fs::read_dir(cache_dir)
        .map_err(|e| format!("Cannot inspect {}: {e}", cache_dir.display()))?;
    for entry in entries.by_ref() {
        let entry = entry.map_err(|e| format!("Cannot inspect {}: {e}", cache_dir.display()))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
        if is_link_or_reparse(&metadata) || !metadata.is_file() {
            return Err(format!("The legacy LibreOffice cache contains a non-file entry: {}", path.display()));
        }
        let name = entry.file_name().into_string()
            .map_err(|_| format!("The legacy LibreOffice cache has a non-Unicode name: {}", path.display()))?;
        let Some(source) = signed_python_source(&name, &parent_spelling, inventory) else {
            return Err(format!("The install folder has an unrecognized LibreOffice cache entry: {relative}/{name}"));
        };
        validate_python_312_bytecode(root, &path, &metadata, &source)?;
        let entry_relative = format!("{relative}/{name}");
        if inventory.paths.get(&entry_relative.to_lowercase()) == Some(&true) {
            actual.insert(entry_relative.to_lowercase(), true);
        }
    }
    // CPython creates the folder before its atomic bytecode write and suppresses
    // write failures, so an empty cache directory is a legitimate old install.
    // If the package inventory itself includes cache files, keep those entries
    // represented in the actual tree while allowing additional generated files.
    if inventory.paths.get(&relative.to_lowercase()) == Some(&false) {
        actual.insert(relative.to_lowercase(), false);
    }
    Ok(true)
}

fn signed_python_source(name: &str, parent: &str, inventory: &Inventory) -> Option<String> {
    let stem = name.strip_suffix(".cpython-312.pyc")?;
    let source = format!("{parent}/{stem}.py");
    (inventory.paths.get(&source.to_lowercase()) == Some(&true)).then_some(source)
}

fn validate_python_312_bytecode(
    root: &Path,
    path: &Path,
    metadata: &fs::Metadata,
    source: &str,
) -> Result<(), String> {
    // CPython 3.12's timestamp-based pyc header is 16 bytes: magic, zero
    // flags, timestamp, and source size. Mtime is intentionally not compared:
    // the legacy installer may replace the signed sibling after cache creation.
    if metadata.len() <= 16 {
        return Err(format!("The legacy LibreOffice bytecode is truncated: {}", path.display()));
    }
    let mut file = fs::File::open(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if header[..4] != PYTHON_312_MAGIC || u32::from_le_bytes(header[4..8].try_into().unwrap()) != 0 {
        return Err(format!("The legacy LibreOffice bytecode has an invalid CPython 3.12 header: {}", path.display()));
    }
    let source_path = root.join(source);
    let source_meta = fs::symlink_metadata(&source_path)
        .map_err(|e| format!("Cannot inspect signed Python source {}: {e}", source_path.display()))?;
    if is_link_or_reparse(&source_meta) || !source_meta.is_file() {
        return Err(format!("The signed Python source is not a plain file: {}", source_path.display()));
    }
    let source_size = u32::from_le_bytes(header[12..16].try_into().unwrap());
    if source_meta.len() != u64::from(source_size) {
        return Err(format!("The legacy LibreOffice bytecode does not match its signed source size: {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[cfg(windows)]
    #[test]
    fn stage_publish_waits_for_a_held_file_and_gives_up_after_its_patience() {
        let temp = tempfile::tempdir().unwrap();
        let from = temp.path().join("staging");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("held.dll"), b"x").unwrap();
        let to = temp.path().join("staged");

        let held = fs::File::open(from.join("held.dll")).unwrap();
        let refused = portable_update::publish_folder(&from, &to, Duration::from_millis(300));
        assert!(refused.is_err(), "a folder with an open file cannot be published");
        assert!(from.is_dir() && !to.exists());

        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            drop(held);
        });
        portable_update::publish_folder(&from, &to, Duration::from_secs(30)).unwrap();
        release.join().unwrap();
        assert!(to.join("held.dll").is_file() && !from.exists());
    }

    #[test]
    fn staged_engine_diagnostic_is_bounded_and_contains_no_control_characters() {
        let input = format!("native load failed\r\n{}", "x".repeat(MAX_STAGE_DIAGNOSTIC_CHARS + 100));
        let diagnostic = bounded_stage_diagnostic(&input).expect("diagnostic");
        assert_eq!(diagnostic.len(), MAX_STAGE_DIAGNOSTIC_CHARS);
        assert!(!diagnostic.chars().any(char::is_control));
        assert_eq!(bounded_stage_diagnostic("\r\n\t"), None);
    }

    fn inventory() -> Vec<u8> {
        b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/file.dat\n".to_vec()
    }

    fn libreoffice_inventory() -> Vec<u8> {
        b"libreoffice/program/module.py\npayload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n".to_vec()
    }

    fn python_312_bytecode(source: &[u8]) -> Vec<u8> {
        let mut bytes = PYTHON_312_MAGIC.to_vec();
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&(source.len() as u32).to_le_bytes());
        bytes.extend_from_slice(b"compiled bytecode");
        bytes
    }

    #[test]
    fn inventory_requires_canonical_order_self_entry_and_executable() {
        let parsed = parse_inventory(&inventory()).unwrap();
        assert_eq!(parsed.top_levels, BTreeSet::from(["subdir".to_string(), "spectrapdf.exe".to_string(), "payload-files.txt".to_string(), "payload-files.txt.sig".to_string()]));
        let older = parse_inventory(b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/old.dat\n").unwrap();
        assert!(parsed.covers(&older));
        let removed_root = parse_inventory(b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n").unwrap();
        assert!(!removed_root.covers(&older));
        for bad in [
            b"spectrapdf.exe\npayload-files.txt\npayload-files.txt.sig\n".as_slice(),
            b"payload-files.txt\npayload-files.txt.sig\n".as_slice(),
            b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n../outside\n",
            b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/CON.txt\n",
            b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/file.dat\nsubdir/file.dat\n",
            b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/file.dat",
        ] {
            assert!(parse_inventory(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn inventory_order_matches_dotnet_ordinal_for_supplementary_names() {
        let text = "payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n\u{10000}/file\n\u{e000}/file\n";
        assert!(parse_inventory(text.as_bytes()).is_ok());
    }

    #[test]
    fn install_tree_must_match_inventory_but_may_hold_installer_records() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(INVENTORY_FILE), inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir(root.join("subdir")).unwrap();
        fs::write(root.join("subdir/file.dat"), b"payload").unwrap();
        fs::write(root.join("uninstall.exe"), b"uninstaller").unwrap();
        fs::write(root.join("install-record.json"), b"record").unwrap();
        fs::create_dir(root.join(UPDATE_DIR)).unwrap();
        validate_install_tree(root).unwrap();

        fs::write(root.join("custom.txt"), b"user file").unwrap();
        assert!(validate_install_tree(root).unwrap_err().contains("unlisted entry"));
    }

    #[test]
    fn accepts_only_bytecode_for_signed_libreoffice_sources_without_mutating_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let bytes = libreoffice_inventory();
        let parsed = parse_inventory(&bytes).unwrap();
        fs::write(root.join(INVENTORY_FILE), bytes).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program")).unwrap();
        let source = b"source";
        fs::write(root.join("libreoffice/program/module.py"), source).unwrap();
        let cache = root.join("libreoffice/program/__pycache__");
        fs::create_dir_all(&cache).unwrap();
        let bytecode = cache.join("module.cpython-312.pyc");
        let pyc = python_312_bytecode(source);
        fs::write(&bytecode, &pyc).unwrap();
        assert!(validate_tree(root, &parsed, false).unwrap_err().contains("unlisted directory"));
        validate_tree(root, &parsed, true).unwrap();
        assert_eq!(fs::read(bytecode).unwrap(), pyc);
    }

    #[test]
    fn accepts_cache_under_bundled_importlib_python_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let bytes = b"libreoffice/program/python-core-3.12.13/lib/importlib/module.py\npayload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n";
        let parsed = parse_inventory(bytes).unwrap();
        fs::write(root.join(INVENTORY_FILE), bytes).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        let source = b"importlib source";
        let parent = root.join("libreoffice/program/python-core-3.12.13/lib/importlib");
        fs::create_dir_all(parent.join("__pycache__")).unwrap();
        fs::write(parent.join("module.py"), source).unwrap();
        let bytecode = parent.join("__pycache__/module.cpython-312.pyc");
        fs::write(&bytecode, python_312_bytecode(source)).unwrap();
        validate_tree(root, &parsed, true).unwrap();
    }

    #[test]
    fn accepts_empty_runtime_cache_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let bytes = libreoffice_inventory();
        let parsed = parse_inventory(&bytes).unwrap();
        fs::write(root.join(INVENTORY_FILE), bytes).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program/__pycache__")).unwrap();
        fs::write(root.join("libreoffice/program/module.py"), b"source").unwrap();
        validate_tree(root, &parsed, true).unwrap();
        assert!(validate_tree(root, &parsed, false).unwrap_err().contains("unlisted directory"));
    }

    #[test]
    fn validates_cache_files_already_listed_in_the_payload_inventory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let bytes = b"libreoffice/program/__pycache__/module.cpython-312.pyc\nlibreoffice/program/module.py\npayload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n";
        let parsed = parse_inventory(bytes).unwrap();
        fs::write(root.join(INVENTORY_FILE), bytes).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program/__pycache__")).unwrap();
        let source = b"source";
        fs::write(root.join("libreoffice/program/module.py"), source).unwrap();
        fs::write(
            root.join("libreoffice/program/__pycache__/module.cpython-312.pyc"),
            python_312_bytecode(source),
        ).unwrap();
        validate_tree(root, &parsed, true).unwrap();
        validate_tree(root, &parsed, false).unwrap();
    }

    #[test]
    fn cache_source_lookup_preserves_mixed_case_directory_spelling() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let bytes = b"libreoffice/share/extensions/dict-pt-BR/pythonpath/module.py\npayload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\n";
        let parsed = parse_inventory(bytes).unwrap();
        fs::write(root.join(INVENTORY_FILE), bytes).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        let parent = root.join("libreoffice/share/extensions/dict-pt-BR/pythonpath");
        fs::create_dir_all(parent.join("__pycache__")).unwrap();
        let source = b"dictionary source";
        fs::write(parent.join("module.py"), source).unwrap();
        fs::write(parent.join("__pycache__/module.cpython-312.pyc"), python_312_bytecode(source)).unwrap();
        validate_tree(root, &parsed, true).unwrap();
    }

    #[test]
    fn rejects_and_preserves_unrelated_content_inside_legacy_cache_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parsed = parse_inventory(&libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_FILE), libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program/__pycache__")).unwrap();
        fs::write(root.join("libreoffice/program/module.py"), b"source").unwrap();
        let unrelated = root.join("libreoffice/program/__pycache__/notes.txt");
        fs::write(&unrelated, b"user data").unwrap();
        let error = validate_tree(root, &parsed, true).unwrap_err();
        assert!(error.contains("unrecognized LibreOffice cache entry"), "{error}");
        assert_eq!(fs::read(unrelated).unwrap(), b"user data");
    }

    #[test]
    fn rejects_and_preserves_arbitrary_bytes_with_a_matching_cache_filename() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parsed = parse_inventory(&libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_FILE), libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program/__pycache__")).unwrap();
        fs::write(root.join("libreoffice/program/module.py"), b"source").unwrap();
        let arbitrary = root.join("libreoffice/program/__pycache__/module.cpython-312.pyc");
        fs::write(&arbitrary, b"not Python bytecode, even though the name matches").unwrap();
        let error = validate_tree(root, &parsed, true).unwrap_err();
        assert!(error.contains("invalid CPython 3.12 header"), "{error}");
        assert_eq!(fs::read(arbitrary).unwrap(), b"not Python bytecode, even though the name matches");
    }

    #[test]
    fn rejects_and_preserves_nested_directories_inside_legacy_cache_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parsed = parse_inventory(&libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_FILE), libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program")).unwrap();
        fs::write(root.join("libreoffice/program/module.py"), b"source").unwrap();
        let nested = root.join("libreoffice/program/__pycache__/nested");
        fs::create_dir_all(&nested).unwrap();
        let user_file = nested.join("notes.txt");
        fs::write(&user_file, b"user data").unwrap();
        let error = validate_tree(root, &parsed, true).unwrap_err();
        assert!(error.contains("non-file entry"), "{error}");
        assert_eq!(fs::read(user_file).unwrap(), b"user data");
    }

    #[test]
    fn does_not_accept_cache_outside_libreoffice_or_without_signed_source() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parsed = parse_inventory(&inventory()).unwrap();
        fs::write(root.join(INVENTORY_FILE), inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("subdir/__pycache__")).unwrap();
        fs::write(root.join("subdir/file.dat"), b"payload").unwrap();
        let cache = root.join("subdir/__pycache__/module.cpython-312.pyc");
        fs::write(&cache, b"runtime cache").unwrap();
        assert!(validate_tree(root, &parsed, true).unwrap_err().contains("unlisted directory"));
        assert_eq!(fs::read(cache).unwrap(), b"runtime cache");

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let parsed = parse_inventory(&libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_FILE), libreoffice_inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir_all(root.join("libreoffice/program/__pycache__")).unwrap();
        fs::write(root.join("libreoffice/program/module.py"), b"source").unwrap();
        let orphan = root.join("libreoffice/program/__pycache__/other.cpython-312.pyc");
        fs::write(&orphan, python_312_bytecode(b"source")).unwrap();
        assert!(validate_tree(root, &parsed, true).unwrap_err().contains("unrecognized LibreOffice cache entry"));
        assert_eq!(fs::read(orphan).unwrap(), python_312_bytecode(b"source"));
    }

    #[test]
    fn install_tree_refuses_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(INVENTORY_FILE), inventory()).unwrap();
        fs::write(root.join(INVENTORY_SIGNATURE_FILE), b"signature").unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        fs::create_dir(root.join("subdir")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join(MAIN_EXE), root.join("subdir/file.dat")).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(root.join(MAIN_EXE), root.join("subdir/file.dat")) {
            if error.raw_os_error() == Some(1314) {
                return; // Developer Mode/admin privilege is not enabled on this test host.
            }
            panic!("could not create symlink fixture: {error}");
        }
        assert!(validate_install_tree(root).unwrap_err().contains("link"));
    }

    #[test]
    fn prepared_install_size_excludes_the_rollback_backup() {
        let temp = tempfile::tempdir().unwrap();
        let layout = Layout::new(temp.path());
        fs::create_dir_all(&layout.staging).unwrap();
        fs::create_dir_all(&layout.backup).unwrap();
        fs::write(layout.staging.join(MAIN_EXE), vec![0; 1_023]).unwrap();
        fs::write(layout.staging.join("uninstall.exe"), vec![0; 1_026]).unwrap();
        fs::write(layout.backup.join(MAIN_EXE), vec![0; 64 * 1024]).unwrap();
        assert_eq!(tree_size_kib(&layout.staging), Some(2));
    }

    #[test]
    fn a_signature_for_another_asset_cannot_authorize_the_inventory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(INVENTORY_FILE), inventory()).unwrap();
        let portable_signature = super::super::verify::signature_text(super::super::verify::fixtures::PORTABLE_SIG).unwrap();
        let encoded_signature = base64::engine::general_purpose::STANDARD.encode(portable_signature);
        fs::write(root.join(format!("{INVENTORY_FILE}.sig")), encoded_signature).unwrap();
        let key = super::super::verify::public_key(super::super::verify::fixtures::PUBLIC_KEY).unwrap();
        let version = Version::parse("2026.1101.160").unwrap();
        let error = validate_signed_install_tree(root, version, &key).unwrap_err();
        assert!(error.contains("signature is for spectrapdf-2026.1101.160-portable.zip"), "{error}");
    }

    #[test]
    fn validates_a_base64_encoded_inventory_signature() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let inventory = include_bytes!("fixtures/spectrapdf-2026.1204.177-payload-files.txt");
        fs::write(root.join(INVENTORY_FILE), inventory).unwrap();
        fs::write(
            root.join(INVENTORY_SIGNATURE_FILE),
            include_str!("fixtures/installed-update-inventory.sig.b64"),
        )
        .unwrap();
        fs::write(root.join(MAIN_EXE), b"exe").unwrap();
        let key = super::super::verify::public_key(include_str!("fixtures/installed-update-test-pubkey.b64"))
            .unwrap();
        let version = Version::parse("2026.1204.177").unwrap();

        validate_signed_install_tree(root, version, &key).unwrap();
    }
}
