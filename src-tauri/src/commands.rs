use crate::engine;
use std::fs;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

// ── Path canonicalization (the path-identity gate) ───────────────────────
//
// File identity is the raw path STRING app-wide (`state.files` is keyed on
// it; tabs/recents/PageRef.sourceDocId take string equality), and Windows
// hands the same file over as several spellings — case, slash direction,
// 8.3 short names, mapped drives. The fix is ONE rule: every path
// canonicalizes at the Rust boundary before the renderer ever sees it, so
// string identity IS identity for every existing consumer. `dunce` because
// std's canonicalize returns \\?\-prefixed verbatim paths on Windows, which
// would leak into titles and recents.

pub(crate) fn canonical_path(p: &str) -> String {
    dunce::canonicalize(p)
        .map(|pb| pb.to_string_lossy().to_string())
        // A path that doesn't resolve (not-yet-created Save As target, race)
        // passes through untouched — refusing here would break flows that
        // legitimately name new files.
        .unwrap_or_else(|_| p.to_string())
}

/// The document extensions this app opens, lowercase, without the dot.
///
/// One list, so the native dialog filter and the two argv paths (shell
/// association, Open With, second-instance forwarding) cannot disagree about
/// what the product opens.
pub(crate) const OPENABLE_DOCUMENT_EXTENSIONS: [&str; 2] = ["pdf", "pdfx"];

/// Whether an argv token names a document this app opens.
///
/// Case-insensitive on the extension, and a bare `.pdf` with no stem is not a
/// document. Option-looking tokens are excluded here rather than at each call
/// site so a single predicate answers "is this argument a file to open".
pub(crate) fn is_openable_document_path(arg: &str) -> bool {
    if arg.starts_with('-') {
        return false;
    }
    let Some((stem, extension)) = arg.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || stem.ends_with(['/', '\\', ':']) {
        return false;
    }
    let extension = extension.to_ascii_lowercase();
    OPENABLE_DOCUMENT_EXTENSIONS.contains(&extension.as_str())
}

/// Renderer-callable form, for paths that arrive THROUGH the webview (file
/// drops) rather than from a Rust producer. A path naming a file that is
/// already claimed under another spelling answers with that spelling, so the
/// open funnel sees one document rather than two.
#[tauri::command]
pub async fn canonicalize_paths(app: AppHandle, paths: Vec<String>) -> Result<Vec<String>, String> {
    let claims = app.state::<crate::app_windows::ClaimState>();
    Ok(paths
        .iter()
        .map(|p| {
            let canonical = canonical_path(p);
            claims.claimed_alias(&canonical).unwrap_or(canonical)
        })
        .collect())
}

/// How a remembered path resolves, for a caller that prunes a list on the
/// answer.
///
/// `Missing` is the only status that licenses a deletion, so it is reserved
/// for a POSITIVE finding: the lookup completed and nothing is at the path.
/// A lookup that merely declines to answer — denied, offline, stalled, or
/// aimed at a volume that is not currently reachable — is `Indeterminate`,
/// never `Missing`. A file that is present but unopenable is `Exists`;
/// readability is a different question and is not asked here.
#[derive(serde::Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum PathStatus {
    Exists,
    Missing,
    Indeterminate,
}

/// Bounds the task fan-out one call can create. The recents list holds ten
/// entries, so a batch approaching this size is a caller error, not a load.
const CLASSIFY_MAX_BATCH: usize = 64;

/// Applied per PATH, never per batch: one unreachable share spends this
/// deadline on its own task while every other path answers at full speed.
const CLASSIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Classifies paths by existence alone — no file is opened and no byte is
/// read, so a corrupt document and a sound one are both `Exists`.
///
/// Output is positional: `out[i]` classifies `paths[i]`. Each path is
/// classified on its own task with its own deadline, so a batch costs the
/// slowest single path rather than the sum of all of them.
#[tauri::command]
pub async fn classify_recent_paths(paths: Vec<String>) -> Result<Vec<PathStatus>, String> {
    if paths.len() > CLASSIFY_MAX_BATCH {
        return Err(format!(
            "batch too large: {} (max {CLASSIFY_MAX_BATCH})",
            paths.len()
        ));
    }
    let mut handles = Vec::with_capacity(paths.len());
    for p in paths {
        handles.push(tauri::async_runtime::spawn(classify_one_path(p)));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        // Awaiting in spawn order is what makes the result positional; the
        // tasks themselves complete in whatever order the volumes allow.
        out.push(h.await.unwrap_or(PathStatus::Indeterminate));
    }
    Ok(out)
}

async fn classify_one_path(path: String) -> PathStatus {
    // `metadata` blocks for as long as the volume takes to answer, which for
    // a disconnected network path is tens of seconds.
    let join = tauri::async_runtime::spawn_blocking(move || -> PathStatus {
        let canonical = canonical_path(&path);
        let p = Path::new(&canonical);
        match std::fs::metadata(p) {
            // Metadata that resolves to something other than a file means
            // another entry occupies the name now: the remembered document is
            // gone.
            Ok(meta) => {
                if meta.is_file() {
                    PathStatus::Exists
                } else {
                    PathStatus::Missing
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // NotFound does not distinguish "this file is gone" from "the
                // volume it lives on is not reachable right now": an unmapped
                // drive letter and an unreachable UNC server both surface this
                // same kind, identical to a deleted file under a present
                // parent. Only a lookup whose OWN ROOT — the drive-letter root
                // `C:\`, or the share root `\\server\share\` — independently
                // resolves licenses treating the path as positively dead. A
                // missing intermediate directory still classifies `Missing`,
                // because the root above it answers.
                let root_reachable = p
                    .ancestors()
                    .last()
                    .is_some_and(|root| std::fs::metadata(root).is_ok());
                if root_reachable {
                    PathStatus::Missing
                } else {
                    PathStatus::Indeterminate
                }
            }
            // Permission denied, device error, and every kind not named above.
            Err(_) => PathStatus::Indeterminate,
        }
    });
    match tokio::time::timeout(CLASSIFY_TIMEOUT, join).await {
        Ok(Ok(status)) => status,
        // The blocking task panicked or its pool is shutting down.
        Ok(Err(_)) => PathStatus::Indeterminate,
        // Deadline. A blocking filesystem call cannot be cancelled, so the
        // pool thread stays with it until the volume answers and the answer
        // is then discarded.
        Err(_) => PathStatus::Indeterminate,
    }
}

/// The managed folder a portfolio's members extract into for "Open member":
/// `app-data/portfolio-members/<stem>-<hash16>` — the stem for readability,
/// a hash of the full canonical path so two same-named portfolios in
/// different folders never mix members. DefaultHasher's instability across
/// Rust versions is fine here: a changed hash just mints a fresh folder, and
/// the extracted copies are working files, not a durable store.
#[tauri::command]
pub async fn portfolio_member_dir(
    app: AppHandle,
    portfolio_path: String,
) -> Result<String, String> {
    use std::hash::{Hash, Hasher};
    let canonical = canonical_path(&portfolio_path);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    canonical.hash(&mut h);
    let stem = std::path::Path::new(&canonical)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "portfolio".into());
    let safe_stem: String = stem
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let dir = crate::portable::data_root(&app)?
        .join("portfolio-members")
        .join(format!("{}-{:016x}", safe_stem, h.finish()));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create the members folder {}: {}", dir.display(), e))?;
    Ok(dunce::simplified(&dir).to_string_lossy().into_owned())
}

/// Where an extracted member may live for `open_portfolio_member_file` —
/// pure so the scope gate is testable without an AppHandle.
pub(crate) fn is_managed_member_path(base: &std::path::Path, canonical: &std::path::Path) -> bool {
    canonical.starts_with(base) && canonical != base
}

/// Shell-open an extracted portfolio member with the OS default handler.
/// The scope is the managed portfolio-members directory only: the path is
/// re-canonicalized and must sit inside it, so this command can never open
/// (or probe) an arbitrary path. Extraction happens first through the
/// engine; this only ever launches what that flow just wrote.
#[tauri::command]
pub async fn open_portfolio_member_file(app: AppHandle, path: String) -> Result<(), String> {
    let base = crate::portable::data_root(&app)?.join("portfolio-members");
    let base = dunce::simplified(&base).to_path_buf();
    let canonical = std::path::PathBuf::from(canonical_path(&path));
    if !is_managed_member_path(&base, &canonical) {
        return Err("Not a managed portfolio member file.".to_string());
    }
    if !canonical.is_file() {
        return Err(format!("Member file not found: {}", canonical.display()));
    }
    if !is_openable_member_type(&canonical) || windows_calls_dangerous(&canonical) {
        // The window maps this exact text to its own message and offers to
        // show the file in its folder instead.
        return Err(UNSAFE_MEMBER_TYPE.to_string());
    }
    mark_from_internet(&canonical);
    use tauri_plugin_shell::ShellExt;
    #[allow(deprecated)]
    app.shell()
        .open(canonical.to_string_lossy().to_string(), None)
        .map_err(|e| e.to_string())
}

/// The refusal `open_portfolio_member_file` returns for a type it will not
/// hand to the shell. The window matches this exact text.
pub(crate) const UNSAFE_MEMBER_TYPE: &str = "UNSAFE_MEMBER_TYPE";

/// The member types the shell may open, lowercase, without the dot.
///
/// A file inside a PDF can come from anyone, and the shell runs whatever the
/// extension says: a program, a script, a shortcut or an installer would run
/// with one click. So this is a list of documents, pictures and media that
/// open in a viewer, and every other type is refused. Macro-enabled Office
/// types and HTML are left out on purpose.
pub(crate) const OPENABLE_MEMBER_EXTENSIONS: [&str; 31] = [
    "pdf", "txt", "csv", "tsv", "log", "md", "json",
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff",
    "docx", "xlsx", "pptx", "odt", "ods", "odp",
    "mp3", "wav", "m4a", "flac", "ogg", "mp4", "m4v", "mov", "webm", "mkv",
];

/// Whether `path` is a member type the shell may open. Pure, so the list is
/// testable without an AppHandle. The extension must match exactly, so a
/// name that ends in a dot or a space ("a.exe.", "a.txt ") has no listed
/// extension and is refused.
pub(crate) fn is_openable_member_type(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
        return false;
    };
    // An NTFS stream name ("a.txt:x.exe") is not a plain file name.
    if name.contains(':') {
        return false;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    let ext = ext.to_ascii_lowercase();
    OPENABLE_MEMBER_EXTENSIONS.contains(&ext.as_str())
}

/// Marks an extracted member as downloaded from the internet, so Windows and
/// Office open it with their usual caution (Protected View, SmartScreen).
/// Best effort: a drive without alternate data streams has no mark to give.
#[cfg(windows)]
fn mark_from_internet(path: &Path) {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    let _ = fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(windows))]
fn mark_from_internet(_path: &Path) {}

/// Whether Windows itself lists this file's type as dangerous to open
/// (`AssocIsDangerous`). The fixed list above already leaves such types out;
/// this is a second check against a machine where a listed type was given a
/// handler that runs code, such as a script host for `.txt`.
#[cfg(windows)]
fn windows_calls_dangerous(path: &Path) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::AssocIsDangerous;
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return true;
    };
    let assoc = HSTRING::from(format!(".{ext}").as_str());
    unsafe { AssocIsDangerous(&assoc) }.as_bool()
}

#[cfg(not(windows))]
fn windows_calls_dangerous(_path: &Path) -> bool {
    false
}

// ── File dialogs ──────────────────────────────────────────────────────────

#[tauri::command]
pub async fn open_files_dialog(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, String> {
    // Parenting makes the native dialog modal to the app window — without it
    // the main window stays interactive and can stack dialogs.
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("PDF Files", &["pdf", "pdfx"])
        .blocking_pick_files();

    match result {
        Some(paths) => {
            let mut out = Vec::new();
            for p in paths {
                if let Ok(pb) = p.into_path() {
                    out.push(canonical_path(&pb.to_string_lossy()));
                }
            }
            Ok(out)
        }
        None => Ok(vec![]),
    }
}

/// The save dialog's file type, from the default name's extension. A score
/// name under the PDF filter would be given `.pdf` by the Windows dialog.
fn save_filter(default_path: Option<&str>) -> (&'static str, &'static [&'static str]) {
    let extension = default_path
        .and_then(|path| Path::new(path).extension())
        .map(|ext| ext.to_string_lossy().to_lowercase());
    match extension.as_deref() {
        Some("mxl" | "musicxml") => ("MusicXML", &["mxl", "musicxml"]),
        None | Some("" | "pdf" | "pdfx") => ("PDF Files", &["pdf", "pdfx"]),
        // An extracted attachment keeps its own type: under the PDF filter
        // the dialog can add ".pdf" to a text file or a picture.
        Some(_) => ("All Files", &["*"]),
    }
}

#[tauri::command]
pub async fn save_file_dialog(
    app: AppHandle,
    window: tauri::WebviewWindow,
    default_path: Option<String>,
) -> Result<Option<String>, String> {
    let (filter, extensions) = save_filter(default_path.as_deref());
    let mut builder = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter(filter, extensions);
    if let Some(ref path) = default_path {
        builder = builder.set_file_name(path);
    }
    let result = builder.blocking_save_file();
    match result {
        Some(path) => match path.into_path() {
            // An EXISTING target canonicalizes (overwrite flows can be
            // reopened later under the same spelling); a brand-new file
            // fails to resolve and passes through as the dialog spelled it.
            Ok(pb) => {
                let resolved = canonical_path(&pb.to_string_lossy());
                allow_picked_path(&app, &resolved);
                Ok(Some(resolved))
            }
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Add a USER-PICKED path to the fs plugin's runtime scope — the official
/// dialog plugin's own trust model (a path the user chose in a native dialog
/// becomes readable/writable to the webview), mirrored here because these
/// dialogs are custom Rust commands the plugin cannot see. Without this the
/// static `$TEMP/spectrapdf/**` scope refuses renderer-side fs IO on any
/// picked path (found live by guided-actions export/import — the first
/// renderer feature to write a picked path with plugin-fs).
fn allow_picked_path(app: &AppHandle, path: &str) {
    use tauri_plugin_fs::FsExt;
    if let Err(e) = app.fs_scope().allow_file(path) {
        eprintln!("fs scope: could not allow picked path {path}: {e}");
    }
}

/// Pick a user's own Hunspell dictionary — the `.aff` and the `.dic`.
#[tauri::command]
pub async fn pick_dictionary_files(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<Vec<String>>, String> {
    // BOTH halves in one dialog: a Hunspell dictionary is an .aff and a .dic
    // that belong together, and picking them in two dialogs invites a pair
    // from two different languages. The engine still refuses a mismatch.
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Hunspell dictionary", &["aff", "dic"])
        .blocking_pick_files();
    match result {
        Some(paths) => {
            let mut out = Vec::new();
            for p in paths {
                match p.into_path() {
                    Ok(pb) => out.push(canonical_path(&pb.to_string_lossy())),
                    Err(e) => return Err(format!("Path error: {}", e)),
                }
            }
            Ok(Some(out))
        }
        None => Ok(None),
    }
}

/// Pick ONE picture to stamp as a watermark. The filter is the Create PDF
/// image set — the engine accepts exactly that set, so a narrower picker
/// would hide files the operation would have taken.
#[tauri::command]
pub async fn pick_watermark_image(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Images", crate::create_pdf_sources::IMAGES)
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(canonical_path(&pb.to_string_lossy()))),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick ONE PDF whose page is stamped as a watermark. Separate from the
/// document picker: this file is never opened as a document, and separate from
/// the image picker because the engine lifts a page as vector artwork rather
/// than embedding a picture.
#[tauri::command]
pub async fn pick_watermark_pdf(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("PDF Files", &["pdf", "pdfx"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(canonical_path(&pb.to_string_lossy()))),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick one or more Create PDF sources. Separate from the PDF picker
/// (much wider filter, and MULTI-select); window-parented for modality.
#[tauri::command]
pub async fn pick_create_pdf_sources(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, String> {
    // The filter covers every kind converted by the engine, and multi-select
    // builds an ordered source list.
    // The set itself lives in `create_pdf_sources` so this picker and the
    // CLI's `batch --operation create-pdf` walk share ONE Rust copy.
    use crate::create_pdf_sources::{IMAGES, OFFICE, POSTSCRIPT};
    let all = crate::create_pdf_sources::all();

    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        // The combined filter is FIRST so the default view shows everything
        // Create PDF takes; the per-kind filters below are for narrowing.
        .add_filter("All Supported Files", &all)
        .add_filter("PDF Files", &["pdf"])
        .add_filter("Images", IMAGES)
        .add_filter("Documents", OFFICE)
        .add_filter("PostScript Files", POSTSCRIPT)
        .blocking_pick_files();
    match result {
        Some(paths) => {
            let mut out = Vec::with_capacity(paths.len());
            for path in paths {
                match path.into_path() {
                    Ok(pb) => out.push(canonical_path(&pb.to_string_lossy())),
                    Err(e) => return Err(format!("Path error: {}", e)),
                }
            }
            Ok(out)
        }
        None => Ok(Vec::new()),
    }
}

/// Pick a PKCS#12 signer file (.pfx/.p12) for signing. Separate from the PDF
/// picker (different filter); window-parented for the same modality reason.
#[tauri::command]
pub async fn pick_certificate_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("PKCS#12 signer", &["pfx", "p12"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick MULTIPLE files of any type — the portfolio-create member picker.
#[tauri::command]
pub async fn pick_any_files(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("All files", &["*"])
        .blocking_pick_files();
    match result {
        Some(paths) => {
            let mut out = Vec::with_capacity(paths.len());
            for p in paths {
                match p.into_path() {
                    Ok(pb) => out.push(canonical_path(&pb.to_string_lossy())),
                    Err(e) => return Err(format!("Path error: {}", e)),
                }
            }
            Ok(out)
        }
        None => Ok(Vec::new()),
    }
}

/// Pick ANY file to embed as a PDF attachment — no extension filter (a
/// document can carry a file of any type beside it).
#[tauri::command]
pub async fn pick_any_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("All files", &["*"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => {
                let picked = pb.to_string_lossy().to_string();
                allow_picked_path(&app, &picked);
                Ok(Some(picked))
            }
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick a PEM/DER signer component (private key or certificate) — the PEM
/// signer source's two file inputs. Loose filter: key/cert files wear many
/// extensions in the wild, so "all files" stays one click away.
#[tauri::command]
pub async fn pick_pem_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("PEM/DER key or certificate", &["pem", "key", "crt", "cer", "der"])
        .add_filter("All files", &["*"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick a PKCS#11 provider module — the token-signing source. The
/// vendor's cryptoki library (a DLL, or a shared object on Linux) is the one
/// artifact every token ships.
#[tauri::command]
pub async fn pick_pkcs11_module(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("PKCS#11 module", &[PKCS11_MODULE_EXTENSION])
        .add_filter("All files", &["*"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

#[cfg(windows)]
const PKCS11_MODULE_EXTENSION: &str = "dll";
#[cfg(not(windows))]
const PKCS11_MODULE_EXTENSION: &str = "so";

/// The PKCS#11 modules the system registered for every application, for the
/// token source's module list. Windows has no such registry; the module file
/// is picked there.
#[tauri::command]
pub async fn list_pkcs11_modules() -> Result<Vec<Pkcs11ModuleRow>, String> {
    #[cfg(target_os = "linux")]
    return Ok(crate::pkcs11_modules::registered()
        .into_iter()
        .map(|m| Pkcs11ModuleRow { name: m.name, path: m.path })
        .collect());
    #[cfg(not(target_os = "linux"))]
    Ok(Vec::new())
}

#[derive(serde::Serialize)]
pub struct Pkcs11ModuleRow {
    pub name: String,
    pub path: String,
}

/// Pick an ICC colour profile — the prepress destination-profile picker
/// (tail). .icm is the same format under Windows' preferred extension.
#[tauri::command]
pub async fn pick_icc_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("ICC color profile", &["icc", "icm"])
        .add_filter("All files", &["*"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Pick a folder — Batch OCR's source/destination pickers.
/// Canonicalized like every other Rust path producer (the path rule).
#[tauri::command]
pub async fn pick_folder_dialog(
    app: AppHandle,
    window: tauri::WebviewWindow,
    title: Option<String>,
) -> Result<Option<String>, String> {
    let mut builder = app.dialog().file().set_parent(&window);
    if let Some(ref t) = title {
        builder = builder.set_title(t);
    }
    match builder.blocking_pick_folder() {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(canonical_path(&pb.to_string_lossy()))),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

#[derive(serde::Serialize)]
pub struct PdfEntry {
    /// Canonical absolute path (engine/copy input).
    pub abs: String,
    /// Path relative to the picked root (the mirror key) — NOT canonicalized,
    /// it's a tree position, not a file identity.
    pub rel: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfListing {
    pub files: Vec<PdfEntry>,
    /// Directories the walk could not read (permissions). Surfaced so the
    /// batch report never has silent holes.
    pub skipped_dirs: Vec<String>,
}

/// Recursively list every `*.pdf` under `root` (Batch OCR enumeration).
/// Junction/symlink cycles are broken with a canonical-path visited set; a
/// defensive depth cap bounds pathological trees. Unreadable SUBdirectories
/// are reported, not fatal; an unreadable root is an error.
#[tauri::command]
pub async fn list_pdfs_recursive(root: String) -> Result<PdfListing, String> {
    let root_c = canonical_path(&root);
    let root_path = Path::new(&root_c).to_path_buf();
    if !root_path.is_dir() {
        return Err(format!("Not a folder: {}", root_c));
    }
    // The walk is sync fs work — keep it off the async runtime's main thread.
    tauri::async_runtime::spawn_blocking(move || {
        // An unreadable ROOT is an error (the user picked it); unreadable
        // subdirectories are reported in skipped_dirs instead.
        fs::read_dir(&root_path).map_err(|e| format!("Cannot read folder {}: {}", root_path.display(), e))?;
        let mut listing = PdfListing { files: Vec::new(), skipped_dirs: Vec::new() };
        let mut visited = std::collections::HashSet::new();
        walk_pdfs(&root_path, &root_path, &mut listing, &mut visited, 0);
        // Deterministic order for progress display and tests.
        listing.files.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
        Ok(listing)
    })
    .await
    .map_err(|e| format!("Folder walk failed: {}", e))?
}

/// Whether a file name is an engine temp (`engine/inplace.py`
/// `is_spectra_temp_name`), never a user document. A stage a killed engine
/// left behind ends in `.pdf`; listed as a source it is processed, copied or
/// moved like one.
pub fn is_spectra_temp_name(name: &str) -> bool {
    if name.starts_with(".spectra-stage-") {
        return true;
    }
    let Some(stem) = name.strip_prefix('.').and_then(|n| n.strip_suffix(".tmp")) else {
        return false;
    };
    [".inplace", ".enhanced", ".repaired", ".image"]
        .iter()
        .any(|kind| stem.len() > kind.len() && stem.ends_with(kind))
}

fn walk_pdfs(
    root: &Path,
    dir: &Path,
    listing: &mut PdfListing,
    visited: &mut std::collections::HashSet<String>,
    depth: u32,
) {
    const MAX_DEPTH: u32 = 64;
    if depth > MAX_DEPTH {
        listing.skipped_dirs.push(dir.to_string_lossy().to_string());
        return;
    }
    // Revisit guard: canonical identity of the DIRECTORY (case-folded —
    // Windows). A hit is either a junction/symlink CYCLE or an ALIAS of a
    // subtree already walked (two junctions to one physical folder) — in
    // both cases this occurrence goes unmirrored, so it is REPORTED, not
    // silently dropped ("never has silent holes" is the contract).
    let canon = dunce::canonicalize(dir)
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_else(|_| dir.to_string_lossy().to_lowercase());
    if !visited.insert(canon) {
        if depth > 0 {
            listing
                .skipped_dirs
                .push(format!("{} (already visited via another path)", dir.to_string_lossy()));
        }
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => {
            listing.skipped_dirs.push(dir.to_string_lossy().to_string());
            return;
        }
    };
    for entry in entries {
        // A per-entry error (permission-denied item, delete race) names no
        // file; report it against the parent so the hole is visible.
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                listing
                    .skipped_dirs
                    .push(format!("{} (an entry was unreadable: {})", dir.to_string_lossy(), err));
                continue;
            }
        };
        let path = entry.path();
        if path.is_dir() {
            walk_pdfs(root, &path, listing, visited, depth + 1);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            && !is_spectra_temp_name(&entry.file_name().to_string_lossy())
        {
            let rel = path
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().to_string())
                .unwrap_or_else(|_| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            listing.files.push(PdfEntry {
                abs: canonical_path(&path.to_string_lossy()),
                rel,
            });
        }
    }
}

/// Pick an image (Edit ▸ Replace Image / Add Image). Not canonicalized into
/// an identity — it's a media source, read once. `include_svg` widens
/// the filter for ADD (SVG places as real vector content); Replace stays
/// raster-only (a vector placement refuses replace by design).
#[tauri::command]
pub async fn pick_image_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
    include_svg: Option<bool>,
) -> Result<Option<String>, String> {
    let mut dialog = app.dialog().file().set_parent(&window);
    dialog = if include_svg.unwrap_or(false) {
        dialog.add_filter(
            "Images and vector graphics",
            &["png", "jpg", "jpeg", "bmp", "gif", "webp", "svg"],
        )
    } else {
        dialog.add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"])
    };
    let result = dialog.blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Save-location picker for an EXTRACTED image. The engine appends the
/// format's real extension to the prefix, so the dialog collects a base
/// name; an extension the user typed is stripped renderer-side.
#[tauri::command]
pub async fn save_image_file_dialog(
    app: AppHandle,
    window: tauri::WebviewWindow,
    default_name: Option<String>,
) -> Result<Option<String>, String> {
    let mut builder = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Images", &["png", "jpg", "jpeg", "tif", "tiff", "bmp"]);
    if let Some(ref name) = default_name {
        builder = builder.set_file_name(name);
    }
    match builder.blocking_save_file() {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Where a saved accessibility report goes. Two formats, one picker: the
/// extension the user lands on is what the renderer emits, so the filter names
/// both rather than the dialog being opened twice.
#[tauri::command]
pub async fn save_report_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
    default_name: Option<String>,
) -> Result<Option<String>, String> {
    let mut builder = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Web page", &["html"])
        .add_filter("Text file", &["txt"]);
    if let Some(ref name) = default_name {
        builder = builder.set_file_name(name);
    }
    match builder.blocking_save_file() {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Write a report to a path the save dialog returned. The capability-scoped
/// filesystem plugin reaches only the app's own temp tree, so a user-chosen
/// destination goes through a command instead — the `save_snapshot_png` shape.
///
/// The extension is checked here rather than trusted from the caller: this
/// write reaches any path, and it stays a REPORT write.
#[tauri::command]
pub async fn write_report_file(path: String, contents: String) -> Result<String, String> {
    let ext_ok = std::path::Path::new(&path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("txt") || e.eq_ignore_ascii_case("html"));
    if !ext_ok {
        return Err(format!("not a report file name: {path}"));
    }
    crate::file_publication::export_bytes(contents.as_bytes(), Path::new(&path))
        .map_err(|e| format!("Failed to write the report: {}", e))?;
    Ok(path)
}

/// Write a preflight profile to a path the save dialog returned. Same reason
/// `write_report_file` exists — the capability-scoped filesystem plugin
/// reaches only the app's own temp tree, and a profile is meant to be handed
/// to someone, so its destination is wherever the user says.
///
/// Kept separate from the report write rather than widening that one's
/// extension list: each arbitrary-path write states the one kind of file it
/// may create, so neither can be steered into writing the other's.
#[tauri::command]
pub async fn write_profile_file(path: String, contents: String) -> Result<String, String> {
    let ext_ok = std::path::Path::new(&path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !ext_ok {
        return Err(format!("not a profile file name: {path}"));
    }
    crate::file_publication::export_bytes(contents.as_bytes(), Path::new(&path))
        .map_err(|e| format!("Failed to write the profile: {}", e))?;
    Ok(path)
}

/// Write a guided action to a path the save dialog returned. Same reason
/// `write_profile_file` exists — the capability-scoped filesystem plugin
/// reaches only the app's own temp tree, and an action is exported precisely
/// so it can be handed to someone or fed to the command line.
///
/// Its own command rather than the profile one widened: each arbitrary-path
/// write names the single artifact it may create, so a caller holding one
/// cannot be steered into writing the other's.
#[tauri::command]
pub async fn write_action_file(path: String, contents: String) -> Result<String, String> {
    let ext_ok = std::path::Path::new(&path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !ext_ok {
        return Err(format!("not an action file name: {path}"));
    }
    crate::file_publication::export_bytes(contents.as_bytes(), Path::new(&path))
        .map_err(|e| format!("Failed to write the action: {}", e))?;
    Ok(path)
}

/// Pick a form-DATA file to import (`/ImportData`). FDF and XFDF carry field
/// values; the reader chooses by what the file contains, so the filter is a
/// convenience rather than the decision.
#[tauri::command]
pub async fn pick_form_data_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let result = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Form data", &["fdf", "xfdf"])
        .add_filter("All files", &["*"])
        .blocking_pick_file();
    match result {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// Where a form submission — or a submission's RESPONSE — is written to disk
/// at a place the user chose. The transmit itself lives in `net.rs`; this is
/// the door for the copy that stays behind, and for a response body the app
/// hands to the system browser rather than rendering.
#[tauri::command]
pub async fn save_form_data_file(
    app: AppHandle,
    window: tauri::WebviewWindow,
    default_name: Option<String>,
) -> Result<Option<String>, String> {
    let mut builder = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Form data", &["fdf", "xfdf", "txt", "pdf", "html", "xml", "json"])
        .add_filter("All files", &["*"]);
    if let Some(ref name) = default_name {
        builder = builder.set_file_name(name);
    }
    match builder.blocking_save_file() {
        Some(p) => match p.into_path() {
            Ok(pb) => Ok(Some(pb.to_string_lossy().to_string())),
            Err(e) => Err(format!("Path error: {}", e)),
        },
        None => Ok(None),
    }
}

/// True when both paths exist and are the SAME physical file/directory
/// (volume serial + file index — not string comparison). Canonical strings
/// can disagree about one physical file (UNC vs mapped letter, hardlinks);
/// this is the identity truth the batch same-file refusals rest on.
#[tauri::command]
pub async fn paths_same_file(a: String, b: String) -> Result<bool, String> {
    Ok(same_file::is_same_file(&a, &b).unwrap_or(false))
}

/// Copy `src` to `dest`, creating `dest`'s parent directories — the batch
/// mirror's pass-through for already-searchable PDFs. A staged `fs::copy`
/// renamed over `dest`, so a run killed mid-copy leaves the previous mirror
/// file or none, never a truncated PDF under the final name. No PDF logic in
/// Rust. Two guards:
/// - REFUSES when dest already exists and IS src (true file identity — a
///   string-alias geometry the dialog's root check couldn't see points the
///   mirror at the user's original, which the landing rename would replace).
/// - Clears a read-only attribute on an existing dest before overwriting
///   (fs::copy propagates attributes, so a read-only SOURCE makes a
///   read-only mirror file on run 1, and a rename cannot replace a read-only
///   file, which would fail run 2's promised overwrite with a bare
///   access-denied).
#[tauri::command]
pub async fn copy_file_creating_dirs(app: AppHandle, window: tauri::WebviewWindow, src: String, dest: String) -> Result<(), String> {
    let leases = app.state::<crate::app_windows::ClaimState>().folder_leases(window.label());
    tauri::async_runtime::spawn_blocking(move || {
        let _leases = leases;
        copy_file_creating_dirs_at(src, dest)
    }).await.map_err(|e| e.to_string())?
}

fn copy_file_creating_dirs_at(src: String, dest: String) -> Result<(), String> {
    let dest_path = Path::new(&dest);
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {}", parent.display(), e))?;
    }
    if dest_path.exists() {
        if same_file::is_same_file(&src, &dest).unwrap_or(false) {
            return Err("source and destination are the same file".to_string());
        }
        let meta = fs::metadata(dest_path)
            .map_err(|e| format!("Cannot inspect {}: {}", dest, e))?;
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            fs::set_permissions(dest_path, perms)
                .map_err(|e| format!("Destination is read-only and could not be made writable: {}", e))?;
        }
    }
    crate::staging::copy_record(Path::new(&src), dest_path)
        .map_err(|e| format!("Copy failed {} -> {}: {}", src, dest, e))?;
    Ok(())
}

/// Move `src` to `dest`, creating `dest`'s parents. Returns the path actually
/// written, which may differ from `dest` (see the collision rule below).
///
/// This is the ONLY batch operation that mutates the user's SOURCE tree
/// (the "moved" and "error" folders), so it carries the
/// paranoia the mirror's copy does not need:
///
/// - **Same-file refusal, by identity.** A rename onto itself is a harmless
///   no-op, but the cross-volume fallback below is copy-then-delete, and
///   copy-then-delete onto itself DELETES THE FILE. String comparison cannot
///   see a UNC-vs-mapped-letter alias; `same_file` can.
/// - **Rename first.** Within a volume a rename is atomic, so an interrupted
///   move leaves the file at one end or the other — never neither.
/// - **Copy-then-delete only across volumes**, where rename cannot work
///   (Windows: ERROR_NOT_SAME_DEVICE). That is the shape files get lost in, so
///   the copy is staged beside the target and its length is verified BEFORE it
///   takes the target's name and BEFORE the original is removed. A run killed
///   mid-copy leaves a stage the next move to that name reclaims, never a
///   truncated file under the name of a moved original. A failed delete is
///   reported rather than swallowed: a file present in both places is a mess
///   the user can fix, a file present in neither is not.
/// - **Never overwrites.** A colliding destination takes a ` (2)` suffix and
///   the chosen name comes back to the caller, and both the rename and the
///   staged copy land only where no file has that name. The mirror may
///   legitimately contain a same-named file from an earlier run, and silently
///   replacing a previously-moved ORIGINAL would be unreported data loss.
#[tauri::command]
pub async fn move_file_creating_dirs(app: AppHandle, window: tauri::WebviewWindow, src: String, dest: String) -> Result<String, String> {
    let leases = app.state::<crate::app_windows::ClaimState>().folder_leases(window.label());
    tauri::async_runtime::spawn_blocking(move || {
        let _leases = leases;
        move_file_creating_dirs_at(src, dest)
    }).await.map_err(|e| e.to_string())?
}

fn move_file_creating_dirs_at(src: String, dest: String) -> Result<String, String> {
    let src_path = Path::new(&src);
    if !src_path.is_file() {
        return Err(format!("not a file: {src}"));
    }
    let dest_path = Path::new(&dest);
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {}", parent.display(), e))?;
    }
    if same_file::is_same_file(&src, &dest).unwrap_or(false) {
        return Err("source and destination are the same file".to_string());
    }
    let target = unique_destination(dest_path);
    // Same volume: atomic.
    if crate::staging::rename_no_clobber(src_path, &target).is_ok() {
        return Ok(target.to_string_lossy().to_string());
    }
    // Different volume: copy, VERIFY, then delete.
    let short = std::cell::Cell::new(None);
    let landed = crate::staging::create_record(&target, |staged| {
        let (copied, held) = crate::staging::copy_to_stage(src_path, staged)?;
        let original = fs::metadata(src_path)?.len();
        if copied != original {
            short.set(Some((copied, original)));
            return Err(std::io::Error::other("short copy"));
        }
        Ok(held)
    });
    match (landed, short.get()) {
        (Ok(()), _) => {}
        (Err(_), Some((copied, original))) => {
            return Err(format!(
                "Move aborted: copied {} of {} bytes to {} — the original was left in place",
                copied,
                original,
                target.display()
            ))
        }
        (Err(e), None) => {
            return Err(format!("Move failed {} -> {}: {}", src, target.display(), e))
        }
    }
    fs::remove_file(src_path).map_err(|e| {
        format!(
            "Copied to {} but could not remove the original {}: {} — the file now exists in BOTH places",
            target.display(),
            src,
            e
        )
    })?;
    Ok(target.to_string_lossy().to_string())
}

/// First free name at or beside `dest`: `x.pdf`, then `x (2).pdf`, `x (3).pdf`…
/// Bounded — after 999 tries it gives the caller the original path back and lets
/// the move fail loudly rather than spinning in an unattended run.
fn unique_destination(dest: &Path) -> std::path::PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new(""));
    let stem = dest.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = dest.extension().map(|s| s.to_string_lossy().to_string());
    for n in 2..1000 {
        let name = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dest.to_path_buf()
}

/// A unique scratch path for the batch auto-repair step, under the app's own
/// temp folder. The repaired bytes need to exist SEPARATELY from both the
/// source and the mirror output: the mirror copy may then receive an OCR layer,
/// and "put the repaired file back" must return the repaired original, not a
/// searchable derivative of it.
#[tauri::command]
pub async fn create_batch_scratch(app: AppHandle, tag: String) -> Result<String, String> {
    let dir = std::env::temp_dir().join("spectrapdf").join("batch-scratch");
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create scratch folder: {}", e))?;
    let _ = &app; // handle kept for symmetry with the other app-scoped commands
    let safe: String = tag
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    for n in 0..10_000u32 {
        let candidate = dir.join(format!("{safe}-{n}.pdf"));
        if !candidate.exists() {
            return Ok(candidate.to_string_lossy().to_string());
        }
    }
    Err("could not allocate a scratch file".to_string())
}

/// Delete a scratch file — and ONLY one inside the scratch folder. Same
/// discipline as the log sweep: an unattended delete names exactly what it may
/// take, so a caller cannot turn this into a general remove by passing a
/// source path.
#[tauri::command]
pub async fn delete_batch_scratch(path: String) -> Result<(), String> {
    let dir = std::env::temp_dir().join("spectrapdf").join("batch-scratch");
    let target = Path::new(&path);
    let inside = target
        .canonicalize()
        .ok()
        .zip(dir.canonicalize().ok())
        .map(|(t, d)| t.starts_with(d))
        .unwrap_or(false);
    if !inside {
        return Err(format!("not a batch scratch file: {path}"));
    }
    fs::remove_file(target).map_err(|e| format!("Failed to remove scratch file: {}", e))?;
    Ok(())
}

/// Arbitrary-path binary read for the batch driver. A serde `Vec<u8>` return
/// JSON-encodes every byte as a number — hostile to a long unattended run
/// over large scanned PDFs. A raw `Response` body crosses the IPC as binary.
///
/// Only a regular file is read, never a device or a folder, and never more
/// than [`READ_FILE_BINARY_MAX`]: the whole file crosses into the window as
/// one buffer, so a device such as `/dev/zero` or a larger file could only
/// exhaust memory.
#[tauri::command]
pub async fn read_file_binary(file_path: String) -> Result<tauri::ipc::Response, String> {
    if is_device_path(&file_path) {
        return Err(format!("Failed to read {}: not a file", file_path));
    }
    let meta =
        fs::metadata(&file_path).map_err(|e| format!("Failed to read {}: {}", file_path, e))?;
    if !meta.is_file() {
        return Err(format!("Failed to read {}: not a file", file_path));
    }
    if meta.len() > READ_FILE_BINARY_MAX {
        return Err(format!("Failed to read {}: the file is too large", file_path));
    }
    use std::io::Read;
    let file =
        fs::File::open(&file_path).map_err(|e| format!("Failed to read {}: {}", file_path, e))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    // The file can grow between the size check and the read.
    file.take(READ_FILE_BINARY_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read {}: {}", file_path, e))?;
    if bytes.len() as u64 > READ_FILE_BINARY_MAX {
        return Err(format!("Failed to read {}: the file is too large", file_path));
    }
    Ok(tauri::ipc::Response::new(bytes))
}

/// The largest file `read_file_binary` returns.
pub(crate) const READ_FILE_BINARY_MAX: u64 = 2 * 1024 * 1024 * 1024;

/// Whether `path` names a device or a kernel interface rather than a file:
/// the Windows device namespace (`\\.\`, and `\\?\` other than a drive or
/// a share), and `/dev`, `/proc` and `/sys`. A long `\\?\C:\` path and a
/// network share stay readable, because batch sources live on both.
pub(crate) fn is_device_path(path: &str) -> bool {
    let p = path.trim().replace('/', "\\");
    if p.starts_with("\\\\.\\") || p.starts_with("\\??\\") {
        return true;
    }
    if let Some(rest) = p.strip_prefix("\\\\?\\") {
        let bytes = rest.as_bytes();
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        let share = rest.get(..4).is_some_and(|head| head.eq_ignore_ascii_case("UNC\\"));
        return !(drive || share);
    }
    let unix = path.trim();
    ["/dev", "/proc", "/sys"]
        .iter()
        .any(|root| unix == *root || unix.starts_with(&format!("{root}/")))
}

/// Bytes of a file no larger than `max_bytes`, or an empty body without
/// reading when it is larger. The size comes from metadata, so an oversized
/// file costs no read at all.
#[tauri::command]
pub async fn read_file_binary_capped(
    file_path: String,
    max_bytes: u64,
) -> Result<tauri::ipc::Response, String> {
    let meta =
        fs::metadata(&file_path).map_err(|e| format!("Failed to read {}: {}", file_path, e))?;
    if !meta.is_file() || meta.len() > max_bytes {
        return Ok(tauri::ipc::Response::new(Vec::new()));
    }
    let bytes =
        fs::read(&file_path).map_err(|e| format!("Failed to read {}: {}", file_path, e))?;
    if bytes.len() as u64 > max_bytes {
        return Ok(tauri::ipc::Response::new(Vec::new()));
    }
    Ok(tauri::ipc::Response::new(bytes))
}

/// Create the parent directories of `path` — run before the engine writes a
/// mirror output (`apply_ocr_layer` saves to the exact path it's given and
/// does not create directories; the contract stays engine-unchanged).
#[tauri::command]
pub async fn ensure_parent_dirs(path: String) -> Result<(), String> {
    if let Some(parent) = Path::new(&path).parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {}", parent.display(), e))?;
    }
    Ok(())
}

// ── File operations ───────────────────────────────────────────────────────

#[tauri::command]
pub async fn create_working_copy(file_path: String) -> Result<String, String> {
    // Off the async runtime, like `snapshot`: the copy is file I/O that a
    // slow volume or a scan of the new file can hold for a while, and every
    // other command of the window would otherwise wait behind it.
    tauri::async_runtime::spawn_blocking(move || working_copy_in(&crate::scratch::root(), &file_path))
        .await
        .map_err(|e| e.to_string())?
}

/// Copy `file_path` into a new working folder under `root`. The folder's name
/// carries this process's id, which is what lets a later launch remove it
/// once this process has stopped (see `scratch`).
fn working_copy_in(root: &Path, file_path: &str) -> Result<String, String> {
    let filename = Path::new(file_path)
        .file_name()
        .ok_or("Invalid filename")?;
    fs::create_dir_all(root).map_err(|e| format!("Failed to create temp dir: {}", e))?;
    let work_dir = root.join(crate::scratch::working_folder_name(std::process::id()));
    fs::create_dir(&work_dir)
        .map_err(|e| format!("Failed to create temp dir: {}", e))?;

    let dest = work_dir.join(filename);
    if let Err(error) = fs::copy(file_path, &dest) {
        let mut message = format!("Failed to copy: {}", error);
        if let Err(cleanup) = fs::remove_file(&dest) {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                message.push_str(&format!("; failed to remove partial copy: {}", cleanup));
            }
        }
        if let Err(cleanup) = fs::remove_dir(&work_dir) {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                message.push_str(&format!("; failed to remove private folder: {}", cleanup));
            }
        }
        return Err(message);
    }

    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn snapshot(working_path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_publication::snapshot(Path::new(&working_path))
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|e| format!("Failed to snapshot: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn restore_snapshot(
    working_path: String,
    snapshot_path: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::file_publication::replace_copy(Path::new(&snapshot_path), Path::new(&working_path))
            .map_err(|e| format!("Failed to restore: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The engine's record beside a certificate-opened working copy
/// (`engine/credentials.py` `RECIPIENT_MARKER`).
const RECIPIENT_MARKER: &str = "spectra-recipient.json";

/// A certificate-opened working folder holds plaintext; only a resealed
/// stage (`*.sealed`) from it may be published over a user's file.
fn refuse_recipient_plaintext(source: &Path) -> Result<(), String> {
    let marked = source
        .parent()
        .map(|folder| folder.join(RECIPIENT_MARKER).exists())
        .unwrap_or(false);
    let sealed = source.extension().is_some_and(|ext| ext == "sealed");
    if marked && !sealed {
        return Err("Failed to save: the document is encrypted to certificate recipients and was not resealed".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn save_as(working_path: String, dest_path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        refuse_recipient_plaintext(Path::new(&working_path))?;
        crate::file_publication::replace_copy(Path::new(&working_path), Path::new(&dest_path))
            .map_err(|e| format!("Failed to save: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── App info ──────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn get_tesseract_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_tesseract_path(&app))
}

/// The path of a Ghostscript that PROBED usable, or "" when there is none.
///
/// It used to return the bundled path unconditionally, whether or not
/// anything was there — which is how an absent prerequisite reached the user
/// as a spawn failure. Callers that need the reason ask `gs_capability`.
#[tauri::command]
pub async fn get_gs_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_gs_path(&app))
}

/// The full capability answer for an explicit path, or for discovery.
///
/// The one shape the settings surface reads: available, path, version, the
/// candidate kind that answered (`source`), and a NAMED reason when it is not
/// usable.
#[tauri::command]
pub async fn gs_capability(app: AppHandle, path: Option<String>) -> Result<crate::gs::GsAnswer, String> {
    let bundled = engine::bundled_gs_candidate(&app);
    Ok(crate::gs::resolve(path.as_deref(), bundled.as_deref()))
}

/// Re-probe after the user changes the setting or installs Ghostscript.
#[tauri::command]
pub async fn refresh_gs_capability(app: AppHandle, path: Option<String>) -> Result<crate::gs::GsAnswer, String> {
    crate::gs::clear_cache();
    let bundled = engine::bundled_gs_candidate(&app);
    Ok(crate::gs::resolve(path.as_deref(), bundled.as_deref()))
}

#[tauri::command]
pub async fn get_soffice_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_soffice_path(&app))
}

#[tauri::command]
pub async fn get_edit_font_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_edit_font_path(&app))
}

#[tauri::command]
pub async fn get_dictionary_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_dictionary_path(&app))
}

/// The bundled colour-profile directory (resources/icc).
///
/// Same door as `get_dictionary_path`: the renderer asks Rust where the
/// resource tree is rather than guessing, and passes the answer through as
/// `icc_dir` on every call that resolves a destination profile.
#[tauri::command]
pub async fn get_icc_path(app: AppHandle) -> Result<String, String> {
    Ok(engine::get_icc_path(&app))
}

/// The managed folder a user's own spelling dictionaries are copied into.
///
/// Rust owns the path so a dictionary added from the panel outlives whatever
/// folder the user picked it from — a dictionary read in place would stop
/// resolving the moment that folder moved, and the check would then report
/// every word of the language as wrong.
#[tauri::command]
pub async fn user_dictionary_dir(app: AppHandle) -> Result<String, String> {
    let dir = crate::portable::data_root(&app)?.join("dictionaries");
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create the dictionaries folder {}: {}", dir.display(), e))?;
    Ok(dunce::simplified(&dir).to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn get_app_version() -> Result<String, String> {
    Ok(env!("CARGO_PKG_VERSION").to_string())
}

/// Opens the project's releases page in the user's browser.
///
/// Takes no argument: the destination is compiled in rather than read from
/// the update manifest, so a forged `latest.json` cannot point a user
/// anywhere.
pub async fn open_releases_page(app: AppHandle) -> Result<(), String> {
    const RELEASES_URL: &str = "https://github.com/jasonulbright/Spectra-PDF/releases/latest";
    use tauri_plugin_shell::ShellExt;
    #[allow(deprecated)]
    app.shell()
        .open(RELEASES_URL, None)
        .map_err(|e| e.to_string())
}

/// Opens a web address a PDF link names, in the user's default browser.
///
/// Reached only from the reading view's link dialog, after the reader has seen
/// the full address and chosen "Open in browser". The webview's own check is
/// not relied on: `web_link::validate_web_link` re-checks the address here
/// (http/https/mailto only, no hidden characters, no user-info, bounded
/// length, already in the parsed URL's spelling) and refuses anything else with
/// a plain message. The address is handed on exactly as received, to the shell
/// plugin's Rust-side `open`, which starts the system handler directly
/// (`ShellExecuteExW` on Windows, `xdg-open` with one argument on Linux) — no
/// command line is built, so nothing is interpreted by a shell.
#[tauri::command]
pub async fn open_web_link(app: AppHandle, url: String) -> Result<(), String> {
    let checked = crate::web_link::validate_web_link(&url)?;
    use tauri_plugin_shell::ShellExt;
    #[allow(deprecated)]
    app.shell().open(checked, None).map_err(|e| e.to_string())
}

/// The `/select,"<path>"` argument the file manager's select switch requires:
/// one argument, with quotes around the PATH only and never around the flag.
///
/// The quotes are written here because the argument reaches the command line
/// through `raw_arg`, not `.arg()`. Automatic Windows argument quoting wraps
/// an ENTIRE argument containing a space in one outer pair of quotes, and the
/// `/select,` parser does not accept that form — it opens a default folder
/// instead of reporting an error, so a path with a space anywhere in it
/// reveals the wrong folder while a path without one works. Generated print
/// output always carries a space in its filename.
///
/// Windows filenames cannot contain `"`, so the path itself needs no escaping.
#[cfg_attr(not(windows), allow(dead_code))]
fn select_argument(canonical: &str) -> String {
    format!("/select,\"{canonical}\"")
}

/// Shows a file in the file manager with the file SELECTED.
///
/// Not a shell-open, which is the whole point: `shell().open` on a file RUNS
/// whatever the OS associates with it, so a path arriving from the webview
/// could execute. `explorer /select,<path>` browses to the file and
/// highlights it — the argument is a navigation target, never a program. The
/// path is canonicalized and required to be an existing FILE before it is
/// passed, so a directory, a missing entry, or a crafted argument string
/// cannot reach the command line.
///
/// `/select,<path>` is ONE argument, and it is handed over verbatim through
/// `raw_arg` — see `select_argument` for why the automatic quoting cannot be
/// used here.
#[tauri::command]
pub async fn reveal_in_file_manager(path: String) -> Result<(), String> {
    let canonical = canonical_path(&path);
    let p = std::path::Path::new(&canonical);
    if !p.is_file() {
        return Err(format!("not a file: {canonical}"));
    }
    reveal_command(p)?
        .spawn()
        // explorer.exe exits non-zero even when it succeeds, so the spawn is
        // the only thing worth checking; the process is not awaited.
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn reveal_command(path: &std::path::Path) -> Result<std::process::Command, String> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.raw_arg(select_argument(&path.to_string_lossy()));
    Ok(cmd)
}

/// The freedesktop file-manager interface's `ShowItems`, which opens the
/// containing folder with the item selected. The item travels as one `file:`
/// URI argument, never through a shell.
#[cfg(not(windows))]
fn reveal_command(path: &std::path::Path) -> Result<std::process::Command, String> {
    let uri = url::Url::from_file_path(path)
        .map_err(|()| format!("not an absolute path: {}", path.display()))?;
    let mut cmd = std::process::Command::new("dbus-send");
    cmd.args([
        "--session",
        "--dest=org.freedesktop.FileManager1",
        "--type=method_call",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
    ])
    .arg(format!("array:string:{uri}"))
    .arg("string:");
    Ok(cmd)
}

/// Opens one of the SHIPPED third-party license notice files with the OS
/// default handler. Allowlisted names only — this is a licenses opener, not
/// a general path opener, and the webview has no shell-open capability.
#[tauri::command]
pub async fn open_third_party_licenses(app: AppHandle, file: String) -> Result<(), String> {
    const ALLOWED: [&str; 2] = ["THIRD-PARTY-LICENSES.md", "THIRD-PARTY-LICENSES-RUST.html"];
    if !ALLOWED.contains(&file.as_str()) {
        return Err(format!("not a shipped licenses file: {file}"));
    }
    let path = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .join(&file);
    if !path.is_file() {
        return Err(format!("licenses file not found: {}", path.display()));
    }
    use tauri_plugin_shell::ShellExt;
    // shell::open is deprecated in favor of the opener plugin, but the shell
    // plugin is already shipped and adding a second plugin crate for this one
    // call widens the dependency graph for no capability gain.
    #[allow(deprecated)]
    app.shell()
        .open(path.to_string_lossy().to_string(), None)
        .map_err(|e| e.to_string())
}

// ── Printers ─────────────────────────────────────────────────────────────

/// Installed Windows printers + the default — the Print dialog's picker.
#[tauri::command]
pub async fn list_printers() -> Result<crate::printers::PrinterList, String> {
    crate::printers::enumerate()
}

/// One printer's paper list / duplex / color capabilities — what gates the
/// Print dialog's option surface and resolves sheet sizes for the layout
/// modes. Read-only DeviceCapabilities; never opens a job.
#[tauri::command]
pub async fn printer_capabilities(
    name: String,
) -> Result<crate::printers::PrinterCapabilities, String> {
    crate::printers::capabilities(&name)
}

// ── System accent color ──────────────────────────────────────────────────

/// Windows accent color as "#RRGGBB".
///
/// Primary source is WinRT `UISettings` — the documented accent API, which
/// works in unpackaged Win32 processes and needs no user customization to
/// exist. The DWM registry value is kept as fallback; it is only written
/// once a profile customizes its colors, so it can be absent on stock
/// machines.
#[tauri::command]
pub async fn get_system_accent_color() -> Result<Option<String>, String> {
    Ok(system_accent_color())
}

#[cfg(windows)]
fn system_accent_color() -> Option<String> {
    accent_from_uisettings().or_else(accent_from_registry)
}

/// No accent source is read here yet; the renderer keeps its designed default.
#[cfg(not(windows))]
fn system_accent_color() -> Option<String> {
    None
}

#[cfg(windows)]
fn accent_from_uisettings() -> Option<String> {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    let ui = UISettings::new().ok()?;
    let c = ui.GetColorValue(UIColorType::Accent).ok()?;
    Some(format!("#{:02X}{:02X}{:02X}", c.R, c.G, c.B))
}

#[cfg(windows)]
fn accent_from_registry() -> Option<String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows\\DWM", KEY_READ)
        .ok()?;
    let abgr: u32 = key.get_value("AccentColor").ok()?;
    // Registry stores ABGR, convert to RGB
    let r = abgr & 0xFF;
    let g = (abgr >> 8) & 0xFF;
    let b = (abgr >> 16) & 0xFF;
    Some(format!("#{:02X}{:02X}{:02X}", r, g, b))
}

// ── Window backdrop ──────────────────────────────────────────────────────

/// Which backdrop setup applied to the CALLING window ("mica" or "none").
/// The renderer stamps this on <html data-backdrop> before first paint and
/// keys translucent shell styling on it. Per window: an apply can succeed for
/// one window and fail for another, and the answer must be about the window
/// that is asking.
#[tauri::command]
pub async fn get_window_backdrop(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::app_windows::BackdropState>,
) -> Result<String, String> {
    Ok(state.get(window.label()).to_string())
}

// ── Platform capabilities ────────────────────────────────────────────────

#[cfg(not(feature = "update-test-source"))]
#[cfg_attr(not(windows), allow(dead_code))]
const MACHINE_POLICY_KEY: &str = "SOFTWARE\\Spectra PDF";
#[cfg(feature = "update-test-source")]
#[cfg_attr(not(windows), allow(dead_code))]
const MACHINE_POLICY_KEY: &str = "SOFTWARE\\Spectra PDF Update Trial";

/// One flag per platform-bound feature. The renderer reads this once at boot;
/// a feature whose flag is false has no UI entry at all.
#[derive(serde::Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilities {
    pub system_printing: bool,
    pub virtual_printer: bool,
    pub scanning: bool,
    pub scheduled_actions: bool,
    pub store_certificates: bool,
    pub send_by_email: bool,
    pub web_capture: bool,
    pub clipboard_read: bool,
    pub snapshot: bool,
    pub accent_color: bool,
    pub enterprise_policy: bool,
    pub tray_residency: bool,
    pub backdrop: bool,
    pub console_attach: bool,
    pub start_with_system: bool,
    pub hidden_animation_frames: bool,
    pub explorer_menu: bool,
    /// `windows`, `linux` or `other`: the platform's own name for wording that
    /// names an operating-system mechanism. Never a feature switch.
    pub os: &'static str,
}

impl PlatformCapabilities {
    #[cfg(windows)]
    pub const fn current() -> Self {
        Self {
            system_printing: true,
            virtual_printer: !cfg!(feature = "update-test-source"),
            scanning: true,
            scheduled_actions: !cfg!(feature = "update-test-source"),
            store_certificates: true,
            send_by_email: true,
            web_capture: true,
            clipboard_read: true,
            snapshot: true,
            accent_color: true,
            enterprise_policy: true,
            tray_residency: true,
            backdrop: true,
            console_attach: true,
            start_with_system: true,
            hidden_animation_frames: true,
            explorer_menu: !cfg!(feature = "update-test-source"),
            os: "windows",
        }
    }

    /// Scheduling and the tray depend on the session, not the build: a
    /// systemd user manager, and a desktop that shows a tray at all. Printing
    /// and scanning are offered on every Linux system: CUPS and SANE are the
    /// system's own libraries, opened at first use, and a missing one refuses
    /// by name at that use rather than leaving the feature without an entry.
    #[cfg(target_os = "linux")]
    pub fn current() -> Self {
        Self {
            system_printing: true,
            virtual_printer: true,
            scanning: true,
            scheduled_actions: crate::scheduler::user_manager_present(),
            store_certificates: false,
            send_by_email: true,
            web_capture: true,
            clipboard_read: true,
            snapshot: true,
            accent_color: false,
            enterprise_policy: true,
            tray_residency: crate::tray_linux::residency_at_launch(),
            backdrop: false,
            console_attach: false,
            start_with_system: true,
            hidden_animation_frames: false,
            explorer_menu: false,
            os: "linux",
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub const fn current() -> Self {
        Self {
            system_printing: false,
            virtual_printer: false,
            scanning: false,
            scheduled_actions: false,
            store_certificates: false,
            send_by_email: false,
            web_capture: false,
            clipboard_read: false,
            snapshot: false,
            accent_color: false,
            enterprise_policy: false,
            tray_residency: false,
            backdrop: false,
            console_attach: false,
            start_with_system: false,
            hidden_animation_frames: true,
            explorer_menu: false,
            os: "other",
        }
    }
}

#[tauri::command]
pub fn platform_capabilities() -> PlatformCapabilities {
    PlatformCapabilities::current()
}

// ── Operation log ────────────────────────────────────────────────────────

#[tauri::command]
pub async fn append_operation_log(app: AppHandle, line: String) -> Result<(), String> {
    let app_data = crate::portable::data_root(&app)?;
    fs::create_dir_all(&app_data).ok();
    append_line_at(&app_data.join("operations.log"), &line)
}

/// Append `line` and its newline in one write. Every window appends to the
/// same log, and an append is placed whole at the end of the file only when
/// it is a single write: a line written in two parts can have another
/// window's line land between them.
fn append_line_at(log_path: &Path, line: &str) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("Failed to open log: {}", e))?;
    f.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("Failed to write log: {}", e))
}

// ── Batch run logs ───────────────────────────────────────────────────────
//
// One log file per batch run, swept by age.
//
// The location is user-configurable and defaults to the app data folder. A
// scheduled run under an alternate account or an MSA
// resolves `app_data_dir()` inside THAT account's profile, so the audit trail
// for the runs nobody watched would land somewhere the person who set them up
// cannot see. A shared, explicitly chosen folder is the fix — and when a
// scheduled profile uses a non-interactive identity, setting one is REQUIRED,
// not optional (see 27-phase12 § Request 5).
//
// The FILE NAME is still never taken on trust: it is validated against the
// exact pattern this app writes (`batch-ocr-*.log`, no separators, no `..`)
// before being joined to anything. That is the guard that matters, because the
// directory is chosen by the user through a native folder picker — the same
// trust model as the batch destination folder — while a crafted *name* is how
// a write escapes the folder or lands on a settings file.

/// Resolve the batch-log directory: the caller's configured folder, or the
/// app-data default when unset. Created on demand.
fn batch_log_dir(app: &AppHandle, configured: Option<&str>) -> Result<std::path::PathBuf, String> {
    let dir = match configured.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => std::path::PathBuf::from(custom),
        None => crate::portable::data_root(app)?.join("batch-logs"),
    };
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create the log folder {}: {}", dir.display(), e))?;
    Ok(dir)
}

/// True only for names this app itself writes. Deliberately strict: the prune
/// below DELETES what this matches, and the standing rule after a session wiped
/// archived installers with a glob is that a delete names exactly what it takes.
/// Seven exact prefixes: batch-OCR runs, guided-action folder runs (the
/// engine writes `action-run-*.log` into the same folder), disk-scope
/// Search & Redact sweeps, folder form-preparation sweeps, folder-scope
/// export sweeps, one-PDF-per-folder builds and preflight sweeps. Retention
/// must sweep all of them or the logs it does not match accumulate forever.
fn is_batch_log_name(name: &str) -> bool {
    (name.starts_with("batch-ocr-")
        || name.starts_with("action-run-")
        || name.starts_with("search-redact-")
        || name.starts_with("form-prep-")
        || name.starts_with("folder-export-")
        || name.starts_with("create-pdf-folders-")
        || name.starts_with("preflight-run-"))
        && name.ends_with(".log")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name.len() <= 64
}

/// The resolved log directory (the caller's configured folder, or the
/// app-data default), created on demand — so a caller that hands the ENGINE
/// a log destination (guided-action folder runs) can pass a concrete path.
#[tauri::command]
pub async fn get_batch_log_dir(app: AppHandle, dir: Option<String>) -> Result<String, String> {
    Ok(batch_log_dir(&app, dir.as_deref())?.to_string_lossy().to_string())
}

/// Write one run's log. Returns the full path so the UI can show it.
#[tauri::command]
pub async fn write_batch_log(
    app: AppHandle,
    name: String,
    contents: String,
    dir: Option<String>,
) -> Result<String, String> {
    if !is_batch_log_name(&name) {
        return Err(format!("not a batch log name: {name}"));
    }
    write_batch_log_at(&batch_log_dir(&app, dir.as_deref())?, &name, &contents)
}

fn write_batch_log_at(dir: &Path, name: &str, contents: &str) -> Result<String, String> {
    reclaim_batch_log_stages(dir, std::process::id(), crate::staging::process_running);
    let path = dir.join(name);
    crate::staging::write_record(&path, contents.as_bytes())
        .map_err(|e| format!("Failed to write log: {}", e))?;
    Ok(path.to_string_lossy().to_string())
}

/// Remove the stages of batch logs that stopped writers left in `dir`. Every
/// run's log has a name of its own, so no later write of that name would ever
/// reclaim its stage.
fn reclaim_batch_log_stages(dir: &Path, own: u32, running: impl Fn(u32) -> bool) -> usize {
    crate::staging::reclaim(
        dir,
        own,
        |entry| {
            crate::staging::split_stage(entry)
                .and_then(|(log, pid)| is_batch_log_name(log).then_some(pid))
        },
        running,
    )
}

/// Delete batch logs older than `retention_days`. Returns how many went.
///
/// Scoped three ways on purpose — the log folder only, non-recursively, and
/// only regular files whose names match what we write. A retention sweep is a
/// delete loop running unattended; it gets the narrowest target that still does
/// the job. `retention_days == 0` means keep forever and is a no-op, not a
/// "delete everything" (the reading that would make a default value catastrophic).
#[tauri::command]
pub async fn prune_batch_logs(
    app: AppHandle,
    retention_days: u32,
    dir: Option<String>,
) -> Result<u32, String> {
    if retention_days == 0 {
        return Ok(0);
    }
    let dir = batch_log_dir(&app, dir.as_deref())?;
    let max_age = std::time::Duration::from_secs(u64::from(retention_days) * 24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let mut removed = 0u32;
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        // No folder yet is not an error — nothing has been logged.
        Err(_) => return Ok(0),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_batch_log_name(&name) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !meta.is_file() {
            continue;
        }
        let modified = match meta.modified() {
            Ok(t) => t,
            Err(_) => continue,
        };
        // A file dated in the FUTURE (clock skew, restored backup) is never
        // expired — elapsed() errors there, and skipping is the safe read.
        let age = match now.duration_since(modified) {
            Ok(a) => a,
            Err(_) => continue,
        };
        if age > max_age && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Open the batch log folder in the file manager.
///
/// Takes NO path argument, for the same reason `open_releases_page` takes no
/// URL: the destination is derived here, so the webview cannot turn a "show me
/// my logs" affordance into a general shell-open of an arbitrary path.
#[tauri::command]
pub async fn open_batch_log_folder(app: AppHandle, dir: Option<String>) -> Result<(), String> {
    let dir = batch_log_dir(&app, dir.as_deref())?;
    // A DIRECTORY, never a file. The path is user-configured rather than
    // compiled in now, so the remaining guard that earns its keep is this one:
    // shell-opening a directory browses it, shell-opening a file RUNS whatever
    // the OS associates with it.
    if !dir.is_dir() {
        return Err(format!("not a folder: {}", dir.display()));
    }
    use tauri_plugin_shell::ShellExt;
    #[allow(deprecated)]
    app.shell()
        .open(dir.to_string_lossy().to_string(), None)
        .map_err(|e| e.to_string())
}

// ── Engine (Python sidecar) ───────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum EngineOutputTarget {
    File(String),
    Folder(String),
    SplitFolder {
        folder: String,
        outputs: Vec<String>,
    },
    /// Exact files, and nothing around them.
    Files(Vec<String>),
}

fn engine_output_path(
    request: &serde_json::Value,
) -> Result<Option<EngineOutputTarget>, String> {
    let Some(params) = request.get("params") else {
        return Ok(None);
    };
    // A publication's files are known only from its run; `send_to_engine`
    // reserves them by name through `audiveris::publish_targets`.
    if request.get("method").and_then(serde_json::Value::as_str) == Some("recognize_music_publish") {
        return Ok(None);
    }

    let output_dir = params.get("output_dir");
    let folder_split =
        request.get("method").and_then(serde_json::Value::as_str) == Some("split")
        && params.get("mode").and_then(serde_json::Value::as_str)
            .is_some_and(|mode| mode != "ranges");
    if folder_split {
        let Some(folder) = output_dir.and_then(serde_json::Value::as_str) else {
            return Err("A folder split must provide an output folder.".to_string());
        };
        if folder.is_empty() {
            return Err("A folder split must provide an output folder.".to_string());
        }
        if !Path::new(folder).is_absolute() {
            return Err("An engine output path or folder must be absolute.".to_string());
        }
        if params.get("output").and_then(serde_json::Value::as_str)
            .is_some_and(|output| !output.is_empty())
        {
            return Err("Choose either an engine output path or folder.".to_string());
        }
        let outputs = params
            .get("output_paths")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "A folder split must provide its planned output paths.".to_string())?;
        if outputs.is_empty() {
            return Err("A folder split must reserve at least one output file.".to_string());
        }
        let outputs = outputs
            .iter()
            .map(|value| {
                let path = value
                    .as_str()
                    .ok_or_else(|| "Every planned split output path must be text.".to_string())?;
                if path.is_empty() || !Path::new(path).is_absolute() {
                    return Err("Every planned split output path must be absolute.".to_string());
                }
                Ok(path)
            })
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(Some(EngineOutputTarget::SplitFolder {
            folder: folder.to_string(),
            outputs: outputs.into_iter().map(str::to_string).collect(),
        }));
    }

    let output = params.get("output");
    let (path, target) = if let Some(output) = output {
        let Some(path) = output.as_str() else {
            return Err("An engine output path must be text.".to_string());
        };
        if !path.is_empty() {
            if let Some(output_dir) = output_dir {
                let Some(output_dir) = output_dir.as_str() else {
                    return Err("An engine output folder must be text.".to_string());
                };
                if !output_dir.is_empty() {
                    return Err("Choose either an engine output path or folder.".to_string());
                }
            }
            (path, EngineOutputTarget::File(path.to_string()))
        } else if let Some(output_dir) = output_dir {
            let Some(path) = output_dir.as_str() else {
                return Err("An engine output folder must be text.".to_string());
            };
            (path, EngineOutputTarget::Folder(path.to_string()))
        } else {
            return Ok(None);
        }
    } else if let Some(output_dir) = output_dir {
        let Some(path) = output_dir.as_str() else {
            return Err("An engine output folder must be text.".to_string());
        };
        (path, EngineOutputTarget::Folder(path.to_string()))
    } else {
        return Ok(None);
    };
    if path.is_empty() {
        return Ok(None);
    }
    if !Path::new(path).is_absolute() {
        return Err("An engine output path or folder must be absolute.".to_string());
    }
    Ok(Some(target))
}

/// `remove_empty_folders` deletes under a caller-named root, so it runs only
/// inside a folder run the calling window holds on that root. The approved
/// canonical path replaces `root`, so the engine acts on what was checked.
fn require_source_tree_authority(
    app: &AppHandle,
    label: &str,
    request: &mut serde_json::Value,
) -> Result<(), String> {
    if request.get("method").and_then(serde_json::Value::as_str) != Some("remove_empty_folders") {
        return Ok(());
    }
    let root = request
        .get("params")
        .and_then(|p| p.get("root"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if root.is_empty() || !Path::new(root).is_absolute() {
        return Err("emptyFolders.rootNotAbsolute".to_string());
    }
    let claims = app.state::<crate::app_windows::ClaimState>();
    let canonical = canonical_path(root);
    if !claims.holds_folder_run(label, &canonical) {
        return Err("emptyFolders.rootNotClaimed".to_string());
    }
    request["params"]["root"] = serde_json::Value::from(canonical);
    let protected: Vec<serde_json::Value> = request["params"]["protected"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|p| !p.is_empty())
                .map(|p| serde_json::Value::from(canonical_path_or_parent(p)))
                .collect()
        })
        .unwrap_or_default();
    request["params"]["protected"] = serde_json::Value::from(protected);
    Ok(())
}

/// `canonical_path`, or for a path that does not exist yet, its nearest
/// existing ancestor canonicalized with the remaining components appended.
pub(crate) fn canonical_path_or_parent(p: &str) -> String {
    let path = Path::new(p);
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(found) = dunce::canonicalize(current) {
            let mut out = found;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out.to_string_lossy().into_owned();
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                current = parent;
            }
            _ => return p.to_string(),
        }
    }
}

/// Hand a JSON-RPC request to the sidecar on behalf of the calling window.
///
/// The id is rewritten before the write so the response can be addressed back
/// to the window that asked; a write that never lands releases the routing so
/// the table cannot grow entries no response will ever retire.
#[tauri::command]
pub async fn send_to_engine(
    app: AppHandle,
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<(), String> {
    let mut request = request;
    let label = window.label().to_string();
    require_source_tree_authority(&app, &label, &mut request)?;
    let audiveris = if crate::audiveris::wants_answer(&request) {
        Some(
            tauri::async_runtime::spawn_blocking(crate::audiveris::status)
                .await
                .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    crate::audiveris::stamp_request(&label, &mut request, audiveris);
    let target = if request.get("method").and_then(serde_json::Value::as_str) == Some("recognize_music_publish") {
        let params = request.get("params").cloned().unwrap_or_default();
        Some(EngineOutputTarget::Files(crate::audiveris::publish_targets(&label, &params)?))
    } else {
        engine_output_path(&request)?
    };
    let output_reservation = if let Some(target) = target {
        let claim_app = app.clone();
        let claim_label = label.clone();
        Some(
            tauri::async_runtime::spawn_blocking(move || {
                let claims = claim_app.state::<crate::app_windows::ClaimState>();
                match target {
                    EngineOutputTarget::File(path) => claims.claim_engine_output(
                        &canonical_path(&path), &claim_label,
                    ),
                    EngineOutputTarget::Folder(path) => claims.claim_engine_output_folder(
                        &canonical_path(&path), &claim_label,
                    ),
                    EngineOutputTarget::SplitFolder { folder, outputs } => {
                        let folder = canonical_path(&folder);
                        let outputs = outputs.into_iter()
                            .map(|path| canonical_path(&path))
                            .collect::<Vec<_>>();
                        claims.claim_engine_output_split(&folder, &outputs, &claim_label)
                    }
                    EngineOutputTarget::Files(paths) => {
                        let paths = paths.iter()
                            .map(|path| canonical_path_or_parent(path))
                            .collect::<Vec<_>>();
                        claims.claim_engine_output_files(&paths, &claim_label)
                    }
                }
            })
            .await
            .map_err(|error| error.to_string())??,
        )
    } else {
        None
    };
    if output_reservation.is_some()
        && request
            .get("id")
            .is_none_or(serde_json::Value::is_null)
    {
        return Err("An output request must have a response id.".to_string());
    }
    engine::write_reserved_request(&app, &label, request, output_reservation).await
}

/// Hand a JSON-RPC request to the HEALTH worker on behalf of the calling
/// window.
///
/// A separate command, not a flag on `send_to_engine`, because the two name
/// different processes: health work must never be able to reach the
/// interactive sidecar's FIFO, and a boolean argument is something a caller
/// can get wrong. The worker is spawned on demand, so this is also the path a
/// killed worker comes back through.
#[tauri::command]
pub async fn send_to_health_engine(
    app: AppHandle,
    window: tauri::WebviewWindow,
    request: serde_json::Value,
) -> Result<(), String> {
    let label = window.label().to_string();
    crate::health_engine::send(&app, &label, request).await
}

// ── Window lifecycle ──────────────────────────────────────────────────────

/// Close the calling window, quitting only when it was the last workspace
/// window.
///
/// The count is taken here rather than inferred by a renderer: a renderer
/// knows its own state and nothing about the other window's unsaved work, and
/// destroying a fixed label would discard whichever window did not ask.
///
/// Returns what the close did. The last window's destruction is
/// the app's exit, so it is gated on its own session snapshot reaching disk: a
/// capture that failed leaves the previous run's record on the file and the seal
/// already lifted, and destroying the window then would exit having thrown this
/// session away with nothing left standing to capture it from.
#[tauri::command]
pub async fn close_window(
    app: AppHandle,
    window: tauri::WebviewWindow,
    minimize_to_tray: bool,
    force: Option<bool>,
    session_id: Option<u64>,
) -> Result<CloseOutcome, String> {
    let labels = crate::app_windows::app_window_labels(&app);
    let others = claim_close(&CLOSING, &labels, window.label());
    if others == 0 {
        let writes = app.state::<crate::engine::EngineRouter>().writes_in_flight(None);
        let hide = minimize_to_tray && tray_shows_now();
        match crate::engine_writes::last_close(hide, force.unwrap_or(false), writes) {
            crate::engine_writes::LastClose::Hide => {
                release_close(&CLOSING, window.label());
                let _ = window.hide();
                return Ok(CloseOutcome::Closed);
            }
            // The engine workers end with this process. The window stays, so
            // the user sees what is running and a relaunch has a window to
            // come to.
            crate::engine_writes::LastClose::FinishWrites => {
                release_close(&CLOSING, window.label());
                return Ok(CloseOutcome::Writing);
            }
            crate::engine_writes::LastClose::Exit => {}
        }
        // Engine outputs are written in place, so a worker killed mid-save
        // leaves a torn file. A forced close first asks each write to stop at
        // its next safe point.
        if writes > 0 {
            crate::engine::cancel_writes(&app, crate::engine_writes::SESSION_END_GRACE).await;
        }
        // The session is captured while this window still stands: its geometry
        // and its claims are read from managed state, and destroying it is what
        // releases them.
        if !crate::session::teardown_permitted(crate::session::capture_and_seal(&app)) {
            release_close(&CLOSING, window.label());
            return Ok(CloseOutcome::Aborted);
        }
        crate::updates::arm_relaunch_at_exit(&app, session_id);
        // Set the quitting flag so ExitRequested handler allows exit
        crate::QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = window.destroy();
        app.exit(0);
        return Ok(CloseOutcome::Closed);
    }
    destroyed(&CLOSING, window.label(), window.destroy())
}

/// The outcome of destroying `me`. A window that failed to destroy is still
/// open and counts as a window again.
fn destroyed<E: std::fmt::Display>(
    closing: &std::sync::Mutex<Vec<String>>,
    me: &str,
    result: Result<(), E>,
) -> Result<CloseOutcome, String> {
    result.map(|()| CloseOutcome::Closed).map_err(|error| {
        release_close(closing, me);
        error.to_string()
    })
}

/// Windows whose close has decided and not yet been undone. A window is
/// listed until it is destroyed; it no longer counts as another window.
static CLOSING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The windows in `labels` other than `me` that are not closing, counted in
/// the same step that lists `me` as closing. Without that one step, two
/// windows closing at once each count the other, neither runs the last-window
/// close, and the process stays alive with no window.
fn claim_close(closing: &std::sync::Mutex<Vec<String>>, labels: &[String], me: &str) -> usize {
    let mut closing = closing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    closing.retain(|label| labels.contains(label));
    let others = labels.iter().filter(|l| *l != me && !closing.contains(l)).count();
    if !closing.iter().any(|l| l == me) {
        closing.push(me.to_string());
    }
    others
}

/// `me` stays open after all.
fn release_close(closing: &std::sync::Mutex<Vec<String>>, me: &str) {
    closing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|l| l != me);
}

/// What a window close did.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CloseOutcome {
    Closed,
    /// The session record did not reach disk; nothing was closed.
    Aborted,
    /// Engine writes are running and this is the last window; nothing was
    /// closed. Closing again with `force` stops them.
    Writing,
}

#[tauri::command]
pub async fn confirm_close(
    app: AppHandle,
    window: tauri::WebviewWindow,
    force: Option<bool>,
    session_id: Option<u64>,
) -> Result<CloseOutcome, String> {
    close_window(app, window, false, force, session_id).await
}

/// Ask every OTHER workspace window to run its own close flow. Each answers by
/// closing itself, and whichever closes last exits the process — so a window
/// that cancels keeps both itself and the app alive.
///
/// Returns whether the caller may go on and close itself. The request is not
/// assumed delivered: a renderer that has not installed its listener yet — a
/// window created or restored moments ago — never hears it and never closes,
/// and the initiator that closed anyway would leave that window standing behind
/// a session record sealed at the moment the exit was decided, so nothing the
/// user did afterwards would ever be written. Every prompted window therefore
/// acknowledges receipt, and a request that is not acknowledged calls the quit
/// off: the windows stay and the record goes back to following them.
/// The round that asks every peer to flush what it has measured, before the
/// record is captured.
const PREPARE_CLOSE_EVENT: &str = "app:prepareClose";
/// The round that asks every peer to run its own close flow.
const BEFORE_CLOSE_EVENT: &str = "app:beforeClose";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuitRequestResult {
    pub proceed: bool,
    /// The seal token lets the initiating renderer revoke this exact quit if
    /// new dirty edits are made while peer windows handle their prompts.
    pub session_id: Option<u64>,
}

/// Ask every peer one question and wait for its receipt.
///
/// `session_id` identifies a sealed close round. An abort there returns the
/// record to live tracking; the prepare round carries none because it has no
/// capture to undo.
///
/// A quit that prompted no peer answers immediately: `wait` finds nothing
/// outstanding.
fn ack_round(
    app: &AppHandle,
    peers: &[String],
    event: &str,
    session_id: Option<u64>,
) -> crate::session::QuitGate {
    let quit_id = app.state::<crate::session::QuitAcks>().begin(peers.to_vec());
    for label in peers {
        let payload = crate::session::BeforeClose {
            quit_id: Some(quit_id),
            session_id,
        };
        if app.emit_to(label.as_str(), event, payload).is_err() {
            if let Some(session_id) = session_id {
                crate::session::abandon_quit(app, quit_id, session_id);
            } else {
                crate::session::abandon_prepare(app, quit_id);
            }
            return crate::session::QuitGate::Abort;
        }
    }
    if let Some(session_id) = session_id {
        crate::session::await_quit_acks(app, quit_id, session_id)
    } else {
        crate::session::await_prepare_acks(app, quit_id)
    }
}

#[tauri::command]
pub async fn request_quit(
    app: AppHandle,
    window: tauri::WebviewWindow,
    relaunch: Option<bool>,
) -> Result<QuitRequestResult, String> {
    let clicked_at_ms = crate::updates::take_restart_click_time(&app);
    let requested_at_ms = if relaunch == Some(true) {
        if clicked_at_ms == 0 { crate::updates::system::trial_clock_ms() } else { clicked_at_ms }
    } else {
        0
    };
    let peers: Vec<String> = crate::app_windows::app_window_labels(&app)
        .into_iter()
        .filter(|l| l != window.label())
        .collect();
    let session_id = crate::session::new_seal_id(&app);
    let runner = app.clone();
    // Two rounds with the capture between them. Every peer publishes its tab
    // order through a channel nothing waits on, so an order changed seconds
    // before Exit can still be in flight: the prepare round is where each one
    // finishes publishing and says so, and only then is the record taken. The
    // whole sequence runs on one blocking thread because each round's wait is
    // a condvar the main loop must stay free of.
    let sequenced = tauri::async_runtime::spawn_blocking(move || {
        crate::session::sequence_quit(
            || ack_round(&runner, &peers, PREPARE_CLOSE_EVENT, None),
            || crate::session::capture_and_seal_for(&runner, session_id),
            || ack_round(&runner, &peers, BEFORE_CLOSE_EVENT, Some(session_id)),
        )
    })
    .await;
    // The request is bound to this quit's seal: a cancel lifts the seal, and
    // the final exit relaunches only while the seal is still this quit's.
    if matches!(sequenced, Ok(true)) && relaunch == Some(true) {
        crate::updates::request_relaunch_for(&app, session_id, requested_at_ms);
    }
    match sequenced {
        Ok(proceed) => Ok(QuitRequestResult {
            proceed,
            session_id: proceed.then_some(session_id),
        }),
        // A sequence whose answer never arrived is not an answer of yes, and
        // whatever it had taken has to come off: the run would otherwise carry
        // on behind a record frozen at the moment Exit was chosen.
        Err(_) => {
            crate::session::unseal_for(&app, session_id);
            Ok(QuitRequestResult { proceed: false, session_id: None })
        }
    }
}

/// Acknowledge an `app:beforeClose` that belongs to a quit.
///
/// Receipt, not consent: it says the request reached a renderer that is running
/// its close flow, which is the thing an emit cannot tell the quit on its own.
/// Whether that window then closes or cancels is the close flow's own answer.
#[tauri::command]
pub async fn quit_ack(
    app: AppHandle,
    window: tauri::WebviewWindow,
    quit_id: u64,
) -> Result<(), String> {
    app.state::<crate::session::QuitAcks>()
        .ack(quit_id, window.label());
    Ok(())
}

/// Report that a window prompted by `request_quit` is not closing after all.
/// The session token prevents a late prompt from cancelling a newer exit. A
/// normal window-close flow sends no token and cannot lift an app-exit seal.
#[tauri::command]
pub async fn quit_cancelled(app: AppHandle, session_id: Option<u64>) -> Result<(), String> {
    if let Some(session_id) = session_id {
        crate::updates::forget_relaunch_for(&app, session_id);
        let _ = crate::session::unseal_for(&app, session_id);
    }
    Ok(())
}

/// Publish a window's tab order, so the session record arranges its documents
/// the way the user did.
///
/// Sent whenever the order changes — an open, a close, a reorder, a document
/// handed to another window. Nothing is read back and nothing waits on it: the
/// quit capture uses whatever arrived last, which is what keeps it unwedgeable
/// by a renderer that has stopped answering.
#[tauri::command]
pub async fn set_tab_order(
    app: AppHandle,
    window: tauri::WebviewWindow,
    paths: Vec<String>,
) -> Result<(), String> {
    crate::session::publish_tab_order(&app, window.label(), paths);
    Ok(())
}

#[tauri::command]
pub async fn hide_to_tray(window: tauri::WebviewWindow) -> Result<(), String> {
    if !tray_shows_now() {
        return Err(crate::platform::Unsupported::new(crate::platform::feature::TRAY_RESIDENCY).into());
    }
    let _ = window.hide();
    Ok(())
}

/// Whether hiding a window to the tray leaves a way back to it. The icon is
/// built at launch only when tray residency was offered then, and on Linux the
/// host that shows it can leave the session later (a panel extension switched
/// off), so it is asked again at every hide.
fn tray_shows_now() -> bool {
    let offered = PlatformCapabilities::current().tray_residency;
    #[cfg(target_os = "linux")]
    return offered && crate::tray_linux::host_present();
    #[cfg(not(target_os = "linux"))]
    offered
}

// ── Startup config (Rust-readable settings for pre-window decisions) ─────

const STARTUP_CONFIG_FILE: &str = "startup.json";

/// Held across each read-modify-write of the startup config. Two flags saved
/// together would otherwise each write back the other's previous value.
static STARTUP_CONFIG_EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Set one flag in the startup config, keeping the others.
///
/// Read-modify-write rather than a fresh object per setting: the file carries
/// more than one flag, and rewriting it whole from a single caller silently
/// drops whichever ones that caller does not know about.
fn write_startup_flag(app: &AppHandle, key: &str, value: bool) -> Result<(), String> {
    let app_data = crate::portable::data_root(app)?;
    fs::create_dir_all(&app_data).ok();
    write_startup_flag_at(&app_data.join(STARTUP_CONFIG_FILE), key, value)
}

/// A config that cannot be read refuses the write, since its flags are
/// unknown. One that reads but is not a JSON object is set aside first, so
/// the flags it held are kept rather than written over with defaults.
fn write_startup_flag_at(config_path: &Path, key: &str, value: bool) -> Result<(), String> {
    let _editing = STARTUP_CONFIG_EDIT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let existing = crate::staging::read_record(config_path)
        .map_err(|e| format!("Cannot read {}: {e}", config_path.display()))?;
    let mut json = match existing {
        None => serde_json::json!({}),
        Some(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(object) if object.is_object() => object,
            _ => {
                crate::staging::set_aside(config_path).map_err(|e| {
                    format!(
                        "Cannot set aside the unreadable {}: {e}",
                        config_path.display()
                    )
                })?;
                serde_json::json!({})
            }
        },
    };
    json[key] = serde_json::Value::Bool(value);
    crate::staging::write_record(config_path, json.to_string().as_bytes())
        .map_err(|e| format!("Failed to write startup config: {}", e))
}

/// The startup flags a launch acts on. Each defaults to off: a first run, and
/// a launch that cannot read the record, do nothing the user did not ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartupConfig {
    pub start_minimized: bool,
    pub restore_windows_on_launch: bool,
}

/// Read the startup config for this launch, reporting a record that could
/// not be read.
pub fn load_startup_config<R: tauri::Runtime, M: tauri::Manager<R>>(app: &M) -> StartupConfig {
    let Ok(app_data) = crate::portable::data_root(app) else {
        return StartupConfig::default();
    };
    load_startup_config_at(
        &app_data.join(STARTUP_CONFIG_FILE),
        &app.state::<UnreadableRecords>(),
    )
}

/// A record that reads but is not a JSON object is set aside, so the defaults
/// this launch uses are never saved over it. One that cannot be read stays in
/// place: its bytes may be sound, and every save refuses to write over it.
fn load_startup_config_at(config_path: &Path, unreadable: &UnreadableRecords) -> StartupConfig {
    // A save landing between the read and the set-aside would be the record
    // set aside.
    let _editing = STARTUP_CONFIG_EDIT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let bytes = match crate::staging::read_record(config_path) {
        Ok(None) => return StartupConfig::default(),
        Ok(Some(bytes)) => bytes,
        Err(_) => {
            unreadable.push(UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: None,
            });
            return StartupConfig::default();
        }
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(json) if json.is_object() => {
            let flag = |key: &str| json.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
            StartupConfig {
                start_minimized: flag("startMinimized"),
                restore_windows_on_launch: flag("restoreWindowsOnLaunch"),
            }
        }
        _ => {
            let kept_as = crate::staging::set_aside(config_path)
                .ok()
                .map(|aside| aside.to_string_lossy().into_owned());
            unreadable.push(UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as,
            });
            StartupConfig::default()
        }
    }
}

/// Mirror start-minimized into the file Rust reads before showing the window.
/// Reading it from localStorage instead would need a renderer, and the flash
/// it exists to prevent has already happened by then.
#[tauri::command]
pub async fn set_start_minimized(app: AppHandle, enabled: bool) -> Result<(), String> {
    if crate::update_trial_blocks_user_state_mutation() {
        return Err("Startup preferences are fenced until the update trial commits".to_string());
    }
    write_startup_flag(&app, "startMinimized", enabled)
}

/// Mirror restore-windows-on-launch into the same file. Same reason: the
/// decision is taken while the windows are being built, before any renderer
/// exists to be asked.
#[tauri::command]
pub async fn set_restore_windows_on_launch(app: AppHandle, enabled: bool) -> Result<(), String> {
    if crate::update_trial_blocks_user_state_mutation() {
        return Err("Startup preferences are fenced until the update trial commits".to_string());
    }
    write_startup_flag(&app, "restoreWindowsOnLaunch", enabled)
}

// ── Records a launch could not read ──────────────────────────────────────

/// A record the launch reads before any window exists.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LaunchRecord {
    /// `session.json`: the windows and documents the last run left open.
    Session,
    /// `startup.json`: the startup flags.
    Startup,
}

/// A launch record that could not be read.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableRecord {
    pub record: LaunchRecord,
    /// Where the unread bytes were moved. `None` when they are still under the
    /// record's own name.
    pub kept_as: Option<String>,
}

/// The records this launch could not read, until a renderer takes them.
///
/// A session that could not be set aside also keeps a write guard after its
/// notice is taken. The next session save must preserve that file first.
pub struct UnreadableRecords {
    records: std::sync::Mutex<Vec<UnreadableRecord>>,
    session_needs_preservation: std::sync::atomic::AtomicBool,
}

impl UnreadableRecords {
    pub fn new() -> Self {
        Self {
            records: std::sync::Mutex::new(Vec::new()),
            session_needs_preservation: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn push(&self, record: UnreadableRecord) {
        if record.record == LaunchRecord::Session && record.kept_as.is_none() {
            self.session_needs_preservation
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record);
    }

    pub fn take(&self) -> Vec<UnreadableRecord> {
        std::mem::take(&mut *self.records.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn session_needs_preservation(&self) -> bool {
        self.session_needs_preservation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn session_was_preserved(&self, path: &Path) {
        let path = path.to_string_lossy().into_owned();
        if let Ok(mut records) = self.records.lock() {
            if let Some(record) = records
                .iter_mut()
                .find(|record| record.record == LaunchRecord::Session && record.kept_as.is_none())
            {
                record.kept_as = Some(path);
            }
        }
        self.session_needs_preservation
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn session_record_disappeared(&self) {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|record| {
                record.record != LaunchRecord::Session || record.kept_as.is_some()
            });
        self.session_needs_preservation
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Default for UnreadableRecords {
    fn default() -> Self {
        Self::new()
    }
}

/// The records this launch could not read. Taking them clears them, so one
/// launch reports once, in whichever window asks first.
#[tauri::command]
pub async fn take_unreadable_records(
    state: tauri::State<'_, UnreadableRecords>,
) -> Result<Vec<UnreadableRecord>, String> {
    Ok(state.take())
}

// ── Enterprise policy ─────────────────────────────────────────────────────

/// Whether an administrator set a machine policy flag to 1.
#[cfg(windows)]
pub(crate) fn machine_policy_set(name: &str) -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    match hklm.open_subkey(MACHINE_POLICY_KEY) {
        Ok(key) => {
            let value: Result<u32, _> = key.get_value(name);
            value.unwrap_or(0) == 1
        }
        Err(_) => false,
    }
}

/// Whether an administrator set a machine policy in the policy file.
#[cfg(target_os = "linux")]
pub(crate) fn machine_policy_set(name: &str) -> bool {
    crate::policy_linux::machine_policy_set(name)
}

/// No machine policy store is read here, so no administrator can have set a
/// flag: every policy reads as unset.
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn machine_policy_set(_name: &str) -> bool {
    false
}

/// Whether this machine forbids running field scripts, whatever the user's
/// preference says. Same key and same shape as `DisableAutoUpdate`: an
/// administrator sets it, and it outranks the preference in one direction only
/// — it can turn scripting off, never on.
#[tauri::command]
pub async fn check_field_scripts_disabled() -> Result<bool, String> {
    Ok(machine_policy_set("DisableFieldScripts"))
}

/// Whether this machine hides the File Explorer commands. The handler reads
/// the same value in `GetState`, so the verbs are hidden on every copy.
#[tauri::command]
pub async fn check_explorer_menu_disabled() -> Result<bool, String> {
    Ok(machine_policy_set("DisableExplorerMenu"))
}

/// `path` when nothing exists there, else the first free `<stem> (n)<ext>`.
/// The caller holds a write claim on the name for the write that follows.
#[tauri::command]
pub async fn free_output_path(path: String) -> Result<String, String> {
    Ok(unique_destination(Path::new(&path)).to_string_lossy().into_owned())
}

// ── Startup (Start with Windows) ─────────────────────────────────────────

#[cfg_attr(not(windows), allow(dead_code))]
const STARTUP_REG_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg_attr(not(windows), allow(dead_code))]
#[cfg(not(feature = "update-test-source"))]
const STARTUP_REG_VALUE: &str = "SpectraPDF";
#[cfg(feature = "update-test-source")]
#[cfg_attr(not(windows), allow(dead_code))]
const STARTUP_REG_VALUE: &str = "SpectraPDFUpdateTrial";

/// What a launch must do to the Run value it found there.
///
/// `Absent` covers both "startup is not enabled" and "the value is gone":
/// neither is this code's business to create, because only the user's own
/// preference turns the entry on.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunKeyAction {
    Absent,
    Current,
    Rewrite(String),
}

/// The executable path recorded in a Run value, unquoted, without the flag.
///
/// The value this app writes is `"<exe>"` optionally followed by
/// ` --minimized`, so the quoted head is the path. An unquoted value (written
/// by an older build or by hand) is taken up to the first ` --`, which is the
/// only separator this app's own flags use.
#[cfg_attr(not(windows), allow(dead_code))]
fn run_value_exe(value: &str) -> &str {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("");
    }
    match trimmed.find(" --") {
        Some(at) => trimmed[..at].trim_end(),
        None => trimmed,
    }
}

/// Whether the recorded entry still names this executable, and what to write
/// when it does not.
///
/// A portable copy moved to another folder — and an installed copy the user
/// dragged elsewhere — leaves the Run value pointing at a path with no
/// executable at it, so "start with Windows" silently stops starting anything.
/// The recorded MINIMIZED choice is the user's and travels unchanged; only the
/// path is corrected.
///
/// Paths compare case-insensitively because the value is a Windows path and
/// the shell that reads it treats it that way; a case difference is the same
/// executable and must not provoke a rewrite every launch.
///
/// A recorded path that still HAS an executable at it is left alone even when
/// it names a different copy: the user may run several builds, and the one that
/// happens to start first must not seize the other's startup entry.
/// `recorded_exists` is the caller's answer to that question so the decision
/// stays testable without a filesystem.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn run_key_action(
    existing: Option<&str>,
    exe: &Path,
    recorded_exists: bool,
) -> RunKeyAction {
    let Some(value) = existing else {
        return RunKeyAction::Absent;
    };
    let recorded = run_value_exe(value);
    let exe = exe.to_string_lossy();
    if recorded.eq_ignore_ascii_case(exe.as_ref()) || recorded_exists {
        return RunKeyAction::Current;
    }
    let mut rewritten = format!("\"{}\"", exe);
    if value.contains("--minimized") {
        rewritten.push_str(" --minimized");
    }
    RunKeyAction::Rewrite(rewritten)
}

/// The launch-time correction. Returns the OS error when a needed rewrite
/// could not be made, so the caller can report it.
#[cfg(windows)]
fn refresh_startup_entry() -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(STARTUP_REG_KEY, KEY_READ | KEY_WRITE) else {
        // No Run key to read means nothing was ever enabled here.
        return Ok(());
    };
    let existing: Option<String> = key.get_value(STARTUP_REG_VALUE).ok();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let recorded_exists = existing
        .as_deref()
        .map(|value| Path::new(run_value_exe(value)).is_file())
        .unwrap_or(false);
    match run_key_action(existing.as_deref(), &exe, recorded_exists) {
        RunKeyAction::Absent | RunKeyAction::Current => Ok(()),
        RunKeyAction::Rewrite(value) => key
            .set_value(STARTUP_REG_VALUE, &value)
            .map_err(|e| e.to_string()),
    }
}

#[cfg(target_os = "linux")]
fn refresh_startup_entry() -> Result<(), String> {
    crate::autostart_linux::refresh()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn refresh_startup_entry() -> Result<(), String> {
    Ok(())
}

/// The failed-rewrite message a launch left behind, if any.
///
/// Managed state rather than an event: the correction runs before any window
/// exists, so the report has to wait for a renderer to come and ask.
pub struct StartupEntryNotice(std::sync::Mutex<Option<String>>);

impl StartupEntryNotice {
    pub fn new() -> Self {
        Self(std::sync::Mutex::new(None))
    }
}

impl Default for StartupEntryNotice {
    fn default() -> Self {
        Self::new()
    }
}

/// Correct the Run entry for this launch, recording a failure for the
/// renderer. Called once, from setup.
pub fn refresh_startup_entry_at_launch(app: &AppHandle) {
    if let Err(e) = refresh_startup_entry() {
        if let Ok(mut slot) = app.state::<StartupEntryNotice>().0.lock() {
            *slot = Some(e);
        }
    }
}

/// The OS error text from a failed launch-time rewrite, or "" for none.
#[tauri::command]
pub async fn startup_entry_notice(
    state: tauri::State<'_, StartupEntryNotice>,
) -> Result<String, String> {
    Ok(state
        .0
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or_default())
}

/// Read the current state of the "Start with Windows" registry entry.
/// Returns (enabled, minimized) — minimized is true if the --minimized flag is present.
#[tauri::command]
pub async fn get_startup_enabled() -> Result<(bool, bool), String> {
    startup_entry()
}

#[cfg(target_os = "linux")]
fn startup_entry() -> Result<(bool, bool), String> {
    crate::autostart_linux::state()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn startup_entry() -> Result<(bool, bool), String> {
    Ok((false, false))
}

#[cfg(windows)]
fn startup_entry() -> Result<(bool, bool), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(STARTUP_REG_KEY, KEY_READ) else {
        return Ok((false, false));
    };
    let value: Result<String, _> = key.get_value(STARTUP_REG_VALUE);
    match value {
        Ok(val) => {
            let minimized = val.contains("--minimized");
            Ok((true, minimized))
        }
        Err(_) => Ok((false, false)),
    }
}

/// Set or remove the "Start with Windows" registry entry.
/// When start_minimized is true, appends --minimized to the command.
#[tauri::command]
pub async fn set_startup_enabled(
    enabled: bool,
    start_minimized: bool,
) -> Result<(), String> {
    write_startup_entry(enabled, start_minimized)
}

#[cfg(target_os = "linux")]
fn write_startup_entry(enabled: bool, start_minimized: bool) -> Result<(), String> {
    crate::autostart_linux::write(enabled, start_minimized)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn write_startup_entry(_enabled: bool, _start_minimized: bool) -> Result<(), String> {
    Err(crate::platform::Unsupported::new(crate::platform::feature::START_WITH_SYSTEM).into())
}

#[cfg(windows)]
fn write_startup_entry(enabled: bool, start_minimized: bool) -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_WRITE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags(STARTUP_REG_KEY, KEY_WRITE)
        .map_err(|e| format!("Failed to open Run key: {}", e))?;

    if enabled {
        // Get the current exe path
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("Failed to get exe path: {}", e))?;
        let mut value = format!("\"{}\"", exe_path.to_string_lossy());
        if start_minimized {
            value.push_str(" --minimized");
        }
        key.set_value(STARTUP_REG_VALUE, &value)
            .map_err(|e| format!("Failed to set startup entry: {}", e))?;
    } else {
        // Remove the entry (ignore error if it doesn't exist)
        let _ = key.delete_value(STARTUP_REG_VALUE);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn update_test_source_uses_isolated_machine_policy_and_startup_entries() {
        #[cfg(feature = "update-test-source")]
        {
            assert_eq!(super::MACHINE_POLICY_KEY, "SOFTWARE\\Spectra PDF Update Trial");
            assert_eq!(super::STARTUP_REG_VALUE, "SpectraPDFUpdateTrial");
            assert_eq!(crate::portable::APP_IDENTIFIER, "com.spectrapdf.update-trial");
            #[cfg(windows)]
            {
                let caps = super::PlatformCapabilities::current();
                assert!(!caps.virtual_printer);
                assert!(!caps.explorer_menu);
                assert!(!caps.scheduled_actions);
            }
        }
        #[cfg(not(feature = "update-test-source"))]
        {
            assert_eq!(super::MACHINE_POLICY_KEY, "SOFTWARE\\Spectra PDF");
            assert_eq!(super::STARTUP_REG_VALUE, "SpectraPDF");
            assert_eq!(crate::portable::APP_IDENTIFIER, "com.spectrapdf.app");
        }
    }

    #[test]
    fn a_taken_output_name_gets_the_first_free_number() {
        let dir = tempfile::tempdir().unwrap();
        let wanted = dir.path().join("x.pdf");
        let free = |p: &std::path::Path| super::unique_destination(p);
        assert_eq!(free(&wanted), wanted);
        std::fs::write(&wanted, b"%PDF").unwrap();
        assert_eq!(free(&wanted), dir.path().join("x (2).pdf"));
        std::fs::write(dir.path().join("x (2).pdf"), b"%PDF").unwrap();
        assert_eq!(free(&wanted), dir.path().join("x (3).pdf"));
        let bare = dir.path().join("notes");
        std::fs::write(&bare, b"x").unwrap();
        assert_eq!(free(&bare), dir.path().join("notes (2)"));
    }

    #[test]
    fn platform_capabilities_serialize_every_flag_in_camel_case() {
        let value = serde_json::to_value(super::platform_capabilities()).unwrap();
        let map = value.as_object().unwrap();
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        let mut expected = vec![
            "systemPrinting", "virtualPrinter", "scanning", "scheduledActions",
            "storeCertificates", "sendByEmail", "webCapture", "clipboardRead", "snapshot",
            "accentColor", "enterprisePolicy", "trayResidency", "backdrop", "consoleAttach",
            "startWithSystem", "hiddenAnimationFrames", "explorerMenu", "os",
        ];
        let mut got = keys.clone();
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expected);
        let flags = map.iter().filter(|(key, _)| key.as_str() != "os");
        #[cfg(all(windows, not(feature = "update-test-source")))]
        assert!(flags.clone().all(|(_, v)| v == &serde_json::Value::Bool(true)));
        #[cfg(all(windows, feature = "update-test-source"))]
        {
            let caps = super::PlatformCapabilities::current();
            assert!(!caps.virtual_printer && !caps.explorer_menu && !caps.scheduled_actions);
        }
        assert!(flags.into_iter().all(|(_, v)| v.is_boolean()));
        #[cfg(windows)]
        assert_eq!(map["os"], "windows");
        #[cfg(target_os = "linux")]
        assert_eq!(map["os"], "linux");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_reports_the_features_its_backends_provide() {
        let caps = super::PlatformCapabilities::current();
        assert!(caps.system_printing && caps.virtual_printer && caps.scanning);
        assert!(caps.send_by_email && caps.web_capture && caps.enterprise_policy);
        assert!(caps.start_with_system && caps.clipboard_read && caps.snapshot);
        assert!(!caps.store_certificates && !caps.explorer_menu && !caps.backdrop);
        assert_eq!(caps.scheduled_actions, crate::scheduler::user_manager_present());
    }

    #[test]
    fn of_two_windows_closing_at_once_exactly_one_is_the_last() {
        let labels = vec!["doc-1".to_string(), "main".to_string()];
        for _ in 0..200 {
            let closing = std::sync::Mutex::new(Vec::new());
            let barrier = std::sync::Barrier::new(2);
            let lasts: usize = std::thread::scope(|scope| {
                let handles: Vec<_> = labels
                    .iter()
                    .map(|me| {
                        let (closing, barrier, labels) = (&closing, &barrier, &labels);
                        scope.spawn(move || {
                            barrier.wait();
                            super::claim_close(closing, labels, me)
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| usize::from(h.join().unwrap() == 0)).sum()
            });
            assert_eq!(lasts, 1);
        }
    }

    #[test]
    fn a_window_that_fails_to_destroy_counts_as_a_window_again() {
        let closing = std::sync::Mutex::new(Vec::new());
        let labels = vec!["doc-1".to_string(), "main".to_string()];
        assert_eq!(super::claim_close(&closing, &labels, "main"), 1);
        assert!(super::destroyed(&closing, "main", Err("gone")).is_err());
        assert_eq!(super::claim_close(&closing, &labels, "doc-1"), 1);
        assert_eq!(super::destroyed::<String>(&closing, "doc-1", Ok(())), Ok(super::CloseOutcome::Closed));
        assert_eq!(super::claim_close(&closing, &labels, "main"), 0);
    }

    #[test]
    fn a_close_that_is_undone_counts_as_a_window_again() {
        let closing = std::sync::Mutex::new(Vec::new());
        let labels = vec!["doc-1".to_string(), "main".to_string()];
        assert_eq!(super::claim_close(&closing, &labels, "main"), 1);
        super::release_close(&closing, "main");
        assert_eq!(super::claim_close(&closing, &labels, "doc-1"), 1);
        // A destroyed window leaves the list with its label.
        let remaining = vec!["doc-1".to_string()];
        assert_eq!(super::claim_close(&closing, &remaining, "doc-1"), 0);
        assert!(closing.lock().unwrap().iter().all(|l| l == "doc-1"));
    }

    #[test]
    fn batch_listing_skips_engine_temps() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("scan.pdf"), b"x").unwrap();
        std::fs::write(dir.path().join(".spectra-stage-999999-inplace_ab12.pdf"), b"x").unwrap();
        std::fs::write(dir.path().join(".scan.pdf.inplace.tmp"), b"x").unwrap();
        let mut listing = super::PdfListing { files: Vec::new(), skipped_dirs: Vec::new() };
        let mut visited = std::collections::HashSet::new();
        super::walk_pdfs(dir.path(), dir.path(), &mut listing, &mut visited, 0);
        let rels: Vec<_> = listing.files.iter().map(|f| f.rel.clone()).collect();
        assert_eq!(rels, vec!["scan.pdf".to_string()]);
        assert!(super::is_spectra_temp_name(".x.pdf.enhanced.tmp"));
        assert!(!super::is_spectra_temp_name(".tmp"));
        assert!(!super::is_spectra_temp_name("report.pdf"));
    }

    use super::{
        append_line_at, classify_recent_paths, copy_file_creating_dirs_at, engine_output_path,
        is_batch_log_name,
        is_managed_member_path, load_startup_config_at, move_file_creating_dirs_at,
        run_key_action, select_argument, working_copy_in,
        write_action_file, write_profile_file, write_report_file,
        write_startup_flag_at, EngineOutputTarget, LaunchRecord, PathStatus, RunKeyAction,
        QuitRequestResult, StartupConfig,
        UnreadableRecord, UnreadableRecords, CLASSIFY_MAX_BATCH,
    };
    #[cfg(windows)]
    use super::{reclaim_batch_log_stages, save_as, write_batch_log_at};
    use crate::native_path as native;
    use std::path::Path;

    /// A scratch directory of this test's own, so concurrent tests cannot see
    /// each other's fixtures.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spectra-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_certificate_opened_working_copy_is_published_only_resealed() {
        let dir = scratch("recipient-save");
        let working = dir.join("doc.pdf");
        let sealed = dir.join("doc.pdf.1-1.sealed");
        std::fs::write(&working, b"plain").unwrap();
        std::fs::write(&sealed, b"sealed").unwrap();
        assert!(super::refuse_recipient_plaintext(&working).is_ok());
        std::fs::write(dir.join(super::RECIPIENT_MARKER), b"{}").unwrap();
        assert!(super::refuse_recipient_plaintext(&working).is_err());
        assert!(super::refuse_recipient_plaintext(&sealed).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn protected_folders_canonicalize_even_before_they_exist() {
        let base = std::env::temp_dir().join(format!("canon-protected-{}", std::process::id()));
        let existing = base.join("Done Folder");
        std::fs::create_dir_all(&existing).unwrap();
        let canonical_base = super::canonical_path(&base.to_string_lossy());
        // Windows resolves another case spelling to the same folder; a
        // case-sensitive file system names a different one.
        let spell = |path: String| if cfg!(windows) { path.to_uppercase() } else { path };
        let upper = spell(existing.to_string_lossy().into_owned());
        assert_eq!(
            super::canonical_path_or_parent(&upper),
            super::canonical_path(&existing.to_string_lossy()),
        );
        let missing = spell(existing.join("not yet").to_string_lossy().into_owned());
        let expected = std::path::Path::new(&super::canonical_path(&existing.to_string_lossy()))
            .join(spell("not yet".to_string()))
            .to_string_lossy()
            .into_owned();
        assert_eq!(super::canonical_path_or_parent(&missing), expected);
        assert!(expected.starts_with(&canonical_base));
        std::fs::remove_dir_all(&base).unwrap();
    }
    #[test]
    fn only_absolute_engine_output_paths_are_reserved() {
        let request = serde_json::json!({"id": 1, "params": {"output": native(r"C:\out\result.pdf")}});
        assert_eq!(
            engine_output_path(&request).unwrap(),
            Some(EngineOutputTarget::File(native(r"C:\out\result.pdf").to_string()))
        );

        let folder_split = serde_json::json!({
            "id": 2,
            "method": "split",
            "params": {
                "file": native(r"C:\in.pdf"), "mode": "every_n", "output_dir": native(r"C:\out"),
                "output_paths": [native(r"C:\out\in_1-2.pdf")]
            }
        });
        assert_eq!(
            engine_output_path(&folder_split).unwrap(),
            Some(EngineOutputTarget::SplitFolder {
                folder: native(r"C:\out").to_string(),
                outputs: vec![native(r"C:\out\in_1-2.pdf").to_string()],
            })
        );

        let unplanned_split = serde_json::json!({
            "id": 3,
            "method": "split",
            "params": {"mode": "every_n", "output_dir": native(r"C:\out")}
        });
        assert!(engine_output_path(&unplanned_split).unwrap_err().contains("planned output paths"));

        let relative_split_output = serde_json::json!({
            "id": 4,
            "method": "split",
            "params": {
                "mode": "every_n", "output_dir": native(r"C:\out"),
                "output_paths": ["out.pdf"]
            }
        });
        assert!(engine_output_path(&relative_split_output).unwrap_err().contains("absolute"));

        let relative = serde_json::json!({"id": 5, "params": {"output": "result.pdf"}});
        assert!(engine_output_path(&relative).unwrap_err().contains("absolute"));
        let relative_folder = serde_json::json!({"id": 6, "params": {"output_dir": "out"}});
        assert!(engine_output_path(&relative_folder).unwrap_err().contains("absolute"));
        let absent = serde_json::json!({"id": 7, "params": {"file": native(r"C:\in.pdf")}});
        assert_eq!(engine_output_path(&absent).unwrap(), None);
    }

    #[test]
    fn a_score_name_saves_under_the_music_xml_filter() {
        assert_eq!(super::save_filter(Some(r"C:\music\song.mxl")).0, "MusicXML");
        assert_eq!(super::save_filter(Some("song.MUSICXML")).0, "MusicXML");
        assert_eq!(super::save_filter(Some("doc.pdf")).0, "PDF Files");
        assert_eq!(super::save_filter(Some("doc")).0, "PDF Files");
        assert_eq!(super::save_filter(None).0, "PDF Files");
    }

    #[test]
    fn binary_reads_refuse_devices_but_not_files_or_shares() {
        use super::is_device_path as device;
        for path in [
            r"\\.\PhysicalDrive0", r"\\.\pipe\x", "//./COM1", r"\\?\GLOBALROOT\Device\X",
            r"\\?\Volume{0}\x.pdf", r"\??\C:\x.pdf", "/dev/zero", "/proc/self/mem", "/sys",
        ] {
            assert!(device(path), "{path} should be refused");
        }
        for path in [
            r"C:\scans\a.pdf", r"\\?\C:\long\a.pdf", r"\\?\UNC\server\share\a.pdf",
            r"\\server\share\a.pdf", "/home/u/a.pdf", "/devices/a.pdf", "a.pdf",
        ] {
            assert!(!device(path), "{path} should stay readable");
        }
    }

    #[test]
    fn a_device_or_folder_is_never_read_whole() {
        let dir = std::env::temp_dir();
        let err = tauri::async_runtime::block_on(super::read_file_binary(
            dir.to_string_lossy().to_string(),
        ))
        .err()
        .unwrap();
        assert!(err.contains("not a file"), "{err}");
    }

    #[test]
    fn an_attachment_name_saves_under_its_own_type() {
        assert_eq!(super::save_filter(Some("notes.txt")).0, "All Files");
        assert_eq!(super::save_filter(Some(r"C:\out\photo.JPG")).1, &["*"]);
        assert_eq!(super::save_filter(Some("scan.PDF")).0, "PDF Files");
    }

    #[test]
    #[cfg(windows)]
    fn windows_lists_a_script_type_as_dangerous() {
        // A sanity check of the second gate on the machine that runs the
        // shell-open; the type list keeps these out on its own as well.
        use super::windows_calls_dangerous;
        assert!(windows_calls_dangerous(Path::new("C:/x/a.exe")));
        assert!(windows_calls_dangerous(Path::new("C:/x/a.js")));
        assert!(windows_calls_dangerous(Path::new("C:/x/noextension")));
        assert!(!windows_calls_dangerous(Path::new("C:/x/a.pdf")));
    }

    #[test]
    fn only_document_and_media_members_open_in_the_shell() {
        use super::is_openable_member_type as ok;
        for name in ["notes.txt", "photo.JPG", "report.docx", "clip.mp4", "doc.pdf", "a.b.csv"] {
            assert!(ok(Path::new(name)), "{name} should open");
        }
        for name in [
            "setup.exe", "run.bat", "run.cmd", "script.ps1", "a.vbs", "a.js", "a.hta",
            "link.lnk", "page.html", "page.htm", "a.svg", "sheet.xlsm", "doc.docm",
            "installer.msi", "a.scr", "a.com", "a.url", "a.jar", "a.zip", "a.iso",
            "a.exe.", "a.txt ", "a.txt:evil.exe", ".txt", "noextension", "COM1.tar.gz",
        ] {
            assert!(!ok(Path::new(name)), "{name} should be refused");
        }
    }

    #[test]
    fn recognize_music_reserves_only_the_attach_output_here() {
        let publish = serde_json::json!({
            "id": 8,
            "method": "recognize_music_publish",
            "params": {"token": "1-a", "output_dir": native(r"C:\music"), "base_name": "song"}
        });
        assert_eq!(engine_output_path(&publish).unwrap(), None);
        let attach = serde_json::json!({
            "id": 9,
            "method": "recognize_music_attach",
            "params": {
                "file": native(r"C:\music\book.pdf"), "output": native(r"C:\other\open.pdf"),
                "score_path": native(r"C:\music\book.mxl")
            }
        });
        assert_eq!(
            engine_output_path(&attach).unwrap(),
            Some(EngineOutputTarget::File(native(r"C:\other\open.pdf").to_string()))
        );
        let relative = serde_json::json!({
            "id": 10,
            "method": "recognize_music_attach",
            "params": {"file": native(r"C:\music\book.pdf"), "output": "open.pdf", "score_path": "s.mxl"}
        });
        assert!(engine_output_path(&relative).unwrap_err().contains("absolute"));
        for method in ["recognize_music_prepare", "recognize_music_run", "recognize_music_discard"] {
            let request = serde_json::json!({"id": 11, "method": method, "params": {"file": native(r"C:\music\book.pdf"), "token": "1-a"}});
            assert_eq!(engine_output_path(&request).unwrap(), None, "{method}");
        }
    }

    #[test]
    fn quit_result_serializes_the_session_token_for_the_renderer() {
        let value = serde_json::to_value(QuitRequestResult {
            proceed: true,
            session_id: Some(17),
        }).unwrap();
        assert_eq!(value, serde_json::json!({ "proceed": true, "sessionId": 17 }));
    }

    #[test]
    fn the_select_switch_quotes_the_path_and_never_the_flag() {
        // No space: the shape is the same, because the quoting is not
        // conditional on the path — a conditional would reintroduce the two
        // different command lines that hid this for so long.
        assert_eq!(
            select_argument(r"C:\Users\x\Documents\a.pdf"),
            r#"/select,"C:\Users\x\Documents\a.pdf""#
        );
        // The failing shape: a generated print name always has a space, and
        // automatic quoting would produce `"/select,C:\...\Printed 1.pdf"`.
        assert_eq!(
            select_argument(r"C:\Users\x\AppData\Local\Temp\spectrapdf\printed\Printed 1749409438.pdf"),
            r#"/select,"C:\Users\x\AppData\Local\Temp\spectrapdf\printed\Printed 1749409438.pdf""#
        );
        // Exactly two quotes, one opening the path and one closing the string.
        let arg = select_argument(r"C:\a b\c d.pdf");
        assert_eq!(arg.matches('"').count(), 2);
        assert!(arg.starts_with("/select,\""));
        assert!(arg.ends_with('"'));
    }

    #[test]
    fn the_status_wire_strings_are_the_ones_the_renderer_matches_on() {
        // The renderer branches on these literals, so a variant rename that
        // changed them would silently stop matching rather than fail to build.
        for (status, wire) in [
            (PathStatus::Exists, r#""exists""#),
            (PathStatus::Missing, r#""missing""#),
            (PathStatus::Indeterminate, r#""indeterminate""#),
        ] {
            assert_eq!(serde_json::to_string(&status).unwrap(), wire);
        }
    }

    #[tokio::test]
    async fn only_a_completed_lookup_that_found_nothing_classifies_as_missing() {
        let dir = scratch("classify-kinds");
        let present = dir.join("present.pdf");
        std::fs::write(&present, b"%PDF-1.7\n%%EOF\n").unwrap();
        // Present but unparseable is still present: the recents list must not
        // drop a file the user can still see on disk.
        let corrupt = dir.join("corrupt.pdf");
        std::fs::write(&corrupt, b"not a pdf at all").unwrap();
        // Something else took the remembered name.
        let occupied = dir.join("a-folder.pdf");
        std::fs::create_dir_all(&occupied).unwrap();

        let paths = vec![
            present.to_string_lossy().to_string(),
            corrupt.to_string_lossy().to_string(),
            // Never existed, parent present.
            dir.join("never-here.pdf").to_string_lossy().to_string(),
            // The PARENT is gone too, which is the same error kind.
            dir.join("no-such-folder")
                .join("x.pdf")
                .to_string_lossy()
                .to_string(),
            occupied.to_string_lossy().to_string(),
        ];
        assert_eq!(
            classify_recent_paths(paths).await.unwrap(),
            vec![
                PathStatus::Exists,
                PathStatus::Exists,
                PathStatus::Missing,
                PathStatus::Missing,
                PathStatus::Missing,
            ],
        );
        // Denied and stalled lookups have no reliable fixture here; they are
        // the two arms of `classify_one_path` that fall through to
        // Indeterminate — every error kind other than NotFound, and the
        // elapsed deadline — neither of which can reach Missing.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn classify_never_calls_a_path_missing_when_its_root_does_not_resolve() {
        // The laptop launched before the VPN maps its network drive, and the
        // one with its external disk unplugged: the lookup answers NotFound
        // for both, the same kind a deleted file under a present parent
        // answers with. Only the root's own reachability separates them, and
        // an unreachable root must never reach the one status that licenses a
        // deletion.
        let mut paths = vec![
            // No host of this name resolves, so its share root cannot either.
            r"\\spectra-recent-hygiene-nonexistent-host-9f3a\share\doc.pdf".to_string(),
        ];
        // The unmapped-drive-letter shape, on a machine that has a spare
        // letter. Every letter being in use is not a failure of this test —
        // the share above carries the assertion on its own.
        if cfg!(windows) {
            if let Some(letter) = ('D'..='Z').find(|l| std::fs::metadata(format!(r"{l}:\")).is_err())
            {
                paths.push(format!(r"{letter}:\docs\doc.pdf"));
            }
        }
        let expected = vec![PathStatus::Indeterminate; paths.len()];
        assert_eq!(classify_recent_paths(paths).await.unwrap(), expected);
    }

    #[tokio::test]
    async fn classification_is_positional_across_a_mixed_batch() {
        let dir = scratch("classify-order");
        // Named so that directory order is the REVERSE of input order: a
        // result vector assembled from completion or enumeration order cannot
        // match this expectation.
        std::fs::write(dir.join("z.pdf"), b"%PDF-1.7\n").unwrap();
        std::fs::write(dir.join("a.pdf"), b"%PDF-1.7\n").unwrap();
        let paths = vec![
            dir.join("z.pdf").to_string_lossy().to_string(),
            dir.join("gone-1.pdf").to_string_lossy().to_string(),
            dir.join("a.pdf").to_string_lossy().to_string(),
            dir.join("gone-2.pdf").to_string_lossy().to_string(),
            dir.join("gone-3.pdf").to_string_lossy().to_string(),
        ];
        assert_eq!(
            classify_recent_paths(paths).await.unwrap(),
            vec![
                PathStatus::Exists,
                PathStatus::Missing,
                PathStatus::Exists,
                PathStatus::Missing,
                PathStatus::Missing,
            ],
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_empty_batch_answers_empty_and_an_oversized_one_refuses() {
        assert_eq!(
            classify_recent_paths(Vec::new()).await.unwrap(),
            Vec::<PathStatus>::new()
        );

        let absent = |n: usize| -> Vec<String> {
            (0..n).map(|i| format!(r"C:\no-such-root\{i}.pdf")).collect()
        };
        // The cap itself is served; only past it refuses.
        assert_eq!(
            classify_recent_paths(absent(CLASSIFY_MAX_BATCH))
                .await
                .unwrap()
                .len(),
            CLASSIFY_MAX_BATCH
        );
        let err = classify_recent_paths(absent(CLASSIFY_MAX_BATCH + 1))
            .await
            .unwrap_err();
        assert!(err.contains("batch too large"), "{err}");
    }

    #[test]
    fn a_moved_copy_gets_its_run_entry_corrected_and_a_current_one_is_left_alone() {
        let exe = Path::new(r"E:\Portable\SpectraPDF\spectrapdf.exe");

        // Startup was never enabled: nothing to create.
        assert_eq!(run_key_action(None, exe, false), RunKeyAction::Absent);

        // The recorded path still names this executable — including when the
        // shell spelled it differently, which is the same file.
        assert_eq!(
            run_key_action(Some(r#""E:\Portable\SpectraPDF\spectrapdf.exe""#), exe, true),
            RunKeyAction::Current,
        );
        assert_eq!(
            run_key_action(
                Some(r#""e:\portable\spectrapdf\SPECTRAPDF.EXE" --minimized"#),
                exe,
                true,
            ),
            RunKeyAction::Current,
        );

        // Moved: nothing is at the recorded path any more, so it is corrected
        // and the user's minimized choice travels.
        assert_eq!(
            run_key_action(Some(r#""D:\Old\spectrapdf.exe""#), exe, false),
            RunKeyAction::Rewrite(format!("\"{}\"", exe.display())),
        );
        assert_eq!(
            run_key_action(Some(r#""D:\Old\spectrapdf.exe" --minimized"#), exe, false),
            RunKeyAction::Rewrite(format!("\"{}\" --minimized", exe.display())),
        );

        // An unquoted value, from a hand-written entry, is read the same way.
        assert_eq!(
            run_key_action(Some(r"D:\Old\spectrapdf.exe --minimized"), exe, false),
            RunKeyAction::Rewrite(format!("\"{}\" --minimized", exe.display())),
        );
    }

    #[test]
    fn another_installed_copy_keeps_the_startup_entry_it_configured() {
        let exe = Path::new(r"E:\Portable\SpectraPDF\spectrapdf.exe");

        // A DIFFERENT path that still has an executable at it is the user's own
        // configured copy. Rewriting it would let whichever copy launched first
        // take the entry from the other, every launch, in both directions.
        assert_eq!(
            run_key_action(Some(r#""C:\Program Files\SpectraPDF\spectrapdf.exe""#), exe, true),
            RunKeyAction::Current,
        );
        assert_eq!(
            run_key_action(
                Some(r#""C:\Program Files\SpectraPDF\spectrapdf.exe" --minimized"#),
                exe,
                true,
            ),
            RunKeyAction::Current,
        );

        // Missing and matching still reports Current: there is nothing to fix.
        assert_eq!(
            run_key_action(Some(r#""E:\Portable\SpectraPDF\spectrapdf.exe""#), exe, false),
            RunKeyAction::Current,
        );
    }

    #[test]
    fn log_retention_matches_every_prefix_this_app_writes_and_nothing_else() {
        for name in [
            "batch-ocr-2026-01-02_030405.log",
            "action-run-2026-01-02_030405.log",
            "search-redact-2026-01-02_030405.log",
            "form-prep-2026-01-02_030405.log",
            "folder-export-2026-01-02_030405.log",
            "create-pdf-folders-2026-01-02_030405.log",
            "preflight-run-2026-01-02_030405.log",
        ] {
            assert!(is_batch_log_name(name), "{name} should be swept");
            // The predicate also gates the WRITE, so a name it rejects is a
            // run that produces no record at all — which is how the
            // one-PDF-per-folder prefix came to be missing here.
            assert!(name.len() <= 64, "{name} is longer than the write allows");
        }
        // The predicate scopes a DELETE, so anything it does not itself write
        // stays out — including a traversal wearing a known prefix.
        for name in [
            "notes.log",
            "batch-ocr-2026.txt",
            "../form-prep-2026-01-02_030405.log",
            r"sub\form-prep-2026-01-02_030405.log",
        ] {
            assert!(!is_batch_log_name(name), "{name} should not be swept");
        }
    }

    #[test]
    fn member_open_scope_is_the_managed_dir_only() {
        let base = Path::new(native(r"C:\Users\u\AppData\Roaming\app\portfolio-members"));
        assert!(is_managed_member_path(
            base,
            Path::new(native(r"C:\Users\u\AppData\Roaming\app\portfolio-members\doc-abc\notes.txt"))
        ));
        // The base itself, siblings, and traversal escapes are all refused.
        assert!(!is_managed_member_path(base, base));
        assert!(!is_managed_member_path(
            base,
            Path::new(native(r"C:\Users\u\AppData\Roaming\app\other\notes.txt"))
        ));
        assert!(!is_managed_member_path(base, Path::new(native(r"C:\Windows\System32\cmd.exe"))));
    }

    fn listing(dir: &Path) -> std::collections::BTreeSet<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn startup(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_startup_flag_is_saved_beside_the_others_it_does_not_name() {
        let dir = scratch("startup-keep");
        let path = dir.join("startup.json");
        write_startup_flag_at(&path, "startMinimized", true).unwrap();
        write_startup_flag_at(&path, "restoreWindowsOnLaunch", true).unwrap();
        write_startup_flag_at(&path, "startMinimized", false).unwrap();
        assert_eq!(
            startup(&path),
            serde_json::json!({"startMinimized": false, "restoreWindowsOnLaunch": true})
        );
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_startup_config_that_does_not_parse_is_set_aside_not_overwritten() {
        let dir = scratch("startup-aside");
        let path = dir.join("startup.json");
        let unparseables: [&[u8]; 2] = [b"{\"startMinimized\":tr", b"[true]"];
        for (n, unparseable) in unparseables.into_iter().enumerate() {
            std::fs::write(&path, unparseable).unwrap();
            write_startup_flag_at(&path, "restoreWindowsOnLaunch", true).unwrap();
            assert_eq!(startup(&path), serde_json::json!({"restoreWindowsOnLaunch": true}));
            let aside = if n == 0 {
                dir.join("startup.json.unreadable")
            } else {
                dir.join("startup.json.unreadable-2")
            };
            assert_eq!(std::fs::read(aside).unwrap(), unparseable);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_startup_config_that_cannot_be_read_refuses_the_save() {
        let dir = scratch("startup-unreadable");
        let path = dir.join("startup.json");
        std::fs::create_dir(&path).unwrap();
        assert!(write_startup_flag_at(&path, "startMinimized", true).is_err());
        assert!(path.is_dir());
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A holder that shares only deletion refuses the read but not a rename
    /// over the file: the save must refuse on the read, not land defaults.
    #[cfg(windows)]
    #[test]
    fn a_startup_config_held_from_reading_is_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("startup-held");
        let path = dir.join("startup.json");
        std::fs::write(&path, b"{\"startMinimized\":true}").unwrap();
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(4) // FILE_SHARE_DELETE
            .open(&path)
            .unwrap();

        assert!(write_startup_flag_at(&path, "restoreWindowsOnLaunch", true).is_err());

        drop(holder);
        assert_eq!(startup(&path), serde_json::json!({"startMinimized": true}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_flags_saved_together_are_all_kept() {
        let dir = scratch("startup-together");
        let path = std::sync::Arc::new(dir.join("startup.json"));
        let savers: Vec<_> = (0..8)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for k in 0..4 {
                        write_startup_flag_at(&path, &format!("flag{n}-{k}"), true).unwrap();
                    }
                })
            })
            .collect();
        for saver in savers {
            saver.join().unwrap();
        }
        let saved = startup(&path);
        for n in 0..8 {
            for k in 0..4 {
                assert_eq!(saved[format!("flag{n}-{k}")], serde_json::json!(true), "flag{n}-{k}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_launch_applies_the_startup_flags_the_record_holds() {
        let dir = scratch("startup-load");
        let path = dir.join("startup.json");
        let unreadable = UnreadableRecords::new();

        // No record is a first run.
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );

        let both = br#"{"startMinimized":true,"restoreWindowsOnLaunch":true}"#;
        std::fs::write(&path, both).unwrap();
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig {
                start_minimized: true,
                restore_windows_on_launch: true,
            }
        );
        std::fs::write(&path, br#"{"startMinimized":true}"#).unwrap();
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig {
                start_minimized: true,
                restore_windows_on_launch: false,
            }
        );
        std::fs::write(&path, br#"{"restoreWindowsOnLaunch":true}"#).unwrap();
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig {
                start_minimized: false,
                restore_windows_on_launch: true,
            }
        );

        // A flag of the wrong type reads as off; the object around it is still
        // the user's record.
        let mistyped = br#"{"startMinimized":"yes","restoreWindowsOnLaunch":true}"#;
        std::fs::write(&path, mistyped).unwrap();
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig {
                start_minimized: false,
                restore_windows_on_launch: true,
            }
        );

        assert!(unreadable.take().is_empty());
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_launch_sets_an_unparseable_startup_config_aside_and_reports_it_once() {
        let dir = scratch("startup-load-aside");
        let path = dir.join("startup.json");
        let unreadable = UnreadableRecords::new();
        let torn = b"{\"restoreWindowsOnLaunch\":tr";
        std::fs::write(&path, torn).unwrap();

        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );

        let aside = dir.join("startup.json.unreadable");
        assert_eq!(std::fs::read(&aside).unwrap(), torn);
        assert!(!path.exists());
        assert_eq!(
            unreadable.take(),
            vec![UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: Some(aside.to_string_lossy().into_owned()),
            }]
        );

        // The next launch finds no record: a first run, with nothing to report.
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );
        assert!(unreadable.take().is_empty());

        // JSON that is not an object holds no flags either, and gets the next
        // free name.
        std::fs::write(&path, b"[true]").unwrap();
        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );
        let second = dir.join("startup.json.unreadable-2");
        assert_eq!(std::fs::read(&second).unwrap(), b"[true]");
        assert_eq!(
            unreadable.take(),
            vec![UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: Some(second.to_string_lossy().into_owned()),
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_startup_config_that_cannot_be_read_is_reported_and_left_in_place() {
        let dir = scratch("startup-load-unreadable");
        let path = dir.join("startup.json");
        std::fs::create_dir(&path).unwrap();
        let unreadable = UnreadableRecords::new();

        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );

        assert!(path.is_dir());
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        assert_eq!(
            unreadable.take(),
            vec![UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: None,
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A holder that shares only deletion refuses the read but not a rename:
    /// the bytes may be sound, so the launch must not move them.
    #[cfg(windows)]
    #[test]
    fn a_startup_config_held_from_reading_is_reported_and_not_moved() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("startup-load-held");
        let path = dir.join("startup.json");
        std::fs::write(&path, b"{\"startMinimized\":true}").unwrap();
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(4) // FILE_SHARE_DELETE
            .open(&path)
            .unwrap();
        let unreadable = UnreadableRecords::new();

        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );

        drop(holder);
        assert_eq!(startup(&path), serde_json::json!({"startMinimized": true}));
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        assert_eq!(
            unreadable.take(),
            vec![UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: None,
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A holder that shares reading but not deletion lets the record be read
    /// and refuses the rename that would set it aside.
    #[cfg(windows)]
    #[test]
    fn a_startup_config_that_cannot_be_set_aside_is_reported_where_it_stands() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("startup-load-pinned");
        let path = dir.join("startup.json");
        std::fs::write(&path, b"{\"startMin").unwrap();
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(&path)
            .unwrap();
        let unreadable = UnreadableRecords::new();

        assert_eq!(
            load_startup_config_at(&path, &unreadable),
            StartupConfig::default()
        );

        drop(holder);
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"startMin");
        assert_eq!(listing(&dir), ["startup.json".to_string()].into());
        assert_eq!(
            unreadable.take(),
            vec![UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: None,
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_records_are_taken_once_in_the_order_found() {
        let unreadable = UnreadableRecords::new();
        assert!(unreadable.take().is_empty());
        let startup = UnreadableRecord {
            record: LaunchRecord::Startup,
            kept_as: None,
        };
        let session = UnreadableRecord {
            record: LaunchRecord::Session,
            kept_as: Some("C:\\data\\session.json.unreadable".to_string()),
        };
        unreadable.push(startup.clone());
        unreadable.push(session.clone());

        assert_eq!(unreadable.take(), vec![startup, session]);
        // A second window asking later reports nothing the first one showed.
        assert!(unreadable.take().is_empty());
    }

    #[test]
    fn an_unreadable_record_crosses_the_wire_in_the_shape_the_renderer_reads() {
        let records = vec![
            UnreadableRecord {
                record: LaunchRecord::Session,
                kept_as: Some("C:\\data\\session.json.unreadable".to_string()),
            },
            UnreadableRecord {
                record: LaunchRecord::Startup,
                kept_as: None,
            },
        ];
        assert_eq!(
            serde_json::to_value(&records).unwrap(),
            serde_json::json!([
                {"record": "session", "keptAs": "C:\\data\\session.json.unreadable"},
                {"record": "startup", "keptAs": null},
            ])
        );
    }

    #[tokio::test]
    async fn an_export_replaces_the_chosen_file_whole() {
        let dir = scratch("export-replace");
        let report = dir.join("report.html");
        let profile = dir.join("profile.json");
        let action = dir.join("action.json");
        for path in [&report, &profile, &action] {
            std::fs::write(path, b"the previous export").unwrap();
        }
        let path = |p: &Path| p.to_string_lossy().to_string();
        write_report_file(path(&report), "<p>report</p>".into()).await.unwrap();
        write_profile_file(path(&profile), "{\"profile\":1}".into()).await.unwrap();
        write_action_file(path(&action), "{\"steps\":[]}".into()).await.unwrap();
        assert_eq!(std::fs::read(&report).unwrap(), b"<p>report</p>");
        assert_eq!(std::fs::read(&profile).unwrap(), b"{\"profile\":1}");
        assert_eq!(std::fs::read(&action).unwrap(), b"{\"steps\":[]}");
        assert_eq!(
            listing(&dir),
            ["action.json", "profile.json", "report.html"].map(String::from).into()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_working_copy_lands_in_a_folder_named_for_this_process() {
        let root = scratch("working-copy");
        let source = root.join("source").join("Sample File.pdf");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"%PDF-1.7 source").unwrap();
        let tree = root.join("tree");

        let working =
            std::path::PathBuf::from(working_copy_in(&tree, &source.to_string_lossy()).unwrap());

        assert_eq!(std::fs::read(&working).unwrap(), b"%PDF-1.7 source");
        assert_eq!(working.file_name().unwrap(), "Sample File.pdf");
        let folder = working.parent().unwrap();
        assert_eq!(folder.parent().unwrap(), tree);
        let name = folder.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            crate::scratch::working_folder_owner(name),
            Some(std::process::id())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_working_copy_leaves_no_private_folder_or_partial_file() {
        let root = scratch("working-copy-failed");
        let tree = root.join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        let missing = tree.join("missing.pdf");

        assert!(working_copy_in(&tree, &missing.to_string_lossy()).is_err());
        assert_eq!(std::fs::read_dir(&tree).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder that lets the user change an existing file but not create one:
    /// each export and a Save of a document refuse and leave the file whole.
    #[cfg(windows)]
    #[tokio::test]
    async fn exports_refuse_untouched_where_the_folder_refuses_a_new_file() {
        let root = scratch("export-create-denied");
        let dir = root.join("shared");
        std::fs::create_dir_all(&dir).unwrap();
        let report = dir.join("report.html");
        let profile = dir.join("profile.json");
        let action = dir.join("action.json");
        let document = dir.join("document.pdf");
        let earlier = b"the previous export, longer than the new one";
        for path in [&report, &profile, &action] {
            std::fs::write(path, earlier).unwrap();
        }
        std::fs::write(&document, b"%PDF-1.7 the saved document").unwrap();
        let working = root.join("working.pdf");
        std::fs::write(&working, b"%PDF-1.7 edited").unwrap();
        let path = |p: &Path| p.to_string_lossy().to_string();
        let identity = crate::staging::file_id;
        let ids = [&report, &profile, &action, &document].map(|p| identity(p));

        {
            let _denied = crate::staging::Denied::create(
                &dir,
                &[&report, &profile, &action, &document],
            );
            let refusals = [
                write_report_file(path(&report), "<p>report</p>".into()).await.unwrap_err(),
                write_profile_file(path(&profile), "{\"profile\":1}".into()).await.unwrap_err(),
                write_action_file(path(&action), "{\"steps\":[]}".into()).await.unwrap_err(),
                save_as(path(&working), path(&document)).await.unwrap_err(),
            ];
            for refused in refusals {
                assert!(refused.contains("replaced safely"), "{refused}");
            }
        }

        for path in [&report, &profile, &action] {
            assert_eq!(std::fs::read(path).unwrap(), earlier);
        }
        assert_eq!(std::fs::read(&document).unwrap(), b"%PDF-1.7 the saved document");
        assert_eq!([&report, &profile, &action, &document].map(|p| identity(p)), ids);
        assert_eq!(
            listing(&dir),
            ["action.json", "document.pdf", "profile.json", "report.html"]
                .map(String::from)
                .into()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_mirror_copy_replaces_a_read_only_copy_and_leaves_no_stage() {
        let dir = scratch("mirror-copy");
        let source = dir.join("in").join("scan.pdf");
        let mirror = dir.join("out").join("nested").join("scan.pdf");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"%PDF-1.7 run one").unwrap();
        let path = |p: &Path| p.to_string_lossy().to_string();

        copy_file_creating_dirs_at(path(&source), path(&mirror)).unwrap();
        assert_eq!(std::fs::read(&mirror).unwrap(), b"%PDF-1.7 run one");
        let mut permissions = std::fs::metadata(&mirror).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&mirror, permissions).unwrap();

        std::fs::write(&source, b"%PDF-1.7 run two, longer").unwrap();
        copy_file_creating_dirs_at(path(&source), path(&mirror)).unwrap();
        assert_eq!(std::fs::read(&mirror).unwrap(), b"%PDF-1.7 run two, longer");
        assert_eq!(listing(mirror.parent().unwrap()), ["scan.pdf".to_string()].into());

        assert!(copy_file_creating_dirs_at(path(&source), path(&source)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_move_takes_a_free_name_and_never_replaces_a_moved_original() {
        let dir = scratch("move-free");
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        std::fs::write(moved.join("a.pdf"), b"moved earlier").unwrap();
        let source = dir.join("a.pdf");
        std::fs::write(&source, b"moved now").unwrap();
        let path = |p: &Path| p.to_string_lossy().to_string();

        let landed = move_file_creating_dirs_at(path(&source), path(&moved.join("a.pdf")))
            .unwrap();
        assert_eq!(landed, path(&moved.join("a (2).pdf")));
        assert_eq!(std::fs::read(moved.join("a.pdf")).unwrap(), b"moved earlier");
        assert_eq!(std::fs::read(moved.join("a (2).pdf")).unwrap(), b"moved now");
        assert!(!source.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lines_appended_together_never_interleave() {
        let dir = scratch("operation-log");
        let log = std::sync::Arc::new(dir.join("operations.log"));
        let appenders: Vec<_> = (0..8)
            .map(|n| {
                let log = log.clone();
                std::thread::spawn(move || {
                    let line = format!("{n}:{}", "x".repeat(4096));
                    for _ in 0..50 {
                        append_line_at(&log, &line).unwrap();
                    }
                })
            })
            .collect();
        for appender in appenders {
            appender.join().unwrap();
        }
        let text = std::fs::read_to_string(&*log).unwrap();
        let body = "x".repeat(4096);
        let mut counts = [0usize; 8];
        for line in text.lines() {
            let (n, rest) = line.split_once(':').expect("a whole line");
            assert_eq!(rest, body, "a line holds exactly one append");
            counts[n.parse::<usize>().unwrap()] += 1;
        }
        assert_eq!(counts, [50; 8]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A process id that no running process holds while the returned child is
    /// alive: the child has exited, and its handle keeps the id from reuse.
    #[cfg(windows)]
    fn stopped_process() -> (std::process::Child, u32) {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let pid = child.id();
        (child, pid)
    }

    #[cfg(windows)]
    #[test]
    fn a_run_log_lands_whole_and_takes_the_log_stages_stopped_writers_left() {
        let dir = scratch("log-stages");
        let (_child, dead) = stopped_process();
        let own = std::process::id();
        let dead_stage = crate::staging::stage_path(
            Path::new("batch-ocr-2026-01-02_030405.log"),
            dead,
        )
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
        let own_stage = crate::staging::stage_path(
            Path::new("batch-ocr-2026-01-02_030406.log"),
            own,
        )
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
        let names = [
            dead_stage.clone(),
            own_stage,
            format!("notes.txt.{dead}.tmp"),
            "batch-ocr-2026-01-02_030405.log".to_string(),
        ];
        for name in &names {
            std::fs::write(dir.join(name), b"log").unwrap();
        }

        let written = write_batch_log_at(&dir, "action-run-2026-01-02_030407.log", "whole log")
            .unwrap();

        assert_eq!(std::fs::read(&written).unwrap(), b"whole log");
        let mut kept: std::collections::BTreeSet<String> = names.into_iter().collect();
        kept.remove(&dead_stage);
        kept.insert("action-run-2026-01-02_030407.log".to_string());
        assert_eq!(listing(&dir), kept);
        assert_eq!(
            reclaim_batch_log_stages(&dir, own, crate::staging::process_running),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each save goes through a staged writer, which is also what reclaims the
    /// stage a writer killed mid-save left beside the file.
    #[cfg(windows)]
    #[tokio::test]
    async fn every_rewritten_file_lands_through_a_staged_writer() {
        let dir = scratch("staged-wiring");
        let (_child, dead) = stopped_process();
        let path = |p: &Path| p.to_string_lossy().to_string();

        let startup_json = dir.join("startup.json");
        let source = dir.join("scan.pdf");
        std::fs::write(&source, b"%PDF-1.7").unwrap();
        let mirror = dir.join("mirror").join("scan.pdf");
        let [report, profile, action] = ["report.txt", "profile.json", "action.json"]
            .map(|name| dir.join(name.replace('.', "-")).join(name));
        let mut orphans = vec![
            crate::staging::stage_path(&startup_json, dead),
            crate::staging::stage_path(&mirror, dead),
        ];
        for export in [&report, &profile, &action] {
            orphans.push(
                export
                    .parent()
                    .unwrap()
                    .join(format!("document-stage-{dead}-abc123.pdf")),
            );
        }
        for orphan in &orphans {
            std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
            std::fs::write(orphan, b"a killed writer's stage").unwrap();
        }

        write_startup_flag_at(&startup_json, "startMinimized", true).unwrap();
        copy_file_creating_dirs_at(path(&source), path(&mirror)).unwrap();
        write_report_file(path(&report), "report".into()).await.unwrap();
        write_profile_file(path(&profile), "{}".into()).await.unwrap();
        write_action_file(path(&action), "{}".into()).await.unwrap();

        for orphan in &orphans {
            assert!(!orphan.exists(), "{}", orphan.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
