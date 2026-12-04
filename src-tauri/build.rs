use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Source of the engine payload and the staged tree the bundler reads.
///
/// The bundler cannot express an exclusion: a `resources` entry naming a
/// directory is walked with `walkdir` and every file under it is copied, and
/// the glob form has no negation. `src/engine` in any checkout that has run
/// the engine carries ignored `__pycache__/*.pyc` and may carry any other
/// untracked file, so pointing the bundle at it ships whatever the working
/// tree happens to hold. The bundle points at this staging instead, and the
/// staging is built from an exact checked-in manifest -- a file with no row
/// cannot enter the payload, and a row whose bytes do not match its recorded
/// size and SHA-256 fails the build.
const ENGINE_SOURCE: &str = "../src/engine";
const ENGINE_STAGING: &str = "engine-payload";
const MANIFEST: &str = "../src/engine/PAYLOAD-MANIFEST.tsv";
const MANIFEST_HEADER: &str = "path\tsize\tsha256";
const PRODUCTION_IDENTIFIER: &str = "com.spectrapdf.app";
const UPDATE_TRIAL_IDENTIFIER: &str = "com.spectrapdf.update-trial";
const PRODUCTION_PRODUCT_NAME: &str = "Spectra PDF";
const UPDATE_TRIAL_PRODUCT_NAME: &str = "Spectra PDF Update Trial";

fn validate_update_trial_build() {
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    let test_source_feature = env::var_os("CARGO_FEATURE_UPDATE_TEST_SOURCE").is_some();
    let config = env::var("TAURI_CONFIG").ok().map(|raw| {
        serde_json::from_str::<serde_json::Value>(&raw).expect("TAURI_CONFIG must be valid JSON")
    });
    let config = config.as_ref();
    let removed_product_name = config
        .and_then(|value| value.as_object())
        .is_some_and(|object| {
            object
                .get("productName")
                .is_some_and(serde_json::Value::is_null)
        });
    let removed_identifier = config
        .and_then(|value| value.as_object())
        .is_some_and(|object| {
            object
                .get("identifier")
                .is_some_and(serde_json::Value::is_null)
        });
    let removed_installer_hooks = config.is_some_and(|value| {
        value
            .pointer("/bundle")
            .is_some_and(serde_json::Value::is_null)
            || value
                .pointer("/bundle/windows")
                .is_some_and(serde_json::Value::is_null)
            || value
                .pointer("/bundle/windows/nsis")
                .is_some_and(serde_json::Value::is_null)
            || value
                .pointer("/bundle/windows/nsis")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|object| {
                    object
                        .get("installerHooks")
                        .is_some_and(serde_json::Value::is_null)
                })
    });
    let main_binary_name = config.and_then(|value| value.pointer("/mainBinaryName"));
    let valid_binary_name = match main_binary_name {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(name)) => name == "spectrapdf",
        Some(_) => false,
    };
    let identifier = config
        .and_then(|value| value.get("identifier"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(PRODUCTION_IDENTIFIER);
    let product_name = config
        .and_then(|value| value.get("productName"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(PRODUCTION_PRODUCT_NAME);
    let installer_hooks = config
        .and_then(|value| value.get("bundle"))
        .and_then(|value| value.get("windows"))
        .and_then(|value| value.get("nsis"))
        .and_then(|value| value.get("installerHooks"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("nsis-hooks.nsh");
    let trial_config = identifier == UPDATE_TRIAL_IDENTIFIER
        && product_name == UPDATE_TRIAL_PRODUCT_NAME
        && Path::new(installer_hooks)
            .file_name()
            .is_some_and(|name| name == "nsis-hooks-update-trial.nsh")
        && !removed_identifier
        && !removed_product_name
        && !removed_installer_hooks
        && valid_binary_name;
    let production_config = identifier == PRODUCTION_IDENTIFIER
        && product_name == PRODUCTION_PRODUCT_NAME
        && Path::new(installer_hooks)
            .file_name()
            .is_some_and(|name| name == "nsis-hooks.nsh")
        && !removed_identifier
        && !removed_product_name
        && !removed_installer_hooks
        && valid_binary_name;
    if !(test_source_feature && trial_config) && !(!test_source_feature && production_config) {
        panic!(
            "Tauri identity, installer hooks, and update-test-source must select the same build mode (feature={test_source_feature}, identifier={identifier}, productName={product_name}, installerHooks={installer_hooks})"
        );
    }
}

struct Row {
    path: String,
    size: u64,
    sha256: String,
}

/// A row path names a file under the staging root and nothing else: relative,
/// forward-slashed, no `..`, no drive letter, no root escape.
fn validate_row_path(path: &str) {
    if path.is_empty() {
        panic!("engine payload manifest: empty path");
    }
    if path.contains('\\') {
        panic!("engine payload manifest: backslash in path: {path}");
    }
    if path.contains(':') {
        panic!("engine payload manifest: drive letter or colon in path: {path}");
    }
    if path.starts_with('/') {
        panic!("engine payload manifest: absolute path: {path}");
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            panic!("engine payload manifest: path escapes the payload root: {path}");
        }
    }
}

fn read_manifest(manifest: &Path) -> Vec<Row> {
    let text =
        fs::read_to_string(manifest).unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
    let mut lines = text.lines();
    match lines.next() {
        Some(header) if header == MANIFEST_HEADER => {}
        other => {
            panic!("engine payload manifest header is {other:?}; expected {MANIFEST_HEADER:?}")
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 3 {
            panic!("engine payload manifest: malformed row: {line}");
        }
        let path = fields[0].to_string();
        validate_row_path(&path);
        if !seen.insert(path.clone()) {
            panic!("engine payload manifest: duplicate path: {path}");
        }
        let size: u64 = fields[1]
            .parse()
            .unwrap_or_else(|e| panic!("engine payload manifest: bad size for {path}: {e}"));
        let sha256 = fields[2].to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            panic!("engine payload manifest: bad sha256 for {path}");
        }
        rows.push(Row { path, size, sha256 });
    }
    if rows.is_empty() {
        panic!("engine payload manifest lists no files");
    }
    rows
}

fn stage_row(source_root: &Path, staging: &Path, row: &Row) {
    let source = source_root.join(&row.path);
    let meta = fs::symlink_metadata(&source)
        .unwrap_or_else(|e| panic!("engine payload source missing: {}: {e}", source.display()));
    if meta.file_type().is_symlink() {
        panic!("engine payload source is a symlink: {}", source.display());
    }
    if !meta.is_file() {
        panic!("engine payload source is not a file: {}", source.display());
    }

    let bytes = fs::read(&source).unwrap_or_else(|e| panic!("read {}: {e}", source.display()));
    if bytes.len() as u64 != row.size {
        panic!(
            "engine payload size mismatch for {}: manifest {} bytes, source {} bytes",
            row.path,
            row.size,
            bytes.len()
        );
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if digest != row.sha256 {
        panic!(
            "engine payload sha256 mismatch for {}: manifest {}, source {}",
            row.path, row.sha256, digest
        );
    }

    let target = staging.join(&row.path);
    // Tauri emits rerun-if-changed for each staged resource. Rewriting an
    // unchanged file here makes it newer than Cargo's build-start timestamp,
    // so the next Cargo invocation rebuilds the app and all resources again.
    // Always validate the source above, but preserve byte-identical outputs.
    if target.exists() {
        let staged = fs::read(&target).unwrap_or_else(|e| panic!("read {}: {e}", target.display()));
        if staged == bytes {
            return;
        }
        // Replace the directory entry rather than modifying an existing
        // inode: a corrupted staging file could be hard-linked elsewhere.
        fs::remove_file(&target).unwrap_or_else(|e| panic!("replace {}: {e}", target.display()));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|e| panic!("create {}: {e}", parent.display()));
    }
    fs::write(&target, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", target.display()));
}

/// Any reparse point, not only a symlink: a junction or mount point under the
/// payload redirects the walk (and the bundler's copy) outside the tree.
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn collect_staged(dir: &Path, prefix: &str, found: &mut BTreeSet<String>) {
    // Check the root too: the per-entry checks cannot see a staging root
    // replaced by a junction. Never read, write or prune through it.
    let meta = fs::symlink_metadata(dir).unwrap_or_else(|e| panic!("stat {}: {e}", dir.display()));
    if is_reparse_point(&meta) || !meta.is_dir() {
        panic!(
            "engine payload root is not an ordinary directory: {}",
            dir.display()
        );
    }
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let entry = entry.expect("read staged entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
        if is_reparse_point(&meta) {
            panic!(
                "engine payload tree carries a reparse point: {}",
                path.display()
            );
        }
        if meta.is_dir() {
            collect_staged(&path, &rel, found);
        } else {
            found.insert(rel);
        }
    }
}

/// Removes every directory under `dir` that holds no file, deepest first.
/// Returns whether `dir` itself is empty afterwards; the root is left to the
/// caller.
fn remove_empty_dirs(dir: &Path) -> bool {
    let mut empty = true;
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let entry = entry.expect("read copied entry");
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
        if is_reparse_point(&meta) {
            panic!(
                "engine payload tree carries a reparse point: {}",
                path.display()
            );
        }
        if meta.is_dir() {
            if remove_empty_dirs(&path) {
                fs::remove_dir(&path)
                    .unwrap_or_else(|e| panic!("remove stale directory {}: {e}", path.display()));
            } else {
                empty = false;
            }
        } else {
            empty = false;
        }
    }
    empty
}

/// Refuses the build rather than letting cached bytecode reach a bundle.
fn assert_no_bytecode(staged: &BTreeSet<String>) {
    for rel in staged {
        if rel.split('/').any(|c| c == "__pycache__")
            || rel.ends_with(".pyc")
            || rel.ends_with(".pyo")
        {
            panic!("staged engine payload carries {rel}");
        }
    }
}

/// `target/<profile>/engine`: where `tauri_build::build()` copies the staged
/// payload for a dev run, and the tree the portable bundle is cut from.
fn copied_resources_dir() -> Option<PathBuf> {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").ok()?);
    let profile_dir = profile_dir_from_out_dir(&out_dir)?;
    let copied = profile_dir.join("engine");
    copied.is_dir().then_some(copied)
}

/// The profile directory (`target/<profile>`) that `tauri_build::build()` copies
/// the resources into, found the way tauri-build 2.7 finds it: walk up from
/// `OUT_DIR` to the `build` directory and take its parent. `OUT_DIR` is
/// `<profile>/build/<crate>-<hash>/out` before Cargo 1.100 and
/// `<profile>/build/<crate>/<hash>/out` since, so a fixed depth is wrong for one
/// of them: it named `<profile>/build` and left the verifier reading a stale
/// copy.
fn profile_dir_from_out_dir(out_dir: &Path) -> Option<&Path> {
    out_dir
        .ancestors()
        .find(|path| path.file_name() == Some(std::ffi::OsStr::new("build")))
        .and_then(Path::parent)
}

/// The resource copy into `target/<profile>/engine` is additive: a file the
/// manifest no longer lists survives there from an earlier build and rides
/// into the portable staging, which is cut from that tree. Pruning runs before
/// the copy, so the tree ends up as exactly the manifest set. A deletion that
/// fails is fatal: a stale file left in place is exactly the leak this
/// prevents, and an empty `__pycache__` left behind is still a rejected path.
fn prune_copied_resources(expected: &BTreeSet<String>) {
    let Some(copied) = copied_resources_dir() else {
        return;
    };
    prune_payload(&copied, expected);
}

/// Reconcile an existing payload without touching files that still belong.
/// The complete walk rejects reparse points before any deletion or write.
fn prune_payload(dir: &Path, expected: &BTreeSet<String>) {
    let mut present = BTreeSet::new();
    collect_staged(dir, "", &mut present);
    for stale in present.difference(expected) {
        let path = dir.join(stale);
        fs::remove_file(&path)
            .unwrap_or_else(|e| panic!("remove stale payload file {}: {e}", path.display()));
    }
    remove_empty_dirs(dir);
}

/// The copied tree after `tauri_build::build()` is exactly the manifest, by
/// path set and by bytes. The prune and the copy each assume the other did
/// its half; this is the check that neither assumption went unmet.
fn verify_copied_resources(rows: &[Row]) {
    let Some(copied) = copied_resources_dir() else {
        return;
    };
    let mut present = BTreeSet::new();
    collect_staged(&copied, "", &mut present);
    let expected: BTreeSet<String> = rows.iter().map(|r| r.path.clone()).collect();
    if let Some(extra) = present.difference(&expected).next() {
        panic!("copied engine payload carries an unmanifested file: {extra}");
    }
    if let Some(missing) = expected.difference(&present).next() {
        panic!("copied engine payload is missing a manifest row: {missing}");
    }
    assert_no_bytecode(&present);
    for row in rows {
        let path = copied.join(&row.path);
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if bytes.len() as u64 != row.size || digest != row.sha256 {
            panic!(
                "copied engine payload bytes differ from the manifest for {}: manifest {} bytes {}, copied {} bytes {}",
                row.path,
                row.size,
                row.sha256,
                bytes.len(),
                digest
            );
        }
    }
}

fn stage_engine_payload() -> Vec<Row> {
    let source = PathBuf::from(ENGINE_SOURCE);
    let staging = PathBuf::from(ENGINE_STAGING);
    let manifest = PathBuf::from(MANIFEST);
    println!("cargo:rerun-if-changed={ENGINE_SOURCE}");
    println!("cargo:rerun-if-changed={MANIFEST}");
    // Tauri watches the enumerated files, but additions also need to trigger
    // reconciliation (including ignored bytecode and empty directories).
    println!("cargo:rerun-if-changed={ENGINE_STAGING}");

    let rows = read_manifest(&manifest);
    let expected: BTreeSet<String> = rows.iter().map(|r| r.path.clone()).collect();

    // Retain correct files and their mtimes, pruning everything else. A full
    // teardown here creates an endless Cargo invalidation cycle (see stage_row).
    // symlink_metadata also sees dangling links rather than treating them as
    // an absent directory that create_dir_all may follow.
    match fs::symlink_metadata(&staging) {
        Ok(_) => prune_payload(&staging, &expected),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("stat {}: {e}", staging.display()),
    }
    fs::create_dir_all(&staging).unwrap_or_else(|e| panic!("create {}: {e}", staging.display()));
    for row in &rows {
        stage_row(&source, &staging, row);
    }

    let mut staged = BTreeSet::new();
    collect_staged(&staging, "", &mut staged);
    if let Some(extra) = staged.difference(&expected).next() {
        panic!("staged engine payload carries an unmanifested file: {extra}");
    }
    if let Some(missing) = expected.difference(&staged).next() {
        panic!("staged engine payload is missing a manifest row: {missing}");
    }
    assert_no_bytecode(&staged);
    prune_copied_resources(&expected);
    rows
}

/// Give integration-test binaries the same Common Controls v6 activation
/// context the product executable gets from its embedded manifest.
///
/// A test that links the library pulls in imports comctl32 exports only under
/// version 6 (`SetWindowSubclass`, `TaskDialogIndirect`). Without a manifest
/// the loader binds version 5, and the process dies before `main` with
/// STATUS_ENTRYPOINT_NOT_FOUND — a failure that names no symbol and looks
/// nothing like a test failure. `rustc-link-arg-tests` reaches `tests/*.rs`
/// targets only: the product's own manifest is untouched, and the lib's own
/// unit-test binary is NOT covered, so a test that needs an app belongs in
/// `tests/`.
fn manifest_test_binaries() {
    // The very resource object `tauri_build::build` links into the product
    // executable, so the two carry ONE manifest rather than two that can
    // disagree.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let resource = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("resource.lib");
    if resource.is_file() {
        println!("cargo:rustc-link-arg-tests={}", resource.display());
    }
}

fn main() {
    validate_update_trial_build();
    let rows = stage_engine_payload();
    tauri_build::build();
    verify_copied_resources(&rows);
    manifest_test_binaries();
}
