//! Validation helpers for a staged update of an installed Windows copy. The
//! release-owned `payload-files.txt` is the allow-list for the
//! install tree; unknown files cause the caller to keep using the installer.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::portable_update::{self, entry_components, Layout, MAIN_EXE, UPDATE_DIR};
use super::source::Artifact;
use super::version::Version;
use minisign_verify::PublicKey;

pub const INVENTORY_FILE: &str = "payload-files.txt";
pub const INVENTORY_SIGNATURE_FILE: &str = "payload-files.txt.sig";
const MAX_INVENTORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_INVENTORY_ENTRIES: usize = 250_000;
const ALLOWED_EXTRA_FILES: [&str; 3] = ["uninstall.exe", "install-record.json", "install-record.json.tmp"];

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
    let inventory_path = root.join(INVENTORY_FILE);
    let signature_path = root.join(INVENTORY_SIGNATURE_FILE);
    let inventory_meta = fs::symlink_metadata(&inventory_path)
        .map_err(|e| format!("Cannot inspect {}: {e}", inventory_path.display()))?;
    if inventory_meta.file_type().is_symlink() || !inventory_meta.is_file() {
        return Err("The payload inventory is not a plain file".to_string());
    }
    let inventory_bytes = fs::read(&inventory_path)
        .map_err(|e| format!("Cannot read {}: {e}", inventory_path.display()))?;
    let signature_meta = fs::symlink_metadata(&signature_path)
        .map_err(|e| format!("Cannot inspect {}: {e}", signature_path.display()))?;
    if signature_meta.file_type().is_symlink() || !signature_meta.is_file() || signature_meta.len() > 4096 {
        return Err("The payload inventory signature is not a plain bounded file".to_string());
    }
    let signature_text = fs::read_to_string(&signature_path)
        .map_err(|e| format!("Cannot read {}: {e}", signature_path.display()))?;
    let signature = super::verify::signature(&signature_text)?;
    super::verify::verify_reader(
        inventory_bytes.as_slice(),
        &signature,
        key,
        &inventory_signed_name(version),
    )
    .map_err(|e| e.to_string())?;
    let inventory = parse_inventory(&inventory_bytes)?;
    validate_tree(root, &inventory)?;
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
    validate_tree(root, &inventory)?;
    Ok(inventory)
}

fn validate_tree(root: &Path, inventory: &Inventory) -> Result<(), String> {
    let mut actual = BTreeMap::<String, bool>::new();
    collect(root, root, &inventory, &mut actual)?;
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
    let installed = validate_signed_install_tree(installed_root, current_version, key)?;
    verify_artifact(archive, archive_signature_text, Artifact::Portable, new_version, key)?;
    verify_artifact(uninstaller, uninstaller_signature_text, Artifact::Uninstaller, new_version, key)?;

    let result = (|| {
        portable_update::extract(archive, &layout.staging, admit_space)?;
        let staged = validate_signed_install_tree(&layout.staging, new_version, key)?;
        if !staged.covers(&installed) {
            return Err("The new payload does not carry every top-level folder in the installed payload".to_string());
        }
        copy_verified_uninstaller(uninstaller, uninstaller_signature_text, &layout.staging, new_version, key)?;
        let estimated_size_kib = tree_size_kib(&layout.staging);
        check(&layout.staging, new_version)?;
        fs::rename(&layout.staging, &layout.staged)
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
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("The staged version check ended with {status}")),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("The staged version check did not finish in time".to_string());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("The staged version check could not be watched: {error}"));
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

fn collect(root: &Path, dir: &Path, inventory: &Inventory, actual: &mut BTreeMap<String, bool>) -> Result<(), String> {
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
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(format!("The install folder has an invalid installer record: {relative}"));
            }
            actual.insert(relative.to_lowercase(), true);
            continue;
        }
        entry_components(&relative)?;
        let metadata = fs::symlink_metadata(&path).map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("The install folder contains a link: {relative}"));
        }
        let is_file = metadata.is_file();
        let is_dir = metadata.is_dir();
        if !is_file && !is_dir {
            return Err(format!("The install folder contains a special file: {relative}"));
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
            collect(root, &path, inventory, actual)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory() -> Vec<u8> {
        b"payload-files.txt\npayload-files.txt.sig\nspectrapdf.exe\nsubdir/file.dat\n".to_vec()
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
        fs::write(root.join(format!("{INVENTORY_FILE}.sig")), portable_signature).unwrap();
        let key = super::super::verify::public_key(super::super::verify::fixtures::PUBLIC_KEY).unwrap();
        let version = Version::parse("2026.1101.160").unwrap();
        let error = validate_signed_install_tree(root, version, &key).unwrap_err();
        assert!(error.contains("signature is for spectrapdf-2026.1101.160-portable.zip"), "{error}");
    }
}
