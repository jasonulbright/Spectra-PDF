//! Window identity, per-window backdrop, document ownership and inbound-open
//! routing.
//!
//! Two facts shape everything here. `Emitter::emit` addresses every target in
//! the process, so a payload meant for one renderer reaches all of them unless
//! it goes out through `emit_to`. And a second renderer is a second module
//! scope: every JavaScript-side singleton (id counters, lock maps, generation
//! counters) exists once per window, so a guarantee that has to hold app-wide
//! lives in managed state on this side of the boundary.

use std::collections::{HashMap, HashSet};
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

#[cfg(windows)]
static UPDATE_TRIAL_CONFIRMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
struct UpdateTrialConfirmGuard(bool);

#[cfg(windows)]
impl Drop for UpdateTrialConfirmGuard {
    fn drop(&mut self) {
        if !self.0 { UPDATE_TRIAL_CONFIRMING.store(false, Ordering::Release); }
    }
}

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

pub const MAIN_LABEL: &str = "main";
const DOC_LABEL_PREFIX: &str = "doc-";

/// A workspace window, as opposed to the transient page-capture window: only
/// these host a renderer that answers close, open and claim messages.
pub fn is_app_window(label: &str) -> bool {
    label == MAIN_LABEL || label.starts_with(DOC_LABEL_PREFIX)
}

/// Every live workspace window's label, sorted so callers get a stable order.
pub fn app_window_labels(app: &AppHandle) -> Vec<String> {
    let mut labels: Vec<String> = app
        .webview_windows()
        .into_keys()
        .filter(|l| is_app_window(l))
        .collect();
    labels.sort();
    labels
}

pub fn app_window_count(app: &AppHandle) -> usize {
    app.webview_windows()
        .keys()
        .filter(|l| is_app_window(l))
        .count()
}

// ── Backdrop, per label ───────────────────────────────────────────────────

/// Which backdrop each window was created with ("mica" or "none").
///
/// Per label rather than per app: `apply_mica` can succeed for one window and
/// fail for another, and a window told the other one's verdict styles
/// translucent chrome over a material DWM never painted. An unknown label
/// reads "none", which is the opaque presentation the fallback is designed
/// around.
pub struct BackdropState(Mutex<HashMap<String, &'static str>>);

impl BackdropState {
    pub fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    pub fn record(&self, label: &str, backdrop: &'static str) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(label.to_string(), backdrop);
        }
    }

    pub fn get(&self, label: &str) -> &'static str {
        self.0
            .lock()
            .ok()
            .and_then(|m| m.get(label).copied())
            .unwrap_or("none")
    }

    pub fn forget(&self, label: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(label);
        }
    }
}

impl Default for BackdropState {
    fn default() -> Self {
        Self::new()
    }
}

// ── First paint, per label ────────────────────────────────────────────────

/// How long a window waits for its renderer's first paint before it is shown
/// anyway. A renderer that never signals must still produce a window.
pub const FIRST_PAINT_FALLBACK_MS: u64 = 4000;

/// What a show request resolved to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShowDecision {
    /// The renderer has already painted; show immediately.
    Now,
    /// Recorded, and this caller owns the fallback deadline.
    Armed,
    /// Recorded onto a request that is already waiting.
    Pending,
}

/// Whether each window's renderer has painted, and what is waiting on it.
///
/// Workspace windows are transparent at creation (the backdrop design), so a
/// window shown before its renderer has painted composites the desktop through
/// an empty client area — the malformed launch frame. Every path that would
/// show a window therefore asks here first: before first paint the intent is
/// recorded and the show happens once, on the ready signal or on the fallback
/// deadline, whichever comes first.
///
/// Readiness is sticky. A window hidden to the tray and brought back has a
/// renderer that painted long ago, and must not wait for a second signal that
/// will never come.
#[derive(Default)]
pub struct ShowGate {
    inner: Mutex<ShowGateInner>,
}

#[derive(Default)]
struct ShowGateInner {
    ready: std::collections::HashSet<String>,
    /// Label → whether the pending show should also raise the window.
    pending: HashMap<String, bool>,
}

impl ShowGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask to show a window. `focus` requests that it also be raised; a raise
    /// asked for by any caller sticks to the pending show.
    pub fn request(&self, label: &str, focus: bool) -> ShowDecision {
        let Ok(mut inner) = self.inner.lock() else {
            return ShowDecision::Now;
        };
        if inner.ready.contains(label) {
            return ShowDecision::Now;
        }
        match inner.pending.get_mut(label) {
            Some(pending) => {
                *pending |= focus;
                ShowDecision::Pending
            }
            None => {
                inner.pending.insert(label.to_string(), focus);
                ShowDecision::Armed
            }
        }
    }

    /// Record the renderer's first paint. Returns the show that was waiting on
    /// it, if any.
    pub fn mark_ready(&self, label: &str) -> Option<bool> {
        let mut inner = self.inner.lock().ok()?;
        inner.ready.insert(label.to_string());
        inner.pending.remove(label)
    }

    /// The fallback deadline expired: take the waiting show, if it is still
    /// waiting. Readiness is NOT recorded — the renderer may still paint and
    /// its signal is still the truth about this window.
    pub fn expire(&self, label: &str) -> Option<bool> {
        self.inner.lock().ok()?.pending.remove(label)
    }

    pub fn forget(&self, label: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.ready.remove(label);
            inner.pending.remove(label);
        }
    }
}

/// How long one window must wait between placement repairs.
///
/// A repair changes the viewport, which is itself a resize the renderer
/// reports — so a repair that does not fix the disagreement would ask for
/// another one forever. This bounds that to a slow retry instead of a spin,
/// and is long enough that the reports caused by a repair land after it.
pub const COMPOSE_REPAIR_COOLDOWN_MS: u64 = 500;

/// When each window last had its webview placement repaired.
#[derive(Default)]
pub struct ComposeGate {
    inner: Mutex<HashMap<String, std::time::Instant>>,
}

impl ComposeGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// May this window be repaired now? Records the attempt when it may.
    pub fn may_repair(&self, label: &str) -> bool {
        self.may_repair_at(label, std::time::Instant::now())
    }

    pub fn may_repair_at(&self, label: &str, now: std::time::Instant) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        let cooling = inner.get(label).is_some_and(|last| {
            now.duration_since(*last) < std::time::Duration::from_millis(COMPOSE_REPAIR_COOLDOWN_MS)
        });
        if cooling {
            return false;
        }
        inner.insert(label.to_string(), now);
        true
    }

    pub fn forget(&self, label: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.remove(label);
        }
    }
}

/// Show a window as soon as its renderer has painted — now, if it already has.
///
/// This is the only way a workspace window becomes visible. Calling
/// `Window::show` directly re-opens the malformed-first-frame defect.
pub fn show_when_ready(app: &AppHandle, label: &str, focus: bool) {
    match app.state::<ShowGate>().request(label, focus) {
        ShowDecision::Now => show_now(app, label, focus),
        ShowDecision::Pending => {}
        ShowDecision::Armed => {
            let app = app.clone();
            let label = label.to_string();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(FIRST_PAINT_FALLBACK_MS));
                if let Some(focus) = app.state::<ShowGate>().expire(&label) {
                    show_now(&app, &label, focus);
                }
            });
        }
    }
}

fn show_now(app: &AppHandle, label: &str, focus: bool) {
    if let Some(window) = app.get_webview_window(label) {
        settle_webview_bounds(&window);
        let _ = window.show();
        if focus {
            let _ = window.set_focus();
        }
    }
}

/// Write the webview's rectangle: the whole client area, at its origin.
fn write_webview_bounds(window: &tauri::WebviewWindow, size: tauri::PhysicalSize<u32>) {
    // The rectangle belongs to the WEBVIEW, not to the window that hosts it —
    // `WebviewWindow` carries both and does not forward these.
    let webview: &tauri::webview::Webview<tauri::Wry> = window.as_ref();
    let _ = webview.set_bounds(tauri::Rect {
        position: tauri::PhysicalPosition::new(0, 0).into(),
        size: size.into(),
    });
}

/// Re-assert that the webview covers the window's client area.
///
/// The webview's rectangle is normally a function of the window: the runtime
/// re-writes it from the window's own resize message. This is the same write,
/// asked for at a point where no resize message is involved — every path that
/// makes a window visible, so a window is never shown carrying a rectangle
/// some earlier write left stale.
///
/// A no-op when the recorded rectangle already matches, which is the ordinary
/// case: an unconditional write costs a re-composite of a webview that was
/// already right.
pub fn settle_webview_bounds(window: &tauri::WebviewWindow) {
    let Ok(client) = window.inner_size() else {
        return;
    };
    if client.width == 0 || client.height == 0 {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let webview: &tauri::webview::Webview<tauri::Wry> = window.as_ref();
    if let Ok(bounds) = webview.bounds() {
        let size = bounds.size.to_physical::<u32>(scale);
        if size.width == client.width && size.height == client.height {
            return;
        }
    }
    write_webview_bounds(window, client);
}

/// Force the webview back onto the client area after something OUTSIDE the
/// window moved it.
///
/// An automation client resizes the webview directly rather than the window
/// that hosts it. The webview is then laid out at the requested size and
/// re-placed at twice the client origin — the shell survives only where it
/// still overlaps the window, as a strip against the far corner — while the
/// recorded rectangle still reads as the client area. So `settle_webview_bounds`
/// cannot see it and re-writing the same rectangle is not a change: the write
/// has to differ from what is recorded before it is applied at all, which is
/// what the intermediate size here is for.
///
/// Costs two composites, so it runs only against a viewport the renderer has
/// reported as disagreeing with the window.
fn repair_webview_placement(window: &tauri::WebviewWindow) {
    let Ok(client) = window.inner_size() else {
        return;
    };
    if client.width == 0 || client.height == 0 {
        return;
    }
    write_webview_bounds(
        window,
        tauri::PhysicalSize::new(client.width.saturating_sub(1).max(1), client.height),
    );
    write_webview_bounds(window, client);
}

// ── Document ownership ────────────────────────────────────────────────────

/// How a window holds a path. A write claim is exclusive against everything;
/// two read claims coexist because an import source is never rewritten
/// through the claim that names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaimMode {
    Write,
    Read,
}

#[derive(Clone, Debug)]
struct Claim {
    label: String,
    mode: ClaimMode,
}

/// The outcome of a claim attempt. Structured rather than an error string:
/// the caller needs the blocking window's label to offer to focus it, and
/// control flow never matches on message text.
#[derive(Clone, Debug, Serialize)]
pub struct ClaimOutcome {
    pub granted: bool,
    pub owner: String,
    /// The folder a run of `owner` is writing, when that run refused the
    /// claim. Empty when a document claim refused it.
    pub folder: String,
}

impl ClaimOutcome {
    fn granted() -> Self {
        Self {
            granted: true,
            owner: String::new(),
            folder: String::new(),
        }
    }

    fn refused(owner: &str) -> Self {
        Self {
            granted: false,
            owner: owner.to_string(),
            folder: String::new(),
        }
    }

    fn refused_by_run(owner: &str, folder: &str) -> Self {
        Self {
            granted: false,
            owner: owner.to_string(),
            folder: folder.to_string(),
        }
    }
}

/// Does one output root contain the other, or name it?
///
/// Existing path prefixes are canonicalized, but output files and directories
/// need not exist yet. The key folds case only on Windows, normalizes separator
/// spelling, and resolves lexical dot segments. The separator test keeps
/// `C:\out2` from reading as a child of `C:\out`.
fn path_comparison_key(path: &str) -> String {
    #[cfg(windows)]
    let path = {
        // The canonical path helper preserves paths that do not exist yet.
        // Collapse lexical dot segments first, then resolve the longest
        // existing prefix so aliases still compare as one path.
        let mut normalized = PathBuf::new();
        for component in Path::new(path).components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    if !normalized.pop() && !normalized.has_root() {
                        normalized.push(component.as_os_str());
                    }
                }
                _ => normalized.push(component.as_os_str()),
            }
        }
        let mut tail = Vec::new();
        let mut current = normalized.clone();
        loop {
            if current.exists() {
                let canonical = crate::commands::canonical_path(&current.to_string_lossy());
                let mut base = PathBuf::from(canonical);
                for part in tail.iter().rev() {
                    base.push(part);
                }
                break base.to_string_lossy().into_owned();
            }
            let Some(name) = current.file_name() else {
                break normalized.to_string_lossy().into_owned();
            };
            tail.push(name.to_os_string());
            if !current.pop() {
                break normalized.to_string_lossy().into_owned();
            }
        }
    };
    #[cfg(not(windows))]
    let path = path.to_string();

    #[cfg(windows)]
    {
        path.replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.replace('\\', "/").trim_end_matches('/').to_string()
    }
}

fn roots_conflict(a: &str, b: &str) -> bool {
    let a = path_comparison_key(a);
    let b = path_comparison_key(b);
    if a == b {
        return true;
    }
    let contains = |outer: &str, inner: &str| {
        inner.len() > outer.len()
            && inner.starts_with(outer)
            && matches!(inner.as_bytes()[outer.len()], b'\\' | b'/')
    };
    contains(&a, &b) || contains(&b, &a)
}

/// Whether an already-held folder root contains a particular output path.
/// Unlike `roots_conflict`, this direction matters: a nested folder lease does
/// not reserve a sibling or its parent.
fn root_contains(root: &str, path: &str) -> bool {
    let root = path_comparison_key(root);
    let path = path_comparison_key(path);
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|suffix| suffix.starts_with('\\') || suffix.starts_with('/'))
}

/// One folder run's hold on every folder it writes.
///
/// Held per run, not per window: a window can have two runs at once, one still
/// finishing after its dialog closed and one just started. A hold shared by the
/// window lets the second run write the first one's tree, and lets the first
/// one's release strip the second of its protection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunClaimKind {
    Folder,
    EngineOutput,
}

#[derive(Clone, Debug)]
struct RunClaim {
    token: u64,
    label: String,
    roots: Vec<String>,
    kind: RunClaimKind,
    // Private scratch writes still need an in-process output reservation so a
    // document cannot open bytes mid-write, but they do not participate in
    // machine-wide folder ownership.
    _lease: Option<std::sync::Arc<crate::folder_claims::FolderLease>>,
}

#[derive(Debug, Default)]
struct RunClaims {
    /// Never reused, so a late release of a finished run cannot land on a run
    /// that started after it.
    last_token: u64,
    held: Vec<RunClaim>,
}

/// An engine output remains reserved until its routed response is retired.
/// Moving this value into `EngineRouter::Route` makes cancellation, window
/// destruction, and engine failure release the same claim through Drop.
#[derive(Debug)]
pub(crate) struct EngineOutputReservation {
    runs: std::sync::Arc<Mutex<RunClaims>>,
    token: u64,
    label: String,
}

impl Drop for EngineOutputReservation {
    fn drop(&mut self) {
        let mut runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
        runs.held
            .retain(|run| !(run.token == self.token && run.label == self.label));
    }
}

/// The outcome of claiming the folders one run writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunClaimOutcome {
    pub granted: bool,
    /// The window whose run holds a conflicting folder. Empty when granted.
    pub owner: String,
    /// The conflicting run belongs to the window that asked.
    pub same_window: bool,
    /// The requested folder that conflicts. Empty when granted.
    pub folder: String,
    /// The open document inside `folder` that refused the run. Empty when a
    /// run, not a document, refused it.
    pub document: String,
    /// The key `release_run` takes. `None` when refused.
    pub token: Option<u64>,
}

/// Which paths each window holds, and which output folders each folder run
/// holds.
///
/// This is the one piece of authoritative state that moves to this side of
/// the boundary. A renderer-side map cannot express it: a second renderer is
/// a fresh module scope with an empty map, and a hung or crashed renderer
/// would wedge a path for the rest of the session — release is driven from
/// the window's own destruction instead.
pub struct ClaimState {
    by_path: Mutex<HashMap<String, Vec<Claim>>>,
    // Alias detection requires filesystem identity reads, so it cannot safely
    // hold `by_path` while running. Serialize the identity check and claim as
    // one operation instead; otherwise two hard-link spellings can both pass
    // the check before either is inserted.
    identity_claim: Mutex<()>,
    runs: std::sync::Arc<Mutex<RunClaims>>,
    folder_registry: Option<std::path::PathBuf>,
    #[cfg(test)]
    test_registry: Option<tempfile::TempDir>,
}

impl ClaimState {
    pub fn new() -> Self {
        Self {
            by_path: Mutex::new(HashMap::new()),
            identity_claim: Mutex::new(()),
            runs: std::sync::Arc::new(Mutex::new(RunClaims::default())),
            folder_registry: None,
            #[cfg(test)]
            test_registry: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_registry(folder_registry: std::path::PathBuf) -> Self {
        Self {
            by_path: Mutex::new(HashMap::new()),
            identity_claim: Mutex::new(()),
            runs: std::sync::Arc::new(Mutex::new(RunClaims::default())),
            folder_registry: Some(folder_registry),
            test_registry: None,
        }
    }

    pub fn claim(&self, path: &str, label: &str, mode: ClaimMode) -> ClaimOutcome {
        // Lock order: `runs` before `by_path`, as in `claim_roots`. A document
        // opened inside a folder a run is writing would hold bytes the run is
        // about to replace, and its next save would write them back.
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if mode == ClaimMode::Write {
            let writing = runs.held.iter().find_map(|run| {
                run.roots
                    .iter()
                    .find(|root| roots_conflict(root, path))
                    .map(|root| (run.label.clone(), root.clone()))
            });
            if let Some((owner, folder)) = writing {
                return ClaimOutcome::refused_by_run(&owner, &folder);
            }
        }
        let mut map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Read before `entry`: an `or_default` on the refusal path would leave
        // an empty holder list behind for a path nobody holds.
        if let Some(holders) = map.get(path) {
            let blocker = holders.iter().find(|c| {
                c.label != label && (mode == ClaimMode::Write || c.mode == ClaimMode::Write)
            });
            if let Some(blocker) = blocker {
                return ClaimOutcome::refused(&blocker.label);
            }
        }
        let holders = map.entry(path.to_string()).or_default();
        match holders.iter_mut().find(|c| c.label == label) {
            // Re-claiming is idempotent per window: the open funnel runs for a
            // file this window already holds, and a read claim upgrades when
            // that source is opened. Downgrading a closed import source is an
            // explicit operation so an ordinary import cannot weaken a live tab.
            Some(held) => {
                if mode == ClaimMode::Write {
                    held.mode = ClaimMode::Write;
                }
            }
            None => holders.push(Claim {
                label: label.to_string(),
                mode,
            }),
        }
        ClaimOutcome::granted()
    }

    /// Hand a path from one window to another without it ever being unowned.
    ///
    /// Release-then-claim has a window in which the path belongs to nobody and
    /// a third window can take it; the tab would then arrive at a window that
    /// cannot open it, having already left the one that could. The swap
    /// happens under the same mutex `claim` and `release` take, and the entry
    /// is edited in place rather than removed and re-inserted.
    ///
    /// Refused unless `from` holds the path exclusively for writing: a second
    /// holder of any kind means someone else's pending pages address positions
    /// in this file, and a sole read holder never owned it exclusively in the
    /// first place. A refusal names the holder the caller lost to.
    pub fn transfer(&self, path: &str, from: &str, to: &str) -> ClaimOutcome {
        // Failing closed, unlike `claim`: a granted transfer that did not
        // happen closes the tab in a window that still owns the path.
        let Ok(mut map) = self.by_path.lock() else {
            return ClaimOutcome::refused("");
        };
        let Some(holders) = map.get_mut(path) else {
            return ClaimOutcome::refused("");
        };
        let exclusive =
            holders.len() == 1 && holders[0].label == from && holders[0].mode == ClaimMode::Write;
        if !exclusive {
            let blocker = holders
                .iter()
                .find(|c| c.label != from)
                .or_else(|| holders.first())
                .map(|c| c.label.as_str())
                .unwrap_or("");
            return ClaimOutcome::refused(blocker);
        }
        holders[0].label = to.to_string();
        ClaimOutcome::granted()
    }

    pub fn release(&self, path: &str, label: &str) {
        let mut map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(holders) = map.get_mut(path) {
            holders.retain(|c| c.label != label);
            if holders.is_empty() {
                map.remove(path);
            }
        }
    }

    pub fn downgrade_document_to_read(&self, path: &str, label: &str) -> ClaimOutcome {
        let _identity_claim = self
            .identity_claim
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(held) = map
            .get_mut(path)
            .and_then(|holders| holders.iter_mut().find(|claim| claim.label == label))
        {
            held.mode = ClaimMode::Read;
        }
        ClaimOutcome::granted()
    }

    /// Register a web origin only while this window owns the document path.
    /// The claim lock remains held until the origin is stored, so a concurrent
    /// close cannot leave behind an origin for a path no window owns.
    fn set_web_origin(&self, origins: &WebOrigins, path: &str, label: &str, url: &str) {
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let held = map.get(path).is_some_and(|holders| {
            holders
                .iter()
                .any(|claim| claim.label == label && claim.mode == ClaimMode::Write)
        });
        if held {
            origins.set(path, url);
        }
    }

    /// Forget a downloaded origin when its final read or write claim leaves.
    fn forget_web_origin_if_unclaimed(&self, origins: &WebOrigins, path: &str) {
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !map.contains_key(path) {
            origins.forget(path);
        }
    }

    /// Remove any origins whose document claims ended with this window.
    fn prune_web_origins(&self, origins: &WebOrigins) {
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        origins.retain_paths(map.keys());
    }

    /// Which window a path belongs to. A write holder answers first — it is
    /// the window an inbound open must be routed to.
    pub fn owner(&self, path: &str) -> Option<String> {
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let holders = map.get(path)?;
        holders
            .iter()
            .find(|c| c.mode == ClaimMode::Write)
            .or_else(|| holders.first())
            .map(|c| c.label.clone())
    }

    /// The claimed spelling of the file `path` names, when that file is claimed
    /// under a different spelling.
    ///
    /// Canonical strings still differ for one file across hard links and for a
    /// local file reached through a loopback share, so string keys alone let
    /// one file be open twice. The lock is not held across the identity reads.
    pub fn claimed_alias(&self, path: &str) -> Option<String> {
        let keys: Vec<String> = {
            let map = self
                .by_path
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if map.contains_key(path) {
                return None;
            }
            map.keys().cloned().collect()
        };
        keys.into_iter()
            .find(|key| same_file::is_same_file(key, path).unwrap_or(false))
    }

    /// Claim a document path without letting concurrent hard-link spellings
    /// acquire separate write owners. The identity check runs outside the map
    /// lock, under a dedicated gate shared by all document-claim requests.
    pub fn claim_document(&self, path: &str, label: &str, mode: ClaimMode) -> ClaimOutcome {
        self.claim_document_after_identity_scan(path, label, mode, || {})
    }

    fn claim_document_after_identity_scan(
        &self,
        path: &str,
        label: &str,
        mode: ClaimMode,
        after_scan: impl FnOnce(),
    ) -> ClaimOutcome {
        let _identity_claim = self
            .identity_claim
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let alias_owner = self
            .claimed_alias(path)
            .and_then(|alias| self.open_holder(&alias, None));
        after_scan();
        // A second spelling of the same file must not create another edit
        // session, even in this window. The exact claimed path is different:
        // the open funnel uses that idempotent claim to reactivate its tab.
        if let Some(owner) = alias_owner {
            return ClaimOutcome::refused(&owner);
        }
        if let Some(owner) = self.open_holder(path, None).filter(|owner| owner != label) {
            return ClaimOutcome::refused(&owner);
        }
        let output_roots = {
            let runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
            runs.held
                .iter()
                .filter(|run| run.kind == RunClaimKind::EngineOutput)
                .flat_map(|run| run.roots.iter().cloned())
                .collect::<Vec<_>>()
        };
        if let Some(output) = output_roots
            .iter()
            .find(|output| {
                roots_conflict(output, path)
                    || same_file::is_same_file(output, path).unwrap_or(false)
            })
        {
            let owner = self
                .runs
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .held
                .iter()
                .find(|run| run.kind == RunClaimKind::EngineOutput && run.roots.contains(output))
                .map(|run| run.label.clone())
                .unwrap_or_default();
            return ClaimOutcome::refused(&owner);
        }
        self.claim(path, label, mode)
    }

    /// The window with `path` open as a document, unless `path` is `own`.
    ///
    /// Read holders are not counted: a read claim is an import source whose
    /// bytes are already held in memory, so writing over its file changes no
    /// live document.
    pub fn open_holder(&self, path: &str, own: Option<&str>) -> Option<String> {
        if own == Some(path) {
            return None;
        }
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.get(path)?
            .iter()
            .find(|c| c.mode == ClaimMode::Write)
            .map(|c| c.label.clone())
    }

    /// The documents a window has open, in path order.
    ///
    /// Write claims only: a read claim is an import SOURCE, a file whose bytes
    /// were pulled into another document and which was never open in its own
    /// right. Reopening one would put a document on screen the user never
    /// opened.
    pub fn write_claims(&self, label: &str) -> Vec<String> {
        let map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut paths: Vec<String> = map
            .iter()
            .filter(|(_, holders)| {
                holders
                    .iter()
                    .any(|c| c.label == label && c.mode == ClaimMode::Write)
            })
            .map(|(path, _)| path.clone())
            .collect();
        paths.sort();
        paths
    }

    /// Claim every folder one run writes: all of them, or none.
    ///
    /// A folder conflicts with any folder another run holds that names it or
    /// contains it, whichever window that run belongs to. The folders of one
    /// run never conflict with each other.
    pub fn claim_roots(&self, roots: &[String], label: &str) -> Result<RunClaimOutcome, String> {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        self.claim_roots_locked(roots, label, &mut runs, RunClaimKind::Folder, true, None)
    }

    /// Reserve one engine output until its routed response arrives. If the
    /// output is already covered by this window's folder run, that run's lease
    /// is enough; otherwise install a file-root lease that blocks a document
    /// open from passing the write.
    pub(crate) fn claim_engine_output(
        &self,
        path: &str,
        label: &str,
    ) -> Result<EngineOutputReservation, String> {
        let scratch_root = crate::scratch::root().to_string_lossy().into_owned();
        self.claim_engine_output_with_lease_policy(
            path,
            label,
            !root_contains(&scratch_root, path),
        )
    }

    /// Reserve a caller-selected output folder, including one beneath the
    /// app's scratch root. It always needs the full cross-process lease.
    pub(crate) fn claim_engine_output_folder(
        &self,
        path: &str,
        label: &str,
    ) -> Result<EngineOutputReservation, String> {
        self.claim_engine_output_with_lease_policy(path, label, true)
    }

    fn claim_engine_output_with_lease_policy(
        &self,
        path: &str,
        label: &str,
        acquire_folder_lease: bool,
    ) -> Result<EngineOutputReservation, String> {
        let _identity_claim = self
            .identity_claim
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let alias_owner = self
            .claimed_alias(path)
            .and_then(|alias| self.open_holder(&alias, None));
        if let Some(owner) = self.open_holder(path, None).or(alias_owner) {
            return Err(format!(
                "Cannot write the output {path} because it is open in {owner}."
            ));
        }

        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let scratch_root = crate::scratch::root().to_string_lossy().into_owned();
        if runs.held.iter().any(|run| {
            let private_stage_under_held_root = !acquire_folder_lease
                && run._lease.is_some()
                && run
                    .roots
                    .iter()
                    .any(|held| root_contains(held, &scratch_root));
            if private_stage_under_held_root {
                return false;
            }
            run.kind == RunClaimKind::EngineOutput
                && run.roots.iter().any(|held| {
                    roots_conflict(held, path)
                        || same_file::is_same_file(held, path).unwrap_or(false)
                })
        }) {
            return Err(format!(
                "Cannot write the output {path} because another operation is writing it."
            ));
        }

        if acquire_folder_lease {
            if let Some(folder) = runs.held.iter().find(|run| {
                run.kind == RunClaimKind::Folder
                    && run.label == label
                    && run.roots.iter().any(|root| root_contains(root, path))
            }) {
                let lease = folder._lease.clone();
                runs.last_token += 1;
                let token = runs.last_token;
                runs.held.push(RunClaim {
                    token,
                    label: label.to_string(),
                    roots: vec![path.to_string()],
                    kind: RunClaimKind::EngineOutput,
                    _lease: lease,
                });
                return Ok(EngineOutputReservation {
                    runs: self.runs.clone(),
                    token,
                    label: label.to_string(),
                });
            }
        } else {
            runs.last_token += 1;
            let token = runs.last_token;
            runs.held.push(RunClaim {
                token,
                label: label.to_string(),
                roots: vec![path.to_string()],
                kind: RunClaimKind::EngineOutput,
                _lease: None,
            });
            return Ok(EngineOutputReservation {
                runs: self.runs.clone(),
                token,
                label: label.to_string(),
            });
        }

        let outcome = self.claim_roots_locked(
            &[path.to_string()],
            label,
            &mut runs,
            RunClaimKind::EngineOutput,
            true,
            None,
        )?;
        if outcome.granted {
            let token = outcome
                .token
                .expect("a granted output reservation has a token");
            return Ok(EngineOutputReservation {
                runs: self.runs.clone(),
                token,
                label: label.to_string(),
            });
        }
        if !outcome.document.is_empty() {
            return Err(format!(
                "Cannot write the output because {} is open in {}.",
                outcome.document, outcome.owner
            ));
        }
        Err(format!(
            "Cannot write the output; {} is busy.",
            outcome.folder
        ))
    }

    /// Reserve exact output files, and nothing around them: each must be
    /// open nowhere and written by no other operation, and each takes the
    /// cross-process lease a single engine output takes. The folder that holds
    /// them stays open to documents and other writers.
    pub(crate) fn claim_engine_output_files(
        &self,
        paths: &[String],
        label: &str,
    ) -> Result<EngineOutputReservation, String> {
        if paths.is_empty() {
            return Err("An output reservation must name at least one file.".to_string());
        }
        let _identity_claim = self
            .identity_claim
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut seen = HashSet::new();
        for path in paths {
            if !seen.insert(path_comparison_key(path)) {
                return Err(format!("Output {path} was listed more than once."));
            }
            let alias_owner = self
                .claimed_alias(path)
                .and_then(|alias| self.open_holder(&alias, None));
            if let Some(owner) = self.open_holder(path, None).or(alias_owner) {
                return Err(format!(
                    "Cannot write the output {path} because it is open in {owner}."
                ));
            }
        }
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if runs.held.iter().any(|run| {
            run.kind == RunClaimKind::EngineOutput
                && run.roots.iter().any(|held| {
                    paths.iter().any(|path| {
                        roots_conflict(held, path) || same_file::is_same_file(held, path).unwrap_or(false)
                    })
                })
        }) {
            return Err("Cannot write the output because another operation is writing it.".to_string());
        }
        let outcome = self.claim_roots_locked(
            paths,
            label,
            &mut runs,
            RunClaimKind::EngineOutput,
            true,
            None,
        )?;
        if outcome.granted {
            let token = outcome
                .token
                .expect("a granted output reservation has a token");
            return Ok(EngineOutputReservation {
                runs: self.runs.clone(),
                token,
                label: label.to_string(),
            });
        }
        if !outcome.document.is_empty() {
            return Err(format!(
                "Cannot write the output because {} is open in {}.",
                outcome.document, outcome.owner
            ));
        }
        Err(format!("Cannot write the output; {} is busy.", outcome.folder))
    }

    /// Reserve a folder split while allowing unrelated documents to remain
    /// open inside it. The selected folder still blocks new opens and other
    /// folder operations; exact output roots catch open-document and hard-link
    /// collisions without refusing the split source merely because it shares
    /// the destination folder.
    pub(crate) fn claim_engine_output_split(
        &self,
        folder: &str,
        output_paths: &[String],
        label: &str,
    ) -> Result<EngineOutputReservation, String> {
        if output_paths.is_empty() {
            return Err("A folder split must reserve at least one output file.".to_string());
        }
        let _identity_claim = self
            .identity_claim
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut roots = vec![folder.to_string()];
        let mut seen = HashSet::new();
        for path in output_paths {
            if !root_contains(folder, path) {
                return Err(format!(
                    "Split output {path} is outside its selected folder."
                ));
            }
            if !seen.insert(path_comparison_key(path)) {
                return Err(format!("Split output {path} was listed more than once."));
            }
            roots.push(path.clone());
        }

        let lease_roots = [folder.to_string()];
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        // Keep `runs` locked across the open-file check and reservation. The
        // tab-handoff path can call `claim` directly, so the identity mutex
        // alone would leave a check-to-reserve gap for that producer.
        for path in output_paths {
            let alias_owner = self
                .claimed_alias(path)
                .and_then(|alias| self.open_holder(&alias, None));
            if let Some(owner) = self.open_holder(path, None).or(alias_owner) {
                return Err(format!(
                    "Cannot write the output {path} because it is open in {owner}."
                ));
            }
        }
        let outcome = self.claim_roots_locked(
            &roots,
            label,
            &mut runs,
            RunClaimKind::EngineOutput,
            false,
            Some(&lease_roots),
        )?;
        if !outcome.granted {
            return Err(format!(
                "Cannot write the output folder; {} is busy.",
                outcome.folder
            ));
        }
        let token = outcome
            .token
            .expect("a granted split reservation has a token");
        Ok(EngineOutputReservation {
            runs: self.runs.clone(),
            token,
            label: label.to_string(),
        })
    }

    fn claim_roots_locked(
        &self,
        roots: &[String],
        label: &str,
        runs: &mut RunClaims,
        kind: RunClaimKind,
        check_open_documents: bool,
        lease_roots: Option<&[String]>,
    ) -> Result<RunClaimOutcome, String> {
        // An empty value carries no root. Keep separator-only roots: on Unix,
        // `/` is the filesystem root, and on Windows a volume root is valid.
        let roots: Vec<String> = roots
            .iter()
            .filter(|root| !root.is_empty())
            .cloned()
            .collect();
        for wanted in &roots {
            let holder = runs
                .held
                .iter()
                .find(|run| {
                    run._lease.is_some()
                        && run.roots.iter().any(|held| roots_conflict(held, wanted))
                });
            if let Some(holder) = holder {
                return Ok(RunClaimOutcome {
                    granted: false,
                    owner: holder.label.clone(),
                    same_window: holder.label == label,
                    folder: wanted.clone(),
                    document: String::new(),
                    token: None,
                });
            }
        }
        // A run writing over an open document leaves that document's working
        // copy holding the old bytes, and its next save writes them back.
        if check_open_documents {
            let map = self
                .by_path
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for wanted in &roots {
                let open = map.iter().find_map(|(path, holders)| {
                    holders
                        .iter()
                        .find(|c| c.mode == ClaimMode::Write)
                        .filter(|_| roots_conflict(wanted, path))
                        .map(|c| (path.clone(), c.label.clone()))
                });
                if let Some((document, owner)) = open {
                    return Ok(RunClaimOutcome {
                        granted: false,
                        same_window: owner == label,
                        owner,
                        folder: wanted.clone(),
                        document,
                        token: None,
                    });
                }
            }
        }
        let lease_roots = lease_roots.unwrap_or(&roots);
        let lease = match &self.folder_registry {
            Some(registry) => crate::folder_claims::claim_in(registry, lease_roots),
            None => crate::folder_claims::claim(lease_roots),
        };
        let lease = match lease {
            Ok(lease) => std::sync::Arc::new(lease),
            Err(crate::folder_claims::ClaimError::Busy(folder)) => {
                return Ok(RunClaimOutcome {
                    granted: false,
                    owner: String::new(),
                    same_window: false,
                    folder,
                    document: String::new(),
                    token: None,
                })
            }
            Err(crate::folder_claims::ClaimError::Unavailable(message)) => return Err(message),
        };
        runs.last_token += 1;
        let token = runs.last_token;
        runs.held.push(RunClaim {
            token,
            label: label.to_string(),
            roots,
            kind,
            _lease: Some(lease),
        });
        Ok(RunClaimOutcome {
            granted: true,
            owner: String::new(),
            same_window: false,
            folder: String::new(),
            document: String::new(),
            token: Some(token),
        })
    }

    /// Give back the folders of one run. False when `token` names no run of
    /// this window.
    pub fn release_run(&self, token: u64, label: &str) -> bool {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let before = runs.held.len();
        runs.held
            .retain(|run| !(run.token == token && run.label == label));
        runs.held.len() != before
    }

    /// Whether `label` holds a folder run whose roots name or contain `path`.
    pub fn holds_folder_run(&self, label: &str, path: &str) -> bool {
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        runs.held.iter().any(|run| {
            run.label == label
                && run.kind == RunClaimKind::Folder
                && run.roots.iter().any(|root| root_contains(root, path))
        })
    }

    /// A submitted engine request keeps its writer leases until its response,
    /// even if the window that submitted it disappears in the meantime.
    pub(crate) fn folder_leases(
        &self,
        label: &str,
    ) -> Vec<std::sync::Arc<crate::folder_claims::FolderLease>> {
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let mut leases = Vec::new();
        for run in runs.held.iter().filter(|run| run.label == label) {
            let Some(lease) = run._lease.as_ref() else {
                continue;
            };
            if !leases
                .iter()
                .any(|held| std::sync::Arc::ptr_eq(held, lease))
            {
                leases.push(lease.clone());
            }
        }
        leases
    }

    /// Drop everything a window held. Driven by the window's destruction so a
    /// renderer that never got to release cannot wedge a path.
    pub fn release_label(&self, label: &str) {
        let mut map = self
            .by_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|_, holders| {
            holders.retain(|c| c.label != label);
            !holders.is_empty()
        });
        drop(map);
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .held
            .retain(|run| run.label != label || run.kind == RunClaimKind::EngineOutput);
    }
}

impl Default for ClaimState {
    fn default() -> Self {
        Self::new()
    }
}

// ── Registry: labels, focus, queued opens ─────────────────────────────────

/// A queued open that carries a document's OWNERSHIP with it.
///
/// The claim moved when the open was queued, so until the receiving window
/// drains it the document exists in no window at all: the source has been told
/// to close its tab and the target has not opened one. The token names the
/// handover, so the commit that reports it, the cancel that undoes it and the
/// destruction of the receiving window all address the same queue entry; `from`
/// is where the document goes back to when that window dies still holding it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Handover {
    pub token: u64,
    pub from: String,
}

/// One inbound open, held until the window it was routed to asks for it.
///
/// Queued rather than carried on the event, because a window created for this
/// open has no listener yet when the event fires. The event is a signal; the
/// payload is drained here, so an open can be neither lost nor applied twice.
/// A handover remains in the in-flight queue after delivery until the renderer
/// confirms its open result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingOpen {
    pub files: Vec<String>,
    pub merge: bool,
    /// Where the first file lands in the receiving window's tab order, when the
    /// open came from a gesture that named a position — a dropped tab lands at
    /// the gap its caret marked rather than at the end of the lane.
    ///
    /// An index is DATA, not an identity: page and document ids are minted
    /// against a per-renderer generation counter and can never cross, but a
    /// position in a list the receiver owns means the same thing in both
    /// windows. A stale one clamps on arrival, so nothing has to be agreed.
    #[serde(default)]
    pub index: Option<u32>,
    /// Set only on an open that came with the document's ownership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<Handover>,
    /// A handover whose source has not committed it yet.
    ///
    /// Invisible to the drain while it stands. The source writes its working
    /// copy back over the user's own file BETWEEN taking the reservation and
    /// committing it, so a target that drained the entry before that write
    /// opens the bytes the write was about to replace. The commit clears this
    /// and signals; nothing else may.
    #[serde(default, skip_serializing)]
    pub reserved: bool,
    /// A File Explorer verb's selection. `files` is empty on such an entry:
    /// the sources are read by Create PDF or Combine, never opened as
    /// documents, so no claim is taken for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<crate::shell_action::ShellCreate>,
    /// A File Explorer verb whose handoff could not be read: the reason, shown
    /// to the user by the receiving window. `files` is empty on such an entry.
    #[serde(default, rename = "shellRefused", skip_serializing_if = "Option::is_none")]
    pub shell_refused: Option<String>,
}

pub struct WindowRegistry {
    next_doc: AtomicU32,
    last_focused: Mutex<String>,
    opens: Mutex<OpenQueues>,
}

#[derive(Default)]
struct OpenQueues {
    pending: HashMap<String, Vec<PendingOpen>>,
    in_flight: HashMap<String, Vec<PendingOpen>>,
}

/// Web-download provenance, keyed by canonical path, shared app-wide.
///
/// A document fetched from a web address lands on a temp working path; its
/// origin is what routes File ▸ Save to Save As instead of silently
/// overwriting that scratch copy. The decision has to survive a cross-window
/// hand-off — Move to New Window, a torn-off tab — where the handover carries
/// PATHS ONLY: page and document ids are minted against a per-renderer
/// generation counter and can never cross, but a path names the same file in
/// every window. So the origin lives here, keyed by path, and the receiving
/// window recovers it by looking the path up rather than by carrying an id.
///
/// A JS module map cannot serve this: a second renderer is a fresh module
/// scope that starts empty, so anything that must hold app-wide lives in
/// managed state on this side of the boundary.
#[derive(Default)]
pub struct WebOrigins(Mutex<HashMap<String, String>>);

impl WebOrigins {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record where the downloaded copy at `path` came from.
    fn set(&self, path: &str, url: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(path.to_string(), url.to_string());
        }
    }

    fn forget(&self, path: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(path);
        }
    }

    fn retain_paths<'a>(&self, paths: impl Iterator<Item = &'a String>) {
        let held: std::collections::HashSet<&str> = paths.map(String::as_str).collect();
        if let Ok(mut map) = self.0.lock() {
            map.retain(|path, _| held.contains(path.as_str()));
        }
    }

    /// The origins known for `paths` — canonical path → url, omitting any path
    /// with no recorded origin.
    pub fn lookup(&self, paths: &[String]) -> HashMap<String, String> {
        let Ok(map) = self.0.lock() else {
            return HashMap::new();
        };
        paths
            .iter()
            .filter_map(|p| map.get(p).map(|u| (p.clone(), u.clone())))
            .collect()
    }
}

impl WindowRegistry {
    pub fn new() -> Self {
        Self {
            next_doc: AtomicU32::new(1),
            last_focused: Mutex::new(MAIN_LABEL.to_string()),
            opens: Mutex::new(OpenQueues::default()),
        }
    }

    pub fn next_doc_label(&self) -> String {
        format!(
            "{}{}",
            DOC_LABEL_PREFIX,
            self.next_doc.fetch_add(1, Ordering::SeqCst)
        )
    }

    pub fn set_focused(&self, label: &str) {
        if let Ok(mut current) = self.last_focused.lock() {
            *current = label.to_string();
        }
    }

    fn focused(&self) -> String {
        self.last_focused
            .lock()
            .map(|l| l.clone())
            .unwrap_or_else(|_| MAIN_LABEL.to_string())
    }

    /// Queue an open. False when the queue could not take it, which a caller
    /// that has already moved ownership has to act on rather than report a
    /// delivery that never happened.
    pub fn push_pending(&self, label: &str, open: PendingOpen) -> bool {
        let Ok(mut queues) = self.opens.lock() else {
            return false;
        };
        queues.pending.entry(label.to_string()).or_default().push(open);
        true
    }

    /// Drop a queued handover by token.
    ///
    /// False when it is no longer there to drop — drained by the window it was
    /// routed to, or reclaimed by that window's destruction. Either way the
    /// caller is undoing something that already happened to somebody else, and
    /// the answer says so rather than reporting a removal that did not occur.
    pub fn revoke_pending(&self, label: &str, token: u64) -> bool {
        let Ok(mut queues) = self.opens.lock() else {
            return false;
        };
        let Some(queue) = queues.pending.get_mut(label) else {
            return false;
        };
        let held = |open: &PendingOpen| open.handover.as_ref().map(|h| h.token) == Some(token);
        let found = queue.iter().any(held);
        queue.retain(|open| !held(open));
        if queue.is_empty() {
            queues.pending.remove(label);
        }
        found
    }

    /// Every open queued for or currently being opened by a label.
    ///
    /// The recovery read: a window's destruction has to see handovers still in
    /// the queue and ones the renderer drained but has not acknowledged open.
    pub fn take_pending(&self, label: &str) -> Vec<PendingOpen> {
        let Ok(mut queues) = self.opens.lock() else {
            return Vec::new();
        };
        let mut pending = queues.pending.remove(label).unwrap_or_default();
        pending.extend(queues.in_flight.remove(label).unwrap_or_default());
        pending
    }

    /// The opens a window may act on now, leaving uncommitted handovers queued
    /// and retaining committed handovers until the renderer acknowledges them.
    ///
    /// The renderer drains on mount and on every open signal, both of which can
    /// fall between a reservation and its commit; a reserved entry taken there
    /// would open a file its source is still writing.
    pub fn take_deliverable(&self, label: &str) -> Vec<PendingOpen> {
        let Ok(mut queues) = self.opens.lock() else {
            return Vec::new();
        };
        let (held, ready): (Vec<PendingOpen>, Vec<PendingOpen>) =
            match queues.pending.get_mut(label) {
                Some(queue) => queue.drain(..).partition(|open| open.reserved),
                None => return Vec::new(),
            };
        if held.is_empty() {
            queues.pending.remove(label);
        } else {
            queues.pending.insert(label.to_string(), held);
        }
        let mut deliver = Vec::with_capacity(ready.len());
        for open in ready {
            if open.handover.is_some() {
                queues
                    .in_flight
                    .entry(label.to_string())
                    .or_default()
                    .push(open.clone());
            }
            deliver.push(open);
        }
        deliver
    }

    /// Read one delivered handover without consuming its recovery record.
    /// Failed-open handling transfers ownership before it removes the record.
    pub fn handover_open(&self, label: &str, token: u64) -> Option<PendingOpen> {
        self.opens
            .lock()
            .ok()?
            .in_flight
            .get(label)?
            .iter()
            .find(|open| open.handover.as_ref().map(|handover| handover.token) == Some(token))
            .cloned()
    }

    /// Complete one delivered handover after the renderer reaches an open
    /// result.
    pub fn finish_handover_open(&self, label: &str, token: u64) -> Option<PendingOpen> {
        let mut queues = self.opens.lock().ok()?;
        let queue = queues.in_flight.get_mut(label)?;
        let at = queue.iter().position(|open| {
            open.handover.as_ref().map(|handover| handover.token) == Some(token)
        })?;
        let open = queue.remove(at);
        if queue.is_empty() {
            queues.in_flight.remove(label);
        }
        Some(open)
    }

    /// Make a committed handover drainable. False when the token names no
    /// queued entry — drained, revoked, or reclaimed by a destruction.
    pub fn release_pending(&self, label: &str, token: u64) -> bool {
        let Ok(mut queues) = self.opens.lock() else {
            return false;
        };
        let Some(queue) = queues.pending.get_mut(label) else {
            return false;
        };
        let mut found = false;
        for open in queue.iter_mut() {
            if open.handover.as_ref().map(|h| h.token) == Some(token) {
                open.reserved = false;
                found = true;
            }
        }
        found
    }

    pub fn forget(&self, label: &str) {
        if let Ok(mut queues) = self.opens.lock() {
            queues.pending.remove(label);
            queues.in_flight.remove(label);
        }
    }

    /// Leave the queue in the state a panic inside a holder leaves it, so the
    /// paths that have to survive a refused delivery can be driven.
    #[cfg(test)]
    pub fn poison_queue(&self) {
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = self.opens.lock().expect("queue was already poisoned");
                    panic!("poisoning the queue");
                })
                .join()
        });
    }
}

impl Default for WindowRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// The window an unowned inbound open lands in: the last one focused while it
/// still exists, otherwise any live workspace window.
pub fn route_target(app: &AppHandle) -> String {
    let live = app_window_labels(app);
    let focused = app.state::<WindowRegistry>().focused();
    if live.iter().any(|l| *l == focused) {
        return focused;
    }
    live.into_iter()
        .next()
        .unwrap_or_else(|| MAIN_LABEL.to_string())
}

/// Bring every workspace window back from the tray, raising the routing
/// target last so it ends up in front.
pub fn show_all_app_windows(app: &AppHandle) {
    let target = route_target(app);
    for label in app_window_labels(app) {
        if label == target {
            continue;
        }
        show_when_ready(app, &label, false);
    }
    focus_label(app, &target);
}

pub fn focus_label(app: &AppHandle, label: &str) {
    show_when_ready(app, label, true);
}

/// Hand `files` to the window that owns them, or to the routing target, and
/// raise it.
///
/// One open must produce one working copy: `create_working_copy` mints a fresh
/// temp directory per call, so a broadcast turns a single double-click into as
/// many independent edit sessions as there are windows, reconciled by whichever
/// save lands last.
pub fn route_open(app: &AppHandle, files: Vec<String>, merge: bool) {
    let target = route_target(app);
    if files.is_empty() {
        focus_label(app, &target);
        return;
    }
    let live = app_window_labels(app);
    let claims = app.state::<ClaimState>();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for path in files {
        let owner = claims
            .owner(&path)
            .filter(|l| live.iter().any(|live| live == l))
            .unwrap_or_else(|| target.clone());
        match groups.iter_mut().find(|(label, _)| *label == owner) {
            Some((_, group)) => group.push(path),
            None => groups.push((owner, vec![path])),
        }
    }
    for (label, group) in &groups {
        deliver_open(app, label, group.clone(), merge);
    }
    focus_label(app, &groups[0].0);
}

/// Hand a File Explorer verb's selection to the routing target and raise it.
pub fn route_shell_action(app: &AppHandle, create: crate::shell_action::ShellCreate) {
    route_shell_entry(app, Some(create), None);
}

/// Tell the routing target that a File Explorer verb's handoff was refused,
/// and raise it.
pub fn route_shell_refusal(app: &AppHandle, reason: String) {
    route_shell_entry(app, None, Some(reason));
}

fn route_shell_entry(
    app: &AppHandle,
    create: Option<crate::shell_action::ShellCreate>,
    shell_refused: Option<String>,
) {
    let target = route_target(app);
    let queued = app.state::<WindowRegistry>().push_pending(
        &target,
        PendingOpen {
            files: Vec::new(),
            merge: false,
            index: None,
            handover: None,
            reserved: false,
            create,
            shell_refused,
        },
    );
    if queued {
        signal_open(app, &target);
    }
    focus_label(app, &target);
}

/// Queue an open for a label, without signalling.
///
/// Split from the signal so a handover can queue under the lock that guards it
/// and signal after: the queue is the delivery, and the event only says a queue
/// is worth draining.
pub fn queue_open(registry: &WindowRegistry, label: &str, files: Vec<String>, merge: bool) -> bool {
    registry.push_pending(
        label,
        PendingOpen {
            files,
            merge,
            index: None,
            handover: None,
            reserved: false,
            create: None,
            shell_refused: None,
        },
    )
}

/// Queue an open that carries ownership, and may name where it lands in the
/// receiving window's strip.
///
/// Only a released tab has a position to name: it was dropped at a gap the
/// target window itself measured and painted a caret in. Every other open —
/// a shell association, a second instance, a restored session, a tear-off into
/// a window with no tabs at all — appends. Nothing handed over ever merges:
/// the document arrives as itself, in a window that may have none.
///
/// Queued RESERVED: ownership has moved but the source has not written the
/// file yet, so the entry is held out of the drain until the commit releases
/// it.
pub fn queue_handover(
    registry: &WindowRegistry,
    label: &str,
    files: Vec<String>,
    index: Option<u32>,
    handover: Handover,
) -> bool {
    registry.push_pending(
        label,
        PendingOpen {
            files,
            merge: false,
            index,
            handover: Some(handover),
            reserved: true,
            create: None,
            shell_refused: None,
        },
    )
}

/// Tell a window it has queued opens waiting.
pub fn signal_open(app: &AppHandle, label: &str) {
    let _ = app.emit_to(label, "app:openFile", ());
}

/// Queue an open for a label and signal the renderer to drain it. False when
/// the queue refused it and nothing was delivered.
pub fn deliver_open(app: &AppHandle, label: &str, files: Vec<String>, merge: bool) -> bool {
    if !queue_open(&app.state::<WindowRegistry>(), label, files, merge) {
        return false;
    }
    signal_open(app, label);
    true
}

// ── Creation ──────────────────────────────────────────────────────────────

/// Build a workspace window and record which backdrop it actually got.
///
/// Windows are built here rather than declared in `tauri.conf.json` because
/// `transparent` is a creation-time property (tao's DWM blur-behind region
/// plus wry's WebView2 background colour) and is only wanted where a backdrop
/// can compose. Tauri's own windowEffects path discards the vibrancy Result,
/// so Mica is applied directly and the outcome recorded for the renderer to
/// key translucent styling on.
///
/// Both halves of the gate are required: the OS must have Mica, and DWM must
/// be going to draw it. Checking only the first is what lets a
/// transparency-effects-off machine get chrome styled for a backdrop that was
/// never composed.
///
/// `SPECTRAPDF_E2E_FORCE_OPAQUE` is read only under end-to-end control, so it
/// is not a shipped configuration channel: it makes the opaque presentation
/// reachable on a machine where Mica would compose.
///
/// Every window is built HIDDEN. A transparent window shown before its
/// renderer has painted composites the desktop through an empty client area,
/// so visibility is not a creation-time decision here: callers ask for it
/// through `show_when_ready`, which waits for the renderer's first paint.
pub fn build_app_window(
    app: &AppHandle,
    label: &str,
    e2e: bool,
) -> tauri::Result<tauri::WebviewWindow> {
    let force_opaque = e2e && std::env::var("SPECTRAPDF_E2E_FORCE_OPAQUE").is_ok();
    let wants_backdrop = crate::platform_wants_backdrop() && !force_opaque;
    let builder = tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::default())
        .title("Spectra PDF")
        .inner_size(1200.0, 800.0)
        .min_inner_size(800.0, 600.0)
        .center()
        .visible(false)
        .transparent(wants_backdrop);
    // Every window shares one data directory: the per-window localStorage
    // keys only stay apart, and `spectra-recent` only stays shared, inside a
    // single storage.
    #[cfg(target_os = "linux")]
    let builder = match crate::portable::webview_data_in_force() {
        Some(dir) => builder.data_directory(dir),
        None => builder,
    };
    let window = builder.build()?;
    #[cfg(windows)]
    if crate::updates::system::trial_blocks_input() {
        window.set_enabled(false)?;
        if !crate::updates::system::trial_blocks_input() {
            window.set_enabled(true)?;
        }
    }
    let backdrop = if wants_backdrop && apply_backdrop(&window) {
        "mica"
    } else {
        // A transparent window whose HTML paints opaque renders identically to
        // an opaque one, so a failed apply on a supported build still degrades
        // cleanly.
        "none"
    };
    app.state::<BackdropState>().record(label, backdrop);
    crate::session::on_window_created(app, &window);
    warm_engine(app, label);
    Ok(window)
}

/// Start the window's engine process now rather than at its first request.
///
/// The process imports the whole engine before it reads a request — seconds
/// on a cold machine — and until now that import began only when the first
/// open sent `check_encrypted`, so the first document of every window waited
/// for it in full. Started here, the import overlaps the webview's own load
/// and the user's trip through the file dialog; the renderer still shows
/// "Starting the document engine…" for whatever remains. A start that fails
/// is only logged: the first request retries it exactly as before
/// (`lock_started`), with the error surfaced where it always was.
fn warm_engine(app: &AppHandle, label: &str) {
    let app = app.clone();
    let label = label.to_string();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::engine::start(&app, &label).await {
            eprintln!("[engine {label}] early start failed: {error}");
        }
    });
}

#[cfg(windows)]
fn apply_backdrop(window: &tauri::WebviewWindow) -> bool {
    window_vibrancy::apply_mica(window, None).is_ok()
}

#[cfg(not(windows))]
fn apply_backdrop(_window: &tauri::WebviewWindow) -> bool {
    false
}

// ── Lifecycle hooks ───────────────────────────────────────────────────────

pub fn on_window_focused(app: &AppHandle, label: &str) {
    if is_app_window(label) {
        app.state::<WindowRegistry>().set_focused(label);
    }
}

/// Drop everything a destroyed window held.
///
/// The tab hand-off sweep runs first, from here and from nowhere else: a
/// document handed to this window and never opened is still owned by it until
/// the claims below are released, and released first it is unrecoverable.
/// Calling the sweep here leaves no separate call order to get wrong.
///
/// The window's reader copies are closed to new copies at once and removed
/// only when the engine reports the window's processes stopped: a write the
/// drain keeps running, or one queued behind it, still opens its copy.
pub fn on_window_destroyed(app: &AppHandle, label: &str) {
    crate::tabdrag::on_window_destroyed(app, label);
    if !is_app_window(label) {
        return;
    }
    let claims = app.state::<ClaimState>();
    claims.release_label(label);
    claims.prune_web_origins(&app.state::<WebOrigins>());
    app.state::<BackdropState>().forget(label);
    app.state::<ShowGate>().forget(label);
    app.state::<ComposeGate>().forget(label);
    app.state::<WindowRegistry>().forget(label);
    crate::reader_copy::on_window_closed(app, label);
    let stopped = (app.clone(), label.to_string());
    crate::engine::retire_window_then(app, label, move || {
        crate::reader_copy::on_processes_stopped(&stopped.0, &stopped.1);
    });
}

// ── Commands ──────────────────────────────────────────────────────────────

/// Open an empty second workspace. Async because building a webview window
/// from a synchronous command deadlocks the WebView2 message loop.
#[tauri::command]
pub async fn open_new_window(app: AppHandle) -> Result<String, String> {
    let label = app.state::<WindowRegistry>().next_doc_label();
    build_app_window(&app, &label, crate::is_e2e_mode())
        .map_err(|e| format!("Failed to open a window: {}", e))?;
    show_when_ready(&app, &label, true);
    Ok(label)
}

/// The renderer painted its first laid-out frame. Any show waiting on this
/// window happens now.
///
/// Called once per renderer, after the first React commit has been through a
/// frame. A second call is harmless: readiness is sticky and nothing is left
/// pending after the first.
#[tauri::command]
pub async fn renderer_ready(app: AppHandle, window: tauri::WebviewWindow) {
    let label = window.label().to_string();
    if let Some(focus) = app.state::<ShowGate>().mark_ready(&label) {
        show_now(&app, &label, focus);
    }
    // The engine was started with the window (`warm_engine`), before this
    // renderer could listen: tell it again when the import is still running,
    // so its status shows what a first open would wait on.
    if crate::engine::window_engine_starting(&app, &label) {
        let _ = app.emit_to(label.as_str(), "engine:starting", true);
        // The engine may have reported ready between the read and the emit:
        // send the corrective state so the status cannot stay on screen.
        if !crate::engine::window_engine_starting(&app, &label) {
            let _ = app.emit_to(label.as_str(), "engine:starting", false);
        }
    }
    // The health worker is one more whole-engine import, and it used to begin
    // at the first open, beside the first page's render. The window has
    // painted and its own engine has had a head start, so it begins now; a
    // start that fails is retried by the first health request as before.
    tauri::async_runtime::spawn(async move {
        if let Err(error) = crate::health_engine::start(&app).await {
            eprintln!("[health] early start failed: {error}");
        }
    });
}

#[cfg(windows)]
fn activate_update_trial_window(app: &AppHandle, main: tauri::WebviewWindow) -> Result<(), String> {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SetForegroundWindow,
    };

    let workspaces: Vec<_> = app.webview_windows().into_values()
        .filter(|workspace| is_app_window(workspace.label()))
        .collect();
    let callback_windows = workspaces.clone();
    let callback_main = main.clone();
    let (send, receive) = mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let result = (|| -> Result<(), String> {
            let main_hwnd = callback_main.hwnd().map_err(|error| error.to_string())?;
            for workspace in &callback_windows {
                let hwnd = workspace.hwnd().map_err(|error| error.to_string())?;
                workspace.set_enabled(true).map_err(|error| error.to_string())?;
                // Tauri queues the Windows operation. Apply it synchronously
                // on this UI thread and verify the native state before SYSTEM
                // can commit. This callback blocks dispatch of mouse, key,
                // and close messages until the durable acknowledgment arrives.
                let _ = unsafe { EnableWindow(hwnd, true) };
                if !unsafe { IsWindowEnabled(hwnd).as_bool() } {
                    return Err("Windows did not enable the update trial window".into());
                }
            }
            // Foreground activation is best-effort. Windows can deny it when
            // the user switched to another app during restart; visibility and
            // enabled state prove the new window is ready without treating
            // that foreground policy as an update failure.
            let _ = callback_main.set_focus();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let _ = unsafe { SetForegroundWindow(main_hwnd) };
                if unsafe {
                    IsWindowEnabled(main_hwnd).as_bool()
                        && IsWindowVisible(main_hwnd).as_bool()
                } {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("Windows did not show and enable the update trial window".into());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            crate::updates::system::report_trial_input_confirmed()?;
            crate::updates::system::release_trial_input();
            Ok(())
        })();

        if result.is_err() {
            // No input is dispatched until this callback returns. Re-disable
            // every workspace first, then tell SYSTEM to roll back.
            for workspace in &callback_windows {
                if let Ok(hwnd) = workspace.hwnd() {
                    let _ = unsafe { EnableWindow(hwnd, false) };
                }
                let _ = workspace.set_enabled(false);
            }
            let _ = crate::updates::system::report_trial_input_aborted();
        }
        let _ = send.send(result);
    }).map_err(|error| error.to_string())?;

    receive.recv_timeout(Duration::from_secs(10))
        .map_err(|error| format!("The update trial UI activation did not finish: {error}"))?
}

#[cfg(windows)]
fn report_update_trial_window_ready_after_ui_turn(app: &AppHandle) -> Result<(), String> {
    use std::sync::mpsc;
    use std::time::Duration;

    let (send, receive) = mpsc::sync_channel(1);
    app.run_on_main_thread(move || { let _ = send.send(()); })
        .map_err(|error| error.to_string())?;
    receive.recv_timeout(Duration::from_secs(2))
        .map_err(|error| format!("The activated window did not return to the UI loop: {error}"))?;
    crate::updates::system::report_trial_window_ready()
}

/// Reports readiness after the main renderer paints and its engine answers.
#[tauri::command]
pub async fn confirm_update_trial(app: AppHandle, window: tauri::WebviewWindow) -> Result<bool, String> {
    #[cfg(windows)]
    {
        let Some(hidden) = crate::updates::system::trial_is_hidden() else { return Ok(false) };
        if window.label() != MAIN_LABEL || (!hidden && !window.is_visible().unwrap_or(false)) {
            return Ok(false);
        }
        if UPDATE_TRIAL_CONFIRMING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Ok(false);
        }
        let mut confirm_guard = UpdateTrialConfirmGuard(false);
        let reply = tauri::async_runtime::spawn_blocking(crate::updates::system::report_trial_readiness)
            .await.map_err(|error| error.to_string()).and_then(|result| result);
        if hidden || reply != Ok(true) {
            crate::UPDATE_TRIAL_EXITING.store(true, Ordering::SeqCst);
            app.exit(i32::from(reply != Ok(true)));
            if hidden { return reply.map(|_| false); }
            return reply;
        }
        confirm_guard.0 = true;
        let usable = tauri::async_runtime::spawn_blocking(crate::updates::system::report_trial_usable)
            .await.map_err(|error| error.to_string()).and_then(|result| result);
        if let Err(error) = usable {
            crate::UPDATE_TRIAL_EXITING.store(true, Ordering::SeqCst);
            app.exit(1);
            return Err(error);
        }
        let input_authorized = tauri::async_runtime::spawn_blocking(crate::updates::system::report_trial_input_active)
            .await.map_err(|error| error.to_string()).and_then(|result| result);
        if let Err(error) = input_authorized {
            let _ = crate::updates::system::report_trial_input_aborted();
            crate::UPDATE_TRIAL_EXITING.store(true, Ordering::SeqCst);
            app.exit(1);
            return Err(error);
        }
        if let Err(error) = activate_update_trial_window(&app, window.clone()) {
            // The UI-thread callback leaves the native windows disabled and
            // input fenced if SYSTEM does not durably accept activation.
            crate::UPDATE_TRIAL_EXITING.store(true, Ordering::SeqCst);
            app.exit(1);
            return Err(error);
        }
        if let Err(error) = report_update_trial_window_ready_after_ui_turn(&app) {
            // Activation is already durable. Keep the app running, but omit a
            // timing sample; the waiter must never infer a target pass from
            // the earlier native enable/focus handshake.
            eprintln!("[update] first-window timing signal was not recorded: {error}");
        }
        crate::activate_update_trial_launch(app.clone());
        if !crate::is_e2e_mode() && crate::commands::PlatformCapabilities::current().tray_residency {
            let _ = crate::build_tray(&app);
        }
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, window);
        Ok(false)
    }
}

#[tauri::command]
pub fn update_trial_run_id(window: tauri::WebviewWindow) -> Option<String> {
    if window.label() != MAIN_LABEL { return None; }
    #[cfg(windows)]
    { crate::updates::system::trial_run_id() }
    #[cfg(not(windows))]
    { None }
}

/// The renderer's viewport changed size. Put the webview back on the client
/// area if the two no longer describe the same rectangle.
///
/// The renderer's viewport IS the test. A webview re-placed by something other
/// than the window sends no window message, and leaves the recorded rectangle
/// reading correct, so nothing on this side can see it; what does change is
/// the size the page is laid out at, which only the renderer can report. An
/// ordinary resize reports a viewport that matches and writes nothing.
///
/// The viewport arrives in physical pixels — the renderer scales its own CSS
/// pixels by its device pixel ratio — because that is what the window reports
/// its client area in.
#[tauri::command]
pub async fn settle_window_compose(
    app: AppHandle,
    window: tauri::WebviewWindow,
    viewport_width: u32,
    viewport_height: u32,
) {
    let Ok(client) = window.inner_size() else {
        return;
    };
    if viewport_width == client.width && viewport_height == client.height {
        return;
    }
    if !app.state::<ComposeGate>().may_repair(window.label()) {
        return;
    }
    repair_webview_placement(&window);
}

#[tauri::command]
pub async fn claim_document(
    app: AppHandle,
    window: tauri::WebviewWindow,
    path: String,
    mode: ClaimMode,
) -> Result<ClaimOutcome, String> {
    let path = crate::commands::canonical_path(&path);
    let state = app.state::<ClaimState>();
    let outcome = state.claim_document(&path, window.label(), mode);
    if outcome.granted && mode == ClaimMode::Write {
        crate::session::update_trial_restore_claimed(&app, window.label(), &path);
    }
    Ok(outcome)
}

#[tauri::command]
pub async fn downgrade_document_to_read(
    app: AppHandle,
    window: tauri::WebviewWindow,
    path: String,
) -> Result<ClaimOutcome, String> {
    let path = crate::commands::canonical_path(&path);
    let state = app.state::<ClaimState>();
    Ok(state.downgrade_document_to_read(&path, window.label()))
}

/// Which window has an output path open as a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputHolder {
    pub owner: String,
    pub same_window: bool,
}

/// A picked output path that names an open document other than `own_path`.
///
/// Writing a new file over an open document replaces the bytes under a
/// document whose working copy still holds the old ones; its next save then
/// writes the old bytes back over the new file.
#[tauri::command]
pub async fn output_holder(
    app: AppHandle,
    window: tauri::WebviewWindow,
    path: String,
    own_path: Option<String>,
) -> Result<Option<OutputHolder>, String> {
    let state = app.state::<ClaimState>();
    let path = crate::commands::canonical_path(&path);
    let path = state.claimed_alias(&path).unwrap_or(path);
    let own = own_path.map(|p| crate::commands::canonical_path(&p));
    Ok(state
        .open_holder(&path, own.as_deref())
        .map(|owner| OutputHolder {
            same_window: owner == window.label(),
            owner,
        }))
}

#[tauri::command]
pub async fn release_document(
    app: AppHandle,
    window: tauri::WebviewWindow,
    path: String,
) -> Result<(), String> {
    let path = crate::commands::canonical_path(&path);
    let claims = app.state::<ClaimState>();
    claims.release(&path, window.label());
    claims.forget_web_origin_if_unclaimed(&app.state::<WebOrigins>(), &path);
    Ok(())
}

#[tauri::command]
pub async fn claim_output_roots(
    app: AppHandle,
    window: tauri::WebviewWindow,
    paths: Vec<String>,
) -> Result<RunClaimOutcome, String> {
    let roots: Vec<String> = paths
        .iter()
        .map(|p| crate::commands::canonical_path(p))
        .collect();
    let label = window.label().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<ClaimState>().claim_roots(&roots, &label)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn release_output_roots(
    app: AppHandle,
    window: tauri::WebviewWindow,
    token: u64,
) -> Result<(), String> {
    app.state::<ClaimState>().release_run(token, window.label());
    Ok(())
}

#[tauri::command]
pub async fn focus_app_window(app: AppHandle, label: String) -> Result<(), String> {
    focus_label(&app, &label);
    Ok(())
}

/// Drain this window's queued opens.
///
/// Uncommitted handovers stay behind: the document has changed hands but its
/// source is still writing the file the open would read.
/// Record the web address a downloaded copy at `path` came from, so any window
/// that later opens that temp path — including one it was handed to across a
/// window boundary — routes File ▸ Save to Save As.
#[tauri::command]
pub async fn register_web_origin(
    app: AppHandle,
    window: tauri::WebviewWindow,
    path: String,
    url: String,
) -> Result<(), String> {
    let path = crate::commands::canonical_path(&path);
    app.state::<ClaimState>()
        .set_web_origin(&app.state::<WebOrigins>(), &path, window.label(), &url);
    Ok(())
}

/// The web origins known for `paths` — the receiving window's recovery read
/// after a cross-window hand-off carried the path but not the provenance.
#[tauri::command]
pub async fn web_origins_for(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<HashMap<String, String>, String> {
    let canonical: Vec<String> = paths
        .iter()
        .map(|p| crate::commands::canonical_path(p))
        .collect();
    Ok(app.state::<WebOrigins>().lookup(&canonical))
}

#[tauri::command]
pub async fn take_pending_opens(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Vec<PendingOpen>, String> {
    Ok(app
        .state::<WindowRegistry>()
        .take_deliverable(window.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_path as native;

    fn test_claim_state() -> ClaimState {
        let mut state = ClaimState::new();
        let dir = tempfile::tempdir().unwrap();
        state.folder_registry = Some(dir.path().to_path_buf());
        state.test_registry = Some(dir);
        state
    }

    #[test]
    fn a_show_asked_for_before_first_paint_waits_for_it() {
        let gate = ShowGate::new();
        assert_eq!(gate.request("main", true), ShowDecision::Armed);
        assert_eq!(gate.mark_ready("main"), Some(true));
    }

    #[test]
    fn a_placement_repair_is_allowed_once_per_cooldown() {
        let gate = ComposeGate::new();
        let t0 = std::time::Instant::now();
        assert!(gate.may_repair_at("main", t0));
        // A repair resizes the viewport, which the renderer reports as another
        // resize. Without the cooldown that report asks for another repair.
        assert!(!gate.may_repair_at(
            "main",
            t0 + std::time::Duration::from_millis(COMPOSE_REPAIR_COOLDOWN_MS - 1)
        ));
        assert!(gate.may_repair_at(
            "main",
            t0 + std::time::Duration::from_millis(COMPOSE_REPAIR_COOLDOWN_MS)
        ));
    }

    #[test]
    fn one_windows_repair_does_not_hold_off_another_windows() {
        let gate = ComposeGate::new();
        let t0 = std::time::Instant::now();
        assert!(gate.may_repair_at("main", t0));
        assert!(gate.may_repair_at("doc-1", t0));
    }

    #[test]
    fn a_forgotten_window_starts_its_cooldown_over() {
        // Labels are reused across windows, and an inherited cooldown would
        // hold off the first repair a new window needs.
        let gate = ComposeGate::new();
        let t0 = std::time::Instant::now();
        assert!(gate.may_repair_at("doc-1", t0));
        gate.forget("doc-1");
        assert!(gate.may_repair_at("doc-1", t0));
    }

    #[test]
    fn a_show_asked_for_after_first_paint_happens_immediately() {
        let gate = ShowGate::new();
        assert_eq!(gate.mark_ready("main"), None);
        assert_eq!(gate.request("main", true), ShowDecision::Now);
    }

    #[test]
    fn only_the_first_request_owns_the_deadline_and_a_raise_sticks() {
        // The launch path asks without a raise; an inbound open asks with one
        // while the same show is still waiting. One show, and it raises.
        let gate = ShowGate::new();
        assert_eq!(gate.request("doc-1", false), ShowDecision::Armed);
        assert_eq!(gate.request("doc-1", true), ShowDecision::Pending);
        assert_eq!(gate.mark_ready("doc-1"), Some(true));
    }

    #[test]
    fn first_paint_after_the_deadline_expired_shows_nothing_a_second_time() {
        let gate = ShowGate::new();
        gate.request("main", true);
        assert_eq!(gate.expire("main"), Some(true));
        assert_eq!(gate.mark_ready("main"), None);
    }

    #[test]
    fn an_expired_deadline_with_no_request_left_shows_nothing() {
        // The renderer signalled first; the timer must not re-show a window
        // the user has since hidden to the tray.
        let gate = ShowGate::new();
        gate.request("main", true);
        assert_eq!(gate.mark_ready("main"), Some(true));
        assert_eq!(gate.expire("main"), None);
    }

    #[test]
    fn readiness_is_per_window_and_dropped_when_the_window_is() {
        let gate = ShowGate::new();
        gate.mark_ready("doc-1");
        assert_eq!(gate.request("doc-2", false), ShowDecision::Armed);
        assert_eq!(gate.request("doc-1", false), ShowDecision::Now);
        // A label is reusable: the next window under it starts unpainted.
        gate.forget("doc-1");
        assert_eq!(gate.request("doc-1", false), ShowDecision::Armed);
    }

    #[test]
    fn a_web_origin_round_trips_by_path_and_is_absent_otherwise() {
        // The provenance a cross-window hand-off recovers: registered against
        // the temp path on the download, read back by the window it moves to.
        let claims = ClaimState::new();
        let origins = WebOrigins::new();
        let path = native("C:\\Temp\\net\\a.pdf");
        assert!(claims.claim_document(path, "main", ClaimMode::Write).granted);
        claims.set_web_origin(&origins, path, "main", "https://example.com/a.pdf");
        let found = origins.lookup(&[
            native("C:\\Temp\\net\\a.pdf").to_string(),
            native("C:\\Temp\\net\\b.pdf").to_string(),
        ]);
        assert_eq!(
            found.get(native("C:\\Temp\\net\\a.pdf")).map(String::as_str),
            Some("https://example.com/a.pdf"),
        );
        // A path with no recorded origin is simply absent — never a temp path
        // masquerading as web-origined.
        assert!(!found.contains_key(native("C:\\Temp\\net\\b.pdf")));
    }

    #[test]
    fn web_origin_registration_requires_a_live_write_claim() {
        let claims = ClaimState::new();
        let origins = WebOrigins::new();
        let path = native("C:\\Temp\\net\\a.pdf");

        claims.set_web_origin(&origins, path, "main", "https://example.com/a.pdf");
        assert!(origins.lookup(&[path.to_string()]).is_empty());

        assert!(claims.claim_document(path, "main", ClaimMode::Write).granted);
        claims.set_web_origin(&origins, path, "main", "https://example.com/a.pdf");
        assert_eq!(
            origins.lookup(&[path.to_string()]).get(path).map(String::as_str),
            Some("https://example.com/a.pdf")
        );
    }

    #[test]
    fn web_origin_survives_handover_and_is_removed_after_the_last_claim() {
        let claims = ClaimState::new();
        let origins = WebOrigins::new();
        let path = native("C:\\Temp\\net\\a.pdf");
        assert!(claims.claim_document(path, "main", ClaimMode::Write).granted);
        claims.set_web_origin(&origins, path, "main", "https://example.com/a.pdf");

        assert!(claims.transfer(path, "main", "doc-1").granted);
        claims.forget_web_origin_if_unclaimed(&origins, path);
        assert_eq!(
            origins.lookup(&[path.to_string()]).get(path).map(String::as_str),
            Some("https://example.com/a.pdf")
        );

        claims.release(path, "doc-1");
        claims.forget_web_origin_if_unclaimed(&origins, path);
        assert!(origins.lookup(&[path.to_string()]).is_empty());

        let second = native("C:\\Temp\\net\\b.pdf");
        assert!(claims.claim_document(second, "main", ClaimMode::Write).granted);
        claims.set_web_origin(&origins, second, "main", "https://example.com/b.pdf");
        claims.release_label("main");
        claims.prune_web_origins(&origins);
        assert!(origins.lookup(&[second.to_string()]).is_empty());
    }

    #[test]
    fn only_workspace_labels_answer_window_messages() {
        assert!(is_app_window("main"));
        assert!(is_app_window("doc-1"));
        assert!(is_app_window("doc-17"));
        assert!(!is_app_window("web-capture"));
        assert!(!is_app_window("document"));
    }

    #[test]
    fn a_write_claim_is_exclusive_and_names_its_holder() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);

        let refused = state.claim(native("C:\\a.pdf"), "doc-1", ClaimMode::Write);
        assert!(!refused.granted);
        assert_eq!(refused.owner, "main");

        // A read of a path held for writing is refused too: the reader's
        // pending pages address positions the writer is about to change.
        let refused_read = state.claim(native("C:\\a.pdf"), "doc-1", ClaimMode::Read);
        assert!(!refused_read.granted);
        assert_eq!(refused_read.owner, "main");

        // Re-claiming from the holder is the same claim, not a conflict.
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("main"));
    }

    #[test]
    fn the_document_owner_can_reclaim_its_path_for_tab_reactivation() {
        let state = test_claim_state();
        let path = native(r"C:\same.pdf");
        assert!(state
            .claim_document(path, "main", ClaimMode::Write)
            .granted);

        let reactivated = state.claim_document(path, "main", ClaimMode::Write);
        assert!(reactivated.granted, "the current owner must reach tab reactivation");
        assert_eq!(state.owner(path).as_deref(), Some("main"));

        let other_window = state.claim_document(path, "doc-1", ClaimMode::Write);
        assert!(!other_window.granted);
        assert_eq!(other_window.owner, "main");
    }

    #[test]
    fn one_window_cannot_open_a_hard_link_alias_as_a_second_document() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.pdf");
        std::fs::write(&original, b"%PDF-1.7").unwrap();
        let alias = dir.path().join("alias.pdf");
        std::fs::hard_link(&original, &alias).unwrap();
        let original = crate::commands::canonical_path(&original.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());
        assert_ne!(original, alias);

        assert!(state
            .claim_document(&original, "main", ClaimMode::Write)
            .granted);
        let duplicate = state.claim_document(&alias, "main", ClaimMode::Write);
        assert!(!duplicate.granted);
        assert_eq!(duplicate.owner, "main");
    }

    #[test]
    fn the_exclusive_owner_reclaiming_is_granted_and_stacks_no_second_holder() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "doc-1", ClaimMode::Write).granted);

        let again = state.claim(native("C:\\a.pdf"), "doc-1", ClaimMode::Write);
        assert!(again.granted);
        assert!(again.owner.is_empty());
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("doc-1"));

        // A re-claim updates the holder in place rather than pushing a second
        // one: a stacked holder would survive its window's single release and
        // wedge the path for the rest of the session.
        state.release(native("C:\\a.pdf"), "doc-1");
        assert_eq!(state.owner(native("C:\\a.pdf")), None);
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
    }

    #[test]
    fn a_transfer_swaps_the_owner_without_the_path_ever_being_free() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);

        let moved = state.transfer(native("C:\\a.pdf"), "main", "doc-1");
        assert!(moved.granted);
        assert!(moved.owner.is_empty());
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("doc-1"));

        // Exclusivity moved with it: neither a third window nor the window that
        // just gave it up can take the path back.
        let third = state.claim(native("C:\\a.pdf"), "doc-2", ClaimMode::Write);
        assert!(!third.granted);
        assert_eq!(third.owner, "doc-1");
        let back = state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write);
        assert!(!back.granted);
        assert_eq!(back.owner, "doc-1");
    }

    #[test]
    fn a_transfer_from_a_window_that_does_not_own_the_path_is_refused() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);

        let refused = state.transfer(native("C:\\a.pdf"), "doc-1", "doc-2");
        assert!(!refused.granted);
        assert_eq!(refused.owner, "main");
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("main"));

        // A path nobody holds has nothing to hand over, and a refusal must not
        // leave a holder behind for a path that was never claimed.
        let unowned = state.transfer(native("C:\\ghost.pdf"), "main", "doc-1");
        assert!(!unowned.granted);
        assert!(unowned.owner.is_empty());
        assert_eq!(state.owner(native("C:\\ghost.pdf")), None);
        assert!(
            state
                .claim(native("C:\\ghost.pdf"), "doc-2", ClaimMode::Write)
                .granted
        );
    }

    #[test]
    fn a_transfer_is_refused_while_a_second_window_holds_the_path() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\src.pdf"), "main", ClaimMode::Read).granted);
        assert!(state.claim(native("C:\\src.pdf"), "doc-1", ClaimMode::Read).granted);

        // Two readers means neither is the exclusive owner: the other window's
        // pending pages address positions in this file.
        let refused = state.transfer(native("C:\\src.pdf"), "main", "doc-2");
        assert!(!refused.granted);
        assert_eq!(refused.owner, "doc-1");
        assert_eq!(state.owner(native("C:\\src.pdf")).as_deref(), Some("main"));

        // A sole reader is still not an exclusive owner — a read claim never
        // conferred the right to hand the file to somebody else.
        state.release(native("C:\\src.pdf"), "doc-1");
        let sole_reader = state.transfer(native("C:\\src.pdf"), "main", "doc-2");
        assert!(!sole_reader.granted);
        assert_eq!(sole_reader.owner, "main");
    }

    #[test]
    fn releasing_after_a_transfer_leaves_no_residue_in_either_window() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "doc-3", ClaimMode::Write).granted);
        assert!(state.transfer(native("C:\\a.pdf"), "doc-3", "doc-4").granted);

        // The new owner's SINGLE release frees the path completely: a swap that
        // left the source stacked behind the new holder would keep the path
        // owned here, and wedge it for the rest of the session.
        state.release(native("C:\\a.pdf"), "doc-4");
        assert_eq!(state.owner(native("C:\\a.pdf")), None);
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);

        // The source closes its tab without releasing; a stray release from it
        // must not strip the claim off the window that now holds the path.
        assert!(state.claim(native("C:\\b.pdf"), "doc-3", ClaimMode::Write).granted);
        assert!(state.transfer(native("C:\\b.pdf"), "doc-3", "doc-4").granted);
        state.release(native("C:\\b.pdf"), "doc-3");
        assert_eq!(state.owner(native("C:\\b.pdf")).as_deref(), Some("doc-4"));
    }

    #[test]
    fn destroying_the_window_a_path_was_transferred_to_frees_it() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        assert!(state.transfer(native("C:\\a.pdf"), "main", "doc-1").granted);

        // Release is driven by the window's own destruction, so the transferred
        // path follows the label it moved to, not the one it came from.
        state.release_label("main");
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("doc-1"));
        state.release_label("doc-1");
        assert_eq!(state.owner(native("C:\\a.pdf")), None);
    }

    #[test]
    fn a_second_spelling_of_a_claimed_file_resolves_to_the_claimed_one() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.pdf");
        std::fs::write(&file, b"%PDF-1.7").unwrap();
        let alias = dir.path().join("alias.pdf");
        std::fs::hard_link(&file, &alias).unwrap();
        let other = dir.path().join("b.pdf");
        std::fs::write(&other, b"%PDF-1.7").unwrap();
        let file = crate::commands::canonical_path(&file.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());
        let other = crate::commands::canonical_path(&other.to_string_lossy());
        assert_ne!(file, alias);

        assert_eq!(state.claimed_alias(&alias), None);
        assert!(state.claim(&file, "main", ClaimMode::Write).granted);
        assert_eq!(state.claimed_alias(&alias), Some(file.clone()));
        assert_eq!(state.claimed_alias(&file), None);
        assert_eq!(state.claimed_alias(&other), None);
        let missing = dir.path().join("missing.pdf").to_string_lossy().to_string();
        assert_eq!(state.claimed_alias(&missing), None);
    }

    #[test]
    fn concurrent_hard_link_opens_do_not_both_claim_the_same_file() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let state = Arc::new(test_claim_state());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.pdf");
        std::fs::write(&file, b"%PDF-1.7").unwrap();
        let alias = dir.path().join("alias.pdf");
        std::fs::hard_link(&file, &alias).unwrap();
        let file = crate::commands::canonical_path(&file.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());
        assert_ne!(file, alias);

        // Pause the first caller after its identity scan. Without the gate, a
        // second spelling can pass its scan before either path is inserted.
        let (scanned_tx, scanned_rx) = mpsc::channel();
        let (continue_tx, continue_rx) = mpsc::channel();
        let first = {
            let state = Arc::clone(&state);
            let file = file.clone();
            std::thread::spawn(move || {
                state.claim_document_after_identity_scan(
                    &file,
                    "main",
                    ClaimMode::Write,
                    || {
                        scanned_tx.send(()).unwrap();
                        continue_rx.recv().unwrap();
                    },
                )
            })
        };
        scanned_rx.recv().unwrap();

        let (second_started_tx, second_started_rx) = mpsc::channel();
        let (second_done_tx, second_done_rx) = mpsc::channel();
        let second = {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                second_started_tx.send(()).unwrap();
                second_done_tx.send(state.claim_document(
                    &alias,
                    "doc-1",
                    ClaimMode::Write,
                )).unwrap();
            })
        };

        second_started_rx.recv().unwrap();
        assert!(second_done_rx.recv_timeout(Duration::from_millis(100)).is_err());
        continue_tx.send(()).unwrap();
        assert!(first.join().unwrap().granted);
        assert!(!second_done_rx.recv().unwrap().granted);
        second.join().unwrap();
    }

    #[test]
    fn an_output_path_names_its_holder_unless_it_is_the_document_itself() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        assert!(state.claim(native("C:\\b.pdf"), "doc-1", ClaimMode::Write).granted);
        assert!(state.claim(native("C:\\src.pdf"), "main", ClaimMode::Read).granted);

        assert_eq!(
            state.open_holder(native("C:\\a.pdf"), None),
            Some("main".to_string())
        );
        assert_eq!(
            state.open_holder(native("C:\\b.pdf"), Some(native("C:\\a.pdf"))),
            Some("doc-1".to_string())
        );
        // Save As of a document onto its own file.
        assert_eq!(state.open_holder(native("C:\\a.pdf"), Some(native("C:\\a.pdf"))), None);
        assert_eq!(state.open_holder(native("C:\\new.pdf"), None), None);
        assert_eq!(state.open_holder(native("C:\\src.pdf"), None), None);

        state.release(native("C:\\a.pdf"), "main");
        assert_eq!(state.open_holder(native("C:\\a.pdf"), None), None);
    }

    #[test]
    fn the_documents_a_window_has_open_are_its_write_claims_only() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\b.pdf"), "main", ClaimMode::Write).granted);
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        assert!(state.claim(native("C:\\z.pdf"), "doc-1", ClaimMode::Write).granted);
        // An import source: read by main, never open in it.
        assert!(state.claim(native("C:\\src.pdf"), "main", ClaimMode::Read).granted);

        assert_eq!(
            state.write_claims("main"),
            vec![native("C:\\a.pdf").to_string(), native("C:\\b.pdf").to_string()]
        );
        assert_eq!(state.write_claims("doc-1"), vec![native("C:\\z.pdf").to_string()]);
        assert!(state.write_claims("doc-9").is_empty());

        // A transferred document is listed by whoever holds it now, and by
        // nobody else — a session that recorded it twice would open two copies.
        assert!(state.transfer(native("C:\\a.pdf"), "main", "doc-1").granted);
        assert_eq!(state.write_claims("main"), vec![native("C:\\b.pdf").to_string()]);
        assert_eq!(
            state.write_claims("doc-1"),
            vec![native("C:\\a.pdf").to_string(), native("C:\\z.pdf").to_string()]
        );
    }

    #[test]
    fn read_claims_coexist_and_still_block_a_write() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\src.pdf"), "main", ClaimMode::Read).granted);
        assert!(state.claim(native("C:\\src.pdf"), "doc-1", ClaimMode::Read).granted);

        let refused = state.claim(native("C:\\src.pdf"), "doc-2", ClaimMode::Write);
        assert!(!refused.granted);

        // A reader upgrading to a write is refused while another reader holds
        // the path — the upgrade is not privileged by already being a holder.
        let upgrade = state.claim(native("C:\\src.pdf"), "main", ClaimMode::Write);
        assert!(!upgrade.granted);
        assert_eq!(upgrade.owner, "doc-1");

        state.release(native("C:\\src.pdf"), "doc-1");
        assert!(state.claim(native("C:\\src.pdf"), "main", ClaimMode::Write).granted);
    }

    #[test]
    fn a_document_retained_only_as_an_import_source_downgrades_to_read() {
        let state = test_claim_state();
        let path = native(r"C:\imports\source.pdf");
        assert!(state
            .claim_document(path, "main", ClaimMode::Write)
            .granted);

        assert!(state.downgrade_document_to_read(path, "main").granted);
        assert!(state.write_claims("main").is_empty());
        assert!(state
            .claim_document(path, "doc-2", ClaimMode::Read)
            .granted);
        assert!(!state
            .claim_document(path, "doc-2", ClaimMode::Write)
            .granted);
    }

    /// One run of `label` claiming `paths`.
    fn run(state: &ClaimState, label: &str, paths: &[&str]) -> RunClaimOutcome {
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        state.claim_roots(&paths, label).unwrap()
    }

    #[test]
    fn a_run_and_an_open_document_in_its_folder_refuse_each_other() {
        let state = test_claim_state();
        assert!(
            state
                .claim(native("C:\\docs\\a.pdf"), "main", ClaimMode::Write)
                .granted
        );
        assert!(
            state
                .claim(native("C:\\src\\import.pdf"), "main", ClaimMode::Read)
                .granted
        );

        let refused = run(&state, "doc-1", &[native("C:\\out"), native("C:\\docs")]);
        assert!(!refused.granted);
        assert_eq!(refused.document, native("C:\\docs\\a.pdf"));
        assert_eq!(refused.folder, native("C:\\docs"));
        assert_eq!(refused.owner, "main");
        assert!(!refused.same_window);
        assert!(!run(&state, "main", &[native("C:\\")]).granted);
        assert!(
            run(&state, "main", &[native("C:\\src")]).granted,
            "an import source is not open"
        );
        assert!(
            run(&state, "main", &[native("C:\\docs2")]).granted,
            "a sibling folder is not inside"
        );

        let token = run(&state, "doc-1", &[native("C:\\batch")]).token.unwrap();
        let blocked = state.claim(native("C:\\batch\\sub\\b.pdf"), "main", ClaimMode::Write);
        assert!(!blocked.granted);
        assert_eq!(blocked.owner, "doc-1");
        assert_eq!(blocked.folder, native("C:\\batch"));
        assert!(
            state
                .claim(native("C:\\batch\\c.pdf"), "main", ClaimMode::Read)
                .granted
        );
        assert!(
            state
                .claim(native("C:\\batchx\\d.pdf"), "main", ClaimMode::Write)
                .granted
        );
        assert!(state.release_run(token, "doc-1"));
        assert!(
            state
                .claim(native("C:\\batch\\sub\\b.pdf"), "main", ClaimMode::Write)
                .granted
        );
    }

    #[test]
    fn an_engine_output_reservation_blocks_a_later_document_open() {
        let state = test_claim_state();
        let path = native(r"C:\export\result.pdf");
        let reservation = state.claim_engine_output(path, "main").unwrap();

        let blocked = state.claim_document(path, "doc-1", ClaimMode::Write);
        assert!(!blocked.granted);
        assert_eq!(blocked.owner, "main");

        drop(reservation);
        assert!(state.claim_document(path, "doc-1", ClaimMode::Write).granted);
    }

    #[test]
    fn only_the_window_holding_a_folder_run_holds_its_subtree() {
        let state = test_claim_state();
        let root = std::env::temp_dir()
            .join(format!("empty-folder-authority-{}", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let inside = format!(r"{root}\sub");
        assert!(!state.holds_folder_run("batch", &root));
        let run = state.claim_roots(&[root.clone()], "batch").unwrap();
        assert!(run.granted);
        assert!(state.holds_folder_run("batch", &root));
        assert!(state.holds_folder_run("batch", &inside));
        assert!(!state.holds_folder_run("main", &root));
        assert!(!state.holds_folder_run("batch", &std::env::temp_dir().to_string_lossy()));
    }

    #[cfg(windows)]
    #[test]
    fn a_private_scratch_output_is_not_blocked_by_a_temp_ancestor_run() {
        let state = test_claim_state();
        let temp_root = std::env::temp_dir().to_string_lossy().into_owned();
        let output = crate::scratch::root()
            .join(format!("codex-private-output-{}.pdf", std::process::id()))
            .to_string_lossy()
            .into_owned();

        let folder_run = state.claim_roots(&[temp_root.clone()], "batch").unwrap();
        assert!(folder_run.granted);
        let user_output = std::path::PathBuf::from(&temp_root)
            .join("codex-user-output.pdf")
            .to_string_lossy()
            .into_owned();
        let user_error = state.claim_engine_output(&user_output, "main").unwrap_err();
        assert!(user_error.contains("busy"), "{user_error}");

        let reservation = state.claim_engine_output(&output, "main").unwrap();
        assert!(state.folder_leases("main").is_empty());
        drop(reservation);
        assert!(state.release_run(folder_run.token.unwrap(), "batch"));

        let reservation = state.claim_engine_output(&output, "main").unwrap();
        let unrelated_run = state.claim_roots(&[temp_root], "batch").unwrap();
        assert!(unrelated_run.granted);
        drop(reservation);
    }

    #[cfg(windows)]
    #[test]
    fn a_private_scratch_output_ignores_another_process_ancestor_lease() {
        let state = test_claim_state();
        let registry = state.folder_registry.as_ref().unwrap().clone();
        let temp_root = std::env::temp_dir().to_string_lossy().into_owned();
        let external_lease = crate::folder_claims::claim_in(&registry, &[temp_root]).unwrap();
        let output = crate::scratch::root()
            .join(format!("codex-private-external-{}.pdf", std::process::id()))
            .to_string_lossy()
            .into_owned();

        let reservation = state.claim_engine_output(&output, "main").unwrap();
        assert!(state.folder_leases("main").is_empty());
        drop(reservation);
        drop(external_lease);
    }

    #[test]
    fn a_private_scratch_output_does_not_depend_on_the_folder_lease_registry() {
        let mut state = test_claim_state();
        let dir = state.test_registry.as_ref().unwrap().path();
        let registry_file = dir.join("registry-is-a-file");
        std::fs::write(&registry_file, b"not a directory").unwrap();
        state.folder_registry = Some(registry_file);
        let scratch_output = crate::scratch::root()
            .join(format!("codex-private-registry-{}.pdf", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let user_output = dir.join("user-output.pdf").to_string_lossy().into_owned();

        let reservation = state.claim_engine_output(&scratch_output, "main").unwrap();
        drop(reservation);
        let error = state.claim_engine_output(&user_output, "main").unwrap_err();
        assert!(error.contains("Folder ownership could not be checked"), "{error}");
    }

    #[test]
    fn a_private_scratch_output_still_refuses_an_open_document() {
        let state = test_claim_state();
        let path = crate::scratch::root()
            .join(format!("codex-private-open-{}.pdf", std::process::id()))
            .to_string_lossy()
            .into_owned();
        assert!(state.claim_document(&path, "doc-1", ClaimMode::Write).granted);

        let error = state.claim_engine_output(&path, "main").unwrap_err();
        assert!(error.contains("doc-1"), "{error}");
    }

    #[test]
    fn engine_outputs_inside_the_windows_folder_run_reuse_its_claim() {
        let state = test_claim_state();
        let token = run(&state, "main", &[native(r"C:\batch")]).token.unwrap();

        let reservation = state
            .claim_engine_output(native(r"C:\batch\result.pdf"), "main")
            .unwrap();
        assert_eq!(state.folder_leases("main").len(), 1);
        assert!(!state
            .claim_document(native(r"C:\batch\result.pdf"), "doc-1", ClaimMode::Write)
            .granted);

        assert!(state.release_run(token, "main"));
        assert!(!state
            .claim_document(native(r"C:\batch\result.pdf"), "doc-1", ClaimMode::Write)
            .granted);
        drop(reservation);
        assert!(state
            .claim_document(native(r"C:\batch\result.pdf"), "doc-1", ClaimMode::Write)
            .granted);
    }

    #[test]
    fn an_engine_output_that_is_already_open_is_refused_before_writing() {
        let state = test_claim_state();
        assert!(state
            .claim_document(native(r"C:\export\result.pdf"), "doc-1", ClaimMode::Write)
            .granted);

        let refusal = state
            .claim_engine_output(native(r"C:\export\result.pdf"), "main")
            .unwrap_err();
        assert!(refusal.contains(native(r"C:\export\result.pdf")));
        assert!(refusal.contains("doc-1"));
    }

    #[test]
    fn a_folder_output_reservation_refuses_an_open_generated_part() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let output_dir = dir.path().join("out");
        std::fs::create_dir(&output_dir).unwrap();
        let open_path = output_dir.join("report_1-2.pdf");
        std::fs::write(&open_path, b"%PDF-1.7").unwrap();
        let open_path = crate::commands::canonical_path(&open_path.to_string_lossy());
        let output_dir = crate::commands::canonical_path(&output_dir.to_string_lossy());
        assert!(state
            .claim_document(&open_path, "doc-1", ClaimMode::Write)
            .granted);

        let error = state
            .claim_engine_output_folder(&output_dir, "main")
            .unwrap_err();
        assert!(error.contains(&open_path), "{error}");
        assert!(error.contains("doc-1"), "{error}");
    }

    #[test]
    fn split_into_the_source_folder_allows_the_open_source_document() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("report.pdf");
        std::fs::write(&source_path, b"%PDF-1.7").unwrap();
        let source = crate::commands::canonical_path(&source_path.to_string_lossy());
        let folder = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output =
            crate::commands::canonical_path(&dir.path().join("report_1-2.pdf").to_string_lossy());
        let unrelated =
            crate::commands::canonical_path(&dir.path().join("other.pdf").to_string_lossy());
        assert!(state
            .claim_document(&source, "main", ClaimMode::Write)
            .granted);
        assert!(state
            .claim_document(&unrelated, "doc-1", ClaimMode::Write)
            .granted);

        let reservation = state
            .claim_engine_output_split(&folder, &[output], "main")
            .expect("open documents that are not outputs remain usable");
        drop(reservation);
    }

    #[test]
    fn a_split_refuses_an_exact_generated_output_that_is_open() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let output_path = dir.path().join("report_1-2.pdf");
        std::fs::write(&output_path, b"%PDF-1.7").unwrap();
        let folder = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output = crate::commands::canonical_path(&output_path.to_string_lossy());
        assert!(state
            .claim_document(&output, "doc-1", ClaimMode::Write)
            .granted);

        let error = state
            .claim_engine_output_split(&folder, &[output], "main")
            .unwrap_err();
        assert!(error.contains("doc-1"), "{error}");
    }

    #[test]
    fn a_split_refuses_an_exact_output_claimed_during_tab_handoff() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let output_path = dir.path().join("report_1-2.pdf");
        std::fs::write(&output_path, b"%PDF-1.7").unwrap();
        let folder = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output = crate::commands::canonical_path(&output_path.to_string_lossy());
        // Tab handoff claims directly, without the identity-scan wrapper.
        assert!(state.claim(&output, "doc-1", ClaimMode::Write).granted);

        let error = state
            .claim_engine_output_split(&folder, &[output], "main")
            .unwrap_err();
        assert!(error.contains("doc-1"), "{error}");
    }

    #[test]
    fn split_output_paths_must_be_unique_and_inside_the_selected_folder() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output = crate::commands::canonical_path(
            &dir.path().join("report_1-2.pdf").to_string_lossy(),
        );
        let duplicate = state
            .claim_engine_output_split(&folder, &[output.clone(), output.clone()], "main")
            .unwrap_err();
        assert!(duplicate.contains("listed more than once"), "{duplicate}");

        let outside = crate::commands::canonical_path(
            &dir.path().parent().unwrap().join("outside.pdf").to_string_lossy(),
        );
        let escaped = state
            .claim_engine_output_split(&folder, &[outside], "main")
            .unwrap_err();
        assert!(escaped.contains("outside its selected folder"), "{escaped}");
    }

    #[test]
    fn a_split_reservation_blocks_new_documents_in_its_folder() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let folder = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output = crate::commands::canonical_path(
            &dir.path().join("report_1-2.pdf").to_string_lossy(),
        );
        let reservation = state
            .claim_engine_output_split(&folder, &[output], "main")
            .unwrap();

        let new_document =
            crate::commands::canonical_path(&dir.path().join("unrelated.pdf").to_string_lossy());
        let refused = state.claim_document(&new_document, "doc-1", ClaimMode::Write);
        assert!(!refused.granted);
        assert_eq!(refused.owner, "main");
        drop(reservation);
        assert!(state
            .claim_document(&new_document, "doc-1", ClaimMode::Write)
            .granted);
    }

    #[test]
    fn a_split_into_a_temp_ancestor_allows_private_engine_staging() {
        let state = test_claim_state();
        let temp_root = crate::commands::canonical_path(&std::env::temp_dir().to_string_lossy());
        let output = crate::commands::canonical_path(
            &std::env::temp_dir()
                .join(format!("spectrapdf-split-reserved-{}.pdf", std::process::id()))
                .to_string_lossy(),
        );
        let reservation = state
            .claim_engine_output_split(&temp_root, &[output], "main")
            .unwrap();

        let stage = crate::scratch::root()
            .join(format!("split-stage-{}.pdf", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let private_stage = state.claim_engine_output(&stage, "main");
        assert!(private_stage.is_ok(), "{private_stage:?}");
        drop(private_stage);
        drop(reservation);
    }

    #[test]
    fn a_second_request_cannot_reserve_the_same_engine_output() {
        let state = test_claim_state();
        let first = state
            .claim_engine_output(native(r"C:\export\result.pdf"), "main")
            .unwrap();
        let second = state.claim_engine_output(native(r"C:\export\result.pdf"), "main");
        assert!(second.unwrap_err().contains("another operation is writing it"));
        drop(first);
    }

    #[test]
    fn engine_output_reservations_block_hard_link_document_opens() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output.pdf");
        let alias = dir.path().join("open.pdf");
        std::fs::write(&output, b"%PDF-1.7").unwrap();
        std::fs::hard_link(&output, &alias).unwrap();
        let output = crate::commands::canonical_path(&output.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());

        let reservation = state.claim_engine_output(&output, "main").unwrap();
        assert!(!state
            .claim_document(&alias, "doc-1", ClaimMode::Write)
            .granted);
        drop(reservation);
        assert!(state
            .claim_document(&alias, "doc-1", ClaimMode::Write)
            .granted);
    }

    #[test]
    fn overlapping_folder_outputs_refuse_hard_link_aliases_of_one_file() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output.pdf");
        let alias = dir.path().join("alias.pdf");
        std::fs::write(&output, b"%PDF-1.7").unwrap();
        std::fs::hard_link(&output, &alias).unwrap();
        let root = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let output = crate::commands::canonical_path(&output.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());
        let folder = run(&state, "main", &[root.as_str()]).token.unwrap();

        let first = state.claim_engine_output(&output, "main").unwrap();
        let refusal = state.claim_engine_output(&alias, "main").unwrap_err();
        assert!(refusal.contains("another operation is writing it"));

        drop(first);
        assert!(state.release_run(folder, "main"));
    }

    #[test]
    fn engine_output_reservation_refuses_an_open_hard_link_alias() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open.pdf");
        let output = dir.path().join("output.pdf");
        std::fs::write(&open, b"%PDF-1.7").unwrap();
        std::fs::hard_link(&open, &output).unwrap();
        let open = crate::commands::canonical_path(&open.to_string_lossy());
        let output = crate::commands::canonical_path(&output.to_string_lossy());
        assert!(state
            .claim_document(&open, "doc-1", ClaimMode::Write)
            .granted);

        let error = state.claim_engine_output(&output, "main").unwrap_err();
        assert!(error.contains("doc-1"));
    }

    #[test]
    fn release_recovers_a_poisoned_document_map_and_frees_the_claim() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let state = test_claim_state();
        let path = native(r"C:\poisoned\document.pdf");
        assert!(state.claim_document(path, "doc-1", ClaimMode::Write).granted);
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _map = state.by_path.lock().unwrap();
            panic!("poison the test claim map");
        }));

        state.release(path, "doc-1");
        assert!(state.claim_document(path, "doc-2", ClaimMode::Write).granted);
    }

    #[test]
    fn a_poisoned_document_map_does_not_let_folder_writes_bypass_open_files() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open.pdf");
        std::fs::write(&path, b"%PDF-1.7").unwrap();
        let alias = dir.path().join("alias.pdf");
        std::fs::hard_link(&path, &alias).unwrap();
        let path = crate::commands::canonical_path(&path.to_string_lossy());
        let alias = crate::commands::canonical_path(&alias.to_string_lossy());
        assert!(state
            .claim_document(&path, "doc-1", ClaimMode::Write)
            .granted);

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _map = state.by_path.lock().unwrap();
            panic!("poison the test claim map");
        }));

        let denied_alias = state.claim_document(&alias, "doc-2", ClaimMode::Write);
        assert!(!denied_alias.granted);
        assert_eq!(denied_alias.owner, "doc-1");

        let root = crate::commands::canonical_path(&dir.path().to_string_lossy());
        let denied = run(&state, "batch-1", &[root.as_str()]);
        assert!(!denied.granted);
        assert_eq!(denied.document, path);
        assert_eq!(denied.owner, "doc-1");
    }

    #[test]
    fn destroying_a_window_drops_everything_it_held() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "doc-1", ClaimMode::Write).granted);
        assert!(run(&state, "doc-1", &[native("C:\\out")]).granted);
        assert!(run(&state, "doc-1", &[native("C:\\out2")]).granted);
        assert!(run(&state, "main", &[native("C:\\kept")]).granted);

        state.release_label("doc-1");

        assert_eq!(state.owner(native("C:\\a.pdf")), None);
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        assert!(run(&state, "main", &[native("C:\\out")]).granted);
        assert!(run(&state, "main", &[native("C:\\out2")]).granted);
        // Another window's run is not the destroyed window's to drop.
        let kept = run(&state, "doc-2", &[native("C:\\kept")]);
        assert!(!kept.granted);
        assert_eq!(kept.owner, "main");
    }

    #[test]
    fn a_second_run_of_one_window_on_the_same_folder_is_refused() {
        let state = test_claim_state();
        assert!(run(&state, "main", &[native("C:\\out")]).granted);

        // The first run is still writing: its dialog was closed while it stopped.
        let second = run(&state, "main", &[native("C:\\out")]);
        assert!(!second.granted);
        assert_eq!(second.owner, "main");
        assert!(second.same_window);
        assert_eq!(second.folder, native("C:\\out"));
        assert_eq!(second.token, None);
    }

    #[test]
    fn a_second_run_of_one_window_on_a_nested_folder_is_refused_both_ways() {
        let outer_first = test_claim_state();
        assert!(run(&outer_first, "main", &[native("C:\\out")]).granted);
        let inner = run(&outer_first, "main", &[native("C:\\out\\sub")]);
        assert!(!inner.granted);
        assert!(inner.same_window);
        assert_eq!(inner.folder, native("C:\\out\\sub"));

        let inner_first = test_claim_state();
        assert!(run(&inner_first, "main", &[native("C:\\out\\sub")]).granted);
        let outer = run(&inner_first, "main", &[native("C:\\out")]);
        assert!(!outer.granted);
        assert!(outer.same_window);
        assert_eq!(outer.folder, native("C:\\out"));
    }

    #[test]
    fn a_refusal_says_whether_the_run_in_the_way_is_this_windows_own() {
        let state = test_claim_state();
        assert!(run(&state, "doc-1", &[native("C:\\out")]).granted);
        let refused = run(&state, "main", &[native("C:\\out")]);
        assert!(!refused.granted);
        assert_eq!(refused.owner, "doc-1");
        assert!(!refused.same_window);
    }

    #[test]
    fn releasing_one_run_leaves_the_other_runs_folders_claimed() {
        let state = test_claim_state();
        let first = run(&state, "main", &[native("C:\\out\\a")]).token.unwrap();
        let second = run(&state, "main", &[native("C:\\out\\b")]).token.unwrap();
        assert_ne!(first, second);

        assert!(state.release_run(first, "main"));

        // The second run still writes C:\out\b: no run of any window may write
        // over it, its own window's included.
        let over = run(&state, "doc-1", &[native("C:\\out")]);
        assert!(!over.granted);
        assert_eq!(over.owner, "main");
        assert!(!run(&state, "main", &[native("C:\\out\\b")]).granted);
        // The first run's folder is free again.
        let reuse = run(&state, "doc-1", &[native("C:\\out\\a")]);
        assert!(reuse.granted);

        assert!(state.release_run(second, "main"));
        assert!(state.release_run(reuse.token.unwrap(), "doc-1"));
        assert!(run(&state, "doc-2", &[native("C:\\out")]).granted);
    }

    #[test]
    fn a_release_frees_only_a_run_of_the_window_that_sends_it() {
        let state = test_claim_state();
        let token = run(&state, "main", &[native("C:\\out")]).token.unwrap();

        // Tokens are sequential; a window that sends another window's token
        // releases nothing.
        assert!(!state.release_run(token, "doc-1"));
        assert!(!run(&state, "doc-1", &[native("C:\\out")]).granted);

        assert!(state.release_run(token, "main"));
        // A token is spent once.
        assert!(!state.release_run(token, "main"));
        assert!(!state.release_run(token + 1, "main"));
    }

    #[test]
    fn a_token_is_never_issued_twice() {
        let state = test_claim_state();
        let first = run(&state, "main", &[native("C:\\out")]).token.unwrap();
        assert!(state.release_run(first, "main"));
        let second = run(&state, "main", &[native("C:\\out")]).token.unwrap();
        assert_ne!(first, second);

        // A late release of the first run does not free the second.
        assert!(!state.release_run(first, "main"));
        assert!(!run(&state, "doc-1", &[native("C:\\out")]).granted);
    }

    #[test]
    fn a_run_claims_all_its_folders_or_none() {
        let state = test_claim_state();
        assert!(run(&state, "doc-1", &[native("C:\\moved")]).granted);

        let refused = run(&state, "main", &[native("C:\\out"), native("C:\\moved\\x")]);
        assert!(!refused.granted);
        assert_eq!(refused.owner, "doc-1");
        assert_eq!(refused.folder, native("C:\\moved\\x"));

        // Nothing of the refused run stayed behind.
        assert!(run(&state, "doc-2", &[native("C:\\out")]).granted);
    }

    #[test]
    fn one_runs_own_folders_do_not_conflict_with_each_other() {
        // An in-place run writes its source tree and files its originals into
        // a folder inside it.
        let state = test_claim_state();
        let in_place = run(&state, "main", &[native("C:\\docs"), native("C:\\docs\\done")]);
        assert!(in_place.granted);
        assert!(!run(&state, "doc-1", &[native("C:\\docs\\done")]).granted);
        assert!(state.release_run(in_place.token.unwrap(), "main"));
        assert!(run(&state, "doc-1", &[native("C:\\docs\\done")]).granted);
    }

    #[test]
    fn a_blank_folder_claims_nothing() {
        let state = test_claim_state();
        assert!(run(&state, "main", &[""]).granted);
        let root = tempfile::tempdir().unwrap();
        assert!(
            run(
                &state,
                "doc-1",
                &[&root.path().join("out").to_string_lossy()]
            )
            .granted
        );
        assert!(
            run(
                &state,
                "doc-2",
                &[&root.path().join("other").to_string_lossy()]
            )
            .granted
        );
    }

    #[test]
    fn a_filesystem_root_run_refuses_an_open_document_beneath_it() {
        let state = test_claim_state();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open.pdf");
        std::fs::write(&path, b"%PDF-1.7").unwrap();
        let path = crate::commands::canonical_path(&path.to_string_lossy());
        assert!(state.claim_document(&path, "doc-1", ClaimMode::Write).granted);

        let separator = std::path::MAIN_SEPARATOR.to_string();
        let root = run(&state, "batch-1", &[&separator]);
        assert!(!root.granted, "the filesystem root contains the open document");
        assert_eq!(root.document, path);
        assert_eq!(root.owner, "doc-1");
    }

    #[test]
    fn a_run_claim_crosses_the_wire_in_the_shape_the_renderer_reads() {
        let state = test_claim_state();
        let granted = run(&state, "main", &[native("C:\\out")]);
        assert_eq!(
            serde_json::to_value(&granted).unwrap(),
            serde_json::json!({
                "granted": true,
                "owner": "",
                "sameWindow": false,
                "folder": "",
                "document": "",
                "token": granted.token.unwrap(),
            })
        );
        let refused = run(&state, "doc-1", &[native("C:\\out\\sub")]);
        assert_eq!(
            serde_json::to_value(&refused).unwrap(),
            serde_json::json!({
                "granted": false,
                "owner": "main",
                "sameWindow": false,
                "folder": native("C:\\out\\sub"),
                "document": "",
                "token": null,
            })
        );
        assert!(
            state
                .claim(native("C:\\docs\\a.pdf"), "doc-1", ClaimMode::Write)
                .granted
        );
        let open = run(&state, "doc-1", &[native("C:\\docs")]);
        assert_eq!(
            serde_json::to_value(&open).unwrap(),
            serde_json::json!({
                "granted": false,
                "owner": "doc-1",
                "sameWindow": true,
                "folder": native("C:\\docs"),
                "document": native("C:\\docs\\a.pdf"),
                "token": null,
            })
        );
        assert_eq!(
            serde_json::to_value(state.claim(native("C:\\out\\b.pdf"), "doc-1", ClaimMode::Write)).unwrap(),
            serde_json::json!({ "granted": false, "owner": "main", "folder": native("C:\\out") })
        );
    }

    #[test]
    fn releasing_a_path_this_window_never_held_is_a_no_op() {
        let state = test_claim_state();
        assert!(state.claim(native("C:\\a.pdf"), "main", ClaimMode::Write).granted);
        state.release(native("C:\\a.pdf"), "doc-1");
        assert_eq!(state.owner(native("C:\\a.pdf")).as_deref(), Some("main"));
        state.release(native("C:\\never-claimed.pdf"), "doc-1");
        assert_eq!(state.owner(native("C:\\never-claimed.pdf")), None);
    }

    #[test]
    fn output_roots_conflict_by_containment_not_by_prefix() {
        assert!(roots_conflict(native("C:\\out"), native("C:\\out")));
        assert!(roots_conflict(native("C:\\out"), native("C:\\out\\sub")));
        assert!(roots_conflict(native("C:\\out\\sub"), native("C:\\out")));
        assert!(roots_conflict(native("C:\\out\\"), native("C:\\out")));
        #[cfg(windows)]
        {
            assert!(roots_conflict(native("C:\\OUT"), native("c:/out/sub")));
            assert!(roots_conflict(native(r"C:\out"), native(r"C:\other\..\out\sub")));
            assert!(root_contains(native(r"C:\OUT"), native(r"c:/other/../out/sub/result.pdf")));
        }
        assert!(!root_contains(native(r"C:\out"), native(r"C:\out2\result.pdf")));
        assert!(!roots_conflict(native("C:\\out"), native("C:\\out2")));
        assert!(!roots_conflict(native("C:\\out"), native("C:\\other")));

        let state = test_claim_state();
        assert!(run(&state, "main", &[native("C:\\out")]).granted);
        let refused = run(&state, "doc-1", &[native("C:\\out\\sub")]);
        assert!(!refused.granted);
        assert_eq!(refused.owner, "main");
        #[cfg(windows)]
        {
            let case_alias = run(&state, "doc-2", &[native("c:/OUT/sub")]);
            assert!(!case_alias.granted);
            assert_eq!(case_alias.owner, "main");
        }
        assert!(run(&state, "doc-1", &[native("C:\\out2")]).granted);
        assert!(!run(&state, "main", &[native("C:\\out2\\x")]).granted);
        assert!(run(&state, "main", &[native("C:\\other")]).granted);
    }

    #[cfg(not(windows))]
    #[test]
    fn case_distinct_paths_on_posix_are_not_the_same_output_root() {
        assert!(!roots_conflict("/tmp/Output", "/tmp/output"));
        assert!(!root_contains("/tmp/Output", "/tmp/output/result.pdf"));
    }

    #[test]
    fn doc_labels_are_minted_once_each() {
        let registry = WindowRegistry::new();
        assert_eq!(registry.next_doc_label(), "doc-1");
        assert_eq!(registry.next_doc_label(), "doc-2");
        assert!(is_app_window(&registry.next_doc_label()));
    }

    #[test]
    fn queued_opens_drain_once() {
        let registry = WindowRegistry::new();
        assert!(queue_open(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            false
        ));
        assert!(queue_open(
            &registry,
            "doc-1",
            vec![native("C:\\b.pdf").into()],
            true
        ));
        let drained = registry.take_pending("doc-1");
        assert_eq!(drained.len(), 2);
        assert!(drained[1].merge);
        assert!(registry.take_pending("doc-1").is_empty());
    }

    fn handover(token: u64) -> Handover {
        Handover {
            token,
            from: "main".to_string(),
        }
    }

    #[test]
    fn only_an_open_that_named_a_position_carries_one() {
        let registry = WindowRegistry::new();
        // A released tab: it was dropped at a gap the receiving window itself
        // measured, and the index is what makes the drop land where the caret
        // promised instead of at the end of the lane.
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            Some(2),
            handover(1),
        ));
        // Everything else appends, and says so rather than guessing a position.
        assert!(queue_open(
            &registry,
            "doc-1",
            vec![native("C:\\b.pdf").into()],
            false
        ));
        let drained = registry.take_pending("doc-1");
        assert_eq!(drained[0].index, Some(2));
        assert_eq!(drained[1].index, None);
    }

    #[test]
    fn a_revoked_handover_leaves_the_queue_it_was_the_only_entry_of_empty() {
        let registry = WindowRegistry::new();
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            None,
            handover(7)
        ));
        assert!(queue_open(
            &registry,
            "doc-1",
            vec![native("C:\\b.pdf").into()],
            false
        ));

        // Only the named handover goes: an ordinary open queued to the same
        // window is nobody's to cancel.
        assert!(registry.revoke_pending("doc-1", 7));
        let left = registry.take_pending("doc-1");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].files, vec![native("C:\\b.pdf").to_string()]);

        // A token that is no longer queued reports the removal it did not make,
        // so a cancel racing a drain cannot undo a delivery that happened.
        assert!(!registry.revoke_pending("doc-1", 7));
        assert!(!registry.revoke_pending("doc-9", 7));
    }

    #[test]
    fn a_handover_carries_its_token_over_the_wire_and_an_ordinary_open_carries_none() {
        let registry = WindowRegistry::new();
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            None,
            handover(3)
        ));
        let drained = registry.take_pending("doc-1");
        assert_eq!(drained[0].handover, Some(handover(3)));

        let plain = PendingOpen {
            files: vec![native("C:\\a.pdf").into()],
            merge: false,
            index: None,
            handover: None,
            reserved: false,
            create: None,
            shell_refused: None,
        };
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("handover"), "{json}");
        // The gate is this side's bookkeeping: a renderer that could read it
        // would be reading a decision it does not make.
        assert!(!json.contains("reserved"), "{json}");
    }

    #[test]
    fn an_uncommitted_handover_is_invisible_to_the_drain_and_stays_queued() {
        let registry = WindowRegistry::new();
        assert!(queue_open(
            &registry,
            "doc-1",
            vec![native("C:\\b.pdf").into()],
            false
        ));
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            None,
            handover(4)
        ));

        // The source is still writing the file this open would read, and the
        // entry is the destruction rollback's only record of the move.
        let drained = registry.take_deliverable("doc-1");
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].files, vec![native("C:\\b.pdf").to_string()]);
        // Draining again takes nothing and still leaves it.
        assert!(registry.take_deliverable("doc-1").is_empty());

        assert!(registry.release_pending("doc-1", 4));
        let committed = registry.take_deliverable("doc-1");
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].files, vec![native("C:\\a.pdf").to_string()]);
        assert_eq!(
            registry.finish_handover_open("doc-1", 4).unwrap().handover,
            Some(handover(4))
        );
        assert!(registry.take_pending("doc-1").is_empty());
    }

    #[test]
    fn a_release_names_one_token_and_a_destruction_still_sees_what_was_never_committed() {
        let registry = WindowRegistry::new();
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\a.pdf").into()],
            None,
            handover(4)
        ));
        assert!(queue_handover(
            &registry,
            "doc-1",
            vec![native("C:\\b.pdf").into()],
            None,
            handover(5)
        ));
        // A commit releases its own handover and no other window's.
        assert!(!registry.release_pending("doc-9", 4));
        assert!(!registry.release_pending("doc-1", 6));
        assert!(registry.release_pending("doc-1", 4));
        assert_eq!(registry.take_deliverable("doc-1").len(), 1);
        // The recovery read sees both the still-held entry and the drained
        // handover that the renderer has not acknowledged yet.
        let left = registry.take_pending("doc-1");
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|open| open.files == vec![native("C:\\a.pdf")]));
        assert!(left.iter().any(|open| open.files == vec![native("C:\\b.pdf")]));
    }

    #[test]
    fn a_queued_position_survives_the_wire_and_an_older_record_has_none() {
        let queued = PendingOpen {
            files: vec![native("C:\\a.pdf").into()],
            merge: false,
            index: Some(0),
            handover: None,
            reserved: false,
            create: None,
            shell_refused: None,
        };
        let json = serde_json::to_string(&queued).unwrap();
        assert_eq!(
            serde_json::from_str::<PendingOpen>(&json).unwrap().index,
            Some(0),
            "{json}"
        );
        // Zero is a real gap — before every tab — so it must not be confused
        // with the absent index that means "append".
        assert!(json.contains("\"index\":0"));
        let lean: PendingOpen =
            serde_json::from_str(r#"{"files":["C:\\a.pdf"],"merge":false}"#).unwrap();
        assert_eq!(lean.index, None);
        assert_eq!(lean.create, None);
        assert!(!json.contains("create"), "{json}");
    }

    #[test]
    fn a_shell_verb_entry_carries_its_selection_and_no_files() {
        let create = crate::shell_action::ShellCreate {
            action: crate::shell_action::ShellVerb::Combine,
            paths: vec![native("C:\\b.pdf").into(), native("C:\\a.png").into()],
            skipped: 1,
        };
        let registry = WindowRegistry::new();
        assert!(registry.push_pending(
            "main",
            PendingOpen {
                files: Vec::new(),
                merge: false,
                index: None,
                handover: None,
                reserved: false,
                create: Some(create.clone()),
                shell_refused: None,
            },
        ));
        let drained = registry.take_deliverable("main");
        assert_eq!(drained.len(), 1);
        let json = serde_json::to_value(&drained[0]).unwrap();
        assert_eq!(json["files"], serde_json::json!([]));
        assert_eq!(json["create"]["action"], "combine");
        assert_eq!(json["create"]["skipped"], 1);
        let back: PendingOpen = serde_json::from_value(json).unwrap();
        assert_eq!(back.create, Some(create));
        assert!(!serde_json::to_string(&back).unwrap().contains("shellRefused"));
        assert!(registry.take_pending("main").is_empty());

        let refused = PendingOpen {
            files: Vec::new(),
            merge: false,
            index: None,
            handover: None,
            reserved: false,
            create: None,
            shell_refused: Some("the shell handoff is malformed".into()),
        };
        let json = serde_json::to_value(&refused).unwrap();
        assert_eq!(json["shellRefused"], "the shell handoff is malformed");
        assert!(json.get("create").is_none());
    }

    #[test]
    fn an_unknown_label_reads_the_opaque_backdrop() {
        let state = BackdropState::new();
        assert_eq!(state.get("doc-9"), "none");
        state.record("doc-9", "mica");
        assert_eq!(state.get("doc-9"), "mica");
        assert_eq!(state.get("main"), "none");
        state.forget("doc-9");
        assert_eq!(state.get("doc-9"), "none");
    }

    #[test]
    fn destruction_releases_every_claim_of_one_label_and_no_other() {
        let state = test_claim_state();
        // A hung renderer never sends a release; destruction is the only one.
        assert!(
            state
                .claim(native("C:\\hung.pdf"), "doc-1", ClaimMode::Write)
                .granted
        );
        assert!(
            state
                .claim(native("C:\\shared.pdf"), "doc-1", ClaimMode::Read)
                .granted
        );
        assert!(
            state
                .claim(native("C:\\shared.pdf"), "main", ClaimMode::Read)
                .granted
        );
        assert!(
            state
                .claim(native("C:\\mine.pdf"), "main", ClaimMode::Write)
                .granted
        );
        let folder = run(&state, "doc-1", &[native("C:\\batch")]).token.unwrap();

        state.release_label("doc-1");

        assert!(state.write_claims("doc-1").is_empty());
        assert!(!state.release_run(folder, "doc-1"));
        assert!(
            state
                .claim(native("C:\\hung.pdf"), "doc-2", ClaimMode::Write)
                .granted
        );
        assert!(run(&state, "doc-2", &[native("C:\\batch")]).granted);
        assert_eq!(state.owner(native("C:\\shared.pdf")).as_deref(), Some("main"));
        assert!(
            !state
                .claim(native("C:\\shared.pdf"), "doc-2", ClaimMode::Write)
                .granted
        );
        assert_eq!(state.write_claims("main"), vec![native("C:\\mine.pdf").to_string()]);
    }

    #[test]
    fn a_folder_and_a_document_in_it_claimed_in_opposite_orders_go_to_one_window() {
        let folder_root = native("C:\\race");
        let doc_path = native("C:\\race\\a.pdf");
        for _ in 0..200 {
            let state = test_claim_state();
            let barrier = std::sync::Barrier::new(2);
            let (done, finished) = std::sync::mpsc::channel();
            let (a, b) = std::thread::scope(|scope| {
                let a = scope.spawn(|| {
                    barrier.wait();
                    let folder = run(&state, "main", &[folder_root]).granted;
                    let doc = state.claim(doc_path, "main", ClaimMode::Write).granted;
                    (folder, doc)
                });
                let b = scope.spawn(|| {
                    barrier.wait();
                    let doc = state.claim(doc_path, "doc-1", ClaimMode::Write).granted;
                    let folder = run(&state, "doc-1", &[folder_root]).granted;
                    (folder, doc)
                });
                let watchdog = scope.spawn(move || {
                    finished
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .expect("claims deadlocked")
                });
                let out = (a.join().unwrap(), b.join().unwrap());
                done.send(()).unwrap();
                watchdog.join().unwrap();
                out
            });
            let granted = [a.0, a.1, b.0, b.1].iter().filter(|g| **g).count();
            assert_eq!(granted, 1, "main {a:?}, doc-1 {b:?}");
            assert!(a.0 ^ b.1, "main {a:?}, doc-1 {b:?}");
            // Read claims still coexist with whichever side won.
            assert!(state.claim(doc_path, "doc-2", ClaimMode::Read).granted || b.1);
            assert!(
                state
                    .claim(native("C:\\race\\b.pdf"), "doc-2", ClaimMode::Read)
                    .granted
            );
        }
    }
}
